use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::all::{Color, CreateEmbed, CreateMessage};
use serenity::model::id::{GuildId, UserId};

use super::entities::{ModerationLogDto, WarningDto, enrich_mod_log_rows, enrich_warning_rows};
use super::{default_true, internal_db_error, parse_optional_snowflake};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::{check_member_hierarchy_in_guild, send_mod_log};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::db::warnings::{FlagType, WarningFilter};
use crate::serde_snowflake::{from_db_id, normalize_reason, parse_snowflake, truncate_chars};
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct FlagsQuery {
    #[serde(default)]
    pub active_only: Option<bool>,
    pub status: Option<String>,
    pub severity: Option<String>,
    pub scope: Option<String>,
    pub user_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct FlagsResponse {
    pub active_count: i64,
    pub total_count: i64,
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ResolveFlagRequest {
    pub resolution_note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FlagMutationResponse {
    pub updated: bool,
    pub active_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateWarningRequest {
    pub user_id: String,
    pub severity: String,
    pub reason: String,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct CreateWarningResponse {
    pub id: i64,
    pub dm_sent: bool,
    pub active_user_warnings: i64,
    pub total_user_warnings: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct ModLogsQuery {
    pub action: Option<String>,
    pub target_user_id: Option<String>,
    pub moderator_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ModerationLogsResponse {
    pub total_count: i64,
    pub available_actions: Vec<String>,
    pub logs: Vec<ModerationLogDto>,
}

pub async fn get_flags(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagsQuery>,
) -> Result<Json<FlagsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(FlagsResponse {
            active_count: 0,
            total_count: 0,
            warnings: vec![],
        }));
    };

    let user_id = parse_optional_snowflake(query.user_id.as_deref(), "user_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;
    let severity = match query
        .severity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("yellow") => Some("yellow"),
        Some("red") => Some("red"),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "severity must be 'yellow' or 'red'.",
            ));
        }
        None => None,
    };
    let scope = match query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("user") => Some("user"),
        Some("channel") => Some("channel"),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "scope must be 'user' or 'channel'.",
            ));
        }
        None => None,
    };

    let active_only = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("active") => Some(true),
        Some("resolved") => Some(false),
        Some("all") => None,
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "status must be 'active', 'resolved', or 'all'.",
            ));
        }
        None => query.active_only.filter(|&b| b),
    };

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    let (rows, total_count) = db::warnings::list_warnings_filtered(
        &state.pool,
        gid,
        &WarningFilter {
            active_only,
            severity,
            scope,
            user_id,
            channel_id,
            search: query.q.as_deref(),
            limit: query.limit.unwrap_or(100),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_warnings_filtered", err))?;

    let warnings = enrich_warning_rows(&state, rows).await;
    Ok(Json(FlagsResponse {
        active_count,
        total_count,
        warnings,
    }))
}

pub async fn resolve_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
    body: Bytes,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let payload: ResolveFlagRequest = if body.is_empty() {
        ResolveFlagRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let existing = db::warnings::get_warning_by_id(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("get_warning_by_id", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    if !existing.is_active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning is already resolved.",
        ));
    }

    let cleaned_note = payload
        .resolution_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::resolve_warning(
        &state.pool,
        gid,
        flag_id,
        staff_uid,
        cleaned_note.as_deref(),
    )
    .await
    .map_err(|err| internal_db_error("resolve_warning", err))?;

    if !updated {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning was already resolved.",
        ));
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_msg = match &cleaned_note {
        Some(n) => format!("Resolved flag/warning #{flag_id} via dashboard: {n}"),
        None => format!("Resolved flag/warning #{flag_id} via dashboard"),
    };
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "flag_resolved",
        target_uid,
        target_cid,
        staff_uid,
        &audit_msg,
    )
    .await;

    let handle = state.discord_handle().await;
    if let Some(handle) = handle {
        let mut log_embed = CreateEmbed::new()
            .title(format!("✅ Flag/Warning #{flag_id} Resolved (Dashboard)"))
            .color(Color::DARK_GREEN)
            .field("Resolved By", staff.display_name.clone(), true);
        if let Some(uid) = target_uid {
            log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
        }
        if let Some(cid) = target_cid {
            log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
        }
        log_embed = log_embed.field(
            "Original Reason",
            normalize_reason(&existing.reason, 400),
            false,
        );
        if let Some(n) = &cleaned_note {
            log_embed = log_embed.field("Resolution Note", n, false);
        }
        send_mod_log(&handle.http, &state, GuildId::new(gid), log_embed).await;
    }

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn reopen_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let existing = db::warnings::get_warning_by_id(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("get_warning_by_id", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    if existing.is_active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_active",
            "Flag or warning is already active.",
        ));
    }

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::reopen_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("reopen_warning", err))?;

    if !updated {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_active",
            "Flag or warning was already reopened.",
        ));
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "flag_reopened",
        target_uid,
        target_cid,
        staff_uid,
        &format!("Reopened flag/warning #{flag_id} via dashboard"),
    )
    .await;

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn delete_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let deleted = db::warnings::soft_delete_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("soft_delete_warning", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "warn_deleted",
        deleted.user_id.and_then(from_db_id).map(|n| n.get()),
        deleted.channel_id.and_then(from_db_id).map(|n| n.get()),
        staff_uid,
        &format!("Deleted flag/warning #{flag_id} via dashboard"),
    )
    .await;

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn create_warning(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateWarningRequest>,
) -> Result<Json<CreateWarningResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let uid_nz = parse_snowflake(&payload.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}")))?;
    let flag_type = match payload.severity.trim().to_ascii_lowercase().as_str() {
        "yellow" => FlagType::Yellow,
        "red" => FlagType::Red,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "severity must be 'yellow' or 'red'.",
            ));
        }
    };
    let trimmed_reason = payload.reason.trim();
    if trimmed_reason.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Warning reason cannot be blank.",
        ));
    }
    let safe_reason = normalize_reason(trimmed_reason, 450);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    if staff_uid > 0 && staff_uid == uid_nz.get() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot issue a warning against yourself.",
        ));
    }

    let handle = state.discord_handle().await;
    if let Some(ref handle) = handle
        && staff_uid > 0
    {
        let hierarchy_err = handle.cache.guild(GuildId::new(gid)).and_then(|guild| {
            let target = guild.members.get(&UserId::from(uid_nz))?;
            check_member_hierarchy_in_guild(
                &guild,
                UserId::new(staff_uid),
                target,
                &state.config.bot_owner_ids,
            )
            .err()
        });
        if let Some(msg) = hierarchy_err {
            return Err(ApiError::new(StatusCode::FORBIDDEN, msg));
        }
    }

    let warn_id = db::warnings::add_user_warning(
        &state.pool,
        gid,
        uid_nz.get(),
        None,
        staff_uid,
        &safe_reason,
        flag_type,
    )
    .await
    .map_err(|err| internal_db_error("add_user_warning", err))?;

    let (total_user_warnings, active_user_warnings) =
        db::warnings::count_user_warnings(&state.pool, gid, uid_nz.get())
            .await
            .unwrap_or((1, 1));

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        &format!("warn_{}", flag_type.as_str()),
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_reason,
    )
    .await;

    let mut dm_sent = false;
    if let Some(handle) = handle {
        let guild_name = handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "the server".to_string());
        let color = match flag_type {
            FlagType::Yellow => Color::from_rgb(250, 204, 21),
            FlagType::Red => Color::RED,
        };
        if payload.dm_user
            && let Ok(dm) = UserId::from(uid_nz).create_dm_channel(&handle.http).await
        {
            let dm_embed = CreateEmbed::new()
                .title(format!(
                    "Notice from {guild_name} ({} Warning)",
                    flag_type.as_str().to_uppercase()
                ))
                .description(format!("**Reason:** {safe_reason}"))
                .color(color);
            dm_sent = dm
                .send_message(&handle.http, CreateMessage::new().embed(dm_embed))
                .await
                .is_ok();
        }
        let log_embed = CreateEmbed::new()
            .title(format!("⚠️ Member Warned (#{warn_id} · Dashboard)"))
            .color(color)
            .field("Member", format!("<@{}>", uid_nz.get()), true)
            .field("Severity", flag_type.as_str().to_uppercase(), true)
            .field("Moderator", staff.display_name.clone(), true)
            .field(
                "Warning History",
                format!("{active_user_warnings} active · {total_user_warnings} total"),
                true,
            )
            .field("Reason", &safe_reason, false);
        send_mod_log(&handle.http, &state, GuildId::new(gid), log_embed).await;
    }

    Ok(Json(CreateWarningResponse {
        id: warn_id,
        dm_sent,
        active_user_warnings,
        total_user_warnings,
    }))
}

pub async fn get_moderation_logs(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(ModerationLogsResponse {
            total_count: 0,
            available_actions: vec![],
            logs: vec![],
        }));
    };

    let target_user_id =
        parse_optional_snowflake(query.target_user_id.as_deref(), "target_user_id")?;
    let moderator_id = parse_optional_snowflake(query.moderator_id.as_deref(), "moderator_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;

    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: query.action.as_deref(),
            target_user_id,
            moderator_id,
            channel_id,
            search: query.q.as_deref(),
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_actions_filtered", err))?;

    let available_actions = db::moderation::list_distinct_actions(&state.pool, gid)
        .await
        .unwrap_or_default();
    let logs = enrich_mod_log_rows(&state, rows).await;

    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions,
        logs,
    }))
}
