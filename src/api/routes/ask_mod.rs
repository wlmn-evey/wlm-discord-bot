use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, UserId};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffSession};
use crate::bot::ask_mod::{
    apply_close_to_discord, apply_reopen_to_discord, post_ask_mod_hub_panel,
    post_dashboard_staff_reply, sync_inquiry_cards, thread_url,
};
use crate::bot::ui::{container, text, v2_channel_message};
use crate::db;
use crate::db::ask_mod::{
    self, AskModAttachment, AskModCounts, AskModError, AskModFilter, AskModMessageRow,
    AskModSettingsRow, AskModSettingsUpdate, AskModThreadRow, is_active_status,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::{
    ActionResultResponse, AllowedChannelKinds, default_true, parse_optional_snowflake,
    validate_guild_channel_strict, validate_snowflake_vec,
};

fn map_ask_mod_error(err: AskModError) -> ApiError {
    match err {
        AskModError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        AskModError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        AskModError::Forbidden(msg) => ApiError::new(StatusCode::FORBIDDEN, msg),
        AskModError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        AskModError::RateLimited(msg) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, msg),
        AskModError::Database(msg) => super::internal_db_error("ask_mod", msg),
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
pub struct AskModSettingsResponse {
    #[serde(flatten)]
    pub settings: AskModSettingsRow,
    pub ping_role_ids_list: Vec<String>,
    pub fallback_mod_role_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct StaffAskModInquiryDto {
    #[serde(flatten)]
    pub inquiry: AskModThreadRow,
    pub author_name: String,
    pub author_in_guild: bool,
    pub author_active_warnings: i64,
    pub claimed_by_name: Option<String>,
    pub closed_by_name: Option<String>,
    pub thread_url: String,
    pub awaiting_staff: bool,
}

#[derive(Debug, Serialize)]
pub struct AskModMessageDto {
    #[serde(flatten)]
    pub message: AskModMessageRow,
    pub attachments: Vec<AskModAttachment>,
}

#[derive(Debug, Serialize)]
pub struct AskModInquiriesListResponse {
    pub counts: AskModCounts,
    pub inquiries: Vec<StaffAskModInquiryDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct AskModInquiryDetailResponse {
    pub inquiry: StaffAskModInquiryDto,
    pub messages: Vec<AskModMessageDto>,
    pub messages_total: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct AskModListQuery {
    pub status: Option<String>,
    pub topic: Option<String>,
    pub claimed_by: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAskModSettingsRequest {
    pub enabled: bool,
    pub parent_channel_id: Option<String>,
    pub staff_alert_channel_id: Option<String>,
    #[serde(default)]
    pub ping_role_ids: Vec<String>,
    pub max_open_per_user: i64,
    pub cooldown_minutes: i64,
    pub auto_archive_minutes: i64,
    pub welcome_message: Option<String>,
    #[serde(default = "default_true")]
    pub dm_on_close: bool,
}

#[derive(Debug, Deserialize)]
pub struct SetupAskModPanelRequest {
    pub channel_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ClaimAskModRequest {
    pub claim: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReplyAskModRequest {
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct CloseAskModRequest {
    #[serde(default = "default_true")]
    pub resolved: bool,
    pub summary: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAskModNoteRequest {
    pub internal_note: Option<String>,
}

async fn to_settings_response(
    state: &AppState,
    guild_id: u64,
    row: AskModSettingsRow,
) -> AskModSettingsResponse {
    let ping_role_ids_list: Vec<String> = row
        .parsed_ping_role_ids()
        .into_iter()
        .map(|id| id.to_string())
        .collect();
    let gcfg = state.guild_config(guild_id).await;
    let fallback_mod_role_ids: Vec<String> = gcfg
        .flag_moderator_role_ids
        .iter()
        .map(|id| id.to_string())
        .collect();
    AskModSettingsResponse {
        settings: row,
        ping_role_ids_list,
        fallback_mod_role_ids,
    }
}

async fn enrich_inquiry(
    state: &AppState,
    guild_id: u64,
    row: AskModThreadRow,
) -> StaffAskModInquiryDto {
    let (author_name, author_in_guild) = resolve_member_info(state, guild_id, row.author_id).await;
    let author_active_warnings = match from_db_id(row.author_id) {
        Some(uid) => db::warnings::count_user_warnings(&state.pool, guild_id, uid.get())
            .await
            .map(|(_, active)| active)
            .unwrap_or(0),
        None => 0,
    };
    let claimed_by_name = resolve_opt_member_name(state, guild_id, row.claimed_by).await;
    let closed_by_name = resolve_opt_member_name(state, guild_id, row.closed_by).await;
    let url = thread_url(guild_id, row.thread_id as u64);
    let awaiting_staff = if !is_active_status(&row.status) {
        false
    } else {
        match row.last_staff_reply_at.as_deref() {
            None => true,
            Some(ts) if row.last_message_at.as_str() > ts => true,
            Some(ts) if row.last_message_at.as_str() == ts => {
                ask_mod::is_latest_message_non_staff(&state.pool, guild_id, row.id)
                    .await
                    .unwrap_or(false)
            }
            Some(_) => false,
        }
    };

    StaffAskModInquiryDto {
        inquiry: row,
        author_name,
        author_in_guild,
        author_active_warnings,
        claimed_by_name,
        closed_by_name,
        thread_url: url,
        awaiting_staff,
    }
}

fn to_message_dto(row: AskModMessageRow) -> AskModMessageDto {
    let attachments: Vec<AskModAttachment> =
        serde_json::from_str(&row.attachments_json).unwrap_or_default();
    AskModMessageDto {
        message: row,
        attachments,
    }
}

pub async fn get_ask_mod_settings(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<AskModSettingsResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let row = ask_mod::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_ask_mod_error)?;
    Ok(Json(to_settings_response(&state, guild_id, row).await))
}

pub async fn update_ask_mod_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateAskModSettingsRequest>,
) -> Result<Json<AskModSettingsResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let parent_channel_id =
        parse_optional_snowflake(payload.parent_channel_id.as_deref(), "parent_channel_id")?;
    let staff_alert_channel_id = parse_optional_snowflake(
        payload.staff_alert_channel_id.as_deref(),
        "staff_alert_channel_id",
    )?;

    let prev = ask_mod::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_ask_mod_error)?;
    let prev_parent = prev.parent_channel_id.and_then(from_db_id).map(|n| n.get());
    let prev_alert = prev
        .staff_alert_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());

    if let Some(cid) = parent_channel_id
        && parent_channel_id != prev_parent
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Ask a Mod parent channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }
    if let Some(cid) = staff_alert_channel_id
        && staff_alert_channel_id != prev_alert
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Ask a Mod staff alert channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }

    let clean_ping_roles = validate_snowflake_vec(&payload.ping_role_ids, "ping_role_ids")?;
    let prev_ping_roles: HashSet<u64> = prev.parsed_ping_role_ids().into_iter().collect();
    for raw_id in &clean_ping_roles {
        if let Ok(rid) = raw_id.parse::<u64>() {
            if rid == guild_id {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Ask a Mod ping roles cannot include the @everyone role.",
                ));
            }
            if !prev_ping_roles.contains(&rid) {
                super::config::validate_guild_role_strict(
                    &state,
                    guild_id,
                    rid,
                    "Ask a Mod ping role",
                )
                .await?;
            }
        }
    }

    let update = AskModSettingsUpdate {
        enabled: payload.enabled,
        parent_channel_id,
        staff_alert_channel_id,
        ping_role_ids: clean_ping_roles,
        max_open_per_user: payload.max_open_per_user,
        cooldown_minutes: payload.cooldown_minutes,
        auto_archive_minutes: payload.auto_archive_minutes,
        welcome_message: payload.welcome_message,
        dm_on_close: payload.dm_on_close,
    };

    let saved = ask_mod::upsert_settings(&state.pool, guild_id, &update)
        .await
        .map_err(map_ask_mod_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "ask_mod_settings_updated",
        None,
        parent_channel_id,
        staff_actor_id(&staff),
        "Updated Ask a Mod settings via dashboard",
    )
    .await;

    Ok(Json(to_settings_response(&state, guild_id, saved).await))
}

pub async fn action_setup_ask_mod_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SetupAskModPanelRequest>,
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
                "Please choose a standard text or announcement channel for the Ask a Mod panel.",
            ));
        }
        format!("#{}", ch.base.name)
    };

    let msg = post_ask_mod_hub_panel(&handle.http, &state, guild_id, ChannelId::new(target_cid))
        .await
        .map_err(|err| {
            tracing::warn!(
                guild_id,
                channel_id = target_cid,
                error = %err,
                "Failed to post Ask a Mod panel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!(
                    "Failed to post Ask a Mod panel in {channel_label}. Please verify the bot has View Channel and Send Messages permissions there."
                ),
            )
        })?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "ask_mod_panel_posted",
        None,
        Some(target_cid),
        staff_actor_id(&staff),
        &format!(
            "Posted Ask a Mod panel in {channel_label} (message {})",
            msg.id.get()
        ),
    )
    .await;

    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the permanent Ask a Mod panel in {channel_label}."),
    }))
}

pub async fn list_ask_mod_inquiries(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<AskModListQuery>,
) -> Result<Json<AskModInquiriesListResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let claimed_by = parse_optional_snowflake(query.claimed_by.as_deref(), "claimed_by")?;

    let counts = ask_mod::count_inquiries(&state.pool, guild_id)
        .await
        .map_err(map_ask_mod_error)?;
    let (rows, total) = ask_mod::list_inquiries(
        &state.pool,
        guild_id,
        &AskModFilter {
            status: query.status.as_deref(),
            topic: query.topic.as_deref(),
            author_id: None,
            claimed_by,
            search: query.q.as_deref(),
            limit,
            offset,
        },
    )
    .await
    .map_err(map_ask_mod_error)?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(enrich_inquiry(&state, guild_id, row).await);
    }

    Ok(Json(AskModInquiriesListResponse {
        counts,
        inquiries: out,
        total,
        limit,
        offset,
    }))
}

pub async fn get_ask_mod_inquiry_detail(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<AskModInquiryDetailResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let row = ask_mod::get_inquiry(&state.pool, guild_id, id)
        .await
        .map_err(map_ask_mod_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Ask a Mod inquiry not found."))?;
    let (messages, messages_total) = ask_mod::list_messages(&state.pool, guild_id, id, 200, 0)
        .await
        .map_err(map_ask_mod_error)?;

    Ok(Json(AskModInquiryDetailResponse {
        inquiry: enrich_inquiry(&state, guild_id, row).await,
        messages: messages.into_iter().map(to_message_dto).collect(),
        messages_total,
    }))
}

pub async fn claim_ask_mod_inquiry(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<ClaimAskModRequest>,
) -> Result<Json<StaffAskModInquiryDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);
    let next_claim = if payload.claim { Some(actor_id) } else { None };

    let updated = ask_mod::claim_inquiry(&state.pool, guild_id, id, next_claim)
        .await
        .map_err(map_ask_mod_error)?;

    if let Some(handle) = state.discord_handle().await {
        sync_inquiry_cards(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            &updated,
        )
        .await;
        if let Some(tid_nz) = from_db_id(updated.thread_id) {
            let note = if payload.claim {
                format!(
                    "🙋 **{}** claimed this Ask a Mod thread.",
                    staff.display_name
                )
            } else {
                format!(
                    "↩️ **{}** unclaimed this Ask a Mod thread.",
                    staff.display_name
                )
            };
            let _ = ChannelId::new(tid_nz.get())
                .widen()
                .send_message(
                    &handle.http,
                    v2_channel_message(
                        vec![container(
                            serenity::all::Color::from_rgb(99, 102, 241),
                            vec![text(note)],
                        )],
                        serenity::all::CreateAllowedMentions::new(),
                    ),
                )
                .await;
        }
    }

    Ok(Json(enrich_inquiry(&state, guild_id, updated).await))
}

pub async fn reply_ask_mod_inquiry(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<ReplyAskModRequest>,
) -> Result<Json<AskModMessageDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let inquiry = ask_mod::get_inquiry(&state.pool, guild_id, id)
        .await
        .map_err(map_ask_mod_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Ask a Mod inquiry not found."))?;

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is offline right now; cannot relay a reply into the Discord private thread.",
        ));
    };

    let saved = post_dashboard_staff_reply(
        &handle.http,
        &state,
        guild_id,
        &inquiry,
        staff_actor_id(&staff),
        &staff.display_name,
        &payload.content,
    )
    .await
    .map_err(map_ask_mod_error)?;

    Ok(Json(to_message_dto(saved)))
}

pub async fn close_ask_mod_inquiry(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<CloseAskModRequest>,
) -> Result<Json<StaffAskModInquiryDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);

    let closed = ask_mod::close_inquiry(
        &state.pool,
        guild_id,
        id,
        actor_id,
        payload.resolved,
        payload.summary.as_deref(),
    )
    .await
    .map_err(map_ask_mod_error)?;

    if let Some(handle) = state.discord_handle().await {
        apply_close_to_discord(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            &closed,
            &staff.display_name,
        )
        .await;
    }

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        if payload.resolved {
            "ask_mod_resolved"
        } else {
            "ask_mod_closed"
        },
        Some(closed.author_id as u64),
        Some(closed.thread_id as u64),
        actor_id,
        closed
            .close_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Closed Ask a Mod inquiry via dashboard"),
    )
    .await;

    Ok(Json(enrich_inquiry(&state, guild_id, closed).await))
}

pub async fn reopen_ask_mod_inquiry(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<StaffAskModInquiryDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);

    let reopened = ask_mod::reopen_inquiry(&state.pool, guild_id, id)
        .await
        .map_err(map_ask_mod_error)?;

    if let Some(handle) = state.discord_handle().await {
        apply_reopen_to_discord(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            &reopened,
            &staff.display_name,
        )
        .await;
    }

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "ask_mod_reopened",
        Some(reopened.author_id as u64),
        Some(reopened.thread_id as u64),
        actor_id,
        &format!("Reopened Ask a Mod #{} via dashboard", reopened.id),
    )
    .await;

    Ok(Json(enrich_inquiry(&state, guild_id, reopened).await))
}

pub async fn update_ask_mod_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateAskModNoteRequest>,
) -> Result<Json<StaffAskModInquiryDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let updated =
        ask_mod::update_internal_note(&state.pool, guild_id, id, payload.internal_note.as_deref())
            .await
            .map_err(map_ask_mod_error)?;
    Ok(Json(enrich_inquiry(&state, guild_id, updated).await))
}
