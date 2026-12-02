use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, UserId};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, StaffSession};
use crate::bot::suggestions::{
    cleanup_suggestion_discord_messages, notify_author_suggestion_updated,
    post_suggestion_hub_panel, suggestion_board_url, sync_suggestion_board_post,
    sync_suggestion_mod_alert,
};
use crate::db;
use crate::db::suggestions::{
    self, SuggestionCounts, SuggestionError, SuggestionFilter, SuggestionRow,
    SuggestionSettingsRow, SuggestionSettingsUpdate, SuggestionSort,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::{ActionResultResponse, default_true, parse_optional_snowflake};

fn map_suggestion_error(err: SuggestionError) -> ApiError {
    match err {
        SuggestionError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        SuggestionError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        SuggestionError::Forbidden(msg) => ApiError::new(StatusCode::FORBIDDEN, msg),
        SuggestionError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        SuggestionError::RateLimited(msg) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, msg),
        SuggestionError::Database(msg) => super::internal_db_error("suggestions", msg),
    }
}

fn require_guild_id(state: &AppState) -> Result<u64, ApiError> {
    state.config.guild_id.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "GUILD_ID is not configured.",
        )
    })
}

fn staff_actor_id(staff: &StaffSession) -> u64 {
    staff.user_id.parse::<u64>().unwrap_or(0)
}

async fn resolve_member_info(state: &AppState, guild_id: u64, user_id: i64) -> (String, bool) {
    let Some(uid) = from_db_id(user_id) else {
        return ("Unknown".to_string(), false);
    };
    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return (member.display_name().to_string(), true);
    }
    (format!("User {}", uid.get()), false)
}

async fn resolve_opt_member_name(
    state: &AppState,
    guild_id: u64,
    user_id: Option<i64>,
) -> Option<String> {
    let uid = user_id?;
    if uid == 0 {
        return Some("Local Dev Staff".to_string());
    }
    Some(resolve_member_info(state, guild_id, uid).await.0)
}

#[derive(Debug, Serialize)]
pub struct StaffSuggestionDto {
    #[serde(flatten)]
    pub suggestion: SuggestionRow,
    pub author_name: String,
    pub author_in_guild: bool,
    pub moderated_by_name: Option<String>,
    pub status_updated_by_name: Option<String>,
    pub board_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SuggestionsListResponse {
    pub counts: SuggestionCounts,
    pub suggestions: Vec<StaffSuggestionDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct SuggestionsListQuery {
    pub status: Option<String>,
    pub category: Option<String>,
    pub q: Option<String>,
    pub sort: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSuggestionSettingsRequest {
    pub enabled: bool,
    pub require_approval: bool,
    pub board_channel_id: Option<String>,
    pub mod_alert_channel_id: Option<String>,
    #[serde(default)]
    pub auto_create_discussion_thread: bool,
    #[serde(default = "default_true")]
    pub allow_anonymous: bool,
    pub suggestions_per_day: i64,
}

#[derive(Debug, Deserialize)]
pub struct SetupSuggestionPanelRequest {
    pub channel_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ModerateSuggestionRequest {
    pub approve: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSuggestionStatusRequest {
    pub status: String,
    pub staff_response: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default = "default_true")]
    pub notify_author: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSuggestionNoteRequest {
    pub internal_note: Option<String>,
}

async fn enrich_suggestion(
    state: &AppState,
    guild_id: u64,
    mut row: SuggestionRow,
    can_view_internal_note: bool,
) -> StaffSuggestionDto {
    if !can_view_internal_note {
        row.internal_note = None;
    }
    let (author_name, author_in_guild) = resolve_member_info(state, guild_id, row.author_id).await;
    let moderated_by_name = resolve_opt_member_name(state, guild_id, row.moderated_by).await;
    let status_updated_by_name =
        resolve_opt_member_name(state, guild_id, row.status_updated_by).await;
    let board_url = suggestion_board_url(guild_id, &row);
    StaffSuggestionDto {
        suggestion: row,
        author_name,
        author_in_guild,
        moderated_by_name,
        status_updated_by_name,
        board_url,
    }
}

pub async fn get_suggestion_settings(
    StaffAuth(_staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SuggestionSettingsRow>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let row = suggestions::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_suggestion_error)?;
    Ok(Json(row))
}

pub async fn update_suggestion_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateSuggestionSettingsRequest>,
) -> Result<Json<SuggestionSettingsRow>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let board_channel_id =
        parse_optional_snowflake(payload.board_channel_id.as_deref(), "board_channel_id")?;
    let mod_alert_channel_id = parse_optional_snowflake(
        payload.mod_alert_channel_id.as_deref(),
        "mod_alert_channel_id",
    )?;

    let update = SuggestionSettingsUpdate {
        enabled: payload.enabled,
        require_approval: payload.require_approval,
        board_channel_id,
        mod_alert_channel_id,
        auto_create_discussion_thread: payload.auto_create_discussion_thread,
        allow_anonymous: payload.allow_anonymous,
        suggestions_per_day: payload.suggestions_per_day,
    };

    let saved = suggestions::upsert_settings(&state.pool, guild_id, &update)
        .await
        .map_err(map_suggestion_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "suggestion_settings_updated",
        None,
        board_channel_id,
        staff_actor_id(&staff),
        "Updated Suggestion Box settings via dashboard",
    )
    .await;

    Ok(Json(saved))
}

pub async fn action_setup_suggestion_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SetupSuggestionPanelRequest>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let target_cid = parse_optional_snowflake(Some(&payload.channel_id), "channel_id")?
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Please select a target channel."))?;

    let channel_label = if let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) {
        let cid = ChannelId::new(target_cid);
        let Some(ch) = guild.viewable_channels.get(&cid) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "That channel was not found in this server.",
            ));
        };
        if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Please choose a standard text or announcement channel for the Suggestion Box panel.",
            ));
        }
        format!("#{}", ch.base.name)
    } else {
        format!("<#{target_cid}>")
    };

    let msg = post_suggestion_hub_panel(&handle.http, &state, guild_id, ChannelId::new(target_cid))
        .await
        .map_err(|err| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("Failed to post Suggestion Box panel in {channel_label}: {err}"),
            )
        })?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "suggestion_panel_posted",
        None,
        Some(target_cid),
        staff_actor_id(&staff),
        &format!(
            "Posted Suggestion Box Hub panel in {channel_label} (message {})",
            msg.id.get()
        ),
    )
    .await;

    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the permanent Suggestion Box panel in {channel_label}."),
    }))
}

pub async fn list_suggestions(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<SuggestionsListQuery>,
) -> Result<Json<SuggestionsListResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let sort = SuggestionSort::from_str_opt(query.sort.as_deref());
    let can_mod = staff.capabilities.can_moderate();

    let counts = suggestions::count_by_status(&state.pool, guild_id)
        .await
        .map_err(map_suggestion_error)?;
    let (rows, total) = suggestions::list_suggestions(
        &state.pool,
        guild_id,
        &SuggestionFilter {
            status: query.status.as_deref(),
            public_only: false,
            category: query.category.as_deref(),
            author_id: None,
            search: query.q.as_deref(),
            sort: Some(sort),
            limit,
            offset,
        },
    )
    .await
    .map_err(map_suggestion_error)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(enrich_suggestion(&state, guild_id, row, can_mod).await);
    }

    Ok(Json(SuggestionsListResponse {
        counts,
        suggestions: out,
        total,
        limit,
        offset,
    }))
}

pub async fn get_suggestion_detail(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let row = suggestions::get_suggestion(&state.pool, guild_id, id)
        .await
        .map_err(map_suggestion_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Suggestion not found."))?;
    Ok(Json(
        enrich_suggestion(&state, guild_id, row, staff.capabilities.can_moderate()).await,
    ))
}

pub async fn moderate_suggestion(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<ModerateSuggestionRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let actor_id = staff_actor_id(&staff);

    let updated = suggestions::moderate_suggestion(
        &state.pool,
        guild_id,
        id,
        actor_id,
        payload.approve,
        payload.reason.as_deref(),
    )
    .await
    .map_err(map_suggestion_error)?;

    let final_row = if let Some(handle) = state.discord_handle().await {
        let synced = if payload.approve {
            sync_suggestion_board_post(&handle.http, Some(&handle.cache), &state, guild_id, id)
                .await
                .unwrap_or(updated)
        } else {
            updated
        };
        sync_suggestion_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &synced,
            &staff.display_name,
        )
        .await;
        notify_author_suggestion_updated(
            &handle.http,
            guild_id,
            &synced,
            if payload.approve {
                "approved"
            } else {
                "rejected"
            },
        )
        .await;
        synced
    } else {
        updated
    };

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        if payload.approve {
            "suggestion_approved"
        } else {
            "suggestion_rejected"
        },
        Some(final_row.author_id as u64),
        final_row.board_channel_id.map(|v| v as u64),
        actor_id,
        payload
            .reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if payload.approve {
                "Approved suggestion via dashboard"
            } else {
                "Rejected suggestion via dashboard"
            }),
    )
    .await;

    Ok(Json(
        enrich_suggestion(&state, guild_id, final_row, true).await,
    ))
}

pub async fn update_suggestion_status(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateSuggestionStatusRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let actor_id = staff_actor_id(&staff);

    let staff_resp = payload.staff_response.as_deref().map(Some);
    let internal_note = payload.internal_note.as_deref().map(Some);

    let updated = suggestions::update_suggestion_status(
        &state.pool,
        guild_id,
        id,
        actor_id,
        &payload.status,
        staff_resp,
        internal_note,
    )
    .await
    .map_err(map_suggestion_error)?;

    let final_row = if let Some(handle) = state.discord_handle().await {
        let synced =
            sync_suggestion_board_post(&handle.http, Some(&handle.cache), &state, guild_id, id)
                .await
                .unwrap_or(updated);
        sync_suggestion_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &synced,
            &staff.display_name,
        )
        .await;
        if payload.notify_author {
            notify_author_suggestion_updated(&handle.http, guild_id, &synced, "status_updated")
                .await;
        }
        synced
    } else {
        updated
    };

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "suggestion_status_updated",
        Some(final_row.author_id as u64),
        final_row.board_channel_id.map(|v| v as u64),
        actor_id,
        &format!(
            "Updated Suggestion #{} status to {}",
            final_row.id, final_row.status
        ),
    )
    .await;

    Ok(Json(
        enrich_suggestion(&state, guild_id, final_row, true).await,
    ))
}

pub async fn update_suggestion_note(
    ModeratorAuth(_staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateSuggestionNoteRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let updated = suggestions::update_internal_note(
        &state.pool,
        guild_id,
        id,
        payload.internal_note.as_deref(),
    )
    .await
    .map_err(map_suggestion_error)?;
    Ok(Json(
        enrich_suggestion(&state, guild_id, updated, true).await,
    ))
}

pub async fn delete_suggestion(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let deleted = suggestions::delete_suggestion(&state.pool, guild_id, id)
        .await
        .map_err(map_suggestion_error)?;

    if let Some(handle) = state.discord_handle().await {
        cleanup_suggestion_discord_messages(&handle.http, &deleted).await;
    }

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "suggestion_deleted",
        Some(deleted.author_id as u64),
        deleted.board_channel_id.map(|v| v as u64),
        staff_actor_id(&staff),
        &format!("Deleted Suggestion #{}: {}", deleted.id, deleted.title),
    )
    .await;

    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Deleted Suggestion #{}.", deleted.id),
    }))
}
