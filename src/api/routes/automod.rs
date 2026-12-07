use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, Permissions, UserId};

use super::default_true;
use super::flags::format_staff_actor;
use super::validate_snowflake_vec;
use crate::api::auth::{ApiError, ModeratorAuth, StaffSession};
use crate::bot::automod::engine::{
    MessageEvalContext, NormalizedMessage, RuleMatch, evaluate_rules,
};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::db::automod::{
    self, AutomodError, AutomodRuleInput, AutomodRuleRow, EscalationTierInput, EscalationTierRow,
    MemberEscalationSummary, RaidModeRow,
};
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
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

/// Fail-closed authority check for setting a destructive (`timeout`/`kick`/`ban`) automod rule
/// to `enforce` tier: allows server Admins / Bot Owners, or moderators with matching live Discord perms.
async fn verify_automod_enforce_authority(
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
    if staff.capabilities.is_admin
        || is_local_bypass
        || staff.is_bot_owner
        || state.config.bot_owner_ids.contains(&staff_uid)
    {
        return Ok(());
    }
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            err_msg,
        ));
    };
    let guild_id = GuildId::new(gid);
    let actor_id = UserId::new(staff_uid);
    let check = handle.cache.guild(guild_id).map(|guild| {
        let Some(member) = guild.members.get(&actor_id) else {
            return Err((
                StatusCode::FORBIDDEN,
                "forbidden",
                "Could not verify your live Discord permissions right now.",
            ));
        };
        let perms = guild.member_permissions(member);
        if guild.owner_id == actor_id || perms.administrator() || perms.contains(needed_perm) {
            Ok(())
        } else {
            Err((StatusCode::FORBIDDEN, "forbidden", err_msg))
        }
    });
    match check {
        Some(Ok(())) => Ok(()),
        Some(Err((status, code, msg))) => Err(ApiError::with_code(status, code, msg)),
        None => Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "cache_unavailable",
            "Server role cache is temporarily unavailable. Please try again in a moment.",
        )),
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

#[derive(Debug, Deserialize)]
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
    if !staff.capabilities.is_admin && req_tier != "shadow" {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only server Administrators can create new automod rules outside `shadow` mode. Create the rule in `shadow` mode first, then promote it after testing.",
        ));
    }
    if req_tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &req_action).await?;
    }

    let row = automod::create_rule(&state.pool, gid, staff_uid, &input)
        .await
        .map_err(map_automod_error)?;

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
    let is_local_bypass =
        staff.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let is_admin_or_owner = staff.capabilities.is_admin
        || is_local_bypass
        || staff.is_bot_owner
        || state.config.is_bot_owner(staff_uid);
    if !is_admin_or_owner && existing.tier != "enforce" && req_tier == "enforce" {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Only server Administrators can transition an automod rule into `enforce` mode.",
        ));
    }
    if req_tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &req_action).await?;
    }

    let row = automod::update_rule(&state.pool, gid, rule_id, &input)
        .await
        .map_err(map_automod_error)?;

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
    if existing.tier == "enforce" {
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &existing.action).await?;
    }
    let deleted = automod::delete_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?;
    if !deleted {
        return Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("Automod rule #{rule_id} was not found."),
        ));
    }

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
    ModeratorAuth(staff): ModeratorAuth,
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
    let is_local_bypass =
        staff.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let is_admin_or_owner = staff.capabilities.is_admin
        || is_local_bypass
        || staff.is_bot_owner
        || state.config.is_bot_owner(staff_uid);
    if existing.tier == "soft" {
        if !is_admin_or_owner {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Only server Administrators can promote an automod rule from `soft` to `enforce`.",
            ));
        }
        verify_automod_enforce_authority(&state, gid, &staff, staff_uid, &existing.action).await?;
    }

    let row = automod::promote_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?;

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
    // Opportunistically expire if overdue before returning live state.
    let _ = automod::expire_raid_mode_if_due(&state.pool, gid).await;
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
            "slowmode_seconds": payload.slowmode_seconds,
            "alert_on_join": updated.alert_on_join,
        })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new("🚨 Raid Mode ACTIVATED (Dashboard)", Color::DARK_RED)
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
            )
            .block(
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
    let updated = automod::deactivate_raid_mode(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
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
        .details(serde_json::json!({ "reason": note })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new("✅ Raid Mode Deactivated (Dashboard)", Color::DARK_GREEN)
            .field(
                "Deactivated By",
                format_staff_actor(&staff.display_name, staff_uid),
            )
            .block("Note", &note);
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    Ok(Json(updated))
}
