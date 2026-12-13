mod mutations;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::serde_snowflake;

pub use mutations::{
    SamExclusionMutation, SamExclusionTarget, bind_guild_setting_channel, bind_guild_setting_role,
    list_bot_nicknames, mutate_sam_exclusion, mutate_xp_exclusion, set_approval_grandfather_cutoff,
    set_bot_nickname, set_onboarding_mode, set_rehearsal_mode, set_tomato_splatted_role_id,
    update_level_up_settings, update_sam_digest_settings,
};
pub(crate) use mutations::{set_approval_grandfather_cutoff_in_tx, set_rehearsal_mode_in_tx};

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct GuildSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub bot_nickname: Option<String>,
    pub approval_enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub approval_waiting_room_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub approval_unapproved_role_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub approval_member_role_id: Option<i64>,
    pub welcome_wagon_enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_wagon_role_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_new_in_town_role_id: Option<i64>,
    pub flag_moderator_role_ids: Option<String>,
    pub flag_notify_user_ids: Option<String>,
    pub welcome_graduation_threshold: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_wagon_report_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_celebration_channel_id: Option<i64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_log_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub flag_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub level_up_channel_id: Option<i64>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: bool,
    pub sam_excluded_channel_ids: Option<String>,
    pub sam_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub sam_report_channel_id: Option<i64>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: Option<String>,
    pub xp_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub tomato_splatted_role_id: Option<i64>,
    pub tomato_chat_drops_enabled: bool,
    pub tomato_splatted_role_enabled: bool,
    pub busy_mode: String,
    pub busy_exempt_channel_ids: Option<String>,
    pub busy_exempt_category_ids: Option<String>,
    pub onboarding_mode: String,
    pub approval_existing_member_policy: String,
    pub approval_grandfathered_before: Option<String>,
    pub restricted_role_ids: String,
    pub tomato_enabled: Option<bool>,
    pub sam_enabled: Option<bool>,
    pub organization_name: Option<String>,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub rehearsal_ended_at: Option<String>,
    pub cleared_fields: Option<String>,
    pub updated_at: Option<String>,
}

impl GuildSettingsRow {
    /// Parse the JSON array of field names explicitly cleared by an admin (so `.env` fallback doesn't snap back).
    pub fn cleared_field_set(&self) -> HashSet<String> {
        self.cleared_fields
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    pub fn is_field_cleared(&self, field: &str) -> bool {
        self.cleared_field_set().contains(field)
    }

    pub fn excluded_sam_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.sam_excluded_channel_ids.as_deref())
    }

    pub fn excluded_sam_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.sam_excluded_category_ids.as_deref())
    }

    pub fn excluded_xp_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.xp_excluded_channel_ids.as_deref())
    }

    pub fn excluded_xp_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.xp_excluded_category_ids.as_deref())
    }

    pub fn busy_exempt_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.busy_exempt_channel_ids.as_deref())
    }

    pub fn busy_exempt_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.busy_exempt_category_ids.as_deref())
    }

    pub fn flag_moderator_roles(&self) -> HashSet<u64> {
        parse_id_json_list(self.flag_moderator_role_ids.as_deref())
    }

    pub fn flag_notify_users(&self) -> Vec<u64> {
        parse_id_json_vec(self.flag_notify_user_ids.as_deref())
    }

    pub fn sam_digest_cadence_str(&self) -> &'static str {
        normalize_sam_digest_cadence(Some(self.sam_digest_cadence.as_str()))
    }

    pub fn busy_mode_str(&self) -> &'static str {
        normalize_busy_mode(Some(self.busy_mode.as_str()))
    }

    pub fn onboarding_mode_str(&self) -> &'static str {
        normalize_onboarding_mode(Some(self.onboarding_mode.as_str()))
    }

    pub fn approval_existing_member_policy_str(&self) -> &'static str {
        normalize_approval_existing_member_policy(Some(
            self.approval_existing_member_policy.as_str(),
        ))
    }

    pub fn restricted_roles(&self) -> HashSet<u64> {
        parse_id_json_list(Some(self.restricted_role_ids.as_str()))
    }

    /// Resolve an optional channel ID respecting explicit admin clearing before falling back to `.env`.
    pub fn resolve_opt_u64(
        &self,
        db_val: Option<i64>,
        field_name: &str,
        env_val: Option<u64>,
    ) -> Option<u64> {
        if let Some(id) = db_val.and_then(serde_snowflake::from_db_id) {
            return Some(id.get());
        }
        if self.is_field_cleared(field_name) {
            return None;
        }
        env_val
    }
}

pub(super) fn parse_id_json_list(raw: Option<&str>) -> HashSet<u64> {
    parse_id_json_vec(raw).into_iter().collect()
}

pub(super) fn parse_id_json_vec(raw: Option<&str>) -> Vec<u64> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            serde_snowflake::parse_snowflake(&id)
                .ok()
                .map(|nz| nz.get())
        })
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateGuildSettings {
    pub approval_enabled: Option<bool>,
    pub approval_waiting_room_channel_id: Option<u64>,
    pub approval_unapproved_role_id: Option<u64>,
    pub approval_member_role_id: Option<u64>,
    pub welcome_wagon_enabled: Option<bool>,
    pub welcome_wagon_role_id: Option<u64>,
    pub welcome_new_in_town_role_id: Option<u64>,
    pub flag_moderator_role_ids: Option<Vec<String>>,
    pub flag_notify_user_ids: Option<Vec<String>>,
    pub welcome_graduation_threshold: Option<i64>,
    pub welcome_wagon_report_channel_id: Option<u64>,
    pub welcome_celebration_channel_id: Option<u64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,
    pub level_up_channel_id: Option<u64>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: Option<bool>,
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    pub sam_excluded_category_ids: Option<Vec<String>>,
    pub sam_report_channel_id: Option<u64>,
    pub sam_digest_cadence: Option<String>,
    pub xp_excluded_channel_ids: Option<Vec<String>>,
    pub xp_excluded_category_ids: Option<Vec<String>>,
    pub tomato_splatted_role_id: Option<u64>,
    pub tomato_chat_drops_enabled: Option<bool>,
    pub tomato_splatted_role_enabled: Option<bool>,
    pub busy_mode: Option<String>,
    pub busy_exempt_channel_ids: Option<Vec<String>>,
    pub busy_exempt_category_ids: Option<Vec<String>>,
    pub onboarding_mode: Option<String>,
    pub approval_existing_member_policy: Option<String>,
    pub approval_grandfathered_before: Option<Option<String>>,
    pub restricted_role_ids: Option<Vec<String>>,
    pub tomato_enabled: Option<bool>,
    pub sam_enabled: Option<bool>,
    pub organization_name: Option<Option<String>>,
    pub rehearsal_mode: Option<bool>,
    pub rehearsal_started_at: Option<Option<String>>,
    pub rehearsal_ended_at: Option<Option<String>>,
    pub cleared_fields: Vec<String>,
}

pub fn normalize_sam_digest_cadence(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("off") {
        "daily" => "daily",
        "weekly" => "weekly",
        "alerts_only" => "alerts_only",
        _ => "off",
    }
}

pub fn normalize_busy_mode(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("balanced") {
        "off" => "off",
        "gentle" => "gentle",
        "strict" => "strict",
        _ => "balanced",
    }
}

pub fn normalize_onboarding_mode(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("existing_server") {
        "new_server" => "new_server",
        _ => "existing_server",
    }
}

pub fn normalize_approval_existing_member_policy(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("new_joins_only") {
        "audit_only" => "audit_only",
        "enforce_all" => "enforce_all",
        _ => "new_joins_only",
    }
}

pub async fn get_guild_settings(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Option<GuildSettingsRow>> {
    sqlx::query_as(
        r#"
        SELECT
            guild_id,
            bot_nickname,
            COALESCE(approval_enabled, FALSE) AS approval_enabled,
            approval_waiting_room_channel_id,
            approval_unapproved_role_id,
            approval_member_role_id,
            COALESCE(welcome_wagon_enabled, FALSE) AS welcome_wagon_enabled,
            welcome_wagon_role_id,
            welcome_new_in_town_role_id,
            flag_moderator_role_ids,
            flag_notify_user_ids,
            welcome_graduation_threshold,
            welcome_wagon_report_channel_id,
            welcome_celebration_channel_id,
            pronoun_regex,
            pronoun_format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements,
            COALESCE(level_up_overflow_only, FALSE) AS level_up_overflow_only,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            COALESCE(sam_digest_cadence, 'off') AS sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            COALESCE(tomato_chat_drops_enabled, FALSE) AS tomato_chat_drops_enabled,
            COALESCE(tomato_splatted_role_enabled, FALSE) AS tomato_splatted_role_enabled,
            COALESCE(busy_mode, 'balanced') AS busy_mode,
            busy_exempt_channel_ids,
            busy_exempt_category_ids,
            COALESCE(onboarding_mode, 'existing_server') AS onboarding_mode,
            COALESCE(approval_existing_member_policy, 'new_joins_only') AS approval_existing_member_policy,
            approval_grandfathered_before,
            COALESCE(restricted_role_ids, '[]') AS restricted_role_ids,
            tomato_enabled,
            sam_enabled,
            organization_name,
            COALESCE(rehearsal_mode, FALSE) AS rehearsal_mode,
            rehearsal_started_at,
            rehearsal_ended_at,
            cleared_fields,
            updated_at
        FROM guild_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn upsert_guild_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &UpdateGuildSettings,
) -> sqlx::Result<GuildSettingsRow> {
    let flag_mod_roles = update
        .flag_moderator_role_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let flag_notify_users = update
        .flag_notify_user_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let sam_excl_ch = update
        .sam_excluded_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let sam_excl_cat = update
        .sam_excluded_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let xp_excl_ch = update
        .xp_excluded_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let xp_excl_cat = update
        .xp_excluded_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let busy_ex_ch = update
        .busy_exempt_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let busy_ex_cat = update
        .busy_exempt_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let sam_cadence = update
        .sam_digest_cadence
        .as_deref()
        .map(|s| normalize_sam_digest_cadence(Some(s)));
    let busy_mode = update
        .busy_mode
        .as_deref()
        .map(|s| normalize_busy_mode(Some(s)));
    let onboarding_mode = update
        .onboarding_mode
        .as_deref()
        .map(|s| normalize_onboarding_mode(Some(s)));
    let approval_existing_member_policy = update
        .approval_existing_member_policy
        .as_deref()
        .map(|s| normalize_approval_existing_member_policy(Some(s)));
    let (should_update_grandfather, grandfather_val) = match &update.approval_grandfathered_before {
        Some(opt) => (true, opt.as_deref()),
        None => (false, None),
    };
    let restricted_roles_json = update
        .restricted_role_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let (should_update_org_name, org_name_val) = match &update.organization_name {
        Some(opt) => (true, opt.as_deref()),
        None => (false, None),
    };
    let (should_update_rehearsal_started, rehearsal_started_val) =
        match &update.rehearsal_started_at {
            Some(opt) => (true, opt.as_deref()),
            None => (false, None),
        };
    let (should_update_rehearsal_ended, rehearsal_ended_val) = match &update.rehearsal_ended_at {
        Some(opt) => (true, opt.as_deref()),
        None => (false, None),
    };
    let cleared_json = serde_json::to_string(&update.cleared_fields).ok();
    let splatted_role_enabled_patch = update.tomato_splatted_role_enabled.or_else(|| {
        if update
            .cleared_fields
            .iter()
            .any(|f| f == "tomato_splatted_role_id")
        {
            Some(false)
        } else if update.tomato_splatted_role_id.is_some() {
            Some(true)
        } else {
            None
        }
    });

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    // Acquire a row-level lock before writing so concurrent atomic mutations
    // (update_sam_digest_settings, update_level_up_settings, set_tomato_splatted_role_id, etc.)
    // serialize cleanly against full-settings updates.
    sqlx::query("SELECT guild_id FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
        .bind(guild_id as i64)
        .fetch_one(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE guild_settings SET
            approval_enabled = COALESCE($23, guild_settings.approval_enabled),
            approval_waiting_room_channel_id = $24,
            approval_unapproved_role_id = $25,
            approval_member_role_id = $26,
            welcome_wagon_enabled = COALESCE($27, guild_settings.welcome_wagon_enabled),
            welcome_wagon_role_id = $28,
            welcome_new_in_town_role_id = $29,
            flag_moderator_role_ids = COALESCE($30, guild_settings.flag_moderator_role_ids),
            flag_notify_user_ids = COALESCE($31, guild_settings.flag_notify_user_ids),
            welcome_graduation_threshold = $2,
            welcome_wagon_report_channel_id = $3,
            welcome_celebration_channel_id = $4,
            pronoun_regex = $5,
            pronoun_format_hint = $6,
            mod_log_channel_id = $7,
            flag_alert_channel_id = $8,
            level_up_channel_id = $9,
            level_up_announcements = $10,
            level_up_overflow_only = COALESCE($11, guild_settings.level_up_overflow_only),
            sam_excluded_channel_ids = COALESCE($12, guild_settings.sam_excluded_channel_ids),
            sam_excluded_category_ids = COALESCE($13, guild_settings.sam_excluded_category_ids),
            sam_report_channel_id = $14,
            sam_digest_cadence = COALESCE($15, guild_settings.sam_digest_cadence),
            xp_excluded_channel_ids = COALESCE($16, guild_settings.xp_excluded_channel_ids),
            xp_excluded_category_ids = COALESCE($17, guild_settings.xp_excluded_category_ids),
            tomato_splatted_role_id = $18,
            tomato_chat_drops_enabled = COALESCE($32, guild_settings.tomato_chat_drops_enabled),
            tomato_splatted_role_enabled = COALESCE($33, guild_settings.tomato_splatted_role_enabled),
            busy_mode = COALESCE($19, guild_settings.busy_mode),
            busy_exempt_channel_ids = COALESCE($20, guild_settings.busy_exempt_channel_ids),
            busy_exempt_category_ids = COALESCE($21, guild_settings.busy_exempt_category_ids),
            onboarding_mode = COALESCE($34, guild_settings.onboarding_mode),
            approval_existing_member_policy = COALESCE($35, guild_settings.approval_existing_member_policy),
            approval_grandfathered_before = CASE
                WHEN $36 THEN $37
                ELSE guild_settings.approval_grandfathered_before
            END,
            restricted_role_ids = COALESCE($38, guild_settings.restricted_role_ids),
            tomato_enabled = COALESCE($39, guild_settings.tomato_enabled),
            sam_enabled = COALESCE($40, guild_settings.sam_enabled),
            organization_name = CASE
                WHEN $41 THEN $42
                ELSE guild_settings.organization_name
            END,
            rehearsal_mode = COALESCE($43, guild_settings.rehearsal_mode),
            rehearsal_started_at = CASE
                WHEN $44 THEN $45
                ELSE guild_settings.rehearsal_started_at
            END,
            rehearsal_ended_at = CASE
                WHEN $46 THEN $47
                ELSE guild_settings.rehearsal_ended_at
            END,
            cleared_fields = $22,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.welcome_graduation_threshold)
    .bind(update.welcome_wagon_report_channel_id.map(|id| id as i64))
    .bind(update.welcome_celebration_channel_id.map(|id| id as i64))
    .bind(&update.pronoun_regex)
    .bind(&update.pronoun_format_hint)
    .bind(update.mod_log_channel_id.map(|id| id as i64))
    .bind(update.flag_alert_channel_id.map(|id| id as i64))
    .bind(update.level_up_channel_id.map(|id| id as i64))
    .bind(update.level_up_announcements)
    .bind(update.level_up_overflow_only)
    .bind(&sam_excl_ch)
    .bind(&sam_excl_cat)
    .bind(update.sam_report_channel_id.map(|id| id as i64))
    .bind(sam_cadence)
    .bind(&xp_excl_ch)
    .bind(&xp_excl_cat)
    .bind(update.tomato_splatted_role_id.map(|id| id as i64))
    .bind(busy_mode)
    .bind(&busy_ex_ch)
    .bind(&busy_ex_cat)
    .bind(&cleared_json)
    .bind(update.approval_enabled)
    .bind(update.approval_waiting_room_channel_id.map(|id| id as i64))
    .bind(update.approval_unapproved_role_id.map(|id| id as i64))
    .bind(update.approval_member_role_id.map(|id| id as i64))
    .bind(update.welcome_wagon_enabled)
    .bind(update.welcome_wagon_role_id.map(|id| id as i64))
    .bind(update.welcome_new_in_town_role_id.map(|id| id as i64))
    .bind(&flag_mod_roles)
    .bind(&flag_notify_users)
    .bind(update.tomato_chat_drops_enabled)
    .bind(splatted_role_enabled_patch)
    .bind(onboarding_mode)
    .bind(approval_existing_member_policy)
    .bind(should_update_grandfather)
    .bind(grandfather_val)
    .bind(&restricted_roles_json)
    .bind(update.tomato_enabled)
    .bind(update.sam_enabled)
    .bind(should_update_org_name)
    .bind(org_name_val)
    .bind(update.rehearsal_mode)
    .bind(should_update_rehearsal_started)
    .bind(rehearsal_started_val)
    .bind(should_update_rehearsal_ended)
    .bind(rehearsal_ended_val)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}
