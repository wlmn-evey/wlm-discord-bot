use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, UserId};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, StaffSession};
use crate::bot::suggestions::{
    cleanup_suggestion_discord_messages, notify_author_suggestion_updated,
    post_suggestion_hub_panel, suggestion_board_url, sync_suggestion_board_post_with_status,
    sync_suggestion_mod_alert,
};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::suggestions::{
    self, SuggestionCounts, SuggestionError, SuggestionFilter, SuggestionRow,
    SuggestionSettingsRow, SuggestionSettingsUpdate, SuggestionSort,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::{
    ActionResultResponse, AllowedChannelKinds, default_true, parse_optional_snowflake,
    validate_guild_channel_strict,
};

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_synced: Option<bool>,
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
    can_moderate: bool,
) -> StaffSuggestionDto {
    let (author_name, author_in_guild) = if !can_moderate && !row.show_author_name {
        row.author_id = 0;
        ("Anonymous".to_string(), false)
    } else {
        resolve_member_info(state, guild_id, row.author_id).await
    };
    if !can_moderate {
        row.internal_note = None;
        row.mod_alert_channel_id = None;
        row.mod_alert_message_id = None;
    }
    let moderated_by_name = if can_moderate {
        resolve_opt_member_name(state, guild_id, row.moderated_by).await
    } else {
        row.moderated_by = None;
        None
    };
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
        board_synced: None,
    }
}

pub async fn get_suggestion_settings(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SuggestionSettingsRow>, ApiError> {
    let guild_id = staff.require_guild_id()?;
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
    let guild_id = staff.require_guild_id()?;
    let board_channel_id =
        parse_optional_snowflake(payload.board_channel_id.as_deref(), "board_channel_id")?;
    let mod_alert_channel_id = parse_optional_snowflake(
        payload.mod_alert_channel_id.as_deref(),
        "mod_alert_channel_id",
    )?;

    let prev = suggestions::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_suggestion_error)?;
    let prev_board = prev.board_channel_id.and_then(from_db_id).map(|n| n.get());
    let prev_alert = prev
        .mod_alert_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());

    if let Some(cid) = board_channel_id
        && board_channel_id != prev_board
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Suggestion board channel",
            AllowedChannelKinds::TextNewsOrForum,
            false,
            false,
        )
        .await?;
    }
    if let Some(cid) = mod_alert_channel_id
        && mod_alert_channel_id != prev_alert
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Suggestion moderation alert channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }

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
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.suggestion_settings_updated",
            format!(
                "Updated Suggestion Box settings (enabled={}, require_approval={})",
                saved.enabled, saved.require_approval
            ),
        )
        .target(
            AuditTargetType::Settings,
            "suggestions",
            "Suggestion Box Settings",
        )
        .details(serde_json::json!({
            "enabled": saved.enabled,
            "require_approval": saved.require_approval,
            "allow_anonymous": saved.allow_anonymous,
            "board_channel_id": board_channel_id.map(|c| c.to_string()),
            "mod_alert_channel_id": mod_alert_channel_id.map(|c| c.to_string()),
        })),
    )
    .await;

    Ok(Json(saved))
}

pub async fn action_setup_suggestion_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SetupSuggestionPanelRequest>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let target_cid = parse_optional_snowflake(Some(&payload.channel_id), "channel_id")?
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Please select a target channel."))?;

    let channel_label = {
        let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) else {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild cache is not ready yet. Please try again in a moment.",
            ));
        };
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
    };

    let msg = post_suggestion_hub_panel(&handle.http, &state, guild_id, ChannelId::new(target_cid))
        .await
        .map_err(|err| {
            tracing::warn!(
                guild_id,
                channel_id = target_cid,
                error = %err,
                "Failed to post Suggestion Box panel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!(
                    "Failed to post Suggestion Box panel in {channel_label}. Please verify the bot has View Channel and Send Messages permissions there."
                ),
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
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.suggestion_panel_posted",
            format!("Posted Suggestion Box panel in {channel_label}"),
        )
        .target(
            AuditTargetType::Channel,
            target_cid.to_string(),
            &channel_label,
        )
        .details(serde_json::json!({
            "channel_id": target_cid.to_string(),
            "message_id": msg.id.get().to_string(),
        })),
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
    let guild_id = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let sort = SuggestionSort::from_str_opt(query.sort.as_deref());
    let can_mod = staff.capabilities.can_moderate();

    let mut counts = suggestions::count_by_status(&state.pool, guild_id)
        .await
        .map_err(map_suggestion_error)?;
    if !can_mod {
        counts.pending = 0;
        counts.rejected = 0;
        counts.total = counts.open
            + counts.under_review
            + counts.planned
            + counts.implemented
            + counts.declined;
    }
    let (rows, total) = suggestions::list_suggestions(
        &state.pool,
        guild_id,
        &SuggestionFilter {
            status: query.status.as_deref(),
            public_only: !can_mod,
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
    let guild_id = staff.require_guild_id()?;
    let can_mod = staff.capabilities.can_moderate();
    let row = suggestions::get_suggestion(&state.pool, guild_id, id)
        .await
        .map_err(map_suggestion_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Suggestion not found."))?;
    if !can_mod && !suggestions::is_public_status(&row.status) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Suggestion not found.",
        ));
    }
    Ok(Json(
        enrich_suggestion(&state, guild_id, row, can_mod).await,
    ))
}

pub async fn moderate_suggestion(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<ModerateSuggestionRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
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

    let (final_row, board_synced) = if let Some(handle) = state.discord_handle().await {
        let (synced, board_ok) = if payload.approve {
            let (row_opt, ok) = sync_suggestion_board_post_with_status(
                &handle.http,
                Some(&handle.cache),
                &state,
                guild_id,
                id,
            )
            .await;
            (row_opt.unwrap_or(updated), ok)
        } else {
            (updated, true)
        };
        sync_suggestion_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &synced,
            &staff.display_name,
        )
        .await;
        let _ = notify_author_suggestion_updated(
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
        (synced, board_ok)
    } else {
        (updated, !payload.approve)
    };

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        if payload.approve {
            "suggestion_approved"
        } else {
            "suggestion_rejected"
        },
        from_db_id(final_row.author_id).map(|nz| nz.get()),
        final_row
            .board_channel_id
            .and_then(from_db_id)
            .map(|nz| nz.get()),
        actor_id,
        final_row
            .staff_response
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if payload.approve {
                "Approved suggestion via dashboard"
            } else {
                "Rejected suggestion via dashboard"
            }),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        if payload.approve {
            "community.suggestion_approved"
        } else {
            "community.suggestion_rejected"
        },
        format!(
            "{} suggestion #{}",
            if payload.approve {
                "Approved"
            } else {
                "Rejected"
            },
            final_row.id
        ),
    )
    .target(
        AuditTargetType::Suggestion,
        final_row.id.to_string(),
        format!("Suggestion #{}", final_row.id),
    )
    .details(serde_json::json!({
        "suggestion_id": final_row.id,
        "approved": payload.approve,
        "board_synced": board_synced,
    }));
    if let Some(author_uid) = from_db_id(final_row.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let mut dto = enrich_suggestion(&state, guild_id, final_row, true).await;
    dto.board_synced = Some(board_synced);
    Ok(Json(dto))
}

pub async fn update_suggestion_status(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateSuggestionStatusRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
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

    let (final_row, board_synced) = if let Some(handle) = state.discord_handle().await {
        let (row_opt, ok) = sync_suggestion_board_post_with_status(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            id,
        )
        .await;
        let synced = row_opt.unwrap_or(updated);
        sync_suggestion_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &synced,
            &staff.display_name,
        )
        .await;
        if payload.notify_author {
            let _ =
                notify_author_suggestion_updated(&handle.http, guild_id, &synced, "status_updated")
                    .await;
        }
        (synced, ok)
    } else {
        (updated, false)
    };

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "suggestion_status_updated",
        from_db_id(final_row.author_id).map(|nz| nz.get()),
        final_row
            .board_channel_id
            .and_then(from_db_id)
            .map(|nz| nz.get()),
        actor_id,
        &format!(
            "Updated Suggestion #{} status to {}",
            final_row.id, final_row.status
        ),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        "community.suggestion_status_updated",
        format!(
            "Updated suggestion #{} status to {}",
            final_row.id, final_row.status
        ),
    )
    .target(
        AuditTargetType::Suggestion,
        final_row.id.to_string(),
        format!("Suggestion #{}", final_row.id),
    )
    .details(serde_json::json!({
        "suggestion_id": final_row.id,
        "status": final_row.status,
        "notify_author": payload.notify_author,
        "has_internal_note": payload.internal_note.as_deref().is_some_and(|s| !s.trim().is_empty()),
    }));
    if let Some(author_uid) = from_db_id(final_row.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let mut dto = enrich_suggestion(&state, guild_id, final_row, true).await;
    dto.board_synced = Some(board_synced);
    Ok(Json(dto))
}

pub async fn update_suggestion_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateSuggestionNoteRequest>,
) -> Result<Json<StaffSuggestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let updated = suggestions::update_internal_note(
        &state.pool,
        guild_id,
        id,
        payload.internal_note.as_deref(),
    )
    .await
    .map_err(map_suggestion_error)?;
    // Metadata only — never persist private suggestion internal notes in admin_audit_logs.
    let note_len = payload
        .internal_note
        .as_deref()
        .map(|s| s.trim().chars().count())
        .unwrap_or(0);
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        "community.suggestion_note_updated",
        format!("Updated internal note on suggestion #{id}"),
    )
    .target(
        AuditTargetType::Suggestion,
        id.to_string(),
        format!("Suggestion #{id}"),
    )
    .details(serde_json::json!({
        "suggestion_id": id,
        "has_note": note_len > 0,
        "note_len": note_len,
    }));
    if let Some(author_uid) = from_db_id(updated.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;
    Ok(Json(
        enrich_suggestion(&state, guild_id, updated, true).await,
    ))
}

pub async fn delete_suggestion(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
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
        from_db_id(deleted.author_id).map(|nz| nz.get()),
        deleted
            .board_channel_id
            .and_then(from_db_id)
            .map(|nz| nz.get()),
        staff_actor_id(&staff),
        &format!("Deleted Suggestion #{}: {}", deleted.id, deleted.title),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        "community.suggestion_deleted",
        format!("Deleted suggestion #{}", deleted.id),
    )
    .target(
        AuditTargetType::Suggestion,
        deleted.id.to_string(),
        format!("Suggestion #{}", deleted.id),
    )
    .details(serde_json::json!({
        "suggestion_id": deleted.id,
        "category": deleted.category,
        "status": deleted.status,
    }));
    if let Some(author_uid) = from_db_id(deleted.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Deleted Suggestion #{}.", deleted.id),
    }))
}
