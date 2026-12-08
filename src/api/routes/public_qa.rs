use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serenity::model::id::GuildId;

use crate::api::auth::{ApiError, OptionalPublicQaActor, PublicQaActor, RequiredGuild};
use crate::api::{OptionalConnectInfo, extract_client_rate_limit_key};
use crate::bot::qa::{
    notify_author_answer_accepted, post_answer_mod_alert, post_question_mod_alert,
    refresh_pending_question_mod_alert, resolve_public_author_label,
    sync_answer_forum_message_debounced, sync_question_and_answers_forum, sync_question_forum_post,
    sync_question_forum_post_debounced,
};
use crate::db::qa::{
    self, PublicQuestionSort, QaAnswerRow, QaCategoryRow, QaError, QaQuestionRow, QaSettingsRow,
    QaTagRow, QuestionFilter, VoteTarget,
};
use crate::state::AppState;

fn map_qa_error(err: QaError) -> ApiError {
    match err {
        QaError::Validation(msg) => ApiError::with_code(StatusCode::BAD_REQUEST, "validation", msg),
        QaError::NotFound(msg) => ApiError::with_code(StatusCode::NOT_FOUND, "not_found", msg),
        QaError::Forbidden(msg) => ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", msg),
        QaError::Conflict(msg) => ApiError::with_code(StatusCode::CONFLICT, "conflict", msg),
        QaError::RateLimited(msg) => {
            ApiError::with_code(StatusCode::TOO_MANY_REQUESTS, "rate_limited", msg)
        }
        QaError::Database(msg) => super::internal_db_error("public_qa", msg),
    }
}

fn require_actor_guild_id(actor: &PublicQaActor) -> Result<u64, ApiError> {
    actor.guild_id.ok_or_else(|| {
        ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "guild_required",
            "No Discord server is selected or configured for this request.",
        )
    })
}

async fn require_public_qa_enabled(
    state: &AppState,
    guild_id: u64,
) -> Result<QaSettingsRow, ApiError> {
    let cfg = qa::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;
    if !cfg.enabled || !cfg.public_web_enabled {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "public_qa_disabled",
            "The Public Q&A API is currently disabled.",
        ));
    }
    Ok(cfg)
}

async fn require_active_qa_member(
    state: &AppState,
    guild_id: u64,
    actor: &PublicQaActor,
) -> Result<u64, ApiError> {
    let uid = require_active_member(actor)?;
    if state
        .is_privacy_restricted(guild_id, uid, "qa_participation")
        .await
    {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "privacy_restricted",
            "You have an active privacy opt-out for Q&A participation. Lift it via /privacy opt-in or Privacy Settings to participate.",
        ));
    }
    Ok(uid)
}

fn require_active_member(actor: &PublicQaActor) -> Result<u64, ApiError> {
    if actor.user_id == 0 {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "member_identity_required",
            "A real Discord user identity is required to submit or vote on Q&A content.",
        ));
    }
    if !actor.is_guild_member {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "guild_membership_required",
            "You must be a current member of the Discord server to perform this action.",
        ));
    }
    Ok(actor.user_id)
}

const PUBLIC_QA_VIEW_DEBOUNCE_SECS: u64 = 60;

fn should_increment_public_view(
    state: &AppState,
    guild_id: u64,
    question_id: i64,
    viewer_id: Option<u64>,
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
) -> bool {
    let now = Instant::now();
    let window = Duration::from_secs(PUBLIC_QA_VIEW_DEBOUNCE_SECS);

    let viewer_key = if let Some(uid) = viewer_id {
        format!("u:{uid}")
    } else {
        // Key anonymous hits using TRUSTED_PROXY_IPS-verified client IP (never trust raw XFF
        // from untrusted peers, preventing header-spoofing view inflation / DB write amplification).
        let ip_bucket = extract_client_rate_limit_key(headers, peer_addr, &state.config);
        format!("a:{ip_bucket}")
    };

    state.try_record_public_qa_view(guild_id, question_id, viewer_key, now, window)
}

fn with_public_cache_headers<T: Serialize>(body: T, cacheable: bool) -> Response {
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Cookie, Authorization, X-WLM-Guild-Id, X-WLM-User-Id"),
    );
    if cacheable {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=30"),
        );
    } else {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    resp
}

// ── Privacy-Safe Public DTOs ────────────────────────────────────────────────
// NOTE: Public DTOs intentionally OMIT raw `author_id`, `moderated_by`,
// `internal_close_note`, `mod_alert_*`, and any non-approved content.

#[derive(Debug, Clone, Serialize)]
pub struct PublicQaCategoryDto {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub display_order: i64,
    pub approved_question_count: i64,
}

impl From<QaCategoryRow> for PublicQaCategoryDto {
    fn from(c: QaCategoryRow) -> Self {
        Self {
            id: c.id,
            name: c.name,
            slug: c.slug,
            description: c.description,
            display_order: c.display_order,
            approved_question_count: c.question_count,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicQaTagDto {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub approved_question_count: i64,
}

impl From<QaTagRow> for PublicQaTagDto {
    fn from(t: QaTagRow) -> Self {
        Self {
            id: t.id,
            name: t.name,
            slug: t.slug,
            approved_question_count: t.question_count,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicQaQuestionTagDto {
    pub id: i64,
    pub name: String,
    pub slug: String,
}

impl From<QaTagRow> for PublicQaQuestionTagDto {
    fn from(t: QaTagRow) -> Self {
        Self {
            id: t.id,
            name: t.name,
            slug: t.slug,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicQaQuestionDto {
    pub id: i64,
    pub category_id: i64,
    pub category_name: String,
    pub category_slug: Option<String>,
    pub author_display_name: String,
    pub is_anonymous: bool,
    pub title: String,
    pub body: String,
    pub vote_score: i64,
    pub answer_count: i64,
    pub view_count: i64,
    pub accepted_answer_id: Option<i64>,
    pub tags: Vec<PublicQaQuestionTagDto>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_author: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_vote: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicQaAnswerDto {
    pub id: i64,
    pub question_id: i64,
    pub author_display_name: String,
    pub is_anonymous: bool,
    pub body: String,
    pub is_accepted: bool,
    pub vote_score: i64,
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_author: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub my_vote: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MyQaQuestionDto {
    pub id: i64,
    pub category_id: i64,
    pub category_name: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub is_anonymous: bool,
    pub vote_score: i64,
    pub answer_count: i64,
    pub view_count: i64,
    pub accepted_answer_id: Option<i64>,
    pub moderation_reason: Option<String>,
    pub close_reason: Option<String>,
    pub tags: Vec<PublicQaQuestionTagDto>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct PublicQaMetaResponse {
    pub enabled: bool,
    pub public_web_enabled: bool,
    pub guild_name: Option<String>,
    pub approved_question_count: i64,
    pub categories: Vec<PublicQaCategoryDto>,
    pub tags: Vec<PublicQaTagDto>,
}

#[derive(Debug, Serialize)]
pub struct PublicQaCategoriesResponse {
    pub categories: Vec<PublicQaCategoryDto>,
}

#[derive(Debug, Serialize)]
pub struct PublicQaTagsResponse {
    pub tags: Vec<PublicQaTagDto>,
}

#[derive(Debug, Serialize)]
pub struct PublicQaQuestionsListResponse {
    pub questions: Vec<PublicQaQuestionDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct PublicQaQuestionDetailResponse {
    pub question: PublicQaQuestionDto,
    pub answers: Vec<PublicQaAnswerDto>,
    pub answers_total: i64,
}

#[derive(Debug, Serialize)]
pub struct MyQaQuestionsListResponse {
    pub questions: Vec<MyQaQuestionDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct PublicQaAnswerSubmittedResponse {
    pub id: i64,
    pub question_id: i64,
    pub status: String,
    pub is_anonymous: bool,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct PublicQaAcceptResponse {
    pub accepted: bool,
    pub question_id: i64,
    pub answer_id: i64,
}

#[derive(Debug, Serialize)]
pub struct PublicQaVoteResponse {
    pub target_type: String,
    pub target_id: i64,
    pub current_vote: Option<i64>,
    pub vote_score: i64,
}

// ── Query & Request Payloads ────────────────────────────────────────────────

#[derive(Debug, Deserialize, Default)]
pub struct PublicQaListQuery {
    pub category_id: Option<i64>,
    pub category_slug: Option<String>,
    pub tag_id: Option<i64>,
    pub tag_slug: Option<String>,
    pub q: Option<String>,
    pub sort: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PublicQaDetailQuery {
    pub answers_limit: Option<i64>,
    pub answers_offset: Option<i64>,
    /// Set to `false` for SSR/bot prefetches to avoid incrementing view counts. Defaults to `true`.
    pub count_view: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
pub struct MyQaListQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct PublicAskQuestionRequest {
    pub category_id: i64,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tag_ids: Vec<i64>,
    /// Anonymous by default (`false`).
    #[serde(default)]
    pub show_author_name: bool,
}

#[derive(Debug, Deserialize)]
pub struct PublicEditQuestionRequest {
    pub title: String,
    pub body: String,
    pub tag_ids: Option<Vec<i64>>,
}

#[derive(Debug, Deserialize)]
pub struct PublicSubmitAnswerRequest {
    pub body: String,
    /// Anonymous by default (`false`).
    #[serde(default)]
    pub show_author_name: bool,
}

#[derive(Debug, Deserialize)]
pub struct PublicVoteRequest {
    /// `"question"` or `"answer"`
    pub target_type: String,
    pub target_id: i64,
    /// `+1` (upvote) or `-1` (downvote)
    pub value: i64,
}

// ── Helpers ─────────────────────────────────────────────────────────────────

async fn build_public_question_dtos(
    state: &AppState,
    guild_id: u64,
    rows: Vec<QaQuestionRow>,
    category_slugs: &HashMap<i64, String>,
    viewer_id: Option<u64>,
) -> Result<Vec<PublicQaQuestionDto>, ApiError> {
    let qids: Vec<i64> = rows.iter().map(|q| q.id).collect();
    let mut tags_map = qa::list_tags_for_questions(&state.pool, guild_id, &qids)
        .await
        .map_err(map_qa_error)?;
    let handle = state.discord_handle().await;
    let cache_ref = handle.as_ref().map(|h| h.cache.as_ref());

    let mut out = Vec::with_capacity(rows.len());
    for q in rows {
        let author_display_name =
            resolve_public_author_label(cache_ref, guild_id, q.author_id, q.show_author_name);
        let tags = tags_map
            .remove(&q.id)
            .unwrap_or_default()
            .into_iter()
            .map(PublicQaQuestionTagDto::from)
            .collect();
        let is_author = viewer_id.map(|vid| q.author_id == vid as i64);
        let category_slug = category_slugs.get(&q.category_id).cloned();
        out.push(PublicQaQuestionDto {
            id: q.id,
            category_id: q.category_id,
            category_name: q.category_name,
            category_slug,
            author_display_name,
            is_anonymous: !q.show_author_name,
            title: q.title,
            body: q.body,
            vote_score: q.vote_score,
            answer_count: q.answer_count,
            view_count: q.view_count,
            accepted_answer_id: q.accepted_answer_id,
            tags,
            created_at: q.created_at,
            updated_at: q.updated_at,
            is_author,
            my_vote: None,
        });
    }
    Ok(out)
}

fn to_my_question_dto(q: QaQuestionRow, tags: Vec<QaTagRow>) -> MyQaQuestionDto {
    MyQaQuestionDto {
        id: q.id,
        category_id: q.category_id,
        category_name: q.category_name,
        title: q.title,
        body: q.body,
        status: q.status,
        is_anonymous: !q.show_author_name,
        vote_score: q.vote_score,
        answer_count: q.answer_count,
        view_count: q.view_count,
        accepted_answer_id: q.accepted_answer_id,
        moderation_reason: q.moderation_reason,
        close_reason: q.close_reason,
        tags: tags.into_iter().map(PublicQaQuestionTagDto::from).collect(),
        created_at: q.created_at,
        updated_at: q.updated_at,
    }
}

// ── Public Read Endpoints (Unauthenticated) ─────────────────────────────────

pub async fn get_public_qa_meta(
    RequiredGuild(guild_id): RequiredGuild,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let cfg = qa::get_settings(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;

    if !cfg.enabled || !cfg.public_web_enabled {
        return Ok(with_public_cache_headers(
            PublicQaMetaResponse {
                enabled: false,
                public_web_enabled: false,
                guild_name: None,
                approved_question_count: 0,
                categories: vec![],
                tags: vec![],
            },
            true,
        ));
    }

    let guild_name = if let Some(handle) = state.discord_handle().await {
        handle
            .cache
            .guild(GuildId::new(guild_id))
            .map(|g| g.name.to_string())
    } else {
        None
    };

    let categories: Vec<PublicQaCategoryDto> = qa::list_public_categories(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?
        .into_iter()
        .map(PublicQaCategoryDto::from)
        .collect();
    let tags: Vec<PublicQaTagDto> = qa::list_public_tags(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?
        .into_iter()
        .map(PublicQaTagDto::from)
        .collect();
    let approved_question_count = qa::count_approved_questions(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?;

    Ok(with_public_cache_headers(
        PublicQaMetaResponse {
            enabled: cfg.enabled,
            public_web_enabled: cfg.public_web_enabled,
            guild_name,
            approved_question_count,
            categories,
            tags,
        },
        true,
    ))
}

pub async fn list_public_qa_categories(
    RequiredGuild(guild_id): RequiredGuild,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let categories: Vec<PublicQaCategoryDto> = qa::list_public_categories(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?
        .into_iter()
        .map(PublicQaCategoryDto::from)
        .collect();
    Ok(with_public_cache_headers(
        PublicQaCategoriesResponse { categories },
        true,
    ))
}

pub async fn list_public_qa_tags(
    RequiredGuild(guild_id): RequiredGuild,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let tags: Vec<PublicQaTagDto> = qa::list_public_tags(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?
        .into_iter()
        .map(PublicQaTagDto::from)
        .collect();
    Ok(with_public_cache_headers(
        PublicQaTagsResponse { tags },
        true,
    ))
}

pub async fn list_public_qa_questions(
    RequiredGuild(guild_id): RequiredGuild,
    OptionalPublicQaActor(actor): OptionalPublicQaActor,
    State(state): State<AppState>,
    Query(query): Query<PublicQaListQuery>,
) -> Result<Response, ApiError> {
    let _ = require_public_qa_enabled(&state, guild_id).await?;

    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    let offset = query.offset.unwrap_or(0).max(0);
    let sort = PublicQuestionSort::parse(query.sort.as_deref()).map_err(map_qa_error)?;

    let category_id = if let Some(cid) = query.category_id {
        Some(cid)
    } else if let Some(slug) = query
        .category_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match qa::resolve_category_by_slug(&state.pool, guild_id, slug)
            .await
            .map_err(map_qa_error)?
        {
            Some(id) => Some(id),
            None => {
                return Ok(with_public_cache_headers(
                    PublicQaQuestionsListResponse {
                        questions: vec![],
                        total: 0,
                        limit,
                        offset,
                    },
                    actor.is_none(),
                ));
            }
        }
    } else {
        None
    };

    let tag_id = if let Some(tid) = query.tag_id {
        Some(tid)
    } else if let Some(slug) = query
        .tag_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match qa::resolve_tag_by_slug(&state.pool, guild_id, slug)
            .await
            .map_err(map_qa_error)?
        {
            Some(id) => Some(id),
            None => {
                return Ok(with_public_cache_headers(
                    PublicQaQuestionsListResponse {
                        questions: vec![],
                        total: 0,
                        limit,
                        offset,
                    },
                    actor.is_none(),
                ));
            }
        }
    } else {
        None
    };

    let search = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (rows, total) = if let Some(search_str) = search {
        qa::search_public_questions(
            &state.pool,
            guild_id,
            search_str,
            category_id,
            tag_id,
            limit,
            offset,
        )
        .await
        .map_err(map_qa_error)?
    } else {
        qa::list_public_questions(
            &state.pool,
            guild_id,
            category_id,
            tag_id,
            sort,
            limit,
            offset,
        )
        .await
        .map_err(map_qa_error)?
    };

    let cat_slugs: HashMap<i64, String> = qa::list_public_categories(&state.pool, guild_id)
        .await
        .map_err(map_qa_error)?
        .into_iter()
        .map(|c| (c.id, c.slug))
        .collect();

    let viewer_id = actor.as_ref().map(|a| a.user_id);
    let questions =
        build_public_question_dtos(&state, guild_id, rows, &cat_slugs, viewer_id).await?;

    Ok(with_public_cache_headers(
        PublicQaQuestionsListResponse {
            questions,
            total,
            limit,
            offset,
        },
        actor.is_none(),
    ))
}

pub async fn get_public_qa_question_detail(
    RequiredGuild(guild_id): RequiredGuild,
    OptionalPublicQaActor(actor): OptionalPublicQaActor,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Query(query): Query<PublicQaDetailQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let _ = require_public_qa_enabled(&state, guild_id).await?;

    let mut row = qa::get_question(&state.pool, guild_id, question_id)
        .await
        .map_err(map_qa_error)?
        .filter(|q| q.status == "approved")
        .ok_or_else(|| {
            ApiError::with_code(StatusCode::NOT_FOUND, "not_found", "Question not found.")
        })?;

    // Verify category is enabled so questions in disabled categories aren't exposed publicly.
    let category = qa::get_category(&state.pool, guild_id, row.category_id)
        .await
        .map_err(map_qa_error)?;
    if !category.as_ref().is_some_and(|c| c.enabled) {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_found",
            "Question not found.",
        ));
    }

    let viewer_id_for_view = actor.as_ref().map(|a| a.user_id);
    if query.count_view.unwrap_or(true)
        && should_increment_public_view(
            &state,
            guild_id,
            question_id,
            viewer_id_for_view,
            &headers,
            peer_addr,
        )
        && qa::increment_view_count_if_approved(&state.pool, guild_id, question_id)
            .await
            .unwrap_or(false)
    {
        row.view_count += 1;
    }

    let answers_limit = query.answers_limit.unwrap_or(50).clamp(1, 100);
    let answers_offset = query.answers_offset.unwrap_or(0).max(0);
    // CRITICAL: `only_approved = true` guarantees pending/rejected answers NEVER leak publicly.
    let (answer_rows, answers_total) = qa::list_answers(
        &state.pool,
        guild_id,
        question_id,
        true,
        answers_limit,
        answers_offset,
    )
    .await
    .map_err(map_qa_error)?;

    let mut cat_slugs = HashMap::new();
    if let Some(c) = category {
        cat_slugs.insert(c.id, c.slug);
    }

    let viewer_id = actor.as_ref().map(|a| a.user_id);
    let (q_my_vote, answer_votes) = if let Some(vid) = viewer_id {
        let aids: Vec<i64> = answer_rows.iter().map(|a| a.id).collect();
        qa::list_user_votes_for_question(&state.pool, vid, question_id, &aids)
            .await
            .map_err(map_qa_error)?
    } else {
        (None, HashMap::new())
    };

    let mut question_dto =
        build_public_question_dtos(&state, guild_id, vec![row], &cat_slugs, viewer_id)
            .await?
            .pop()
            .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Question missing."))?;
    question_dto.my_vote = q_my_vote;

    let handle = state.discord_handle().await;
    let cache_ref = handle.as_ref().map(|h| h.cache.as_ref());

    let answers: Vec<PublicQaAnswerDto> = answer_rows
        .into_iter()
        .map(|a: QaAnswerRow| {
            let author_display_name =
                resolve_public_author_label(cache_ref, guild_id, a.author_id, a.show_author_name);
            let is_author = viewer_id.map(|vid| a.author_id == vid as i64);
            let my_vote = answer_votes.get(&a.id).copied();
            PublicQaAnswerDto {
                id: a.id,
                question_id: a.question_id,
                author_display_name,
                is_anonymous: !a.show_author_name,
                body: a.body,
                is_accepted: a.is_accepted,
                vote_score: a.vote_score,
                source: a.source,
                created_at: a.created_at,
                updated_at: a.updated_at,
                is_author,
                my_vote,
            }
        })
        .collect();

    Ok(with_public_cache_headers(
        PublicQaQuestionDetailResponse {
            question: question_dto,
            answers,
            answers_total,
        },
        actor.is_none(),
    ))
}

// ── Authenticated Member Endpoints (Member OAuth OR Bearer API Key) ─────────

pub async fn list_my_qa_questions(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Query(query): Query<MyQaListQuery>,
) -> Result<Json<MyQaQuestionsListResponse>, ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    if actor.user_id == 0 {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "member_identity_required",
            "A real Discord user identity is required to view your questions.",
        ));
    }

    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (rows, total) = qa::list_questions(
        &state.pool,
        guild_id,
        &QuestionFilter {
            status: status_filter,
            approved_or_closed_only: false,
            enabled_categories_only: false,
            category_id: None,
            tag_id: None,
            author_id: Some(actor.user_id),
            limit,
            offset,
        },
    )
    .await
    .map_err(map_qa_error)?;

    let qids: Vec<i64> = rows.iter().map(|q| q.id).collect();
    let mut tags_map = qa::list_tags_for_questions(&state.pool, guild_id, &qids)
        .await
        .map_err(map_qa_error)?;

    let questions = rows
        .into_iter()
        .map(|q| {
            let tags = tags_map.remove(&q.id).unwrap_or_default();
            to_my_question_dto(q, tags)
        })
        .collect();

    Ok(Json(MyQaQuestionsListResponse {
        questions,
        total,
        limit,
        offset,
    }))
}

pub async fn create_public_qa_question(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Json(payload): Json<PublicAskQuestionRequest>,
) -> Result<(StatusCode, Json<MyQaQuestionDto>), ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let author_id = require_active_qa_member(&state, guild_id, &actor).await?;

    let created = qa::ask_question(
        &state.pool,
        guild_id,
        author_id,
        payload.category_id,
        &payload.title,
        &payload.body,
        &payload.tag_ids,
        payload.show_author_name,
    )
    .await
    .map_err(map_qa_error)?;

    let tags = qa::list_tags_for_question(&state.pool, guild_id, created.id)
        .await
        .unwrap_or_default();

    if let Some(handle) = state.discord_handle().await {
        post_question_mod_alert(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            &created,
            &tags,
            false,
        )
        .await;
    }

    Ok((StatusCode::CREATED, Json(to_my_question_dto(created, tags))))
}

pub async fn edit_public_qa_question(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Json(payload): Json<PublicEditQuestionRequest>,
) -> Result<Json<MyQaQuestionDto>, ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let author_id = require_active_qa_member(&state, guild_id, &actor).await?;

    let (updated, returned_to_pending) = qa::edit_question(
        &state.pool,
        guild_id,
        question_id,
        author_id,
        &payload.title,
        &payload.body,
        payload.tag_ids.as_deref(),
    )
    .await
    .map_err(map_qa_error)?;

    let tags = qa::list_tags_for_question(&state.pool, guild_id, updated.id)
        .await
        .unwrap_or_default();

    if let Some(handle) = state.discord_handle().await {
        if updated.forum_thread_id.is_some() {
            let _ = sync_question_forum_post(
                &handle.http,
                Some(&handle.cache),
                &state.pool,
                guild_id,
                updated.id,
            )
            .await;
        }
        if returned_to_pending {
            post_question_mod_alert(
                &handle.http,
                Some(&handle.cache),
                &state,
                guild_id,
                &updated,
                &tags,
                true,
            )
            .await;
        } else {
            // Refresh existing pending mod-alert card in-place so staff always see the edited
            // text and updated revision token (`QA-01`).
            refresh_pending_question_mod_alert(
                &handle.http,
                Some(&handle.cache),
                &state,
                guild_id,
                &updated,
                &tags,
            )
            .await;
        }
    }

    Ok(Json(to_my_question_dto(updated, tags)))
}

pub async fn create_public_qa_answer(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Path(question_id): Path<i64>,
    Json(payload): Json<PublicSubmitAnswerRequest>,
) -> Result<(StatusCode, Json<PublicQaAnswerSubmittedResponse>), ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let author_id = require_active_qa_member(&state, guild_id, &actor).await?;

    let answer = qa::submit_answer(
        &state.pool,
        guild_id,
        question_id,
        author_id,
        &payload.body,
        payload.show_author_name,
    )
    .await
    .map_err(map_qa_error)?;

    if let Some(handle) = state.discord_handle().await
        && let Ok(Some(question)) = qa::get_question(&state.pool, guild_id, question_id).await
    {
        post_answer_mod_alert(
            &handle.http,
            Some(&handle.cache),
            &state,
            guild_id,
            &question,
            &answer,
        )
        .await;
    }

    Ok((
        StatusCode::CREATED,
        Json(PublicQaAnswerSubmittedResponse {
            id: answer.id,
            question_id: answer.question_id,
            status: answer.status,
            is_anonymous: !answer.show_author_name,
            body: answer.body,
            created_at: answer.created_at,
        }),
    ))
}

pub async fn accept_public_qa_answer(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Path((question_id, answer_id)): Path<(i64, i64)>,
) -> Result<Json<PublicQaAcceptResponse>, ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let actor_id = require_active_qa_member(&state, guild_id, &actor).await?;

    let accepted = qa::accept_answer(&state.pool, guild_id, question_id, answer_id, actor_id)
        .await
        .map_err(map_qa_error)?;

    if let Some(handle) = state.discord_handle().await
        && let Ok(Some(question)) = qa::get_question(&state.pool, guild_id, question_id).await
    {
        notify_author_answer_accepted(&handle.http, &question, &accepted).await;
        let _ = sync_question_and_answers_forum(
            &handle.http,
            Some(&handle.cache),
            &state.pool,
            guild_id,
            question.id,
        )
        .await;
    }

    Ok(Json(PublicQaAcceptResponse {
        accepted: true,
        question_id,
        answer_id: accepted.id,
    }))
}

pub async fn vote_public_qa(
    actor: PublicQaActor,
    State(state): State<AppState>,
    Json(payload): Json<PublicVoteRequest>,
) -> Result<Json<PublicQaVoteResponse>, ApiError> {
    let guild_id = require_actor_guild_id(&actor)?;
    let _ = require_public_qa_enabled(&state, guild_id).await?;
    let voter_id = require_active_qa_member(&state, guild_id, &actor).await?;

    let target_type = match payload.target_type.trim().to_ascii_lowercase().as_str() {
        "question" => VoteTarget::Question,
        "answer" => VoteTarget::Answer,
        _ => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                "Field `target_type` must be `question` or `answer`.",
            ));
        }
    };

    let outcome = qa::cast_vote(
        &state.pool,
        guild_id,
        voter_id,
        target_type,
        payload.target_id,
        payload.value,
        || {
            state.check_qa_vote_flip_allowed(
                guild_id,
                voter_id,
                target_type.as_str(),
                payload.target_id,
            )
        },
    )
    .await
    .map_err(map_qa_error)?;

    if let Some(handle) = state.discord_handle().await {
        match target_type {
            VoteTarget::Question => {
                let _ = sync_question_forum_post_debounced(
                    &handle.http,
                    Some(&handle.cache),
                    &state.pool,
                    guild_id,
                    payload.target_id,
                )
                .await;
            }
            VoteTarget::Answer => {
                let _ = sync_answer_forum_message_debounced(
                    &handle.http,
                    Some(&handle.cache),
                    &state.pool,
                    guild_id,
                    payload.target_id,
                )
                .await;
            }
        }
    }

    Ok(Json(PublicQaVoteResponse {
        target_type: target_type.as_str().to_string(),
        target_id: payload.target_id,
        current_vote: outcome.current_vote,
        vote_score: outcome.new_score,
    }))
}
