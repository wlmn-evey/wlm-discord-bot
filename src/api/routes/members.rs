use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};

use crate::api::auth::{ApiError, ModeratorAuth};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::db::notes::MemberNoteRow;
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

use super::entities::{ModerationLogDto, WarningDto, enrich_mod_log_rows, enrich_warning_rows};
use super::{internal_db_error, parse_optional_snowflake};

#[derive(Debug, Deserialize, Default)]
pub struct MemberSearchQuery {
    pub q: Option<String>,
    pub role_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct MemberSummaryDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub communication_disabled_until: Option<String>,
    pub role_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberSearchResponse {
    pub members: Vec<MemberSummaryDto>,
}

#[derive(Debug, Serialize)]
pub struct MemberDossierResponse {
    pub user_id: String,
    pub in_guild: bool,
    pub member: Option<MemberSummaryDto>,
    pub xp: i64,
    pub level: i64,
    pub rank: Option<i64>,
    pub is_approved: bool,
    pub message_count: i64,
    pub warnings: Vec<WarningDto>,
    pub notes: Vec<MemberNoteRow>,
    pub legacy_notes: Option<String>,
    pub recent_mod_logs: Vec<ModerationLogDto>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNoteRequest {
    pub content: String,
}

pub async fn search_members(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<MemberSearchQuery>,
) -> Result<Json<MemberSearchResponse>, ApiError> {
    let (Some(gid), Some(handle)) = (state.config.guild_id, state.discord_handle().await) else {
        return Ok(Json(MemberSearchResponse { members: vec![] }));
    };

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let role_filter =
        parse_optional_snowflake(query.role_id.as_deref(), "role_id")?.map(RoleId::new);
    let limit = query.limit.unwrap_or(25).clamp(1, 100);

    let now_unix = chrono::Utc::now().timestamp();
    let members: Vec<MemberSummaryDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            let mut list: Vec<MemberSummaryDto> = g
                .members
                .iter()
                .filter(|m| !m.user.bot())
                .filter(|m| role_filter.is_none_or(|rf| m.roles.contains(&rf)))
                .filter(|m| match &needle {
                    None => true,
                    Some(q) => {
                        m.display_name().to_lowercase().contains(q)
                            || m.user.name.to_lowercase().contains(q)
                            || m.user.id.get().to_string().contains(q)
                    }
                })
                .map(|m| MemberSummaryDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                    communication_disabled_until: m
                        .communication_disabled_until
                        .filter(|ts| ts.unix_timestamp() > now_unix)
                        .map(|ts| ts.to_rfc3339()),
                    role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
                })
                .collect();
            list.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            });
            list.truncate(limit);
            list
        })
        .unwrap_or_default();

    Ok(Json(MemberSearchResponse { members }))
}

pub async fn get_member_dossier(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<MemberDossierResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let uid = uid_nz.get();
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let now_unix = chrono::Utc::now().timestamp();
    let member: Option<MemberSummaryDto> = if let Some(handle) = state.discord_handle().await {
        handle.cache.guild(GuildId::new(gid)).and_then(|g| {
            let m = g.members.get(&UserId::new(uid_nz.get()))?;
            Some(MemberSummaryDto {
                id: uid.to_string(),
                username: m.user.name.to_string(),
                display_name: m.display_name().to_string(),
                avatar_url: m.face(),
                joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                communication_disabled_until: m
                    .communication_disabled_until
                    .filter(|ts| ts.unix_timestamp() > now_unix)
                    .map(|ts| ts.to_rfc3339()),
                role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
            })
        })
    } else {
        None
    };

    let profile = db::levels::get_user(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user", err))?;
    let rank = db::levels::get_user_rank(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user_rank", err))?;
    let message_count = db::activity::get_message_count(&state.pool, uid)
        .await
        .map_err(|err| internal_db_error("get_message_count", err))?;

    let warning_rows = db::warnings::list_user_warnings(&state.pool, gid, uid, 50)
        .await
        .map_err(|err| internal_db_error("list_user_warnings", err))?;
    let warnings = enrich_warning_rows(&state, warning_rows).await;

    let notes = db::notes::list_notes(&state.pool, gid, uid, 50, 0)
        .await
        .map_err(|err| internal_db_error("list_notes", err))?;
    let (log_rows, _) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            target_user_id: Some(uid),
            limit: 30,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| internal_db_error("list_user_mod_logs", err))?;
    let recent_mod_logs = enrich_mod_log_rows(&state, log_rows).await;

    let (xp, level, db_approved, legacy_notes) = match profile {
        Some(p) => (
            p.xp,
            p.level,
            p.is_approved,
            (!p.notes.trim().is_empty()).then_some(p.notes),
        ),
        None => (0, 1, false, None),
    };
    // Prefer live Discord approval roles when the member is in the guild and roles are configured,
    // so veterans without a DB flag aren't shown a spurious Approve button and reverted members are.
    let is_approved = match (
        &member,
        state.config.approval_member_role_id,
        state.config.approval_unapproved_role_id,
    ) {
        (Some(m), Some(mr_id), Some(ur_id)) => {
            let mr_s = mr_id.to_string();
            let ur_s = ur_id.to_string();
            m.role_ids.contains(&mr_s) && !m.role_ids.contains(&ur_s)
        }
        _ => db_approved,
    };

    Ok(Json(MemberDossierResponse {
        user_id: uid.to_string(),
        in_guild: member.is_some(),
        member,
        xp,
        level,
        rank,
        is_approved,
        message_count,
        warnings,
        notes,
        legacy_notes,
        recent_mod_logs,
    }))
}

pub async fn add_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<CreateNoteRequest>,
) -> Result<(StatusCode, Json<MemberNoteRow>), ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let trimmed = payload.content.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Note content cannot be blank.",
        ));
    }
    let safe_text = truncate_chars(trimmed, 450);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let row = db::notes::add_note(
        &state.pool,
        gid,
        uid_nz.get(),
        staff_uid,
        &staff.display_name,
        &safe_text,
    )
    .await
    .map_err(|err| internal_db_error("add_note", err))?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_text,
    )
    .await;

    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn delete_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath((user_id_str, note_id)): AxumPath<(String, i64)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let deleted = db::notes::delete_note_for_user(&state.pool, gid, uid_nz.get(), note_id)
        .await
        .map_err(|err| internal_db_error("delete_note_for_user", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Member note not found."))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let preserved = crate::serde_snowflake::truncate_chars(&deleted.content, 300);
    let author_label = crate::serde_snowflake::from_db_id(deleted.author_id)
        .map(|id| format!("<@{}>", id.get()))
        .unwrap_or_else(|| deleted.author_name.clone());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note_deleted",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &format!("Deleted staff note #{note_id} via dashboard (by {author_label}): {preserved}"),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let actor_str = if staff_uid > 0 {
            format!("<@{staff_uid}>")
        } else {
            staff.display_name.clone()
        };
        let log_card = crate::bot::moderation::ModLogCard::new(
            format!("🗑️ Staff Note #{note_id} Deleted (Dashboard)"),
            poise::serenity_prelude::Color::DARK_GREY,
        )
        .field("Deleted By", actor_str)
        .field("Member", format!("<@{}>", uid_nz.get()))
        .field("Original Author", author_label)
        .block("Original Note", &preserved);
        crate::bot::moderation::send_mod_log_v2(
            &handle.http,
            &state,
            poise::serenity_prelude::GuildId::new(gid),
            log_card,
        )
        .await;
    }

    Ok(Json(serde_json::json!({ "deleted": true, "id": note_id })))
}
