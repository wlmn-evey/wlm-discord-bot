use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, Permissions, UserId};

use super::default_true;
use super::entities::{ModerationLogDto, enrich_mod_log_rows, resolve_guild_entities};
use super::flags::format_staff_actor;
use crate::api::auth::{ApiError, MemberAuth, ModeratorAuth, StaffSession};
use crate::bot::moderation::{
    ModLogCard, clear_bot_ban_event, mark_bot_ban_event, resolve_dm_privacy_url,
    reverse_case_discord_action, send_appeal_resolution_dm_v2, send_mod_log_v2,
};
use crate::db;
use crate::db::moderation_cases::{
    self, AppealRow, CaseCommentRow, ModCaseError, ModerationTemplateRow, TempBanRow, TemplateInput,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

fn map_case_error(err: ModCaseError) -> ApiError {
    match err {
        ModCaseError::Validation(msg) => {
            ApiError::with_code(StatusCode::BAD_REQUEST, "validation", msg)
        }
        ModCaseError::NotFound(msg) => ApiError::with_code(StatusCode::NOT_FOUND, "not_found", msg),
        ModCaseError::Forbidden(msg) => {
            ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", msg)
        }
        ModCaseError::Conflict(msg) => ApiError::with_code(StatusCode::CONFLICT, "conflict", msg),
        ModCaseError::RateLimited(msg) => {
            ApiError::with_code(StatusCode::TOO_MANY_REQUESTS, "rate_limited", msg)
        }
        ModCaseError::Database(msg) => super::internal_db_error("moderation_cases", msg),
    }
}

fn require_guild_id(state: &AppState) -> Result<u64, ApiError> {
    state.config.guild_id.ok_or_else(|| {
        ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "guild_not_configured",
            "GUILD_ID is not configured.",
        )
    })
}

fn staff_has_reversal_perm(
    state: &AppState,
    guild_id: GuildId,
    staff: &StaffSession,
    staff_uid: u64,
    action: &str,
    cache: &serenity::Cache,
) -> bool {
    let required = match action {
        "ban" | "tempban" => Some(Permissions::BAN_MEMBERS),
        "timeout" => Some(Permissions::MODERATE_MEMBERS),
        _ => None,
    };
    let Some(perm) = required else {
        return true;
    };
    if staff_uid == 0 {
        return staff.capabilities.can_moderate();
    }
    if state.config.bot_owner_ids.contains(&staff_uid) || staff.capabilities.is_admin {
        return true;
    }
    cache
        .guild(guild_id)
        .and_then(|g| {
            let m = g.members.get(&UserId::new(staff_uid))?;
            let p = g.member_permissions(m);
            Some(g.owner_id == m.user.id || p.administrator() || p.contains(perm))
        })
        .unwrap_or(false)
}

// ── Member Self-Service Appeals (`MemberAuth`) ──────────────────────────────

#[derive(Debug, Serialize)]
pub struct MemberAppealCaseDto {
    pub id: i64,
    pub action: String,
    pub reason: String,
    pub duration_minutes: Option<i64>,
    pub created_at: String,
    pub already_appealed: bool,
    pub appeal_status: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberAppealDto {
    pub id: i64,
    pub case_id: i64,
    pub action: String,
    pub reason: String,
    pub status: String,
    pub reviewer_reason: Option<String>,
    pub timeout_at: String,
    pub resolved_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct MemberAppealsOverviewResponse {
    pub user_id: String,
    pub cases: Vec<MemberAppealCaseDto>,
    pub appeals: Vec<MemberAppealDto>,
}

fn require_real_member_id(user_id: &str) -> Result<u64, ApiError> {
    let uid = user_id.parse::<u64>().unwrap_or(0);
    if uid == 0 {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "member_identity_required",
            "Sign in with a real Discord account to view or submit moderation appeals.",
        ));
    }
    Ok(uid)
}

pub async fn list_my_appeals(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberAppealsOverviewResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let uid = require_real_member_id(&member.user_id)?;

    let cases_rows = moderation_cases::list_user_appealable_cases(&state.pool, gid, uid)
        .await
        .map_err(map_case_error)?;
    let appeal_rows = moderation_cases::list_user_appeals(&state.pool, gid, uid)
        .await
        .map_err(map_case_error)?;

    let cases = cases_rows
        .into_iter()
        .map(|c| {
            let existing = appeal_rows.iter().find(|a| a.case_id == c.id);
            MemberAppealCaseDto {
                id: c.id,
                action: c.action,
                reason: c.reason,
                duration_minutes: c.duration_minutes,
                created_at: c.created_at,
                already_appealed: existing.is_some(),
                appeal_status: existing.map(|a| a.status.clone()),
            }
        })
        .collect();

    let appeals = appeal_rows
        .into_iter()
        .map(|a| MemberAppealDto {
            id: a.id,
            case_id: a.case_id,
            action: a.action,
            reason: a.reason,
            status: a.status,
            reviewer_reason: a.reviewer_reason,
            timeout_at: a.timeout_at,
            resolved_at: a.resolved_at,
            created_at: a.created_at,
        })
        .collect();

    Ok(Json(MemberAppealsOverviewResponse {
        user_id: member.user_id,
        cases,
        appeals,
    }))
}

#[derive(Debug, Deserialize)]
pub struct MemberSubmitAppealRequest {
    pub case_id: i64,
    pub reason: String,
}

pub async fn submit_my_appeal(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(payload): Json<MemberSubmitAppealRequest>,
) -> Result<(StatusCode, Json<MemberAppealDto>), ApiError> {
    let gid = require_guild_id(&state)?;
    let uid = require_real_member_id(&member.user_id)?;

    let appeal =
        moderation_cases::submit_appeal(&state.pool, gid, payload.case_id, uid, &payload.reason)
            .await
            .map_err(map_case_error)?;

    if let Some(handle) = state.discord_handle().await {
        let log_card = ModLogCard::new(
            format!("📩 New Moderation Appeal #{} (Web)", appeal.id),
            Color::BLURPLE,
        )
        .field("Member", format!("{} (`{uid}`)", member.display_name))
        .field("Case", format!("#{} (`{}`)", appeal.case_id, appeal.action))
        .field(
            "Original Moderator",
            format!("<@{}>", appeal.original_moderator_id),
        )
        .block("Appeal Reason", &appeal.reason);
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), log_card).await;
    }

    Ok((
        StatusCode::CREATED,
        Json(MemberAppealDto {
            id: appeal.id,
            case_id: appeal.case_id,
            action: appeal.action,
            reason: appeal.reason,
            status: appeal.status,
            reviewer_reason: appeal.reviewer_reason,
            timeout_at: appeal.timeout_at,
            resolved_at: appeal.resolved_at,
            created_at: appeal.created_at,
        }),
    ))
}

// ── Staff Case Detail, Comments & Voiding (`ModeratorAuth`) ─────────────────

#[derive(Debug, Serialize)]
pub struct CaseCommentDto {
    pub id: i64,
    pub case_id: i64,
    pub author_id: String,
    pub author_name: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct StaffAppealDto {
    pub id: i64,
    pub case_id: i64,
    pub appellant_id: String,
    pub appellant_name: String,
    pub original_moderator_id: String,
    pub original_moderator_name: String,
    pub action: String,
    pub reason: String,
    pub status: String,
    pub reviewer_id: Option<String>,
    pub reviewer_name: Option<String>,
    pub reviewer_reason: Option<String>,
    pub timeout_at: String,
    pub resolved_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

async fn enrich_comments(state: &AppState, rows: Vec<CaseCommentRow>) -> Vec<CaseCommentDto> {
    let mut uids = HashSet::new();
    for r in &rows {
        if let Some(id) = from_db_id(r.author_id) {
            uids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(state, &uids, &HashSet::new()).await;
    rows.into_iter()
        .map(|r| CaseCommentDto {
            id: r.id,
            case_id: r.case_id,
            author_name: entities.user_name(r.author_id),
            author_id: r.author_id.to_string(),
            content: r.content,
            created_at: r.created_at,
        })
        .collect()
}

async fn enrich_appeals(state: &AppState, rows: Vec<AppealRow>) -> Vec<StaffAppealDto> {
    let mut uids = HashSet::new();
    for r in &rows {
        if let Some(id) = from_db_id(r.appellant_id) {
            uids.insert(id.get());
        }
        if let Some(id) = from_db_id(r.original_moderator_id) {
            uids.insert(id.get());
        }
        if let Some(id) = r.reviewer_id.and_then(from_db_id) {
            uids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(state, &uids, &HashSet::new()).await;
    rows.into_iter()
        .map(|r| StaffAppealDto {
            id: r.id,
            case_id: r.case_id,
            appellant_name: entities.user_name(r.appellant_id),
            appellant_id: r.appellant_id.to_string(),
            original_moderator_name: entities.user_name(r.original_moderator_id),
            original_moderator_id: r.original_moderator_id.to_string(),
            action: r.action,
            reason: r.reason,
            status: r.status,
            reviewer_name: r.reviewer_id.map(|id| entities.user_name(id)),
            reviewer_id: r.reviewer_id.map(|id| id.to_string()),
            reviewer_reason: r.reviewer_reason,
            timeout_at: r.timeout_at,
            resolved_at: r.resolved_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct CaseDetailResponse {
    pub case: ModerationLogDto,
    pub comments: Vec<CaseCommentDto>,
    pub appeal: Option<StaffAppealDto>,
}

pub async fn get_moderation_case_detail(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(case_id): Path<i64>,
) -> Result<Json<CaseDetailResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let row = moderation_cases::get_case(&state.pool, gid, case_id)
        .await
        .map_err(map_case_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Moderation case #{case_id} not found."),
            )
        })?;
    let mut enriched_cases = enrich_mod_log_rows(&state, vec![row]).await;
    let case_dto = enriched_cases.remove(0);

    let comment_rows = moderation_cases::list_case_comments(&state.pool, gid, case_id)
        .await
        .map_err(map_case_error)?;
    let comments = enrich_comments(&state, comment_rows).await;

    let appeal = match moderation_cases::get_appeal_by_case(&state.pool, gid, case_id)
        .await
        .map_err(map_case_error)?
    {
        Some(a) => enrich_appeals(&state, vec![a]).await.into_iter().next(),
        None => None,
    };

    Ok(Json(CaseDetailResponse {
        case: case_dto,
        comments,
        appeal,
    }))
}

#[derive(Debug, Deserialize)]
pub struct AddCaseCommentRequest {
    pub content: String,
}

pub async fn add_moderation_case_comment(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(case_id): Path<i64>,
    Json(payload): Json<AddCaseCommentRequest>,
) -> Result<(StatusCode, Json<CaseCommentDto>), ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let created =
        moderation_cases::add_case_comment(&state.pool, gid, case_id, staff_uid, &payload.content)
            .await
            .map_err(map_case_error)?;
    let mut enriched = enrich_comments(&state, vec![created]).await;
    Ok((StatusCode::CREATED, Json(enriched.remove(0))))
}

#[derive(Debug, Deserialize)]
pub struct VoidCaseRequest {
    pub reason: String,
    #[serde(default = "default_true")]
    pub reverse: bool,
}

#[derive(Debug, Serialize)]
pub struct VoidCaseResponse {
    pub case: ModerationLogDto,
    pub reversal_status: String,
}

pub async fn void_moderation_case(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(case_id): Path<i64>,
    Json(payload): Json<VoidCaseRequest>,
) -> Result<Json<VoidCaseResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let voided = moderation_cases::void_case(&state.pool, gid, case_id, staff_uid, &payload.reason)
        .await
        .map_err(map_case_error)?;

    let reversal_status = if !payload.reverse {
        "Skipped (reverse disabled)".to_string()
    } else if let Some(target_uid) = voided.target_user_id.and_then(from_db_id).map(|n| n.get()) {
        if let Some(handle) = state.discord_handle().await {
            let guild_id = GuildId::new(gid);
            if !staff_has_reversal_perm(
                &state,
                guild_id,
                &staff,
                staff_uid,
                &voided.action,
                &handle.cache,
            ) {
                "Case voided in DB; skipped Discord reversal (missing Discord ban/timeout permission)"
                    .to_string()
            } else {
                reverse_case_discord_action(
                    &handle.http,
                    &state,
                    guild_id,
                    &voided.action,
                    target_uid,
                    &format!(
                        "Case #{case_id} voided via dashboard: {}",
                        payload.reason.trim()
                    ),
                )
                .await
            }
        } else {
            "Bot offline — case voided in DB; lift any active Discord penalty manually if needed"
                .to_string()
        }
    } else {
        "No target user on this case".to_string()
    };

    if let Some(handle) = state.discord_handle().await {
        let mut card = ModLogCard::new(
            format!("↩️ Case #{case_id} Voided (Dashboard)"),
            Color::TEAL,
        )
        .field("Original Action", format!("`{}`", voided.action))
        .field(
            "Voided By",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .field("Discord Reversal", &reversal_status);
        if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
            card = card.field("Target", format!("<@{}> (`{}`)", tid.get(), tid.get()));
        }
        card = card.block(
            "Void Reason",
            voided.void_reason.as_deref().unwrap_or(&payload.reason),
        );
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    let mut enriched = enrich_mod_log_rows(&state, vec![voided]).await;
    Ok(Json(VoidCaseResponse {
        case: enriched.remove(0),
        reversal_status,
    }))
}

// ── Staff Appeals Queue (`ModeratorAuth`) ───────────────────────────────────

#[derive(Debug, Deserialize, Default)]
pub struct AppealsListQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct StaffAppealsListResponse {
    pub appeals: Vec<StaffAppealDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_staff_appeals(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<AppealsListQuery>,
) -> Result<Json<StaffAppealsListResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total) =
        moderation_cases::list_appeals(&state.pool, gid, query.status.as_deref(), limit, offset)
            .await
            .map_err(map_case_error)?;
    let appeals = enrich_appeals(&state, rows).await;
    Ok(Json(StaffAppealsListResponse {
        appeals,
        total,
        limit,
        offset,
    }))
}

#[derive(Debug, Deserialize)]
pub struct ResolveAppealRequest {
    pub status: String,
    pub reason: String,
    #[serde(default = "default_true")]
    pub reverse_action: bool,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct ResolveAppealResponse {
    pub appeal: StaffAppealDto,
    pub reversal_status: Option<String>,
    pub dm_sent: bool,
}

pub async fn resolve_staff_appeal(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(appeal_id): Path<i64>,
    Json(payload): Json<ResolveAppealRequest>,
) -> Result<Json<ResolveAppealResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let resolved = moderation_cases::resolve_appeal(
        &state.pool,
        gid,
        appeal_id,
        staff_uid,
        &payload.status,
        &payload.reason,
    )
    .await
    .map_err(map_case_error)?;

    let mut reversal_status = None;
    let mut dm_sent = false;

    if let Some(handle) = state.discord_handle().await {
        let guild_id = GuildId::new(gid);
        let target_uid = from_db_id(resolved.appellant_id).map(|n| n.get());

        if resolved.status == "overturned"
            && payload.reverse_action
            && let Some(uid) = target_uid
        {
            if staff_has_reversal_perm(
                &state,
                guild_id,
                &staff,
                staff_uid,
                &resolved.action,
                &handle.cache,
            ) {
                let outcome = reverse_case_discord_action(
                    &handle.http,
                    &state,
                    guild_id,
                    &resolved.action,
                    uid,
                    &format!("Appeal #{appeal_id} overturned"),
                )
                .await;
                reversal_status = Some(outcome);
            } else {
                reversal_status = Some(
                    "Overturned in DB; skipped Discord reversal (missing Discord ban/timeout permission)"
                        .to_string(),
                );
            }
        }

        if payload.dm_user
            && let Some(uid) = target_uid
        {
            let guild_name = handle
                .cache
                .guild(guild_id)
                .map(|g| g.name.to_string())
                .unwrap_or_else(|| "the server".to_string());
            let privacy_url = resolve_dm_privacy_url(&state, gid).await;
            dm_sent = send_appeal_resolution_dm_v2(
                &handle.http,
                UserId::new(uid),
                &guild_name,
                resolved.id,
                resolved.case_id,
                &resolved.action,
                &resolved.status,
                resolved
                    .reviewer_reason
                    .as_deref()
                    .unwrap_or(&payload.reason),
                privacy_url.as_deref(),
            )
            .await;
        }

        let color = match resolved.status.as_str() {
            "overturned" => Color::DARK_GREEN,
            "reduced" => Color::GOLD,
            _ => Color::ORANGE,
        };
        let mut card = ModLogCard::new(
            format!(
                "⚖️ Appeal #{} {} (Dashboard)",
                resolved.id,
                resolved.status.to_ascii_uppercase()
            ),
            color,
        )
        .field(
            "Case",
            format!("#{} (`{}`)", resolved.case_id, resolved.action),
        )
        .field(
            "Appellant",
            format!("<@{}> (`{}`)", resolved.appellant_id, resolved.appellant_id),
        )
        .field(
            "Reviewer",
            format_staff_actor(&staff.display_name, staff_uid),
        );
        if let Some(ref rev) = reversal_status {
            card = card.field("Discord Reversal", rev);
        }
        card = card.block(
            "Reviewer Reason",
            resolved
                .reviewer_reason
                .as_deref()
                .unwrap_or(&payload.reason),
        );
        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
    }

    let mut enriched = enrich_appeals(&state, vec![resolved]).await;
    Ok(Json(ResolveAppealResponse {
        appeal: enriched.remove(0),
        reversal_status,
        dm_sent,
    }))
}

// ── Temporary Bans (`ModeratorAuth`) ────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct TempBanDto {
    pub id: i64,
    pub user_id: String,
    pub user_name: String,
    pub case_id: Option<i64>,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub expires_at: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct TempBansListResponse {
    pub temp_bans: Vec<TempBanDto>,
}

async fn enrich_temp_bans(state: &AppState, rows: Vec<TempBanRow>) -> Vec<TempBanDto> {
    let mut uids = HashSet::new();
    for r in &rows {
        if let Some(id) = from_db_id(r.user_id) {
            uids.insert(id.get());
        }
        if let Some(id) = from_db_id(r.moderator_id) {
            uids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(state, &uids, &HashSet::new()).await;
    rows.into_iter()
        .map(|r| TempBanDto {
            id: r.id,
            user_name: entities.user_name(r.user_id),
            user_id: r.user_id.to_string(),
            case_id: r.case_id,
            moderator_name: entities.user_name(r.moderator_id),
            moderator_id: r.moderator_id.to_string(),
            reason: r.reason,
            expires_at: r.expires_at,
            created_at: r.created_at,
        })
        .collect()
}

pub async fn list_active_temp_bans_api(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<TempBansListResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let rows = moderation_cases::list_active_temp_bans(&state.pool, gid)
        .await
        .map_err(map_case_error)?;
    let temp_bans = enrich_temp_bans(&state, rows).await;
    Ok(Json(TempBansListResponse { temp_bans }))
}

#[derive(Debug, Serialize)]
pub struct LiftTempBanResponse {
    pub lifted: bool,
    pub user_id: String,
    pub discord_status: String,
}

pub async fn lift_temp_ban_early(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(user_id_str): Path<String>,
) -> Result<Json<LiftTempBanResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?
        .get();
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let discord_status = if let Some(handle) = state.discord_handle().await {
        let guild_id = GuildId::new(gid);
        if !staff_has_reversal_perm(
            &state,
            guild_id,
            &staff,
            staff_uid,
            "tempban",
            &handle.cache,
        ) {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Discord's Ban Members or Administrator permission is required to lift a temporary ban.",
            ));
        }
        mark_bot_ban_event(&state, gid, uid, false);
        match handle
            .http
            .remove_ban(
                guild_id,
                UserId::new(uid),
                Some("Temporary ban lifted early via dashboard"),
            )
            .await
        {
            Ok(()) => "Unbanned in Discord".to_string(),
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                clear_bot_ban_event(&state, gid, uid, false);
                "Already unbanned in Discord".to_string()
            }
            Err(_) => {
                clear_bot_ban_event(&state, gid, uid, false);
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected unbanning that user. Verify Ban Members permission.",
                ));
            }
        }
    } else {
        "Bot offline — marked lifted in DB only".to_string()
    };

    let lifted = moderation_cases::mark_temp_ban_lifted(
        &state.pool,
        gid,
        uid,
        &format!("Lifted early by {} via dashboard", staff.display_name),
    )
    .await
    .map_err(map_case_error)?;

    if lifted {
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "unban",
            Some(uid),
            None,
            staff_uid,
            &format!("Temporary ban lifted early via dashboard ({discord_status})"),
        )
        .await;
    }

    Ok(Json(LiftTempBanResponse {
        lifted,
        user_id: uid.to_string(),
        discord_status,
    }))
}

// ── Moderation Reason Templates (`ModeratorAuth`) ───────────────────────────

#[derive(Debug, Serialize)]
pub struct ModerationTemplatesListResponse {
    pub templates: Vec<ModerationTemplateRow>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertTemplateRequest {
    pub name: String,
    pub action: String,
    #[serde(default = "default_conduct_track")]
    pub track: String,
    pub reason: String,
    pub default_duration_minutes: Option<i64>,
}

fn default_conduct_track() -> String {
    "conduct".to_string()
}

pub async fn list_moderation_templates(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<ModerationTemplatesListResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let templates = moderation_cases::list_templates(&state.pool, gid)
        .await
        .map_err(map_case_error)?;
    Ok(Json(ModerationTemplatesListResponse { templates }))
}

pub async fn create_moderation_template(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertTemplateRequest>,
) -> Result<(StatusCode, Json<ModerationTemplateRow>), ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = moderation_cases::create_template(
        &state.pool,
        gid,
        staff_uid,
        &TemplateInput {
            name: &payload.name,
            action: &payload.action,
            track: &payload.track,
            reason: &payload.reason,
            default_duration_minutes: payload.default_duration_minutes,
        },
    )
    .await
    .map_err(map_case_error)?;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_moderation_template(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(template_id): Path<i64>,
    Json(payload): Json<UpsertTemplateRequest>,
) -> Result<Json<ModerationTemplateRow>, ApiError> {
    let gid = require_guild_id(&state)?;
    let row = moderation_cases::update_template(
        &state.pool,
        gid,
        template_id,
        &TemplateInput {
            name: &payload.name,
            action: &payload.action,
            track: &payload.track,
            reason: &payload.reason,
            default_duration_minutes: payload.default_duration_minutes,
        },
    )
    .await
    .map_err(map_case_error)?;
    Ok(Json(row))
}

pub async fn delete_moderation_template(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(template_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = require_guild_id(&state)?;
    let deleted = moderation_cases::delete_template(&state.pool, gid, template_id)
        .await
        .map_err(map_case_error)?;
    if !deleted {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Moderation template #{template_id} was not found."),
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}
