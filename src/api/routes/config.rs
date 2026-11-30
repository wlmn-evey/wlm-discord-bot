use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, RoleId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::tomato_game::{spawn_old_splatted_role_cleanup, validate_cosmetic_splatted_role};
use crate::db;
use crate::db::settings::UpdateGuildSettings;
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::{default_true, internal_db_error, parse_optional_snowflake, validate_snowflake_vec};

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub guild_id: Option<String>,
    pub welcome_graduation_threshold: i64,
    pub welcome_wagon_report_channel_id: Option<String>,
    pub welcome_celebration_channel_id: Option<String>,
    pub pronoun_regex: String,
    pub pronoun_format_hint: Option<String>,
    pub mod_log_channel_id: Option<String>,
    pub flag_alert_channel_id: Option<String>,
    pub level_up_channel_id: Option<String>,
    pub level_up_announcements: bool,
    pub sam_excluded_channel_ids: Vec<String>,
    pub sam_excluded_category_ids: Vec<String>,
    pub sam_report_channel_id: Option<String>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: Vec<String>,
    pub xp_excluded_category_ids: Vec<String>,
    pub tomato_splatted_role_id: Option<String>,
    pub tomato_splatted_role_disabled: bool,
    pub oauth_configured: bool,
    pub session_secret_ephemeral: bool,
    pub updated_at: Option<String>,
    pub approval_waiting_room_channel_id: Option<String>,
    pub approval_unapproved_role_id: Option<String>,
    pub approval_member_role_id: Option<String>,
    pub welcome_wagon_role_id: Option<String>,
    pub welcome_new_in_town_role_id: Option<String>,
    pub flag_moderator_role_ids: Vec<String>,
    pub flag_notify_user_ids: Vec<String>,
}

/// 3-state JSON patch field that distinguishes an omitted key (`Missing`),
/// an explicit `null` (`Null`), and a provided value (`Value`).
#[derive(Debug, Default)]
pub enum PatchField<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for PatchField<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|opt| match opt {
            Some(v) => PatchField::Value(v),
            None => PatchField::Null,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct ConfigUpdateRequest {
    pub welcome_graduation_threshold: i64,
    #[serde(default)]
    pub welcome_wagon_report_channel_id: PatchField<String>,
    #[serde(default)]
    pub welcome_celebration_channel_id: PatchField<String>,
    pub pronoun_regex: String,
    #[serde(default)]
    pub pronoun_format_hint: PatchField<String>,
    #[serde(default)]
    pub mod_log_channel_id: PatchField<String>,
    #[serde(default)]
    pub flag_alert_channel_id: PatchField<String>,
    #[serde(default)]
    pub level_up_channel_id: PatchField<String>,
    #[serde(default = "default_true")]
    pub level_up_announcements: bool,
    #[serde(default)]
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sam_excluded_category_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sam_report_channel_id: PatchField<String>,
    #[serde(default)]
    pub sam_digest_cadence: Option<String>,
    #[serde(default)]
    pub xp_excluded_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub xp_excluded_category_ids: Option<Vec<String>>,
    #[serde(default)]
    pub tomato_splatted_role_id: PatchField<String>,
}

fn sorted_id_strings(ids: impl IntoIterator<Item = u64>) -> Vec<String> {
    let mut v: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    v.sort();
    v
}

pub async fn get_config(
    _auth: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let db_settings = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("get_guild_settings", err))?
    } else {
        None
    };

    let welcome_graduation_threshold = db_settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold);

    let welcome_wagon_report_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.welcome_wagon_report_channel_id,
            "welcome_wagon_report_channel_id",
            state.config.welcome_wagon_report_channel_id,
        ),
        None => state.config.welcome_wagon_report_channel_id,
    }
    .map(|id| id.to_string());

    let welcome_celebration_channel_id = db_settings
        .as_ref()
        .and_then(|s| {
            s.resolve_opt_u64(
                s.welcome_celebration_channel_id,
                "welcome_celebration_channel_id",
                None,
            )
        })
        .map(|id| id.to_string());

    let pronoun_regex = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_regex.clone())
        .unwrap_or_else(|| state.config.pronoun_regex.clone());
    let pronoun_format_hint = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_format_hint.clone());

    let mod_log_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.mod_log_channel_id,
            "mod_log_channel_id",
            state.config.mod_log_channel_id,
        ),
        None => state.config.mod_log_channel_id,
    }
    .map(|id| id.to_string());

    let flag_alert_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.flag_alert_channel_id,
            "flag_alert_channel_id",
            state.config.flag_alert_channel_id,
        ),
        None => state.config.flag_alert_channel_id,
    }
    .map(|id| id.to_string());

    let level_up_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.resolve_opt_u64(s.level_up_channel_id, "level_up_channel_id", None))
        .map(|id| id.to_string());
    let level_up_announcements = db_settings
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);

    let sam_excluded_channel_ids = db_settings
        .as_ref()
        .map(|s| sorted_id_strings(s.excluded_sam_channels()))
        .unwrap_or_default();
    let sam_excluded_category_ids = db_settings
        .as_ref()
        .map(|s| sorted_id_strings(s.excluded_sam_categories()))
        .unwrap_or_default();
    let xp_excluded_channel_ids = db_settings
        .as_ref()
        .map(|s| sorted_id_strings(s.excluded_xp_channels()))
        .unwrap_or_default();
    let xp_excluded_category_ids = db_settings
        .as_ref()
        .map(|s| sorted_id_strings(s.excluded_xp_categories()))
        .unwrap_or_default();

    let sam_report_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.sam_report_channel_id)
        .and_then(from_db_id)
        .map(|id| id.get().to_string());
    let sam_digest_cadence = db_settings
        .as_ref()
        .map(|s| s.sam_digest_cadence_str().to_string())
        .unwrap_or_else(|| "off".to_string());

    let tomato_splatted_role_disabled = db_settings
        .as_ref()
        .is_some_and(|s| s.is_field_cleared("tomato_splatted_role_id"));
    let tomato_splatted_role_id = db_settings
        .as_ref()
        .and_then(|s| s.resolve_opt_u64(s.tomato_splatted_role_id, "tomato_splatted_role_id", None))
        .map(|id| id.to_string());

    let flag_mod_roles = sorted_id_strings(state.config.flag_moderator_role_ids.iter().copied());

    Ok(Json(ConfigResponse {
        guild_id: state.config.guild_id.map(|id| id.to_string()),
        welcome_graduation_threshold,
        welcome_wagon_report_channel_id,
        welcome_celebration_channel_id,
        pronoun_regex,
        pronoun_format_hint,
        mod_log_channel_id,
        flag_alert_channel_id,
        level_up_channel_id,
        level_up_announcements,
        sam_excluded_channel_ids,
        sam_excluded_category_ids,
        sam_report_channel_id,
        sam_digest_cadence,
        xp_excluded_channel_ids,
        xp_excluded_category_ids,
        tomato_splatted_role_id,
        tomato_splatted_role_disabled,
        oauth_configured: state.config.oauth_configured(),
        session_secret_ephemeral: state
            .config
            .session_secret
            .as_deref()
            .is_none_or(|s| s.trim().is_empty()),
        updated_at: db_settings.and_then(|s| s.updated_at),
        approval_waiting_room_channel_id: state
            .config
            .approval_waiting_room_channel_id
            .map(|id| id.to_string()),
        approval_unapproved_role_id: state
            .config
            .approval_unapproved_role_id
            .map(|id| id.to_string()),
        approval_member_role_id: state
            .config
            .approval_member_role_id
            .map(|id| id.to_string()),
        welcome_wagon_role_id: state.config.welcome_wagon_role_id.map(|id| id.to_string()),
        welcome_new_in_town_role_id: state
            .config
            .welcome_new_in_town_role_id
            .map(|id| id.to_string()),
        flag_moderator_role_ids: flag_mod_roles,
        flag_notify_user_ids: state
            .config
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
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID must be configured in .env before editing guild settings.",
        ));
    };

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

    let existing = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?;
    let mut cleared_set = existing
        .as_ref()
        .map(|s| s.cleared_field_set())
        .unwrap_or_default();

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
    let tomato_splatted_role_id = match &payload.tomato_splatted_role_id {
        PatchField::Missing => prev_splatted_role_id,
        PatchField::Null => {
            cleared_set.insert("tomato_splatted_role_id".to_string());
            None
        }
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                cleared_set.remove("tomato_splatted_role_id");
                None
            } else {
                let parsed = parse_optional_snowflake(Some(trimmed), "Tomato Splatted role ID")?;
                cleared_set.remove("tomato_splatted_role_id");
                parsed
            }
        }
    };
    if let Some(rid) = tomato_splatted_role_id {
        let reserved = rid == gid
            || state.config.approval_member_role_id == Some(rid)
            || state.config.approval_unapproved_role_id == Some(rid)
            || state.config.welcome_wagon_role_id == Some(rid)
            || state.config.welcome_new_in_town_role_id == Some(rid)
            || state.config.flag_moderator_role_ids.contains(&rid);
        if reserved {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Pick a separate cosmetic server role (not @everyone or a staff/onboarding role).",
            ));
        }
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

    // Validate submitted text channels and cosmetic roles against live guild cache when connected.
    let handle = state.discord_handle().await;
    let mut validated_splatted_role = false;
    if let Some(handle) = handle
        && let Some(guild) = handle.cache.guild(GuildId::new(gid))
    {
        for (label, opt_id) in [
            ("Welcome Wagon report channel", report_channel_id),
            ("Welcome celebration channel", celebration_channel_id),
            ("Moderation log channel", mod_log_channel_id),
            ("Flag alert channel", flag_alert_channel_id),
            ("Level-up channel", level_up_channel_id),
            ("SAM digest channel", sam_report_channel_id),
        ] {
            if let Some(cid) = opt_id {
                let ch_id = ChannelId::new(cid);
                let Some(ch) = guild.viewable_channels.get(&ch_id) else {
                    let msg = if guild.obfuscated_channels.contains_key(&ch_id) {
                        format!(
                            "The bot cannot view {label} (`{cid}`). Grant View Channel permission to the bot first."
                        )
                    } else {
                        format!("{label} (`{cid}`) was not found in this Discord server.")
                    };
                    return Err(ApiError::new(StatusCode::BAD_REQUEST, msg));
                };
                if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "{label} (`#{}`) must be a Text or Announcement channel.",
                            ch.base.name
                        ),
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
                validate_cosmetic_splatted_role(&guild, bot_id, role, &state.config)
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

    db::settings::upsert_guild_settings(
        &state.pool,
        gid,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(payload.welcome_graduation_threshold),
            welcome_wagon_report_channel_id: report_channel_id,
            welcome_celebration_channel_id: celebration_channel_id,
            pronoun_regex: Some(trimmed_regex.to_string()),
            pronoun_format_hint: format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements: payload.level_up_announcements,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            cleared_fields,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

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

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    get_config(AdminAuth(staff), State(state)).await
}
