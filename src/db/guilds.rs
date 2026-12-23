use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::config::{AppConfig, DEFAULT_PRONOUN_REGEX};
use crate::db::networks::{guild_scope_key, network_scope_key};
use crate::db::settings::{self, GuildSettingsRow};
use crate::serde_snowflake::{self, from_db_id, truncate_chars};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct GuildRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub network_id: Option<i64>,
    pub name: String,
    pub icon_hash: Option<String>,
    pub is_active: bool,
    pub is_primary: bool,
    pub setup_completed_at: Option<String>,
    pub joined_at: String,
    pub last_seen_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GuildWithNetworkRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub network_id: Option<i64>,
    pub network_slug: Option<String>,
    pub network_name: Option<String>,
    pub share_tomato_economy: Option<bool>,
    pub share_privacy_preferences: Option<bool>,
    pub share_givebutter_supporters: Option<bool>,
    pub name: String,
    pub icon_hash: Option<String>,
    pub is_active: bool,
    pub is_primary: bool,
    pub setup_completed_at: Option<String>,
    pub joined_at: String,
    pub last_seen_at: String,
    pub updated_at: String,
}

/// Complete, authoritative per-guild configuration resolved from `guilds`, `community_networks`,
/// and `guild_settings`, with legacy `.env` fallback strictly limited to the primary guild
/// matching `AppConfig.guild_id` (so `.env` role/channel IDs never bleed into other servers).
#[derive(Debug, Clone)]
pub struct ResolvedGuildConfig {
    pub guild_id: u64,
    pub guild_name: Option<String>,
    pub icon_hash: Option<String>,
    pub is_active: bool,
    pub is_primary: bool,
    pub setup_completed_at: Option<String>,
    pub network_id: Option<i64>,
    pub network_slug: Option<String>,
    pub network_name: Option<String>,
    pub tomato_scope_key: String,
    pub privacy_scope_key: String,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,

    // Server Bot Identity
    pub bot_nickname: Option<String>,

    // Onboarding & Pronouns
    pub approval_enabled: bool,
    pub approval_waiting_room_channel_id: Option<u64>,
    pub approval_unapproved_role_id: Option<u64>,
    pub approval_member_role_id: Option<u64>,
    pub pronoun_regex: String,
    pub pronoun_format_hint: Option<String>,

    // Welcome Wagon
    pub welcome_wagon_enabled: bool,
    pub welcome_wagon_role_id: Option<u64>,
    pub welcome_new_in_town_role_id: Option<u64>,
    pub welcome_wagon_report_channel_id: Option<u64>,
    pub welcome_celebration_channel_id: Option<u64>,
    pub welcome_graduation_threshold: i64,

    // Moderation & Flags
    pub flag_moderator_role_ids: HashSet<u64>,
    pub flag_notify_user_ids: Vec<u64>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,

    // Leveling, SAM, Busy & Tomato Cosmetic Role
    pub level_up_channel_id: Option<u64>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: bool,
    pub sam_excluded_channel_ids: HashSet<u64>,
    pub sam_excluded_category_ids: HashSet<u64>,
    pub sam_report_channel_id: Option<u64>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: HashSet<u64>,
    pub xp_excluded_category_ids: HashSet<u64>,
    pub tomato_splatted_role_id: Option<u64>,
    pub tomato_splatted_role_enabled: bool,
    pub tomato_splatted_role_disabled: bool,
    pub tomato_chat_drops_enabled: bool,
    pub busy_mode: String,
    pub busy_exempt_channel_ids: HashSet<u64>,
    pub busy_exempt_category_ids: HashSet<u64>,

    // Existing-Server Onboarding, Grandfathering & Per-Guild Opt-In Controls
    pub onboarding_mode: String,
    pub approval_existing_member_policy: String,
    pub approval_grandfathered_before: Option<String>,
    pub restricted_role_ids: HashSet<u64>,
    pub tomato_enabled: bool,
    pub sam_enabled: bool,
    pub organization_name: Option<String>,

    // Rehearsal Mode (zero-side-effect dry-run & quiet observation)
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub rehearsal_ended_at: Option<String>,
}

impl Default for ResolvedGuildConfig {
    fn default() -> Self {
        Self {
            guild_id: 0,
            guild_name: None,
            icon_hash: None,
            is_active: true,
            is_primary: false,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: "guild:0".to_string(),
            privacy_scope_key: "guild:0".to_string(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
            bot_nickname: None,
            approval_enabled: false,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: None,
            approval_member_role_id: None,
            pronoun_regex: DEFAULT_PRONOUN_REGEX.to_string(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: false,
            welcome_wagon_role_id: None,
            welcome_new_in_town_role_id: None,
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 50,
            flag_moderator_role_ids: HashSet::new(),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: false,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: HashSet::new(),
            sam_excluded_category_ids: HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "off".to_string(),
            xp_excluded_channel_ids: HashSet::new(),
            xp_excluded_category_ids: HashSet::new(),
            tomato_splatted_role_id: None,
            tomato_splatted_role_enabled: false,
            tomato_splatted_role_disabled: true,
            tomato_chat_drops_enabled: false,
            busy_mode: "balanced".to_string(),
            busy_exempt_channel_ids: HashSet::new(),
            busy_exempt_category_ids: HashSet::new(),
            onboarding_mode: "existing_server".to_string(),
            approval_existing_member_policy: "new_joins_only".to_string(),
            approval_grandfathered_before: None,
            restricted_role_ids: HashSet::new(),
            tomato_enabled: false,
            sam_enabled: false,
            organization_name: None,
            rehearsal_mode: false,
            rehearsal_started_at: None,
            rehearsal_ended_at: None,
        }
    }
}

impl ResolvedGuildConfig {
    /// Effective bot display name in this server (custom per-server nickname or default `WLMNOP`).
    pub fn bot_display_name(&self) -> &str {
        self.bot_nickname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::config::DEFAULT_BOT_NAME)
    }

    /// True when the Pronoun Approval / Waiting Room workflow is enabled AND has all required IDs.
    pub fn approval_ready(&self) -> bool {
        self.approval_enabled
            && self.approval_waiting_room_channel_id.is_some()
            && self.approval_unapproved_role_id.is_some()
            && self.approval_member_role_id.is_some()
    }

    /// True when Welcome Wagon tracking/graduation is enabled AND has its required roles configured.
    pub fn welcome_wagon_ready(&self) -> bool {
        self.welcome_wagon_enabled
            && self.welcome_wagon_role_id.is_some()
            && self.welcome_new_in_town_role_id.is_some()
    }

    /// The role of members who still need a welcome. While the welcome team's part of the bot is
    /// switched off, the role can stay chosen, but having it doesn't make anyone a newcomer.
    pub fn newcomer_role_id(&self) -> Option<u64> {
        self.welcome_new_in_town_role_id
            .filter(|_| self.welcome_wagon_enabled)
    }

    /// Effective community / organization display name for this guild (falls back to
    /// `ORGANIZATION_NAME` env config, then guild name, then a neutral default).
    pub fn effective_organization_name(&self, app_config: &AppConfig) -> String {
        self.organization_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                app_config
                    .default_organization_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.guild_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(crate::config::DEFAULT_ORGANIZATION_NAME)
            .to_string()
    }

    /// Unified setup-completion check shared across server picker, owner console, and onboarding.
    /// Brand-new non-primary guilds require explicit completion (`setup_completed_at IS NOT NULL`),
    /// while legacy primary guilds with active `.env`/DB configuration remain marked completed.
    pub fn is_setup_completed(&self) -> bool {
        self.setup_completed_at.is_some()
            || (self.is_primary
                && (self.approval_ready()
                    || self.welcome_wagon_ready()
                    || self.mod_log_channel_id.is_some()))
    }

    /// True when a role ID belongs to this guild's staff, onboarding, or welcome-wagon system roles.
    pub fn is_system_role(&self, role_id: u64) -> bool {
        role_id == self.guild_id
            || self.approval_unapproved_role_id == Some(role_id)
            || self.approval_member_role_id == Some(role_id)
            || self.welcome_wagon_role_id == Some(role_id)
            || self.welcome_new_in_town_role_id == Some(role_id)
            || self.flag_moderator_role_ids.contains(&role_id)
    }
}

pub async fn upsert_guild(
    pool: &PgPool,
    guild_id: u64,
    name: &str,
    icon_hash: Option<&str>,
    is_active: bool,
) -> sqlx::Result<GuildRow> {
    let clean_name = truncate_chars(name.trim(), 120);
    let clean_icon = icon_hash
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 128));

    sqlx::query_as(
        r#"
        INSERT INTO guilds (guild_id, name, icon_hash, is_active, last_seen_at, updated_at)
        VALUES ($1, $2, $3, $4, utc_now_iso(), utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE guilds.name END,
            icon_hash = COALESCE(EXCLUDED.icon_hash, guilds.icon_hash),
            is_active = EXCLUDED.is_active,
            last_seen_at = utc_now_iso(),
            updated_at = utc_now_iso()
        RETURNING
            guild_id, network_id, name, icon_hash, is_active, is_primary,
            setup_completed_at, joined_at, last_seen_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_name)
    .bind(clean_icon)
    .bind(is_active)
    .fetch_one(pool)
    .await
}

pub async fn mark_guild_inactive(pool: &PgPool, guild_id: u64) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE guilds
        SET is_active = FALSE,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mark any currently active DB guild absent from Discord's connected `Ready` list as inactive,
/// returning the list of newly deactivated guild IDs so callers can purge in-memory runtime state.
pub async fn reconcile_active_guilds(
    pool: &PgPool,
    connected_guild_ids: &[u64],
) -> sqlx::Result<Vec<u64>> {
    let connected_i64: Vec<i64> = connected_guild_ids.iter().map(|&id| id as i64).collect();
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        UPDATE guilds
        SET is_active = FALSE,
            updated_at = utc_now_iso()
        WHERE is_active = TRUE
          AND NOT (guild_id = ANY($1))
        RETURNING guild_id
        "#,
    )
    .bind(&connected_i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(id,)| from_db_id(id).map(|nz| nz.get()))
        .collect())
}

pub async fn guild_exists(pool: &PgPool, guild_id: u64) -> sqlx::Result<bool> {
    let found: Option<(i64,)> =
        sqlx::query_as("SELECT guild_id FROM guilds WHERE guild_id = $1 LIMIT 1")
            .bind(guild_id as i64)
            .fetch_optional(pool)
            .await?;
    Ok(found.is_some())
}

pub async fn mark_setup_completed(
    executor: impl sqlx::PgExecutor<'_>,
    guild_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO guilds (guild_id, is_active, setup_completed_at, updated_at)
        VALUES ($1, TRUE, utc_now_iso(), utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            setup_completed_at = COALESCE(guilds.setup_completed_at, utc_now_iso()),
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn get_guild(pool: &PgPool, guild_id: u64) -> sqlx::Result<Option<GuildRow>> {
    sqlx::query_as(
        r#"
        SELECT
            guild_id, network_id, name, icon_hash, is_active, is_primary,
            setup_completed_at, joined_at, last_seen_at, updated_at
        FROM guilds
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn get_guild_with_network(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Option<GuildWithNetworkRow>> {
    sqlx::query_as(
        r#"
        SELECT
            g.guild_id,
            g.network_id,
            n.slug AS network_slug,
            n.name AS network_name,
            n.share_tomato_economy,
            n.share_privacy_preferences,
            n.share_givebutter_supporters,
            g.name,
            g.icon_hash,
            g.is_active,
            g.is_primary,
            g.setup_completed_at,
            g.joined_at,
            g.last_seen_at,
            g.updated_at
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        WHERE g.guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn list_guilds(
    pool: &PgPool,
    active_only: bool,
) -> sqlx::Result<Vec<GuildWithNetworkRow>> {
    sqlx::query_as(
        r#"
        SELECT
            g.guild_id,
            g.network_id,
            n.slug AS network_slug,
            n.name AS network_name,
            n.share_tomato_economy,
            n.share_privacy_preferences,
            n.share_givebutter_supporters,
            g.name,
            g.icon_hash,
            g.is_active,
            g.is_primary,
            g.setup_completed_at,
            g.joined_at,
            g.last_seen_at,
            g.updated_at
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        WHERE ($1 = FALSE OR g.is_active = TRUE)
        ORDER BY g.is_primary DESC, g.is_active DESC, LOWER(g.name) ASC, g.guild_id ASC
        "#,
    )
    .bind(active_only)
    .fetch_all(pool)
    .await
}

pub async fn list_active_guild_ids(pool: &PgPool) -> sqlx::Result<Vec<u64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT guild_id FROM guilds WHERE is_active = TRUE ORDER BY is_primary DESC, guild_id ASC",
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(id,)| from_db_id(id).map(|nz| nz.get()))
        .collect())
}

pub async fn get_primary_guild_id(pool: &PgPool) -> sqlx::Result<Option<u64>> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT guild_id FROM guilds WHERE is_primary = TRUE ORDER BY guild_id ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(id,)| from_db_id(id).map(|nz| nz.get())))
}

/// Designate an existing registered guild as the primary guild, transactionally migrating the
/// shared Givebutter ledger tables from the previous primary guild ID to `guild_id` so verified
/// donor links, transactions, webhooks, and audit history are never orphaned.
/// Returns `Err(sqlx::Error::RowNotFound)` if `guild_id` is not registered in `guilds`.
pub async fn set_primary_guild(pool: &PgPool, guild_id: u64) -> sqlx::Result<()> {
    let target_gid = guild_id as i64;
    let mut tx = pool.begin().await?;

    let target_exists: Option<(i64,)> =
        sqlx::query_as("SELECT guild_id FROM guilds WHERE guild_id = $1 FOR UPDATE")
            .bind(target_gid)
            .fetch_optional(&mut *tx)
            .await?;
    if target_exists.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }

    let previous_primary: Option<(i64,)> = sqlx::query_as(
        "SELECT guild_id FROM guilds WHERE is_primary = TRUE ORDER BY guild_id ASC LIMIT 1 FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let old_gid = previous_primary.map(|(id,)| id);

    if old_gid == Some(target_gid) {
        tx.commit().await?;
        return Ok(());
    }

    sqlx::query(
        "UPDATE guilds SET is_primary = FALSE, updated_at = utc_now_iso() WHERE is_primary = TRUE",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE guilds SET is_primary = TRUE, updated_at = utc_now_iso() WHERE guild_id = $1",
    )
    .bind(target_gid)
    .execute(&mut *tx)
    .await?;

    if let Some(src_gid) = old_gid
        && src_gid > 0
        && src_gid != target_gid
    {
        // 1. donation_records: merge any colliding (provider, external_transaction_id) rows first.
        sqlx::query(
            r#"
            UPDATE donation_records dst
            SET donor_email_hash = COALESCE(src.donor_email_hash, dst.donor_email_hash),
                masked_email = COALESCE(src.masked_email, dst.masked_email),
                amount_cents = GREATEST(dst.amount_cents, src.amount_cents),
                refunded_cents = GREATEST(dst.refunded_cents, src.refunded_cents),
                refund_delta_evidence = dst.refund_delta_evidence || src.refund_delta_evidence,
                legacy_refund_review_cents = NULL,
                status = CASE WHEN src.updated_at > dst.updated_at THEN src.status ELSE dst.status END,
                refunded_at = COALESCE(dst.refunded_at, src.refunded_at),
                updated_at = GREATEST(dst.updated_at, src.updated_at)
            FROM donation_records src
            WHERE src.guild_id = $1
              AND dst.guild_id = $2
              AND dst.provider = src.provider
              AND dst.external_transaction_id = src.external_transaction_id
            "#,
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            DELETE FROM donation_records src
            WHERE src.guild_id = $1
              AND EXISTS (
                  SELECT 1 FROM donation_records dst
                  WHERE dst.guild_id = $2
                    AND dst.provider = src.provider
                    AND dst.external_transaction_id = src.external_transaction_id
              )
            "#,
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE donation_records SET guild_id = $2, legacy_refund_review_cents = NULL, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        // 2. donor_member_links: resolve partial unique index (`uq_donor_member_links_verified_email`)
        //    and pair unique constraint (`uq_donor_member_links_pair`) before moving rows.
        sqlx::query(
            r#"
            UPDATE donor_member_links src
            SET status = 'revoked',
                revoked_at = COALESCE(src.revoked_at, utc_now_iso()),
                revocation_reason = COALESCE(src.revocation_reason, 'Superseded during primary guild transfer'),
                updated_at = utc_now_iso()
            WHERE src.guild_id = $1
              AND src.status = 'verified'
              AND EXISTS (
                  SELECT 1 FROM donor_member_links dst
                  WHERE dst.guild_id = $2
                    AND dst.donor_email_hash = src.donor_email_hash
                    AND dst.status = 'verified'
              )
            "#,
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE donor_member_links dst
            SET status = CASE
                    WHEN dst.status = 'verified' OR src.status = 'verified' THEN 'verified'
                    WHEN src.updated_at > dst.updated_at THEN src.status
                    ELSE dst.status
                END,
                verified_at = COALESCE(dst.verified_at, src.verified_at),
                verified_by = COALESCE(dst.verified_by, src.verified_by),
                role_synced_at = COALESCE(dst.role_synced_at, src.role_synced_at),
                updated_at = GREATEST(dst.updated_at, src.updated_at)
            FROM donor_member_links src
            WHERE src.guild_id = $1
              AND dst.guild_id = $2
              AND dst.donor_email_hash = src.donor_email_hash
              AND dst.member_id = src.member_id
            "#,
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            DELETE FROM donor_member_links src
            WHERE src.guild_id = $1
              AND EXISTS (
                  SELECT 1 FROM donor_member_links dst
                  WHERE dst.guild_id = $2
                    AND dst.donor_email_hash = src.donor_email_hash
                    AND dst.member_id = src.member_id
              )
            "#,
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE donor_member_links SET guild_id = $2, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        // 3. Remaining Givebutter ledger tables (no per-guild unique conflicts).
        sqlx::query(
            "UPDATE donation_claim_challenges SET guild_id = $2, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(src_gid)
        .bind(target_gid)
        .execute(&mut *tx)
        .await?;

        sqlx::query("UPDATE donation_webhook_events SET guild_id = $2 WHERE guild_id = $1")
            .bind(src_gid)
            .bind(target_gid)
            .execute(&mut *tx)
            .await?;

        sqlx::query("UPDATE donation_reconciliation_runs SET guild_id = $2 WHERE guild_id = $1")
            .bind(src_gid)
            .bind(target_gid)
            .execute(&mut *tx)
            .await?;

        sqlx::query("UPDATE donation_claim_audit_events SET guild_id = $2 WHERE guild_id = $1")
            .bind(src_gid)
            .bind(target_gid)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Attach or detach an existing registered guild from a Community Network in a single atomic
/// transaction:
/// - Acquires `community_networks FOR UPDATE` (in ascending ID order) BEFORE `guilds FOR UPDATE`
///   to prevent AB-BA deadlocks with `update_network` / `delete_network_with_tomato_destination`.
/// - Synchronizes GDPR `processing_restrictions` & `privacy_consents` across scope transitions,
///   clearing stale active `net:<old_nid>` rows when the last guild detaches from a network.
/// - Optionally merges `guild:<gid>` Tomato economy into `net:<new_nid>` inside the same
///   transaction when `merge_tomato` is true and the target network shares Tomato economy.
///
/// Returns `(updated_guild_row, merged_tomato_profiles)`, or `Err(sqlx::Error::RowNotFound)` if
/// `guild_id` (or target `network_id`) does not exist.
pub async fn set_guild_network(
    pool: &PgPool,
    guild_id: u64,
    network_id: Option<i64>,
    merge_tomato: bool,
) -> sqlx::Result<(GuildRow, u64)> {
    for _attempt in 0..4 {
        let mut tx = pool.begin().await?;

        // Peek current network assignment BEFORE locking `guilds` so we can lock all involved
        // `community_networks` rows in ascending ID order first.
        let peek: Option<(Option<i64>,)> =
            sqlx::query_as("SELECT network_id FROM guilds WHERE guild_id = $1")
                .bind(guild_id as i64)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((peeked_old_nid,)) = peek else {
            return Err(sqlx::Error::RowNotFound);
        };

        let mut lock_net_ids = BTreeSet::new();
        if let Some(old_nid) = peeked_old_nid {
            lock_net_ids.insert(old_nid);
        }
        if let Some(new_nid) = network_id {
            lock_net_ids.insert(new_nid);
        }

        let mut locked_nets: HashMap<i64, (bool, bool)> = HashMap::new();
        if !lock_net_ids.is_empty() {
            let ids_vec: Vec<i64> = lock_net_ids.iter().copied().collect();
            let rows: Vec<(i64, bool, bool)> = sqlx::query_as(
                r#"
                SELECT id, share_tomato_economy, share_privacy_preferences
                FROM community_networks
                WHERE id = ANY($1)
                ORDER BY id ASC
                FOR UPDATE
                "#,
            )
            .bind(&ids_vec)
            .fetch_all(&mut *tx)
            .await?;
            for (nid, share_tomato, share_privacy) in rows {
                locked_nets.insert(nid, (share_tomato, share_privacy));
            }
        }

        if let Some(new_nid) = network_id
            && !locked_nets.contains_key(&new_nid)
        {
            return Err(sqlx::Error::RowNotFound);
        }

        let existing: GuildRow = sqlx::query_as(
            r#"
            SELECT
                guild_id, network_id, name, icon_hash, is_active, is_primary,
                setup_completed_at, joined_at, last_seen_at, updated_at
            FROM guilds
            WHERE guild_id = $1
            FOR UPDATE
            "#,
        )
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;

        // If a concurrent writer moved this guild onto a network we haven't locked yet,
        // roll back and retry to strictly preserve `community_networks -> guilds` lock order.
        if let Some(actual_old_nid) = existing.network_id
            && !locked_nets.contains_key(&actual_old_nid)
        {
            tx.rollback().await?;
            continue;
        }

        let g_scope = guild_scope_key(guild_id);

        if existing.network_id != network_id {
            if let Some(old_nid) = existing.network_id {
                let old_shares_privacy = locked_nets
                    .get(&old_nid)
                    .is_some_and(|(_, share_privacy)| *share_privacy);
                if old_shares_privacy {
                    let old_net_scope = network_scope_key(old_nid);
                    crate::db::networks::copy_active_privacy_preferences_in_tx(
                        &mut tx,
                        &old_net_scope,
                        &g_scope,
                    )
                    .await?;

                    // When the last guild detaches from `old_nid`, clear active `net:<old_nid>`
                    // privacy rows so stale opt-outs/consents cannot resurrect on future attaches.
                    let (remaining_peers,): (i64,) = sqlx::query_as(
                        "SELECT COUNT(*) FROM guilds WHERE network_id = $1 AND guild_id <> $2",
                    )
                    .bind(old_nid)
                    .bind(guild_id as i64)
                    .fetch_one(&mut *tx)
                    .await?;
                    if remaining_peers == 0 {
                        crate::db::networks::clear_active_privacy_preferences_in_tx(
                            &mut tx,
                            &old_net_scope,
                        )
                        .await?;
                    }
                }
            }

            if let Some(new_nid) = network_id {
                let new_shares_privacy = locked_nets
                    .get(&new_nid)
                    .is_some_and(|(_, share_privacy)| *share_privacy);
                if new_shares_privacy {
                    crate::db::networks::move_privacy_preferences_between_scopes_in_tx(
                        &mut tx,
                        &g_scope,
                        &network_scope_key(new_nid),
                    )
                    .await?;
                }
            }
        }

        let merged_tomato_profiles = if merge_tomato
            && let Some(new_nid) = network_id
            && locked_nets
                .get(&new_nid)
                .is_some_and(|(share_tomato, _)| *share_tomato)
        {
            crate::db::networks::merge_tomato_scopes_in_tx(
                &mut tx,
                &g_scope,
                &network_scope_key(new_nid),
            )
            .await?
        } else {
            0
        };

        let updated: GuildRow = sqlx::query_as(
            r#"
            UPDATE guilds
            SET network_id = $2,
                updated_at = utc_now_iso()
            WHERE guild_id = $1
            RETURNING
                guild_id, network_id, name, icon_hash, is_active, is_primary,
                setup_completed_at, joined_at, last_seen_at, updated_at
            "#,
        )
        .bind(guild_id as i64)
        .bind(network_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        return Ok((updated, merged_tomato_profiles));
    }

    Err(sqlx::Error::Protocol(
        "concurrent network reassignment conflict; please retry".into(),
    ))
}

/// List all active guild IDs eligible to participate in the shared organization Givebutter ledger
/// using any PostgreSQL executor (pool or active transaction).
pub(crate) async fn list_givebutter_participating_guild_ids_exec<'e, E>(
    executor: E,
    fallback_primary_guild_id: Option<u64>,
) -> sqlx::Result<Vec<u64>>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        WITH primary_guild AS (
            SELECT guild_id, network_id
            FROM guilds
            WHERE is_primary = TRUE
            ORDER BY guild_id ASC
            LIMIT 1
        )
        SELECT g.guild_id
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        LEFT JOIN primary_guild pg ON TRUE
        WHERE g.is_active = TRUE
          AND (
              g.is_primary = TRUE
              OR (
                  g.network_id IS NOT NULL
                  AND pg.network_id IS NOT NULL
                  AND g.network_id = pg.network_id
                  AND n.share_givebutter_supporters = TRUE
              )
          )
        ORDER BY g.is_primary DESC, g.guild_id ASC
        "#,
    )
    .fetch_all(executor)
    .await?;

    let mut ids: Vec<u64> = rows
        .into_iter()
        .filter_map(|(id,)| from_db_id(id).map(|nz| nz.get()))
        .collect();
    if ids.is_empty()
        && let Some(primary) = fallback_primary_guild_id
    {
        ids.push(primary);
    }
    Ok(ids)
}

/// List all active guild IDs eligible to participate in the shared organization Givebutter ledger:
/// ONLY the primary guild and active guilds attached to the **primary guild's** Community Network
/// when that network has `share_givebutter_supporters = TRUE`.
pub async fn list_givebutter_participating_guild_ids(
    pool: &PgPool,
    fallback_primary_guild_id: Option<u64>,
) -> sqlx::Result<Vec<u64>> {
    list_givebutter_participating_guild_ids_exec(pool, fallback_primary_guild_id).await
}

/// Resolve full per-guild configuration from PostgreSQL (falling back to `.env` ONLY for the
/// configured legacy primary guild).
pub async fn load_resolved_guild_config(
    pool: &PgPool,
    app_config: &AppConfig,
    guild_id: u64,
) -> sqlx::Result<ResolvedGuildConfig> {
    let (resolved, _) =
        load_resolved_guild_config_with_existence(pool, app_config, guild_id).await?;
    Ok(resolved)
}

/// Resolve full per-guild configuration from PostgreSQL along with whether `guild_id`
/// corresponds to a known guild (present in `guilds`, `guild_settings`, or `AppConfig.guild_id`).
pub async fn load_resolved_guild_config_with_existence(
    pool: &PgPool,
    app_config: &AppConfig,
    guild_id: u64,
) -> sqlx::Result<(ResolvedGuildConfig, bool)> {
    let guild_row = get_guild_with_network(pool, guild_id).await?;
    let db_settings: Option<GuildSettingsRow> =
        settings::get_guild_settings(pool, guild_id).await?;

    let is_env_primary = app_config.guild_id == Some(guild_id);
    let exists = guild_row.is_some() || db_settings.is_some() || is_env_primary;
    let is_primary = guild_row
        .as_ref()
        .map(|g| g.is_primary)
        .unwrap_or(is_env_primary);
    let is_active = guild_row.as_ref().map(|g| g.is_active).unwrap_or(true);
    let network_id = guild_row.as_ref().and_then(|g| g.network_id);
    let share_tomato_economy = guild_row
        .as_ref()
        .and_then(|g| g.share_tomato_economy)
        .unwrap_or(false)
        && network_id.is_some();
    let share_privacy_preferences = guild_row
        .as_ref()
        .and_then(|g| g.share_privacy_preferences)
        .unwrap_or(false)
        && network_id.is_some();

    let primary_network_id: Option<i64> = if !is_primary && network_id.is_some() {
        sqlx::query_scalar(
            "SELECT network_id FROM guilds WHERE is_primary = TRUE ORDER BY guild_id ASC LIMIT 1",
        )
        .fetch_optional(pool)
        .await?
        .flatten()
    } else {
        network_id
    };
    let in_primary_network = network_id.is_some() && network_id == primary_network_id;
    let share_givebutter_supporters = is_primary
        || (in_primary_network
            && guild_row
                .as_ref()
                .and_then(|g| g.share_givebutter_supporters)
                .unwrap_or(false));

    let tomato_scope_key = match (network_id, share_tomato_economy) {
        (Some(nid), true) => network_scope_key(nid),
        _ => guild_scope_key(guild_id),
    };
    let privacy_scope_key = match (network_id, share_privacy_preferences) {
        (Some(nid), true) => network_scope_key(nid),
        _ => guild_scope_key(guild_id),
    };

    let resolve_opt_u64 = |db_val: Option<i64>, field: &str, env_val: Option<u64>| -> Option<u64> {
        let fallback = if is_env_primary { env_val } else { None };
        match &db_settings {
            Some(s) => s.resolve_opt_u64(db_val, field, fallback),
            None => fallback,
        }
    };

    let approval_waiting_room_channel_id = resolve_opt_u64(
        db_settings
            .as_ref()
            .and_then(|s| s.approval_waiting_room_channel_id),
        "approval_waiting_room_channel_id",
        app_config.approval_waiting_room_channel_id,
    );
    let approval_unapproved_role_id = resolve_opt_u64(
        db_settings
            .as_ref()
            .and_then(|s| s.approval_unapproved_role_id),
        "approval_unapproved_role_id",
        app_config.approval_unapproved_role_id,
    );
    let approval_member_role_id = resolve_opt_u64(
        db_settings.as_ref().and_then(|s| s.approval_member_role_id),
        "approval_member_role_id",
        app_config.approval_member_role_id,
    );
    let env_approval_ready = is_env_primary
        && app_config.approval_waiting_room_channel_id.is_some()
        && app_config.approval_unapproved_role_id.is_some()
        && app_config.approval_member_role_id.is_some();
    let approval_enabled = match &db_settings {
        Some(s) if s.approval_enabled => true,
        Some(s) if s.is_field_cleared("approval_enabled") => false,
        _ => env_approval_ready,
    };

    let welcome_wagon_role_id = resolve_opt_u64(
        db_settings.as_ref().and_then(|s| s.welcome_wagon_role_id),
        "welcome_wagon_role_id",
        app_config.welcome_wagon_role_id,
    );
    let welcome_new_in_town_role_id = resolve_opt_u64(
        db_settings
            .as_ref()
            .and_then(|s| s.welcome_new_in_town_role_id),
        "welcome_new_in_town_role_id",
        app_config.welcome_new_in_town_role_id,
    );
    let env_welcome_ready = is_env_primary
        && app_config.welcome_wagon_role_id.is_some()
        && app_config.welcome_new_in_town_role_id.is_some();
    let welcome_wagon_enabled = match &db_settings {
        Some(s) if s.welcome_wagon_enabled => true,
        Some(s) if s.is_field_cleared("welcome_wagon_enabled") => false,
        _ => env_welcome_ready,
    };

    let welcome_wagon_report_channel_id = resolve_opt_u64(
        db_settings
            .as_ref()
            .and_then(|s| s.welcome_wagon_report_channel_id),
        "welcome_wagon_report_channel_id",
        app_config.welcome_wagon_report_channel_id,
    );
    let welcome_celebration_channel_id = resolve_opt_u64(
        db_settings
            .as_ref()
            .and_then(|s| s.welcome_celebration_channel_id),
        "welcome_celebration_channel_id",
        None,
    );
    let welcome_graduation_threshold = db_settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(if is_env_primary {
            app_config.welcome_graduation_threshold
        } else {
            50
        });

    let pronoun_regex = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_regex.clone())
        .unwrap_or_else(|| {
            if is_env_primary {
                app_config.pronoun_regex.clone()
            } else {
                DEFAULT_PRONOUN_REGEX.to_string()
            }
        });
    let pronoun_format_hint = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_format_hint.clone());

    let flag_moderator_role_ids = match &db_settings {
        Some(s) if s.flag_moderator_role_ids.is_some() => s.flag_moderator_roles(),
        Some(s) if s.is_field_cleared("flag_moderator_role_ids") => HashSet::new(),
        _ if is_env_primary => app_config.flag_moderator_role_ids.clone(),
        _ => HashSet::new(),
    };
    let flag_notify_user_ids = match &db_settings {
        Some(s) if s.flag_notify_user_ids.is_some() => s.flag_notify_users(),
        Some(s) if s.is_field_cleared("flag_notify_user_ids") => Vec::new(),
        _ if is_env_primary => app_config.flag_notify_user_ids.clone(),
        _ => Vec::new(),
    };

    let mod_log_channel_id = resolve_opt_u64(
        db_settings.as_ref().and_then(|s| s.mod_log_channel_id),
        "mod_log_channel_id",
        app_config.mod_log_channel_id,
    );
    let flag_alert_channel_id = resolve_opt_u64(
        db_settings.as_ref().and_then(|s| s.flag_alert_channel_id),
        "flag_alert_channel_id",
        app_config.flag_alert_channel_id,
    );
    let level_up_channel_id = resolve_opt_u64(
        db_settings.as_ref().and_then(|s| s.level_up_channel_id),
        "level_up_channel_id",
        None,
    );
    let level_up_announcements = db_settings
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(is_primary);
    let level_up_overflow_only = db_settings
        .as_ref()
        .map(|s| s.level_up_overflow_only)
        .unwrap_or(false);

    let sam_excluded_channel_ids = db_settings
        .as_ref()
        .map(|s| s.excluded_sam_channels())
        .unwrap_or_default();
    let sam_excluded_category_ids = db_settings
        .as_ref()
        .map(|s| s.excluded_sam_categories())
        .unwrap_or_default();
    let sam_report_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.sam_report_channel_id)
        .and_then(from_db_id)
        .map(|id| id.get());
    let sam_digest_cadence = db_settings
        .as_ref()
        .map(|s| s.sam_digest_cadence_str().to_string())
        .unwrap_or_else(|| "off".to_string());

    let xp_excluded_channel_ids = db_settings
        .as_ref()
        .map(|s| s.excluded_xp_channels())
        .unwrap_or_default();
    let xp_excluded_category_ids = db_settings
        .as_ref()
        .map(|s| s.excluded_xp_categories())
        .unwrap_or_default();

    let tomato_splatted_role_id = db_settings.as_ref().and_then(|s| {
        s.resolve_opt_u64(s.tomato_splatted_role_id, "tomato_splatted_role_id", None)
    });
    let tomato_splatted_role_disabled = match &db_settings {
        Some(s) => {
            s.is_field_cleared("tomato_splatted_role_id")
                || (!s.tomato_splatted_role_enabled && tomato_splatted_role_id.is_none())
        }
        None => !is_primary,
    };
    let tomato_splatted_role_enabled = !tomato_splatted_role_disabled;
    let tomato_chat_drops_enabled = db_settings
        .as_ref()
        .map(|s| s.tomato_chat_drops_enabled)
        .unwrap_or(is_primary);

    let busy_mode = db_settings
        .as_ref()
        .map(|s| s.busy_mode_str().to_string())
        .unwrap_or_else(|| "balanced".to_string());
    let busy_exempt_channel_ids = db_settings
        .as_ref()
        .map(|s| s.busy_exempt_channels())
        .unwrap_or_default();
    let busy_exempt_category_ids = db_settings
        .as_ref()
        .map(|s| s.busy_exempt_categories())
        .unwrap_or_default();

    let bot_nickname = db_settings
        .as_ref()
        .and_then(|s| s.bot_nickname.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let onboarding_mode = db_settings
        .as_ref()
        .map(|s| s.onboarding_mode_str().to_string())
        .unwrap_or_else(|| "existing_server".to_string());
    let approval_existing_member_policy = db_settings
        .as_ref()
        .map(|s| s.approval_existing_member_policy_str().to_string())
        .unwrap_or_else(|| "new_joins_only".to_string());
    let approval_grandfathered_before = db_settings
        .as_ref()
        .and_then(|s| s.approval_grandfathered_before.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let restricted_role_ids = db_settings
        .as_ref()
        .map(|s| s.restricted_roles())
        .unwrap_or_default();
    let tomato_enabled = db_settings
        .as_ref()
        .and_then(|s| s.tomato_enabled)
        .unwrap_or(is_primary);
    let sam_enabled = db_settings
        .as_ref()
        .and_then(|s| s.sam_enabled)
        .unwrap_or(is_primary || sam_digest_cadence != "off");
    let organization_name = db_settings
        .as_ref()
        .and_then(|s| s.organization_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let rehearsal_mode = db_settings
        .as_ref()
        .map(|s| s.rehearsal_mode)
        .unwrap_or(false);
    let rehearsal_started_at = db_settings
        .as_ref()
        .and_then(|s| s.rehearsal_started_at.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let rehearsal_ended_at = db_settings
        .as_ref()
        .and_then(|s| s.rehearsal_ended_at.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Ok((
        ResolvedGuildConfig {
            guild_id,
            guild_name: guild_row
                .as_ref()
                .map(|g| g.name.clone())
                .filter(|s| !s.is_empty()),
            icon_hash: guild_row.as_ref().and_then(|g| g.icon_hash.clone()),
            is_active,
            is_primary,
            setup_completed_at: guild_row
                .as_ref()
                .and_then(|g| g.setup_completed_at.clone()),
            network_id,
            network_slug: guild_row.as_ref().and_then(|g| g.network_slug.clone()),
            network_name: guild_row.as_ref().and_then(|g| g.network_name.clone()),
            tomato_scope_key,
            privacy_scope_key,
            share_tomato_economy,
            share_privacy_preferences,
            share_givebutter_supporters,
            bot_nickname,
            approval_enabled,
            approval_waiting_room_channel_id,
            approval_unapproved_role_id,
            approval_member_role_id,
            pronoun_regex,
            pronoun_format_hint,
            welcome_wagon_enabled,
            welcome_wagon_role_id,
            welcome_new_in_town_role_id,
            welcome_wagon_report_channel_id,
            welcome_celebration_channel_id,
            welcome_graduation_threshold,
            flag_moderator_role_ids,
            flag_notify_user_ids,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements,
            level_up_overflow_only,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            tomato_splatted_role_enabled,
            tomato_splatted_role_disabled,
            tomato_chat_drops_enabled,
            busy_mode,
            busy_exempt_channel_ids,
            busy_exempt_category_ids,
            onboarding_mode,
            approval_existing_member_policy,
            approval_grandfathered_before,
            restricted_role_ids,
            tomato_enabled,
            sam_enabled,
            organization_name,
            rehearsal_mode,
            rehearsal_started_at,
            rehearsal_ended_at,
        },
        exists,
    ))
}

/// Returns `true` when `guild_id` is registered in `guilds` with `is_primary = FALSE`.
/// Used so newly onboarded non-primary guilds default to safe opt-in feature states when no
/// feature settings row has been explicitly saved yet, while keeping legacy primary-guild and
/// isolated unit-test defaults backwards-compatible.
pub async fn is_registered_non_primary_guild(pool: &PgPool, guild_id: u64) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT is_primary FROM guilds WHERE guild_id = $1")
        .bind(guild_id as i64)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        == Some(false)
}

/// Idempotent startup bootstrap for deployments upgrading from single-guild `.env`:
/// 1. Ensures `PRIMARY_GUILD_ID`/`GUILD_ID` exists in `guilds` (marking it primary if no primary is set).
/// 2. Finalizes any sentinel `guild_id = 0` / `scope_key = 'guild:0'` rows left by migration `0016`
///    (or legacy SQLite import) onto that primary guild ID.
/// 3. Seeds `donation_settings.enabled = TRUE` for the primary guild when unconfigured.
pub async fn bootstrap_primary_guild_from_env(
    pool: &PgPool,
    app_config: &AppConfig,
) -> sqlx::Result<()> {
    let Some(gid) = app_config.guild_id else {
        return Ok(());
    };
    let gid_i64 = gid as i64;
    let target_scope = guild_scope_key(gid);

    let mut tx = pool.begin().await?;
    let existing_primary: Option<(i64,)> =
        sqlx::query_as("SELECT guild_id FROM guilds WHERE is_primary = TRUE LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;

    let should_mark_primary = existing_primary.is_none();
    sqlx::query(
        r#"
        INSERT INTO guilds (guild_id, is_active, is_primary, updated_at)
        VALUES ($1, TRUE, $2, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            is_primary = CASE WHEN $2 THEN TRUE ELSE guilds.is_primary END,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid_i64)
    .bind(should_mark_primary)
    .execute(&mut *tx)
    .await?;

    // Preserve legacy-on passive defaults for the primary guild when unconfigured.
    sqlx::query(
        r#"
        INSERT INTO guild_settings (
            guild_id,
            level_up_announcements,
            tomato_chat_drops_enabled,
            tomato_splatted_role_enabled,
            updated_at
        )
        VALUES ($1, TRUE, TRUE, TRUE, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .execute(&mut *tx)
    .await?;

    // Seed `donation_settings.enabled = TRUE` for the primary guild when unconfigured so
    // upgrading from single-guild `.env` never silently disables Givebutter supporter claims.
    let default_donation_url = {
        let trimmed = app_config.givebutter_donation_url.trim();
        if trimmed.starts_with("https://") && trimmed.len() <= 300 {
            trimmed
        } else {
            crate::db::donations::DEFAULT_DONATION_URL
        }
    };
    sqlx::query(
        r#"
        INSERT INTO donation_settings (
            guild_id, enabled, donation_url, supporter_role_id, updated_at
        )
        VALUES ($1, TRUE, $2, $3, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .bind(default_donation_url)
    .bind(app_config.supporter_role_id.map(|id| id as i64))
    .execute(&mut *tx)
    .await?;

    // Migrate any sentinel 0 / NULL rows cleanly without violating composite PKs.
    sqlx::query(
        r#"
        INSERT INTO scheduled_job_runs (guild_id, job_name, last_run_at)
        SELECT $1, job_name, last_run_at
        FROM scheduled_job_runs
        WHERE guild_id = 0 AND job_name <> 'donation_reconciliation'
        ON CONFLICT (guild_id, job_name) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM scheduled_job_runs WHERE guild_id = 0 AND job_name <> 'donation_reconciliation'",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE dsr_compliance_archive SET guild_id = $1 WHERE guild_id IS NULL")
        .bind(gid_i64)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO activity (guild_id, user_id, message_count, created_at, updated_at)
        SELECT $1, user_id, message_count, created_at, updated_at
        FROM activity WHERE guild_id = 0
        ON CONFLICT (guild_id, user_id) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM activity WHERE guild_id = 0")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO graduation_queue (guild_id, user_id, requested_by, added_at)
        SELECT $1, user_id, requested_by, added_at
        FROM graduation_queue WHERE guild_id = 0
        ON CONFLICT (guild_id, user_id) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM graduation_queue WHERE guild_id = 0")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO tomato_stats (
            scope_key, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, splatted_until, created_at, updated_at
        )
        SELECT
            $1, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, splatted_until, created_at, updated_at
        FROM tomato_stats WHERE scope_key = 'guild:0'
        ON CONFLICT (scope_key, user_id) DO NOTHING
        "#,
    )
    .bind(&target_scope)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until)
        SELECT $1, user_id, splatted_until
        FROM tomato_stats
        WHERE scope_key = 'guild:0' AND splatted_until IS NOT NULL
        ON CONFLICT (guild_id, user_id) DO NOTHING
        "#,
    )
    .bind(gid_i64)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM tomato_stats WHERE scope_key = 'guild:0'")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
        SELECT $1, user_id, item_name, quantity
        FROM tomato_inventory WHERE scope_key = 'guild:0'
        ON CONFLICT (scope_key, user_id, item_name) DO NOTHING
        "#,
    )
    .bind(&target_scope)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM tomato_inventory WHERE scope_key = 'guild:0'")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET scope_key = $1
        WHERE scope_key = 'guild:0'
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions existing
              WHERE existing.scope_key = $1
                AND existing.user_id = processing_restrictions.user_id
                AND existing.restriction_type = processing_restrictions.restriction_type
                AND existing.lifted_at IS NULL
                AND processing_restrictions.lifted_at IS NULL
          )
        "#,
    )
    .bind(&target_scope)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM processing_restrictions WHERE scope_key = 'guild:0'")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE privacy_consents
        SET scope_key = $1
        WHERE scope_key = 'guild:0'
          AND NOT EXISTS (
              SELECT 1 FROM privacy_consents existing
              WHERE existing.scope_key = $1
                AND existing.user_id = privacy_consents.user_id
                AND existing.consent_type = privacy_consents.consent_type
                AND existing.revoked_at IS NULL
                AND privacy_consents.revoked_at IS NULL
          )
        "#,
    )
    .bind(&target_scope)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM privacy_consents WHERE scope_key = 'guild:0'")
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}
