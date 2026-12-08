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
#[derive(Debug, Clone)]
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
                    "SELECT COUNT(*) FROM moderation_appeals WHERE reviewer_id = $1",
                    "SELECT COUNT(*) FROM moderation_appeals WHERE reviewer_id = $1 AND guild_id = ANY($2)",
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
                .await?,
            "Staff actor IDs scrubbed while preserving server moderation and community records",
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
                "SELECT COUNT(*) FROM ask_mod_messages WHERE author_id = $1",
                "SELECT COUNT(*) FROM ask_mod_messages WHERE author_id = $1 AND guild_id = ANY($2)",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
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

/// Atomically execute right-to-erasure inside an existing PostgreSQL transaction under `scope`.
pub(crate) async fn execute_member_erasure_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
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

    let del_splatted = exec_guilds(
        tx,
        "DELETE FROM tomato_splatted_states WHERE user_id = $1",
        "DELETE FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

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

    let del_sessions = match guild_filter {
        Some(gids) => {
            let touched_session_ids: Vec<String> = sqlx::query_scalar(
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
            .await?;

            if touched_session_ids.is_empty() {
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

                let excluded_gids: Vec<String> = gids.iter().map(|gid| gid.to_string()).collect();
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
                // the erased guild(s). Never write revocations for untouched sessions.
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
            }
        }
        None => sqlx::query("DELETE FROM sessions WHERE user_id = $1")
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected() as i64,
    };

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
    let anon_onboarding_actors =
        anon_welcome_actors + anon_self_role_creators + anon_census_creators;

    let anon_scheduled_msgs = exec_guilds(
        tx,
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1",
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_q = exec_guilds(
        tx,
        "UPDATE qa_questions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE qa_questions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_a = exec_guilds(
        tx,
        "UPDATE qa_answers SET body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE qa_answers SET body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_sug = exec_guilds(
        tx,
        "UPDATE suggestions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE suggestions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

    let anon_ask_threads = exec_guilds(
        tx,
        "UPDATE ask_mod_threads SET subject = '[redacted]', initial_message = '[redacted]', close_summary = NULL, author_id = 0, last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE ask_mod_threads SET subject = '[redacted]', initial_message = '[redacted]', close_summary = NULL, author_id = 0, last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = ANY($2)",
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

    let anon_ask_msgs = exec_guilds(
        tx,
        "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1",
        "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1 AND guild_id = ANY($2)",
        uid,
        guild_filter,
    )
    .await?;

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

    let anon_mod_appeals = exec_guilds(
        tx,
        "UPDATE moderation_appeals SET reason = '[redacted]', appellant_id = 0, updated_at = utc_now_iso() WHERE appellant_id = $1",
        "UPDATE moderation_appeals SET reason = '[redacted]', appellant_id = 0, updated_at = utc_now_iso() WHERE appellant_id = $1 AND guild_id = ANY($2)",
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

    let anon_appeal_reviewer = exec_guilds(
        tx,
        "UPDATE moderation_appeals SET reviewer_id = NULL WHERE reviewer_id = $1",
        "UPDATE moderation_appeals SET reviewer_id = NULL WHERE reviewer_id = $1 AND guild_id = ANY($2)",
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

    let anon_staff_actor_refs = anon_member_notes_author
        + anon_ask_mod_staff
        + anon_case_comments
        + anon_qa_q_staff
        + anon_qa_a_staff
        + anon_sug_staff
        + anon_appeal_reviewer
        + anon_flag_restriction_staff
        + anon_automod_proposals_staff;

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
            "Text redacted and author removed",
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
            "admin_audit_target_exempt",
            "Admin Audit Log Safety & Privacy Compliance Entries",
            "exempt",
            exempt_admin_audit,
            "Retained for community safety and legal compliance accountability",
        ),
    ];

    Ok((
        finalize_summary(scope.label(), false, steps),
        verified_donor_guilds,
    ))
}

/// Atomically execute right-to-erasure under an explicit `PrivacyScope`.
pub async fn execute_member_erasure_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    let mut tx = pool.begin().await?;
    let result = execute_member_erasure_in_tx(&mut tx, user_id, scope).await?;
    tx.commit().await?;
    Ok(result)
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
    let mut tx = pool.begin().await?;
    let scope = PrivacyScope::for_network_in_tx(&mut tx, network_id).await?;
    let (summary, verified_donor_guilds) =
        execute_member_erasure_in_tx(&mut tx, user_id, &scope).await?;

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
        .actor(Some(actor_id), "")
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
    Ok((summary, verified_donor_guilds))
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
