use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::all::Color;
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, UserId};
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, StaffSession};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::qa::{
    ForumReconcileSummary, QaForumSyncError, delete_forum_answer_message_in_guild,
    notify_author_answer_moderated, notify_author_question_moderated, post_qa_hub_panel,
    reconcile_all_forum_replies_once, sync_answer_forum_message, sync_answer_mod_alert,
    sync_question_and_answers_forum, sync_question_forum_post, sync_question_mod_alert,
};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::qa::{
    self, MOD_REASON_MAX_LEN, QaAnswerRow, QaCategoryRow, QaError, QaEscalationLogRow,
    QaPendingAnswerRow, QaPendingCounts, QaQuestionRow, QaSettingsRow, QaSettingsUpdate, QaTagRow,
    QuestionFilter,
};
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::flags::format_staff_actor;
use super::{
    ActionResultResponse, AllowedChannelKinds, batch_active_warning_counts,
    parse_optional_snowflake, validate_guild_channel_strict,
};

fn map_qa_error(err: QaError) -> ApiError {
    match err {
        QaError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        QaError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        QaError::Forbidden(msg) => ApiError::new(StatusCode::FORBIDDEN, msg),
        QaError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        QaError::RateLimited(msg) => ApiError::new(StatusCode::TOO_MANY_REQUESTS, msg),
        QaError::Database(msg) => super::internal_db_error("qa", msg),
    }
}

fn staff_actor_id(staff: &StaffSession) -> u64 {
    staff.user_id.parse::<u64>().unwrap_or(0)
}

struct AuthorModContext {
    display_name: String,
    in_guild: bool,
    timed_out_until: Option<String>,
    active_warnings: i64,
}

async fn resolve_member_display_name(state: &AppState, guild_id: u64, user_id: i64) -> String {
    let Some(uid) = from_db_id(user_id) else {
        return "Unknown".to_string();
    };
    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return member.display_name().to_string();
    }
    format!("User {}", uid.get())
}

fn resolve_author_mod_context_from_batch(
    handle: Option<&crate::state::DiscordHandle>,
    guild_id: u64,
    user_id: i64,
    warning_counts: &HashMap<u64, i64>,
    now_unix: i64,
) -> AuthorModContext {
    let Some(uid) = from_db_id(user_id) else {
        return AuthorModContext {
            display_name: "Unknown".to_string(),
            in_guild: false,
            timed_out_until: None,
            active_warnings: 0,
        };
    };
    let (display_name, in_guild, timed_out_until) = if let Some(h) = handle
        && let Some(guild) = h.cache.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        let timed_out = member
            .communication_disabled_until
            .filter(|ts| ts.unix_timestamp() > now_unix)
            .map(|ts| ts.to_rfc3339());
        (member.display_name().to_string(), true, timed_out)
    } else {
        (format!("User {}", uid.get()), false, None)
    };

    let active_warnings = warning_counts.get(&uid.get()).copied().unwrap_or(0);
    AuthorModContext {
        display_name,
        in_guild,
        timed_out_until,
        active_warnings,
    }
}

async fn resolve_author_mod_context(
    state: &AppState,
    guild_id: u64,
    user_id: i64,
) -> AuthorModContext {
    let handle = state.discord_handle().await;
    let uids: Vec<u64> = from_db_id(user_id).map(|nz| nz.get()).into_iter().collect();
    let warning_counts = batch_active_warning_counts(&state.pool, guild_id, &uids).await;
    resolve_author_mod_context_from_batch(
        handle.as_ref(),
        guild_id,
        user_id,
        &warning_counts,
        chrono::Utc::now().timestamp(),
    )
}

// ── DTOs ────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct StaffQuestionDto {
    #[serde(flatten)]
    pub question: QaQuestionRow,
    pub revision: String,
    pub author_name: String,
    pub author_in_guild: bool,
    pub author_timed_out_until: Option<String>,
    pub author_active_warnings: i64,
    pub tags: Vec<QaTagRow>,
}

#[derive(Debug, Serialize)]
pub struct StaffAnswerDto {
    #[serde(flatten)]
    pub answer: QaAnswerRow,
    pub author_name: String,
    pub author_in_guild: bool,
    pub author_timed_out_until: Option<String>,
    pub author_active_warnings: i64,
}

#[derive(Debug, Serialize)]
pub struct StaffPendingAnswerDto {
    #[serde(flatten)]
    pub answer: QaPendingAnswerRow,
    pub author_name: String,
}

#[derive(Debug, Serialize)]
pub struct QaPendingResponse {
    pub counts: QaPendingCounts,
    pub questions: Vec<StaffQuestionDto>,
    pub questions_total: i64,
    pub answers: Vec<StaffPendingAnswerDto>,
    pub answers_total: i64,
}

#[derive(Debug, Serialize)]
pub struct QaQuestionsListResponse {
    pub questions: Vec<StaffQuestionDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct QaQuestionDetailResponse {
    pub question: StaffQuestionDto,
    pub answers: Vec<StaffAnswerDto>,
    pub answers_total: i64,
    pub total_count: i64,
    pub limit: i64,
    pub offset: i64,
    pub has_more: bool,
    pub escalation_logs: Vec<QaEscalationLogRow>,
}

#[derive(Debug, Deserialize, Default)]
pub struct QaDetailQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct QaCategoriesResponse {
    pub categories: Vec<QaCategoryRow>,
}

#[derive(Debug, Serialize)]
pub struct QaTagsResponse {
    pub tags: Vec<QaTagRow>,
}

#[derive(Debug, Deserialize, Default)]
pub struct QaListQuery {
    pub status: Option<String>,
    pub category_id: Option<i64>,
    pub tag_id: Option<i64>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct QaPendingQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct ModerateQaRequest {
    pub status: String,
    pub reason: Option<String>,
    #[serde(default)]
    pub delete_discord_message: bool,
    #[serde(default)]
    pub expected_updated_at: Option<String>,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteQaAnswerRequest {
    pub reason: Option<String>,
    #[serde(default = "default_true")]
    pub delete_discord_message: bool,
}

impl Default for DeleteQaAnswerRequest {
    fn default() -> Self {
        Self {
            reason: None,
            delete_discord_message: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DeleteQaAnswerResponse {
    pub deleted: bool,
    pub answer_id: i64,
    pub question_id: i64,
    pub discord_message_deleted: bool,
}

#[derive(Debug, Deserialize)]
pub struct CloseQuestionRequest {
    pub reason: String,
    pub internal_note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateQuestionTagsRequest {
    pub tag_ids: Vec<i64>,
}

fn default_true() -> bool {
    true
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
pub struct CreateCategoryRequest {
    pub name: String,
    pub description: Option<String>,
    pub display_order: Option<i64>,
    #[serde(default)]
    pub forum_channel_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateCategoryRequest {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub description: Option<Option<String>>,
    pub display_order: Option<i64>,
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub forum_channel_id: Option<Option<String>>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTagRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateQaSettingsRequest {
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub public_web_enabled: bool,
    pub mod_alert_channel_id: Option<String>,
    pub helper_channel_id: Option<String>,
    pub helper_role_id: Option<String>,
    #[serde(default)]
    pub default_forum_channel_id: Option<String>,
    #[serde(default = "default_true")]
    pub forum_sync_enabled: bool,
    #[serde(default = "default_true")]
    pub forum_auto_archive_on_close: bool,
    pub escalation_enabled: bool,
    pub xp_awards_enabled: bool,
    pub xp_accepted_answer: i64,
    pub xp_highly_voted_question: i64,
    pub xp_highly_voted_answer: i64,
    pub highly_voted_question_threshold: i64,
    pub highly_voted_answer_threshold: i64,
    pub questions_per_day: i64,
    pub answers_per_day: i64,
}

#[derive(Debug, Deserialize)]
pub struct SetupQaPanelRequest {
    pub channel_id: String,
}

async fn resolve_public_non_mod_author(
    state: &AppState,
    guild_id: u64,
    user_id: i64,
    show_author_name: bool,
) -> (String, bool) {
    if !show_author_name {
        return ("Anonymous".to_string(), false);
    }
    let Some(uid) = from_db_id(user_id) else {
        return ("Community Member".to_string(), false);
    };
    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return (member.display_name().to_string(), true);
    }
    ("Community Member".to_string(), false)
}

fn redact_question_for_non_mod(q: &mut QaQuestionRow) {
    q.internal_close_note = None;
    q.moderation_reason = None;
    q.moderated_by = None;
    q.mod_alert_channel_id = None;
    q.mod_alert_message_id = None;
    if !q.show_author_name {
        q.author_id = 0;
    }
}

fn redact_answer_for_non_mod(a: &mut QaAnswerRow) {
    a.moderation_reason = None;
    a.moderated_by = None;
    a.mod_alert_channel_id = None;
    a.mod_alert_message_id = None;
    if !a.show_author_name {
        a.author_id = 0;
    }
}

async fn enrich_questions(
    state: &AppState,
    guild_id: u64,
    rows: Vec<QaQuestionRow>,
    can_moderate: bool,
) -> Result<Vec<StaffQuestionDto>, ApiError> {
    let qids: Vec<i64> = rows.iter().map(|q| q.id).collect();
    let mut tags_map: HashMap<i64, Vec<QaTagRow>> =
        qa::list_tags_for_questions(&state.pool, guild_id, &qids)
            .await
            .map_err(map_qa_error)?;

    let handle = state.discord_handle().await;
    let now_unix = chrono::Utc::now().timestamp();
    let warning_counts = if can_moderate {
        let author_uids: Vec<u64> = rows
            .iter()
            .filter_map(|q| from_db_id(q.author_id).map(|nz| nz.get()))
            .collect();
        batch_active_warning_counts(&state.pool, guild_id, &author_uids).await
    } else {
        HashMap::new()
    };

    let mut out = Vec::with_capacity(rows.len());
    for mut q in rows {
        let tags = tags_map.remove(&q.id).unwrap_or_default();
        if can_moderate {
            let author_ctx = resolve_author_mod_context_from_batch(
                handle.as_ref(),
                guild_id,
                q.author_id,
                &warning_counts,
                now_unix,
            );
            let revision = qa::question_revision_token(&q.title, &q.body, &q.updated_at);
            out.push(StaffQuestionDto {
                question: q,
                revision,
                author_name: author_ctx.display_name,
                author_in_guild: author_ctx.in_guild,
                author_timed_out_until: author_ctx.timed_out_until,
                author_active_warnings: author_ctx.active_warnings,
                tags,
            });
        } else {
            let (author_name, author_in_guild) =
                resolve_public_non_mod_author(state, guild_id, q.author_id, q.show_author_name)
                    .await;
            redact_question_for_non_mod(&mut q);
            let revision = qa::question_revision_token(&q.title, &q.body, &q.updated_at);
            out.push(StaffQuestionDto {
                question: q,
                revision,
                author_name,
                author_in_guild,
                author_timed_out_until: None,
                author_active_warnings: 0,
                tags,
            });
        }
    }
    Ok(out)
}

// ── Settings & Panel Action ─────────────────────────────────────────────────

pub async fn get_qa_settings(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<QaSettingsRow>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let row = qa::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    Ok(Json(row))
}

pub async fn update_qa_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateQaSettingsRequest>,
) -> Result<Json<QaSettingsRow>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let mod_alert_channel_id = parse_optional_snowflake(
        payload.mod_alert_channel_id.as_deref(),
        "mod_alert_channel_id",
    )?;
    let helper_channel_id =
        parse_optional_snowflake(payload.helper_channel_id.as_deref(), "helper_channel_id")?;
    let helper_role_id =
        parse_optional_snowflake(payload.helper_role_id.as_deref(), "helper_role_id")?;
    let default_forum_channel_id = parse_optional_snowflake(
        payload.default_forum_channel_id.as_deref(),
        "default_forum_channel_id",
    )?;

    let prev = qa::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    let prev_mod_alert = prev
        .mod_alert_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());
    let prev_helper = prev.helper_channel_id.and_then(from_db_id).map(|n| n.get());
    let prev_helper_role = prev.helper_role_id.and_then(from_db_id).map(|n| n.get());
    let prev_forum = prev
        .default_forum_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());

    if let Some(rid) = helper_role_id {
        if rid == guild_id {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Q&A helper role cannot be the @everyone role.",
            ));
        }
        if helper_role_id != prev_helper_role {
            super::config::validate_guild_role_strict(&state, guild_id, rid, "Q&A helper role")
                .await?;
        }
    }

    if let Some(cid) = mod_alert_channel_id
        && mod_alert_channel_id != prev_mod_alert
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Q&A moderation alert channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }
    if let Some(cid) = helper_channel_id
        && helper_channel_id != prev_helper
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Q&A helper channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }
    if let Some(cid) = default_forum_channel_id
        && default_forum_channel_id != prev_forum
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Default Q&A forum channel",
            AllowedChannelKinds::ForumOnly,
            false,
            false,
        )
        .await?;
    }

    let update = QaSettingsUpdate {
        enabled: payload.enabled,
        public_web_enabled: payload.public_web_enabled,
        mod_alert_channel_id,
        helper_channel_id,
        helper_role_id,
        default_forum_channel_id,
        forum_sync_enabled: payload.forum_sync_enabled,
        forum_auto_archive_on_close: payload.forum_auto_archive_on_close,
        escalation_enabled: payload.escalation_enabled,
        xp_awards_enabled: payload.xp_awards_enabled,
        xp_accepted_answer: payload.xp_accepted_answer,
        xp_highly_voted_question: payload.xp_highly_voted_question,
        xp_highly_voted_answer: payload.xp_highly_voted_answer,
        highly_voted_question_threshold: payload.highly_voted_question_threshold,
        highly_voted_answer_threshold: payload.highly_voted_answer_threshold,
        questions_per_day: payload.questions_per_day,
        answers_per_day: payload.answers_per_day,
    };

    let saved = qa::upsert_settings(&state.pool, guild_id, &update)
        .await
        .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_settings_updated",
        None,
        mod_alert_channel_id,
        staff_actor_id(&staff),
        "Updated Community Q&A settings via dashboard",
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_settings_updated",
            format!(
                "Updated Community Q&A settings (enabled={}, forum_sync={})",
                saved.enabled, saved.forum_sync_enabled
            ),
        )
        .target(AuditTargetType::Settings, "qa", "Q&A Settings")
        .details(serde_json::json!({
            "enabled": saved.enabled,
            "public_web_enabled": saved.public_web_enabled,
            "forum_sync_enabled": saved.forum_sync_enabled,
            "escalation_enabled": saved.escalation_enabled,
            "xp_awards_enabled": saved.xp_awards_enabled,
        })),
    )
    .await;

    Ok(Json(saved))
}

pub async fn action_setup_qa_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SetupQaPanelRequest>,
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

    let channel_label = if let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) {
        let cid = ChannelId::new(target_cid);
        let Some(ch) = guild.viewable_channels.get(&cid) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "That channel was not found or the bot cannot view it.",
            ));
        };
        if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "Channel #{} must be a text or announcement channel.",
                    ch.base.name
                ),
            ));
        }
        format!("#{}", ch.base.name)
    } else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel cache is temporarily unavailable. Please try again in a moment.",
        ));
    };

    post_qa_hub_panel(&handle.http, &state, guild_id, ChannelId::new(target_cid))
        .await
        .map_err(|err| {
            warn!(channel_id = target_cid, error = %err, "Failed to post Q&A Hub panel via API");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected posting to that channel. Check Send Messages permissions.",
            )
        })?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_panel_posted",
        None,
        Some(target_cid),
        staff_actor_id(&staff),
        &format!("Posted Q&A Hub panel in {channel_label} via dashboard"),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_panel_posted",
            format!("Posted Q&A Hub panel in {channel_label}"),
        )
        .target(
            AuditTargetType::Channel,
            target_cid.to_string(),
            &channel_label,
        )
        .details(serde_json::json!({ "channel_id": target_cid.to_string() })),
    )
    .await;

    info!(by = %staff.username, channel_id = target_cid, "Posted Q&A Hub panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the permanent Q&A Hub panel in {channel_label}."),
    }))
}

// ── Moderation Queue & Questions / Answers ──────────────────────────────────

pub async fn get_qa_pending(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<QaPendingQuery>,
) -> Result<Json<QaPendingResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);

    let counts = qa::count_pending_items(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    let (raw_questions, questions_total) = qa::list_questions(
        &state.pool,
        guild_id,
        &QuestionFilter {
            status: Some("pending"),
            limit,
            offset,
            ..Default::default()
        },
    )
    .await
    .map_err(map_qa_error)?;
    let questions = enrich_questions(&state, guild_id, raw_questions, true).await?;

    let (raw_answers, answers_total) =
        qa::list_pending_answers(&state.pool, guild_id, limit, offset)
            .await
            .map_err(map_qa_error)?;
    let mut answers = Vec::with_capacity(raw_answers.len());
    for a in raw_answers {
        let author_name = resolve_member_display_name(&state, guild_id, a.author_id).await;
        answers.push(StaffPendingAnswerDto {
            answer: a,
            author_name,
        });
    }

    Ok(Json(QaPendingResponse {
        counts,
        questions,
        questions_total,
        answers,
        answers_total,
    }))
}

pub async fn list_qa_questions(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<QaListQuery>,
) -> Result<Json<QaQuestionsListResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let can_mod = staff.capabilities.can_moderate();
    let limit = query.limit.unwrap_or(30).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if !can_mod && status.is_some_and(|s| s != "approved" && s != "closed") {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Moderator permissions are required to view pending or rejected Q&A questions.",
        ));
    }

    let (rows, total) = if let Some(q) = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        qa::search_questions_filtered(
            &state.pool,
            guild_id,
            q,
            status,
            query.category_id,
            query.tag_id,
            !can_mod,
            limit,
            offset,
        )
        .await
        .map_err(map_qa_error)?
    } else {
        qa::list_questions(
            &state.pool,
            guild_id,
            &QuestionFilter {
                status,
                category_id: query.category_id,
                tag_id: query.tag_id,
                author_id: None,
                approved_or_closed_only: !can_mod,
                enabled_categories_only: false,
                limit,
                offset,
            },
        )
        .await
        .map_err(map_qa_error)?
    };

    let questions = enrich_questions(&state, guild_id, rows, can_mod).await?;
    Ok(Json(QaQuestionsListResponse {
        questions,
        total,
        limit,
        offset,
    }))
}

pub async fn get_qa_question_detail(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Query(query): Query<QaDetailQuery>,
) -> Result<Json<QaQuestionDetailResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let can_mod = staff.capabilities.can_moderate();
    let row = qa::get_question(&state.pool, guild_id, question_id)
        .await
        .map_err(map_qa_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Question not found."))?;

    if !can_mod && row.status != "approved" && row.status != "closed" {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Moderator permissions are required to view pending or rejected Q&A questions.",
        ));
    }

    let mut enriched = enrich_questions(&state, guild_id, vec![row], can_mod).await?;
    let question = enriched
        .pop()
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Question not found."))?;

    let limit = query.limit.unwrap_or(100).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (raw_answers, answers_total) =
        qa::list_answers(&state.pool, guild_id, question_id, !can_mod, limit, offset)
            .await
            .map_err(map_qa_error)?;
    let handle = state.discord_handle().await;
    let now_unix = chrono::Utc::now().timestamp();
    let answer_warning_counts = if can_mod {
        let author_uids: Vec<u64> = raw_answers
            .iter()
            .filter_map(|a| from_db_id(a.author_id).map(|nz| nz.get()))
            .collect();
        batch_active_warning_counts(&state.pool, guild_id, &author_uids).await
    } else {
        HashMap::new()
    };
    let mut answers = Vec::with_capacity(raw_answers.len());
    for mut a in raw_answers {
        if can_mod {
            let author_ctx = resolve_author_mod_context_from_batch(
                handle.as_ref(),
                guild_id,
                a.author_id,
                &answer_warning_counts,
                now_unix,
            );
            answers.push(StaffAnswerDto {
                answer: a,
                author_name: author_ctx.display_name,
                author_in_guild: author_ctx.in_guild,
                author_timed_out_until: author_ctx.timed_out_until,
                author_active_warnings: author_ctx.active_warnings,
            });
        } else {
            let (author_name, author_in_guild) =
                resolve_public_non_mod_author(&state, guild_id, a.author_id, a.show_author_name)
                    .await;
            redact_answer_for_non_mod(&mut a);
            answers.push(StaffAnswerDto {
                answer: a,
                author_name,
                author_in_guild,
                author_timed_out_until: None,
                author_active_warnings: 0,
            });
        }
    }

    let escalation_logs = if can_mod {
        qa::list_escalation_logs(&state.pool, guild_id, question_id)
            .await
            .map_err(map_qa_error)?
    } else {
        vec![]
    };

    let has_more = offset.saturating_add(answers.len() as i64) < answers_total;
    Ok(Json(QaQuestionDetailResponse {
        question,
        answers,
        answers_total,
        total_count: answers_total,
        limit,
        offset,
        has_more,
        escalation_logs,
    }))
}

pub async fn moderate_qa_question(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Json(payload): Json<ModerateQaRequest>,
) -> Result<Json<StaffQuestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);
    let updated = qa::moderate_question_checked(
        &state.pool,
        guild_id,
        question_id,
        actor_id,
        payload.status.trim(),
        payload.reason.as_deref(),
        payload.expected_updated_at.as_deref(),
        payload.expected_revision.as_deref(),
    )
    .await
    .map_err(map_qa_error)?;

    let action = if updated.status == "approved" {
        "qa_approve_question"
    } else {
        "qa_reject_question"
    };
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        action,
        from_db_id(updated.author_id).map(|nz| nz.get()),
        None,
        actor_id,
        &format!(
            "{} Q&A question #{question_id}{}",
            updated.status,
            payload
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        ),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        if updated.status == "approved" {
            "community.qa_question_approved"
        } else {
            "community.qa_question_rejected"
        },
        format!("Marked Q&A question #{question_id} as {}", updated.status),
    )
    .target(
        AuditTargetType::Question,
        question_id.to_string(),
        format!("Question #{question_id}"),
    )
    .details(serde_json::json!({
        "question_id": question_id,
        "status": updated.status,
        "reason": payload.reason.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    }));
    if let Some(author_uid) = from_db_id(updated.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let tags = qa::list_tags_for_question(&state.pool, guild_id, question_id)
        .await
        .unwrap_or_default();

    let mut final_question = updated;
    if let Some(handle) = state.discord_handle().await {
        let mod_label = format!("{} (Dashboard)", staff.display_name);
        sync_question_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &final_question,
            &tags,
            &mod_label,
        )
        .await;
        if final_question.status == "approved" || final_question.forum_thread_id.is_some() {
            let _ = sync_question_forum_post(
                &handle.http,
                Some(&handle.cache),
                &state.pool,
                guild_id,
                final_question.id,
            )
            .await;
            if let Ok(Some(refreshed)) =
                qa::get_question(&state.pool, guild_id, final_question.id).await
            {
                final_question = refreshed;
            }
        }
        notify_author_question_moderated(
            &handle.http,
            &final_question,
            &final_question.status,
            payload.reason.as_deref(),
        )
        .await;
    }

    let author_ctx = resolve_author_mod_context(&state, guild_id, final_question.author_id).await;
    let revision = qa::question_revision_token(
        &final_question.title,
        &final_question.body,
        &final_question.updated_at,
    );
    Ok(Json(StaffQuestionDto {
        question: final_question,
        revision,
        author_name: author_ctx.display_name,
        author_in_guild: author_ctx.in_guild,
        author_timed_out_until: author_ctx.timed_out_until,
        author_active_warnings: author_ctx.active_warnings,
        tags,
    }))
}

pub async fn close_qa_question(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Json(payload): Json<CloseQuestionRequest>,
) -> Result<Json<StaffQuestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);
    let updated = qa::close_question(
        &state.pool,
        guild_id,
        question_id,
        actor_id,
        &payload.reason,
        payload.internal_note.as_deref(),
    )
    .await
    .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_close_question",
        from_db_id(updated.author_id).map(|nz| nz.get()),
        None,
        actor_id,
        &format!(
            "Closed Q&A question #{question_id}: {}",
            payload.reason.trim()
        ),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        "community.qa_question_closed",
        format!("Closed Q&A question #{question_id}"),
    )
    .target(
        AuditTargetType::Question,
        question_id.to_string(),
        format!("Question #{question_id}"),
    )
    .details(serde_json::json!({
        "question_id": question_id,
        "reason": payload.reason.trim(),
        "has_internal_note": payload.internal_note.as_deref().is_some_and(|s| !s.trim().is_empty()),
    }));
    if let Some(author_uid) = from_db_id(updated.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let tags = qa::list_tags_for_question(&state.pool, guild_id, question_id)
        .await
        .unwrap_or_default();

    if let Some(handle) = state.discord_handle().await {
        let mod_label = format!("{} (Dashboard)", staff.display_name);
        sync_question_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &updated,
            &tags,
            &mod_label,
        )
        .await;
        let _ = sync_question_and_answers_forum(
            &handle.http,
            Some(&handle.cache),
            &state.pool,
            guild_id,
            updated.id,
        )
        .await;
        notify_author_question_moderated(
            &handle.http,
            &updated,
            "closed",
            Some(payload.reason.trim()),
        )
        .await;
    }

    let author_ctx = resolve_author_mod_context(&state, guild_id, updated.author_id).await;
    let revision = qa::question_revision_token(&updated.title, &updated.body, &updated.updated_at);
    Ok(Json(StaffQuestionDto {
        question: updated,
        revision,
        author_name: author_ctx.display_name,
        author_in_guild: author_ctx.in_guild,
        author_timed_out_until: author_ctx.timed_out_until,
        author_active_warnings: author_ctx.active_warnings,
        tags,
    }))
}

pub async fn update_qa_question_tags(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Json(payload): Json<UpdateQuestionTagsRequest>,
) -> Result<Json<QaTagsResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let tags = qa::set_question_tags(&state.pool, guild_id, question_id, &payload.tag_ids)
        .await
        .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_update_tags",
        None,
        None,
        staff_actor_id(&staff),
        &format!(
            "Updated tags on Q&A question #{question_id} ({} tags)",
            tags.len()
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_question_tags_updated",
            format!(
                "Updated tags on Q&A question #{question_id} ({} tags)",
                tags.len()
            ),
        )
        .target(
            AuditTargetType::Question,
            question_id.to_string(),
            format!("Question #{question_id}"),
        )
        .details(serde_json::json!({
            "question_id": question_id,
            "tag_count": tags.len(),
        })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let _ = sync_question_forum_post(
            &handle.http,
            Some(&handle.cache),
            &state.pool,
            guild_id,
            question_id,
        )
        .await;
    }

    Ok(Json(QaTagsResponse { tags }))
}

pub async fn sync_qa_question_forum(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
) -> Result<Json<StaffQuestionDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let existing = qa::get_question(&state.pool, guild_id, question_id)
        .await
        .map_err(map_qa_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Question not found."))?;
    if existing.status != "approved" && existing.status != "closed" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Only approved or closed questions can be synced to a Discord Forum.",
        ));
    }

    let thread_id = sync_question_and_answers_forum(
        &handle.http,
        Some(&handle.cache),
        &state.pool,
        guild_id,
        question_id,
    )
    .await
    .map_err(|err| match err {
        QaForumSyncError::NotConfigured => ApiError::new(
            StatusCode::BAD_REQUEST,
            "No Q&A Forum channel is configured (or Forum sync is disabled). Configure a Forum channel in Q&A Settings or on this Category first.",
        ),
        QaForumSyncError::QuestionNotFound => {
            ApiError::new(StatusCode::NOT_FOUND, "Question not found.")
        }
        QaForumSyncError::NotPublishable => ApiError::new(
            StatusCode::CONFLICT,
            "Only approved or closed questions can be synced to a Discord Forum.",
        ),
        QaForumSyncError::Discord(detail) => {
            warn!(question_id, error = %detail, "Discord rejected Q&A Forum sync");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected syncing this Q&A Forum post. Check Forum channel permissions.",
            )
        }
        QaForumSyncError::Database(detail) => {
            super::internal_db_error("sync_qa_question_forum", detail)
        }
    })?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_forum_sync",
        None,
        Some(thread_id),
        staff_actor_id(&staff),
        &format!("Synced Q&A question #{question_id} to Discord Forum thread {thread_id}"),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_forum_synced",
            format!("Synced Q&A question #{question_id} to Forum thread {thread_id}"),
        )
        .target(
            AuditTargetType::Question,
            question_id.to_string(),
            format!("Question #{question_id}"),
        )
        .details(serde_json::json!({
            "question_id": question_id,
            "thread_id": thread_id.to_string(),
        })),
    )
    .await;

    let refreshed = qa::get_question(&state.pool, guild_id, question_id)
        .await
        .map_err(map_qa_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Question not found."))?;
    let tags = qa::list_tags_for_question(&state.pool, guild_id, question_id)
        .await
        .unwrap_or_default();
    let author_ctx = resolve_author_mod_context(&state, guild_id, refreshed.author_id).await;
    let revision =
        qa::question_revision_token(&refreshed.title, &refreshed.body, &refreshed.updated_at);
    Ok(Json(StaffQuestionDto {
        question: refreshed,
        revision,
        author_name: author_ctx.display_name,
        author_in_guild: author_ctx.in_guild,
        author_timed_out_until: author_ctx.timed_out_until,
        author_active_warnings: author_ctx.active_warnings,
        tags,
    }))
}

pub async fn sync_all_qa_forum_replies(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<ForumReconcileSummary>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let cfg = qa::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    if !cfg.enabled || !cfg.forum_sync_enabled {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Forum sync is currently disabled in Q&A Settings.",
        ));
    }

    let summary = reconcile_all_forum_replies_once(
        &handle.http,
        &handle.cache,
        &state,
        guild_id,
        "dashboard_manual",
        true,
    )
    .await;

    if summary.threads_updated > 0 {
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id,
            "qa_forum_reconcile",
            None,
            None,
            staff_actor_id(&staff),
            &format!(
                "Synced Q&A Forum replies across {} thread(s): +{} added, {} edited, {} removed",
                summary.threads_checked,
                summary.replies_added,
                summary.replies_updated,
                summary.replies_deleted
            ),
        )
        .await;
    }
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_forum_reconciled",
            format!(
                "Reconciled Q&A Forum replies across {} thread(s) ({} updated)",
                summary.threads_checked, summary.threads_updated
            ),
        )
        .target(
            AuditTargetType::Guild,
            guild_id.to_string(),
            "Q&A Forum Sync",
        )
        .details(serde_json::json!({
            "threads_checked": summary.threads_checked,
            "threads_updated": summary.threads_updated,
            "replies_added": summary.replies_added,
            "replies_updated": summary.replies_updated,
            "replies_deleted": summary.replies_deleted,
        })),
    )
    .await;

    Ok(Json(summary))
}

pub async fn moderate_qa_answer(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(answer_id): Path<i64>,
    Json(payload): Json<ModerateQaRequest>,
) -> Result<Json<StaffAnswerDto>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);
    let updated = qa::moderate_answer(
        &state.pool,
        guild_id,
        answer_id,
        actor_id,
        payload.status.trim(),
        payload.reason.as_deref(),
    )
    .await
    .map_err(map_qa_error)?;

    let action = if updated.status == "approved" {
        "qa_approve_answer"
    } else {
        "qa_reject_answer"
    };
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        action,
        from_db_id(updated.author_id).map(|nz| nz.get()),
        None,
        actor_id,
        &format!(
            "{} Q&A answer #{answer_id} on question #{}{}",
            updated.status,
            updated.question_id,
            payload
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        ),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        if updated.status == "approved" {
            "community.qa_answer_approved"
        } else {
            "community.qa_answer_rejected"
        },
        format!(
            "Marked Q&A answer #{answer_id} on question #{} as {}",
            updated.question_id, updated.status
        ),
    )
    .target(
        AuditTargetType::Answer,
        answer_id.to_string(),
        format!("Answer #{answer_id}"),
    )
    .details(serde_json::json!({
        "answer_id": answer_id,
        "question_id": updated.question_id,
        "status": updated.status,
        "reason": payload.reason.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    }));
    if let Some(author_uid) = from_db_id(updated.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let mut final_answer = updated;
    if let Some(handle) = state.discord_handle().await
        && let Ok(Some(mut parent_q)) =
            qa::get_question(&state.pool, guild_id, final_answer.question_id).await
    {
        let mod_label = format!("{} (Dashboard)", staff.display_name);
        sync_answer_mod_alert(
            &handle.http,
            Some(&handle.cache),
            guild_id,
            &parent_q,
            &final_answer,
            &mod_label,
        )
        .await;
        if final_answer.status == "approved" {
            let _ = sync_answer_forum_message(
                &handle.http,
                Some(&handle.cache),
                &state.pool,
                guild_id,
                final_answer.id,
            )
            .await;
            if let Ok(Some(refreshed_a)) =
                qa::get_answer(&state.pool, guild_id, final_answer.id).await
            {
                final_answer = refreshed_a;
            }
        } else if final_answer.status == "rejected"
            && payload.delete_discord_message
            && let (Some(tid_nz), Some(mid_nz)) = (
                parent_q.forum_thread_id.and_then(from_db_id),
                final_answer.forum_message_id.and_then(from_db_id),
            )
        {
            let delete_reason = payload
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| normalize_reason(r, 300))
                .unwrap_or_else(|| "Hidden/rejected by staff via Q&A Dashboard".to_string());
            let keep_locked_archived = parent_q.status == "closed" || parent_q.status == "rejected";
            if delete_forum_answer_message_in_guild(
                &handle.http,
                Some(&handle.cache),
                guild_id,
                tid_nz.get(),
                mid_nz.get(),
                &delete_reason,
                keep_locked_archived,
            )
            .await
            {
                let _ =
                    qa::clear_answer_forum_message(&state.pool, guild_id, final_answer.id).await;
                final_answer.forum_message_id = None;
            }
        }
        let _ = sync_question_forum_post(
            &handle.http,
            Some(&handle.cache),
            &state.pool,
            guild_id,
            parent_q.id,
        )
        .await;
        if let Ok(Some(refreshed_q)) = qa::get_question(&state.pool, guild_id, parent_q.id).await {
            parent_q = refreshed_q;
        }
        notify_author_answer_moderated(
            &handle.http,
            &parent_q,
            &final_answer,
            &final_answer.status,
            payload.reason.as_deref(),
        )
        .await;
    }

    let author_ctx = resolve_author_mod_context(&state, guild_id, final_answer.author_id).await;
    Ok(Json(StaffAnswerDto {
        answer: final_answer,
        author_name: author_ctx.display_name,
        author_in_guild: author_ctx.in_guild,
        author_timed_out_until: author_ctx.timed_out_until,
        author_active_warnings: author_ctx.active_warnings,
    }))
}

pub async fn delete_qa_answer(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(answer_id): Path<i64>,
    body: Bytes,
) -> Result<Json<DeleteQaAnswerResponse>, ApiError> {
    let payload: DeleteQaAnswerRequest = if body.is_empty() {
        DeleteQaAnswerRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let clean_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref r) = clean_reason
        && r.chars().count() > MOD_REASON_MAX_LEN
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Reason must be at most {MOD_REASON_MAX_LEN} characters."),
        ));
    }

    let guild_id = staff.require_guild_id()?;
    let actor_id = staff_actor_id(&staff);

    // Look up the answer and parent question BEFORE deleting the DB row (`QA-04`) so an archived-thread
    // or Discord permission failure never orphans an abusive message in Discord with no UI retry path.
    let existing = qa::get_answer(&state.pool, guild_id, answer_id)
        .await
        .map_err(map_qa_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Answer not found."))?;

    let parent_q = qa::get_question(&state.pool, guild_id, existing.question_id)
        .await
        .ok()
        .flatten();

    let handle = state.discord_handle().await;
    let mut discord_message_deleted = false;
    if payload.delete_discord_message
        && let (Some(tid_nz), Some(mid_nz)) = (
            parent_q
                .as_ref()
                .and_then(|q| q.forum_thread_id)
                .and_then(from_db_id),
            existing.forum_message_id.and_then(from_db_id),
        )
    {
        if let Some(ref handle) = handle {
            let audit_reason = clean_reason
                .as_deref()
                .map(|r| normalize_reason(r, 300))
                .unwrap_or_else(|| "Deleted by staff via Q&A Dashboard".to_string());
            let keep_locked_archived = parent_q
                .as_ref()
                .is_some_and(|q| q.status == "closed" || q.status == "rejected");
            discord_message_deleted = delete_forum_answer_message_in_guild(
                &handle.http,
                Some(&handle.cache),
                guild_id,
                tid_nz.get(),
                mid_nz.get(),
                &audit_reason,
                keep_locked_archived,
            )
            .await;
            if !discord_message_deleted {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Failed to delete the response message from Discord (it may still be visible in the Forum thread). The database record was kept so you can retry deletion or uncheck 'Also delete from Discord'.",
                ));
            }
        } else if state.config.discord_bot_token.is_some() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Discord bot is currently offline; reconnect the bot before deleting the Discord Forum message, or uncheck 'Also delete from Discord' to remove the database record only.",
            ));
        }
    }

    let deleted = qa::delete_answer(&state.pool, guild_id, answer_id)
        .await
        .map_err(map_qa_error)?;

    if let Some(handle) = handle {
        let _ = sync_question_forum_post(
            &handle.http,
            Some(&handle.cache),
            &state.pool,
            guild_id,
            deleted.question_id,
        )
        .await;

        let source_label = if deleted.source == "forum" {
            "Forum Reply"
        } else {
            "Official Answer"
        };
        let discord_status = if deleted.forum_message_id.is_none() {
            "No Forum message"
        } else if !payload.delete_discord_message {
            "Kept in Discord"
        } else if discord_message_deleted {
            "Deleted from Forum"
        } else {
            "Failed to delete from Forum"
        };
        let author_display = from_db_id(deleted.author_id)
            .map(|uid| format!("<@{}>", uid.get()))
            .unwrap_or_else(|| "Former member (anonymized)".to_string());
        let mut log_card = ModLogCard::new(
            format!("🗑️ Q&A Response Deleted (#{} · Dashboard)", deleted.id),
            Color::RED,
        )
        .field("Author", author_display)
        .field("Question", format!("#{}", deleted.question_id))
        .field("Source", source_label)
        .field("Discord Message", discord_status)
        .field(
            "Moderator",
            format_staff_actor(&staff.display_name, actor_id),
        );
        if let Some(ref r) = clean_reason {
            log_card = log_card.block("Reason", r);
        }
        log_card = log_card.block("Deleted Response", truncate_chars(&deleted.body, 400));
        send_mod_log_v2(&handle.http, &state, GuildId::new(guild_id), log_card).await;
    }

    let snippet = truncate_chars(&deleted.body, 220);
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_delete_answer",
        from_db_id(deleted.author_id).map(|nz| nz.get()),
        parent_q
            .as_ref()
            .and_then(|q| q.forum_thread_id)
            .and_then(from_db_id)
            .map(|nz| nz.get()),
        actor_id,
        &format!(
            "Deleted Q&A response #{} on question #{}{}: {}",
            deleted.id,
            deleted.question_id,
            clean_reason
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default(),
            snippet
        ),
    )
    .await;
    let mut audit = staff_audit_entry(
        &staff,
        guild_id,
        AuditCategory::Community,
        "community.qa_answer_deleted",
        format!(
            "Deleted Q&A answer #{} on question #{}",
            deleted.id, deleted.question_id
        ),
    )
    .target(
        AuditTargetType::Answer,
        deleted.id.to_string(),
        format!("Answer #{}", deleted.id),
    )
    .details(serde_json::json!({
        "answer_id": deleted.id,
        "question_id": deleted.question_id,
        "source": deleted.source,
        "discord_message_deleted": discord_message_deleted,
        "reason": clean_reason,
    }));
    if let Some(author_uid) = from_db_id(deleted.author_id) {
        audit = audit.target_user_ref(author_uid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    info!(
        guild_id,
        question_id = deleted.question_id,
        answer_id = deleted.id,
        discord_message_deleted,
        by = %staff.username,
        "Deleted Q&A response via dashboard"
    );

    Ok(Json(DeleteQaAnswerResponse {
        deleted: true,
        answer_id: deleted.id,
        question_id: deleted.question_id,
        discord_message_deleted,
    }))
}

// ── Categories & Tags CRUD ──────────────────────────────────────────────────

pub async fn list_qa_categories(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<QaCategoriesResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let categories = qa::list_categories(&state.pool, guild_id, false)
        .await
        .map_err(map_qa_error)?;
    Ok(Json(QaCategoriesResponse { categories }))
}

pub async fn create_qa_category(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateCategoryRequest>,
) -> Result<(StatusCode, Json<QaCategoryRow>), ApiError> {
    let guild_id = staff.require_guild_id()?;
    let forum_channel_id =
        parse_optional_snowflake(payload.forum_channel_id.as_deref(), "forum_channel_id")?;
    if let Some(cid) = forum_channel_id {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Category forum channel",
            AllowedChannelKinds::ForumOnly,
            false,
            false,
        )
        .await?;
    }
    let created = qa::create_category(
        &state.pool,
        guild_id,
        &payload.name,
        payload.description.as_deref(),
        payload.display_order.unwrap_or(0),
        forum_channel_id,
        staff_actor_id(&staff),
    )
    .await
    .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_category_created",
        None,
        None,
        staff_actor_id(&staff),
        &format!("Created Q&A category `{}`", created.name),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_category_created",
            format!("Created Q&A category `{}`", created.name),
        )
        .target(
            AuditTargetType::Settings,
            created.id.to_string(),
            &created.name,
        )
        .details(serde_json::json!({
            "category_id": created.id,
            "forum_channel_id": forum_channel_id.map(|c| c.to_string()),
        })),
    )
    .await;

    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn update_qa_category(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
    Json(payload): Json<UpdateCategoryRequest>,
) -> Result<Json<QaCategoryRow>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let desc_ref = payload.description.as_ref().map(|inner| inner.as_deref());
    let forum_channel_patch = match &payload.forum_channel_id {
        None => None,
        Some(inner) => Some(parse_optional_snowflake(
            inner.as_deref(),
            "forum_channel_id",
        )?),
    };
    if let Some(Some(cid)) = forum_channel_patch {
        let prev_cid = qa::get_category(&state.pool, guild_id, category_id)
            .await
            .map_err(map_qa_error)?
            .and_then(|c| c.forum_channel_id)
            .and_then(from_db_id)
            .map(|n| n.get());
        if prev_cid != Some(cid) {
            validate_guild_channel_strict(
                &state,
                guild_id,
                cid,
                "Category forum channel",
                AllowedChannelKinds::ForumOnly,
                false,
                false,
            )
            .await?;
        }
    }
    let updated = qa::update_category(
        &state.pool,
        guild_id,
        category_id,
        payload.name.as_deref(),
        desc_ref,
        payload.display_order,
        payload.enabled,
        forum_channel_patch,
    )
    .await
    .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_category_updated",
        None,
        None,
        staff_actor_id(&staff),
        &format!("Updated Q&A category #{category_id} (`{}`)", updated.name),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_category_updated",
            format!("Updated Q&A category #{category_id} (`{}`)", updated.name),
        )
        .target(
            AuditTargetType::Settings,
            category_id.to_string(),
            &updated.name,
        )
        .details(serde_json::json!({
            "category_id": category_id,
            "enabled": updated.enabled,
        })),
    )
    .await;

    Ok(Json(updated))
}

pub async fn delete_qa_category(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(category_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let guild_id = staff.require_guild_id()?;
    qa::delete_category(&state.pool, guild_id, category_id)
        .await
        .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_category_deleted",
        None,
        None,
        staff_actor_id(&staff),
        &format!("Deleted Q&A category #{category_id}"),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_category_deleted",
            format!("Deleted Q&A category #{category_id}"),
        )
        .target(
            AuditTargetType::Settings,
            category_id.to_string(),
            format!("Q&A Category #{category_id}"),
        )
        .details(serde_json::json!({ "category_id": category_id })),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_qa_tags(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<QaTagsResponse>, ApiError> {
    let guild_id = staff.require_guild_id()?;
    let tags = qa::list_tags(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    Ok(Json(QaTagsResponse { tags }))
}

pub async fn create_qa_tag(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateTagRequest>,
) -> Result<(StatusCode, Json<QaTagRow>), ApiError> {
    let guild_id = staff.require_guild_id()?;
    let created = qa::create_tag(&state.pool, guild_id, &payload.name)
        .await
        .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_tag_created",
        None,
        None,
        staff_actor_id(&staff),
        &format!("Created Q&A tag `{}`", created.name),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_tag_created",
            format!("Created Q&A tag `{}`", created.name),
        )
        .target(
            AuditTargetType::Settings,
            created.id.to_string(),
            &created.name,
        )
        .details(serde_json::json!({ "tag_id": created.id })),
    )
    .await;

    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn delete_qa_tag(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(tag_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let guild_id = staff.require_guild_id()?;
    qa::delete_tag(&state.pool, guild_id, tag_id)
        .await
        .map_err(map_qa_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "qa_tag_deleted",
        None,
        None,
        staff_actor_id(&staff),
        &format!("Deleted Q&A tag #{tag_id}"),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            guild_id,
            AuditCategory::Community,
            "community.qa_tag_deleted",
            format!("Deleted Q&A tag #{tag_id}"),
        )
        .target(
            AuditTargetType::Settings,
            tag_id.to_string(),
            format!("Q&A Tag #{tag_id}"),
        )
        .details(serde_json::json!({ "tag_id": tag_id })),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}
