use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use tracing::{error, info, warn};

use super::entities::{enrich_mod_log_rows, resolve_guild_entities};
use super::moderation::{ModLogsQuery, ModerationLogsResponse};
use super::{internal_db_error, resolve_graduation_threshold};
use crate::api::auth::{ApiError, WelcomeWagonAuth};
use crate::bot::welcome_wagon::{SuggestReportError, run_suggest_graduates_once};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct WelcomeWagonMemberDto {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub message_count: i64,
    pub ready_for_graduation: bool,
    pub graduation_queued: bool,
    pub queued_at: Option<String>,
    pub queued_by_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct QueuedGraduationDto {
    pub user_id: String,
    pub user_name: String,
    pub requested_by: Option<String>,
    pub requested_by_name: Option<String>,
    pub added_at: String,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonResponse {
    pub bot_connected: bool,
    pub graduation_threshold: i64,
    pub ready_count: usize,
    pub queued_count: usize,
    pub pending_queue: Vec<QueuedGraduationDto>,
    pub members: Vec<WelcomeWagonMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct GraduateResponse {
    pub status: String,
    pub user_id: String,
}

#[derive(Debug, Deserialize)]
pub struct BatchGraduateRequest {
    pub user_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchGraduateResponse {
    pub graduated: Vec<String>,
    pub queued: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomMemberDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomResponse {
    pub bot_connected: bool,
    pub count: usize,
    pub members: Vec<WaitingRoomMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct SendReportResponse {
    pub suggested_count: usize,
}

struct CachedNewMember {
    user_id: u64,
    username: String,
    display_name: String,
    avatar_url: String,
    joined_at: Option<String>,
}

pub async fn get_new_members(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<WelcomeWagonResponse>, ApiError> {
    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let threshold = resolve_graduation_threshold(&state, guild_id_raw).await;
    let queued_rows = db::graduations::list_pending_graduations(&state.pool)
        .await
        .map_err(|err| internal_db_error("list_pending_graduations", err))?;

    let mut queue_user_ids: HashSet<u64> = HashSet::new();
    for q in &queued_rows {
        if let Some(uid) = from_db_id(q.user_id) {
            queue_user_ids.insert(uid.get());
        }
        if let Some(req) = q.requested_by.and_then(from_db_id) {
            queue_user_ids.insert(req.get());
        }
    }
    let queue_entities = resolve_guild_entities(&state, &queue_user_ids, &HashSet::new()).await;
    let queued_map: HashMap<u64, (&str, Option<String>)> = queued_rows
        .iter()
        .filter_map(|q| {
            let uid = from_db_id(q.user_id)?.get();
            let by_name = q.requested_by.map(|rid| queue_entities.user_name(rid));
            Some((uid, (q.added_at.as_str(), by_name)))
        })
        .collect();

    let pending_queue: Vec<QueuedGraduationDto> = queued_rows
        .iter()
        .map(|q| QueuedGraduationDto {
            user_id: q.user_id.to_string(),
            user_name: queue_entities.user_name(q.user_id),
            requested_by: q.requested_by.map(|r| r.to_string()),
            requested_by_name: q.requested_by.map(|r| queue_entities.user_name(r)),
            added_at: q.added_at.clone(),
        })
        .collect();

    let Some(handle) = state.discord_handle().await else {
        return Ok(Json(WelcomeWagonResponse {
            bot_connected: false,
            graduation_threshold: threshold,
            ready_count: 0,
            queued_count: pending_queue.len(),
            pending_queue,
            members: vec![],
        }));
    };

    let role_id = RoleId::new(role_id_raw);
    let raw_members: Vec<CachedNewMember> = handle
        .cache
        .guild(GuildId::new(guild_id_raw))
        .map(|guild| {
            guild
                .members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| CachedNewMember {
                    user_id: m.user.id.get(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();

    let counts = db::activity::get_all_message_counts(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_all_message_counts", err))?;

    let mut members: Vec<WelcomeWagonMemberDto> = raw_members
        .into_iter()
        .map(|m| {
            let message_count = counts.get(&m.user_id).copied().unwrap_or(0);
            let queue_info = queued_map.get(&m.user_id);
            WelcomeWagonMemberDto {
                id: m.user_id.to_string(),
                name: m.username,
                display_name: m.display_name,
                avatar_url: m.avatar_url,
                joined_at: m.joined_at,
                message_count,
                ready_for_graduation: message_count >= threshold,
                graduation_queued: queue_info.is_some(),
                queued_at: queue_info.map(|(at, _)| (*at).to_string()),
                queued_by_name: queue_info.and_then(|(_, by)| by.clone()),
            }
        })
        .collect();

    members.sort_by(|a, b| {
        b.message_count.cmp(&a.message_count).then_with(|| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        })
    });

    let ready_count = members.iter().filter(|m| m.ready_for_graduation).count();
    Ok(Json(WelcomeWagonResponse {
        bot_connected: true,
        graduation_threshold: threshold,
        ready_count,
        queued_count: pending_queue.len(),
        pending_queue,
        members,
    }))
}

pub async fn graduate_member(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<GraduateResponse>, ApiError> {
    let user_id_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let user_id = user_id_nz.get();

    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let role_id = RoleId::new(role_id_raw);

    let handle = state.discord_handle().await;
    if let Some(handle) = handle {
        let guild_id = GuildId::new(guild_id_raw);
        let cached_has_role = handle.cache.guild(guild_id).and_then(|g| {
            g.members
                .get(&UserId::new(user_id_nz.get()))
                .map(|m| m.roles.contains(&role_id))
        });
        if cached_has_role == Some(false) {
            let _ = db::graduations::remove_from_queue(&state.pool, user_id as i64).await;
            return Err(ApiError::with_code(
                StatusCode::CONFLICT,
                "not_in_program",
                "This member is no longer in the New In Town program.",
            ));
        }

        let reason = format!("Graduated via Web Dashboard by {}", staff.display_name);
        handle
            .http
            .remove_member_role(
                guild_id,
                UserId::new(user_id_nz.get()),
                role_id,
                Some(&reason),
            )
            .await
            .map_err(|err| {
                if let serenity::Error::Http(ref http_err) = err
                    && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
                {
                    return ApiError::new(
                        StatusCode::NOT_FOUND,
                        "Member was not found in the server.",
                    );
                }
                error!(user_id, error = %err, "Failed to remove New In Town role via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected role removal—verify bot permissions and role hierarchy.",
                )
            })?;

        let _ = db::graduations::remove_from_queue(&state.pool, user_id as i64).await;
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id_raw,
            "graduate",
            Some(user_id),
            None,
            staff_uid.unwrap_or(0),
            &reason,
        )
        .await;

        info!(user_id, by = %staff.username, "Graduated member immediately via dashboard API");
        return Ok(Json(GraduateResponse {
            status: "graduated".to_string(),
            user_id: user_id.to_string(),
        }));
    }

    let inserted = db::graduations::enqueue_graduation(&state.pool, user_id, staff_uid)
        .await
        .map_err(|err| internal_db_error("enqueue_graduation", err))?;

    Ok(Json(GraduateResponse {
        status: if inserted { "queued" } else { "already_queued" }.to_string(),
        user_id: user_id.to_string(),
    }))
}

pub async fn graduate_members_batch(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Json(payload): Json<BatchGraduateRequest>,
) -> Result<Json<BatchGraduateResponse>, ApiError> {
    if payload.user_ids.is_empty() || payload.user_ids.len() > 50 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Provide between 1 and 50 user IDs to graduate.",
        ));
    }

    let mut seen = HashSet::with_capacity(payload.user_ids.len());
    let mut graduated = Vec::new();
    let mut queued = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();

    for uid_str in payload.user_ids {
        let trimmed = uid_str.trim().to_string();
        if !seen.insert(trimmed.clone()) {
            skipped.push(trimmed);
            continue;
        }
        match graduate_member(
            WelcomeWagonAuth(staff.clone()),
            State(state.clone()),
            AxumPath(trimmed.clone()),
        )
        .await
        {
            Ok(Json(res)) => match res.status.as_str() {
                "graduated" => graduated.push(res.user_id),
                "queued" | "already_queued" => queued.push(res.user_id),
                _ => skipped.push(res.user_id),
            },
            Err(err) if err.status == StatusCode::CONFLICT => skipped.push(trimmed),
            Err(_) => failed.push(trimmed),
        }
    }

    Ok(Json(BatchGraduateResponse {
        graduated,
        queued,
        skipped,
        failed,
    }))
}

pub async fn cancel_queued_graduation(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let removed = db::graduations::remove_from_queue(&state.pool, uid_nz.get() as i64)
        .await
        .map_err(|err| internal_db_error("remove_from_queue", err))?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "No queued graduation found for that user.",
        ));
    }
    Ok(Json(
        serde_json::json!({ "cancelled": true, "user_id": uid_nz.get().to_string() }),
    ))
}

pub async fn get_graduation_history(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(ModerationLogsResponse {
            total_count: 0,
            available_actions: vec!["graduate".into()],
            logs: vec![],
        }));
    };

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: Some("graduate"),
            limit,
            offset,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| internal_db_error("list_graduation_history", err))?;

    let logs = enrich_mod_log_rows(&state, rows).await;
    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions: vec!["graduate".into()],
        logs,
    }))
}

pub async fn get_waiting_room_members(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Json<WaitingRoomResponse> {
    let (Some(gid), Some(unapproved_id), Some(handle)) = (
        state.config.guild_id,
        state.config.approval_unapproved_role_id,
        state.discord_handle().await,
    ) else {
        return Json(WaitingRoomResponse {
            bot_connected: false,
            count: 0,
            members: vec![],
        });
    };

    let unapproved_role = RoleId::new(unapproved_id);
    let mut members: Vec<WaitingRoomMemberDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            g.members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&unapproved_role))
                .map(|m| WaitingRoomMemberDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();
    members.sort_by(|a, b| a.joined_at.cmp(&b.joined_at));

    Json(WaitingRoomResponse {
        bot_connected: true,
        count: members.len(),
        members,
    })
}

pub async fn send_graduation_report(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<SendReportResponse>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };
    let suggested_count = run_suggest_graduates_once(&handle.http, &handle.cache, &state)
        .await
        .map_err(|err| match err {
            SuggestReportError::Misconfigured(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
            SuggestReportError::DiscordFailed(detail) => {
                warn!(error = %detail, "Discord rejected graduation report post");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected posting the graduation report. Check report channel permissions.",
                )
            }
            SuggestReportError::DatabaseFailed(detail) => {
                error!(error = %detail, "Database error preparing graduation report");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to query member activity counts for the graduation report.",
                )
            }
        })?;
    Ok(Json(SendReportResponse { suggested_count }))
}
