use std::collections::BTreeSet;

use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};

use crate::db::admin_audit::{AuditCategory, AuditEntry, AuditSource, AuditTargetType};
use crate::db::networks;
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::{
    NOTES_MAX_LEN, PrivacyError, PrivacyResult, erasure_action_label, sanitize_control_chars,
};

const SHARED_TOMATO_RETAINED_REASON: &str = "Shared Community Network Tomato economy retained while active peer servers remain; use network-wide or all-servers deletion to erase";
const SHARED_PRIVACY_RETAINED_REASON: &str = "Shared Community Network privacy preferences retained while active peer servers remain; use network-wide or all-servers deletion to erase";
const SHARED_DONOR_RETAINED_REASON: &str = "Shared Community Network Givebutter supporter link retained while active peer servers remain; use network-wide or all-servers deletion to erase";

/// Controls whether a GDPR export or erasure operates platform-wide (all guilds & scopes),
/// across an entire Community Network, or strictly bounded to a single Discord guild.
#[derive(Debug, Clone, Serialize)]
pub enum PrivacyScope {
    PlatformAll,
    Guild {
        guild_id: u64,
        /// True when this guild is the primary guild (or legacy single-guild deployment with no
        /// `guilds` table rows).
        is_primary_guild: bool,
        tomato_scope_key: String,
        privacy_scope_key: String,
        /// True when `tomato_scope_key` belongs exclusively to this guild (not shared with another active guild).
        erase_tomato_scope: bool,
        /// True when `privacy_scope_key` belongs exclusively to this guild (not shared with another active guild).
        erase_privacy_scope: bool,
        /// Guild ID owning the Givebutter donation ledger for this guild (its own `guild_id` if standalone/primary,
        /// or `primary_guild_id` when participating in the primary guild's shared Givebutter network).
        donation_ledger_guild_id: Option<u64>,
        /// True when >1 active guild shares the Givebutter ledger (single-guild erasure retains it).
        has_shared_givebutter_peers: bool,
    },
    Network {
        network_id: i64,
        guild_ids: Vec<u64>,
        includes_primary_guild: bool,
        tomato_scope_key: Option<String>,
        privacy_scope_key: Option<String>,
        /// `Some(primary_guild_id)` when this network owns or shares the primary guild's Givebutter ledger.
        donation_ledger_guild_id: Option<u64>,
        /// Active participating guilds whose Supporter role must be revoked when shared donor links are erased.
        givebutter_participating_guild_ids: Vec<u64>,
    },
}

impl PrivacyScope {
    /// Build a guild-bounded `PrivacyScope`, inspecting whether the guild shares Tomato,
    /// privacy preferences, or Givebutter supporter perks with any other active server.
    pub async fn for_guild(pool: &PgPool, guild_id: u64) -> PrivacyResult<Self> {
        let mut tx = pool.begin().await?;
        let scope = Self::for_guild_in_tx(&mut tx, guild_id).await?;
        tx.commit().await?;
        Ok(scope)
    }

    /// Build a guild-bounded `PrivacyScope` using an existing transaction (avoids nested pool checkout).
    pub(crate) async fn for_guild_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        guild_id: u64,
    ) -> PrivacyResult<Self> {
        #[derive(sqlx::FromRow)]
        struct GuildNetworkScopeRow {
            is_primary: bool,
            network_id: Option<i64>,
            share_tomato_economy: Option<bool>,
            share_privacy_preferences: Option<bool>,
            share_givebutter_supporters: Option<bool>,
        }

        let row: Option<GuildNetworkScopeRow> = sqlx::query_as(
            r#"
                SELECT
                    g.is_primary,
                    g.network_id,
                    n.share_tomato_economy,
                    n.share_privacy_preferences,
                    n.share_givebutter_supporters
                FROM guilds g
                LEFT JOIN community_networks n ON n.id = g.network_id
                WHERE g.guild_id = $1
                "#,
        )
        .bind(guild_id as i64)
        .fetch_optional(&mut **tx)
        .await?;

        let guild_row_exists = row.is_some();
        let (is_primary, network_id, share_tomato, share_privacy, share_givebutter) = match row {
            Some(GuildNetworkScopeRow {
                is_primary,
                network_id: Some(nid),
                share_tomato_economy,
                share_privacy_preferences,
                share_givebutter_supporters,
            }) => (
                is_primary,
                Some(nid),
                share_tomato_economy.unwrap_or(false),
                share_privacy_preferences.unwrap_or(false),
                share_givebutter_supporters.unwrap_or(false),
            ),
            Some(GuildNetworkScopeRow { is_primary, .. }) => {
                (is_primary, None, false, false, false)
            }
            None => (false, None, false, false, false),
        };

        let other_active_peers = if let Some(nid) = network_id {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM guilds WHERE network_id = $1 AND is_active = TRUE AND guild_id <> $2",
            )
            .bind(nid)
            .bind(guild_id as i64)
            .fetch_one(&mut **tx)
            .await?;
            cnt > 0
        } else {
            false
        };

        let primary_row: Option<(i64, Option<i64>)> = sqlx::query_as(
            "SELECT guild_id, network_id FROM guilds WHERE is_primary = TRUE ORDER BY guild_id ASC LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?;
        let primary_gid = primary_row.and_then(|(gid, _)| from_db_id(gid).map(|nz| nz.get()));
        let primary_network_id = primary_row.and_then(|(_, nid)| nid);

        let in_primary_network = network_id.is_some() && network_id == primary_network_id;
        let participates_in_shared_givebutter =
            is_primary || (in_primary_network && share_givebutter);

        let (donation_ledger_guild_id, has_shared_givebutter_peers) =
            if participates_in_shared_givebutter {
                let ledger_gid = primary_gid.or(Some(guild_id));
                let peer_count: i64 = if let Some(p_nid) = primary_network_id {
                    let (cnt,): (i64,) = sqlx::query_as(
                        r#"
                        SELECT COUNT(*)
                        FROM guilds g
                        LEFT JOIN community_networks n ON n.id = g.network_id
                        WHERE g.is_active = TRUE
                          AND g.guild_id <> $1
                          AND (
                              g.is_primary = TRUE
                              OR (g.network_id = $2 AND n.share_givebutter_supporters = TRUE)
                          )
                        "#,
                    )
                    .bind(guild_id as i64)
                    .bind(p_nid)
                    .fetch_one(&mut **tx)
                    .await?;
                    cnt
                } else {
                    0
                };
                (ledger_gid, peer_count > 0)
            } else {
                (Some(guild_id), false)
            };

        let tomato_scope_key = match (network_id, share_tomato) {
            (Some(nid), true) => networks::network_scope_key(nid),
            _ => networks::guild_scope_key(guild_id),
        };
        let privacy_scope_key = match (network_id, share_privacy) {
            (Some(nid), true) => networks::network_scope_key(nid),
            _ => networks::guild_scope_key(guild_id),
        };

        let is_primary_guild = is_primary || (!guild_row_exists && primary_row.is_none());

        Ok(Self::Guild {
            guild_id,
            is_primary_guild,
            tomato_scope_key,
            privacy_scope_key,
            erase_tomato_scope: !(share_tomato && other_active_peers),
            erase_privacy_scope: !(share_privacy && other_active_peers),
            donation_ledger_guild_id,
            has_shared_givebutter_peers,
        })
    }

    /// Build a Community Network-wide `PrivacyScope` covering every guild attached to `network_id`,
    /// its shared `net:<id>` scopes, and (if it is the primary guild's network) the shared Givebutter ledger.
    pub async fn for_network(pool: &PgPool, network_id: i64) -> PrivacyResult<Self> {
        let mut tx = pool.begin().await?;
        let scope = Self::for_network_in_tx(&mut tx, network_id).await?;
        tx.commit().await?;
        Ok(scope)
    }

    pub(crate) async fn for_network_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        network_id: i64,
    ) -> PrivacyResult<Self> {
        let net_row: Option<(bool, bool, bool)> = sqlx::query_as(
            r#"
            SELECT share_tomato_economy, share_privacy_preferences, share_givebutter_supporters
            FROM community_networks
            WHERE id = $1
            "#,
        )
        .bind(network_id)
        .fetch_optional(&mut **tx)
        .await?;

        let Some((share_tomato, share_privacy, share_givebutter)) = net_row else {
            return Err(PrivacyError::NotFound(
                "Community Network not found.".to_string(),
            ));
        };

        let member_rows: Vec<(i64, bool, bool)> = sqlx::query_as(
            r#"
            SELECT guild_id, is_primary, is_active
            FROM guilds
            WHERE network_id = $1
            ORDER BY is_primary DESC, guild_id ASC
            "#,
        )
        .bind(network_id)
        .fetch_all(&mut **tx)
        .await?;

        let mut guild_ids = Vec::with_capacity(member_rows.len());
        let mut active_guild_ids = Vec::with_capacity(member_rows.len());
        let mut primary_in_network: Option<u64> = None;

        for (raw_gid, is_primary, is_active) in member_rows {
            if let Some(nz) = from_db_id(raw_gid) {
                let gid = nz.get();
                guild_ids.push(gid);
                if is_active {
                    active_guild_ids.push(gid);
                }
                if is_primary {
                    primary_in_network = Some(gid);
                }
            }
        }

        let (donation_ledger_guild_id, givebutter_participating_guild_ids) =
            match primary_in_network {
                Some(primary_gid) if share_givebutter => (Some(primary_gid), active_guild_ids),
                Some(primary_gid) => (Some(primary_gid), vec![primary_gid]),
                None => (None, Vec::new()),
            };

        Ok(Self::Network {
            network_id,
            guild_ids,
            includes_primary_guild: primary_in_network.is_some(),
            tomato_scope_key: share_tomato.then(|| networks::network_scope_key(network_id)),
            privacy_scope_key: share_privacy.then(|| networks::network_scope_key(network_id)),
            donation_ledger_guild_id,
            givebutter_participating_guild_ids,
        })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::PlatformAll => "platform-wide",
            Self::Guild { .. } => "guild-scoped",
            Self::Network { .. } => "network-wide",
        }
    }

    pub(crate) fn guild_filter_i64(&self) -> Option<Vec<i64>> {
        match self {
            Self::PlatformAll => None,
            Self::Guild { guild_id, .. } => Some(vec![*guild_id as i64]),
            Self::Network { guild_ids, .. } => Some(guild_ids.iter().map(|&g| g as i64).collect()),
        }
    }

    pub(crate) fn tomato_scope_keys(&self) -> Option<Vec<String>> {
        match self {
            Self::PlatformAll => None,
            Self::Guild {
                tomato_scope_key, ..
            } => Some(vec![tomato_scope_key.clone()]),
            Self::Network {
                guild_ids,
                tomato_scope_key,
                ..
            } => {
                let mut keys: Vec<String> = guild_ids
                    .iter()
                    .map(|&g| networks::guild_scope_key(g))
                    .collect();
                if let Some(nk) = tomato_scope_key {
                    keys.push(nk.clone());
                }
                Some(keys)
            }
        }
    }

    pub(crate) fn privacy_scope_keys(&self) -> Option<Vec<String>> {
        match self {
            Self::PlatformAll => None,
            Self::Guild {
                privacy_scope_key, ..
            } => Some(vec![privacy_scope_key.clone()]),
            Self::Network {
                guild_ids,
                privacy_scope_key,
                ..
            } => {
                let mut keys: Vec<String> = guild_ids
                    .iter()
                    .map(|&g| networks::guild_scope_key(g))
                    .collect();
                if let Some(nk) = privacy_scope_key {
                    keys.push(nk.clone());
                }
                Some(keys)
            }
        }
    }

    pub(crate) fn includes_primary_guild(&self) -> bool {
        match self {
            Self::PlatformAll => true,
            Self::Guild {
                is_primary_guild, ..
            } => *is_primary_guild,
            Self::Network {
                includes_primary_guild,
                ..
            } => *includes_primary_guild,
        }
    }

    pub(crate) fn donation_guild_filter_i64(&self) -> Option<Vec<i64>> {
        match self {
            Self::PlatformAll => None,
            Self::Guild {
                donation_ledger_guild_id,
                guild_id,
                ..
            } => Some(vec![donation_ledger_guild_id.unwrap_or(*guild_id) as i64]),
            Self::Network {
                guild_ids,
                donation_ledger_guild_id,
                ..
            } => {
                let mut set: BTreeSet<i64> = guild_ids.iter().map(|&g| g as i64).collect();
                if let Some(ledger_gid) = donation_ledger_guild_id {
                    set.insert(*ledger_gid as i64);
                }
                Some(set.into_iter().collect())
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ErasureStepResult {
    pub category: &'static str,
    pub label: &'static str,
    pub action: &'static str,
    pub action_label: &'static str,
    pub row_count: i64,
    pub legal_basis: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErasureSummary {
    pub scope: &'static str,
    pub preview: bool,
    pub total_deleted: i64,
    pub total_anonymized: i64,
    pub total_exempt: i64,
    pub total_retained_shared: i64,
    pub steps: Vec<ErasureStepResult>,
}

/// Optional execution controls for GDPR right-to-erasure.
#[derive(Debug, Clone, Copy, Default)]
pub struct ErasureExecutionOptions<'a> {
    /// Hashed `sessions.id` of the caller's own active session during self-initiated
    /// guild-scoped erasure (`PRIV-07`). When set under a non-platform scope, this session
    /// stays active as a `member` session (staff grants for the erased guild(s) are stripped,
    /// erased guilds are removed from `manageable_guilds_json`, and no
    /// `session_guild_revocations` marker is written for it).
    pub preserve_session_id: Option<&'a str>,
}

/// Rich outcome returned by `execute_member_erasure_scoped_with_options` and
/// `execute_dsr_erasure_with_audit_outcome`.
#[derive(Debug, Clone)]
pub struct ErasureExecutionOutcome {
    pub summary: ErasureSummary,
    /// Queued Discord work is committed atomically with the redaction.
    pub discord_cleanup_pending: bool,
    /// Guilds where active verified Givebutter Supporter links were deleted (for live role removal).
    pub verified_donor_guilds: Vec<u64>,
    /// Guilds where active `tomato_splatted_states` rows were deleted during erasure so callers
    /// can best-effort remove the Discord `🍅 Splatted` role post-commit (`CHAOS-05`).
    pub splatted_guilds: Vec<u64>,
    /// Open/claimed Ask-a-Mod `(guild_id, thread_id)` pairs closed during erasure so callers can
    /// best-effort lock and archive the live Discord threads post-commit (`CHAOS-06`).
    pub closed_ask_mod_threads: Vec<(u64, u64)>,
    /// True when the caller's session was deleted/invalidated by this erasure (always `true` for
    /// platform-wide erasure or when no `preserve_session_id` was preserved).
    pub session_cleared: bool,
}

fn has_remaining_manageable_guilds_outside(
    raw_json: Option<&str>,
    excluded_guild_ids: &[String],
) -> bool {
    let Some(raw) = raw_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return false;
    };
    items.into_iter().any(|item| {
        item.get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .is_some_and(|id| !id.is_empty() && !excluded_guild_ids.iter().any(|ex| ex == id))
    })
}

/// Remove any guild entry whose `id` is in `excluded_guild_ids` from a `manageable_guilds_json`
/// JSON array. Returns `Some(updated_option)` only when at least one entry was removed.
fn strip_guilds_from_manageable_guilds_json(
    raw_json: Option<&str>,
    excluded_guild_ids: &[String],
) -> Option<Option<String>> {
    let raw = raw_json.map(str::trim).filter(|s| !s.is_empty())?;
    let items = serde_json::from_str::<Vec<serde_json::Value>>(raw).ok()?;
    let orig_len = items.len();
    let kept: Vec<serde_json::Value> = items
        .into_iter()
        .filter(|item| {
            let item_id = item
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.trim().to_string())
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            item_id.is_empty() || !excluded_guild_ids.iter().any(|ex| ex == &item_id)
        })
        .collect();
    if kept.len() == orig_len {
        return None;
    }
    if kept.is_empty() {
        Some(None)
    } else {
        serde_json::to_string(&kept).ok().map(Some)
    }
}

fn json_id_matches_user(val: &serde_json::Value, user_id: u64, user_id_str: &str) -> bool {
    val.as_str().map(str::trim) == Some(user_id_str)
        || val.as_u64() == Some(user_id)
        || val.as_i64().and_then(|n| u64::try_from(n).ok()) == Some(user_id)
}

async fn count_flag_notify_user_refs(
    pool: &PgPool,
    user_id: u64,
    guild_filter: Option<&[i64]>,
) -> PrivacyResult<i64> {
    let rows: Vec<(Option<String>,)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "SELECT flag_notify_user_ids FROM guild_settings WHERE flag_notify_user_ids IS NOT NULL AND guild_id = ANY($1)",
        )
        .bind(gids)
        .fetch_all(pool)
        .await?,
        None => sqlx::query_as(
            "SELECT flag_notify_user_ids FROM guild_settings WHERE flag_notify_user_ids IS NOT NULL",
        )
        .fetch_all(pool)
        .await?,
    };
    let uid_str = user_id.to_string();
    let mut matched = 0i64;
    for (raw_opt,) in rows {
        if let Some(raw) = raw_opt
            && let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            && items
                .iter()
                .any(|v| json_id_matches_user(v, user_id, &uid_str))
        {
            matched += 1;
        }
    }
    Ok(matched)
}

async fn scrub_flag_notify_user_refs_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: u64,
    guild_filter: Option<&[i64]>,
) -> PrivacyResult<i64> {
    let rows: Vec<(i64, Option<String>)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "SELECT guild_id, flag_notify_user_ids FROM guild_settings WHERE flag_notify_user_ids IS NOT NULL AND guild_id = ANY($1) FOR UPDATE",
        )
        .bind(gids)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "SELECT guild_id, flag_notify_user_ids FROM guild_settings WHERE flag_notify_user_ids IS NOT NULL FOR UPDATE",
        )
        .fetch_all(&mut **tx)
        .await?,
    };
    let uid_str = user_id.to_string();
    let mut updated = 0i64;
    for (gid, raw_opt) in rows {
        let Some(raw) = raw_opt else {
            continue;
        };
        let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
            continue;
        };
        let orig_len = items.len();
        let kept: Vec<serde_json::Value> = items
            .into_iter()
            .filter(|v| !json_id_matches_user(v, user_id, &uid_str))
            .collect();
        if kept.len() == orig_len {
            continue;
        }
        let next_json = serde_json::to_string(&kept).unwrap_or_else(|_| "[]".to_string());
        sqlx::query(
            "UPDATE guild_settings SET flag_notify_user_ids = $2, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(gid)
        .bind(&next_json)
        .execute(&mut **tx)
        .await?;
        updated += 1;
    }
    Ok(updated)
}

async fn count_community_network_creator_refs(
    pool: &PgPool,
    uid: i64,
    scope: &PrivacyScope,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match scope {
        PrivacyScope::PlatformAll => {
            sqlx::query_as("SELECT COUNT(*) FROM community_networks WHERE created_by = $1")
                .bind(uid)
                .fetch_one(pool)
                .await?
        }
        PrivacyScope::Network { network_id, .. } => {
            sqlx::query_as(
                "SELECT COUNT(*) FROM community_networks WHERE created_by = $1 AND id = $2",
            )
            .bind(uid)
            .bind(*network_id)
            .fetch_one(pool)
            .await?
        }
        PrivacyScope::Guild { guild_id, .. } => {
            sqlx::query_as(
                r#"
                SELECT COUNT(*)
                FROM community_networks n
                WHERE n.created_by = $1
                  AND n.id IN (SELECT g.network_id FROM guilds g WHERE g.guild_id = $2 AND g.network_id IS NOT NULL)
                  AND NOT EXISTS (
                      SELECT 1 FROM guilds peer
                      WHERE peer.network_id = n.id AND peer.guild_id <> $2 AND peer.is_active = TRUE
                  )
                "#,
            )
            .bind(uid)
            .bind(*guild_id as i64)
            .fetch_one(pool)
            .await?
        }
    };
    Ok(n)
}

async fn scrub_community_network_creator_refs_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    uid: i64,
    scope: &PrivacyScope,
) -> PrivacyResult<i64> {
    let affected = match scope {
        PrivacyScope::PlatformAll => sqlx::query(
            "UPDATE community_networks SET created_by = NULL, updated_at = utc_now_iso() WHERE created_by = $1",
        )
        .bind(uid)
        .execute(&mut **tx)
        .await?
        .rows_affected(),
        PrivacyScope::Network { network_id, .. } => sqlx::query(
            "UPDATE community_networks SET created_by = NULL, updated_at = utc_now_iso() WHERE created_by = $1 AND id = $2",
        )
        .bind(uid)
        .bind(*network_id)
        .execute(&mut **tx)
        .await?
        .rows_affected(),
        PrivacyScope::Guild { guild_id, .. } => sqlx::query(
            r#"
            UPDATE community_networks n
            SET created_by = NULL,
                updated_at = utc_now_iso()
            WHERE n.created_by = $1
              AND n.id IN (SELECT g.network_id FROM guilds g WHERE g.guild_id = $2 AND g.network_id IS NOT NULL)
              AND NOT EXISTS (
                  SELECT 1 FROM guilds peer
                  WHERE peer.network_id = n.id AND peer.guild_id <> $2 AND peer.is_active = TRUE
              )
            "#,
        )
        .bind(uid)
        .bind(*guild_id as i64)
        .execute(&mut **tx)
        .await?
        .rows_affected(),
    };
    Ok(affected as i64)
}

fn step(
    category: &'static str,
    label: &'static str,
    action: &'static str,
    row_count: i64,
    legal_basis: &'static str,
) -> ErasureStepResult {
    ErasureStepResult {
        category,
        label,
        action,
        action_label: erasure_action_label(action),
        row_count,
        legal_basis,
    }
}

fn finalize_summary(
    scope: &'static str,
    preview: bool,
    steps: Vec<ErasureStepResult>,
) -> ErasureSummary {
    let mut total_deleted = 0;
    let mut total_anonymized = 0;
    let mut total_exempt = 0;
    let mut total_retained_shared = 0;
    for s in &steps {
        match s.action {
            "hard_delete" => total_deleted += s.row_count,
            "anonymize" | "sentinel" => total_anonymized += s.row_count,
            "exempt" => total_exempt += s.row_count,
            "retained_shared_network" => total_retained_shared += s.row_count,
            _ => {}
        }
    }
    ErasureSummary {
        scope,
        preview,
        total_deleted,
        total_anonymized,
        total_exempt,
        total_retained_shared,
        steps,
    }
}

async fn count_guilds_rows(
    pool: &PgPool,
    sql_all: &str,
    sql_guilds: &str,
    uid: i64,
    guild_filter: Option<&[i64]>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match guild_filter {
        Some(gids) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_guilds))
                .bind(uid)
                .bind(gids)
                .fetch_one(pool)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(pool)
                .await?
        }
    };
    Ok(n)
}

async fn count_guilds_rows_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_guilds: &str,
    uid: i64,
    guild_filter: Option<&[i64]>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match guild_filter {
        Some(gids) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_guilds))
                .bind(uid)
                .bind(gids)
                .fetch_one(&mut **tx)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(&mut **tx)
                .await?
        }
    };
    Ok(n)
}

async fn count_scopes_rows(
    pool: &PgPool,
    sql_all: &str,
    sql_scoped: &str,
    uid: i64,
    scope_filter: Option<&[String]>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match scope_filter {
        Some(sks) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_scoped))
                .bind(uid)
                .bind(sks)
                .fetch_one(pool)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(pool)
                .await?
        }
    };
    Ok(n)
}

async fn count_scopes_rows_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_scoped: &str,
    uid: i64,
    scope_filter: Option<&[String]>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match scope_filter {
        Some(sks) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_scoped))
                .bind(uid)
                .bind(sks)
                .fetch_one(&mut **tx)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(&mut **tx)
                .await?
        }
    };
    Ok(n)
}

async fn exec_guilds(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_guilds: &str,
    uid: i64,
    guild_filter: Option<&[i64]>,
) -> PrivacyResult<i64> {
    let affected = match guild_filter {
        Some(gids) => sqlx::query(sqlx::AssertSqlSafe(sql_guilds))
            .bind(uid)
            .bind(gids)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
        None => sqlx::query(sqlx::AssertSqlSafe(sql_all))
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    };
    Ok(affected as i64)
}

async fn exec_scopes(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_scoped: &str,
    uid: i64,
    scope_filter: Option<&[String]>,
) -> PrivacyResult<i64> {
    let affected = match scope_filter {
        Some(sks) => sqlx::query(sqlx::AssertSqlSafe(sql_scoped))
            .bind(uid)
            .bind(sks)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
        None => sqlx::query(sqlx::AssertSqlSafe(sql_all))
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    };
    Ok(affected as i64)
}

async fn count_duel_escrows(
    pool: &PgPool,
    uid: i64,
    guild_filter: Option<&[i64]>,
    tomato_scopes: Option<&[String]>,
    retain_shared_tomato: bool,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match (guild_filter, tomato_scopes) {
        (None, _) => {
            sqlx::query_as(
                "SELECT COUNT(*) FROM tomato_duel_escrows WHERE challenger_id = $1 OR opponent_id = $1",
            )
            .bind(uid)
            .fetch_one(pool)
            .await?
        }
        (Some(gids), _) if retain_shared_tomato => {
            sqlx::query_as(
                "SELECT COUNT(*) FROM tomato_duel_escrows WHERE (challenger_id = $1 OR opponent_id = $1) AND guild_id = ANY($2)",
            )
            .bind(uid)
            .bind(gids)
            .fetch_one(pool)
            .await?
        }
        (Some(gids), Some(sks)) => {
            sqlx::query_as(
                "SELECT COUNT(*) FROM tomato_duel_escrows WHERE (challenger_id = $1 OR opponent_id = $1) AND (guild_id = ANY($2) OR scope_key = ANY($3))",
            )
            .bind(uid)
            .bind(gids)
            .bind(sks)
            .fetch_one(pool)
            .await?
        }
        (Some(gids), None) => {
            sqlx::query_as(
                "SELECT COUNT(*) FROM tomato_duel_escrows WHERE (challenger_id = $1 OR opponent_id = $1) AND guild_id = ANY($2)",
            )
            .bind(uid)
            .bind(gids)
            .fetch_one(pool)
            .await?
        }
    };
    Ok(n)
}

async fn delete_duel_escrows_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    uid: i64,
    guild_filter: Option<&[i64]>,
    tomato_scopes: Option<&[String]>,
    retain_shared_tomato: bool,
) -> PrivacyResult<i64> {
    // Claim escrows before touching either balance, in the same order as settlement.
    // DELETE RETURNING makes a concurrent refund, settlement or erasure a no-op here.
    let rows: Vec<(String, i64, i64, i64, String)> = sqlx::query_as(
        r#"
        DELETE FROM tomato_duel_escrows
        WHERE id IN (
            SELECT id FROM tomato_duel_escrows
            WHERE (challenger_id = $1 OR opponent_id = $1)
              AND ($2::bigint[] IS NULL OR guild_id = ANY($2) OR scope_key = ANY($3::text[]))
            ORDER BY id FOR UPDATE
        )
        RETURNING scope_key, challenger_id, opponent_id, wager_coins, status
        "#,
    )
    .bind(uid)
    .bind(guild_filter)
    .bind(tomato_scopes.filter(|_| !retain_shared_tomato))
    .fetch_all(&mut **tx)
    .await?;
    let mut credits = std::collections::BTreeMap::<(&str, i64), i64>::new();
    for (key, challenger, opponent, amount, status) in &rows {
        if status == "active" {
            for player in [*challenger, *opponent] {
                // A local erasure may preserve both participants' shared balances.
                if player != uid || retain_shared_tomato {
                    let credit = credits.entry((key, player)).or_default();
                    *credit = credit
                        .saturating_add(*amount)
                        .min(crate::db::tomato::MAX_TOMATO_COINS);
                }
            }
        }
    }
    for ((scope, player), amount) in credits {
        sqlx::query(
            "UPDATE tomato_stats SET coins = LEAST(coins + $1, $2), updated_at = utc_now_iso()
             WHERE scope_key = $3 AND user_id = $4",
        )
        .bind(amount)
        .bind(crate::db::tomato::MAX_TOMATO_COINS)
        .bind(scope)
        .bind(player)
        .execute(&mut **tx)
        .await?;
    }
    Ok(rows.len() as i64)
}

/// Serialize privacy-sensitive writes with erasure, including changes across linked servers.
/// Take this before any per-member row locks. Postgres releases the lock at transaction end.
pub async fn lock_member_privacy(
    tx: &mut Transaction<'_, Postgres>,
    user_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('member-privacy:' || $1::bigint::text, 0))",
    )
    .bind(user_id as i64)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Equivalent to lock_member_privacy for a short announcement batch. Always
/// take these in member order, before acquiring the network and guild locks.
pub(crate) async fn lock_member_privacy_batch(
    tx: &mut Transaction<'_, Postgres>,
    user_ids: &[i64],
) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('member-privacy:' || uid::text, 0))
         FROM (SELECT DISTINCT uid FROM UNNEST($1::bigint[]) AS member(uid) ORDER BY uid) AS ordered_ids",
    )
    .bind(user_ids)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Preview platform-wide row counts that `execute_member_erasure` will delete, anonymize, or keep.
pub async fn preview_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    preview_member_erasure_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Preview network-wide row counts for Bot-Owner erasure across a Community Network.
pub async fn preview_network_member_erasure(
    pool: &PgPool,
    network_id: i64,
    user_id: u64,
) -> PrivacyResult<ErasureSummary> {
    let scope = PrivacyScope::for_network(pool, network_id).await?;
    preview_member_erasure_scoped(pool, user_id, &scope).await
}

/// Preview row counts for platform-wide, network-wide, or single-guild right-to-erasure.
pub async fn preview_member_erasure_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<ErasureSummary> {
    let uid = user_id as i64;
    let guild_filter_vec = scope.guild_filter_i64();
    let guild_filter = guild_filter_vec.as_deref();
    let tomato_scopes_vec = scope.tomato_scope_keys();
    let tomato_scopes = tomato_scopes_vec.as_deref();
    let privacy_scopes_vec = scope.privacy_scope_keys();
    let privacy_scopes = privacy_scopes_vec.as_deref();
    let donation_filter_vec = scope.donation_guild_filter_i64();
    let donation_filter = donation_filter_vec.as_deref();

    let retain_shared_tomato = matches!(
        scope,
        PrivacyScope::Guild {
            erase_tomato_scope: false,
            ..
        }
    );
    let retain_shared_privacy = matches!(
        scope,
        PrivacyScope::Guild {
            erase_privacy_scope: false,
            ..
        }
    );
    let retain_shared_donations = matches!(
        scope,
        PrivacyScope::Guild {
            has_shared_givebutter_peers: true,
            ..
        }
    );

    let tomato_inv_cnt = count_scopes_rows(
        pool,
        "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1",
        "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1 AND scope_key = ANY($2)",
        uid,
        tomato_scopes,
    )
    .await?;
    let tomato_stats_cnt = count_scopes_rows(
        pool,
        "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1",
        "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1 AND scope_key = ANY($2)",
        uid,
        tomato_scopes,
    )
    .await?;

    let restrictions_cnt = count_scopes_rows(
        pool,
        "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1",
        "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1 AND scope_key = ANY($2)",
        uid,
        privacy_scopes,
    )
    .await?;
    let consents_cnt = count_scopes_rows(
        pool,
        "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1",
        "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1 AND scope_key = ANY($2)",
        uid,
        privacy_scopes,
    )
    .await?;

    let sessions_cnt = match guild_filter {
        Some(gids) => {
            // Only count sessions that actually hold access grants for the erased guild(s).
            // Never count unrelated zero-grant member-portal or invitable-guild sessions
            // (prevents cross-guild session presence oracles and unintended destruction).
            let (access_n,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*)
                FROM session_guild_access g
                JOIN sessions s ON s.id = g.session_id
                WHERE s.user_id = $1 AND g.guild_id = ANY($2)
                "#,
            )
            .bind(uid)
            .bind(gids)
            .fetch_one(pool)
            .await?;
            access_n
        }
        None => {
            let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions WHERE user_id = $1")
                .bind(uid)
                .fetch_one(pool)
                .await?;
            n
        }
    };

    let (tomato_action, tomato_basis) = if retain_shared_tomato {
        ("retained_shared_network", SHARED_TOMATO_RETAINED_REASON)
    } else {
        ("hard_delete", "Right to erasure")
    };
    let (privacy_action, privacy_basis) = if retain_shared_privacy {
        ("retained_shared_network", SHARED_PRIVACY_RETAINED_REASON)
    } else {
        ("hard_delete", "Right to erasure")
    };
    let (donor_del_action, donor_del_basis) = if retain_shared_donations {
        ("retained_shared_network", SHARED_DONOR_RETAINED_REASON)
    } else {
        ("hard_delete", "Right to erasure")
    };
    let (donor_audit_action, donor_audit_basis) = if retain_shared_donations {
        ("retained_shared_network", SHARED_DONOR_RETAINED_REASON)
    } else {
        (
            "anonymize",
            "Member ID and email hash scrubbed while retaining non-identifying compliance telemetry",
        )
    };

    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM users WHERE user_id = $1",
                "SELECT COUNT(*) FROM users WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "level_coin_rewards_claimed",
            "Level Milestone Bonus Coin Claims",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM level_coin_rewards_claimed WHERE user_id = $1",
                "SELECT COUNT(*) FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "xp_ledger",
            "XP Ledger History",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1",
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "xp_guild_reset_tokens",
            "XP Reset Confirmation Tokens",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM xp_guild_reset_tokens WHERE requested_by = $1",
                "SELECT COUNT(*) FROM xp_guild_reset_tokens WHERE requested_by = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "step_up_confirmation_tokens",
            "Step-Up Re-Confirmation Tokens",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE actor_user_id = $1 OR (action_type = 'session_revoke' AND target_id = $1::text)",
                "SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE (actor_user_id = $1 OR (action_type = 'session_revoke' AND target_id = $1::text)) AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "activity",
            "Message Activity Counts",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM activity WHERE user_id = $1",
                "SELECT COUNT(*) FROM activity WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "graduation_queue",
            "Welcome Wagon Graduation Queue",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM graduation_queue WHERE user_id = $1",
                "SELECT COUNT(*) FROM graduation_queue WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "tomato_inventory",
            "Tomato Game Bag Inventory",
            tomato_action,
            tomato_inv_cnt,
            tomato_basis,
        ),
        step(
            "tomato_stats",
            "Tomato Game Stats & Economy",
            tomato_action,
            tomato_stats_cnt,
            tomato_basis,
        ),
        step(
            "tomato_splatted_states",
            "Active Tomato Splat Status",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_splatted_states WHERE user_id = $1",
                "SELECT COUNT(*) FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "tomato_duel_escrows",
            "Tomato Duel Wager Escrows",
            "hard_delete",
            count_duel_escrows(pool, uid, guild_filter, tomato_scopes, retain_shared_tomato)
                .await?,
            "Right to erasure",
        ),
        step(
            "goose_arsenal",
            "Goose Chaos Special Ammo Arsenal",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM goose_arsenal WHERE member_id = $1",
                "SELECT COUNT(*) FROM goose_arsenal WHERE member_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "goose_activity",
            "Goose Chaos Recent Activity Tracker",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM goose_activity WHERE user_id = $1",
                "SELECT COUNT(*) FROM goose_activity WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_votes",
            "Community Q&A Votes",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM qa_votes WHERE voter_id = $1",
                "SELECT COUNT(*) FROM qa_votes WHERE voter_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_xp_awards",
            "Community Q&A XP Award Records",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM qa_xp_awards WHERE user_id = $1",
                "SELECT COUNT(*) FROM qa_xp_awards WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "member_notes",
            "Staff Member Notes",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM member_notes WHERE user_id = $1",
                "SELECT COUNT(*) FROM member_notes WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "suggestion_votes",
            "Suggestion Box Votes",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM suggestion_votes WHERE voter_id = $1",
                "SELECT COUNT(*) FROM suggestion_votes WHERE voter_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "processing_restrictions",
            "Privacy Opt-Out Records",
            privacy_action,
            restrictions_cnt,
            privacy_basis,
        ),
        step(
            "privacy_consents",
            "Consent Records",
            privacy_action,
            consents_cnt,
            privacy_basis,
        ),
        step(
            "sessions",
            "Active Web Sessions",
            "hard_delete",
            sessions_cnt,
            "Right to erasure",
        ),
        step(
            "donor_member_links",
            "Givebutter Supporter Donor Links",
            donor_del_action,
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1",
                "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1 AND guild_id = ANY($2)",
                uid,
                donation_filter,
            )
            .await?,
            donor_del_basis,
        ),
        step(
            "donation_claim_challenges",
            "Donation Claim Verification Challenges",
            donor_del_action,
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1",
                "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = ANY($2)",
                uid,
                donation_filter,
            )
            .await?,
            donor_del_basis,
        ),
        step(
            "member_profiles",
            "Member Profile & Birthday",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM member_profiles WHERE user_id = $1",
                "SELECT COUNT(*) FROM member_profiles WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "birthday_announcement_log",
            "Birthday Announcement History",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM birthday_announcement_log WHERE user_id = $1",
                "SELECT COUNT(*) FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "onboarding_census_responses",
            "Onboarding Census Responses",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM onboarding_census_responses WHERE user_id = $1",
                "SELECT COUNT(*) FROM onboarding_census_responses WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "welcome_queue_items",
            "Welcome Queue Records",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM welcome_queue_items WHERE user_id = $1",
                "SELECT COUNT(*) FROM welcome_queue_items WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "onboarding_checkin_dms",
            "Onboarding Check-In DM History",
            "hard_delete",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM onboarding_checkin_dms WHERE user_id = $1",
                "SELECT COUNT(*) FROM onboarding_checkin_dms WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "onboarding_staff_actor_refs",
            "Onboarding Staff Actor References",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM welcome_queue_items WHERE user_id <> $1 AND (claimed_by = $1 OR engaged_by = $1 OR escalated_by = $1)",
                "SELECT COUNT(*) FROM welcome_queue_items WHERE user_id <> $1 AND (claimed_by = $1 OR engaged_by = $1 OR escalated_by = $1) AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM self_role_groups WHERE created_by = $1",
                    "SELECT COUNT(*) FROM self_role_groups WHERE created_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM onboarding_census_categories WHERE created_by = $1",
                    "SELECT COUNT(*) FROM onboarding_census_categories WHERE created_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM rehearsal_staged_actions WHERE created_by = $1::text",
                    "SELECT COUNT(*) FROM rehearsal_staged_actions WHERE created_by = $1::text AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?,
            "Staff actor IDs scrubbed while preserving server onboarding configuration",
        ),
        step(
            "scheduled_messages",
            "Scheduled Announcements Authored",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM scheduled_messages WHERE created_by = $1",
                "SELECT COUNT(*) FROM scheduled_messages WHERE created_by = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Creator ID removed while preserving server announcement schedule",
        ),
        step(
            "xp_ledger_actor_refs",
            "XP Ledger Staff Actor References",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id <> $1 AND (actor_id = $1 OR strpos(reason, '[admin:' || $1::text || ']') > 0)",
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id <> $1 AND (actor_id = $1 OR strpos(reason, '[admin:' || $1::text || ']') > 0) AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Admin actor ID scrubbed while preserving immutable member XP ledger",
        ),
        step(
            "staff_actor_refs",
            "Staff Authored Notes & Moderation/Community Actor References",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM member_notes WHERE user_id <> $1 AND author_id = $1",
                "SELECT COUNT(*) FROM member_notes WHERE user_id <> $1 AND author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM ask_mod_threads WHERE claimed_by = $1 OR closed_by = $1",
                    "SELECT COUNT(*) FROM ask_mod_threads WHERE (claimed_by = $1 OR closed_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM moderation_case_comments WHERE author_id = $1",
                    "SELECT COUNT(*) FROM moderation_case_comments WHERE author_id = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM qa_questions WHERE moderated_by = $1 OR closed_by = $1",
                    "SELECT COUNT(*) FROM qa_questions WHERE (moderated_by = $1 OR closed_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM qa_answers WHERE moderated_by = $1",
                    "SELECT COUNT(*) FROM qa_answers WHERE moderated_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM suggestions WHERE moderated_by = $1 OR status_updated_by = $1",
                    "SELECT COUNT(*) FROM suggestions WHERE (moderated_by = $1 OR status_updated_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM moderation_appeals WHERE original_moderator_id = $1 OR reviewer_id = $1",
                    "SELECT COUNT(*) FROM moderation_appeals WHERE (original_moderator_id = $1 OR reviewer_id = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM safety_flag_restrictions WHERE moderator_id = $1 OR lifted_by = $1",
                    "SELECT COUNT(*) FROM safety_flag_restrictions WHERE (moderator_id = $1 OR lifted_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM automod_rule_proposals WHERE proposed_by = $1 OR reviewed_by = $1",
                    "SELECT COUNT(*) FROM automod_rule_proposals WHERE (proposed_by = $1 OR reviewed_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM warnings WHERE (user_id IS NOT NULL AND moderator_id = $1) OR resolved_by = $1",
                    "SELECT COUNT(*) FROM warnings WHERE ((user_id IS NOT NULL AND moderator_id = $1) OR resolved_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM moderation_logs WHERE moderator_id = $1 OR voided_by = $1",
                    "SELECT COUNT(*) FROM moderation_logs WHERE (moderator_id = $1 OR voided_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM temp_bans WHERE moderator_id = $1",
                    "SELECT COUNT(*) FROM temp_bans WHERE moderator_id = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM channel_locks WHERE locked_by = $1",
                    "SELECT COUNT(*) FROM channel_locks WHERE locked_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM moderation_templates WHERE created_by = $1",
                    "SELECT COUNT(*) FROM moderation_templates WHERE created_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM automod_rules WHERE created_by = $1",
                    "SELECT COUNT(*) FROM automod_rules WHERE created_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM raid_mode_state WHERE activated_by = $1",
                    "SELECT COUNT(*) FROM raid_mode_state WHERE activated_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM qa_categories WHERE created_by = $1",
                    "SELECT COUNT(*) FROM qa_categories WHERE created_by = $1 AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_community_network_creator_refs(pool, uid, scope).await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM donor_member_links WHERE member_id <> $1 AND (linked_by = $1 OR verified_by = $1 OR revoked_by = $1)",
                    "SELECT COUNT(*) FROM donor_member_links WHERE member_id <> $1 AND (linked_by = $1 OR verified_by = $1 OR revoked_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_guilds_rows(
                    pool,
                    "SELECT COUNT(*) FROM data_subject_requests WHERE identity_verified_by = $1 OR completed_by = $1",
                    "SELECT COUNT(*) FROM data_subject_requests WHERE (identity_verified_by = $1 OR completed_by = $1) AND guild_id = ANY($2)",
                    uid,
                    guild_filter,
                )
                .await?
                + count_flag_notify_user_refs(pool, user_id, guild_filter).await?,
            "Staff actor IDs scrubbed while preserving server moderation and community records",
        ),
        step(
            "channel_flag_reports",
            "Channel Safety Flag Reports Filed",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM warnings WHERE user_id IS NULL AND moderator_id = $1",
                "SELECT COUNT(*) FROM warnings WHERE user_id IS NULL AND moderator_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Reporter ID scrubbed while preserving server channel safety history",
        ),
        step(
            "qa_questions",
            "Community Q&A Questions",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM qa_questions WHERE author_id = $1",
                "SELECT COUNT(*) FROM qa_questions WHERE author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "qa_answers",
            "Community Q&A Answers",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM qa_answers WHERE author_id = $1",
                "SELECT COUNT(*) FROM qa_answers WHERE author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "suggestions",
            "Suggestion Box Submissions",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM suggestions WHERE author_id = $1",
                "SELECT COUNT(*) FROM suggestions WHERE author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_threads",
            "Ask a Mod Inquiries",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_threads WHERE author_id = $1",
                "SELECT COUNT(*) FROM ask_mod_threads WHERE author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_messages",
            "Ask a Mod Messages",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_messages m
                 WHERE m.author_id = $1
                    OR EXISTS (
                        SELECT 1 FROM ask_mod_threads t
                        WHERE t.id = m.inquiry_id AND t.author_id = $1
                    )",
                "SELECT COUNT(*) FROM ask_mod_messages m
                 WHERE (m.author_id = $1 AND m.guild_id = ANY($2))
                    OR EXISTS (
                        SELECT 1 FROM ask_mod_threads t
                        WHERE t.id = m.inquiry_id AND t.author_id = $1 AND t.guild_id = ANY($2)
                    )",
                uid,
                guild_filter,
            )
            .await?,
            "Text and attachments redacted across member messages and replies inside erased private inquiries",
        ),
        step(
            "goose_rampages",
            "Goose Rampage Credits (Summoner, Nemesis, Champion)",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM goose_rampages WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1",
                "SELECT COUNT(*) FROM goose_rampages WHERE (harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1) AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "goose_actions",
            "Goose Rampage Action Log",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM goose_actions WHERE actor_id = $1 OR target_id = $1",
                "SELECT COUNT(*) FROM goose_actions WHERE (actor_id = $1 OR target_id = $1) AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "donation_claim_audit_events",
            "Donation Claim Audit Trail",
            donor_audit_action,
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1",
                "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1 AND guild_id = ANY($2)",
                uid,
                donation_filter,
            )
            .await?,
            donor_audit_basis,
        ),
        step(
            "moderation_appeals",
            "Moderation Appeal Submissions",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM moderation_appeals WHERE appellant_id = $1",
                "SELECT COUNT(*) FROM moderation_appeals WHERE appellant_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Appeal reason redacted and appellant ID removed while preserving case outcome",
        ),
        step(
            "safety_flag_abuse_events",
            "Safety Flag Anti-Abuse Telemetry",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM safety_flag_abuse_events WHERE user_id = $1",
                "SELECT COUNT(*) FROM safety_flag_abuse_events WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Member ID and summary redacted while preserving aggregate anti-abuse telemetry",
        ),
        step(
            "rehearsal_shadow_events",
            "Rehearsal Shadow Observation Events",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM rehearsal_shadow_events WHERE actor_user_id = $1",
                "SELECT COUNT(*) FROM rehearsal_shadow_events WHERE actor_user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Member identifiers and simulated details scrubbed while preserving aggregate rehearsal counts",
        ),
        step(
            "warnings",
            "Safety Flags & Warnings",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM warnings WHERE user_id = $1",
                "SELECT COUNT(*) FROM warnings WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
        step(
            "moderation_logs",
            "Moderation Audit Trail",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1",
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
        step(
            "temp_bans",
            "Temporary Ban Records",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1",
                "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and active ban enforcement",
        ),
        step(
            "safety_flag_restrictions",
            "Safety Flag Restriction Records",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM safety_flag_restrictions WHERE user_id = $1",
                "SELECT COUNT(*) FROM safety_flag_restrictions WHERE user_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and flag abuse prevention",
        ),
        step(
            "admin_audit_actor_refs",
            "Admin Audit Log Staff Actor References",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM admin_audit_logs WHERE actor_id = $1",
                "SELECT COUNT(*) FROM admin_audit_logs WHERE actor_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Staff actor ID and display name scrubbed while preserving immutable audit trail",
        ),
        step(
            "admin_audit_target_non_exempt",
            "Admin Audit Log Non-Exempt Target References",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category NOT IN ('moderation', 'automod', 'privacy')",
                "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category NOT IN ('moderation', 'automod', 'privacy') AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Member identifiers scrubbed from non-exempt administrative audit entries",
        ),
        step(
            "data_subject_requests_closed_pii",
            "Finalized Data Subject Request PII",
            "anonymize",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM data_subject_requests
                 WHERE discord_user_id = $1
                   AND status IN ('completed', 'rejected')
                   AND (discord_username IS NOT NULL OR (requester_notes <> '' AND requester_notes <> '[redacted]'))",
                "SELECT COUNT(*) FROM data_subject_requests
                 WHERE discord_user_id = $1
                   AND status IN ('completed', 'rejected')
                   AND (discord_username IS NOT NULL OR (requester_notes <> '' AND requester_notes <> '[redacted]'))
                   AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Discord username and requester notes scrubbed on finalized DSRs awaiting compliance archiving",
        ),
        step(
            "data_subject_requests_active",
            "Active Data Subject Requests",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM data_subject_requests
                 WHERE discord_user_id = $1 AND status IN ('pending', 'in_progress')",
                "SELECT COUNT(*) FROM data_subject_requests
                 WHERE discord_user_id = $1 AND status IN ('pending', 'in_progress') AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained under GDPR Art. 17(3)(b) while the active request is being fulfilled (auto-scrubbed after 90 days if abandoned)",
        ),
        step(
            "donation_records",
            "Financial Donation Ledger (donor_email_hash / masked_email)",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM donation_records d
                 WHERE d.donor_email_hash IS NOT NULL
                   AND EXISTS (
                       SELECT 1 FROM donor_member_links l
                       WHERE l.member_id = $1
                         AND l.guild_id = d.guild_id
                         AND l.donor_email_hash = d.donor_email_hash
                         AND (l.status = 'verified' OR l.verified_at IS NOT NULL)
                   )",
                "SELECT COUNT(*) FROM donation_records d
                 WHERE d.guild_id = ANY($2)
                   AND d.donor_email_hash IS NOT NULL
                   AND EXISTS (
                       SELECT 1 FROM donor_member_links l
                       WHERE l.member_id = $1
                         AND l.guild_id = d.guild_id
                         AND l.donor_email_hash = d.donor_email_hash
                         AND (l.status = 'verified' OR l.verified_at IS NOT NULL)
                   )",
                uid,
                donation_filter,
            )
            .await?,
            "Retained under GDPR Art. 17(3)(b) financial/accounting obligations (donor_email_hash and masked_email remain unlinked from your Discord account after supporter links are erased)",
        ),
        step(
            "admin_audit_target_exempt",
            "Admin Audit Log Safety & Privacy Compliance Entries",
            "exempt",
            count_guilds_rows(
                pool,
                "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category IN ('moderation', 'automod', 'privacy')",
                "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category IN ('moderation', 'automod', 'privacy') AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and legal compliance accountability",
        ),
    ];

    Ok(finalize_summary(scope.label(), true, steps))
}

/// Atomically execute right-to-erasure inside an existing PostgreSQL transaction under `scope`
/// with explicit execution options (such as preserving the caller's own member session during
/// guild-scoped self-erasure) and full post-commit cleanup metadata.
pub(crate) async fn execute_member_erasure_in_tx_with_options(
    tx: &mut Transaction<'_, Postgres>,
    user_id: u64,
    scope: &PrivacyScope,
    options: ErasureExecutionOptions<'_>,
) -> PrivacyResult<ErasureExecutionOutcome> {
    lock_member_privacy(tx, user_id).await?;
    let uid = user_id as i64;
    let guild_filter_vec = scope.guild_filter_i64();
    let guild_filter = guild_filter_vec.as_deref();
    let tomato_scopes_vec = scope.tomato_scope_keys();
    let tomato_scopes = tomato_scopes_vec.as_deref();
    let privacy_scopes_vec = scope.privacy_scope_keys();
    let privacy_scopes = privacy_scopes_vec.as_deref();
    let donation_filter_vec = scope.donation_guild_filter_i64();
    let donation_filter = donation_filter_vec.as_deref();

    let retain_shared_tomato = matches!(
        scope,
        PrivacyScope::Guild {
            erase_tomato_scope: false,
            ..
        }
    );
    let retain_shared_privacy = matches!(
        scope,
        PrivacyScope::Guild {
            erase_privacy_scope: false,
            ..
        }
    );
    let retain_shared_donations = matches!(
        scope,
        PrivacyScope::Guild {
            has_shared_givebutter_peers: true,
            ..
        }
    );

    let del_duel_escrows =
        delete_duel_escrows_in_tx(tx, uid, guild_filter, tomato_scopes, retain_shared_tomato)
            .await?;

    // An unfinished onboarding batch must not restore the erased approval on retry.
    exec_guilds(
        tx,
        "DELETE FROM onboarding_backfill_targets WHERE user_id = $1",
        "DELETE FROM onboarding_backfill_targets WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_users = exec_guilds(
        tx,
        "DELETE FROM users WHERE user_id = $1",
        "DELETE FROM users WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_level_coin_claims = exec_guilds(
        tx,
        "DELETE FROM level_coin_rewards_claimed WHERE user_id = $1",
        "DELETE FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'on'")
        .execute(&mut **tx)
        .await?;
    let del_xp_ledger = exec_guilds(
        tx,
        "DELETE FROM xp_ledger WHERE user_id = $1",
        "DELETE FROM xp_ledger WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let anon_xp_ledger_actor = exec_guilds(
        tx,
        "UPDATE xp_ledger
         SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END,
             reason = REPLACE(reason, '[admin:' || $1::text || ']', '[admin:redacted]')
         WHERE actor_id = $1 OR strpos(reason, '[admin:' || $1::text || ']') > 0",
        "UPDATE xp_ledger
         SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END,
             reason = REPLACE(reason, '[admin:' || $1::text || ']', '[admin:redacted]')
         WHERE (actor_id = $1 OR strpos(reason, '[admin:' || $1::text || ']') > 0)
           AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'off'")
        .execute(&mut **tx)
        .await?;

    let del_xp_reset_tokens = exec_guilds(
        tx,
        "DELETE FROM xp_guild_reset_tokens WHERE requested_by = $1",
        "DELETE FROM xp_guild_reset_tokens WHERE requested_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_step_up_tokens = exec_guilds(
        tx,
        "DELETE FROM step_up_confirmation_tokens WHERE actor_user_id = $1 OR (action_type = 'session_revoke' AND target_id = $1::text)",
        "DELETE FROM step_up_confirmation_tokens WHERE (actor_user_id = $1 OR (action_type = 'session_revoke' AND target_id = $1::text)) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_activity = exec_guilds(
        tx,
        "DELETE FROM activity WHERE user_id = $1",
        "DELETE FROM activity WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let _ = exec_guilds(
        tx,
        "UPDATE graduation_queue SET requested_by = NULL WHERE requested_by = $1",
        "UPDATE graduation_queue SET requested_by = NULL WHERE requested_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_grad = exec_guilds(
        tx,
        "DELETE FROM graduation_queue WHERE user_id = $1",
        "DELETE FROM graduation_queue WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let (tomato_inv_cnt, tomato_stats_cnt, tomato_action, tomato_basis) = if retain_shared_tomato {
        let inv = count_scopes_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1",
            "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            tomato_scopes,
        )
        .await?;
        let stats = count_scopes_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1",
            "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            tomato_scopes,
        )
        .await?;
        (
            inv,
            stats,
            "retained_shared_network",
            SHARED_TOMATO_RETAINED_REASON,
        )
    } else {
        let inv = exec_scopes(
            tx,
            "DELETE FROM tomato_inventory WHERE user_id = $1",
            "DELETE FROM tomato_inventory WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            tomato_scopes,
        )
        .await?;
        let stats = exec_scopes(
            tx,
            "DELETE FROM tomato_stats WHERE user_id = $1",
            "DELETE FROM tomato_stats WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            tomato_scopes,
        )
        .await?;
        (inv, stats, "hard_delete", "Right to erasure")
    };

    let deleted_splatted_guilds: Vec<(i64,)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "DELETE FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = ANY($2) RETURNING guild_id",
        )
        .bind(uid)
        .bind(gids)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM tomato_splatted_states WHERE user_id = $1 RETURNING guild_id",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_splatted = deleted_splatted_guilds.len() as i64;
    let splatted_guilds: Vec<u64> = deleted_splatted_guilds
        .into_iter()
        .filter_map(|(gid,)| from_db_id(gid).map(|nz| nz.get()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let del_goose_arsenal = exec_guilds(
        tx,
        "DELETE FROM goose_arsenal WHERE member_id = $1",
        "DELETE FROM goose_arsenal WHERE member_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_goose_activity = exec_guilds(
        tx,
        "DELETE FROM goose_activity WHERE user_id = $1",
        "DELETE FROM goose_activity WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Delete Q&A votes and recompute cached vote_score on every affected question/answer in the same tx.
    let deleted_qa_votes: Vec<(String, i64)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "DELETE FROM qa_votes WHERE voter_id = $1 AND guild_id = ANY($2) RETURNING target_type, target_id",
        )
        .bind(uid)
        .bind(gids)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM qa_votes WHERE voter_id = $1 RETURNING target_type, target_id",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_qa_votes = deleted_qa_votes.len() as i64;

    let mut affected_qa_questions = BTreeSet::new();
    let mut affected_qa_answers = BTreeSet::new();
    for (target_type, target_id) in deleted_qa_votes {
        match target_type.as_str() {
            "question" => {
                affected_qa_questions.insert(target_id);
            }
            "answer" => {
                affected_qa_answers.insert(target_id);
            }
            _ => {}
        }
    }
    if !affected_qa_questions.is_empty() {
        let q_ids: Vec<i64> = affected_qa_questions.into_iter().collect();
        sqlx::query(
            r#"
            UPDATE qa_questions q
            SET vote_score = COALESCE((
                SELECT SUM(v.value)::bigint
                FROM qa_votes v
                WHERE v.target_type = 'question' AND v.target_id = q.id
            ), 0)
            WHERE q.id = ANY($1)
            "#,
        )
        .bind(&q_ids)
        .execute(&mut **tx)
        .await?;
    }
    if !affected_qa_answers.is_empty() {
        let a_ids: Vec<i64> = affected_qa_answers.into_iter().collect();
        sqlx::query(
            r#"
            UPDATE qa_answers a
            SET vote_score = COALESCE((
                SELECT SUM(v.value)::bigint
                FROM qa_votes v
                WHERE v.target_type = 'answer' AND v.target_id = a.id
            ), 0)
            WHERE a.id = ANY($1)
            "#,
        )
        .bind(&a_ids)
        .execute(&mut **tx)
        .await?;
    }

    let del_qa_xp_awards = exec_guilds(
        tx,
        "DELETE FROM qa_xp_awards WHERE user_id = $1",
        "DELETE FROM qa_xp_awards WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_member_notes = exec_guilds(
        tx,
        "DELETE FROM member_notes WHERE user_id = $1",
        "DELETE FROM member_notes WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_member_notes_author = exec_guilds(
        tx,
        "UPDATE member_notes SET author_id = 0, author_name = '[erased]' WHERE author_id = $1",
        "UPDATE member_notes SET author_id = 0, author_name = '[erased]' WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Delete Suggestion votes and recompute cached tallies in the same tx.
    let deleted_sug_votes: Vec<(i64,)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "DELETE FROM suggestion_votes WHERE voter_id = $1 AND guild_id = ANY($2) RETURNING suggestion_id",
        )
        .bind(uid)
        .bind(gids)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM suggestion_votes WHERE voter_id = $1 RETURNING suggestion_id",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_sug_votes = deleted_sug_votes.len() as i64;

    if !deleted_sug_votes.is_empty() {
        let s_ids: Vec<i64> = deleted_sug_votes
            .into_iter()
            .map(|(id,)| id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        sqlx::query(
            r#"
            UPDATE suggestions s
            SET upvotes = COALESCE((
                    SELECT COUNT(*)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id AND v.value = 1
                ), 0),
                downvotes = COALESCE((
                    SELECT COUNT(*)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id AND v.value = -1
                ), 0),
                vote_score = COALESCE((
                    SELECT SUM(v.value)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id
                ), 0)
            WHERE s.id = ANY($1)
            "#,
        )
        .bind(&s_ids)
        .execute(&mut **tx)
        .await?;
    }

    let (restrictions_cnt, consents_cnt, privacy_action, privacy_basis) = if retain_shared_privacy {
        let r = count_scopes_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1",
            "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            privacy_scopes,
        )
        .await?;
        let c = count_scopes_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1",
            "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            privacy_scopes,
        )
        .await?;
        (
            r,
            c,
            "retained_shared_network",
            SHARED_PRIVACY_RETAINED_REASON,
        )
    } else {
        let _ = exec_scopes(
            tx,
            "UPDATE processing_restrictions SET lifted_by = NULL WHERE lifted_by = $1",
            "UPDATE processing_restrictions SET lifted_by = NULL WHERE lifted_by = $1 AND scope_key = ANY($2)",
            uid,
            privacy_scopes,
        )
        .await?;
        let r = exec_scopes(
            tx,
            "DELETE FROM processing_restrictions WHERE user_id = $1",
            "DELETE FROM processing_restrictions WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            privacy_scopes,
        )
        .await?;
        let c = exec_scopes(
            tx,
            "DELETE FROM privacy_consents WHERE user_id = $1",
            "DELETE FROM privacy_consents WHERE user_id = $1 AND scope_key = ANY($2)",
            uid,
            privacy_scopes,
        )
        .await?;
        (r, c, "hard_delete", "Right to erasure")
    };

    let (del_sessions, session_cleared) = match guild_filter {
        Some(gids) => {
            let excluded_gids: Vec<String> = gids.iter().map(|gid| gid.to_string()).collect();
            let preserve_sid = options.preserve_session_id.filter(|s| !s.is_empty());

            // 1. Delete guild access for all sessions EXCEPT any explicitly preserved self-erasure session.
            let touched_session_ids: Vec<String> = match preserve_sid {
                Some(keep_sid) => {
                    sqlx::query_scalar(
                        r#"
                    DELETE FROM session_guild_access
                    WHERE guild_id = ANY($2)
                      AND session_id IN (
                          SELECT id FROM sessions WHERE user_id = $1 AND id <> $3
                      )
                    RETURNING session_id
                    "#,
                    )
                    .bind(uid)
                    .bind(gids)
                    .bind(keep_sid)
                    .fetch_all(&mut **tx)
                    .await?
                }
                None => {
                    sqlx::query_scalar(
                        r#"
                    DELETE FROM session_guild_access
                    WHERE guild_id = ANY($2)
                      AND session_id IN (SELECT id FROM sessions WHERE user_id = $1)
                    RETURNING session_id
                    "#,
                    )
                    .bind(uid)
                    .bind(gids)
                    .fetch_all(&mut **tx)
                    .await?
                }
            };

            let removed_other_sessions = if touched_session_ids.is_empty() {
                0
            } else {
                let removed_access = touched_session_ids.len() as i64;
                let mut unique_touched_ids = touched_session_ids;
                unique_touched_ids.sort();
                unique_touched_ids.dedup();

                // Delete orphaned `sessions` rows carrying user PII ONLY among sessions whose
                // guild access for `gids` was actually removed above (and only when no remaining
                // guild access rows or other invitable guilds exist), never destroying unrelated
                // member-portal or invitable-guild staff sessions.
                let orphan_candidates: Vec<(String, Option<String>)> = sqlx::query_as(
                    r#"
                    SELECT s.id, s.manageable_guilds_json
                    FROM sessions s
                    WHERE s.user_id = $1
                      AND s.id = ANY($2)
                      AND NOT EXISTS (
                          SELECT 1 FROM session_guild_access g WHERE g.session_id = s.id
                      )
                    "#,
                )
                .bind(uid)
                .bind(&unique_touched_ids)
                .fetch_all(&mut **tx)
                .await?;

                let orphan_ids_to_delete: Vec<String> = orphan_candidates
                    .into_iter()
                    .filter(|(_, mg_json)| {
                        !has_remaining_manageable_guilds_outside(mg_json.as_deref(), &excluded_gids)
                    })
                    .map(|(sid, _)| sid)
                    .collect();

                let removed_orphan_sessions = if orphan_ids_to_delete.is_empty() {
                    0
                } else {
                    sqlx::query("DELETE FROM sessions WHERE id = ANY($1)")
                        .bind(&orphan_ids_to_delete)
                        .execute(&mut **tx)
                        .await?
                        .rows_affected() as i64
                };

                // For any surviving touched multi-guild session, durably record per-guild
                // revocations so live Discord role checks cannot silently re-hydrate access for
                // the erased guild(s). Never write revocations for untouched sessions or the
                // preserved self-erasure session.
                let _ = sqlx::query(
                    r#"
                    INSERT INTO session_guild_revocations (session_id, guild_id, revoked_at)
                    SELECT s.id, g.gid, utc_now_iso()
                    FROM sessions s
                    CROSS JOIN UNNEST($2::bigint[]) AS g(gid)
                    WHERE s.user_id = $1
                      AND s.id = ANY($3)
                    ON CONFLICT (session_id, guild_id) DO UPDATE SET
                        revoked_at = utc_now_iso()
                    "#,
                )
                .bind(uid)
                .bind(gids)
                .bind(&unique_touched_ids)
                .execute(&mut **tx)
                .await?;

                removed_access.max(removed_orphan_sessions)
            };

            // 2. Strip erased guild IDs from `manageable_guilds_json` on ALL surviving sessions (`PRIV-04`).
            let surviving_mg_rows: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT id, manageable_guilds_json FROM sessions WHERE user_id = $1 AND manageable_guilds_json IS NOT NULL FOR UPDATE",
            )
            .bind(uid)
            .fetch_all(&mut **tx)
            .await?;
            for (sid, raw_mg) in surviving_mg_rows {
                if let Some(updated_mg) =
                    strip_guilds_from_manageable_guilds_json(raw_mg.as_deref(), &excluded_gids)
                {
                    sqlx::query("UPDATE sessions SET manageable_guilds_json = $2 WHERE id = $1")
                        .bind(&sid)
                        .bind(&updated_mg)
                        .execute(&mut **tx)
                        .await?;
                }
            }

            // 3. When preserving the caller's active session during guild-scoped self-erasure
            //    (`PRIV-07`), keep the session row alive as a `member` session (strip staff grants
            //    for the erased guild(s) without inserting `session_guild_revocations`).
            let (stripped_preserved_staff, cleared) = if let Some(keep_sid) = preserve_sid {
                let kept_session: Option<(Option<String>,)> = sqlx::query_as(
                    "SELECT manageable_guilds_json FROM sessions WHERE id = $1 AND user_id = $2",
                )
                .bind(keep_sid)
                .bind(uid)
                .fetch_optional(&mut **tx)
                .await?;

                if let Some((remaining_mg,)) = kept_session {
                    let stripped_grants = sqlx::query(
                        r#"
                        UPDATE session_guild_access
                        SET is_admin = FALSE,
                            is_moderator = FALSE,
                            is_welcome_wagon = FALSE,
                            updated_at = utc_now_iso()
                        WHERE session_id = $1
                          AND guild_id = ANY($2)
                          AND (is_admin OR is_moderator OR is_welcome_wagon)
                        "#,
                    )
                    .bind(keep_sid)
                    .bind(gids)
                    .execute(&mut **tx)
                    .await?
                    .rows_affected() as i64;

                    let (remaining_staff_grants,): (i64,) = sqlx::query_as(
                        r#"
                        SELECT COUNT(*)
                        FROM session_guild_access
                        WHERE session_id = $1
                          AND (is_admin OR is_moderator OR is_welcome_wagon)
                        "#,
                    )
                    .bind(keep_sid)
                    .fetch_one(&mut **tx)
                    .await?;

                    let has_other_manageable = has_remaining_manageable_guilds_outside(
                        remaining_mg.as_deref(),
                        &excluded_gids,
                    );

                    if remaining_staff_grants == 0 && !has_other_manageable {
                        let _ = sqlx::query(
                            r#"
                            UPDATE sessions
                            SET is_admin = FALSE,
                                is_moderator = FALSE,
                                is_welcome_wagon = FALSE,
                                session_scope = 'member'
                            WHERE id = $1 AND user_id = $2
                            "#,
                        )
                        .bind(keep_sid)
                        .bind(uid)
                        .execute(&mut **tx)
                        .await?;
                    } else if scope.includes_primary_guild() {
                        let _ = sqlx::query(
                            r#"
                            UPDATE sessions
                            SET is_admin = FALSE,
                                is_moderator = FALSE,
                                is_welcome_wagon = FALSE
                            WHERE id = $1 AND user_id = $2
                            "#,
                        )
                        .bind(keep_sid)
                        .bind(uid)
                        .execute(&mut **tx)
                        .await?;
                    }

                    (stripped_grants, false)
                } else {
                    (0, true)
                }
            } else {
                (0, false)
            };

            (removed_other_sessions + stripped_preserved_staff, cleared)
        }
        None => {
            let deleted = sqlx::query("DELETE FROM sessions WHERE user_id = $1")
                .bind(uid)
                .execute(&mut **tx)
                .await?
                .rows_affected() as i64;
            (deleted, true)
        }
    };

    // Count financial donation_records matched via verified/previously-verified donor links
    // BEFORE deleting `donor_member_links`, so the erasure receipt explicitly discloses retained
    // `donor_email_hash` / `masked_email` accounting records (`PRIV-04`).
    let exempt_donation_records = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM donation_records d
         WHERE d.donor_email_hash IS NOT NULL
           AND EXISTS (
               SELECT 1 FROM donor_member_links l
               WHERE l.member_id = $1
                 AND l.guild_id = d.guild_id
                 AND l.donor_email_hash = d.donor_email_hash
                 AND (l.status = 'verified' OR l.verified_at IS NOT NULL)
           )",
        "SELECT COUNT(*) FROM donation_records d
         WHERE d.guild_id = ANY($2)
           AND d.donor_email_hash IS NOT NULL
           AND EXISTS (
               SELECT 1 FROM donor_member_links l
               WHERE l.member_id = $1
                 AND l.guild_id = d.guild_id
                 AND l.donor_email_hash = d.donor_email_hash
                 AND (l.status = 'verified' OR l.verified_at IS NOT NULL)
           )",
        uid,
        donation_filter,
    )
    .await?;

    let (
        donor_links_cnt,
        donation_challenges_cnt,
        donation_audit_cnt,
        donor_del_action,
        donor_del_basis,
        donor_audit_action,
        donor_audit_basis,
        verified_donor_guilds,
    ) = if retain_shared_donations {
        let links = count_guilds_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1",
            "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1 AND guild_id = ANY($2)",
            uid,
            donation_filter,
        )
        .await?;
        let challenges = count_guilds_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1",
            "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = ANY($2)",
            uid,
            donation_filter,
        )
        .await?;
        let audits = count_guilds_rows_in_tx(
            tx,
            "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1",
            "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1 AND guild_id = ANY($2)",
            uid,
            donation_filter,
        )
        .await?;
        (
            links,
            challenges,
            audits,
            "retained_shared_network",
            SHARED_DONOR_RETAINED_REASON,
            "retained_shared_network",
            SHARED_DONOR_RETAINED_REASON,
            Vec::new(),
        )
    } else {
        let deleted_donor_links: Vec<(i64, String)> = match donation_filter {
            Some(gids) => sqlx::query_as(
                "DELETE FROM donor_member_links WHERE member_id = $1 AND guild_id = ANY($2) RETURNING guild_id, status",
            )
            .bind(uid)
            .bind(gids)
            .fetch_all(&mut **tx)
            .await?,
            None => sqlx::query_as(
                "DELETE FROM donor_member_links WHERE member_id = $1 RETURNING guild_id, status",
            )
            .bind(uid)
            .fetch_all(&mut **tx)
            .await?,
        };
        let links = deleted_donor_links.len() as i64;
        let had_verified = deleted_donor_links
            .iter()
            .any(|(_, status)| status == "verified");

        let mut donor_gids: BTreeSet<u64> = deleted_donor_links
            .into_iter()
            .filter(|(_, status)| status == "verified")
            .filter_map(|(gid, _)| from_db_id(gid).map(|nz| nz.get()))
            .collect();
        if had_verified {
            match scope {
                PrivacyScope::Network {
                    givebutter_participating_guild_ids,
                    ..
                } => {
                    for &g in givebutter_participating_guild_ids {
                        donor_gids.insert(g);
                    }
                }
                PrivacyScope::PlatformAll => {
                    let participating =
                        crate::db::guilds::list_givebutter_participating_guild_ids_exec(
                            &mut **tx, None,
                        )
                        .await?;
                    for g in participating {
                        donor_gids.insert(g);
                    }
                }
                PrivacyScope::Guild { .. } => {}
            }
        }

        let challenges = exec_guilds(
            tx,
            "DELETE FROM donation_claim_challenges WHERE member_id = $1",
            "DELETE FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = ANY($2)",
            uid,
            donation_filter,
        )
        .await?;

        let audits = exec_guilds(
            tx,
            "UPDATE donation_claim_audit_events SET member_id = NULL, email_hash = NULL WHERE member_id = $1",
            "UPDATE donation_claim_audit_events SET member_id = NULL, email_hash = NULL WHERE member_id = $1 AND guild_id = ANY($2)",
            uid,
            donation_filter,
        )
        .await?;

        (
            links,
            challenges,
            audits,
            "hard_delete",
            "Right to erasure",
            "anonymize",
            "Member ID and email hash scrubbed while retaining non-identifying compliance telemetry",
            donor_gids.into_iter().collect(),
        )
    };

    let del_member_profiles = exec_guilds(
        tx,
        "DELETE FROM member_profiles WHERE user_id = $1",
        "DELETE FROM member_profiles WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_birthday_logs = exec_guilds(
        tx,
        "DELETE FROM birthday_announcement_log WHERE user_id = $1",
        "DELETE FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_census_responses = exec_guilds(
        tx,
        "DELETE FROM onboarding_census_responses WHERE user_id = $1",
        "DELETE FROM onboarding_census_responses WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    crate::db::onboarding::census::grants::queue_unused_in_tx(tx, uid, guild_filter).await?;

    let del_welcome_queue = exec_guilds(
        tx,
        "DELETE FROM welcome_queue_items WHERE user_id = $1",
        "DELETE FROM welcome_queue_items WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let del_checkin_dms = exec_guilds(
        tx,
        "DELETE FROM onboarding_checkin_dms WHERE user_id = $1",
        "DELETE FROM onboarding_checkin_dms WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_welcome_actors = exec_guilds(
        tx,
        "UPDATE welcome_queue_items
         SET claimed_by = CASE WHEN claimed_by = $1 THEN NULL ELSE claimed_by END,
             engaged_by = CASE WHEN engaged_by = $1 THEN NULL ELSE engaged_by END,
             escalated_by = CASE WHEN escalated_by = $1 THEN NULL ELSE escalated_by END,
             updated_at = utc_now_iso()
         WHERE claimed_by = $1 OR engaged_by = $1 OR escalated_by = $1",
        "UPDATE welcome_queue_items
         SET claimed_by = CASE WHEN claimed_by = $1 THEN NULL ELSE claimed_by END,
             engaged_by = CASE WHEN engaged_by = $1 THEN NULL ELSE engaged_by END,
             escalated_by = CASE WHEN escalated_by = $1 THEN NULL ELSE escalated_by END,
             updated_at = utc_now_iso()
         WHERE (claimed_by = $1 OR engaged_by = $1 OR escalated_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_self_role_creators = exec_guilds(
        tx,
        "UPDATE self_role_groups SET created_by = NULL WHERE created_by = $1",
        "UPDATE self_role_groups SET created_by = NULL WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_census_creators = exec_guilds(
        tx,
        "UPDATE onboarding_census_categories SET created_by = NULL WHERE created_by = $1",
        "UPDATE onboarding_census_categories SET created_by = NULL WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let anon_rehearsal_staged_creators = exec_guilds(
        tx,
        "UPDATE rehearsal_staged_actions SET created_by = NULL WHERE created_by = $1::text",
        "UPDATE rehearsal_staged_actions SET created_by = NULL WHERE created_by = $1::text AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let anon_onboarding_actors = anon_welcome_actors
        + anon_self_role_creators
        + anon_census_creators
        + anon_rehearsal_staged_creators;

    let anon_scheduled_msgs = exec_guilds(
        tx,
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1",
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Materialize delivery coordinates before erasing authors. A second erasure on
    // the same starter card supersedes any in-flight acknowledgement of the first.
    let queued = sqlx::query(
        "INSERT INTO privacy_discord_cleanup (guild_id, kind, target_id, channel_id, source_table, source_id)
         SELECT DISTINCT guild_id, kind, target_id, channel_id, source_table, source_id
         FROM privacy_discord_targets
         WHERE author_id = $1 AND guild_id > 0 AND channel_id > 0 AND target_id > 0
           AND ($2::bigint[] IS NULL OR guild_id = ANY($2))
         ON CONFLICT (guild_id, kind, target_id, channel_id) DO UPDATE
         SET id = EXCLUDED.id, next_attempt = NOW(), attempts = 0",
    )
    .bind(uid)
    .bind(guild_filter)
    .execute(&mut **tx)
    .await?;
    let discord_cleanup_pending = queued.rows_affected() > 0 || sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM onboarding_census_role_grants
          WHERE user_id = $1 AND state <> 'owned' AND ($2::bigint[] IS NULL OR guild_id = ANY($2)))"
    ).bind(uid).bind(guild_filter).fetch_one(&mut **tx).await?;

    let anon_qa_q = exec_guilds(
        tx,
        "UPDATE qa_questions
         SET title = '[redacted]',
             body = '[redacted]',
             moderation_reason = CASE WHEN moderation_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             close_reason = CASE WHEN close_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             internal_close_note = NULL,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1",
        "UPDATE qa_questions
         SET title = '[redacted]',
             body = '[redacted]',
             moderation_reason = CASE WHEN moderation_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             close_reason = CASE WHEN close_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             internal_close_note = NULL,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Block both edit and reinsert paths, even if a redacted answer is removed later.
    sqlx::query(
        "INSERT INTO qa_deleted_forum_messages (guild_id, forum_message_id)
         SELECT guild_id, forum_message_id FROM qa_answers
         WHERE author_id = $1 AND source = 'forum' AND forum_message_id IS NOT NULL
           AND ($2::bigint[] IS NULL OR guild_id = ANY($2))
         ON CONFLICT (guild_id, forum_message_id) DO NOTHING",
    )
    .bind(uid)
    .bind(guild_filter)
    .execute(&mut **tx)
    .await?;
    let anon_qa_a = exec_guilds(
        tx,
        "UPDATE qa_answers
         SET body = '[redacted]',
             moderation_reason = CASE WHEN moderation_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1",
        "UPDATE qa_answers
         SET body = '[redacted]',
             moderation_reason = CASE WHEN moderation_reason IS NOT NULL THEN '[redacted]' ELSE NULL END,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_sug = exec_guilds(
        tx,
        "UPDATE suggestions
         SET title = '[redacted]',
             body = '[redacted]',
             staff_response = CASE WHEN staff_response IS NOT NULL THEN '[redacted]' ELSE NULL END,
             internal_note = NULL,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1",
        "UPDATE suggestions
         SET title = '[redacted]',
             body = '[redacted]',
             staff_response = CASE WHEN staff_response IS NOT NULL THEN '[redacted]' ELSE NULL END,
             internal_note = NULL,
             author_id = 0,
             show_author_name = FALSE,
             updated_at = utc_now_iso()
         WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Capture all Ask-a-Mod inquiries authored by the user BEFORE zeroing `author_id` so we can:
    // (a) redact staff replies inside the user's private inquiries (`PRIV-04`), and
    // (b) mark open/claimed threads closed & return their Discord thread IDs for locking/archiving (`CHAOS-06`).
    let authored_ask_threads: Vec<(i64, i64, i64, String)> = match guild_filter {
        Some(gids) => sqlx::query_as(
            "SELECT id, guild_id, thread_id, status FROM ask_mod_threads WHERE author_id = $1 AND guild_id = ANY($2) FOR UPDATE",
        )
        .bind(uid)
        .bind(gids)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "SELECT id, guild_id, thread_id, status FROM ask_mod_threads WHERE author_id = $1 FOR UPDATE",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let erased_inquiry_ids: Vec<i64> = authored_ask_threads
        .iter()
        .map(|(id, _, _, _)| *id)
        .collect();
    let closed_ask_mod_threads: Vec<(u64, u64)> = authored_ask_threads
        .iter()
        .filter(|(_, _, _, status)| matches!(status.as_str(), "open" | "claimed"))
        .filter_map(|(_, raw_gid, raw_tid, _)| {
            Some((from_db_id(*raw_gid)?.get(), from_db_id(*raw_tid)?.get()))
        })
        .collect();

    let anon_ask_threads = exec_guilds(
        tx,
        "UPDATE ask_mod_threads
         SET subject = '[redacted]',
             initial_message = '[redacted]',
             internal_note = NULL,
             close_summary = CASE
                 WHEN status IN ('open', 'claimed') THEN 'Closed due to GDPR erasure'
                 ELSE NULL
             END,
             status = CASE
                 WHEN status IN ('open', 'claimed') THEN 'closed'
                 ELSE status
             END,
             closed_at = CASE
                 WHEN status IN ('open', 'claimed') THEN COALESCE(closed_at, utc_now_iso())
                 ELSE closed_at
             END,
             author_id = 0,
             last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END,
             updated_at = utc_now_iso()
         WHERE author_id = $1",
        "UPDATE ask_mod_threads
         SET subject = '[redacted]',
             initial_message = '[redacted]',
             internal_note = NULL,
             close_summary = CASE
                 WHEN status IN ('open', 'claimed') THEN 'Closed due to GDPR erasure'
                 ELSE NULL
             END,
             status = CASE
                 WHEN status IN ('open', 'claimed') THEN 'closed'
                 ELSE status
             END,
             closed_at = CASE
                 WHEN status IN ('open', 'claimed') THEN COALESCE(closed_at, utc_now_iso())
                 ELSE closed_at
             END,
             author_id = 0,
             last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END,
             updated_at = utc_now_iso()
         WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let _ = exec_guilds(
        tx,
        "UPDATE ask_mod_threads SET last_message_by = NULL WHERE last_message_by = $1",
        "UPDATE ask_mod_threads SET last_message_by = NULL WHERE last_message_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_ask_msgs = if erased_inquiry_ids.is_empty() {
        exec_guilds(
            tx,
            "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1",
            "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1 AND guild_id = ANY($2)",
            uid,
            guild_filter,
        )
        .await?
    } else {
        match guild_filter {
            Some(gids) => sqlx::query(
                r#"
                UPDATE ask_mod_messages
                SET content = '[redacted]',
                    attachments_json = '[]',
                    author_id = CASE WHEN author_id = $1 THEN 0 ELSE author_id END,
                    author_name = CASE WHEN author_id = $1 THEN '[deleted]' ELSE author_name END
                WHERE (author_id = $1 AND guild_id = ANY($2))
                   OR inquiry_id = ANY($3)
                "#,
            )
            .bind(uid)
            .bind(gids)
            .bind(&erased_inquiry_ids)
            .execute(&mut **tx)
            .await?
            .rows_affected() as i64,
            None => sqlx::query(
                r#"
                UPDATE ask_mod_messages
                SET content = '[redacted]',
                    attachments_json = '[]',
                    author_id = CASE WHEN author_id = $1 THEN 0 ELSE author_id END,
                    author_name = CASE WHEN author_id = $1 THEN '[deleted]' ELSE author_name END
                WHERE author_id = $1
                   OR inquiry_id = ANY($2)
                "#,
            )
            .bind(uid)
            .bind(&erased_inquiry_ids)
            .execute(&mut **tx)
            .await?
            .rows_affected() as i64,
        }
    };

    let anon_goose_rampages = exec_guilds(
        tx,
        "UPDATE goose_rampages SET harvester_id = CASE WHEN harvester_id = $1 THEN 0 ELSE harvester_id END, nemesis_id = CASE WHEN nemesis_id = $1 THEN NULL ELSE nemesis_id END, champion_id = CASE WHEN champion_id = $1 THEN NULL ELSE champion_id END, updated_at = utc_now_iso() WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1",
        "UPDATE goose_rampages SET harvester_id = CASE WHEN harvester_id = $1 THEN 0 ELSE harvester_id END, nemesis_id = CASE WHEN nemesis_id = $1 THEN NULL ELSE nemesis_id END, champion_id = CASE WHEN champion_id = $1 THEN NULL ELSE champion_id END, updated_at = utc_now_iso() WHERE (harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_goose_actions = exec_guilds(
        tx,
        "UPDATE goose_actions SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END, target_id = CASE WHEN target_id = $1 THEN NULL ELSE target_id END WHERE actor_id = $1 OR target_id = $1",
        "UPDATE goose_actions SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END, target_id = CASE WHEN target_id = $1 THEN NULL ELSE target_id END WHERE (actor_id = $1 OR target_id = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Auto-withdraw pending appeals on GDPR erasure (`CHAOS-01`) and redact `reviewer_reason` (`PRIV-04`).
    let anon_mod_appeals = exec_guilds(
        tx,
        "UPDATE moderation_appeals
         SET reason = '[redacted]',
             appellant_id = 0,
             status = CASE WHEN status = 'pending' THEN 'withdrawn' ELSE status END,
             resolved_at = CASE
                 WHEN status = 'pending' THEN COALESCE(resolved_at, utc_now_iso())
                 ELSE resolved_at
             END,
             reviewer_reason = CASE
                 WHEN status = 'pending' THEN 'Withdrawn due to GDPR data erasure'
                 WHEN reviewer_reason IS NOT NULL THEN '[redacted]'
                 ELSE NULL
             END,
             updated_at = utc_now_iso()
         WHERE appellant_id = $1",
        "UPDATE moderation_appeals
         SET reason = '[redacted]',
             appellant_id = 0,
             status = CASE WHEN status = 'pending' THEN 'withdrawn' ELSE status END,
             resolved_at = CASE
                 WHEN status = 'pending' THEN COALESCE(resolved_at, utc_now_iso())
                 ELSE resolved_at
             END,
             reviewer_reason = CASE
                 WHEN status = 'pending' THEN 'Withdrawn due to GDPR data erasure'
                 WHEN reviewer_reason IS NOT NULL THEN '[redacted]'
                 ELSE NULL
             END,
             updated_at = utc_now_iso()
         WHERE appellant_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_flag_abuse_events = exec_guilds(
        tx,
        "UPDATE safety_flag_abuse_events SET user_id = NULL, summary = '[redacted]' WHERE user_id = $1",
        "UPDATE safety_flag_abuse_events SET user_id = NULL, summary = '[redacted]' WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_rehearsal_shadow_events = exec_guilds(
        tx,
        "UPDATE rehearsal_shadow_events SET actor_user_id = NULL, actor_username = '[erased]', summary = '[redacted]', planned_actions_json = '[]', blocked_reason = NULL WHERE actor_user_id = $1",
        "UPDATE rehearsal_shadow_events SET actor_user_id = NULL, actor_username = '[erased]', summary = '[redacted]', planned_actions_json = '[]', blocked_reason = NULL WHERE actor_user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Scrub channel-flag reporter IDs (`warnings.moderator_id` where `user_id IS NULL`) (`PRIV-04`).
    let anon_channel_flag_reports = exec_guilds(
        tx,
        "UPDATE warnings SET moderator_id = 0 WHERE user_id IS NULL AND moderator_id = $1",
        "UPDATE warnings SET moderator_id = 0 WHERE user_id IS NULL AND moderator_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Scrub finalized DSR PII (`discord_username`, `requester_notes`) not yet moved to compliance archive (`PRIV-04`).
    let anon_closed_dsr_pii = exec_guilds(
        tx,
        "UPDATE data_subject_requests
         SET discord_username = NULL,
             requester_notes = CASE WHEN requester_notes <> '' THEN '[redacted]' ELSE '' END,
             updated_at = utc_now_iso()
         WHERE discord_user_id = $1
           AND status IN ('completed', 'rejected')
           AND (discord_username IS NOT NULL OR (requester_notes <> '' AND requester_notes <> '[redacted]'))",
        "UPDATE data_subject_requests
         SET discord_username = NULL,
             requester_notes = CASE WHEN requester_notes <> '' THEN '[redacted]' ELSE '' END,
             updated_at = utc_now_iso()
         WHERE discord_user_id = $1
           AND status IN ('completed', 'rejected')
           AND (discord_username IS NOT NULL OR (requester_notes <> '' AND requester_notes <> '[redacted]'))
           AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let exempt_active_dsrs = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM data_subject_requests
         WHERE discord_user_id = $1 AND status IN ('pending', 'in_progress')",
        "SELECT COUNT(*) FROM data_subject_requests
         WHERE discord_user_id = $1 AND status IN ('pending', 'in_progress') AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    // Scrub staff-actor columns referencing the erased user across moderation & community tables.
    let anon_ask_mod_staff = exec_guilds(
        tx,
        "UPDATE ask_mod_threads
         SET claimed_by = CASE WHEN claimed_by = $1 THEN NULL ELSE claimed_by END,
             closed_by = CASE WHEN closed_by = $1 THEN NULL ELSE closed_by END,
             updated_at = utc_now_iso()
         WHERE claimed_by = $1 OR closed_by = $1",
        "UPDATE ask_mod_threads
         SET claimed_by = CASE WHEN claimed_by = $1 THEN NULL ELSE claimed_by END,
             closed_by = CASE WHEN closed_by = $1 THEN NULL ELSE closed_by END,
             updated_at = utc_now_iso()
         WHERE (claimed_by = $1 OR closed_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_case_comments = exec_guilds(
        tx,
        "UPDATE moderation_case_comments SET author_id = 0 WHERE author_id = $1",
        "UPDATE moderation_case_comments SET author_id = 0 WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_q_staff = exec_guilds(
        tx,
        "UPDATE qa_questions
         SET moderated_by = CASE WHEN moderated_by = $1 THEN NULL ELSE moderated_by END,
             closed_by = CASE WHEN closed_by = $1 THEN NULL ELSE closed_by END
         WHERE moderated_by = $1 OR closed_by = $1",
        "UPDATE qa_questions
         SET moderated_by = CASE WHEN moderated_by = $1 THEN NULL ELSE moderated_by END,
             closed_by = CASE WHEN closed_by = $1 THEN NULL ELSE closed_by END
         WHERE (moderated_by = $1 OR closed_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_a_staff = exec_guilds(
        tx,
        "UPDATE qa_answers SET moderated_by = NULL WHERE moderated_by = $1",
        "UPDATE qa_answers SET moderated_by = NULL WHERE moderated_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_sug_staff = exec_guilds(
        tx,
        "UPDATE suggestions
         SET moderated_by = CASE WHEN moderated_by = $1 THEN NULL ELSE moderated_by END,
             status_updated_by = CASE WHEN status_updated_by = $1 THEN NULL ELSE status_updated_by END
         WHERE moderated_by = $1 OR status_updated_by = $1",
        "UPDATE suggestions
         SET moderated_by = CASE WHEN moderated_by = $1 THEN NULL ELSE moderated_by END,
             status_updated_by = CASE WHEN status_updated_by = $1 THEN NULL ELSE status_updated_by END
         WHERE (moderated_by = $1 OR status_updated_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_appeal_staff = exec_guilds(
        tx,
        "UPDATE moderation_appeals
         SET original_moderator_id = CASE WHEN original_moderator_id = $1 THEN 0 ELSE original_moderator_id END,
             reviewer_id = CASE WHEN reviewer_id = $1 THEN NULL ELSE reviewer_id END,
             updated_at = utc_now_iso()
         WHERE original_moderator_id = $1 OR reviewer_id = $1",
        "UPDATE moderation_appeals
         SET original_moderator_id = CASE WHEN original_moderator_id = $1 THEN 0 ELSE original_moderator_id END,
             reviewer_id = CASE WHEN reviewer_id = $1 THEN NULL ELSE reviewer_id END,
             updated_at = utc_now_iso()
         WHERE (original_moderator_id = $1 OR reviewer_id = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_flag_restriction_staff = exec_guilds(
        tx,
        "UPDATE safety_flag_restrictions
         SET moderator_id = CASE WHEN moderator_id = $1 THEN 0 ELSE moderator_id END,
             lifted_by = CASE WHEN lifted_by = $1 THEN NULL ELSE lifted_by END,
             updated_at = utc_now_iso()
         WHERE moderator_id = $1 OR lifted_by = $1",
        "UPDATE safety_flag_restrictions
         SET moderator_id = CASE WHEN moderator_id = $1 THEN 0 ELSE moderator_id END,
             lifted_by = CASE WHEN lifted_by = $1 THEN NULL ELSE lifted_by END,
             updated_at = utc_now_iso()
         WHERE (moderator_id = $1 OR lifted_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_automod_proposals_staff = exec_guilds(
        tx,
        "UPDATE automod_rule_proposals
         SET proposed_by = CASE WHEN proposed_by = $1 THEN 0 ELSE proposed_by END,
             proposed_by_name = CASE WHEN proposed_by = $1 THEN '[erased]' ELSE proposed_by_name END,
             reviewed_by = CASE WHEN reviewed_by = $1 THEN NULL ELSE reviewed_by END,
             reviewed_by_name = CASE WHEN reviewed_by = $1 THEN '[erased]' ELSE reviewed_by_name END
         WHERE proposed_by = $1 OR reviewed_by = $1",
        "UPDATE automod_rule_proposals
         SET proposed_by = CASE WHEN proposed_by = $1 THEN 0 ELSE proposed_by END,
             proposed_by_name = CASE WHEN proposed_by = $1 THEN '[erased]' ELSE proposed_by_name END,
             reviewed_by = CASE WHEN reviewed_by = $1 THEN NULL ELSE reviewed_by END,
             reviewed_by_name = CASE WHEN reviewed_by = $1 THEN '[erased]' ELSE reviewed_by_name END
         WHERE (proposed_by = $1 OR reviewed_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_warnings_staff = exec_guilds(
        tx,
        "UPDATE warnings
         SET moderator_id = CASE WHEN user_id IS NOT NULL AND moderator_id = $1 THEN 0 ELSE moderator_id END,
             resolved_by = CASE WHEN resolved_by = $1 THEN NULL ELSE resolved_by END
         WHERE (user_id IS NOT NULL AND moderator_id = $1) OR resolved_by = $1",
        "UPDATE warnings
         SET moderator_id = CASE WHEN user_id IS NOT NULL AND moderator_id = $1 THEN 0 ELSE moderator_id END,
             resolved_by = CASE WHEN resolved_by = $1 THEN NULL ELSE resolved_by END
         WHERE ((user_id IS NOT NULL AND moderator_id = $1) OR resolved_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_mod_logs_staff = exec_guilds(
        tx,
        "UPDATE moderation_logs
         SET moderator_id = CASE WHEN moderator_id = $1 THEN 0 ELSE moderator_id END,
             voided_by = CASE WHEN voided_by = $1 THEN NULL ELSE voided_by END
         WHERE moderator_id = $1 OR voided_by = $1",
        "UPDATE moderation_logs
         SET moderator_id = CASE WHEN moderator_id = $1 THEN 0 ELSE moderator_id END,
             voided_by = CASE WHEN voided_by = $1 THEN NULL ELSE voided_by END
         WHERE (moderator_id = $1 OR voided_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_temp_bans_staff = exec_guilds(
        tx,
        "UPDATE temp_bans SET moderator_id = 0 WHERE moderator_id = $1",
        "UPDATE temp_bans SET moderator_id = 0 WHERE moderator_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_channel_locks_staff = exec_guilds(
        tx,
        "UPDATE channel_locks SET locked_by = 0 WHERE locked_by = $1",
        "UPDATE channel_locks SET locked_by = 0 WHERE locked_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_mod_templates_staff = exec_guilds(
        tx,
        "UPDATE moderation_templates SET created_by = 0 WHERE created_by = $1",
        "UPDATE moderation_templates SET created_by = 0 WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_automod_rules_staff = exec_guilds(
        tx,
        "UPDATE automod_rules SET created_by = 0 WHERE created_by = $1",
        "UPDATE automod_rules SET created_by = 0 WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_raid_mode_staff = exec_guilds(
        tx,
        "UPDATE raid_mode_state SET activated_by = NULL, updated_at = utc_now_iso() WHERE activated_by = $1",
        "UPDATE raid_mode_state SET activated_by = NULL, updated_at = utc_now_iso() WHERE activated_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_categories_staff = exec_guilds(
        tx,
        "UPDATE qa_categories SET created_by = 0, updated_at = utc_now_iso() WHERE created_by = $1",
        "UPDATE qa_categories SET created_by = 0, updated_at = utc_now_iso() WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_networks_staff = scrub_community_network_creator_refs_in_tx(tx, uid, scope).await?;

    let anon_donor_links_staff = exec_guilds(
        tx,
        "UPDATE donor_member_links
         SET linked_by = CASE WHEN linked_by = $1 THEN NULL ELSE linked_by END,
             verified_by = CASE WHEN verified_by = $1 THEN NULL ELSE verified_by END,
             revoked_by = CASE WHEN revoked_by = $1 THEN NULL ELSE revoked_by END,
             updated_at = utc_now_iso()
         WHERE member_id <> $1 AND (linked_by = $1 OR verified_by = $1 OR revoked_by = $1)",
        "UPDATE donor_member_links
         SET linked_by = CASE WHEN linked_by = $1 THEN NULL ELSE linked_by END,
             verified_by = CASE WHEN verified_by = $1 THEN NULL ELSE verified_by END,
             revoked_by = CASE WHEN revoked_by = $1 THEN NULL ELSE revoked_by END,
             updated_at = utc_now_iso()
         WHERE member_id <> $1 AND (linked_by = $1 OR verified_by = $1 OR revoked_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_dsr_staff = exec_guilds(
        tx,
        "UPDATE data_subject_requests
         SET identity_verified_by = CASE WHEN identity_verified_by = $1 THEN NULL ELSE identity_verified_by END,
             completed_by = CASE WHEN completed_by = $1 THEN NULL ELSE completed_by END,
             updated_at = utc_now_iso()
         WHERE identity_verified_by = $1 OR completed_by = $1",
        "UPDATE data_subject_requests
         SET identity_verified_by = CASE WHEN identity_verified_by = $1 THEN NULL ELSE identity_verified_by END,
             completed_by = CASE WHEN completed_by = $1 THEN NULL ELSE completed_by END,
             updated_at = utc_now_iso()
         WHERE (identity_verified_by = $1 OR completed_by = $1) AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_flag_notify_settings =
        scrub_flag_notify_user_refs_in_tx(tx, user_id, guild_filter).await?;

    let anon_staff_actor_refs = anon_member_notes_author
        + anon_ask_mod_staff
        + anon_case_comments
        + anon_qa_q_staff
        + anon_qa_a_staff
        + anon_sug_staff
        + anon_appeal_staff
        + anon_flag_restriction_staff
        + anon_automod_proposals_staff
        + anon_warnings_staff
        + anon_mod_logs_staff
        + anon_temp_bans_staff
        + anon_channel_locks_staff
        + anon_mod_templates_staff
        + anon_automod_rules_staff
        + anon_raid_mode_staff
        + anon_qa_categories_staff
        + anon_networks_staff
        + anon_donor_links_staff
        + anon_dsr_staff
        + anon_flag_notify_settings;

    // Count legal-exempt moderation records (retained per GDPR Art. 17(3)(e))
    let exempt_warnings = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM warnings WHERE user_id = $1",
        "SELECT COUNT(*) FROM warnings WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let exempt_mod_logs = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1",
        "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let exempt_temp_bans = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1",
        "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let exempt_flag_restrictions = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM safety_flag_restrictions WHERE user_id = $1",
        "SELECT COUNT(*) FROM safety_flag_restrictions WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
        .execute(&mut **tx)
        .await?;
    let anon_admin_audit_actors = exec_guilds(
        tx,
        "UPDATE admin_audit_logs SET actor_id = NULL, actor_name = '[erased]' WHERE actor_id = $1",
        "UPDATE admin_audit_logs SET actor_id = NULL, actor_name = '[erased]' WHERE actor_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    let anon_admin_audit_targets = exec_guilds(
        tx,
        "UPDATE admin_audit_logs
         SET target_user_id = NULL,
             target_id = CASE WHEN target_type = 'member' OR target_id = $1::text THEN NULL ELSE target_id END,
             target_label = '[erased]',
             summary = CONCAT('[erased member] ', action),
             details = ((details || '{\"_target_erased\":true}'::jsonb) - 'member_id' - 'user_id' - 'username' - 'masked_email')
         WHERE target_user_id = $1
           AND category NOT IN ('moderation', 'automod', 'privacy')",
        "UPDATE admin_audit_logs
         SET target_user_id = NULL,
             target_id = CASE WHEN target_type = 'member' OR target_id = $1::text THEN NULL ELSE target_id END,
             target_label = '[erased]',
             summary = CONCAT('[erased member] ', action),
             details = ((details || '{\"_target_erased\":true}'::jsonb) - 'member_id' - 'user_id' - 'username' - 'masked_email')
         WHERE target_user_id = $1
           AND category NOT IN ('moderation', 'automod', 'privacy')
           AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;
    sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'off'")
        .execute(&mut **tx)
        .await?;

    let exempt_admin_audit = count_guilds_rows_in_tx(
        tx,
        "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category IN ('moderation', 'automod', 'privacy')",
        "SELECT COUNT(*) FROM admin_audit_logs WHERE target_user_id = $1 AND category IN ('moderation', 'automod', 'privacy') AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            del_users,
            "Right to erasure",
        ),
        step(
            "level_coin_rewards_claimed",
            "Level Milestone Bonus Coin Claims",
            "hard_delete",
            del_level_coin_claims,
            "Right to erasure",
        ),
        step(
            "xp_ledger",
            "XP Ledger History",
            "hard_delete",
            del_xp_ledger,
            "Right to erasure",
        ),
        step(
            "xp_guild_reset_tokens",
            "XP Reset Confirmation Tokens",
            "hard_delete",
            del_xp_reset_tokens,
            "Right to erasure",
        ),
        step(
            "step_up_confirmation_tokens",
            "Step-Up Re-Confirmation Tokens",
            "hard_delete",
            del_step_up_tokens,
            "Right to erasure",
        ),
        step(
            "activity",
            "Message Activity Counts",
            "hard_delete",
            del_activity,
            "Right to erasure",
        ),
        step(
            "graduation_queue",
            "Welcome Wagon Graduation Queue",
            "hard_delete",
            del_grad,
            "Right to erasure",
        ),
        step(
            "tomato_inventory",
            "Tomato Game Bag Inventory",
            tomato_action,
            tomato_inv_cnt,
            tomato_basis,
        ),
        step(
            "tomato_stats",
            "Tomato Game Stats & Economy",
            tomato_action,
            tomato_stats_cnt,
            tomato_basis,
        ),
        step(
            "tomato_splatted_states",
            "Active Tomato Splat Status",
            "hard_delete",
            del_splatted,
            "Right to erasure",
        ),
        step(
            "tomato_duel_escrows",
            "Tomato Duel Wager Escrows",
            "hard_delete",
            del_duel_escrows,
            "Right to erasure",
        ),
        step(
            "goose_arsenal",
            "Goose Chaos Special Ammo Arsenal",
            "hard_delete",
            del_goose_arsenal,
            "Right to erasure",
        ),
        step(
            "goose_activity",
            "Goose Chaos Recent Activity Tracker",
            "hard_delete",
            del_goose_activity,
            "Right to erasure",
        ),
        step(
            "qa_votes",
            "Community Q&A Votes",
            "hard_delete",
            del_qa_votes,
            "Right to erasure",
        ),
        step(
            "qa_xp_awards",
            "Community Q&A XP Award Records",
            "hard_delete",
            del_qa_xp_awards,
            "Right to erasure",
        ),
        step(
            "member_notes",
            "Staff Member Notes",
            "hard_delete",
            del_member_notes,
            "Right to erasure",
        ),
        step(
            "suggestion_votes",
            "Suggestion Box Votes",
            "hard_delete",
            del_sug_votes,
            "Right to erasure",
        ),
        step(
            "processing_restrictions",
            "Privacy Opt-Out Records",
            privacy_action,
            restrictions_cnt,
            privacy_basis,
        ),
        step(
            "privacy_consents",
            "Consent Records",
            privacy_action,
            consents_cnt,
            privacy_basis,
        ),
        step(
            "sessions",
            "Active Web Sessions",
            "hard_delete",
            del_sessions,
            "Right to erasure",
        ),
        step(
            "donor_member_links",
            "Givebutter Supporter Donor Links",
            donor_del_action,
            donor_links_cnt,
            donor_del_basis,
        ),
        step(
            "donation_claim_challenges",
            "Donation Claim Verification Challenges",
            donor_del_action,
            donation_challenges_cnt,
            donor_del_basis,
        ),
        step(
            "member_profiles",
            "Member Profile & Birthday",
            "hard_delete",
            del_member_profiles,
            "Right to erasure",
        ),
        step(
            "birthday_announcement_log",
            "Birthday Announcement History",
            "hard_delete",
            del_birthday_logs,
            "Right to erasure",
        ),
        step(
            "onboarding_census_responses",
            "Onboarding Census Responses",
            "hard_delete",
            del_census_responses,
            "Right to erasure",
        ),
        step(
            "welcome_queue_items",
            "Welcome Queue Records",
            "hard_delete",
            del_welcome_queue,
            "Right to erasure",
        ),
        step(
            "onboarding_checkin_dms",
            "Onboarding Check-In DM History",
            "hard_delete",
            del_checkin_dms,
            "Right to erasure",
        ),
        step(
            "onboarding_staff_actor_refs",
            "Onboarding Staff Actor References",
            "anonymize",
            anon_onboarding_actors,
            "Staff actor IDs scrubbed while preserving server onboarding configuration",
        ),
        step(
            "scheduled_messages",
            "Scheduled Announcements Authored",
            "anonymize",
            anon_scheduled_msgs,
            "Creator ID removed while preserving server announcement schedule",
        ),
        step(
            "xp_ledger_actor_refs",
            "XP Ledger Staff Actor References",
            "anonymize",
            anon_xp_ledger_actor,
            "Admin actor ID scrubbed while preserving immutable member XP ledger",
        ),
        step(
            "staff_actor_refs",
            "Staff Authored Notes & Moderation/Community Actor References",
            "anonymize",
            anon_staff_actor_refs,
            "Staff actor IDs scrubbed while preserving server moderation and community records",
        ),
        step(
            "channel_flag_reports",
            "Channel Safety Flag Reports Filed",
            "anonymize",
            anon_channel_flag_reports,
            "Reporter ID scrubbed while preserving server channel safety history",
        ),
        step(
            "qa_questions",
            "Community Q&A Questions",
            "anonymize",
            anon_qa_q,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "qa_answers",
            "Community Q&A Answers",
            "anonymize",
            anon_qa_a,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "suggestions",
            "Suggestion Box Submissions",
            "anonymize",
            anon_sug,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_threads",
            "Ask a Mod Inquiries",
            "anonymize",
            anon_ask_threads,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_messages",
            "Ask a Mod Messages",
            "anonymize",
            anon_ask_msgs,
            "Text and attachments redacted across member messages and replies inside erased private inquiries",
        ),
        step(
            "goose_rampages",
            "Goose Rampage Credits (Summoner, Nemesis, Champion)",
            "anonymize",
            anon_goose_rampages,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "goose_actions",
            "Goose Rampage Action Log",
            "anonymize",
            anon_goose_actions,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "donation_claim_audit_events",
            "Donation Claim Audit Trail",
            donor_audit_action,
            donation_audit_cnt,
            donor_audit_basis,
        ),
        step(
            "moderation_appeals",
            "Moderation Appeal Submissions",
            "anonymize",
            anon_mod_appeals,
            "Appeal reason redacted and appellant ID removed while preserving case outcome",
        ),
        step(
            "safety_flag_abuse_events",
            "Safety Flag Anti-Abuse Telemetry",
            "anonymize",
            anon_flag_abuse_events,
            "Member ID and summary redacted while preserving aggregate anti-abuse telemetry",
        ),
        step(
            "rehearsal_shadow_events",
            "Rehearsal Shadow Observation Events",
            "anonymize",
            anon_rehearsal_shadow_events,
            "Member identifiers and simulated details scrubbed while preserving aggregate rehearsal counts",
        ),
        step(
            "warnings",
            "Safety Flags & Warnings",
            "exempt",
            exempt_warnings,
            "Retained for community safety and legal accountability",
        ),
        step(
            "moderation_logs",
            "Moderation Audit Trail",
            "exempt",
            exempt_mod_logs,
            "Retained for community safety and legal accountability",
        ),
        step(
            "temp_bans",
            "Temporary Ban Records",
            "exempt",
            exempt_temp_bans,
            "Retained for community safety and active ban enforcement",
        ),
        step(
            "safety_flag_restrictions",
            "Safety Flag Restriction Records",
            "exempt",
            exempt_flag_restrictions,
            "Retained for community safety and flag abuse prevention",
        ),
        step(
            "admin_audit_actor_refs",
            "Admin Audit Log Staff Actor References",
            "anonymize",
            anon_admin_audit_actors,
            "Staff actor ID and display name scrubbed while preserving immutable audit trail",
        ),
        step(
            "admin_audit_target_non_exempt",
            "Admin Audit Log Non-Exempt Target References",
            "anonymize",
            anon_admin_audit_targets,
            "Member identifiers scrubbed from non-exempt administrative audit entries",
        ),
        step(
            "data_subject_requests_closed_pii",
            "Finalized Data Subject Request PII",
            "anonymize",
            anon_closed_dsr_pii,
            "Discord username and requester notes scrubbed on finalized DSRs awaiting compliance archiving",
        ),
        step(
            "data_subject_requests_active",
            "Active Data Subject Requests",
            "exempt",
            exempt_active_dsrs,
            "Retained under GDPR Art. 17(3)(b) while the active request is being fulfilled (auto-scrubbed after 90 days if abandoned)",
        ),
        step(
            "donation_records",
            "Financial Donation Ledger (donor_email_hash / masked_email)",
            "exempt",
            exempt_donation_records,
            "Retained under GDPR Art. 17(3)(b) financial/accounting obligations (donor_email_hash and masked_email remain unlinked from your Discord account after supporter links are erased)",
        ),
        step(
            "admin_audit_target_exempt",
            "Admin Audit Log Safety & Privacy Compliance Entries",
            "exempt",
            exempt_admin_audit,
            "Retained for community safety and legal compliance accountability",
        ),
    ];

    Ok(ErasureExecutionOutcome {
        discord_cleanup_pending,
        summary: finalize_summary(scope.label(), false, steps),
        verified_donor_guilds,
        splatted_guilds,
        closed_ask_mod_threads,
        session_cleared,
    })
}

/// Atomically execute right-to-erasure under an explicit `PrivacyScope` with options and full
/// post-commit cleanup metadata (closed Ask-a-Mod threads, donor role guilds, session status).
pub async fn execute_member_erasure_scoped_with_options(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
    options: ErasureExecutionOptions<'_>,
) -> PrivacyResult<ErasureExecutionOutcome> {
    let mut tx = pool.begin().await?;
    let outcome =
        execute_member_erasure_in_tx_with_options(&mut tx, user_id, scope, options).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// Atomically execute right-to-erasure under an explicit `PrivacyScope`.
pub async fn execute_member_erasure_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    let outcome = execute_member_erasure_scoped_with_options(
        pool,
        user_id,
        scope,
        ErasureExecutionOptions::default(),
    )
    .await?;
    Ok((outcome.summary, outcome.verified_donor_guilds))
}

/// Atomically execute Bot-Owner network-wide right-to-erasure across every guild in `network_id`,
/// snapshotting `actor_name` in `admin_audit_logs` (`HYG-03`) and returning the full
/// [`ErasureExecutionOutcome`] (including Ask-a-Mod threads closed for locking).
pub async fn execute_network_member_erasure_outcome_named(
    pool: &PgPool,
    network_id: i64,
    user_id: u64,
    actor_id: u64,
    actor_name: &str,
) -> PrivacyResult<ErasureExecutionOutcome> {
    let mut tx = pool.begin().await?;
    let scope = PrivacyScope::for_network_in_tx(&mut tx, network_id).await?;
    let outcome = execute_member_erasure_in_tx_with_options(
        &mut tx,
        user_id,
        &scope,
        ErasureExecutionOptions::default(),
    )
    .await?;
    let summary = &outcome.summary;

    let audit_guild_id = match &scope {
        PrivacyScope::Network {
            donation_ledger_guild_id,
            guild_ids,
            ..
        } => donation_ledger_guild_id.or_else(|| guild_ids.first().copied()),
        _ => None,
    };

    if let Some(gid) = audit_guild_id {
        let note = truncate_chars(
            &sanitize_control_chars(&format!(
                "Network #{network_id} erasure executed (deleted={}, anonymized={}, exempt={}).",
                summary.total_deleted, summary.total_anonymized, summary.total_exempt
            )),
            NOTES_MAX_LEN,
        );
        super::dsr::record_privacy_audit_in_tx(
            &mut tx,
            gid,
            "privacy_network_erasure_executed",
            Some(user_id),
            actor_id,
            &note,
        )
        .await?;
    }
    crate::db::admin_audit::record_in_tx(
        &mut tx,
        AuditEntry::new(
            audit_guild_id.unwrap_or(0),
            AuditCategory::Privacy,
            "privacy.network_erasure_executed",
            format!("Executed network #{network_id} erasure"),
        )
        .actor(Some(actor_id), actor_name)
        .target(
            AuditTargetType::Network,
            network_id,
            format!("Network #{network_id}"),
        )
        .target_user_ref(user_id)
        .details(serde_json::json!({
            "network_id": network_id,
            "deleted": summary.total_deleted,
            "anonymized": summary.total_anonymized,
            "exempt": summary.total_exempt,
            "retained_shared": summary.total_retained_shared,
        }))
        .source(AuditSource::Dashboard),
    )
    .await?;

    tx.commit().await?;
    Ok(outcome)
}

/// Atomically execute Bot-Owner network-wide right-to-erasure across every guild in `network_id`,
/// returning the full [`ErasureExecutionOutcome`] (including Ask-a-Mod threads closed for locking).
pub async fn execute_network_member_erasure_outcome(
    pool: &PgPool,
    network_id: i64,
    user_id: u64,
    actor_id: u64,
) -> PrivacyResult<ErasureExecutionOutcome> {
    execute_network_member_erasure_outcome_named(pool, network_id, user_id, actor_id, "").await
}

/// Atomically execute Bot-Owner network-wide right-to-erasure across every guild in `network_id`,
/// its shared `net:<id>` Tomato/privacy scopes, and (when applicable) the shared Givebutter ledger,
/// returning `(summary, verified_donor_guilds_for_role_revocation)`.
pub async fn execute_network_member_erasure(
    pool: &PgPool,
    network_id: i64,
    user_id: u64,
    actor_id: u64,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    let outcome =
        execute_network_member_erasure_outcome(pool, network_id, user_id, actor_id).await?;
    Ok((outcome.summary, outcome.verified_donor_guilds))
}

/// Atomically execute platform-wide right-to-erasure in a single PostgreSQL transaction,
/// returning both the summary and the guild IDs where active verified Supporter links were deleted.
pub async fn execute_member_erasure_returning_donor_guilds(
    pool: &PgPool,
    user_id: u64,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    execute_member_erasure_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Atomically execute platform-wide right-to-erasure in a single PostgreSQL transaction.
pub async fn execute_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    let (summary, _) = execute_member_erasure_returning_donor_guilds(pool, user_id).await?;
    Ok(summary)
}
