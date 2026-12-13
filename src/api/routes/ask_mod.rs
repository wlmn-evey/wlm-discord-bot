use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, UserId};
use serenity::model::permissions::Permissions;

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffSession};
use crate::bot::ask_mod::{
    apply_close_to_discord, apply_reopen_to_discord, post_ask_mod_hub_panel,
    post_claim_notice_to_discord, post_dashboard_staff_reply, sync_inquiry_cards, thread_url,
};
use crate::db;
use crate::db::ask_mod::{
    self, AskModAttachment, AskModCounts, AskModError, AskModFilter, AskModMessageRow,
    AskModSettingsRow, AskModSettingsUpdate, AskModSlaSettingsUpdate, AskModThreadRow,
    compute_sla_breached, is_active_status,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::{
    ActionResultResponse, AllowedChannelKinds, batch_active_warning_counts, default_true,
    parse_optional_snowflake, validate_guild_channel_strict, validate_snowflake_vec,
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

#[derive(Debug, Serialize)]
pub struct AskModSettingsResponse {
    #[serde(flatten)]
    pub settings: AskModSettingsRow,
    pub ping_role_ids_list: Vec<String>,
    pub fallback_mod_role_ids: Vec<String>,
    pub fallback_mod_log_channel_id: Option<String>,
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
    pub sla_breached: bool,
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
    pub total_count: i64,
    pub limit: i64,
    pub offset: i64,
    pub has_more: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct AskModDetailQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub tail: Option<bool>,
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

fn deserialize_optional_nullable_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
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
    #[serde(default)]
    pub sla_reminder_enabled: Option<bool>,
    #[serde(default)]
    pub sla_minutes: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable_string")]
    pub sla_alert_channel_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable_string")]
    pub sla_alert_role_id: Option<Option<String>>,
}

#[derive(Debug, Deserialize)]
pub struct SetupAskModPanelRequest {
    pub channel_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ClaimAskModRequest {
    pub claim: bool,
    pub expected_owner: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReplyAskModRequest {
    pub content: String,
    #[serde(default)]
    pub request_id: String,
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
    let fallback_mod_log_channel_id = gcfg.mod_log_channel_id.map(|id| id.to_string());
    AskModSettingsResponse {
        settings: row,
        ping_role_ids_list,
        fallback_mod_role_ids,
        fallback_mod_log_channel_id,
    }
}

fn resolve_member_info_from_handle(
    handle: Option<&crate::state::DiscordHandle>,
    guild_id: u64,
    user_id: i64,
) -> (String, bool) {
    let Some(uid) = from_db_id(user_id) else {
        return ("Unknown".to_string(), false);
    };
    if let Some(h) = handle
        && let Some(guild) = h.cache.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return (member.display_name().to_string(), true);
    }
    (format!("User {}", uid.get()), false)
}

fn resolve_opt_member_name_from_handle(
    handle: Option<&crate::state::DiscordHandle>,
    guild_id: u64,
    user_id: Option<i64>,
) -> Option<String> {
    let uid = user_id?;
    if uid == 0 {
        return Some("Local Dev Staff".to_string());
    }
    Some(resolve_member_info_from_handle(handle, guild_id, uid).0)
}

async fn enrich_inquiries_batch(
    state: &AppState,
    guild_id: u64,
    rows: Vec<AskModThreadRow>,
) -> Vec<StaffAskModInquiryDto> {
    if rows.is_empty() {
        return Vec::new();
    }
    let handle = state.discord_handle().await;
    let settings = ask_mod::get_settings(&state.pool, guild_id)
        .await
        .unwrap_or_else(|_| AskModSettingsRow::defaults_for(guild_id));
    let now = chrono::Utc::now();
    let author_uids: Vec<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.author_id).map(|nz| nz.get()))
        .collect();
    let warning_counts = batch_active_warning_counts(&state.pool, guild_id, &author_uids).await;

    let tie_inquiry_ids: Vec<i64> = rows
        .iter()
        .filter(|r| {
            is_active_status(&r.status)
                && r.last_staff_reply_at.as_deref() == Some(r.last_message_at.as_str())
        })
        .map(|r| r.id)
        .collect();
    let latest_is_staff_map: HashMap<i64, bool> = if tie_inquiry_ids.is_empty() {
        HashMap::new()
    } else {
        match sqlx::query_as::<_, (i64, bool)>(
            r#"
            SELECT DISTINCT ON (inquiry_id) inquiry_id, is_staff
            FROM ask_mod_messages
            WHERE guild_id = $1 AND inquiry_id = ANY($2)
            ORDER BY inquiry_id, id DESC
            "#,
        )
        .bind(guild_id as i64)
        .bind(&tie_inquiry_ids)
        .fetch_all(&state.pool)
        .await
        {
            Ok(pairs) => pairs.into_iter().collect(),
            Err(err) => {
                tracing::warn!(guild_id, error = %err, "Failed to batch-load latest ask_mod reply status");
                HashMap::new()
            }
        }
    };

    rows.into_iter()
        .map(|row| {
            let (author_name, author_in_guild) =
                resolve_member_info_from_handle(handle.as_ref(), guild_id, row.author_id);
            let author_active_warnings = from_db_id(row.author_id)
                .and_then(|uid| warning_counts.get(&uid.get()).copied())
                .unwrap_or(0);
            let claimed_by_name =
                resolve_opt_member_name_from_handle(handle.as_ref(), guild_id, row.claimed_by);
            let closed_by_name =
                resolve_opt_member_name_from_handle(handle.as_ref(), guild_id, row.closed_by);
            let url = from_db_id(row.thread_id)
                .map(|tid| thread_url(guild_id, tid.get()))
                .unwrap_or_default();
            let awaiting_staff = if !is_active_status(&row.status) {
                false
            } else {
                match row.last_staff_reply_at.as_deref() {
                    None => true,
                    Some(ts) if row.last_message_at.as_str() > ts => true,
                    Some(ts) if row.last_message_at.as_str() == ts => latest_is_staff_map
                        .get(&row.id)
                        .is_none_or(|&is_staff| !is_staff),
                    Some(_) => false,
                }
            };

            let sla_breached = compute_sla_breached(&row, &settings, now);

            StaffAskModInquiryDto {
                inquiry: row,
                author_name,
                author_in_guild,
                author_active_warnings,
                claimed_by_name,
                closed_by_name,
                thread_url: url,
                awaiting_staff,
                sla_breached,
            }
        })
        .collect()
}

async fn enrich_inquiry(
    state: &AppState,
    guild_id: u64,
    row: AskModThreadRow,
) -> StaffAskModInquiryDto {
    enrich_inquiries_batch(state, guild_id, vec![row])
        .await
        .into_iter()
        .next()
        .expect("single inquiry batch always yields one item")
}

fn to_message_dto(mut row: AskModMessageRow) -> AskModMessageDto {
    // Also protect imported/backfilled transcripts written by older bots.
    if row.deleted_at.is_some() || row.author_id == 0 {
        row.content = "[redacted]".to_string();
        row.attachments_json = "[]".to_string();
        row.author_name = "[deleted]".to_string();
        row.author_id = 0;
    }
    let attachments: Vec<AskModAttachment> =
        serde_json::from_str(&row.attachments_json).unwrap_or_default();
    AskModMessageDto {
        message: row,
        attachments,
    }
}

/// Strictly validate an Ask a Mod host channel (`QA-05`):
/// - Belongs to `guild_id` and is viewable by the bot
/// - Must be a standard `ChannelType::Text` channel (Discord forbids `PrivateThread` inside
///   Announcement/`News` channels)
/// - When the bot's guild member is cached, verifies `CREATE_PRIVATE_THREADS` and
///   `SEND_MESSAGES_IN_THREADS` permissions.
async fn validate_ask_mod_host_channel_strict(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
) -> Result<(), ApiError> {
    validate_guild_channel_strict(
        state,
        guild_id,
        channel_id,
        "Ask a Mod parent channel",
        AllowedChannelKinds::TextOrNews,
        false,
        false,
    )
    .await?;

    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
        && let Some(ch) = guild.viewable_channels.get(&ChannelId::new(channel_id))
    {
        if ch.base.kind != ChannelType::Text {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "Ask a Mod parent channel (`#{}`) must be a standard Text channel (Discord does not allow private threads in Announcement channels).",
                    ch.base.name
                ),
            ));
        }
        let bot_id = handle.cache.current_user().id;
        if let Some(bot_member) = guild.members.get(&bot_id) {
            let perms = guild.user_permissions_in(ch, bot_member);
            if !perms.contains(
                Permissions::CREATE_PRIVATE_THREADS | Permissions::SEND_MESSAGES_IN_THREADS,
            ) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "The bot needs Create Private Threads and Send Messages in Threads permissions in `#{}` before hosting Ask a Mod threads there.",
                        ch.base.name
                    ),
                ));
            }
        }
    }

    Ok(())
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
    let prev_sla_channel = prev
        .sla_alert_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());
    let prev_sla_role = prev.sla_alert_role_id.and_then(from_db_id).map(|n| n.get());

    let sla_alert_channel_id = match payload.sla_alert_channel_id {
        Some(raw) => parse_optional_snowflake(raw.as_deref(), "sla_alert_channel_id")?,
        None => prev_sla_channel,
    };
    let sla_alert_role_id = match payload.sla_alert_role_id {
        Some(raw) => parse_optional_snowflake(raw.as_deref(), "sla_alert_role_id")?,
        None => prev_sla_role,
    };
    let sla = AskModSlaSettingsUpdate {
        sla_reminder_enabled: payload
            .sla_reminder_enabled
            .unwrap_or(prev.sla_reminder_enabled),
        sla_minutes: payload.sla_minutes.unwrap_or(prev.sla_minutes),
        sla_alert_channel_id,
        sla_alert_role_id,
    };
    sla.validate().map_err(map_ask_mod_error)?;

    if let Some(cid) = parent_channel_id
        && parent_channel_id != prev_parent
    {
        validate_ask_mod_host_channel_strict(&state, guild_id, cid).await?;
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
    if let Some(cid) = sla_alert_channel_id
        && sla_alert_channel_id != prev_sla_channel
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Ask a Mod SLA alert channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }
    if let Some(rid) = sla_alert_role_id {
        if rid == guild_id {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Ask a Mod SLA alert role cannot be the @everyone role.",
            ));
        }
        if sla_alert_role_id != prev_sla_role {
            super::config::validate_guild_role_strict(
                &state,
                guild_id,
                rid,
                "Ask a Mod SLA alert role",
            )
            .await?;
        }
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

    let saved = ask_mod::upsert_settings_with_sla(&state.pool, guild_id, &update, &sla)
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
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            guild_id,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.ask_mod_settings_updated",
            "Updated Ask a Mod settings",
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            guild_id,
            "Ask a Mod Settings",
        )
        .details(serde_json::json!({
            "enabled": saved.enabled,
            "max_open_per_user": saved.max_open_per_user,
            "cooldown_minutes": saved.cooldown_minutes,
            "sla_reminder_enabled": saved.sla_reminder_enabled,
            "sla_minutes": saved.sla_minutes,
            "sla_alert_channel_id": saved.sla_alert_channel_id.map(|v| v.to_string()),
            "sla_alert_role_id": saved.sla_alert_role_id.map(|v| v.to_string()),
        })),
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
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            guild_id,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.ask_mod_panel_posted",
            format!("Posted Ask a Mod panel in {channel_label}"),
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            target_cid,
            &channel_label,
        )
        .details(serde_json::json!({ "message_id": msg.id.get().to_string() })),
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

    let out = enrich_inquiries_batch(&state, guild_id, rows).await;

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
    Query(query): Query<AskModDetailQuery>,
) -> Result<Json<AskModInquiryDetailResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let row = ask_mod::get_inquiry(&state.pool, guild_id, id)
        .await
        .map_err(map_ask_mod_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Ask a Mod inquiry not found."))?;
    let limit = query.limit.unwrap_or(200).clamp(1, 200);
    let tail = query.tail.unwrap_or(query.offset.is_none());
    let (messages, messages_total, offset) =
        ask_mod::list_messages_paged(&state.pool, guild_id, id, limit, query.offset, tail)
            .await
            .map_err(map_ask_mod_error)?;
    let has_more = offset > 0 || offset.saturating_add(messages.len() as i64) < messages_total;

    Ok(Json(AskModInquiryDetailResponse {
        inquiry: enrich_inquiry(&state, guild_id, row).await,
        messages: messages.into_iter().map(to_message_dto).collect(),
        messages_total,
        total_count: messages_total,
        limit,
        offset,
        has_more,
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

    let expected_owner =
        parse_optional_snowflake(payload.expected_owner.as_deref(), "expected_owner")?
            .or_else(|| (!payload.claim).then_some(actor_id));
    let updated = ask_mod::claim_inquiry(&state.pool, guild_id, id, next_claim, expected_owner)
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
            post_claim_notice_to_discord(
                &handle.http,
                Some(&handle.cache),
                &state,
                guild_id,
                updated.id,
                tid_nz.get(),
                &note,
            )
            .await;
        }
    }

    let mut claim_entry = super::audit_log::staff_audit_entry(
        &staff,
        guild_id,
        db::admin_audit::AuditCategory::Moderation,
        if payload.claim {
            "moderation.ask_mod_claimed"
        } else {
            "moderation.ask_mod_unclaimed"
        },
        format!(
            "{} Ask a Mod inquiry #{}",
            if payload.claim {
                "Claimed"
            } else {
                "Unclaimed"
            },
            updated.id
        ),
    )
    .target(
        db::admin_audit::AuditTargetType::Inquiry,
        updated.id,
        format!("Inquiry #{}", updated.id),
    )
    .details(serde_json::json!({ "inquiry_id": updated.id, "claimed": payload.claim }));
    if let Some(uid) = from_db_id(updated.author_id).map(|nz| nz.get()) {
        claim_entry = claim_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, claim_entry).await;

    Ok(Json(enrich_inquiry(&state, guild_id, updated).await))
}

pub async fn reply_ask_mod_inquiry(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<ReplyAskModRequest>,
) -> Result<Response, ApiError> {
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
        &payload.request_id,
    )
    .await
    .map_err(map_ask_mod_error)?;

    let mut reply_entry = super::audit_log::staff_audit_entry(
        &staff,
        guild_id,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.ask_mod_replied",
        format!("Replied to Ask a Mod inquiry #{}", inquiry.id),
    )
    .target(
        db::admin_audit::AuditTargetType::Inquiry,
        inquiry.id,
        format!("Inquiry #{}", inquiry.id),
    )
    .details(serde_json::json!({
        "inquiry_id": inquiry.id,
        "message_id": saved.transcript.as_ref().map(|row| row.id),
        "discord_message_id": saved.discord_message_id.to_string(),
        "transcript_pending": saved.transcript.is_none(),
        "reply_len": payload.content.trim().chars().count(),
    }));
    if let Some(uid) = from_db_id(inquiry.author_id).map(|nz| nz.get()) {
        reply_entry = reply_entry.target_user_ref(uid);
    }
    if !saved.replayed {
        db::admin_audit::record(&state.pool, reply_entry).await;
    }

    if let Some(row) = saved.transcript {
        return Ok(Json(to_message_dto(row)).into_response());
    }
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({
        "discord_message_id": saved.discord_message_id.to_string(),
        "transcript_pending": true,
        "message": "Posted to Discord, but the transcript could not be confirmed. Do not resend."
    }))).into_response())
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
        from_db_id(closed.author_id).map(|nz| nz.get()),
        from_db_id(closed.thread_id).map(|nz| nz.get()),
        actor_id,
        closed
            .close_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Closed Ask a Mod inquiry via dashboard"),
    )
    .await;
    let mut close_entry = super::audit_log::staff_audit_entry(
        &staff,
        guild_id,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.ask_mod_closed",
        format!(
            "{} Ask a Mod inquiry #{}",
            if payload.resolved {
                "Resolved"
            } else {
                "Closed"
            },
            closed.id
        ),
    )
    .target(
        db::admin_audit::AuditTargetType::Inquiry,
        closed.id,
        format!("Inquiry #{}", closed.id),
    )
    .details(serde_json::json!({
        "inquiry_id": closed.id,
        "resolved": payload.resolved,
        "has_summary": closed.close_summary.as_deref().is_some_and(|s| !s.trim().is_empty()),
    }));
    if let Some(uid) = from_db_id(closed.author_id).map(|nz| nz.get()) {
        close_entry = close_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, close_entry).await;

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
        from_db_id(reopened.author_id).map(|nz| nz.get()),
        from_db_id(reopened.thread_id).map(|nz| nz.get()),
        actor_id,
        &format!("Reopened Ask a Mod #{} via dashboard", reopened.id),
    )
    .await;
    let mut reopen_entry = super::audit_log::staff_audit_entry(
        &staff,
        guild_id,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.ask_mod_reopened",
        format!("Reopened Ask a Mod inquiry #{}", reopened.id),
    )
    .target(
        db::admin_audit::AuditTargetType::Inquiry,
        reopened.id,
        format!("Inquiry #{}", reopened.id),
    )
    .details(serde_json::json!({ "inquiry_id": reopened.id }));
    if let Some(uid) = from_db_id(reopened.author_id).map(|nz| nz.get()) {
        reopen_entry = reopen_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, reopen_entry).await;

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
    let mut note_entry = super::audit_log::staff_audit_entry(
        &staff,
        guild_id,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.ask_mod_note_updated",
        format!("Updated internal note on Ask a Mod inquiry #{id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Inquiry,
        id,
        format!("Inquiry #{id}"),
    )
    .details(serde_json::json!({
        "inquiry_id": id,
        "has_note": payload.internal_note.as_deref().is_some_and(|s| !s.trim().is_empty()),
    }));
    if let Some(uid) = from_db_id(updated.author_id).map(|nz| nz.get()) {
        note_entry = note_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, note_entry).await;
    Ok(Json(enrich_inquiry(&state, guild_id, updated).await))
}

#[cfg(test)]
mod transcript_privacy_tests {
    use super::*;

    #[test]
    fn staff_response_hides_legacy_deleted_or_erased_message_fields() {
        for (author_id, deleted_at) in [(8, Some("2026-12-11".to_string())), (0, None)] {
            let row = AskModMessageRow {
                id: 1,
                inquiry_id: 2,
                guild_id: 3,
                discord_message_id: Some(4),
                author_id,
                author_name: "Hidden name".into(),
                is_staff: false,
                via_dashboard: false,
                content: "Hidden text".into(),
                attachments_json:
                    r#"[{"filename":"Hidden file","url":"https://example.invalid/Hidden"}]"#.into(),
                edited_at: None,
                deleted_at,
                created_at: "2026-12-01".into(),
            };
            let dto = to_message_dto(row);
            assert!(dto.attachments.is_empty());
            assert_eq!(dto.message.author_id, 0);
            let serialized = serde_json::to_string(&dto).unwrap();
            assert!(!serialized.contains("Hidden"));
        }
    }
}
