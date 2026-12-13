mod bot_nickname;
pub mod portability;
mod types;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use regex::RegexBuilder;
use serenity::model::id::{GuildId, RoleId, UserId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, StaffSession};
use crate::bot::tomato_game::{is_reserved_splatted_role, spawn_old_splatted_role_cleanup};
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
pub use portability::{
    ConfigFieldChange, ConfigImportApplyResponse, ConfigImportPreviewResponse,
    DiscordReferenceNames, MissingDiscordRef, MissingRefPolicy, PORTABLE_CONFIG_FORMAT,
    PortableAskModSettings, PortableAutomodRule, PortableAutomodSection, PortableBirthdaySettings,
    PortableCensusCategory, PortableCensusOption, PortableCensusSection, PortableCensusSettings,
    PortableCheckinSettings, PortableEscalationTier, PortableGooseSettings, PortableGuildConfigV1,
    PortableGuildSettings, PortableLevelReward, PortablePublicLeaderboardSettings,
    PortableQaSettings, PortableRoleMultiplier, PortableSafetyFlagSettings, PortableSelfRoleGroup,
    PortableSelfRoleOption, PortableSuggestionSettings, PortableXpSection, PortableXpSettings,
    apply_guild_config_import, export_guild_config, preview_guild_config_import,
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

    let in_cache = handle
        .cache
        .guild(GuildId::new(guild_id))
        .map(|guild| guild.roles.contains_key(&RoleId::new(role_id)));
    let Some(in_cache) = in_cache else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server role cache is temporarily unavailable. Try again in a moment.",
        ));
    };

    if !in_cache {
        // Single Discord REST fallback on cache miss so newly provisioned roles bind immediately;
        // if REST fails while guild cache is already loaded, preserve the cache's 400 rejection.
        let found_in_rest = GuildId::new(guild_id)
            .roles(&handle.http)
            .await
            .is_ok_and(|live_roles| live_roles.iter().any(|r| r.id == RoleId::new(role_id)));
        if !found_in_rest {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{label} (`{role_id}`) was not found in this Discord server."),
            ));
        }
    }

    Ok(())
}

/// Validate role bindings against the resulting staff configuration and the operator's Discord authority.
async fn validate_onboarding_bindings(
    state: &AppState,
    gid: u64,
    staff: &StaffSession,
    effective: &db::guilds::ResolvedGuildConfig,
    role_ids_to_bind: &[u64],
) -> Result<(), ApiError> {
    for id in [
        effective.approval_unapproved_role_id,
        effective.approval_member_role_id,
        effective.welcome_new_in_town_role_id,
    ]
    .into_iter()
    .flatten()
    {
        if id == gid {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Onboarding requires a regular Discord role.",
            ));
        }
        if effective.welcome_wagon_role_id == Some(id)
            || effective.flag_moderator_role_ids.contains(&id)
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "An automatically granted onboarding role cannot also be a staff role.",
            ));
        }
    }
    if role_ids_to_bind.is_empty() {
        return Ok(());
    }
    let ctx = super::onboarding_setup::load_live_onboarding_context(state, gid, staff).await?;
    for &id in role_ids_to_bind {
        let role = ctx.roles.get(&RoleId::new(id)).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Onboarding role {id} was not found on this server."),
            )
        })?;
        super::onboarding_setup::validate_onboarding_role_binding(&ctx, role, effective)?;
    }
    Ok(())
}

async fn build_config_response(
    state: &AppState,
    gid: u64,
    warnings: Vec<String>,
) -> Result<ConfigResponse, ApiError> {
    let gcfg = state.guild_config(gid).await;
    let bot_identity = state.resolve_bot_guild_identity(gid).await;
    let updated_at = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?
        .and_then(|s| s.updated_at);

    Ok(ConfigResponse {
        guild_id: Some(gid.to_string()),
        setup_completed: gcfg.is_setup_completed(),
        setup_completed_at: gcfg.setup_completed_at.clone(),
        onboarding_mode: gcfg.onboarding_mode.clone(),
        approval_existing_member_policy: gcfg.approval_existing_member_policy.clone(),
        approval_grandfathered_before: gcfg.approval_grandfathered_before.clone(),
        restricted_role_ids: sorted_id_strings(gcfg.restricted_role_ids.iter().copied()),
        tomato_enabled: gcfg.tomato_enabled,
        sam_enabled: gcfg.sam_enabled,
        organization_name: gcfg.organization_name.clone(),
        rehearsal_mode: gcfg.rehearsal_mode,
        rehearsal_started_at: gcfg.rehearsal_started_at.clone(),
        rehearsal_ended_at: gcfg.rehearsal_ended_at.clone(),
        warnings,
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
    })
}

pub async fn get_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    Ok(Json(build_config_response(&state, gid, Vec::new()).await?))
}

pub async fn update_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let current_gcfg = state.guild_config(gid).await;
    let existing = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?;

    let effective_graduation_threshold = payload
        .welcome_graduation_threshold
        .unwrap_or(current_gcfg.welcome_graduation_threshold);
    if effective_graduation_threshold <= 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Graduation threshold must be a positive integer.",
        ));
    }

    let raw_regex = payload
        .pronoun_regex
        .as_deref()
        .unwrap_or(current_gcfg.pronoun_regex.as_str());
    let trimmed_regex = raw_regex.trim();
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

    let effective_level_up_announcements = payload.level_up_announcements.unwrap_or_else(|| {
        existing
            .as_ref()
            .map(|s| s.level_up_announcements)
            .unwrap_or(current_gcfg.level_up_announcements)
    });

    let onboarding_mode = match payload.onboarding_mode.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(val @ ("existing_server" | "new_server")) => Some(val.to_string()),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "onboarding_mode must be 'existing_server' or 'new_server'.",
            ));
        }
    };

    let approval_existing_member_policy = match payload
        .approval_existing_member_policy
        .as_deref()
        .map(str::trim)
    {
        None | Some("") => None,
        Some(val @ ("new_joins_only" | "audit_only" | "enforce_all")) => Some(val.to_string()),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "approval_existing_member_policy must be 'new_joins_only', 'audit_only', or 'enforce_all'.",
            ));
        }
    };

    let approval_grandfathered_before = match &payload.approval_grandfathered_before {
        PatchField::Missing => None,
        PatchField::Null => Some(None),
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                let dt = chrono::DateTime::parse_from_rfc3339(trimmed).map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "approval_grandfathered_before must be a valid RFC3339 timestamp.",
                    )
                })?;
                Some(Some(
                    dt.with_timezone(&chrono::Utc)
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string(),
                ))
            }
        }
    };

    let organization_name = match &payload.organization_name {
        PatchField::Missing => None,
        PatchField::Null => Some(None),
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(truncate_chars(trimmed, 120)))
            }
        }
    };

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
                if db::rehearsal::is_staged_id(raw) {
                    // Gracefully preserve existing DB value when a Rehearsal Mode staged placeholder
                    // (`staged:<id>`) is selected in the UI and the admin saves other settings.
                    return Ok(existing_val.and_then(from_db_id).map(|n| n.get()));
                }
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
            let had_staged = list.iter().any(|s| db::rehearsal::is_staged_id(s));
            let real_only: Vec<String> = list
                .iter()
                .filter(|s| !db::rehearsal::is_staged_id(s))
                .cloned()
                .collect();
            let validated = validate_snowflake_vec(&real_only, "Flag moderator roles")?;
            if validated.is_empty() && had_staged {
                None
            } else {
                if validated.is_empty() {
                    cleared_set.insert("flag_moderator_role_ids".to_string());
                } else {
                    cleared_set.remove("flag_moderator_role_ids");
                }
                Some(validated)
            }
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
            if !raw.trim().is_empty()
                && !raw.trim().eq_ignore_ascii_case("auto")
                && !db::rehearsal::is_staged_id(raw)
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
            if db::rehearsal::is_staged_id(trimmed) {
                (prev_splatted_role_id, None)
            } else if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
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
    let sam_report_is_staged = matches!(
        &payload.sam_report_channel_id,
        PatchField::Value(raw) if db::rehearsal::is_staged_id(raw)
    );
    if effective_sam_cadence != "off" && sam_report_channel_id.is_none() && !sam_report_is_staged {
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

    let restricted_role_ids = match &payload.restricted_role_ids {
        Some(list) => {
            let had_staged = list.iter().any(|s| db::rehearsal::is_staged_id(s));
            let real_only: Vec<String> = list
                .iter()
                .filter(|s| !db::rehearsal::is_staged_id(s))
                .cloned()
                .collect();
            let mut validated = validate_snowflake_vec(&real_only, "Restricted roles")?;
            let mut seen = std::collections::HashSet::with_capacity(validated.len());
            validated.retain(|id| seen.insert(id.clone()));
            for raw_id in &validated {
                if let Ok(rid) = raw_id.parse::<u64>() {
                    if rid == gid {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Restricted roles cannot include @everyone.",
                        ));
                    }
                    if !current_gcfg.restricted_role_ids.contains(&rid) {
                        validate_guild_role_strict(&state, gid, rid, "Restricted role").await?;
                    }
                }
            }
            if validated.is_empty() && had_staged {
                None
            } else {
                Some(validated)
            }
        }
        None => None,
    };

    // Reject hard role collisions across core onboarding and Welcome Wagon roles.
    let eff_unapproved = candidate_gcfg.approval_unapproved_role_id;
    let eff_member = candidate_gcfg.approval_member_role_id;
    let eff_ww = candidate_gcfg.welcome_wagon_role_id;
    let eff_nit = candidate_gcfg.welcome_new_in_town_role_id;
    if eff_unapproved.is_some() && eff_unapproved == eff_member {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Waiting Room / Unapproved role and Approved Member role cannot be the same role.",
        ));
    }
    if eff_unapproved.is_some() && eff_unapproved == eff_nit {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Waiting Room / Unapproved role and New In Town role cannot be the same role.",
        ));
    }
    if eff_unapproved.is_some() && eff_unapproved == eff_ww {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Waiting Room / Unapproved role and Welcome Wagon staff role cannot be the same role.",
        ));
    }
    if eff_ww.is_some() && eff_ww == eff_nit {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Welcome Wagon staff role and New In Town role cannot be the same role.",
        ));
    }
    if eff_member.is_some() && eff_member == eff_nit {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Approved Member role and New In Town role cannot be the same role.",
        ));
    }

    let newly_bound_roles: Vec<_> = [
        (eff_unapproved, current_gcfg.approval_unapproved_role_id),
        (eff_member, current_gcfg.approval_member_role_id),
        (eff_nit, current_gcfg.welcome_new_in_town_role_id),
    ]
    .into_iter()
    .filter_map(|(next, prev)| next.filter(|id| Some(*id) != prev))
    .collect();
    validate_onboarding_bindings(&state, gid, &staff, &candidate_gcfg, &newly_bound_roles).await?;

    // Validate submitted roles against live guild cache (with single REST fallback on cache miss)
    // and collect non-blocking hierarchy/permission warnings for the dashboard response.
    let handle = state.discord_handle().await;
    let mut validated_splatted_role = false;
    let mut warnings: Vec<String> = Vec::new();
    if let Some(handle) = handle {
        let bot_id = handle.cache.current_user().id;
        let cached_snapshot = handle.cache.guild(GuildId::new(gid)).map(|guild| {
            let roles: std::collections::HashMap<RoleId, serenity::model::guild::Role> =
                guild.roles.iter().map(|r| (r.id, r.clone())).collect();
            let bot_roles = guild
                .members
                .get(&bot_id)
                .map(|bm| bm.roles.to_vec())
                .unwrap_or_default();
            let channels: std::collections::HashMap<
                serenity::model::id::ChannelId,
                serenity::model::channel::GuildChannel,
            > = guild
                .viewable_channels
                .iter()
                .map(|c| (c.id, c.clone()))
                .collect();
            (guild.owner_id, roles, bot_roles, channels)
        });

        if let Some((owner_id, mut roles_map, bot_roles, mut channels_map)) = cached_snapshot {
            let needed_roles: Vec<u64> = [
                approval_unapproved_role_id,
                approval_member_role_id,
                welcome_wagon_role_id,
                welcome_new_in_town_role_id,
                tomato_splatted_role_id,
            ]
            .into_iter()
            .flatten()
            .chain(
                flag_moderator_role_ids
                    .iter()
                    .flatten()
                    .filter_map(|s| s.parse::<u64>().ok()),
            )
            .collect();
            if needed_roles
                .iter()
                .any(|rid| !roles_map.contains_key(&RoleId::new(*rid)))
                && let Ok(live_roles) = GuildId::new(gid).roles(&handle.http).await
            {
                roles_map = live_roles.into_iter().map(|r| (r.id, r)).collect();
            }

            let needed_channels: Vec<u64> = [
                approval_waiting_room_channel_id,
                report_channel_id,
                celebration_channel_id,
                mod_log_channel_id,
                flag_alert_channel_id,
                level_up_channel_id,
                sam_report_channel_id,
            ]
            .into_iter()
            .flatten()
            .collect();
            if needed_channels
                .iter()
                .any(|cid| !channels_map.contains_key(&serenity::model::id::ChannelId::new(*cid)))
                && let Ok(live_channels) = GuildId::new(gid).channels(&handle.http).await
            {
                channels_map = live_channels.into_iter().map(|ch| (ch.id, ch)).collect();
            }

            let (bot_top_rank, _, _) =
                super::overview::compute_bot_top_role(gid, &bot_roles, &roles_map);

            for (label, opt_rid, bot_assigns) in [
                ("Waiting Room role", approval_unapproved_role_id, true),
                ("Approved Member role", approval_member_role_id, true),
                ("Welcome Wagon role", welcome_wagon_role_id, false),
                ("New In Town role", welcome_new_in_town_role_id, true),
            ] {
                if let Some(rid) = opt_rid {
                    let Some(role) = roles_map.get(&RoleId::new(rid)) else {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("{label} (`{rid}`) was not found in this Discord server."),
                        ));
                    };
                    if bot_assigns {
                        let rank = (role.position, std::cmp::Reverse(role.id.get()));
                        if role.managed() {
                            warnings.push(format!(
                                "{label} (@{}) is managed by an integration, so the bot cannot assign or remove it.",
                                role.name
                            ));
                        } else if !bot_top_rank.is_some_and(|top| rank < top) {
                            warnings.push(format!(
                                "{label} (@{}) sits above the bot's highest role. Drag the bot's role higher in Discord Server Settings -> Roles so it can assign this role.",
                                role.name
                            ));
                        }
                    }
                }
            }
            if let Some(ref mod_roles) = flag_moderator_role_ids {
                for raw_id in mod_roles {
                    if let Ok(rid) = raw_id.parse::<u64>()
                        && !roles_map.contains_key(&RoleId::new(rid))
                    {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "Moderator role (`{rid}`) was not found in this Discord server."
                            ),
                        ));
                    }
                }
            }
            if let Some(rid) = tomato_splatted_role_id {
                let Some(role) = roles_map.get(&RoleId::new(rid)) else {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "Tomato Splatted role (`{rid}`) was not found in this Discord server."
                        ),
                    ));
                };
                if let Err(reason) = crate::bot::tomato_game::validate_cosmetic_splatted_role_attrs(
                    gid,
                    role.id.get(),
                    role.managed(),
                    role.permissions,
                    role.position,
                    bot_top_rank,
                    &candidate_gcfg,
                ) {
                    return Err(ApiError::new(StatusCode::BAD_REQUEST, reason));
                }
                validated_splatted_role = true;
            }

            // Warn on configured channels where bot lacks send permissions.
            for (label, opt_cid) in [
                ("Waiting Room channel", approval_waiting_room_channel_id),
                ("Welcome Wagon report channel", report_channel_id),
                ("Welcome celebration channel", celebration_channel_id),
                ("Moderation log channel", mod_log_channel_id),
                ("Flag alert channel", flag_alert_channel_id),
                ("Level-up channel", level_up_channel_id),
                ("SAM digest channel", sam_report_channel_id),
            ] {
                if let Some(cid) = opt_cid
                    && let Some(ch) = channels_map.get(&serenity::model::id::ChannelId::new(cid))
                {
                    let perms = super::overview::compute_channel_permissions_for_member(
                        gid, owner_id, bot_id, &bot_roles, &roles_map, ch,
                    );
                    if !perms.contains(
                        serenity::model::permissions::Permissions::VIEW_CHANNEL
                            | serenity::model::permissions::Permissions::SEND_MESSAGES,
                    ) {
                        warnings.push(format!(
                            "The bot is missing View Channel or Send Messages in {label} (#{}).",
                            ch.base.name
                        ));
                    }
                }
            }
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

    let filter_real_ids = |list: &[String], label: &str| -> Result<Option<Vec<String>>, ApiError> {
        let had_staged = list.iter().any(|s| db::rehearsal::is_staged_id(s));
        let real_only: Vec<String> = list
            .iter()
            .filter(|s| !db::rehearsal::is_staged_id(s))
            .cloned()
            .collect();
        let validated = validate_snowflake_vec(&real_only, label)?;
        if validated.is_empty() && had_staged {
            Ok(None)
        } else {
            Ok(Some(validated))
        }
    };
    let sam_excluded_channel_ids = match &payload.sam_excluded_channel_ids {
        Some(list) => filter_real_ids(list, "SAM excluded channels")?,
        None => None,
    };
    let sam_excluded_category_ids = match &payload.sam_excluded_category_ids {
        Some(list) => filter_real_ids(list, "SAM excluded categories")?,
        None => None,
    };
    let xp_excluded_channel_ids = match &payload.xp_excluded_channel_ids {
        Some(list) => filter_real_ids(list, "XP excluded channels")?,
        None => None,
    };
    let xp_excluded_category_ids = match &payload.xp_excluded_category_ids {
        Some(list) => filter_real_ids(list, "XP excluded categories")?,
        None => None,
    };
    let busy_exempt_channel_ids = match &payload.busy_exempt_channel_ids {
        Some(list) => filter_real_ids(list, "Busy-exempt channels")?,
        None => None,
    };
    let busy_exempt_category_ids = match &payload.busy_exempt_category_ids {
        Some(list) => filter_real_ids(list, "Busy-exempt categories")?,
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
            welcome_graduation_threshold: Some(effective_graduation_threshold),
            welcome_wagon_report_channel_id: report_channel_id,
            welcome_celebration_channel_id: celebration_channel_id,
            pronoun_regex: Some(trimmed_regex.to_string()),
            pronoun_format_hint: format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements: effective_level_up_announcements,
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
            onboarding_mode,
            approval_existing_member_policy,
            approval_grandfathered_before,
            restricted_role_ids,
            tomato_enabled: payload.tomato_enabled,
            sam_enabled: payload.sam_enabled,
            organization_name,
            rehearsal_mode: None,
            rehearsal_started_at: None,
            rehearsal_ended_at: None,
            cleared_fields,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

    if payload.complete_setup == Some(true) {
        let _ = db::guilds::mark_setup_completed(&state.pool, gid).await;
    }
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
            "Updated guild settings (threshold={effective_graduation_threshold}, announcements={effective_level_up_announcements})"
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
            "welcome_graduation_threshold": effective_graduation_threshold,
            "level_up_announcements": effective_level_up_announcements,
            "sam_digest_cadence": audit_sam_cadence,
            "busy_mode": audit_busy_mode,
            "cleared_fields": audit_cleared_fields,
            "complete_setup": payload.complete_setup,
        })),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    Ok(Json(build_config_response(&state, gid, warnings).await?))
}
