use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, RoleId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::approval::build_pronoun_nickname;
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
}

#[derive(Debug, Deserialize)]
pub struct TestPronounRegexRequest {
    pub pattern: String,
    #[serde(default)]
    pub sample_nicknames: Vec<String>,
    #[serde(default)]
    pub dry_run_guild: bool,
}

#[derive(Debug, Serialize)]
pub struct SampleRegexCheck {
    pub input: String,
    pub matches: bool,
}

#[derive(Debug, Serialize)]
pub struct TestPronounRegexResponse {
    pub valid: bool,
    pub error: Option<String>,
    pub sample_results: Vec<SampleRegexCheck>,
    pub guild_checked: usize,
    pub guild_would_fail_count: usize,
    pub sample_failing_members: Vec<String>,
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

    let sam_excluded_channel_ids: Vec<String> = db_settings
        .as_ref()
        .map(|s| {
            let mut v: Vec<String> = s
                .excluded_sam_channels()
                .into_iter()
                .map(|id| id.to_string())
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();
    let sam_excluded_category_ids: Vec<String> = db_settings
        .as_ref()
        .map(|s| {
            let mut v: Vec<String> = s
                .excluded_sam_categories()
                .into_iter()
                .map(|id| id.to_string())
                .collect();
            v.sort();
            v
        })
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

    let mut flag_mod_roles: Vec<String> = state
        .config
        .flag_moderator_role_ids
        .iter()
        .map(|id| id.to_string())
        .collect();
    flag_mod_roles.sort();

    Ok(Json(ConfigResponse {
        guild_id: state.config.guild_id.map(|id| id.to_string()),
        welcome_graduation_threshold,
        welcome_wagon_report_channel_id,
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
            "Pronoun regex is invalid or exceeds the 256-character / complexity limit.",
        ));
    }

    // Load existing DB row + cleared_fields so omitted keys (`PatchField::Missing`)
    // preserve their prior DB values and `.env` fallback behavior.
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

    // Validate submitted text channels against live Serenity guild cache when connected.
    let handle = state.discord_handle().await;
    if let Some(handle) = handle
        && let Some(guild) = handle.cache.guild(GuildId::new(gid))
    {
        for (label, opt_id) in [
            ("Welcome Wagon report channel", report_channel_id),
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
    }

    let sam_excluded_channel_ids = match &payload.sam_excluded_channel_ids {
        Some(list) => Some(validate_snowflake_vec(list, "sam_excluded_channel_ids")?),
        None => None,
    };
    let sam_excluded_category_ids = match &payload.sam_excluded_category_ids {
        Some(list) => Some(validate_snowflake_vec(list, "sam_excluded_category_ids")?),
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
            cleared_fields,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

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

/// Pre-save safety tester for `pronoun_regex`, including live guild dry-run check.
pub async fn test_pronoun_regex(
    _auth: AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestPronounRegexRequest>,
) -> Json<TestPronounRegexResponse> {
    let pattern = payload.pattern.trim();
    if pattern.is_empty() || pattern.len() > 256 {
        return Json(TestPronounRegexResponse {
            valid: false,
            error: Some("Pronoun regex pattern must be 1–256 characters.".into()),
            sample_results: vec![],
            guild_checked: 0,
            guild_would_fail_count: 0,
            sample_failing_members: vec![],
        });
    }
    let re = match RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(err) => {
            return Json(TestPronounRegexResponse {
                valid: false,
                error: Some(format!("Invalid regex: {err}")),
                sample_results: vec![],
                guild_checked: 0,
                guild_would_fail_count: 0,
                sample_failing_members: vec![],
            });
        }
    };

    let samples = if payload.sample_nicknames.is_empty() {
        vec![
            "Alex (they/them)".to_string(),
            "Evey (she/her)".to_string(),
            "Sam (he/they)".to_string(),
            "NoPronouns".to_string(),
        ]
    } else {
        payload.sample_nicknames.into_iter().take(20).collect()
    };

    let sample_results: Vec<SampleRegexCheck> = samples
        .into_iter()
        .map(|s| {
            let matches = re.is_match(&s)
                || build_pronoun_nickname("Member", None, None, &s, &re, None).is_ok();
            SampleRegexCheck { input: s, matches }
        })
        .collect();

    let mut guild_checked = 0usize;
    let mut guild_would_fail_count = 0usize;
    let mut sample_failing_members = Vec::new();

    if payload.dry_run_guild
        && let (Some(gid), Some(member_role_id), Some(handle)) = (
            state.config.guild_id,
            state.config.approval_member_role_id,
            state.discord_handle().await,
        )
    {
        let member_role = RoleId::new(member_role_id);
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            for m in guild.members.iter() {
                if m.user.bot() || m.user.id == guild.owner_id || !m.roles.contains(&member_role) {
                    continue;
                }
                guild_checked += 1;
                let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
                if !effective.is_some_and(|n| re.is_match(n)) {
                    guild_would_fail_count += 1;
                    if sample_failing_members.len() < 10 {
                        sample_failing_members.push(m.display_name().to_string());
                    }
                }
            }
        }
    }

    Json(TestPronounRegexResponse {
        valid: true,
        error: None,
        sample_results,
        guild_checked,
        guild_would_fail_count,
        sample_failing_members,
    })
}
