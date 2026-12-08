mod bot_nickname;
mod types;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use regex::RegexBuilder;
use serenity::model::id::{GuildId, RoleId, UserId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::tomato_game::{
    is_reserved_splatted_role, spawn_old_splatted_role_cleanup, validate_cosmetic_splatted_role,
};
use crate::db;
use crate::db::settings::UpdateGuildSettings;
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::{
    AllowedChannelKinds, internal_db_error, parse_optional_snowflake,
    validate_guild_channel_strict, validate_snowflake_vec,
};
pub use bot_nickname::{
    BotNicknameResponse, UpdateBotNicknameRequest, update_bot_nickname, validate_bot_nickname,
};
pub use types::{ConfigResponse, ConfigUpdateRequest, PatchField};

fn sorted_id_strings(ids: impl IntoIterator<Item = u64>) -> Vec<String> {
    let mut v: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    v.sort();
    v
}

pub const MAX_FLAG_NOTIFY_USER_IDS: usize = 25;

/// Strictly verify that `user_id` is an active non-bot member of `guild_id` (`SEC-05`):
/// - When connected to Discord: checks guild cache first, falling back to live Discord REST
///   `GuildId::member`; rejects non-members (`400`) and bot accounts (`400`), and fails closed
///   (`503`) on transient Discord API errors.
/// - When disconnected AND `DISCORD_BOT_TOKEN` is configured: fails closed (`503`) to prevent
///   offline cross-guild DM spam injection.
/// - Only when `discord_handle` is `None` AND `discord_bot_token` is `None` (headless API-only
///   test harness that can never connect to Discord) does validation return `Ok(())`.
pub(crate) async fn validate_guild_member_strict(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    label: &str,
) -> Result<(), ApiError> {
    let Some(handle) = state.discord_handle().await else {
        if state.config.discord_bot_token.is_some() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "Discord bot is currently offline; reconnect the bot before validating {label}."
                ),
            ));
        }
        return Ok(());
    };

    let gid = GuildId::new(guild_id);
    let uid = UserId::new(user_id);
    if let Some(is_bot) = handle
        .cache
        .guild(gid)
        .and_then(|g| g.members.get(&uid).map(|m| m.user.bot()))
    {
        if is_bot {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{label} (`{user_id}`) cannot be a bot account."),
            ));
        }
        return Ok(());
    }

    match gid.member(&handle.http, uid).await {
        Ok(member) => {
            if member.user.bot() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("{label} (`{user_id}`) cannot be a bot account."),
                ));
            }
            Ok(())
        }
        Err(serenity::Error::Http(http_err))
            if matches!(
                http_err.status_code(),
                Some(
                    serenity::http::StatusCode::NOT_FOUND | serenity::http::StatusCode::BAD_REQUEST
                )
            ) =>
        {
            Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{label} (`{user_id}`) is not a member of this Discord server."),
            ))
        }
        Err(_) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "Could not verify {label} (`{user_id}`) membership in Discord right now. Try again in a moment."
            ),
        )),
    }
}

/// Strictly validate that `role_id` is NOT `@everyone` (`role_id != guild_id`) unconditionally,
/// and verify guild membership against live Discord guild cache:
/// - Always rejects `@everyone` (`400 Bad Request`), online or offline.
/// - When connected to Discord: fails closed (`503` if guild cache misses; `400` if the role does
///   not belong to `guild_id`).
/// - When disconnected AND `DISCORD_BOT_TOKEN` is configured: fails closed (`503`) to prevent
///   offline foreign-guild role injection.
/// - Only when `discord_handle` is `None` AND `discord_bot_token` is `None` (headless API-only
///   test harness that can never connect to Discord) does validation allow non-`@everyone` role IDs.
pub(crate) async fn validate_guild_role_strict(
    state: &AppState,
    guild_id: u64,
    role_id: u64,
    label: &str,
) -> Result<(), ApiError> {
    if role_id == guild_id {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label} cannot be the @everyone role."),
        ));
    }

    let Some(handle) = state.discord_handle().await else {
        if state.config.discord_bot_token.is_some() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "Discord bot is currently offline; reconnect the bot before validating {label}."
                ),
            ));
        }
        return Ok(());
    };

    let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server role cache is temporarily unavailable. Try again in a moment.",
        ));
    };

    if !guild.roles.contains_key(&RoleId::new(role_id)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label} (`{role_id}`) was not found in this Discord server."),
        ));
    }

    Ok(())
}

pub async fn get_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;
    let bot_identity = state.resolve_bot_guild_identity(gid).await;
    let updated_at = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?
        .and_then(|s| s.updated_at);

    Ok(Json(ConfigResponse {
        guild_id: Some(gid.to_string()),
        bot_nickname: bot_identity.bot_nickname,
        bot_display_name: bot_identity.bot_display_name,
        bot_global_name: bot_identity.bot_global_name,
        bot_can_change_nickname: bot_identity.bot_can_change_nickname,
        network_name: gcfg.network_name.clone(),
        share_tomato_economy: gcfg.share_tomato_economy,
        share_privacy_preferences: gcfg.share_privacy_preferences,
        share_givebutter_supporters: gcfg.share_givebutter_supporters,
        approval_enabled: gcfg.approval_enabled,
        welcome_wagon_enabled: gcfg.welcome_wagon_enabled,
        welcome_graduation_threshold: gcfg.welcome_graduation_threshold,
        welcome_wagon_report_channel_id: gcfg
            .welcome_wagon_report_channel_id
            .map(|id| id.to_string()),
        welcome_celebration_channel_id: gcfg
            .welcome_celebration_channel_id
            .map(|id| id.to_string()),
        pronoun_regex: gcfg.pronoun_regex.clone(),
        pronoun_format_hint: gcfg.pronoun_format_hint.clone(),
        mod_log_channel_id: gcfg.mod_log_channel_id.map(|id| id.to_string()),
        flag_alert_channel_id: gcfg.flag_alert_channel_id.map(|id| id.to_string()),
        level_up_channel_id: gcfg.level_up_channel_id.map(|id| id.to_string()),
        level_up_announcements: gcfg.level_up_announcements,
        level_up_overflow_only: gcfg.level_up_overflow_only,
        sam_excluded_channel_ids: sorted_id_strings(gcfg.sam_excluded_channel_ids.iter().copied()),
        sam_excluded_category_ids: sorted_id_strings(
            gcfg.sam_excluded_category_ids.iter().copied(),
        ),
        sam_report_channel_id: gcfg.sam_report_channel_id.map(|id| id.to_string()),
        sam_digest_cadence: gcfg.sam_digest_cadence.clone(),
        xp_excluded_channel_ids: sorted_id_strings(gcfg.xp_excluded_channel_ids.iter().copied()),
        xp_excluded_category_ids: sorted_id_strings(gcfg.xp_excluded_category_ids.iter().copied()),
        tomato_splatted_role_id: gcfg.tomato_splatted_role_id.map(|id| id.to_string()),
        tomato_splatted_role_disabled: gcfg.tomato_splatted_role_disabled,
        tomato_splatted_role_enabled: gcfg.tomato_splatted_role_enabled,
        tomato_chat_drops_enabled: gcfg.tomato_chat_drops_enabled,
        busy_mode: gcfg.busy_mode.clone(),
        busy_exempt_channel_ids: sorted_id_strings(gcfg.busy_exempt_channel_ids.iter().copied()),
        busy_exempt_category_ids: sorted_id_strings(gcfg.busy_exempt_category_ids.iter().copied()),
        oauth_configured: state.config.oauth_configured(),
        session_secret_ephemeral: state
            .config
            .session_secret
            .as_deref()
            .is_none_or(|s| s.trim().is_empty()),
        updated_at,
        approval_waiting_room_channel_id: gcfg
            .approval_waiting_room_channel_id
            .map(|id| id.to_string()),
        approval_unapproved_role_id: gcfg.approval_unapproved_role_id.map(|id| id.to_string()),
        approval_member_role_id: gcfg.approval_member_role_id.map(|id| id.to_string()),
        welcome_wagon_role_id: gcfg.welcome_wagon_role_id.map(|id| id.to_string()),
        welcome_new_in_town_role_id: gcfg.welcome_new_in_town_role_id.map(|id| id.to_string()),
        flag_moderator_role_ids: sorted_id_strings(gcfg.flag_moderator_role_ids.iter().copied()),
        flag_notify_user_ids: gcfg
            .flag_notify_user_ids
            .iter()
            .map(|id| id.to_string())
            .collect(),
    }))
}

pub async fn update_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    if payload.welcome_graduation_threshold <= 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Graduation threshold must be a positive integer.",
        ));
    }

    let trimmed_regex = payload.pronoun_regex.trim();
    if trimmed_regex.is_empty()
        || trimmed_regex.len() > 256
        || RegexBuilder::new(trimmed_regex)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .build()
            .is_err()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pronoun pattern is invalid or exceeds the 256-character complexity limit.",
        ));
    }

    let current_gcfg = state.guild_config(gid).await;
    let existing = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?;
    let mut cleared_set = existing
        .as_ref()
        .map(|s| s.cleared_field_set())
        .unwrap_or_default();

    // Persist explicit false toggles in `cleared_fields` so primary-guild `.env` IDs cannot
    // override an admin disabling Member Approval or Welcome Wagon.
    if let Some(enabled) = payload.approval_enabled {
        if enabled {
            cleared_set.remove("approval_enabled");
        } else {
            cleared_set.insert("approval_enabled".to_string());
        }
    }
    if let Some(enabled) = payload.welcome_wagon_enabled {
        if enabled {
            cleared_set.remove("welcome_wagon_enabled");
        } else {
            cleared_set.insert("welcome_wagon_enabled".to_string());
        }
    }

    let mut resolve_snowflake_patch = |field: &PatchField<String>,
                                       key: &str,
                                       label: &str,
                                       existing_val: Option<i64>|
     -> Result<Option<u64>, ApiError> {
        match field {
            PatchField::Missing => Ok(existing_val.and_then(from_db_id).map(|n| n.get())),
            PatchField::Null => {
                cleared_set.insert(key.to_string());
                Ok(None)
            }
            PatchField::Value(raw) => {
                let parsed = parse_optional_snowflake(Some(raw.as_str()), label)?;
                if parsed.is_none() {
                    cleared_set.insert(key.to_string());
                } else {
                    cleared_set.remove(key);
                }
                Ok(parsed)
            }
        }
    };

    let approval_waiting_room_channel_id = resolve_snowflake_patch(
        &payload.approval_waiting_room_channel_id,
        "approval_waiting_room_channel_id",
        "Waiting Room channel ID",
        existing
            .as_ref()
            .and_then(|s| s.approval_waiting_room_channel_id),
    )?;
    let approval_unapproved_role_id = resolve_snowflake_patch(
        &payload.approval_unapproved_role_id,
        "approval_unapproved_role_id",
        "Waiting Room / Unapproved role ID",
        existing
            .as_ref()
            .and_then(|s| s.approval_unapproved_role_id),
    )?;
    let approval_member_role_id = resolve_snowflake_patch(
        &payload.approval_member_role_id,
        "approval_member_role_id",
        "Approved Member role ID",
        existing.as_ref().and_then(|s| s.approval_member_role_id),
    )?;
    let welcome_wagon_role_id = resolve_snowflake_patch(
        &payload.welcome_wagon_role_id,
        "welcome_wagon_role_id",
        "Welcome Wagon role ID",
        existing.as_ref().and_then(|s| s.welcome_wagon_role_id),
    )?;
    let welcome_new_in_town_role_id = resolve_snowflake_patch(
        &payload.welcome_new_in_town_role_id,
        "welcome_new_in_town_role_id",
        "New In Town role ID",
        existing
            .as_ref()
            .and_then(|s| s.welcome_new_in_town_role_id),
    )?;

    let report_channel_id = resolve_snowflake_patch(
        &payload.welcome_wagon_report_channel_id,
        "welcome_wagon_report_channel_id",
        "Welcome Wagon report channel ID",
        existing
            .as_ref()
            .and_then(|s| s.welcome_wagon_report_channel_id),
    )?;
    let celebration_channel_id = resolve_snowflake_patch(
        &payload.welcome_celebration_channel_id,
        "welcome_celebration_channel_id",
        "Welcome celebration channel ID",
        existing
            .as_ref()
            .and_then(|s| s.welcome_celebration_channel_id),
    )?;
    let mod_log_channel_id = resolve_snowflake_patch(
        &payload.mod_log_channel_id,
        "mod_log_channel_id",
        "Moderation log channel ID",
        existing.as_ref().and_then(|s| s.mod_log_channel_id),
    )?;
    let flag_alert_channel_id = resolve_snowflake_patch(
        &payload.flag_alert_channel_id,
        "flag_alert_channel_id",
        "Flag alert channel ID",
        existing.as_ref().and_then(|s| s.flag_alert_channel_id),
    )?;
    let level_up_channel_id = resolve_snowflake_patch(
        &payload.level_up_channel_id,
        "level_up_channel_id",
        "Level-up channel ID",
        existing.as_ref().and_then(|s| s.level_up_channel_id),
    )?;
    let sam_report_channel_id = resolve_snowflake_patch(
        &payload.sam_report_channel_id,
        "sam_report_channel_id",
        "SAM digest channel ID",
        existing.as_ref().and_then(|s| s.sam_report_channel_id),
    )?;

    let flag_moderator_role_ids = match &payload.flag_moderator_role_ids {
        Some(list) => {
            let validated = validate_snowflake_vec(list, "Flag moderator roles")?;
            if validated.is_empty() {
                cleared_set.insert("flag_moderator_role_ids".to_string());
            } else {
                cleared_set.remove("flag_moderator_role_ids");
            }
            Some(validated)
        }
        None => None,
    };
    let flag_notify_user_ids = match &payload.flag_notify_user_ids {
        Some(list) => {
            let mut validated = validate_snowflake_vec(list, "Flag notify users")?;
            // Deduplicate while preserving order, then enforce the staff DM fan-out cap (`SEC-05`).
            let mut seen = std::collections::HashSet::with_capacity(validated.len());
            validated.retain(|id| seen.insert(id.clone()));
            if validated.len() > MAX_FLAG_NOTIFY_USER_IDS {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Flag notify users: at most {MAX_FLAG_NOTIFY_USER_IDS} server members are allowed."
                    ),
                ));
            }
            if validated.is_empty() {
                cleared_set.insert("flag_notify_user_ids".to_string());
            } else {
                cleared_set.remove("flag_notify_user_ids");
            }
            Some(validated)
        }
        None => None,
    };

    // Build a candidate ResolvedGuildConfig reflecting the submitted staff/onboarding roles so
    // splatted-role safety checks run against the effective post-save role assignments.
    let mut candidate_gcfg = (*current_gcfg).clone();
    candidate_gcfg.approval_unapproved_role_id = approval_unapproved_role_id.or_else(|| {
        if cleared_set.contains("approval_unapproved_role_id") {
            None
        } else {
            current_gcfg.approval_unapproved_role_id
        }
    });
    candidate_gcfg.approval_member_role_id = approval_member_role_id.or_else(|| {
        if cleared_set.contains("approval_member_role_id") {
            None
        } else {
            current_gcfg.approval_member_role_id
        }
    });
    candidate_gcfg.welcome_wagon_role_id = welcome_wagon_role_id.or_else(|| {
        if cleared_set.contains("welcome_wagon_role_id") {
            None
        } else {
            current_gcfg.welcome_wagon_role_id
        }
    });
    candidate_gcfg.welcome_new_in_town_role_id = welcome_new_in_town_role_id.or_else(|| {
        if cleared_set.contains("welcome_new_in_town_role_id") {
            None
        } else {
            current_gcfg.welcome_new_in_town_role_id
        }
    });
    if let Some(ref mod_roles) = flag_moderator_role_ids {
        candidate_gcfg.flag_moderator_role_ids = mod_roles
            .iter()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
    }

    // Special 3-way semantics for `tomato_splatted_role_id`:
    // Missing -> preserve, Value("auto" | "") -> auto-create mode (cleared flag removed),
    // Null -> explicitly disabled (cleared flag set), Value("<id>") -> specific cosmetic role.
    let prev_splatted_role_id = existing
        .as_ref()
        .and_then(|s| s.tomato_splatted_role_id)
        .and_then(from_db_id)
        .map(|n| n.get());
    let explicit_splatted_role_requested = matches!(
        &payload.tomato_splatted_role_id,
        PatchField::Value(raw)
            if !raw.trim().is_empty() && !raw.trim().eq_ignore_ascii_case("auto")
    );
    let (tomato_splatted_role_id, tomato_splatted_role_enabled_from_patch) = match &payload
        .tomato_splatted_role_id
    {
        PatchField::Missing => (prev_splatted_role_id, None),
        PatchField::Null => {
            cleared_set.insert("tomato_splatted_role_id".to_string());
            (None, Some(false))
        }
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                cleared_set.remove("tomato_splatted_role_id");
                (None, Some(true))
            } else {
                let parsed = parse_optional_snowflake(Some(trimmed), "Tomato Splatted role ID")?;
                cleared_set.remove("tomato_splatted_role_id");
                (parsed, Some(true))
            }
        }
    };
    let tomato_splatted_role_enabled = payload
        .tomato_splatted_role_enabled
        .or(tomato_splatted_role_enabled_from_patch);
    let fallback_supporter_role = current_gcfg
        .is_primary
        .then_some(state.config.supporter_role_id)
        .flatten();
    let configured_supporter_role_id = db::donations::get_settings(
        &state.pool,
        gid,
        &state.config.givebutter_donation_url,
        fallback_supporter_role,
    )
    .await
    .ok()
    .and_then(|d| d.supporter_role_id)
    .and_then(from_db_id)
    .map(|n| n.get())
    .or(fallback_supporter_role);

    if let Some(rid) = tomato_splatted_role_id
        && (is_reserved_splatted_role(gid, rid, &candidate_gcfg)
            || configured_supporter_role_id == Some(rid))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pick a separate cosmetic server role (not @everyone, the Supporter role, or a staff/onboarding role).",
        ));
    }

    let sam_digest_cadence = match payload.sam_digest_cadence.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(val @ ("off" | "daily" | "weekly" | "alerts_only")) => Some(val.to_string()),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "SAM digest cadence must be 'off', 'daily', 'weekly', or 'alerts_only'.",
            ));
        }
    };
    let effective_sam_cadence = sam_digest_cadence
        .as_deref()
        .or_else(|| existing.as_ref().map(|s| s.sam_digest_cadence_str()))
        .unwrap_or("off");
    if effective_sam_cadence != "off" && sam_report_channel_id.is_none() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Choose a SAM digest channel before enabling a scheduled SAM digest cadence.",
        ));
    }

    let busy_mode = match payload.busy_mode.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(val @ ("off" | "gentle" | "balanced" | "strict")) => Some(val.to_string()),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Busy-awareness mode must be 'off', 'gentle', 'balanced', or 'strict'.",
            ));
        }
    };

    // Fail-closed cross-guild validation for every newly assigned or changed channel ID.
    for (label, next_id, prev_id) in [
        (
            "Waiting Room channel",
            approval_waiting_room_channel_id,
            current_gcfg.approval_waiting_room_channel_id,
        ),
        (
            "Welcome Wagon report channel",
            report_channel_id,
            current_gcfg.welcome_wagon_report_channel_id,
        ),
        (
            "Welcome celebration channel",
            celebration_channel_id,
            current_gcfg.welcome_celebration_channel_id,
        ),
        (
            "Moderation log channel",
            mod_log_channel_id,
            current_gcfg.mod_log_channel_id,
        ),
        (
            "Flag alert channel",
            flag_alert_channel_id,
            current_gcfg.flag_alert_channel_id,
        ),
        (
            "Level-up channel",
            level_up_channel_id,
            current_gcfg.level_up_channel_id,
        ),
        (
            "SAM digest channel",
            sam_report_channel_id,
            current_gcfg.sam_report_channel_id,
        ),
    ] {
        if let Some(cid) = next_id
            && next_id != prev_id
        {
            validate_guild_channel_strict(
                &state,
                gid,
                cid,
                label,
                AllowedChannelKinds::TextOrNews,
                false,
                false,
            )
            .await?;
        }
    }

    // Unconditionally reject @everyone (online or offline) and fail closed on newly modified
    // role IDs when the bot or guild role cache is unavailable.
    for (label, next_id, prev_id) in [
        (
            "Waiting Room role",
            approval_unapproved_role_id,
            current_gcfg.approval_unapproved_role_id,
        ),
        (
            "Approved Member role",
            approval_member_role_id,
            current_gcfg.approval_member_role_id,
        ),
        (
            "Welcome Wagon role",
            welcome_wagon_role_id,
            current_gcfg.welcome_wagon_role_id,
        ),
        (
            "New In Town role",
            welcome_new_in_town_role_id,
            current_gcfg.welcome_new_in_town_role_id,
        ),
    ] {
        if let Some(rid) = next_id {
            if rid == gid {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("{label} cannot be the @everyone role."),
                ));
            }
            if next_id != prev_id {
                validate_guild_role_strict(&state, gid, rid, label).await?;
            }
        }
    }
    if let Some(ref mod_roles) = flag_moderator_role_ids {
        for raw_id in mod_roles {
            if let Ok(rid) = raw_id.parse::<u64>() {
                if rid == gid {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Flag moderator roles cannot include @everyone.",
                    ));
                }
                if !current_gcfg.flag_moderator_role_ids.contains(&rid) {
                    validate_guild_role_strict(&state, gid, rid, "Moderator role").await?;
                }
            }
        }
    }
    // Fail-closed guild membership validation for every newly added `flag_notify_user_ids` target
    // so secondary-guild admins cannot abuse the bot to DM arbitrary cross-guild users (`SEC-05`).
    if let Some(ref notify_users) = flag_notify_user_ids {
        for raw_id in notify_users {
            if let Ok(uid) = raw_id.parse::<u64>()
                && !current_gcfg.flag_notify_user_ids.contains(&uid)
            {
                validate_guild_member_strict(&state, gid, uid, "Flag notify user").await?;
            }
        }
    }

    // Validate submitted roles against live guild cache when connected.
    let handle = state.discord_handle().await;
    let mut validated_splatted_role = false;
    if let Some(handle) = handle
        && let Some(guild) = handle.cache.guild(GuildId::new(gid))
    {
        for (label, opt_rid) in [
            ("Waiting Room role", approval_unapproved_role_id),
            ("Approved Member role", approval_member_role_id),
            ("Welcome Wagon role", welcome_wagon_role_id),
            ("New In Town role", welcome_new_in_town_role_id),
        ] {
            if let Some(rid) = opt_rid
                && !guild.roles.contains_key(&RoleId::new(rid))
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("{label} (`{rid}`) was not found in this Discord server."),
                ));
            }
        }
        if let Some(ref mod_roles) = flag_moderator_role_ids {
            for raw_id in mod_roles {
                if let Ok(rid) = raw_id.parse::<u64>()
                    && !guild.roles.contains_key(&RoleId::new(rid))
                {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Moderator role (`{rid}`) was not found in this Discord server."),
                    ));
                }
            }
        }
        if let Some(rid) = tomato_splatted_role_id {
            let bot_id = handle.cache.current_user().id;
            let Some(role) = guild.roles.get(&RoleId::new(rid)) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Tomato Splatted role (`{rid}`) was not found in this Discord server."),
                ));
            };
            if let Err(reason) =
                validate_cosmetic_splatted_role(&guild, bot_id, role, &candidate_gcfg)
            {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, reason));
            }
            validated_splatted_role = true;
        }
    }
    if explicit_splatted_role_requested
        && tomato_splatted_role_id.is_some()
        && tomato_splatted_role_id != prev_splatted_role_id
        && !validated_splatted_role
    {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Cannot verify that Discord role while the bot is offline. Try again once the bot is connected.",
        ));
    }

    let sam_excluded_channel_ids = match &payload.sam_excluded_channel_ids {
        Some(list) => Some(validate_snowflake_vec(list, "SAM excluded channels")?),
        None => None,
    };
    let sam_excluded_category_ids = match &payload.sam_excluded_category_ids {
        Some(list) => Some(validate_snowflake_vec(list, "SAM excluded categories")?),
        None => None,
    };
    let xp_excluded_channel_ids = match &payload.xp_excluded_channel_ids {
        Some(list) => Some(validate_snowflake_vec(list, "XP excluded channels")?),
        None => None,
    };
    let xp_excluded_category_ids = match &payload.xp_excluded_category_ids {
        Some(list) => Some(validate_snowflake_vec(list, "XP excluded categories")?),
        None => None,
    };
    let busy_exempt_channel_ids = match &payload.busy_exempt_channel_ids {
        Some(list) => Some(validate_snowflake_vec(list, "Busy-exempt channels")?),
        None => None,
    };
    let busy_exempt_category_ids = match &payload.busy_exempt_category_ids {
        Some(list) => Some(validate_snowflake_vec(list, "Busy-exempt categories")?),
        None => None,
    };

    let format_hint = match &payload.pronoun_format_hint {
        PatchField::Missing => existing
            .as_ref()
            .and_then(|s| s.pronoun_format_hint.clone()),
        PatchField::Null => None,
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, 150))
            }
        }
    };

    let mut cleared_fields: Vec<String> = cleared_set.into_iter().collect();
    cleared_fields.sort();
    let audit_cleared_fields = cleared_fields.clone();
    let audit_busy_mode = busy_mode.clone();
    let audit_sam_cadence = sam_digest_cadence.clone();

    db::settings::upsert_guild_settings(
        &state.pool,
        gid,
        &UpdateGuildSettings {
            approval_enabled: payload.approval_enabled,
            approval_waiting_room_channel_id,
            approval_unapproved_role_id,
            approval_member_role_id,
            welcome_wagon_enabled: payload.welcome_wagon_enabled,
            welcome_wagon_role_id,
            welcome_new_in_town_role_id,
            flag_moderator_role_ids,
            flag_notify_user_ids,
            welcome_graduation_threshold: Some(payload.welcome_graduation_threshold),
            welcome_wagon_report_channel_id: report_channel_id,
            welcome_celebration_channel_id: celebration_channel_id,
            pronoun_regex: Some(trimmed_regex.to_string()),
            pronoun_format_hint: format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements: payload.level_up_announcements,
            level_up_overflow_only: payload.level_up_overflow_only,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            tomato_chat_drops_enabled: payload.tomato_chat_drops_enabled,
            tomato_splatted_role_enabled,
            busy_mode,
            busy_exempt_channel_ids,
            busy_exempt_category_ids,
            cleared_fields,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

    let _ = db::guilds::mark_setup_completed(&state.pool, gid).await;
    state.invalidate_guild_config(gid);

    if let Some(old_rid) = prev_splatted_role_id
        && Some(old_rid) != tomato_splatted_role_id
    {
        spawn_old_splatted_role_cleanup(state.clone(), GuildId::new(gid), RoleId::new(old_rid));
    }

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "config_updated",
        None,
        None,
        staff_uid,
        &format!(
            "Updated guild settings (threshold={}, announcements={})",
            payload.welcome_graduation_threshold, payload.level_up_announcements
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Config,
            "config.settings_updated",
            "Updated server configuration settings",
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            gid,
            "Guild Settings",
        )
        .details(serde_json::json!({
            "approval_enabled": payload.approval_enabled,
            "welcome_wagon_enabled": payload.welcome_wagon_enabled,
            "welcome_graduation_threshold": payload.welcome_graduation_threshold,
            "level_up_announcements": payload.level_up_announcements,
            "sam_digest_cadence": audit_sam_cadence,
            "busy_mode": audit_busy_mode,
            "cleared_fields": audit_cleared_fields,
        })),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    get_config(AdminAuth(staff), State(state)).await
}
