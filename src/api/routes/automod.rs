use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, Permissions, UserId};

use super::default_true;
use super::flags::format_staff_actor;
use super::validate_snowflake_vec;
use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, StaffSession};
use crate::bot::automod::engine::{
    MessageEvalContext, NormalizedMessage, RuleMatch, evaluate_rules,
};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::db::automod::{
    self, AutomodEligibleRuleRow, AutomodError, AutomodProposalRow, AutomodRuleInput,
    AutomodRuleRow, CreateAutomodProposalInput, EscalationTierInput, EscalationTierRow,
    MemberEscalationSummary, ProposalEnactment, RaidModeRow,
};
use crate::serde_snowflake::{self, normalize_reason, parse_snowflake};
use crate::state::AppState;

const MAX_TEST_AUTOMOD_CONTENT_CHARS: usize = 4_000;

fn required_perm_for_automod_action(action: &str) -> Option<(Permissions, &'static str)> {
    match action {
        "ban" => Some((
            Permissions::BAN_MEMBERS,
            "Administrator or Discord Ban Members permission is required to enforce a `ban` automod rule.",
        )),
        "kick" => Some((
            Permissions::KICK_MEMBERS,
            "Administrator or Discord Kick Members permission is required to enforce a `kick` automod rule.",
        )),
        "timeout" => Some((
            Permissions::MODERATE_MEMBERS,
            "Administrator or Discord Moderate Members permission is required to enforce a `timeout` automod rule.",
        )),
        _ => None,
    }
}

fn is_admin_or_owner(state: &AppState, staff: &StaffSession, staff_uid: u64) -> bool {
    let is_local_bypass =
        staff.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    staff.capabilities.is_admin
        || is_local_bypass
        || staff.is_bot_owner
        || state.config.is_bot_owner(staff_uid)
}

fn staff_actor_name(staff: &StaffSession) -> String {
    let raw = if !staff.display_name.trim().is_empty() {
        &staff.display_name
    } else {
        &staff.username
    };
    let clean = db::privacy::sanitize_control_chars(raw);
    if clean.is_empty() {
        "Staff".to_string()
    } else {
        serde_snowflake::truncate_chars(&clean, 100)
    }
}

fn staff_role_label(state: &AppState, staff: &StaffSession, staff_uid: u64) -> &'static str {
    if is_admin_or_owner(state, staff, staff_uid) {
        "admin"
    } else if staff.capabilities.is_moderator {
        "moderator"
    } else if staff.capabilities.is_welcome_wagon {
        "welcome_wagon"
    } else {
        "staff"
    }
}

/// Fail-closed authority check for creating, editing, deleting, promoting, or approving a
/// destructive (`timeout`/`kick`/`ban`) automod rule at `enforce` tier.
///
/// Only local loopback dev bypass and configured Bot Owners may skip the live Discord guild
/// permission check (`guild.owner_id`, `ADMINISTRATOR`, or the matching `BAN_MEMBERS` /
/// `KICK_MEMBERS` / `MODERATE_MEMBERS` permission). `MANAGE_GUILD`-only admins (`is_admin`)
/// MUST NOT bypass this check (`SEC-02`).
pub(crate) async fn verify_automod_enforce_authority(
    state: &AppState,
    gid: u64,
    staff: &StaffSession,
    staff_uid: u64,
    action: &str,
) -> Result<(), ApiError> {
    let Some((needed_perm, err_msg)) = required_perm_for_automod_action(action) else {
        return Ok(());
    };
    let is_local_bypass =
        staff.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    if is_local_bypass || staff.is_bot_owner || state.config.is_bot_owner(staff_uid) {
        return Ok(());
    }
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            err_msg,
        ));
    };
    let Some(actor_nz) = std::num::NonZeroU64::new(staff_uid) else {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Could not verify your live Discord permissions right now.",
        ));
    };
    let guild_id = GuildId::new(gid);
    let actor_id = UserId::new(actor_nz.get());

    enum CachePermCheck {
        Allowed,
        Denied(&'static str),
        MemberMissing,
        GuildMissing,
    }

    let cached_check = match handle.cache.guild(guild_id) {
        Some(guild) => match guild.members.get(&actor_id) {
            Some(member) => {
                let perms = guild.member_permissions(member);
                if guild.owner_id == actor_id
                    || perms.administrator()
                    || perms.contains(needed_perm)
                {
                    CachePermCheck::Allowed
                } else {
                    CachePermCheck::Denied(err_msg)
                }
            }
            None => CachePermCheck::MemberMissing,
        },
        None => CachePermCheck::GuildMissing,
    };

    match cached_check {
        CachePermCheck::Allowed => Ok(()),
        CachePermCheck::Denied(msg) => {
            Err(ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", msg))
        }
        CachePermCheck::GuildMissing => Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "cache_unavailable",
            "Server role cache is temporarily unavailable. Please try again in a moment.",
        )),
        CachePermCheck::MemberMissing => {
            // Cache miss for the actor member: fall back to a live Discord REST lookup and
            // recompute guild permissions against the cached guild roles (fail closed on error).
            let Ok(live_member) = handle.http.get_member(guild_id, actor_id).await else {
                return Err(ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "Could not verify your live Discord permissions right now.",
                ));
            };
            let rest_check = handle.cache.guild(guild_id).map(|guild| {
                let perms = guild.member_permissions(&live_member);
                guild.owner_id == actor_id || perms.administrator() || perms.contains(needed_perm)
            });
            match rest_check {
                Some(true) => Ok(()),
                Some(false) => Err(ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    err_msg,
                )),
                None => Err(ApiError::with_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "cache_unavailable",
                    "Server role cache is temporarily unavailable. Please try again in a moment.",
                )),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn log_automod_audit(
    state: &AppState,
    gid: u64,
    action: &str,
    staff: &StaffSession,
    staff_uid: u64,
    card_title: &str,
    card_color: Color,
    summary: &str,
) {
    let _ = db::moderation::record_action(&state.pool, gid, action, None, None, staff_uid, summary)
        .await;

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new(card_title, card_color)
            .field("Staff", format_staff_actor(&staff.display_name, staff_uid))
            .block("Details", summary);
        send_mod_log_v2(&handle.http, state, GuildId::new(gid), card).await;
    }
}

fn map_automod_error(err: AutomodError) -> ApiError {
    match err {
        AutomodError::Validation(msg) => {
            ApiError::with_code(StatusCode::BAD_REQUEST, "validation", msg)
        }
        AutomodError::NotFound(msg) => ApiError::with_code(StatusCode::NOT_FOUND, "not_found", msg),
        AutomodError::Conflict(msg) => ApiError::with_code(StatusCode::CONFLICT, "conflict", msg),
        AutomodError::Database(msg) => super::internal_db_error("automod", msg),
    }
}

// ── Automod Rules CRUD, Promotion & Live Dry-Run Tester ─────────────────────

#[derive(Debug, Serialize)]
pub struct AutomodRuleDto {
    pub id: i64,
    pub name: String,
    pub rule_type: String,
    pub pattern: String,
    pub config: serde_json::Value,
    pub tier: String,
    pub action: String,
    pub action_duration_minutes: Option<i64>,
    pub track: String,
    pub exempt_channel_ids: Vec<String>,
    pub exempt_role_ids: Vec<String>,
    pub enabled: bool,
    pub hit_count: i64,
    pub last_triggered_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
}

impl From<AutomodRuleRow> for AutomodRuleDto {
    fn from(r: AutomodRuleRow) -> Self {
        let config = r.parsed_config();
        let exempt_channel_ids = serde_json::from_str(&r.exempt_channel_ids).unwrap_or_default();
        let exempt_role_ids = serde_json::from_str(&r.exempt_role_ids).unwrap_or_default();
        Self {
            id: r.id,
            name: r.name,
            rule_type: r.rule_type,
            pattern: r.pattern,
            config,
            tier: r.tier,
            action: r.action,
            action_duration_minutes: r.action_duration_minutes,
            track: r.track,
            exempt_channel_ids,
            exempt_role_ids,
            enabled: r.enabled,
            hit_count: r.hit_count,
            last_triggered_at: r.last_triggered_at,
            created_by: r.created_by.to_string(),
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AutomodRulesListResponse {
    pub rules: Vec<AutomodRuleDto>,
}

fn default_shadow_tier() -> String {
    "shadow".to_string()
}

fn default_warn_action() -> String {
    "warn".to_string()
}

fn default_content_track() -> String {
    "content".to_string()
}

fn default_empty_object() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertAutomodRuleRequest {
    pub name: String,
    pub rule_type: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default = "default_empty_object")]
    pub config: serde_json::Value,
    #[serde(default = "default_shadow_tier")]
    pub tier: String,
    #[serde(default = "default_warn_action")]
    pub action: String,
    pub action_duration_minutes: Option<i64>,
    #[serde(default = "default_content_track")]
    pub track: String,
    #[serde(default)]
    pub exempt_channel_ids: Vec<String>,
    #[serde(default)]
    pub exempt_role_ids: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn build_rule_input(payload: UpsertAutomodRuleRequest) -> Result<AutomodRuleInput, ApiError> {
    let exempt_channel_ids =
        validate_snowflake_vec(&payload.exempt_channel_ids, "exempt_channel_ids")?;
    let exempt_role_ids = validate_snowflake_vec(&payload.exempt_role_ids, "exempt_role_ids")?;
    Ok(AutomodRuleInput {
        name: payload.name,
        rule_type: payload.rule_type,
        pattern: payload.pattern,
        config_json: payload.config,
        tier: payload.tier,
        action: payload.action,
        action_duration_minutes: payload.action_duration_minutes,
        track: payload.track,
        exempt_channel_ids,
        exempt_role_ids,
        enabled: payload.enabled,
    })
}

pub async fn list_automod_rules(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<AutomodRulesListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let rows = automod::list_rules(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(AutomodRulesListResponse {
        rules: rows.into_iter().map(AutomodRuleDto::from).collect(),
    }))
}

pub async fn create_automod_rule(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertAutomodRuleRequest>,
) -> Result<(StatusCode, Json<AutomodRuleDto>), ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let input = build_rule_input(payload)?;

    let req_tier = input.tier.trim().to_ascii_lowercase();
    let req_action = input.action.trim().to_ascii_lowercase();
    if !is_admin_or_owner(&state, &staff, staff_uid) && req_tier != "shadow" {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only server Administrators can create automod rules in `soft` or `enforce` mode. Create the rule in `shadow` mode or submit a rule proposal for Admin review.",
        ));
    }
    if req_tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &req_action).await?;
    }

    let row = automod::create_rule(&state.pool, gid, staff_uid, &input)
        .await
        .map_err(map_automod_error)?;
    crate::bot::automod::invalidate_automod_rules_cache(gid);

    let summary = format!(
        "Created automod rule #{} `{}` (type `{}`, tier `{}`, action `{}`, enabled `{}`)",
        row.id, row.name, row.rule_type, row.tier, row.action, row.enabled
    );
    log_automod_audit(
        &state,
        gid,
        "automod_rule_created",
        &staff,
        staff_uid,
        "🛡️ Automod Rule Created (Dashboard)",
        Color::BLURPLE,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.rule_created",
            &summary,
        )
        .target(db::admin_audit::AuditTargetType::Rule, row.id, &row.name)
        .details(serde_json::json!({
            "rule_id": row.id,
            "rule_type": row.rule_type,
            "tier": row.tier,
            "action": row.action,
            "enabled": row.enabled,
        })),
    )
    .await;

    Ok((StatusCode::CREATED, Json(AutomodRuleDto::from(row))))
}

pub async fn update_automod_rule(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
    Json(payload): Json<UpsertAutomodRuleRequest>,
) -> Result<Json<AutomodRuleDto>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let input = build_rule_input(payload)?;

    let existing = automod::get_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Automod rule #{rule_id} was not found."),
            )
        })?;

    let req_tier = input.tier.trim().to_ascii_lowercase();
    let req_action = input.action.trim().to_ascii_lowercase();
    let is_admin = is_admin_or_owner(&state, &staff, staff_uid);
    if !is_admin && (existing.tier != "shadow" || req_tier != "shadow") {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only server Administrators can modify `soft` or `enforce` automod rules or move a rule out of `shadow` mode. Submit a rule proposal for Admin review instead.",
        ));
    }
    if existing.tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &existing.action).await?;
    }
    if req_tier == "enforce" && (existing.tier != "enforce" || req_action != existing.action) {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &req_action).await?;
    }

    let row = automod::update_rule_with_tier_guard(
        &state.pool,
        gid,
        rule_id,
        &input,
        (!is_admin).then_some("shadow"),
    )
    .await
    .map_err(map_automod_error)?;
    crate::bot::automod::invalidate_automod_rules_cache(gid);

    let summary = format!(
        "Updated automod rule #{} `{}` (type `{}`, tier `{}`, action `{}`, enabled `{}`)",
        row.id, row.name, row.rule_type, row.tier, row.action, row.enabled
    );
    log_automod_audit(
        &state,
        gid,
        "automod_rule_updated",
        &staff,
        staff_uid,
        "🛡️ Automod Rule Updated (Dashboard)",
        Color::GOLD,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.rule_updated",
            &summary,
        )
        .target(db::admin_audit::AuditTargetType::Rule, row.id, &row.name)
        .details(serde_json::json!({
            "rule_id": row.id,
            "rule_type": row.rule_type,
            "tier": row.tier,
            "action": row.action,
            "enabled": row.enabled,
        })),
    )
    .await;

    Ok(Json(AutomodRuleDto::from(row)))
}

pub async fn delete_automod_rule(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let existing = automod::get_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Automod rule #{rule_id} was not found."),
            )
        })?;
    let is_admin = is_admin_or_owner(&state, &staff, staff_uid);
    if !is_admin && existing.tier != "shadow" {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only server Administrators can delete `soft` or `enforce` automod rules.",
        ));
    }
    if existing.tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &existing.action).await?;
    }
    let deleted = automod::delete_rule_with_tier_guard(
        &state.pool,
        gid,
        rule_id,
        (!is_admin).then_some("shadow"),
    )
    .await
    .map_err(map_automod_error)?;
    if !deleted {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Automod rule #{rule_id} was not found."),
        ));
    }
    crate::bot::automod::invalidate_automod_rules_cache(gid);

    let summary = format!(
        "Deleted automod rule #{rule_id} `{}` (tier `{}`, action `{}`)",
        existing.name, existing.tier, existing.action
    );
    log_automod_audit(
        &state,
        gid,
        "automod_rule_deleted",
        &staff,
        staff_uid,
        "🗑️ Automod Rule Deleted (Dashboard)",
        Color::DARK_GREY,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.rule_deleted",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Rule,
            rule_id,
            &existing.name,
        )
        .details(serde_json::json!({
            "rule_id": rule_id,
            "tier": existing.tier,
            "action": existing.action,
        })),
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}

pub async fn promote_automod_rule(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
) -> Result<Json<AutomodRuleDto>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let existing = automod::get_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Automod rule #{rule_id} was not found."),
            )
        })?;
    if existing.tier == "soft" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &existing.action).await?;
    }

    let row = automod::promote_rule_from_tier(&state.pool, gid, rule_id, &existing.tier)
        .await
        .map_err(map_automod_error)?;
    crate::bot::automod::invalidate_automod_rules_cache(gid);

    let summary = format!(
        "Promoted automod rule `{}` (#{rule_id}) from `{}` to `{}` (action `{}`)",
        row.name, existing.tier, row.tier, row.action
    );
    log_automod_audit(
        &state,
        gid,
        "automod_rule_promoted",
        &staff,
        staff_uid,
        "🚀 Automod Rule Promoted (Dashboard)",
        if row.tier == "enforce" {
            Color::ORANGE
        } else {
            Color::BLURPLE
        },
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.rule_promoted",
            &summary,
        )
        .target(db::admin_audit::AuditTargetType::Rule, row.id, &row.name)
        .details(serde_json::json!({
            "rule_id": row.id,
            "previous_tier": existing.tier,
            "tier": row.tier,
            "action": row.action,
        })),
    )
    .await;

    Ok(Json(AutomodRuleDto::from(row)))
}

#[derive(Debug, Deserialize)]
pub struct TestAutomodRequest {
    pub content: String,
    #[serde(default)]
    pub mention_count: usize,
    pub channel_id: Option<String>,
    #[serde(default)]
    pub role_ids: Vec<String>,
    #[serde(default = "default_one_msg")]
    pub simulated_recent_messages: usize,
}

fn default_one_msg() -> usize {
    1
}

#[derive(Debug, Serialize)]
pub struct TestAutomodResponse {
    pub normalized: NormalizedMessage,
    pub matches: Vec<RuleMatch>,
}

pub async fn test_automod_rules(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestAutomodRequest>,
) -> Result<Json<TestAutomodResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    if payload.content.chars().count() > MAX_TEST_AUTOMOD_CONTENT_CHARS {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            format!(
                "Test message content cannot exceed {MAX_TEST_AUTOMOD_CONTENT_CHARS} characters."
            ),
        ));
    }
    let rules = automod::list_enabled_rules(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    let channel_id = payload
        .channel_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            parse_snowflake(s)
                .map(|n| n.get())
                .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, format!("channel_id: {m}")))
        })
        .transpose()?;
    let role_ids: Vec<u64> = validate_snowflake_vec(&payload.role_ids, "role_ids")?
        .into_iter()
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    let sim_count = payload.simulated_recent_messages.max(1);
    let counter = |_window: u64| sim_count;
    let ctx = MessageEvalContext {
        raw_content: &payload.content,
        mention_count: payload.mention_count,
        channel_id,
        parent_channel_id: None,
        category_id: None,
        role_ids: &role_ids,
        spam_window_counts: &counter,
    };
    let (normalized, matches) = evaluate_rules(&rules, &ctx);
    Ok(Json(TestAutomodResponse {
        normalized,
        matches,
    }))
}

// ── Advisory Escalation Ladder CRUD & User Preview ──────────────────────────

#[derive(Debug, Serialize)]
pub struct EscalationTiersListResponse {
    pub tiers: Vec<EscalationTierRow>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertEscalationTierRequest {
    pub track: String,
    pub tier_order: i64,
    pub severity_threshold: f64,
    pub recommended_action: String,
    pub duration_minutes: Option<i64>,
    pub label: String,
}

pub async fn list_escalation_tiers_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<EscalationTiersListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let tiers = automod::list_escalation_tiers(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(EscalationTiersListResponse { tiers }))
}

pub async fn create_escalation_tier_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertEscalationTierRequest>,
) -> Result<(StatusCode, Json<EscalationTierRow>), ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = automod::create_escalation_tier(
        &state.pool,
        gid,
        &EscalationTierInput {
            track: payload.track,
            tier_order: payload.tier_order,
            severity_threshold: payload.severity_threshold,
            recommended_action: payload.recommended_action,
            duration_minutes: payload.duration_minutes,
            label: payload.label,
        },
    )
    .await
    .map_err(map_automod_error)?;
    let summary = format!(
        "Created escalation tier #{} `{}` (track `{}`, order {}, threshold {}, action `{}`)",
        row.id,
        row.label,
        row.track,
        row.tier_order,
        row.severity_threshold,
        row.recommended_action
    );
    log_automod_audit(
        &state,
        gid,
        "escalation_tier_created",
        &staff,
        staff_uid,
        "📈 Escalation Tier Created (Dashboard)",
        Color::BLURPLE,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.escalation_tier_created",
            &summary,
        )
        .target(db::admin_audit::AuditTargetType::Tier, row.id, &row.label)
        .details(serde_json::json!({
            "tier_id": row.id,
            "track": row.track,
            "tier_order": row.tier_order,
            "severity_threshold": row.severity_threshold,
            "recommended_action": row.recommended_action,
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_escalation_tier_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(tier_id): Path<i64>,
    Json(payload): Json<UpsertEscalationTierRequest>,
) -> Result<Json<EscalationTierRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = automod::update_escalation_tier(
        &state.pool,
        gid,
        tier_id,
        &EscalationTierInput {
            track: payload.track,
            tier_order: payload.tier_order,
            severity_threshold: payload.severity_threshold,
            recommended_action: payload.recommended_action,
            duration_minutes: payload.duration_minutes,
            label: payload.label,
        },
    )
    .await
    .map_err(map_automod_error)?;
    let summary = format!(
        "Updated escalation tier #{} `{}` (track `{}`, order {}, threshold {}, action `{}`)",
        row.id,
        row.label,
        row.track,
        row.tier_order,
        row.severity_threshold,
        row.recommended_action
    );
    log_automod_audit(
        &state,
        gid,
        "escalation_tier_updated",
        &staff,
        staff_uid,
        "📈 Escalation Tier Updated (Dashboard)",
        Color::GOLD,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.escalation_tier_updated",
            &summary,
        )
        .target(db::admin_audit::AuditTargetType::Tier, row.id, &row.label)
        .details(serde_json::json!({
            "tier_id": row.id,
            "track": row.track,
            "tier_order": row.tier_order,
            "severity_threshold": row.severity_threshold,
            "recommended_action": row.recommended_action,
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_escalation_tier_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(tier_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let deleted = automod::delete_escalation_tier(&state.pool, gid, tier_id)
        .await
        .map_err(map_automod_error)?;
    if !deleted {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Escalation tier #{tier_id} was not found."),
        ));
    }
    let summary = format!("Deleted escalation tier #{tier_id}");
    log_automod_audit(
        &state,
        gid,
        "escalation_tier_deleted",
        &staff,
        staff_uid,
        "🗑️ Escalation Tier Deleted (Dashboard)",
        Color::DARK_GREY,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.escalation_tier_deleted",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Tier,
            tier_id,
            format!("Tier #{tier_id}"),
        ),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_user_escalation_preview(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(user_id_str): Path<String>,
) -> Result<Json<MemberEscalationSummary>, ApiError> {
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?
        .get();
    let summary = automod::compute_member_escalation_summary(&state.pool, gid, uid)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(summary))
}

// ── Raid Mode API ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ActivateRaidModeRequest {
    #[serde(default = "default_raid_duration")]
    pub duration_minutes: i64,
    pub reason: Option<String>,
    #[serde(default)]
    pub slowmode_seconds: i64,
    #[serde(default = "default_true")]
    pub alert_on_join: bool,
}

fn default_raid_duration() -> i64 {
    30
}

#[derive(Debug, Deserialize, Default)]
pub struct DeactivateRaidModeRequest {
    pub reason: Option<String>,
}

pub async fn get_raid_mode_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<RaidModeRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    // Opportunistically expire if overdue before returning live state, restoring slowmode & logging.
    if let Ok(Some(prev)) = automod::expire_raid_mode_if_due(&state.pool, gid).await {
        crate::bot::automod::clear_raid_alert_tracker(gid);
        let mut restored_channels = 0usize;
        let mut restore_failed = 0usize;
        let handle_opt = state.discord_handle().await;
        if let Some(ref handle) = handle_opt {
            (restored_channels, restore_failed) = crate::bot::automod::restore_raid_mode_slowmode(
                &handle.http,
                &handle.cache,
                &state,
                GuildId::new(gid),
                prev.slowmode_seconds,
            )
            .await;
        }
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "raid_mode_off",
            None,
            None,
            0,
            "Raid Mode expired automatically",
        )
        .await;
        db::admin_audit::record(
            &state.pool,
            db::admin_audit::AuditEntry::new(
                gid,
                db::admin_audit::AuditCategory::Automod,
                "automod.raid_mode_expired",
                "Raid Mode expired automatically",
            )
            .system_actor()
            .target(db::admin_audit::AuditTargetType::Guild, gid, "Raid Mode")
            .details(serde_json::json!({
                "previous_reason": prev.reason.as_deref().unwrap_or("Emergency protection"),
                "previous_slowmode_seconds": prev.slowmode_seconds,
                "slowmode_channels_restored": restored_channels,
                "slowmode_channels_restore_failed": restore_failed,
            })),
        )
        .await;
        if let Some(handle) = handle_opt {
            let mut card = ModLogCard::new("⏳ Raid Mode Expired Automatically", Color::DARK_GREEN);
            if restored_channels > 0 {
                card = card.field(
                    "Slowmode Restored",
                    format!("{restored_channels} channel(s)"),
                );
            }
            card = card.block(
                "Previous Reason",
                prev.reason.as_deref().unwrap_or("Emergency protection"),
            );
            send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
        }
    }
    let row = automod::get_raid_mode(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(row))
}

pub async fn activate_raid_mode_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<ActivateRaidModeRequest>,
) -> Result<Json<RaidModeRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = automod::activate_raid_mode(
        &state.pool,
        gid,
        staff_uid,
        payload.duration_minutes,
        payload.reason.as_deref(),
        payload.slowmode_seconds,
        payload.alert_on_join,
    )
    .await
    .map_err(map_automod_error)?;

    let handle_opt = state.discord_handle().await;
    let (slowmode_applied, slowmode_failed) = if let Some(ref handle) = handle_opt {
        crate::bot::automod::apply_raid_mode_slowmode(
            &handle.http,
            &handle.cache,
            &state,
            GuildId::new(gid),
            updated.slowmode_seconds,
        )
        .await
    } else {
        (0, 0)
    };

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "raid_mode_on",
        None,
        None,
        staff_uid,
        &format!(
            "Activated Raid Mode via dashboard for {}m: {}",
            payload.duration_minutes,
            updated.reason.as_deref().unwrap_or("Emergency protection")
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.raid_mode_activated",
            format!(
                "Activated Raid Mode for {} minutes",
                payload.duration_minutes
            ),
        )
        .target(db::admin_audit::AuditTargetType::Guild, gid, "Raid Mode")
        .details(serde_json::json!({
            "duration_minutes": payload.duration_minutes,
            "slowmode_seconds": updated.slowmode_seconds,
            "slowmode_channels_updated": slowmode_applied,
            "slowmode_channels_failed": slowmode_failed,
            "alert_on_join": updated.alert_on_join,
        })),
    )
    .await;

    if let Some(handle) = handle_opt {
        let mut card = ModLogCard::new("🚨 Raid Mode ACTIVATED (Dashboard)", Color::DARK_RED)
            .field(
                "Activated By",
                format_staff_actor(&staff.display_name, staff_uid),
            )
            .field("Duration", format!("{} minutes", payload.duration_minutes))
            .field(
                "Join Alerts",
                if updated.alert_on_join {
                    "Enabled"
                } else {
                    "Disabled"
                },
            );
        if updated.slowmode_seconds > 0 {
            card = card.field(
                "Public Slowmode",
                format!(
                    "{}s ({slowmode_applied} channel(s) updated)",
                    updated.slowmode_seconds
                ),
            );
        }
        card = card.block(
            "Reason",
            updated.reason.as_deref().unwrap_or("Emergency protection"),
        );
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    Ok(Json(updated))
}

pub async fn deactivate_raid_mode_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<RaidModeRow>, ApiError> {
    let payload: DeactivateRaidModeRequest = if body.is_empty() {
        DeactivateRaidModeRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let deact = automod::deactivate_raid_mode(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    crate::bot::automod::clear_raid_alert_tracker(gid);
    if !deact.was_active {
        return Ok(Json(deact.row));
    }

    let handle_opt = state.discord_handle().await;
    let (restored_channels, restore_failed) = if let Some(ref handle) = handle_opt {
        crate::bot::automod::restore_raid_mode_slowmode(
            &handle.http,
            &handle.cache,
            &state,
            GuildId::new(gid),
            deact.previous_slowmode_seconds,
        )
        .await
    } else {
        (0, 0)
    };

    let note = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| "Deactivated manually via dashboard".to_string());

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "raid_mode_off",
        None,
        None,
        staff_uid,
        &note,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.raid_mode_deactivated",
            "Deactivated Raid Mode",
        )
        .target(db::admin_audit::AuditTargetType::Guild, gid, "Raid Mode")
        .details(serde_json::json!({
            "reason": note,
            "slowmode_channels_restored": restored_channels,
            "slowmode_channels_restore_failed": restore_failed,
        })),
    )
    .await;

    if let Some(handle) = handle_opt {
        let mut card = ModLogCard::new("✅ Raid Mode Deactivated (Dashboard)", Color::DARK_GREEN)
            .field(
                "Deactivated By",
                format_staff_actor(&staff.display_name, staff_uid),
            );
        if restored_channels > 0 {
            card = card.field(
                "Slowmode Restored",
                format!("{restored_channels} channel(s)"),
            );
        }
        card = card.block("Note", &note);
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    Ok(Json(deact.row))
}

// ── Staff Automod Rule & Promotion Proposals Queue (Decision 6B) ────────────

#[derive(Debug, Clone, Serialize)]
pub struct AutomodProposalDto {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub proposal_kind: String,
    pub target_rule_id: Option<i64>,
    pub target_rule_name: Option<String>,
    pub proposed_tier: String,
    pub rule_payload: Option<serde_json::Value>,
    pub rationale: String,
    pub status: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub proposed_by: i64,
    pub proposed_by_name: String,
    pub proposed_by_role: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub reviewed_by: Option<i64>,
    pub reviewed_by_name: Option<String>,
    pub review_note: Option<String>,
    pub enacted_rule_id: Option<i64>,
    pub created_at: String,
    pub reviewed_at: Option<String>,
}

impl From<AutomodProposalRow> for AutomodProposalDto {
    fn from(r: AutomodProposalRow) -> Self {
        let rule_payload = r
            .rule_payload_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        Self {
            id: r.id,
            guild_id: r.guild_id,
            proposal_kind: r.proposal_kind,
            target_rule_id: r.target_rule_id,
            target_rule_name: r.target_rule_name,
            proposed_tier: r.proposed_tier,
            rule_payload,
            rationale: r.rationale,
            status: r.status,
            proposed_by: r.proposed_by,
            proposed_by_name: r.proposed_by_name,
            proposed_by_role: r.proposed_by_role,
            reviewed_by: r.reviewed_by,
            reviewed_by_name: r.reviewed_by_name,
            review_note: r.review_note,
            enacted_rule_id: r.enacted_rule_id,
            created_at: r.created_at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            reviewed_at: r
                .reviewed_at
                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AutomodEligibleRuleDto {
    pub id: i64,
    pub name: String,
    pub rule_type: String,
    pub tier: String,
    pub action: String,
    pub enabled: bool,
}

impl From<AutomodEligibleRuleRow> for AutomodEligibleRuleDto {
    fn from(r: AutomodEligibleRuleRow) -> Self {
        Self {
            id: r.id,
            name: r.name,
            rule_type: r.rule_type,
            tier: r.tier,
            action: r.action,
            enabled: r.enabled,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct ListAutomodProposalsQuery {
    pub status: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AutomodProposalsListResponse {
    pub proposals: Vec<AutomodProposalDto>,
    pub eligible_rules: Vec<AutomodEligibleRuleDto>,
}

#[derive(Debug, Deserialize)]
pub struct CreateAutomodProposalRequest {
    pub proposal_kind: String,
    pub target_rule_id: Option<i64>,
    pub proposed_tier: String,
    pub rule_payload: Option<UpsertAutomodRuleRequest>,
    pub rationale: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ReviewAutomodProposalRequest {
    pub review_note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApproveAutomodProposalResponse {
    pub proposal: AutomodProposalDto,
    pub rule: AutomodRuleDto,
}

#[derive(Debug, Serialize)]
pub struct AutomodProposalMutationResponse {
    pub proposal: AutomodProposalDto,
}

fn parse_optional_review_request(body: &Bytes) -> Result<ReviewAutomodProposalRequest, ApiError> {
    if body.is_empty() {
        Ok(ReviewAutomodProposalRequest::default())
    } else {
        serde_json::from_slice(body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))
    }
}

pub async fn list_automod_proposals(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<ListAutomodProposalsQuery>,
) -> Result<Json<AutomodProposalsListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let raw_status = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pending")
        .to_ascii_lowercase();
    let status_filter = match raw_status.as_str() {
        "all" => None,
        "pending" | "approved" | "rejected" | "withdrawn" => Some(raw_status.as_str()),
        _ => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                "Status filter must be pending, approved, rejected, withdrawn, or all.",
            ));
        }
    };

    let (proposals, eligible_rules) = tokio::try_join!(
        automod::list_proposals(&state.pool, gid, status_filter),
        automod::list_eligible_rules_for_proposals(&state.pool, gid),
    )
    .map_err(map_automod_error)?;

    Ok(Json(AutomodProposalsListResponse {
        proposals: proposals
            .into_iter()
            .map(AutomodProposalDto::from)
            .collect(),
        eligible_rules: eligible_rules
            .into_iter()
            .map(AutomodEligibleRuleDto::from)
            .collect(),
    }))
}

pub async fn create_automod_proposal(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateAutomodProposalRequest>,
) -> Result<(StatusCode, Json<AutomodProposalDto>), ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    if payload.proposal_kind.contains('\0')
        || payload.proposed_tier.contains('\0')
        || payload.rationale.contains('\0')
    {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            "Proposal fields cannot contain NUL bytes.",
        ));
    }

    let kind = payload.proposal_kind.trim().to_ascii_lowercase();
    let proposed_tier = payload.proposed_tier.trim().to_ascii_lowercase();
    if !automod::VALID_TIERS.contains(&proposed_tier.as_str()) {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            "Proposed tier must be shadow, soft, or enforce.",
        ));
    }

    let canonical_rule_payload = match kind.as_str() {
        "create_rule" => {
            if payload.target_rule_id.is_some() {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "validation",
                    "target_rule_id must not be set for `create_rule` proposals.",
                ));
            }
            let Some(mut rule_req) = payload.rule_payload else {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "validation",
                    "rule_payload is required for `create_rule` proposals.",
                ));
            };
            // Bind the rule payload's tier to the requested proposed_tier before validation so
            // stored proposals are always internally consistent.
            rule_req.tier = proposed_tier.clone();
            let rule_input = build_rule_input(rule_req)?;
            let canonical = automod::validate_and_canonicalize_rule_payload(&rule_input)
                .map_err(map_automod_error)?;
            Some(canonical)
        }
        "promote_rule" => {
            if payload.rule_payload.is_some() {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "validation",
                    "rule_payload must not be set for `promote_rule` proposals.",
                ));
            }
            if !payload.target_rule_id.is_some_and(|id| id > 0) {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "validation",
                    "A valid target_rule_id is required for `promote_rule` proposals.",
                ));
            }
            None
        }
        _ => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                "Proposal kind must be `create_rule` or `promote_rule`.",
            ));
        }
    };

    let actor_name = staff_actor_name(&staff);
    let actor_role = staff_role_label(&state, &staff, staff_uid);
    let row = automod::create_proposal(
        &state.pool,
        gid,
        &CreateAutomodProposalInput {
            proposal_kind: kind,
            target_rule_id: payload.target_rule_id,
            proposed_tier,
            rule_payload_json: canonical_rule_payload,
            rationale: payload.rationale,
            proposed_by: staff_uid,
            proposed_by_name: actor_name,
            proposed_by_role: actor_role.to_string(),
        },
    )
    .await
    .map_err(map_automod_error)?;

    let target_label = row
        .target_rule_name
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            row.rule_payload_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| format!("Proposal #{}", row.id));

    let summary = format!(
        "Submitted automod proposal #{} (`{}`, proposed tier `{}`)",
        row.id, row.proposal_kind, row.proposed_tier
    );
    log_automod_audit(
        &state,
        gid,
        "automod_proposal_created",
        &staff,
        staff_uid,
        "📝 Automod Proposal Submitted (Dashboard)",
        Color::BLURPLE,
        &format!("{summary}: {target_label}"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.proposal_created",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Rule,
            row.id,
            &target_label,
        )
        .details(serde_json::json!({
            "proposal_id": row.id,
            "proposal_kind": row.proposal_kind,
            "target_rule_id": row.target_rule_id,
            "proposed_tier": row.proposed_tier,
            "proposed_by_role": row.proposed_by_role,
        })),
    )
    .await;

    Ok((StatusCode::CREATED, Json(AutomodProposalDto::from(row))))
}

pub async fn approve_automod_proposal(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(proposal_id): Path<i64>,
    body: Bytes,
) -> Result<Json<ApproveAutomodProposalResponse>, ApiError> {
    let payload = parse_optional_review_request(&body)?;
    automod::validate_proposal_review_note(payload.review_note.as_deref())
        .map_err(map_automod_error)?;

    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let existing = automod::get_proposal(&state.pool, gid, proposal_id)
        .await
        .map_err(map_automod_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Automod proposal #{proposal_id} was not found."),
            )
        })?;
    if existing.status != "pending" {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "conflict",
            format!(
                "Automod proposal #{proposal_id} is already `{}` and cannot be approved.",
                existing.status
            ),
        ));
    }

    let reviewer_name = staff_actor_name(&staff);
    let (approved, enacted_rule) = match existing.proposal_kind.as_str() {
        "create_rule" => {
            let raw_payload = existing.rule_payload_json.as_deref().ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "validation",
                    "Proposal is missing its rule payload.",
                )
            })?;
            let mut rule_req: UpsertAutomodRuleRequest = serde_json::from_str(raw_payload)
                .map_err(|_| {
                    ApiError::with_code(
                        StatusCode::BAD_REQUEST,
                        "validation",
                        "Stored rule payload is invalid.",
                    )
                })?;
            rule_req.tier = existing.proposed_tier.clone();
            let rule_input = build_rule_input(rule_req)?;
            automod::validate_and_canonicalize_rule_payload(&rule_input)
                .map_err(map_automod_error)?;
            let req_action = rule_input.action.trim().to_ascii_lowercase();
            if existing.proposed_tier == "enforce" {
                verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &req_action)
                    .await?;
            }
            automod::approve_proposal(
                &state.pool,
                gid,
                proposal_id,
                staff_uid,
                &reviewer_name,
                payload.review_note.as_deref(),
                ProposalEnactment::CreateRule {
                    rule_input: &rule_input,
                },
            )
            .await
            .map_err(map_automod_error)?
        }
        "promote_rule" => {
            let target_rule_id = existing.target_rule_id.ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::CONFLICT,
                    "conflict",
                    "The target automod rule no longer exists.",
                )
            })?;
            let target_rule = automod::get_rule(&state.pool, gid, target_rule_id)
                .await
                .map_err(map_automod_error)?
                .ok_or_else(|| {
                    ApiError::with_code(
                        StatusCode::CONFLICT,
                        "conflict",
                        "The target automod rule no longer exists.",
                    )
                })?;
            let proposed_rank = automod::tier_rank(&existing.proposed_tier).unwrap_or(0);
            let current_rank = automod::tier_rank(&target_rule.tier).unwrap_or(u8::MAX);
            if proposed_rank <= current_rank {
                return Err(ApiError::with_code(
                    StatusCode::CONFLICT,
                    "conflict",
                    format!(
                        "Rule #{} is already at `{}` tier (at or above `{}`).",
                        target_rule.id, target_rule.tier, existing.proposed_tier
                    ),
                ));
            }
            if existing.proposed_tier == "enforce" {
                verify_automod_enforce_authority(
                    &state,
                    gid,
                    &staff,
                    staff_uid,
                    &target_rule.action,
                )
                .await?;
            }
            automod::approve_proposal(
                &state.pool,
                gid,
                proposal_id,
                staff_uid,
                &reviewer_name,
                payload.review_note.as_deref(),
                ProposalEnactment::PromoteRule {
                    expected_target_rule_id: target_rule_id,
                    expected_action: &target_rule.action,
                },
            )
            .await
            .map_err(map_automod_error)?
        }
        other => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                format!("Unsupported proposal kind `{other}`."),
            ));
        }
    };
    crate::bot::automod::invalidate_automod_rules_cache(gid);

    let summary = format!(
        "Approved automod proposal #{} and enacted rule #{} `{}` (tier `{}`, action `{}`)",
        approved.id, enacted_rule.id, enacted_rule.name, enacted_rule.tier, enacted_rule.action
    );
    log_automod_audit(
        &state,
        gid,
        "automod_proposal_approved",
        &staff,
        staff_uid,
        "✅ Automod Proposal Approved (Dashboard)",
        Color::DARK_GREEN,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.proposal_approved",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Rule,
            enacted_rule.id,
            &enacted_rule.name,
        )
        .details(serde_json::json!({
            "proposal_id": approved.id,
            "proposal_kind": approved.proposal_kind,
            "enacted_rule_id": enacted_rule.id,
            "tier": enacted_rule.tier,
            "action": enacted_rule.action,
        })),
    )
    .await;

    Ok(Json(ApproveAutomodProposalResponse {
        proposal: AutomodProposalDto::from(approved),
        rule: AutomodRuleDto::from(enacted_rule),
    }))
}

pub async fn reject_automod_proposal(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(proposal_id): Path<i64>,
    body: Bytes,
) -> Result<Json<AutomodProposalMutationResponse>, ApiError> {
    let payload = parse_optional_review_request(&body)?;
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let reviewer_name = staff_actor_name(&staff);

    let rejected = automod::reject_proposal(
        &state.pool,
        gid,
        proposal_id,
        staff_uid,
        &reviewer_name,
        payload.review_note.as_deref(),
    )
    .await
    .map_err(map_automod_error)?;

    let summary = format!(
        "Rejected automod proposal #{} (`{}`, proposed tier `{}`)",
        rejected.id, rejected.proposal_kind, rejected.proposed_tier
    );
    log_automod_audit(
        &state,
        gid,
        "automod_proposal_rejected",
        &staff,
        staff_uid,
        "🚫 Automod Proposal Rejected (Dashboard)",
        Color::DARK_GREY,
        &summary,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.proposal_rejected",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Rule,
            rejected.id,
            rejected
                .target_rule_name
                .as_deref()
                .unwrap_or(&format!("Proposal #{}", rejected.id)),
        )
        .details(serde_json::json!({
            "proposal_id": rejected.id,
            "proposal_kind": rejected.proposal_kind,
            "target_rule_id": rejected.target_rule_id,
            "proposed_tier": rejected.proposed_tier,
        })),
    )
    .await;

    Ok(Json(AutomodProposalMutationResponse {
        proposal: AutomodProposalDto::from(rejected),
    }))
}

pub async fn withdraw_automod_proposal(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Path(proposal_id): Path<i64>,
) -> Result<Json<AutomodProposalMutationResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let existing = automod::get_proposal(&state.pool, gid, proposal_id)
        .await
        .map_err(map_automod_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("Automod proposal #{proposal_id} was not found."),
            )
        })?;

    let is_admin = is_admin_or_owner(&state, &staff, staff_uid);
    let is_proposer = staff_uid > 0 && existing.proposed_by == staff_uid as i64;
    if !is_admin && !is_proposer {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only the staff member who submitted this proposal or a server Administrator can withdraw it.",
        ));
    }

    let withdrawn = automod::withdraw_proposal(&state.pool, gid, proposal_id)
        .await
        .map_err(map_automod_error)?;

    let summary = format!(
        "Withdrew automod proposal #{} (`{}`, proposed tier `{}`)",
        withdrawn.id, withdrawn.proposal_kind, withdrawn.proposed_tier
    );
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Automod,
            "automod.proposal_withdrawn",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Rule,
            withdrawn.id,
            withdrawn
                .target_rule_name
                .as_deref()
                .unwrap_or(&format!("Proposal #{}", withdrawn.id)),
        )
        .details(serde_json::json!({
            "proposal_id": withdrawn.id,
            "proposal_kind": withdrawn.proposal_kind,
            "target_rule_id": withdrawn.target_rule_id,
            "proposed_tier": withdrawn.proposed_tier,
        })),
    )
    .await;

    Ok(Json(AutomodProposalMutationResponse {
        proposal: AutomodProposalDto::from(withdrawn),
    }))
}
