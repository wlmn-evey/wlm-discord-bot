use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::all::Color;
use serenity::model::id::GuildId;

use super::entities::{WarningDto, enrich_warning_rows};
use super::{internal_db_error, parse_optional_snowflake};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::{
    ModLogCard, resolve_item_button, send_mod_log_v2, sync_resolved_mod_log_button,
};
use crate::db;
use crate::db::warnings::WarningFilter;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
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
    pub outcome: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FlagMutationResponse {
    pub updated: bool,
    pub active_count: i64,
}

pub async fn get_flags(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagsQuery>,
) -> Result<Json<FlagsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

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

    let warnings = enrich_warning_rows(&state, gid, rows).await;
    Ok(Json(FlagsResponse {
        active_count,
        total_count,
        warnings,
    }))
}

async fn ensure_not_self_warning(
    state: &AppState,
    gid: u64,
    staff_uid: u64,
    existing: &db::warnings::WarningRow,
    action_verb: &str,
) -> Result<(), ApiError> {
    if staff_uid == 0 || existing.user_id != Some(staff_uid as i64) {
        return Ok(());
    }
    if state.config.bot_owner_ids.contains(&staff_uid) {
        return Ok(());
    }
    let is_guild_owner = state
        .discord_handle()
        .await
        .and_then(|h| {
            h.cache
                .guild(GuildId::new(gid))
                .map(|g| g.owner_id.get() == staff_uid)
        })
        .unwrap_or(false);
    if is_guild_owner {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::FORBIDDEN,
        "self_warning_forbidden",
        format!(
            "You cannot {action_verb} your own warning. Ask another moderator or admin to review it."
        ),
    ))
}

pub async fn resolve_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
    body: Bytes,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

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

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    ensure_not_self_warning(&state, gid, staff_uid, &existing, "resolve").await?;

    if !existing.is_active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning is already resolved.",
        ));
    }

    let outcome_key = match payload
        .outcome
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match db::warnings::normalize_resolution_outcome(Some(raw)) {
            Some(valid) => Some(valid),
            None => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "outcome must be 'addressed', 'false_alarm', or 'escalated'.",
                ));
            }
        },
        None => None,
    };

    let outcome_label = match outcome_key {
        Some("false_alarm") => Some("False Alarm"),
        Some("escalated") => Some("Escalated"),
        Some("addressed") => Some("Addressed"),
        _ => None,
    };

    let raw_note = payload
        .resolution_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    let cleaned_note = match (outcome_label, raw_note) {
        (Some(lbl), Some(n)) if !n.starts_with('[') => {
            Some(truncate_chars(&format!("[{lbl}] {n}"), 300))
        }
        (Some(lbl), None) => Some(format!("[{lbl}]")),
        (_, note) => note,
    };

    let updated = db::warnings::resolve_warning_with_outcome(
        &state.pool,
        gid,
        flag_id,
        staff_uid,
        cleaned_note.as_deref(),
        outcome_key,
    )
    .await
    .map_err(|err| internal_db_error("resolve_warning_with_outcome", err))?;

    if !updated {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning was already resolved.",
        ));
    }

    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_msg = match &cleaned_note {
        Some(n) => format!("Resolved {kind_lower} #{flag_id} via dashboard: {n}"),
        None => format!("Resolved {kind_lower} #{flag_id} via dashboard"),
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
    let mut entry = super::audit_log::staff_audit_entry(
        &staff,
        gid,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.flag_resolved",
        format!("Resolved {kind_lower} #{flag_id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        flag_id,
        format!("{kind} #{flag_id}"),
    )
    .details(serde_json::json!({ "flag_id": flag_id, "kind": kind_lower, "has_note": cleaned_note.is_some() }));
    if let Some(uid) = target_uid {
        entry = entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, entry).await;

    crate::bot::flag_abuse::on_channel_flag_resolved(&state, gid, &existing, outcome_key).await;

    post_dashboard_flag_log(
        &state,
        gid,
        format!("✅ {kind} #{flag_id} Resolved (Dashboard)"),
        Color::DARK_GREEN,
        "Resolved By",
        &format_staff_actor(&staff.display_name, staff_uid),
        target_uid,
        target_cid,
        &existing.reason,
        cleaned_note.as_deref(),
        None,
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let sync_label = match outcome_label {
            Some(lbl) => format!("Resolved ({lbl}) by {}", staff.display_name),
            None => format!("Resolved by {}", staff.display_name),
        };
        sync_resolved_mod_log_button(&handle.http, &existing, sync_label).await;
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
    let gid = staff.require_guild_id()?;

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
    ensure_not_self_warning(&state, gid, staff_uid, &existing, "reopen").await?;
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

    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "flag_reopened",
        target_uid,
        target_cid,
        staff_uid,
        &format!("Reopened {kind_lower} #{flag_id} via dashboard"),
    )
    .await;
    let mut entry = super::audit_log::staff_audit_entry(
        &staff,
        gid,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.flag_reopened",
        format!("Reopened {kind_lower} #{flag_id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        flag_id,
        format!("{kind} #{flag_id}"),
    )
    .details(serde_json::json!({ "flag_id": flag_id, "kind": kind_lower }));
    if let Some(uid) = target_uid {
        entry = entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, entry).await;

    if let Some((ch_id, msg_id)) = post_dashboard_flag_log(
        &state,
        gid,
        format!("🔁 {kind} #{flag_id} Reopened (Dashboard)"),
        Color::ORANGE,
        "Reopened By",
        &format_staff_actor(&staff.display_name, staff_uid),
        target_uid,
        target_cid,
        &existing.reason,
        None,
        Some(flag_id),
    )
    .await
    {
        let _ = db::warnings::set_warning_log_message(
            &state.pool,
            gid,
            flag_id,
            ch_id.get(),
            msg_id.get(),
        )
        .await;
    }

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
    let gid = staff.require_guild_id()?;

    let existing = db::warnings::get_warning_by_id(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("get_warning_by_id", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    ensure_not_self_warning(&state, gid, staff_uid, &existing, "delete").await?;

    let deleted = db::warnings::soft_delete_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("soft_delete_warning", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    let (kind, kind_lower) = if deleted.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let target_uid = deleted.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = deleted.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "warn_deleted",
        target_uid,
        target_cid,
        staff_uid,
        &format!("Deleted {kind_lower} #{flag_id} via dashboard"),
    )
    .await;
    let mut entry = super::audit_log::staff_audit_entry(
        &staff,
        gid,
        db::admin_audit::AuditCategory::Moderation,
        if deleted.user_id.is_some() {
            "moderation.warning_deleted"
        } else {
            "moderation.flag_deleted"
        },
        format!("Deleted {kind_lower} #{flag_id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        flag_id,
        format!("{kind} #{flag_id}"),
    )
    .details(serde_json::json!({ "flag_id": flag_id, "kind": kind_lower }));
    if let Some(uid) = target_uid {
        entry = entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, entry).await;

    post_dashboard_flag_log(
        &state,
        gid,
        format!("🗑️ {kind} #{flag_id} Deleted (Dashboard)"),
        Color::DARK_GREY,
        "Deleted By",
        &format_staff_actor(&staff.display_name, staff_uid),
        target_uid,
        target_cid,
        &deleted.reason,
        None,
        None,
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        sync_resolved_mod_log_button(
            &handle.http,
            &deleted,
            format!("Deleted by {}", staff.display_name),
        )
        .await;
    }

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub(super) fn format_staff_actor(display_name: &str, staff_uid: u64) -> String {
    if staff_uid > 0 {
        format!("{display_name} (<@{staff_uid}>)")
    } else {
        display_name.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
async fn post_dashboard_flag_log(
    state: &AppState,
    gid: u64,
    title: String,
    color: Color,
    actor_label: &str,
    actor_name: &str,
    target_uid: Option<u64>,
    target_cid: Option<u64>,
    original_reason: &str,
    note: Option<&str>,
    resolve_button_flag_id: Option<i64>,
) -> Option<(
    serenity::model::id::ChannelId,
    serenity::model::id::MessageId,
)> {
    let handle = state.discord_handle().await?;
    let mut card = ModLogCard::new(title, color).field(actor_label, actor_name.to_string());
    if let Some(uid) = target_uid {
        card = card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        card = card.field("Channel", format!("<#{cid}>"));
    }
    card = card.field("Original Reason", normalize_reason(original_reason, 400));
    if let Some(n) = note {
        card = card.block("Resolution Note", n);
    }
    if let Some(fid) = resolve_button_flag_id {
        card = card.button(resolve_item_button(fid, target_uid.is_some()));
    }
    send_mod_log_v2(&handle.http, state, GuildId::new(gid), card).await
}
