use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, UserId};

use super::default_true;
use super::entities::{ModerationLogDto, enrich_mod_log_rows, resolve_guild_entities};
use super::flags::format_staff_actor;
use super::member_removals::verify_actor_ban_permission;
use crate::api::auth::{ApiError, MemberAuth, ModeratorAuth, StaffSession};
use crate::bot::moderation::{
    AppealNotice, CasePenalty, MayDecide, ModLogCard, announce_appeal, announce_decision,
    check_may_accept_appeal, check_may_lift, check_may_void, check_member_hierarchy_in_guild,
    check_member_hierarchy_in_guild_with_bot, clear_bot_ban_event, mark_bot_ban_event,
    send_mod_log_v2,
};
use crate::db;
use crate::db::moderation_cases::{
    self, AppealResult, AppealRow, CaseCommentRow, ModCaseError, ModerationTemplateRow, PenaltyNow,
    Reversal, TempBanRow, TemplateInput, can_be_lifted,
};
use crate::db::waiting::{PendingAppeal, pending_appeals};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

pub(super) fn map_case_error(err: ModCaseError) -> ApiError {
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

/// Whether a decision takes back what a moderator decided, and how.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TakesBack {
    Nothing,
    ByAppeal,
    ByVoiding,
}

/// Fail-closed authority verification for voiding cases or resolving appeals BEFORE mutating DB:
/// - Blocks self-target actions (except guild/bot owners, and appeal COI is always enforced in DB).
/// - Enforces actor-vs-target (and bot-vs-target when reversing) role hierarchy when target is in guild.
/// - Protects what `original_moderator_id` decided, as far as `takes_back` asks for it.
/// - Validates live Discord reversal permissions (`BAN_MEMBERS` / `MODERATE_MEMBERS`) BEFORE
///   mutating DB when `will_reverse == true`.
#[allow(clippy::too_many_arguments)]
async fn verify_case_action_authority(
    state: &AppState,
    guild_id: GuildId,
    staff: &StaffSession,
    staff_uid: u64,
    target_uid: Option<u64>,
    original_moderator_id: i64,
    action: &str,
    will_reverse: bool,
    takes_back: TakesBack,
    allow_owner_self: bool,
) -> Result<Option<crate::state::DiscordHandle>, ApiError> {
    let will_lift = will_reverse && can_be_lifted(action);

    if staff_uid == 0 {
        if !staff.capabilities.can_moderate() {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Moderator permissions required.",
            ));
        }
        let handle = state.discord_handle().await;
        if will_lift && handle.is_none() {
            return Err(ApiError::with_code(
                StatusCode::SERVICE_UNAVAILABLE,
                "bot_offline",
                "Discord bot is offline; cannot reverse the Discord penalty right now. Set reverse to false to update the database record only.",
            ));
        }
        return Ok(handle);
    }

    let is_bot_owner = state.config.bot_owner_ids.contains(&staff_uid);
    let handle = state.discord_handle().await;

    let Some(handle) = handle else {
        if target_uid == Some(staff_uid) && (!allow_owner_self || !is_bot_owner) {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "forbidden",
                "You cannot void or review a moderation action targeting your own account.",
            ));
        }
        if will_lift {
            return Err(ApiError::with_code(
                StatusCode::SERVICE_UNAVAILABLE,
                "bot_offline",
                "Discord bot is offline; cannot verify reversal permissions or lift the Discord penalty right now.",
            ));
        }
        if state.config.discord_bot_token.is_some() && !is_bot_owner {
            return Err(ApiError::with_code(
                StatusCode::SERVICE_UNAVAILABLE,
                "bot_offline",
                "Discord bot is temporarily disconnected; staff role hierarchy cannot be verified right now.",
            ));
        }
        return Ok(None);
    };

    let actor_id = UserId::new(staff_uid);
    let bot_id = handle.cache.current_user().id;

    let cached_guild_owner_id = handle.cache.guild(guild_id).map(|g| g.owner_id);
    let is_owner_precheck = is_bot_owner || cached_guild_owner_id == Some(actor_id);

    // Fetch live target member state if a target user is associated with this case.
    let target_member = if let Some(tid) = target_uid {
        match guild_id.member(&handle.http, UserId::new(tid)).await {
            Ok(m) => Some(m),
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                None
            }
            Err(_) => {
                return Err(ApiError::with_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "discord_unavailable",
                    "Could not verify target member role hierarchy with Discord right now; please try again.",
                ));
            }
        }
    } else {
        None
    };

    // Resolve the issuing moderator (cache first, REST fallback on cache miss) so non-owners
    // cannot bypass rank checks when the issuing moderator is uncached or has left the guild.
    let orig_mod_member = if takes_back != TakesBack::Nothing
        && !is_owner_precheck
        && original_moderator_id > 0
        && original_moderator_id != staff_uid as i64
        && let Some(orig_mod_uid) = from_db_id(original_moderator_id)
    {
        let orig_uid = UserId::new(orig_mod_uid.get());
        let cached_orig = handle
            .cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&orig_uid).cloned());
        if let Some(m) = cached_orig {
            Some(m)
        } else {
            match guild_id.member(&handle.http, orig_uid).await {
                Ok(m) => Some(m),
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    None
                }
                Err(_) => {
                    return Err(ApiError::with_code(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "discord_unavailable",
                        "Could not verify issuing moderator role hierarchy with Discord right now; please try again.",
                    ));
                }
            }
        }
    } else {
        None
    };

    let check = handle.cache.guild(guild_id).map(|guild| {
        let is_guild_owner = guild.owner_id == actor_id;
        let is_owner = is_bot_owner || is_guild_owner;

        if target_uid == Some(staff_uid) && (!allow_owner_self || !is_owner) {
            return Err((
                StatusCode::FORBIDDEN,
                "forbidden",
                "You cannot void or review a moderation action targeting your own account.",
            ));
        }

        if will_lift {
            check_may_lift(&guild, actor_id, action, &state.config.bot_owner_ids)
                .map_err(|msg| (StatusCode::FORBIDDEN, "forbidden", msg))?;
        }

        if let Some(ref tm) = target_member {
            let hier = if will_lift {
                check_member_hierarchy_in_guild_with_bot(
                    &guild,
                    bot_id,
                    actor_id,
                    tm,
                    &state.config.bot_owner_ids,
                )
            } else {
                check_member_hierarchy_in_guild(&guild, actor_id, tm, &state.config.bot_owner_ids)
            };
            if let Err(msg) = hier {
                return Err((StatusCode::FORBIDDEN, "forbidden", msg));
            }
        }

        let may_take_back = match takes_back {
            TakesBack::Nothing => Ok(()),
            TakesBack::ByAppeal => check_may_accept_appeal(
                &guild,
                actor_id,
                original_moderator_id,
                orig_mod_member.as_ref(),
                &state.config.bot_owner_ids,
            ),
            TakesBack::ByVoiding => check_may_void(
                &guild,
                actor_id,
                original_moderator_id,
                orig_mod_member.as_ref(),
                &state.config.bot_owner_ids,
            ),
        };
        may_take_back.map_err(|msg| (StatusCode::FORBIDDEN, "forbidden", msg))?;

        Ok(())
    });

    match check {
        Some(Ok(())) => Ok(Some(handle)),
        Some(Err((status, code, msg))) => Err(ApiError::with_code(status, code, msg)),
        None => Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "cache_unavailable",
            "Server role hierarchy cache is temporarily unavailable. Please try again in a moment.",
        )),
    }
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
    pub appeal_result: Option<AppealResult>,
}

#[derive(Debug, Serialize)]
pub struct MemberAppealDto {
    pub id: i64,
    pub case_id: i64,
    pub action: String,
    pub reason: String,
    pub status: String,
    pub result: AppealResult,
    pub reviewer_reason: Option<String>,
    pub timeout_at: String,
    pub resolved_at: Option<String>,
    pub created_at: String,
}

impl From<AppealRow> for MemberAppealDto {
    fn from(appeal: AppealRow) -> Self {
        Self {
            result: appeal.result(),
            reviewer_reason: appeal.why().map(str::to_string),
            id: appeal.id,
            case_id: appeal.case_id,
            action: appeal.action,
            reason: appeal.reason,
            status: appeal.status,
            timeout_at: appeal.timeout_at,
            resolved_at: appeal.resolved_at,
            created_at: appeal.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MemberAppealsOverviewResponse {
    pub guild_id: String,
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
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;

    let cases_rows = moderation_cases::list_user_appealable_cases(&state.pool, gid, uid)
        .await
        .map_err(map_case_error)?;
    let case_ids: Vec<i64> = cases_rows.iter().map(|c| c.id).collect();
    // Join appeals by `case_id` so GDPR-erased/withdrawn appeals (`appellant_id = 0`) still
    // mark the case as `already_appealed` instead of trapping the UI in a 409 Conflict loop (`CHAOS-01`).
    let case_appeals = moderation_cases::list_appeals_for_case_ids(&state.pool, gid, &case_ids)
        .await
        .map_err(map_case_error)?;
    let appeal_rows = moderation_cases::list_user_appeals(&state.pool, gid, uid)
        .await
        .map_err(map_case_error)?;

    let cases = cases_rows
        .into_iter()
        .map(|c| {
            let existing = case_appeals.iter().find(|a| a.case_id == c.id);
            MemberAppealCaseDto {
                id: c.id,
                action: c.action,
                reason: c.reason,
                duration_minutes: c.duration_minutes,
                created_at: c.created_at,
                already_appealed: existing.is_some(),
                appeal_status: existing.map(|a| a.status.clone()),
                appeal_result: existing.map(AppealRow::result),
            }
        })
        .collect();

    let appeals = appeal_rows.into_iter().map(MemberAppealDto::from).collect();

    Ok(Json(MemberAppealsOverviewResponse {
        guild_id: gid.to_string(),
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
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;

    let appeal =
        moderation_cases::submit_appeal(&state.pool, gid, payload.case_id, uid, &payload.reason)
            .await
            .map_err(map_case_error)?;

    if let Some(discord) = state.discord_handle().await {
        announce_appeal(&discord.http, &state, &appeal).await;
    }
    Ok((StatusCode::CREATED, Json(appeal.into())))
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
    /// Why the penalty was given.
    pub case_reason: Option<String>,
    pub reason: String,
    pub status: String,
    pub result: AppealResult,
    pub reviewer_id: Option<String>,
    pub reviewer_name: Option<String>,
    pub reviewer_reason: Option<String>,
    pub timeout_at: String,
    pub resolved_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// `None` once it is decided.
    pub cannot: Option<CannotDecideDto>,
}

/// Why the person who is asking can't decide about an appeal in some way. `None` where they can.
#[derive(Debug, Serialize)]
pub struct CannotDecideDto {
    pub turn_down: Option<&'static str>,
    pub accept: Option<&'static str>,
    pub lift: Option<&'static str>,
}

impl From<MayDecide> for CannotDecideDto {
    fn from(may: MayDecide) -> Self {
        Self {
            turn_down: may.turn_down.err(),
            accept: may.accept.err(),
            lift: may.lift.err(),
        }
    }
}

async fn enrich_comments(
    state: &AppState,
    guild_id: u64,
    rows: Vec<CaseCommentRow>,
) -> Vec<CaseCommentDto> {
    let mut uids = HashSet::new();
    for r in &rows {
        if let Some(id) = from_db_id(r.author_id) {
            uids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &uids, &HashSet::new()).await;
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

/// What the database knows about some appeals besides the appeals themselves.
struct AppealDetails {
    waiting: Vec<PendingAppeal>,
    case_reasons: HashMap<i64, String>,
}

impl AppealDetails {
    async fn load(state: &AppState, guild_id: u64, cases: &[i64]) -> Result<Self, ApiError> {
        Ok(Self {
            waiting: pending_appeals(&state.pool, guild_id)
                .await
                .map_err(|err| super::internal_db_error("pending_appeals", err))?,
            case_reasons: moderation_cases::reasons_of_cases(&state.pool, guild_id, cases)
                .await
                .map_err(|err| super::internal_db_error("reasons_of_cases", err))?,
        })
    }
}

async fn enrich_appeals(
    state: &AppState,
    guild_id: u64,
    staff: &StaffSession,
    rows: Vec<AppealRow>,
) -> Result<Vec<StaffAppealDto>, ApiError> {
    let cases: Vec<i64> = rows.iter().map(|row| row.case_id).collect();
    let details = AppealDetails::load(state, guild_id, &cases).await?;
    Ok(describe_appeals(state, guild_id, staff, &details, rows).await)
}

/// Can't fail, so that a decision that is saved never looks as if it wasn't.
async fn describe_appeals(
    state: &AppState,
    guild_id: u64,
    staff: &StaffSession,
    details: &AppealDetails,
    rows: Vec<AppealRow>,
) -> Vec<StaffAppealDto> {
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
    let entities = resolve_guild_entities(state, guild_id, &uids, &HashSet::new()).await;
    let me = parse_snowflake(&staff.user_id)
        .ok()
        .map(|id| UserId::new(id.get()));
    let discord = state.discord_handle().await;
    let bot = discord.as_ref().map(|it| it.cache.current_user().id);
    let server = discord
        .as_ref()
        .and_then(|discord| discord.cache.guild(GuildId::new(guild_id)));
    let known = server.as_deref().zip(bot);
    rows.into_iter()
        .map(|r| StaffAppealDto {
            result: r.result(),
            reviewer_reason: r.why().map(str::to_string),
            cannot: details
                .waiting
                .iter()
                .find(|appeal| appeal.id == r.id && r.result() == AppealResult::Waiting)
                .map(|appeal| MayDecide::about(appeal, me, known, state).into()),
            id: r.id,
            case_id: r.case_id,
            appellant_name: entities.user_name(r.appellant_id),
            appellant_id: r.appellant_id.to_string(),
            original_moderator_name: entities.user_name(r.original_moderator_id),
            original_moderator_id: r.original_moderator_id.to_string(),
            action: r.action,
            case_reason: details.case_reasons.get(&r.case_id).cloned(),
            reason: r.reason,
            status: r.status,
            reviewer_name: r.reviewer_id.map(|id| entities.user_name(id)),
            reviewer_id: r.reviewer_id.map(|id| id.to_string()),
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
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(case_id): Path<i64>,
) -> Result<Json<CaseDetailResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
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
    let handle = state.discord_handle().await;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let target_uid = row.target_user_id.and_then(from_db_id).map(|n| n.get());
    let hide_private_note = super::members::is_private_note_log_action(&row.action)
        && super::members::should_hide_private_note_for_opt_target(
            &state,
            handle.as_ref(),
            gid,
            &staff,
            staff_uid,
            target_uid,
        );

    let mut enriched_cases = enrich_mod_log_rows(&state, gid, vec![row]).await;
    let mut case_dto = enriched_cases.remove(0);
    if hide_private_note {
        case_dto.reason = super::members::REDACTED_PRIVATE_NOTE_REASON.to_string();
    }

    let comments = if hide_private_note {
        vec![]
    } else {
        let comment_rows = moderation_cases::list_case_comments(&state.pool, gid, case_id)
            .await
            .map_err(map_case_error)?;
        enrich_comments(&state, gid, comment_rows).await
    };

    let appeal = match moderation_cases::get_appeal_by_case(&state.pool, gid, case_id)
        .await
        .map_err(map_case_error)?
    {
        Some(a) => enrich_appeals(&state, gid, &staff, vec![a])
            .await?
            .into_iter()
            .next(),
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
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let created =
        moderation_cases::add_case_comment(&state.pool, gid, case_id, staff_uid, &payload.content)
            .await
            .map_err(map_case_error)?;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.case_comment_added",
            format!(
                "Added internal comment #{} to moderation case #{case_id}",
                created.id
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Case,
            case_id,
            format!("Case #{case_id}"),
        )
        .details(serde_json::json!({ "case_id": case_id, "comment_id": created.id })),
    )
    .await;
    let mut enriched = enrich_comments(&state, gid, vec![created]).await;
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
    pub penalty_now: PenaltyNow,
    /// What to tell whoever did it about the penalty, if there is anything to tell.
    pub reversal_status: Option<String>,
}

pub async fn void_moderation_case(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(case_id): Path<i64>,
    Json(payload): Json<VoidCaseRequest>,
) -> Result<Json<VoidCaseResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let guild_id = GuildId::new(gid);

    let existing = moderation_cases::get_case(&state.pool, gid, case_id)
        .await
        .map_err(map_case_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Moderation case #{case_id} was not found."),
            )
        })?;
    if !moderation_cases::is_voidable_action(&existing.action) {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            format!(
                "Action `{}` is not a disciplinary moderation case and cannot be voided.",
                existing.action
            ),
        ));
    }
    if existing.voided_at.is_some() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "conflict",
            format!("Case #{case_id} has already been voided."),
        ));
    }

    let target_uid = existing
        .target_user_id
        .and_then(from_db_id)
        .map(|n| n.get());
    let will_reverse = payload.reverse && target_uid.is_some();

    // Validate self-target, hierarchy, issuing-mod rank, and reversal perms BEFORE mutating DB.
    let handle = verify_case_action_authority(
        &state,
        guild_id,
        &staff,
        staff_uid,
        target_uid,
        existing.moderator_id,
        &existing.action,
        will_reverse,
        TakesBack::ByVoiding,
        true,
    )
    .await?;

    let outcome = moderation_cases::void_case_with_outcome(
        &state.pool,
        gid,
        case_id,
        staff_uid,
        &payload.reason,
    )
    .await
    .map_err(map_case_error)?;
    let voided = outcome.case;

    let penalty = CasePenalty {
        guild_id,
        case_id,
        action: &voided.action,
        member: target_uid.map(UserId::new),
    };
    let reversal = if payload.reverse {
        let why = format!(
            "Case #{case_id} voided via dashboard: {}",
            payload.reason.trim()
        );
        penalty.lift(&state, &why).await
    } else {
        penalty.look(&state).await
    };

    // An appeal that was waiting is accepted with it.
    let closed_appeal = match (&outcome.auto_overturned_appeal, &handle) {
        (Some(appeal), Some(handle)) => {
            let notice = AppealNotice {
                appeal,
                penalty: Some(reversal.now),
            };
            let told = notice.send(&handle.http, &state).await;
            Some(notice.for_staff(told))
        }
        _ => None,
    };

    if let Some(ref handle) = handle {
        let mut card = ModLogCard::new(
            format!("↩️ Case #{case_id} Voided (Dashboard)"),
            Color::TEAL,
        )
        .field("Original Action", format!("`{}`", voided.action))
        .field(
            "Voided By",
            format_staff_actor(&staff.display_name, staff_uid),
        );
        if let Some(note) = reversal.note() {
            card = card.field("On Discord", note);
        }
        if let Some(wid) = outcome.resolved_warning_id {
            card = card.field("Linked Warning", format!("#{wid} marked resolved"));
        }
        if let Some(appeal) = &closed_appeal {
            card = card.field("Appeal", appeal);
        }
        if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
            card = card.field("Target", format!("<@{}> (`{}`)", tid.get(), tid.get()));
        }
        card = card.block(
            "Void Reason",
            voided.void_reason.as_deref().unwrap_or(&payload.reason),
        );
        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
    }

    let mut void_entry = super::audit_log::staff_audit_entry(
        &staff,
        gid,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.case_voided",
        format!("Voided moderation case #{case_id} ({})", voided.action),
    )
    .target(
        db::admin_audit::AuditTargetType::Case,
        case_id,
        format!("Case #{case_id}"),
    )
    .details(serde_json::json!({
        "case_id": case_id,
        "original_action": voided.action,
        "reverse": payload.reverse,
        "reversal_status": reversal.for_staff,
        "resolved_warning_id": outcome.resolved_warning_id,
        "auto_overturned_appeal_id": outcome.auto_overturned_appeal.as_ref().map(|a| a.id),
    }));
    if let Some(uid) = target_uid {
        void_entry = void_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, void_entry).await;

    let mut enriched = enrich_mod_log_rows(&state, gid, vec![voided]).await;
    Ok(Json(VoidCaseResponse {
        case: enriched.remove(0),
        penalty_now: reversal.now,
        reversal_status: reversal.note().map(str::to_string),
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
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<AppealsListQuery>,
) -> Result<Json<StaffAppealsListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total) =
        moderation_cases::list_appeals(&state.pool, gid, query.status.as_deref(), limit, offset)
            .await
            .map_err(map_case_error)?;
    let appeals = enrich_appeals(&state, gid, &staff, rows).await?;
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
    /// What became of the penalty, if the appeal was accepted.
    pub penalty_now: Option<PenaltyNow>,
    /// What to tell whoever decided about the penalty, if there is anything to tell.
    pub reversal_status: Option<String>,
    pub dm_sent: bool,
}

pub async fn resolve_staff_appeal(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(appeal_id): Path<i64>,
    Json(payload): Json<ResolveAppealRequest>,
) -> Result<Json<ResolveAppealResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let guild_id = GuildId::new(gid);

    let (existing, target_uid, effective_orig_mod_id) =
        moderation_cases::get_appeal_with_case_target(&state.pool, gid, appeal_id)
            .await
            .map_err(map_case_error)?
            .ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("Appeal #{appeal_id} was not found."),
                )
            })?;
    if existing.result() != AppealResult::Waiting {
        return Err(map_case_error(existing.already_closed()));
    }
    // It's checked again when the decision is saved.
    moderation_cases::check_not_involved(staff_uid, target_uid, effective_orig_mod_id)
        .map_err(|why| ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", why))?;

    let clean_status = payload.status.trim().to_ascii_lowercase();
    let will_reverse =
        clean_status == "overturned" && payload.reverse_action && target_uid.is_some();
    let takes_back = match clean_status.as_str() {
        "overturned" | "reduced" => TakesBack::ByAppeal,
        _ => TakesBack::Nothing,
    };

    let handle = verify_case_action_authority(
        &state,
        guild_id,
        &staff,
        staff_uid,
        target_uid,
        effective_orig_mod_id,
        &existing.action,
        will_reverse,
        takes_back,
        false,
    )
    .await?;

    let details = AppealDetails::load(&state, gid, &[existing.case_id]).await?;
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

    let reversal = if resolved.result() == AppealResult::Accepted {
        let penalty = CasePenalty {
            guild_id,
            case_id: resolved.case_id,
            action: &resolved.action,
            member: target_uid.map(UserId::new),
        };
        Some(if payload.reverse_action {
            let why = format!("Appeal #{appeal_id} was accepted");
            penalty.lift(&state, &why).await
        } else {
            penalty.look(&state).await
        })
    } else {
        None
    };

    let mut dm_sent = false;
    if let Some(handle) = &handle {
        if payload.dm_user {
            let notice = AppealNotice {
                appeal: &resolved,
                penalty: reversal.as_ref().map(|reversal| reversal.now),
            };
            dm_sent = notice.send(&handle.http, &state).await;
        }
        let decided_by = format_staff_actor(&staff.display_name, staff_uid);
        announce_decision(
            &handle.http,
            &state,
            &resolved,
            decided_by,
            reversal.as_ref(),
        )
        .await;
    }

    let mut appeal_entry = super::audit_log::staff_audit_entry(
        &staff,
        gid,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.appeal_resolved",
        format!(
            "Appeal #{} about Case #{}: {}",
            resolved.id,
            resolved.case_id,
            resolved.result().label()
        ),
    )
    .target(
        db::admin_audit::AuditTargetType::Appeal,
        resolved.id,
        format!("Appeal #{}", resolved.id),
    )
    .details(serde_json::json!({
        "appeal_id": resolved.id,
        "case_id": resolved.case_id,
        "status": resolved.status,
        "reversal_status": reversal.as_ref().map(|reversal| &reversal.for_staff),
        "dm_sent": dm_sent,
    }));
    if let Some(uid) = target_uid {
        appeal_entry = appeal_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, appeal_entry).await;

    let mut enriched = describe_appeals(&state, gid, &staff, &details, vec![resolved]).await;
    Ok(Json(ResolveAppealResponse {
        appeal: enriched.remove(0),
        penalty_now: reversal.as_ref().map(|reversal| reversal.now),
        reversal_status: reversal
            .as_ref()
            .and_then(Reversal::note)
            .map(str::to_string),
        dm_sent,
    }))
}

// ── Temporary Bans (`ModeratorAuth`) ────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct TempBanDto {
    pub confirmation_pending: bool,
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

async fn enrich_temp_bans(
    state: &AppState,
    guild_id: u64,
    rows: Vec<TempBanRow>,
) -> Vec<TempBanDto> {
    let mut uids = HashSet::new();
    for r in &rows {
        if let Some(id) = from_db_id(r.user_id) {
            uids.insert(id.get());
        }
        if let Some(id) = from_db_id(r.moderator_id) {
            uids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &uids, &HashSet::new()).await;
    rows.into_iter()
        .map(|r| TempBanDto {
            confirmation_pending: r.confirmation_pending,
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
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<TempBansListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let rows = moderation_cases::list_active_temp_bans(&state.pool, gid)
        .await
        .map_err(map_case_error)?;
    let temp_bans = enrich_temp_bans(&state, gid, rows).await;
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
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?
        .get();
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    // Verify an active temporary ban exists BEFORE touching Discord so permanent bans cannot be lifted here.
    let active_tb = moderation_cases::get_active_temp_ban(&state.pool, gid, uid)
        .await
        .map_err(map_case_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                "No active temporary ban was found for that user.",
            )
        })?;

    // Require live Discord bot connection so DB and Discord stay synchronized.
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot_offline",
            "Discord bot is offline; cannot lift the temporary ban right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    // Fail-closed live Discord BAN_MEMBERS / Administrator / Owner verification.
    verify_actor_ban_permission(&handle, &state, guild_id, &staff, staff_uid)?;

    let should_remove = crate::bot::moderation::verify_temp_ban_lift(
        &state,
        guild_id,
        UserId::new(uid),
        active_tb.id,
    )
    .await
    .map_err(|msg| ApiError::with_code(StatusCode::CONFLICT, "ban_changed", msg))?;
    let discord_status = if !should_remove {
        "Already unbanned in Discord".to_owned()
    } else {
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
    };

    let lifted = moderation_cases::mark_temp_ban_lifted_by_id(
        &state.pool,
        gid,
        active_tb.id,
        &format!("Lifted early by {} via dashboard", staff.display_name),
    )
    .await
    .map_err(map_case_error)?;

    // Always record audit trail and #mod-log card once Discord unban succeeded.
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "unban",
        Some(uid),
        None,
        staff_uid,
        &format!(
            "Temporary ban #{} lifted early via dashboard ({discord_status})",
            active_tb.id
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.temp_ban_lifted",
            format!("Lifted temporary ban #{} early", active_tb.id),
        )
        .target_member(uid, format!("User {uid}"))
        .details(serde_json::json!({
            "temp_ban_id": active_tb.id,
            "case_id": active_tb.case_id,
            "discord_status": discord_status,
        })),
    )
    .await;

    let mut card = ModLogCard::new(
        "🔓 Temporary Ban Lifted Early (Dashboard)",
        Color::DARK_GREEN,
    )
    .field("User", format!("<@{uid}> (`{uid}`)"))
    .field(
        "Lifted By",
        format_staff_actor(&staff.display_name, staff_uid),
    )
    .field("Discord Status", &discord_status);
    if let Some(cid) = active_tb.case_id {
        card = card.field("Original Case", format!("#{cid}"));
    }
    card = card.block("Original Ban Reason", &active_tb.reason);
    send_mod_log_v2(&handle.http, &state, guild_id, card).await;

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
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<ModerationTemplatesListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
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
    let gid = staff.require_guild_id()?;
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
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "template_created",
        None,
        None,
        staff_uid,
        &format!(
            "Created moderation template #{} `{}` ({} / {})",
            row.id, row.name, row.action, row.track
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.template_created",
            format!("Created moderation template \"{}\"", row.name),
        )
        .target(
            db::admin_audit::AuditTargetType::Template,
            row.id,
            &row.name,
        )
        .details(serde_json::json!({
            "template_id": row.id,
            "action": row.action,
            "track": row.track,
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_moderation_template(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(template_id): Path<i64>,
    Json(payload): Json<UpsertTemplateRequest>,
) -> Result<Json<ModerationTemplateRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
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
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "template_updated",
        None,
        None,
        staff_uid,
        &format!(
            "Updated moderation template #{} `{}` ({} / {})",
            row.id, row.name, row.action, row.track
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.template_updated",
            format!("Updated moderation template \"{}\"", row.name),
        )
        .target(
            db::admin_audit::AuditTargetType::Template,
            row.id,
            &row.name,
        )
        .details(serde_json::json!({
            "template_id": row.id,
            "action": row.action,
            "track": row.track,
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_moderation_template(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(template_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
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
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "template_deleted",
        None,
        None,
        staff_uid,
        &format!("Deleted moderation template #{template_id}"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.template_deleted",
            format!("Deleted moderation template #{template_id}"),
        )
        .target(
            db::admin_audit::AuditTargetType::Template,
            template_id,
            format!("Template #{template_id}"),
        ),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
