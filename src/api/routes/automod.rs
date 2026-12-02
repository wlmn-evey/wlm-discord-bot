use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId};

use super::default_true;
use super::flags::format_staff_actor;
use super::validate_snowflake_vec;
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::automod::engine::{
    MessageEvalContext, NormalizedMessage, RuleMatch, evaluate_rules,
};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::db::automod::{
    self, AutomodError, AutomodRuleInput, AutomodRuleRow, EscalationTierInput, EscalationTierRow,
    MemberEscalationSummary, RaidModeRow,
};
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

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

fn require_guild_id(state: &AppState) -> Result<u64, ApiError> {
    state.config.guild_id.ok_or_else(|| {
        ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "guild_not_configured",
            "GUILD_ID is not configured.",
        )
    })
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
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<AutomodRulesListResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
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
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let input = build_rule_input(payload)?;
    let row = automod::create_rule(&state.pool, gid, staff_uid, &input)
        .await
        .map_err(map_automod_error)?;
    Ok((StatusCode::CREATED, Json(AutomodRuleDto::from(row))))
}

pub async fn update_automod_rule(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
    Json(payload): Json<UpsertAutomodRuleRequest>,
) -> Result<Json<AutomodRuleDto>, ApiError> {
    let gid = require_guild_id(&state)?;
    let input = build_rule_input(payload)?;
    let row = automod::update_rule(&state.pool, gid, rule_id, &input)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(AutomodRuleDto::from(row)))
}

pub async fn delete_automod_rule(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = require_guild_id(&state)?;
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
    Ok(StatusCode::NO_CONTENT)
}

pub async fn promote_automod_rule(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(rule_id): Path<i64>,
) -> Result<Json<AutomodRuleDto>, ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = automod::promote_rule(&state.pool, gid, rule_id)
        .await
        .map_err(map_automod_error)?;
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "automod_rule_promoted",
        None,
        None,
        staff_uid,
        &format!(
            "Promoted automod rule `{}` (#{rule_id}) to `{}`",
            row.name, row.tier
        ),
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
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestAutomodRequest>,
) -> Result<Json<TestAutomodResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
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
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<EscalationTiersListResponse>, ApiError> {
    let gid = require_guild_id(&state)?;
    let tiers = automod::list_escalation_tiers(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    Ok(Json(EscalationTiersListResponse { tiers }))
}

pub async fn create_escalation_tier_api(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertEscalationTierRequest>,
) -> Result<(StatusCode, Json<EscalationTierRow>), ApiError> {
    let gid = require_guild_id(&state)?;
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
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_escalation_tier_api(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(tier_id): Path<i64>,
    Json(payload): Json<UpsertEscalationTierRequest>,
) -> Result<Json<EscalationTierRow>, ApiError> {
    let gid = require_guild_id(&state)?;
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
    Ok(Json(row))
}

pub async fn delete_escalation_tier_api(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(tier_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let gid = require_guild_id(&state)?;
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
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_user_escalation_preview(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Path(user_id_str): Path<String>,
) -> Result<Json<MemberEscalationSummary>, ApiError> {
    let gid = require_guild_id(&state)?;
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
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<RaidModeRow>, ApiError> {
    let gid = require_guild_id(&state)?;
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
    let gid = require_guild_id(&state)?;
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
    payload: Option<Json<DeactivateRaidModeRequest>>,
) -> Result<Json<RaidModeRow>, ApiError> {
    let gid = require_guild_id(&state)?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = automod::deactivate_raid_mode(&state.pool, gid)
        .await
        .map_err(map_automod_error)?;
    let note = payload
        .and_then(|Json(p)| p.reason)
        .filter(|s| !s.trim().is_empty())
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
