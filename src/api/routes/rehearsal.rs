//! Rehearsal Mode API routes:
//! - Mode toggle & Go-Live readiness status (`GET /api/rehearsal/status`, `PUT /api/rehearsal/mode`)
//! - Zero-write Staged Provisioning (`GET/POST/DELETE /api/rehearsal/staged`)
//! - On-demand Sweep & Single-Member/Persona Simulators (`POST /api/rehearsal/simulate/{sweeps,member}`)
//! - Quiet Observation Shadow Log (`GET/DELETE /api/rehearsal/events`)
//! - Dependency-ordered idempotent Go-Live executor (`POST /api/rehearsal/go-live`)

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::builder::{CreateChannel, CreateForumTag, EditRole};
use serenity::model::Colour;
use serenity::model::channel::{
    Channel, ChannelType, GuildChannel, PermissionOverwrite, ReactionType,
};
use serenity::model::guild::{GuildMemberFlags, Role};
use serenity::model::id::{ChannelId, EmojiId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::small_fixed_array::FixedString;
use sha2::{Digest, Sha256};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::approval::{
    ENFORCEMENT_DIGEST_THRESHOLD, EnforcementMemberInput, EnforcementSweepDecision,
    ExistingMemberPolicy, MemberOnboardingInput, MissedJoinAction, ReconcileSweepPlan,
    classify_member_for_reconciliation_with_policy, evaluate_enforcement_sweep_decision,
    evaluate_reconcile_sweep_plan, is_member_at_or_above_bot, is_member_grandfathered,
    is_member_grandfathered_for_access, is_preexisting_member_for_welcome_enrollment,
    is_restricted_role, is_staff_member, matches_pronoun_policy, member_top_role_rank,
    parse_rfc3339_utc, resolve_effective_grandfather_cutoff, should_revert_member_for_pronouns,
};
use crate::bot::tomato_game::{GuildRoleRankInfo, compute_target_splatted_role_position};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::rehearsal::{
    NewStagedAction, ShadowEventDto, ShadowEventFilter, ShadowEventSummary, StagedActionDto,
    StagedActionRow, is_staged_id, strip_staged_prefix, synthetic_staged_id,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake, truncate_chars};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::channels_studio::{
    MAX_CATEGORY_CHILDREN, MAX_FORUM_TOPIC_CHARS, MAX_GUILD_CHANNELS, MAX_TEXT_TOPIC_CHARS,
    StudioForumTagDto, validate_channel_name, validate_forum_tags,
};
use super::onboarding_setup::{
    BindSettingParam, CreateParentCategorySpec, LiveOnboardingGuildContext,
    bind_channel_to_setting, bind_role_to_setting, build_channel_provision_overwrites,
    compute_missing_recommended_permissions, default_channel_setting_for_purpose,
    default_privacy_preset_for_purpose, default_role_color_for_purpose,
    default_role_setting_for_purpose, default_topic_for_purpose,
    execute_instant_grandfather_cutoff, load_live_onboarding_context, normalize_entity_slug,
    parse_provision_channel_kind, post_starter_panel_for_purpose, verify_channel_overwrite_guards,
};
use super::overview::{
    GuildChannelMeta, GuildRoleMeta, build_channel_meta, build_role_meta, compute_bot_top_role,
    compute_guild_permissions_for_roles,
};
use super::roles_studio::{
    CreateRoleRequest, evaluate_actor_role_access, validate_create_role_guard, validate_role_color,
    validate_role_name,
};
use super::{default_true, internal_db_error};

const MAX_SIMULATION_SAMPLES: usize = 25;

// ── Shared DTOs ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct ReadinessCheckDto {
    pub key: String,
    pub label: String,
    pub status: String, // "ok" | "warn" | "block"
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RehearsalReadinessDto {
    pub preflight_ok: bool,
    pub bot_hierarchy_ok: bool,
    pub staged_pending_count: usize,
    pub approval_enabled: bool,
    pub approval_policy: String,
    pub grandfathered_before: Option<String>,
    pub circuit_breaker_warnings: Vec<String>,
    pub checks: Vec<ReadinessCheckDto>,
}

#[derive(Debug, Serialize)]
pub struct RehearsalStatusResponse {
    pub review_version: String,
    pub guild_id: String,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub rehearsal_ended_at: Option<String>,
    pub observation_duration_seconds: i64,
    pub staged_count: usize,
    pub staged_actions: Vec<StagedActionDto>,
    pub shadow_summary: ShadowEventSummary,
    pub readiness: RehearsalReadinessDto,
}

#[derive(Debug, Deserialize)]
pub struct SetRehearsalModeRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize)]
pub struct SetRehearsalModeResponse {
    pub ok: bool,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub rehearsal_ended_at: Option<String>,
    pub staged_count: i64,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StagedActionsListResponse {
    pub staged_actions: Vec<StagedActionDto>,
    pub total: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateStagedActionRequest {
    pub action_type: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub setting_key: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedChannelPreview {
    #[serde(flatten)]
    pub meta: GuildChannelMeta,
    pub is_staged: bool,
    pub staged_action_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedRolePreview {
    #[serde(flatten)]
    pub meta: GuildRoleMeta,
    pub is_staged: bool,
    pub staged_action_id: String,
}

#[derive(Debug, Serialize)]
pub struct CreateStagedActionResponse {
    pub ok: bool,
    pub staged_action: StagedActionDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<StagedChannelPreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<StagedRolePreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_category_action: Option<StagedActionDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_category: Option<StagedChannelPreview>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DeleteRehearsalResponse {
    pub ok: bool,
    pub deleted: u64,
}

// ── Simulator DTOs ────────────────────────────────────────────────────────────

fn deserialize_optional_nullable_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SimulateSweepsRequest {
    #[serde(default)]
    pub approval_enabled: Option<bool>,
    #[serde(default)]
    pub approval_member_role_id: Option<String>,
    #[serde(default)]
    pub approval_unapproved_role_id: Option<String>,
    #[serde(default)]
    pub pronoun_regex: Option<String>,
    #[serde(default)]
    pub approval_existing_member_policy: Option<String>,
    /// 3-state override: omitted (`None`) keeps the saved guild cutoff, explicit `null`
    /// (`Some(None)`) or empty string (`Some(Some(""))`) clears it during simulation, and a
    /// non-empty RFC3339 string overrides it.
    #[serde(default, deserialize_with = "deserialize_optional_nullable_string")]
    pub approval_grandfathered_before: Option<Option<String>>,
    #[serde(default)]
    pub restricted_role_ids: Option<Vec<String>>,
    #[serde(default)]
    pub welcome_wagon_enabled: Option<bool>,
    #[serde(default)]
    pub welcome_new_in_town_role_id: Option<String>,
    #[serde(default)]
    pub welcome_graduation_threshold: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SweepMemberSampleDto {
    pub user_id: String,
    pub display_name: String,
    pub joined_at: Option<String>,
    pub action: String,
    pub before_roles: Vec<String>,
    pub after_roles: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WelcomeWagonSampleDto {
    pub user_id: String,
    pub display_name: String,
    pub joined_at: Option<String>,
    pub joined_days_ago: Option<i64>,
    pub action: String,
    pub message_count: i64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PronounEnforcementSimDto {
    pub policy: String,
    pub evaluated_members: usize,
    pub would_revert_count: usize,
    pub grandfathered_skipped: usize,
    pub staff_exempted: usize,
    pub compliant_count: usize,
    pub circuit_breaker_triggered: bool,
    pub circuit_breaker_reason: Option<String>,
    pub would_send_dms: usize,
    pub would_post_mod_log_cards: usize,
    pub samples: Vec<SweepMemberSampleDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissedJoinReconcileSimDto {
    pub evaluated_members: usize,
    pub would_assign_unapproved: usize,
    pub would_auto_approve: usize,
    pub veterans_protected: usize,
    pub circuit_breaker_triggered: bool,
    pub circuit_breaker_reason: Option<String>,
    pub samples: Vec<SweepMemberSampleDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WelcomeWagonSimDto {
    pub newcomer_role_holders: usize,
    pub would_suggest_graduation: usize,
    pub would_flag_falling_off: usize,
    pub samples: Vec<WelcomeWagonSampleDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulateSweepsResponse {
    pub guild_human_members: usize,
    pub guild_staff_members: usize,
    pub pronoun_enforcement: PronounEnforcementSimDto,
    pub missed_join_reconcile: MissedJoinReconcileSimDto,
    pub welcome_wagon: WelcomeWagonSimDto,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustomSimMemberInput {
    pub display_name: String,
    #[serde(default)]
    pub role_ids: Vec<String>,
    #[serde(default)]
    pub joined_days_ago: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimulateMemberRequest {
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub custom_member: Option<CustomSimMemberInput>,
    pub scenario: String,
    #[serde(default)]
    pub new_nickname: Option<String>,
    #[serde(default)]
    pub draft_config: Option<SimulateSweepsRequest>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulatedSubjectDto {
    pub display_name: String,
    pub is_real_member: bool,
    pub joined_days_ago: Option<i64>,
    pub before_roles: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulatedStepDto {
    pub order: usize,
    pub kind: String,
    pub target: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulatedDiscordPreviewDto {
    pub destination: String,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandAccessSimDto {
    pub command: String,
    pub allowed: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulateMemberResponse {
    pub subject: SimulatedSubjectDto,
    pub scenario: String,
    pub outcome_badge: String,
    pub summary: String,
    pub steps: Vec<SimulatedStepDto>,
    pub after_roles: Vec<String>,
    pub discord_previews: Vec<SimulatedDiscordPreviewDto>,
    pub command_access: Vec<CommandAccessSimDto>,
}

// ── Shadow Log & Go-Live DTOs ─────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct RehearsalEventsQuery {
    #[serde(default)]
    pub event_type: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default = "default_events_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_events_limit() -> i64 {
    50
}

#[derive(Debug, Serialize)]
pub struct RehearsalEventsResponse {
    pub events: Vec<ShadowEventDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GoLiveRequest {
    #[serde(default)]
    pub review_version: Option<String>,
    #[serde(default)]
    pub acknowledge_sweep_warnings: bool,
    #[serde(default = "default_true")]
    pub apply_staged: bool,
    #[serde(default)]
    pub staged_ids: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub run_instant_cutoff: bool,
    #[serde(default)]
    pub member_role_id: Option<String>,
    #[serde(default)]
    pub unapproved_role_id: Option<String>,
    #[serde(default = "default_true")]
    pub disable_rehearsal_mode: bool,
    #[serde(default = "default_true")]
    pub complete_setup: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoLiveStepResultDto {
    pub id: String,
    pub action_type: String,
    pub label: String,
    pub status: String, // "applied" | "reused_existing" | "failed" | "needs_review"
    pub resource_id: Option<String>,
    pub panel_message_id: Option<String>,
    pub setting_key: Option<String>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct GoLiveResponse {
    pub ok: bool,
    pub rehearsal_mode: bool,
    pub setup_completed: bool,
    pub cutoff_before: Option<String>,
    pub marked_approved_count: u64,
    pub steps: Vec<GoLiveStepResultDto>,
    pub failed_count: usize,
}

// ── Pure Preview & Helper Builders ────────────────────────────────────────────

fn new_staged_id() -> String {
    format!(
        "stg_{:012x}{:08x}",
        rand::random::<u64>() & 0xFFFF_FFFF_FFFF,
        rand::random::<u32>()
    )
}

fn is_multi_value_setting(key: &str) -> bool {
    matches!(key, "flag_moderator_role_ids" | "restricted_role_ids")
}

fn resolve_setting_key_from_request(
    req: &CreateStagedActionRequest,
    default_key: Option<&str>,
) -> Option<String> {
    if let Some(explicit) = req
        .setting_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(explicit.to_string());
    }
    if let Some(bind_val) = req.payload.get("bind_to_setting")
        && let Ok(param) = serde_json::from_value::<BindSettingParam>(bind_val.clone())
    {
        return param.resolve(default_key).map(str::to_string);
    }
    default_key.map(str::to_string)
}

fn resolve_role_label(
    raw_id: &str,
    live_roles: &HashMap<RoleId, Role>,
    staged_roles: &HashMap<String, String>,
) -> String {
    let trimmed = raw_id.trim();
    if is_staged_id(trimmed) {
        let bare = strip_staged_prefix(trimmed);
        return staged_roles
            .get(bare)
            .map(|n| format!("@{n} (staged)"))
            .unwrap_or_else(|| "@staged-role".to_string());
    }
    if let Ok(id) = trimmed.parse::<u64>()
        && let Some(r) = live_roles.get(&RoleId::new(id))
    {
        return format!("@{}", r.name);
    }
    format!("role {trimmed}")
}

/// Build plain-English preview and permission bullets for a staged channel or category.
pub fn build_channel_permission_summary(
    privacy_preset: &str,
    kind: ChannelType,
    purpose: &str,
    staff_labels: &[String],
    unapproved_label: Option<&str>,
    member_label: Option<&str>,
    parent_name: Option<&str>,
) -> Vec<String> {
    let staff_str = if staff_labels.is_empty() {
        "Moderator roles".to_string()
    } else {
        staff_labels.join(", ")
    };

    let mut bullets = match privacy_preset.trim().to_ascii_lowercase().as_str() {
        "staff_only" => vec![
            "Hidden from @everyone".to_string(),
            format!("Visible to {staff_str} & bot"),
        ],
        "waiting_room_gated" => {
            let mut out = vec!["Hidden from @everyone".to_string()];
            let unapp = unapproved_label.unwrap_or("@Unapproved");
            out.push(format!("Visible (read-only) to {unapp}"));
            if let Some(mem) = member_label {
                out.push(format!("Hidden from {mem}"));
            }
            out.push(format!("Visible to {staff_str} & bot"));
            out
        }
        "public_readonly" => vec![
            "Visible (read-only) to @everyone".to_string(),
            format!("{staff_str} & bot can post"),
        ],
        "public_chat" => vec![
            "Visible to @everyone".to_string(),
            "Bot granted explicit send & embed access".to_string(),
        ],
        _ => {
            if let Some(pname) = parent_name {
                vec![format!("Inherits permissions from category '{pname}'")]
            } else {
                vec!["Uses server default channel permissions".to_string()]
            }
        }
    };

    if purpose.eq_ignore_ascii_case("ask_mod_parent")
        || purpose.eq_ignore_ascii_case("ask_mod_parent_channel_id")
    {
        bullets.push("Bot granted private thread creation & management".to_string());
    }
    if kind == ChannelType::Forum {
        bullets.push("Bot granted forum thread posting & management".to_string());
    }
    bullets
}

fn channel_kind_label(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Category => "category",
        ChannelType::Forum => "forum",
        ChannelType::News => "news",
        _ => "text",
    }
}

fn panel_purpose_display(purpose: &str) -> Option<(&'static str, &'static str)> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "waiting_room" | "approval_waiting_room_channel_id" => Some((
            "Waiting Room Pronoun Panel",
            "Posts interactive pronoun selection buttons for new arrivals",
        )),
        "qa_forum" | "qa_helper" | "qa_panel" | "qa_default_forum_channel_id" => Some((
            "Community Q&A Hub Panel",
            "Posts the interactive Ask a Question hub card",
        )),
        "suggestion_board" | "suggestion_panel" | "suggestion_board_channel_id" => Some((
            "Suggestion Box Panel",
            "Posts the interactive Submit a Suggestion card",
        )),
        "ask_mod_parent" | "ask_mod_panel" | "ask_mod_parent_channel_id" => Some((
            "Ask a Mod Panel",
            "Posts the private-thread Ask a Mod help desk card",
        )),
        "roles_panel" | "self_roles" => Some((
            "Self-Assignable Roles Panel",
            "Posts the interactive self-assignable role picker card",
        )),
        "census_panel" | "census" => Some((
            "Onboarding Census Panel",
            "Posts the interactive community census card",
        )),
        _ => None,
    }
}

/// Build a `GuildChannelMeta`-compatible preview for a staged channel or category.
fn build_staged_channel_preview(
    action: &StagedActionRow,
    parent_name: Option<String>,
) -> StagedChannelPreview {
    let payload: serde_json::Value =
        serde_json::from_str(&action.payload_json).unwrap_or_else(|_| serde_json::json!({}));
    let kind_str = if action.action_type == "create_category" {
        "category".to_string()
    } else {
        payload
            .get("kind")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("text")
            .to_ascii_lowercase()
    };
    let privacy = payload
        .get("privacy_preset")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if action.action_type == "create_category"
                && payload
                    .get("private_to_staff")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                "staff_only"
            } else {
                default_privacy_preset_for_purpose(&action.purpose)
            }
        });
    let is_private = privacy.eq_ignore_ascii_case("staff_only")
        || privacy.eq_ignore_ascii_case("waiting_room_gated")
        || (action.action_type == "create_category"
            && payload
                .get("private_to_staff")
                .and_then(|v| v.as_bool())
                .unwrap_or(false));
    let parent_id = payload
        .get("parent_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let topic = payload
        .get("topic")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    StagedChannelPreview {
        meta: GuildChannelMeta {
            id: synthetic_staged_id(&action.id),
            name: action.display_name.clone(),
            kind: kind_str,
            parent_id,
            parent_name,
            position: 999,
            topic,
            is_private,
            bot_can_view: true,
            bot_can_send: true,
            bot_can_manage: true,
            bot_can_embed_links: true,
            bot_can_create_private_threads: true,
            bot_can_manage_threads: true,
        },
        is_staged: true,
        staged_action_id: action.id.clone(),
    }
}

/// Build a `GuildRoleMeta`-compatible preview for a staged role.
fn build_staged_role_preview(action: &StagedActionRow) -> StagedRolePreview {
    let payload: serde_json::Value =
        serde_json::from_str(&action.payload_json).unwrap_or_else(|_| serde_json::json!({}));
    let color = payload
        .get("color")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_else(|| default_role_color_for_purpose(&action.purpose));
    let hoist = payload
        .get("hoist")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mentionable = payload
        .get("mentionable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_staff = matches!(
        action.setting_key.as_deref(),
        Some("flag_moderator_role_ids")
    ) || action.purpose.eq_ignore_ascii_case("flag_moderator");

    StagedRolePreview {
        meta: GuildRoleMeta {
            id: synthetic_staged_id(&action.id),
            name: action.display_name.clone(),
            color,
            position: 1,
            managed: false,
            bot_can_manage: true,
            member_count: 0,
            hoist,
            mentionable,
            is_staff,
            staff_tag: Some("Staged".to_string()),
            cosmetic_eligible: !is_staff,
            cosmetic_ineligible_reason: None,
        },
        is_staged: true,
        staged_action_id: action.id.clone(),
    }
}

fn dependency_rank(action_type: &str) -> u8 {
    match action_type {
        "create_category" => 0,
        "create_role" => 1,
        "create_channel" => 2,
        "post_panel" => 3,
        _ => 4,
    }
}

/// Resolve a string that may be a real Discord snowflake OR a `"staged:<id>"` placeholder.
fn resolve_snowflake_or_staged(
    raw: Option<&str>,
    staged_map: &HashMap<String, u64>,
) -> Result<Option<u64>, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if is_staged_id(trimmed) {
        let bare = strip_staged_prefix(trimmed);
        return staged_map
            .get(trimmed)
            .or_else(|| staged_map.get(bare))
            .copied()
            .map(Some)
            .ok_or_else(|| {
                format!("Referenced staged resource '{trimmed}' was not created yet or failed.")
            });
    }
    parse_snowflake(trimmed)
        .map(|nz| Some(nz.get()))
        .map_err(|msg| msg.to_string())
}

// ── Route 1: GET /api/rehearsal/status ────────────────────────────────────────

pub async fn get_rehearsal_status(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<RehearsalStatusResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("load_rehearsal_review_config", err))?;

    let (staged_rows, shadow_summary) = tokio::join!(
        db::rehearsal::list_staged_actions(&state.pool, gid, Some("pending")),
        db::rehearsal::summarize_shadow_events(&state.pool, gid),
    );
    let staged_actions: Vec<StagedActionDto> = staged_rows
        .map_err(|err| internal_db_error("list_staged_actions", err))?
        .into_iter()
        .map(StagedActionDto::from)
        .collect();
    let shadow_summary =
        shadow_summary.map_err(|err| internal_db_error("summarize_shadow_events", err))?;

    let observation_duration_seconds = match parse_rfc3339_utc(gcfg.rehearsal_started_at.as_deref())
    {
        Some(started) => {
            let end_dt = if !gcfg.rehearsal_mode {
                parse_rfc3339_utc(gcfg.rehearsal_ended_at.as_deref()).unwrap_or_else(Utc::now)
            } else {
                Utc::now()
            };
            end_dt.signed_duration_since(started).num_seconds().max(0)
        }
        None => 0,
    };

    let readiness = compute_readiness_summary(&state, gid, &gcfg, &staged_actions).await;

    Ok(Json(RehearsalStatusResponse {
        review_version: plan_version(gid, &gcfg, &staged_actions, &readiness)?,
        guild_id: gid.to_string(),
        rehearsal_mode: gcfg.rehearsal_mode,
        rehearsal_started_at: gcfg.rehearsal_started_at.clone(),
        rehearsal_ended_at: gcfg.rehearsal_ended_at.clone(),
        observation_duration_seconds,
        staged_count: staged_actions.len(),
        staged_actions,
        shadow_summary,
        readiness,
    }))
}

// Exclude the observation clock and log feed, but include full action payloads,
// warning details and the current rehearsal session, even when IDs are unchanged.
fn plan_version(
    gid: u64,
    config: &ResolvedGuildConfig,
    actions: &[StagedActionDto],
    readiness: &RehearsalReadinessDto,
) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(&(
        gid,
        config.rehearsal_mode,
        &config.rehearsal_started_at,
        config.approval_member_role_id,
        config.approval_unapproved_role_id,
        actions,
        readiness,
    ))
    .map_err(|err| internal_db_error("rehearsal_review_version", err))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

async fn compute_readiness_summary(
    state: &AppState,
    gid: u64,
    gcfg: &ResolvedGuildConfig,
    staged_actions: &[StagedActionDto],
) -> RehearsalReadinessDto {
    let mut checks: Vec<ReadinessCheckDto> = Vec::new();
    let mut circuit_breaker_warnings: Vec<String> = Vec::new();
    let mut bot_connected = false;
    let mut bot_hierarchy_ok = false;

    if let Some(handle) = state.discord_handle().await {
        let bot_uid = handle.cache.current_user().id;
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            bot_connected = true;
            let roles_map: HashMap<RoleId, Role> =
                guild.roles.iter().map(|r| (r.id, r.clone())).collect();
            let bot_roles = guild
                .members
                .get(&bot_uid)
                .map(|m| m.roles.to_vec())
                .unwrap_or_default();
            let bot_perms = compute_guild_permissions_for_roles(
                gid,
                guild.owner_id,
                bot_uid,
                &bot_roles,
                &roles_map,
            );
            let (bot_top_rank, bot_top_pos, _) = compute_bot_top_role(gid, &bot_roles, &roles_map);

            checks.push(ReadinessCheckDto {
                key: "bot_connected".to_string(),
                label: "Discord bot connection".to_string(),
                status: "ok".to_string(),
                detail: format!(
                    "Connected to {} ({} cached members)",
                    guild.name,
                    guild.members.len()
                ),
            });

            let missing_perms = compute_missing_recommended_permissions(bot_perms);
            let needs_channels = staged_actions
                .iter()
                .any(|a| matches!(a.action_type.as_str(), "create_category" | "create_channel"));
            let needs_roles = staged_actions
                .iter()
                .any(|a| a.action_type == "create_role");
            let has_manage_channels =
                bot_perms.administrator() || bot_perms.contains(Permissions::MANAGE_CHANNELS);
            let has_manage_roles =
                bot_perms.administrator() || bot_perms.contains(Permissions::MANAGE_ROLES);

            if (needs_channels && !has_manage_channels) || (needs_roles && !has_manage_roles) {
                checks.push(ReadinessCheckDto {
                    key: "bot_permissions".to_string(),
                    label: "Bot Discord permissions".to_string(),
                    status: "block".to_string(),
                    detail: "Bot needs Manage Channels and Manage Roles to apply staged items."
                        .to_string(),
                });
            } else if !missing_perms.is_empty() {
                checks.push(ReadinessCheckDto {
                    key: "bot_permissions".to_string(),
                    label: "Bot Discord permissions".to_string(),
                    status: "warn".to_string(),
                    detail: format!(
                        "Missing {} recommended permission(s): {}",
                        missing_perms.len(),
                        missing_perms
                            .iter()
                            .take(4)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            } else {
                checks.push(ReadinessCheckDto {
                    key: "bot_permissions".to_string(),
                    label: "Bot Discord permissions".to_string(),
                    status: "ok".to_string(),
                    detail: "All recommended Discord permissions are granted.".to_string(),
                });
            }

            // Hierarchy check against configured managed roles
            let mut above_bot_names: Vec<String> = Vec::new();
            for opt_rid in [
                gcfg.approval_member_role_id,
                gcfg.approval_unapproved_role_id,
                gcfg.welcome_new_in_town_role_id,
            ]
            .into_iter()
            .flatten()
            {
                if let Some(role) = roles_map.get(&RoleId::new(opt_rid))
                    && !bot_top_rank
                        .is_some_and(|top| (role.position, Reverse(role.id.get())) < top)
                {
                    above_bot_names.push(format!("@{}", role.name));
                }
            }
            bot_hierarchy_ok = above_bot_names.is_empty() && (bot_top_pos >= 2 || !needs_roles);
            checks.push(ReadinessCheckDto {
                key: "bot_hierarchy".to_string(),
                label: "Bot role hierarchy".to_string(),
                status: if bot_hierarchy_ok {
                    "ok".to_string()
                } else {
                    "warn".to_string()
                },
                detail: if !above_bot_names.is_empty() {
                    format!(
                        "Drag the bot's highest role above {} in Server Settings -> Roles.",
                        above_bot_names.join(", ")
                    )
                } else if bot_top_pos < 2 && needs_roles {
                    "Bot role is at position 1; drag it higher so newly created roles can be managed."
                        .to_string()
                } else {
                    format!("Bot top role is at position {bot_top_pos} and can manage target roles.")
                },
            });
        }
    }

    if !bot_connected {
        checks.push(ReadinessCheckDto {
            key: "bot_connected".to_string(),
            label: "Discord bot connection".to_string(),
            status: if staged_actions.is_empty() {
                "warn".to_string()
            } else {
                "block".to_string()
            },
            detail: "Bot is offline or server cache is still loading.".to_string(),
        });
    }

    // Check staged items summary
    checks.push(ReadinessCheckDto {
        key: "staged_plan".to_string(),
        label: "Staged setup plan".to_string(),
        status: "ok".to_string(),
        detail: if staged_actions.is_empty() {
            "No pending staged items to create.".to_string()
        } else {
            format!(
                "{} staged item(s) queued to apply in dependency order on Go Live.",
                staged_actions.len()
            )
        },
    });

    // Check grandfathering & safety policy
    let safety_status = if !gcfg.approval_enabled {
        (
            "ok",
            "Member approval enforcement is currently disabled.".to_string(),
        )
    } else if gcfg.approval_existing_member_policy == "enforce_all" {
        (
            "warn",
            "Existing-member policy is set to enforce_all; review sweep simulation before Go Live."
                .to_string(),
        )
    } else if gcfg.approval_grandfathered_before.is_some() {
        (
            "ok",
            format!(
                "Policy '{}' with grandfathering cutoff {}.",
                gcfg.approval_existing_member_policy,
                gcfg.approval_grandfathered_before.as_deref().unwrap_or("")
            ),
        )
    } else {
        (
            "warn",
            "Review the instant grandfathering option before enabling automated handling."
                .to_string(),
        )
    };
    checks.push(ReadinessCheckDto {
        key: "existing_member_safety".to_string(),
        label: "Existing-member safety".to_string(),
        status: safety_status.0.to_string(),
        detail: safety_status.1,
    });

    // Fast zero-write sweep dry-run to surface circuit-breaker warnings on status readiness.
    if bot_connected {
        match run_sweep_simulation(state, gid, gcfg, &SimulateSweepsRequest::default()).await {
            Ok(sim) => {
                if let Some(ref reason) = sim.pronoun_enforcement.circuit_breaker_reason {
                    circuit_breaker_warnings.push(format!(
                        "Pronoun enforcement ({} potential reversals): {reason}",
                        sim.pronoun_enforcement.would_revert_count
                    ));
                }
                if let Some(ref reason) = sim.missed_join_reconcile.circuit_breaker_reason {
                    let missed = &sim.missed_join_reconcile;
                    circuit_breaker_warnings.push(format!("Missed-join reconcile ({} potentially unapproved, {} auto-approved): {reason}",
                        missed.would_assign_unapproved, missed.would_auto_approve));
                }
            }
            Err(_) => checks.push(ReadinessCheckDto {
                key: "sweep_preview".into(),
                label: "Automated actions".into(),
                status: "block".into(),
                detail: "Sweep preview unavailable. Refresh before applying the plan.".into(),
            }),
        }
    }

    let has_block = checks.iter().any(|c| c.status == "block");
    let preflight_ok = bot_connected && bot_hierarchy_ok && !has_block;

    RehearsalReadinessDto {
        preflight_ok,
        bot_hierarchy_ok,
        staged_pending_count: staged_actions.len(),
        approval_enabled: gcfg.approval_enabled,
        approval_policy: gcfg.approval_existing_member_policy.clone(),
        grandfathered_before: gcfg.approval_grandfathered_before.clone(),
        circuit_breaker_warnings,
        checks,
    }
}

// ── Route 2: PUT /api/rehearsal/mode ──────────────────────────────────────────

pub async fn set_rehearsal_mode_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SetRehearsalModeRequest>,
) -> Result<Json<SetRehearsalModeResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let _guard = lock_rehearsal_plan(&state, gid).await?;

    let updated = db::settings::set_rehearsal_mode(&state.pool, gid, payload.enabled)
        .await
        .map_err(|err| internal_db_error("set_rehearsal_mode", err))?;
    state.invalidate_guild_config(gid);

    let staged_count = db::rehearsal::count_pending_staged_actions(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_pending_staged_actions", err))?;

    let warning = if !payload.enabled && staged_count > 0 {
        Some(format!(
            "You still have {staged_count} unapplied staged item(s). Use Go Live (/api/rehearsal/go-live) to create and bind them in Discord, or clear them in Rehearsal Studio."
        ))
    } else {
        None
    };

    let (action_key, summary) = if payload.enabled {
        (
            "rehearsal.mode_enabled",
            "Enabled Rehearsal Mode (zero Discord mutations / quiet observation active)",
        )
    } else {
        (
            "rehearsal.mode_disabled",
            "Disabled Rehearsal Mode directly",
        )
    };
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(&staff, gid, AuditCategory::Onboarding, action_key, summary)
            .target(AuditTargetType::Settings, gid, "Rehearsal Mode")
            .details(serde_json::json!({
                "enabled": payload.enabled,
                "staged_count": staged_count,
                "rehearsal_started_at": updated.rehearsal_started_at,
                "rehearsal_ended_at": updated.rehearsal_ended_at,
            })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %staff.username,
        enabled = payload.enabled,
        staged_count,
        "Updated Rehearsal Mode state"
    );

    Ok(Json(SetRehearsalModeResponse {
        ok: true,
        rehearsal_mode: updated.rehearsal_mode,
        rehearsal_started_at: updated.rehearsal_started_at,
        rehearsal_ended_at: updated.rehearsal_ended_at,
        staged_count,
        warning,
    }))
}

// ── Route 3: GET /api/rehearsal/staged ────────────────────────────────────────

pub async fn list_rehearsal_staged_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<StagedActionsListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let rows = db::rehearsal::list_staged_actions(&state.pool, gid, Some("pending"))
        .await
        .map_err(|err| internal_db_error("list_staged_actions", err))?;
    let staged_actions: Vec<StagedActionDto> =
        rows.into_iter().map(StagedActionDto::from).collect();
    let total = staged_actions.len();
    Ok(Json(StagedActionsListResponse {
        staged_actions,
        total,
    }))
}

// ── Route 4: POST /api/rehearsal/staged ───────────────────────────────────────

/// Snapshot of live cached Discord guild state used for read-only staging validation.
struct ReadOnlyGuildSnapshot {
    owner_id: UserId,
    bot_uid: UserId,
    bot_roles: Vec<RoleId>,
    bot_guild_perms: Permissions,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    has_community: bool,
    has_news_feature: bool,
    channels: HashMap<ChannelId, GuildChannel>,
    roles: HashMap<RoleId, Role>,
    role_member_counts: HashMap<u64, u64>,
}

async fn load_readonly_guild_snapshot(state: &AppState, gid: u64) -> Option<ReadOnlyGuildSnapshot> {
    let handle = state.discord_handle().await?;
    let bot_uid = handle.cache.current_user().id;
    let guild = handle.cache.guild(GuildId::new(gid))?;
    let channels: HashMap<ChannelId, GuildChannel> = guild
        .viewable_channels
        .iter()
        .map(|c| (c.id, c.clone()))
        .collect();
    let roles: HashMap<RoleId, Role> = guild.roles.iter().map(|r| (r.id, r.clone())).collect();
    let mut role_member_counts: HashMap<u64, u64> = HashMap::new();
    for m in guild.members.iter() {
        for rid in &m.roles {
            *role_member_counts.entry(rid.get()).or_insert(0) += 1;
        }
    }
    let bot_roles = guild
        .members
        .get(&bot_uid)
        .map(|bm| bm.roles.to_vec())
        .unwrap_or_default();
    let bot_guild_perms =
        compute_guild_permissions_for_roles(gid, guild.owner_id, bot_uid, &bot_roles, &roles);
    let (bot_top_rank, _, _) = compute_bot_top_role(gid, &bot_roles, &roles);
    let has_community = guild.features.iter().any(|f| f.as_str() == "COMMUNITY");
    let has_news_feature = guild.features.iter().any(|f| f.as_str() == "NEWS");

    Some(ReadOnlyGuildSnapshot {
        owner_id: guild.owner_id,
        bot_uid,
        bot_roles,
        bot_guild_perms,
        bot_top_rank,
        has_community,
        has_news_feature,
        channels,
        roles,
        role_member_counts,
    })
}

pub async fn create_rehearsal_staged_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(req): Json<CreateStagedActionRequest>,
) -> Result<Response, ApiError> {
    let gid = actor.require_guild_id()?;
    let action_type = req.action_type.trim().to_ascii_lowercase();
    if !matches!(
        action_type.as_str(),
        "create_category" | "create_channel" | "create_role" | "post_panel"
    ) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "action_type must be 'create_category', 'create_channel', 'create_role', or 'post_panel'.",
        ));
    }

    let _guard = lock_rehearsal_plan(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;
    let snap = load_readonly_guild_snapshot(&state, gid).await;
    let existing_staged = db::rehearsal::list_staged_actions(&state.pool, gid, Some("pending"))
        .await
        .map_err(|err| internal_db_error("list_staged_actions", err))?;

    let staged_roles_by_id: HashMap<String, String> = existing_staged
        .iter()
        .filter(|a| a.action_type == "create_role")
        .map(|a| (a.id.clone(), a.display_name.clone()))
        .collect();
    let staged_cats_by_id: HashMap<String, String> = existing_staged
        .iter()
        .filter(|a| a.action_type == "create_category")
        .map(|a| (a.id.clone(), a.display_name.clone()))
        .collect();
    let staged_channels_by_id: HashMap<String, String> = existing_staged
        .iter()
        .filter(|a| matches!(a.action_type.as_str(), "create_channel" | "create_category"))
        .map(|a| (a.id.clone(), a.display_name.clone()))
        .collect();

    let live_roles = snap.as_ref().map(|s| &s.roles).cloned().unwrap_or_default();

    let allow_duplicate = req
        .payload
        .get("allow_duplicate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut warnings: Vec<String> = Vec::new();

    match action_type.as_str() {
        "create_category" => {
            let raw_name = req
                .payload
                .get("name")
                .and_then(|v| v.as_str())
                .or(req.display_name.as_deref())
                .unwrap_or("");
            let name = validate_channel_name(raw_name)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            let privacy_preset_raw = req
                .payload
                .get("privacy_preset")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let private_to_staff = req
                .payload
                .get("private_to_staff")
                .and_then(|v| v.as_bool())
                == Some(true)
                || privacy_preset_raw.is_some_and(|p| p.eq_ignore_ascii_case("staff_only"));

            let raw_staff_roles: Vec<String> = req
                .payload
                .get("staff_role_ids")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    let mut ids: Vec<String> = gcfg
                        .flag_moderator_role_ids
                        .iter()
                        .map(|id| id.to_string())
                        .collect();
                    ids.sort();
                    ids
                });
            for raw in &raw_staff_roles {
                if is_staged_id(raw) {
                    if !staged_roles_by_id.contains_key(strip_staged_prefix(raw)) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("staff_role_ids: staged role '{raw}' was not found."),
                        ));
                    }
                } else {
                    parse_snowflake(raw).map_err(|msg| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("staff_role_ids: {msg}"))
                    })?;
                }
            }

            let req_slug = normalize_entity_slug(&name);
            if !allow_duplicate
                && !req_slug.is_empty()
                && let Some(ref s) = snap
                && let Some(existing) = s.channels.values().find(|ch| {
                    ch.base.kind == ChannelType::Category
                        && normalize_entity_slug(&ch.base.name) == req_slug
                })
            {
                let existing_meta = build_channel_meta(
                    gid,
                    s.owner_id,
                    s.bot_uid,
                    Some(&s.bot_roles),
                    &s.roles,
                    existing,
                    &s.channels,
                );
                return Ok((
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "error": format!("A category matching '{}' already exists ({}).", name, existing_meta.name),
                        "code": "channel_already_exists",
                        "existing_channel": existing_meta,
                    })),
                )
                    .into_response());
            }

            let preset = if private_to_staff {
                "staff_only"
            } else {
                "public_chat"
            };
            let staff_labels: Vec<String> = raw_staff_roles
                .iter()
                .map(|id| resolve_role_label(id, &live_roles, &staged_roles_by_id))
                .collect();
            let perm_summary = build_channel_permission_summary(
                preset,
                ChannelType::Category,
                &req.purpose,
                &staff_labels,
                None,
                None,
                None,
            );
            let preview_summary = if private_to_staff {
                format!("Create private staff category '{name}'")
            } else {
                format!("Create category '{name}'")
            };
            let normalized_payload = serde_json::json!({
                "name": name,
                "kind": "category",
                "private_to_staff": private_to_staff,
                "privacy_preset": preset,
                "staff_role_ids": raw_staff_roles,
                "allow_duplicate": allow_duplicate,
            });
            let id = new_staged_id();
            let row = db::rehearsal::create_staged_action(
                &state.pool,
                &NewStagedAction {
                    id: &id,
                    guild_id: gid,
                    action_type: "create_category",
                    purpose: if req.purpose.trim().is_empty() {
                        "category"
                    } else {
                        req.purpose.trim()
                    },
                    setting_key: req
                        .setting_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    display_name: &name,
                    payload: &normalized_payload,
                    preview_summary: &preview_summary,
                    permission_summary: &perm_summary,
                    created_by: Some(&actor.user_id),
                },
                true,
            )
            .await
            .map_err(|err| internal_db_error("create_staged_action", err))?;

            let preview = build_staged_channel_preview(&row, None);
            let dto = StagedActionDto::from(row);
            Ok((
                StatusCode::CREATED,
                Json(CreateStagedActionResponse {
                    ok: true,
                    staged_action: dto,
                    channel: Some(preview),
                    role: None,
                    created_category_action: None,
                    created_category: None,
                    warnings,
                }),
            )
                .into_response())
        }

        "create_channel" => {
            let raw_name = req
                .payload
                .get("name")
                .and_then(|v| v.as_str())
                .or(req.display_name.as_deref())
                .unwrap_or("");
            let name = validate_channel_name(raw_name)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            let raw_kind = req
                .payload
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("text");
            let kind = parse_provision_channel_kind(raw_kind)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

            let raw_parent_id = req
                .payload
                .get("parent_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let create_parent_cat: Option<CreateParentCategorySpec> = req
                .payload
                .get("create_parent_category")
                .filter(|v| !v.is_null())
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Invalid create_parent_category payload.",
                    )
                })?;

            if kind == ChannelType::Category
                && (raw_parent_id.is_some() || create_parent_cat.is_some())
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Categories cannot be placed inside another category.",
                ));
            }

            let topic = req
                .payload
                .get("topic")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    if kind == ChannelType::Category {
                        None
                    } else {
                        default_topic_for_purpose(&req.purpose).map(str::to_string)
                    }
                });
            if let Some(ref t) = topic {
                match kind {
                    ChannelType::Text | ChannelType::News => {
                        if t.chars().count() > MAX_TEXT_TOPIC_CHARS {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "Channel topic cannot exceed 1024 characters.",
                            ));
                        }
                    }
                    ChannelType::Forum => {
                        if t.chars().count() > MAX_FORUM_TOPIC_CHARS {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "Forum guidelines cannot exceed 4096 characters.",
                            ));
                        }
                    }
                    ChannelType::Category => {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Categories do not support a channel topic.",
                        ));
                    }
                    _ => {}
                }
            }

            let forum_tags: Option<Vec<StudioForumTagDto>> = req
                .payload
                .get("forum_tags")
                .filter(|v| !v.is_null())
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(|_| {
                    ApiError::new(StatusCode::BAD_REQUEST, "Invalid forum_tags payload.")
                })?;
            if let Some(ref tags) = forum_tags
                && !tags.is_empty()
            {
                if kind != ChannelType::Forum {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Forum tags can only be provided when creating a Forum channel.",
                    ));
                }
                let _ = validate_forum_tags(tags, false)
                    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            }

            let privacy_preset = req
                .payload
                .get("privacy_preset")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_privacy_preset_for_purpose(&req.purpose))
                .to_string();

            // Validate privacy preset using the exact shared overwrite builder.
            let _ = build_channel_provision_overwrites(
                gid,
                1,
                &req.purpose,
                kind,
                &privacy_preset,
                &[],
                None,
                None,
                None,
                Permissions::all(),
            )
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

            // Community / News feature gate (exact same 400 contract as onboarding_setup.rs)
            if let Some(ref s) = snap {
                if kind == ChannelType::Forum && !s.has_community {
                    return Ok((
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": "Forum channels require Discord Community to be enabled in Server Settings -> Enable Community.",
                            "code": "community_required",
                            "fallback_kind": "text",
                        })),
                    )
                        .into_response());
                }
                if kind == ChannelType::News && !(s.has_community || s.has_news_feature) {
                    return Ok((
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": "Announcement channels require Discord Community to be enabled in Server Settings -> Enable Community.",
                            "code": "community_required",
                            "fallback_kind": "text",
                        })),
                    )
                        .into_response());
                }
            }

            // Duplicate guard against live Discord channels (exact same 409 contract)
            let req_slug = normalize_entity_slug(&name);
            if !allow_duplicate
                && !req_slug.is_empty()
                && let Some(ref s) = snap
                && let Some(existing) = s.channels.values().find(|ch| {
                    ch.base.kind == kind && normalize_entity_slug(&ch.base.name) == req_slug
                })
            {
                let existing_meta = build_channel_meta(
                    gid,
                    s.owner_id,
                    s.bot_uid,
                    Some(&s.bot_roles),
                    &s.roles,
                    existing,
                    &s.channels,
                );
                return Ok((
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "error": format!("A {} channel matching '{}' already exists (#{}).", existing_meta.kind, name, existing_meta.name),
                        "code": "channel_already_exists",
                        "existing_channel": existing_meta,
                    })),
                )
                    .into_response());
            }

            // Validate role IDs (allowing real snowflakes OR existing `staged:<role_id>` refs)
            let raw_staff_roles: Vec<String> = req
                .payload
                .get("staff_role_ids")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    let mut ids: Vec<String> = gcfg
                        .flag_moderator_role_ids
                        .iter()
                        .map(|id| id.to_string())
                        .collect();
                    ids.sort();
                    ids
                });
            for raw in &raw_staff_roles {
                if is_staged_id(raw) {
                    if !staged_roles_by_id.contains_key(strip_staged_prefix(raw)) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("staff_role_ids: staged role '{raw}' was not found."),
                        ));
                    }
                } else {
                    parse_snowflake(raw).map_err(|msg| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("staff_role_ids: {msg}"))
                    })?;
                }
            }

            let raw_unapproved = req
                .payload
                .get("unapproved_role_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| gcfg.approval_unapproved_role_id.map(|id| id.to_string()));
            if let Some(ref raw) = raw_unapproved {
                if is_staged_id(raw) {
                    if !staged_roles_by_id.contains_key(strip_staged_prefix(raw)) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("unapproved_role_id: staged role '{raw}' was not found."),
                        ));
                    }
                } else {
                    parse_snowflake(raw).map_err(|msg| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("unapproved_role_id: {msg}"),
                        )
                    })?;
                }
            }

            let raw_member = req
                .payload
                .get("member_role_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| gcfg.approval_member_role_id.map(|id| id.to_string()));
            if let Some(ref raw) = raw_member {
                if is_staged_id(raw) {
                    if !staged_roles_by_id.contains_key(strip_staged_prefix(raw)) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("member_role_id: staged role '{raw}' was not found."),
                        ));
                    }
                } else {
                    parse_snowflake(raw).map_err(|msg| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("member_role_id: {msg}"))
                    })?;
                }
            }

            // Resolve parent_id or stage a new parent category if `create_parent_category` was requested.
            let mut effective_parent_id = raw_parent_id;
            let mut parent_name: Option<String> = None;
            let mut created_category_action: Option<StagedActionDto> = None;
            let mut created_category_preview: Option<StagedChannelPreview> = None;

            if let Some(ref pid) = effective_parent_id {
                if is_staged_id(pid) {
                    let bare = strip_staged_prefix(pid);
                    let Some(cat_name) = staged_cats_by_id.get(bare) else {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("Selected staged parent category '{pid}' was not found."),
                        ));
                    };
                    parent_name = Some(cat_name.clone());
                } else {
                    let pid_u64 = parse_snowflake(pid)
                        .map_err(|msg| {
                            ApiError::new(StatusCode::BAD_REQUEST, format!("parent_id: {msg}"))
                        })?
                        .get();
                    if let Some(ref s) = snap {
                        let Some(pch) = s.channels.get(&ChannelId::new(pid_u64)) else {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "Selected parent category was not found in this server.",
                            ));
                        };
                        if pch.base.kind != ChannelType::Category {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "Selected parent_id is not a Category channel.",
                            ));
                        }
                        parent_name = Some(pch.base.name.to_string());
                    }
                }
            } else if let Some(ref cat_spec) = create_parent_cat {
                let cat_name = validate_channel_name(&cat_spec.name)
                    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
                let cat_slug = normalize_entity_slug(&cat_name);
                let cat_preset = if cat_spec.private_to_staff {
                    "staff_only"
                } else {
                    "public_chat"
                };
                // Keep the category's intended overwrites in the plan so Go Live can
                // verify any same-name Discord category before using it as the parent.
                let mut matches = existing_staged.iter().filter(|item| {
                    item.action_type == "create_category"
                        && normalize_entity_slug(&item.display_name) == cat_slug
                });
                if let Some(category) = matches.next() {
                    let plan: serde_json::Value = serde_json::from_str(&category.payload_json)
                        .map_err(|_| {
                            ApiError::new(
                                StatusCode::CONFLICT,
                                "The staged category has an unreadable plan.",
                            )
                        })?;
                    let planned_staff: HashSet<&str> = plan["staff_role_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str())
                        .collect();
                    let requested_staff: HashSet<&str> =
                        raw_staff_roles.iter().map(String::as_str).collect();
                    if matches.next().is_some()
                        || plan["privacy_preset"].as_str() != Some(cat_preset)
                        || (cat_spec.private_to_staff && planned_staff != requested_staff)
                    {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "Review the same-name category in Staged Plan before using it as a parent.",
                        ));
                    }
                    effective_parent_id = Some(synthetic_staged_id(&category.id));
                    parent_name = Some(category.display_name.clone());
                } else {
                    let staff_labels: Vec<String> = raw_staff_roles
                        .iter()
                        .map(|r| resolve_role_label(r, &live_roles, &staged_roles_by_id))
                        .collect();
                    let cat_perms = build_channel_permission_summary(
                        cat_preset,
                        ChannelType::Category,
                        "category",
                        &staff_labels,
                        None,
                        None,
                        None,
                    );
                    let cat_id = new_staged_id();
                    let cat_payload = serde_json::json!({
                        "name": cat_name,
                        "kind": "category",
                        "private_to_staff": cat_spec.private_to_staff,
                        "privacy_preset": cat_preset,
                        "staff_role_ids": raw_staff_roles,
                    });
                    let cat_summary = if cat_spec.private_to_staff {
                        format!("Create private staff category '{cat_name}'")
                    } else {
                        format!("Create category '{cat_name}'")
                    };
                    let cat_row = db::rehearsal::create_staged_action(
                        &state.pool,
                        &NewStagedAction {
                            id: &cat_id,
                            guild_id: gid,
                            action_type: "create_category",
                            purpose: "category",
                            setting_key: None,
                            display_name: &cat_name,
                            payload: &cat_payload,
                            preview_summary: &cat_summary,
                            permission_summary: &cat_perms,
                            created_by: Some(&actor.user_id),
                        },
                        false,
                    )
                    .await
                    .map_err(|err| internal_db_error("create_staged_category", err))?;

                    effective_parent_id = Some(synthetic_staged_id(&cat_row.id));
                    parent_name = Some(cat_row.display_name.clone());
                    created_category_preview = Some(build_staged_channel_preview(&cat_row, None));
                    created_category_action = Some(StagedActionDto::from(cat_row));
                }
            }

            if let Some(ref s) = snap
                && !(s.bot_guild_perms.administrator()
                    || s.bot_guild_perms.contains(Permissions::MANAGE_CHANNELS))
            {
                warnings.push(
                    "Bot currently lacks Manage Channels; grant it before running Go Live."
                        .to_string(),
                );
            }

            let default_setting = default_channel_setting_for_purpose(&req.purpose);
            let setting_key = resolve_setting_key_from_request(&req, default_setting);
            let post_initial_panel = req
                .payload
                .get("post_initial_panel")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let staff_labels: Vec<String> = raw_staff_roles
                .iter()
                .map(|r| resolve_role_label(r, &live_roles, &staged_roles_by_id))
                .collect();
            let unapp_label = raw_unapproved
                .as_deref()
                .map(|r| resolve_role_label(r, &live_roles, &staged_roles_by_id));
            let mem_label = raw_member
                .as_deref()
                .map(|r| resolve_role_label(r, &live_roles, &staged_roles_by_id));
            let perm_summary = build_channel_permission_summary(
                &privacy_preset,
                kind,
                &req.purpose,
                &staff_labels,
                unapp_label.as_deref(),
                mem_label.as_deref(),
                parent_name.as_deref(),
            );

            let kind_str = channel_kind_label(kind);
            let mut preview_summary = format!("Create {kind_str} channel #{name}");
            if let Some(ref pn) = parent_name {
                preview_summary.push_str(&format!(" in '{pn}'"));
            }
            if let Some(ref sk) = setting_key {
                preview_summary.push_str(&format!(" and bind to {sk}"));
            }
            if post_initial_panel && kind == ChannelType::Text {
                preview_summary.push_str(" (with starter panel)");
            }

            let normalized_payload = serde_json::json!({
                "name": name,
                "kind": kind_str,
                "parent_id": effective_parent_id,
                "topic": topic,
                "privacy_preset": privacy_preset,
                "staff_role_ids": raw_staff_roles,
                "unapproved_role_id": raw_unapproved,
                "member_role_id": raw_member,
                "forum_tags": forum_tags,
                "allow_duplicate": allow_duplicate,
                "post_initial_panel": post_initial_panel,
            });

            let id = new_staged_id();
            let replace_same = setting_key
                .as_deref()
                .is_some_and(|k| !is_multi_value_setting(k));
            let row = db::rehearsal::create_staged_action(
                &state.pool,
                &NewStagedAction {
                    id: &id,
                    guild_id: gid,
                    action_type: "create_channel",
                    purpose: if req.purpose.trim().is_empty() {
                        "custom"
                    } else {
                        req.purpose.trim()
                    },
                    setting_key: setting_key.as_deref(),
                    display_name: &name,
                    payload: &normalized_payload,
                    preview_summary: &preview_summary,
                    permission_summary: &perm_summary,
                    created_by: Some(&actor.user_id),
                },
                replace_same,
            )
            .await
            .map_err(|err| internal_db_error("create_staged_action", err))?;

            let preview = build_staged_channel_preview(&row, parent_name);
            let dto = StagedActionDto::from(row);
            Ok((
                StatusCode::CREATED,
                Json(CreateStagedActionResponse {
                    ok: true,
                    staged_action: dto,
                    channel: Some(preview),
                    role: None,
                    created_category_action,
                    created_category: created_category_preview,
                    warnings,
                }),
            )
                .into_response())
        }

        "create_role" => {
            let raw_name = req
                .payload
                .get("name")
                .and_then(|v| v.as_str())
                .or(req.display_name.as_deref())
                .unwrap_or("");
            let name = validate_role_name(raw_name)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            let raw_color = req
                .payload
                .get("color")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or_else(|| default_role_color_for_purpose(&req.purpose));
            let color = validate_role_color(raw_color)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            let hoist = req
                .payload
                .get("hoist")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mentionable = req
                .payload
                .get("mentionable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            // Duplicate role check against live Discord roles (exact same 409 contract)
            if !allow_duplicate
                && let Some(ref s) = snap
                && let Some(existing) = s
                    .roles
                    .values()
                    .find(|r| r.id.get() != gid && r.name.trim().eq_ignore_ascii_case(&name))
            {
                let bot_can_manage = s.bot_guild_perms.administrator()
                    || s.bot_guild_perms.contains(Permissions::MANAGE_ROLES);
                let member_count = s
                    .role_member_counts
                    .get(&existing.id.get())
                    .copied()
                    .unwrap_or(0);
                let existing_meta = build_role_meta(
                    gid,
                    existing,
                    s.bot_top_rank,
                    bot_can_manage,
                    member_count,
                    &gcfg,
                );
                return Ok((
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "error": format!("A role named @{} already exists in this server.", existing_meta.name),
                        "code": "role_already_exists",
                        "existing_role": existing_meta,
                    })),
                )
                    .into_response());
            }

            if let Some(ref s) = snap
                && !(s.bot_guild_perms.administrator()
                    || s.bot_guild_perms.contains(Permissions::MANAGE_ROLES))
            {
                warnings.push(
                    "Bot currently lacks Manage Roles; grant it before running Go Live."
                        .to_string(),
                );
            }

            let default_setting = default_role_setting_for_purpose(&req.purpose);
            let setting_key = resolve_setting_key_from_request(&req, default_setting);

            let mut perm_summary =
                vec!["Zero elevated Discord permissions (safe gating/cosmetic role)".to_string()];
            if hoist {
                perm_summary.push("Displayed separately in member sidebar".to_string());
            }
            if mentionable {
                perm_summary.push("Mentionable by server members".to_string());
            }
            if let Some(ref sk) = setting_key {
                perm_summary.push(format!("Bound automatically to {sk} on Go Live"));
            }

            let preview_summary = match setting_key.as_deref() {
                Some(sk) => format!("Create role @{name} (#{color:06x}) and bind to {sk}"),
                None => format!("Create role @{name} (#{color:06x})"),
            };

            let normalized_payload = serde_json::json!({
                "name": name,
                "color": color,
                "hoist": hoist,
                "mentionable": mentionable,
                "allow_duplicate": allow_duplicate,
            });
            let id = new_staged_id();
            let replace_same = setting_key
                .as_deref()
                .is_some_and(|k| !is_multi_value_setting(k));
            let row = db::rehearsal::create_staged_action(
                &state.pool,
                &NewStagedAction {
                    id: &id,
                    guild_id: gid,
                    action_type: "create_role",
                    purpose: if req.purpose.trim().is_empty() {
                        "custom"
                    } else {
                        req.purpose.trim()
                    },
                    setting_key: setting_key.as_deref(),
                    display_name: &name,
                    payload: &normalized_payload,
                    preview_summary: &preview_summary,
                    permission_summary: &perm_summary,
                    created_by: Some(&actor.user_id),
                },
                replace_same,
            )
            .await
            .map_err(|err| internal_db_error("create_staged_action", err))?;

            let preview = build_staged_role_preview(&row);
            let dto = StagedActionDto::from(row);
            Ok((
                StatusCode::CREATED,
                Json(CreateStagedActionResponse {
                    ok: true,
                    staged_action: dto,
                    channel: None,
                    role: Some(preview),
                    created_category_action: None,
                    created_category: None,
                    warnings,
                }),
            )
                .into_response())
        }

        "post_panel" => {
            let Some((panel_label, panel_desc)) = panel_purpose_display(&req.purpose) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Unsupported panel purpose. Use waiting_room, qa_forum, suggestion_board, ask_mod_parent, roles_panel, or census_panel.",
                ));
            };
            let channel_id_raw = req
                .payload
                .get("channel_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "payload.channel_id is required when staging a panel.",
                    )
                })?
                .to_string();

            let target_channel_label = if is_staged_id(&channel_id_raw) {
                let bare = strip_staged_prefix(&channel_id_raw);
                let Some(ch_name) = staged_channels_by_id.get(bare) else {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Staged target channel '{channel_id_raw}' was not found."),
                    ));
                };
                format!("#{ch_name} (staged)")
            } else {
                let cid = parse_snowflake(&channel_id_raw)
                    .map_err(|msg| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("channel_id: {msg}"))
                    })?
                    .get();
                if let Some(ref s) = snap {
                    s.channels
                        .get(&ChannelId::new(cid))
                        .map(|c| format!("#{}", c.base.name))
                        .ok_or_else(|| {
                            ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "Select a panel channel in this server.",
                            )
                        })?
                } else {
                    format!("#{cid}")
                }
            };

            let display_name = req
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(panel_label)
                .to_string();
            let preview_summary = format!("Post {panel_label} in {target_channel_label}");
            let perm_summary = vec![
                panel_desc.to_string(),
                format!("Target channel: {target_channel_label}"),
            ];
            let normalized_payload = serde_json::json!({
                "channel_id": channel_id_raw,
                "panel_type": req.purpose.trim().to_ascii_lowercase(),
            });
            let setting_key = req
                .setting_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| Some(format!("panel:{}", req.purpose.trim().to_ascii_lowercase())));

            let id = new_staged_id();
            let row = db::rehearsal::create_staged_action(
                &state.pool,
                &NewStagedAction {
                    id: &id,
                    guild_id: gid,
                    action_type: "post_panel",
                    purpose: req.purpose.trim(),
                    setting_key: setting_key.as_deref(),
                    display_name: &display_name,
                    payload: &normalized_payload,
                    preview_summary: &preview_summary,
                    permission_summary: &perm_summary,
                    created_by: Some(&actor.user_id),
                },
                true,
            )
            .await
            .map_err(|err| internal_db_error("create_staged_action", err))?;

            let dto = StagedActionDto::from(row);
            Ok((
                StatusCode::CREATED,
                Json(CreateStagedActionResponse {
                    ok: true,
                    staged_action: dto,
                    channel: None,
                    role: None,
                    created_category_action: None,
                    created_category: None,
                    warnings,
                }),
            )
                .into_response())
        }

        _ => unreachable!(),
    }
}

// ── Route 5: DELETE /api/rehearsal/staged/{id} & DELETE /api/rehearsal/staged ─

pub async fn delete_rehearsal_staged_item_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DeleteRehearsalResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let trimmed = strip_staged_prefix(&id);
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Invalid staged action ID.",
        ));
    }
    let _guard = lock_rehearsal_plan(&state, gid).await?;
    let deleted = db::rehearsal::delete_staged_action(&state.pool, gid, trimmed)
        .await
        .map_err(|err| internal_db_error("delete_staged_action", err))?;
    if deleted == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Staged action not found.",
        ));
    }
    Ok(Json(DeleteRehearsalResponse { ok: true, deleted }))
}

pub async fn clear_rehearsal_staged_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<DeleteRehearsalResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let _guard = lock_rehearsal_plan(&state, gid).await?;
    let deleted = db::rehearsal::clear_staged_actions(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("clear_staged_actions", err))?;
    Ok(Json(DeleteRehearsalResponse { ok: true, deleted }))
}

// ── Route 6: POST /api/rehearsal/simulate/sweeps ──────────────────────────────

fn apply_draft_overrides(
    base: &ResolvedGuildConfig,
    draft: &SimulateSweepsRequest,
) -> Result<(ResolvedGuildConfig, regex::Regex), ApiError> {
    let mut cfg = base.clone();
    if let Some(v) = draft.approval_enabled {
        cfg.approval_enabled = v;
    }
    if let Some(ref raw) = draft.approval_member_role_id {
        let t = raw.trim();
        if t.is_empty() || is_staged_id(t) {
            // Staged role does not exist on live Discord members yet.
            cfg.approval_member_role_id = None;
        } else {
            cfg.approval_member_role_id = Some(
                parse_snowflake(t)
                    .map_err(|m| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("approval_member_role_id: {m}"),
                        )
                    })?
                    .get(),
            );
        }
    }
    if let Some(ref raw) = draft.approval_unapproved_role_id {
        let t = raw.trim();
        if t.is_empty() || is_staged_id(t) {
            cfg.approval_unapproved_role_id = None;
        } else {
            cfg.approval_unapproved_role_id = Some(
                parse_snowflake(t)
                    .map_err(|m| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("approval_unapproved_role_id: {m}"),
                        )
                    })?
                    .get(),
            );
        }
    }
    if let Some(ref raw) = draft.pronoun_regex {
        let t = raw.trim();
        if !t.is_empty() {
            if t.len() > 256 {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Pronoun pattern exceeds 256-character limit.",
                ));
            }
            cfg.pronoun_regex = t.to_string();
        }
    }
    if let Some(ref raw) = draft.approval_existing_member_policy {
        match raw.trim() {
            "" => {}
            val @ ("new_joins_only" | "audit_only" | "enforce_all") => {
                cfg.approval_existing_member_policy = val.to_string();
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "approval_existing_member_policy must be 'new_joins_only', 'audit_only', or 'enforce_all'.",
                ));
            }
        }
    }
    match &draft.approval_grandfathered_before {
        None => {}
        Some(None) => {
            cfg.approval_grandfathered_before = None;
        }
        Some(Some(raw)) => {
            let t = raw.trim();
            if t.is_empty() {
                cfg.approval_grandfathered_before = None;
            } else {
                let dt = DateTime::parse_from_rfc3339(t).map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "approval_grandfathered_before must be a valid RFC3339 timestamp.",
                    )
                })?;
                cfg.approval_grandfathered_before = Some(
                    dt.with_timezone(&Utc)
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string(),
                );
            }
        }
    }
    if let Some(ref list) = draft.restricted_role_ids {
        let mut set = HashSet::new();
        for raw in list {
            let t = raw.trim();
            if t.is_empty() || is_staged_id(t) {
                continue;
            }
            let id = parse_snowflake(t)
                .map_err(|m| {
                    ApiError::new(StatusCode::BAD_REQUEST, format!("restricted_role_ids: {m}"))
                })?
                .get();
            set.insert(id);
        }
        cfg.restricted_role_ids = set;
    }
    if let Some(v) = draft.welcome_wagon_enabled {
        cfg.welcome_wagon_enabled = v;
    }
    if let Some(ref raw) = draft.welcome_new_in_town_role_id {
        let t = raw.trim();
        if t.is_empty() || is_staged_id(t) {
            cfg.welcome_new_in_town_role_id = None;
        } else {
            cfg.welcome_new_in_town_role_id = Some(
                parse_snowflake(t)
                    .map_err(|m| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("welcome_new_in_town_role_id: {m}"),
                        )
                    })?
                    .get(),
            );
        }
    }
    if let Some(thresh) = draft.welcome_graduation_threshold {
        if thresh <= 0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "welcome_graduation_threshold must be a positive integer.",
            ));
        }
        cfg.welcome_graduation_threshold = thresh;
    }

    let re = RegexBuilder::new(&cfg.pronoun_regex)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Pronoun pattern is invalid or exceeds complexity limits.",
            )
        })?;

    Ok((cfg, re))
}

async fn run_sweep_simulation(
    state: &AppState,
    gid: u64,
    base_cfg: &ResolvedGuildConfig,
    draft: &SimulateSweepsRequest,
) -> Result<SimulateSweepsResponse, ApiError> {
    let (eff_cfg, pronoun_re) = apply_draft_overrides(base_cfg, draft)?;
    let policy = ExistingMemberPolicy::from_config(&eff_cfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, &eff_cfg).await;
    let now = Utc::now();

    let last_reconciled_at: Option<DateTime<Utc>> = db::jobs::get_last_run(
        &state.pool,
        gid,
        crate::bot::approval::JOB_ONBOARDING_RECONCILE,
    )
    .await
    .ok()
    .flatten();
    let is_first_boot = last_reconciled_at.is_none();

    struct CachedSimMember {
        user_id: u64,
        display_name: String,
        effective_name: Option<String>,
        roles: Vec<RoleId>,
        is_owner: bool,
        is_pending: bool,
        is_guest: bool,
        is_staff: bool,
        above_or_equal_bot: bool,
        joined_at: Option<DateTime<Utc>>,
    }

    let mut role_names: HashMap<RoleId, String> = HashMap::new();
    let mut members: Vec<CachedSimMember> = Vec::new();
    let mut guild_human_members = 0usize;
    let mut guild_staff_members = 0usize;

    if let Some(handle) = state.discord_handle().await {
        let bot_uid = handle.cache.current_user().id;
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            let role_positions: HashMap<RoleId, i16> =
                guild.roles.iter().map(|r| (r.id, r.position)).collect();
            for r in guild.roles.iter() {
                role_names.insert(r.id, r.name.to_string());
            }
            let bot_is_owner = bot_uid == guild.owner_id;
            let bot_top_rank = guild
                .members
                .get(&bot_uid)
                .and_then(|bm| member_top_role_rank(&bm.roles, &role_positions));

            for m in guild.members.iter() {
                if m.user.bot() {
                    continue;
                }
                guild_human_members += 1;
                let is_owner = m.user.id == guild.owner_id;
                let staff_flag = is_owner
                    || is_staff_member(
                        &state.config,
                        &eff_cfg,
                        m.user.id.get(),
                        &m.roles,
                        guild.member_permissions(m),
                    );
                if staff_flag {
                    guild_staff_members += 1;
                }
                let member_rank = member_top_role_rank(&m.roles, &role_positions);
                let above_or_equal_bot =
                    is_member_at_or_above_bot(member_rank, bot_top_rank, bot_is_owner);
                let joined_at = m
                    .joined_at
                    .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0));
                let effective_name = m
                    .nick
                    .as_deref()
                    .or(m.user.global_name.as_deref())
                    .map(str::to_string);

                members.push(CachedSimMember {
                    user_id: m.user.id.get(),
                    display_name: m.display_name().to_string(),
                    effective_name,
                    roles: m.roles.to_vec(),
                    is_owner,
                    is_pending: m.pending(),
                    is_guest: m.flags.contains(GuildMemberFlags::IS_GUEST),
                    is_staff: staff_flag,
                    above_or_equal_bot,
                    joined_at,
                });
            }
        }
    }

    let role_label = |rid: RoleId, fallback: &str| -> String {
        role_names
            .get(&rid)
            .map(|n| format!("@{n}"))
            .unwrap_or_else(|| fallback.to_string())
    };
    let member_role_opt = eff_cfg.approval_member_role_id.map(RoleId::new);
    let unapproved_role_opt = eff_cfg.approval_unapproved_role_id.map(RoleId::new);
    let nit_role_opt = eff_cfg.welcome_new_in_town_role_id.map(RoleId::new);

    let member_role_name = member_role_opt
        .map(|r| role_label(r, "@Member"))
        .unwrap_or_else(|| "@Member".to_string());
    let unapproved_role_name = unapproved_role_opt
        .map(|r| role_label(r, "@Unapproved"))
        .unwrap_or_else(|| "@Unapproved".to_string());
    let nit_role_name = nit_role_opt
        .map(|r| role_label(r, "@New In Town"))
        .unwrap_or_else(|| "@New In Town".to_string());

    // 1. Pronoun Enforcement Sweep Dry-Run
    let mut enf_evaluated = 0usize;
    let mut enf_would_revert = 0usize;
    let mut enf_grandfathered = 0usize;
    let mut enf_staff_exempted = 0usize;
    let mut enf_compliant = 0usize;
    let mut enf_revert_samples: Vec<SweepMemberSampleDto> = Vec::new();
    let mut enf_other_samples: Vec<SweepMemberSampleDto> = Vec::new();

    // 2. Missed-Join Reconcile Dry-Run
    let mut rec_evaluated = 0usize;
    let mut rec_assign_unapp = 0usize;
    let mut rec_auto_approve = 0usize;
    let mut rec_veterans_protected = 0usize;
    let mut rec_action_samples: Vec<SweepMemberSampleDto> = Vec::new();
    let mut rec_protected_samples: Vec<SweepMemberSampleDto> = Vec::new();

    for m in &members {
        let before_roles: Vec<String> = m
            .roles
            .iter()
            .filter_map(|rid| role_names.get(rid).map(|n| format!("@{n}")))
            .collect();
        let has_member_role = member_role_opt.is_some_and(|rid| m.roles.contains(&rid));
        let has_unapproved_role = unapproved_role_opt.is_some_and(|rid| m.roles.contains(&rid));
        let has_nit_role = nit_role_opt.is_some_and(|rid| m.roles.contains(&rid));
        let joined_iso = m
            .joined_at
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());

        // Pronoun enforcement evaluation
        if has_member_role {
            enf_evaluated += 1;
            let input = EnforcementMemberInput {
                is_bot: false,
                is_owner: m.is_owner,
                is_pending: m.is_pending,
                is_staff: m.is_staff,
                above_or_equal_bot: m.above_or_equal_bot,
                has_member_role,
                joined_at: m.joined_at,
                effective_name: m.effective_name.as_deref(),
            };
            let matches_pronouns = m
                .effective_name
                .as_deref()
                .is_some_and(|n| matches_pronoun_policy(n, &pronoun_re));

            if m.is_staff || m.is_owner {
                enf_staff_exempted += 1;
                if enf_other_samples.len() < 10 {
                    enf_other_samples.push(SweepMemberSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso.clone(),
                        action: "staff_exempt".to_string(),
                        before_roles: before_roles.clone(),
                        after_roles: before_roles.clone(),
                        reason:
                            "Staff and server owners are always exempt from pronoun enforcement."
                                .to_string(),
                    });
                }
            } else if matches_pronouns {
                enf_compliant += 1;
            } else if is_member_grandfathered(m.joined_at, policy, grandfather_cutoff) {
                enf_grandfathered += 1;
                if enf_other_samples.len() < 10 {
                    enf_other_samples.push(SweepMemberSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso.clone(),
                        action: "grandfathered".to_string(),
                        before_roles: before_roles.clone(),
                        after_roles: before_roles.clone(),
                        reason: "Protected by existing-member grandfathering cutoff.".to_string(),
                    });
                }
            } else if should_revert_member_for_pronouns(
                &input,
                &pronoun_re,
                policy,
                grandfather_cutoff,
            ) {
                enf_would_revert += 1;
                if enf_revert_samples.len() < MAX_SIMULATION_SAMPLES {
                    let mut after_roles: Vec<String> = before_roles
                        .iter()
                        .filter(|r| {
                            *r != &member_role_name && (!has_nit_role || *r != &nit_role_name)
                        })
                        .cloned()
                        .collect();
                    if !after_roles.contains(&unapproved_role_name) {
                        after_roles.push(unapproved_role_name.clone());
                    }
                    enf_revert_samples.push(SweepMemberSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso.clone(),
                        action: if policy == ExistingMemberPolicy::AuditOnly {
                            "audit_only".to_string()
                        } else {
                            "revert".to_string()
                        },
                        before_roles: before_roles.clone(),
                        after_roles: if policy == ExistingMemberPolicy::AuditOnly {
                            before_roles.clone()
                        } else {
                            after_roles
                        },
                        reason: "Nickname does not match pronoun pattern.".to_string(),
                    });
                }
            }
        }

        // Missed-join reconciliation evaluation
        rec_evaluated += 1;
        let has_restricted = m.roles.iter().any(|rid| {
            is_restricted_role(rid.get(), role_names.get(rid).map(String::as_str), &eff_cfg)
        });
        let rec_input = MemberOnboardingInput {
            is_bot: false,
            is_owner: m.is_owner,
            is_pending: m.is_pending,
            is_guest: m.is_guest,
            is_staff: m.is_staff,
            above_or_equal_bot: m.above_or_equal_bot,
            has_member_role,
            has_unapproved_role,
            roles_empty: m.roles.is_empty(),
            has_restricted_role_name: has_restricted,
            joined_at: m.joined_at,
            server_nick: m.effective_name.as_deref(),
        };

        let missed_action = if member_role_opt.is_some() && unapproved_role_opt.is_some() {
            classify_member_for_reconciliation_with_policy(
                &rec_input,
                &pronoun_re,
                last_reconciled_at,
                now,
                policy,
                grandfather_cutoff,
            )
        } else {
            MissedJoinAction::Skip
        };

        match missed_action {
            MissedJoinAction::AssignUnapproved => {
                rec_assign_unapp += 1;
                if rec_action_samples.len() < MAX_SIMULATION_SAMPLES {
                    let mut after = before_roles.clone();
                    if !after.contains(&unapproved_role_name) {
                        after.push(unapproved_role_name.clone());
                    }
                    rec_action_samples.push(SweepMemberSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso.clone(),
                        action: "assign_unapproved".to_string(),
                        before_roles,
                        after_roles: after,
                        reason: "Post-cutoff newcomer without pronouns would enter waiting room."
                            .to_string(),
                    });
                }
            }
            MissedJoinAction::AutoApprove => {
                rec_auto_approve += 1;
                if rec_action_samples.len() < MAX_SIMULATION_SAMPLES {
                    let mut after: Vec<String> = before_roles
                        .iter()
                        .filter(|r| *r != &unapproved_role_name)
                        .cloned()
                        .collect();
                    if !after.contains(&member_role_name) {
                        after.push(member_role_name.clone());
                    }
                    rec_action_samples.push(SweepMemberSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso.clone(),
                        action: "auto_approve".to_string(),
                        before_roles,
                        after_roles: after,
                        reason: "Nickname already satisfies pronoun pattern; would auto-approve."
                            .to_string(),
                    });
                }
            }
            MissedJoinAction::Skip => {
                if !has_member_role
                    && !has_unapproved_role
                    && !m.is_staff
                    && !m.is_owner
                    && !has_restricted
                    && is_member_grandfathered(m.joined_at, policy, grandfather_cutoff)
                {
                    rec_veterans_protected += 1;
                    if rec_protected_samples.len() < 10 {
                        rec_protected_samples.push(SweepMemberSampleDto {
                            user_id: m.user_id.to_string(),
                            display_name: m.display_name.clone(),
                            joined_at: joined_iso.clone(),
                            action: "veteran_protected".to_string(),
                            before_roles: before_roles.clone(),
                            after_roles: before_roles,
                            reason: "Existing veteran protected by grandfathering cutoff."
                                .to_string(),
                        });
                    }
                }
            }
        }
    }

    let enf_decision = evaluate_enforcement_sweep_decision(policy, enf_would_revert, enf_evaluated);
    let (enf_cb_triggered, enf_cb_reason) = match &enf_decision {
        EnforcementSweepDecision::CircuitBreakerTripped { reason, .. } => {
            (true, Some(reason.clone()))
        }
        _ => (false, None),
    };
    let would_send_dms = match enf_decision {
        EnforcementSweepDecision::Proceed { count } => count,
        _ => 0,
    };
    let would_post_mod_log_cards = match enf_decision {
        EnforcementSweepDecision::NoCandidates | EnforcementSweepDecision::AuditOnly { .. } => 0,
        EnforcementSweepDecision::CircuitBreakerTripped { .. } => 1,
        EnforcementSweepDecision::Proceed { count } => {
            if count > ENFORCEMENT_DIGEST_THRESHOLD {
                1
            } else {
                count
            }
        }
    };

    let mut enf_samples = enf_revert_samples;
    if enf_samples.len() < MAX_SIMULATION_SAMPLES {
        let remaining = MAX_SIMULATION_SAMPLES - enf_samples.len();
        enf_samples.extend(enf_other_samples.into_iter().take(remaining));
    }

    let rec_total_candidates = rec_assign_unapp + rec_auto_approve;
    let rec_plan = evaluate_reconcile_sweep_plan(policy, rec_total_candidates, is_first_boot);
    let (rec_cb_triggered, rec_cb_reason) = match rec_plan {
        ReconcileSweepPlan::CircuitBreakerTripped { reason, .. } => (true, Some(reason)),
        _ => (false, None),
    };
    let mut rec_samples = rec_action_samples;
    if rec_samples.len() < MAX_SIMULATION_SAMPLES {
        let remaining = MAX_SIMULATION_SAMPLES - rec_samples.len();
        rec_samples.extend(rec_protected_samples.into_iter().take(remaining));
    }

    // 3. Welcome Wagon Dry-Run (graduation suggestions & falling-off detection)
    let mut ww_holders = 0usize;
    let mut ww_would_suggest = 0usize;
    let mut ww_would_flag = 0usize;
    let mut ww_samples: Vec<WelcomeWagonSampleDto> = Vec::new();

    if let Some(nit_rid) = nit_role_opt {
        let counts = db::activity::get_all_message_counts(&state.pool, gid)
            .await
            .unwrap_or_default();
        let checkin_settings = db::onboarding::checkins::get_settings(&state.pool, gid)
            .await
            .unwrap_or_else(|_| db::onboarding::checkins::CheckinSettings::default_for(gid));
        let falling_cutoff = (now
            - Duration::days(i64::from(checkin_settings.falling_off_days.max(1))))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
        let falling_ids: HashSet<u64> =
            db::onboarding::welcome_queue::list_falling_off_candidates_for_scope(
                &state.pool,
                gid,
                &eff_cfg.privacy_scope_key,
                &falling_cutoff,
            )
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| from_db_id(c.user_id).map(|n| n.get()))
            .collect();

        for m in &members {
            if !m.roles.contains(&nit_rid) {
                continue;
            }
            ww_holders += 1;
            let msg_count = counts.get(&m.user_id).copied().unwrap_or(0);
            let joined_iso = m
                .joined_at
                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            let joined_days_ago = m
                .joined_at
                .map(|dt| now.signed_duration_since(dt).num_days().max(0));
            if msg_count >= eff_cfg.welcome_graduation_threshold {
                ww_would_suggest += 1;
                if ww_samples.len() < MAX_SIMULATION_SAMPLES {
                    ww_samples.push(WelcomeWagonSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso,
                        joined_days_ago,
                        action: "suggest_graduation".to_string(),
                        message_count: msg_count,
                        reason: format!(
                            "Reached {msg_count} messages (threshold: {}).",
                            eff_cfg.welcome_graduation_threshold
                        ),
                    });
                }
            } else if falling_ids.contains(&m.user_id)
                || (msg_count == 0
                    && m.joined_at.is_some_and(|j| {
                        now.signed_duration_since(j)
                            >= Duration::days(i64::from(checkin_settings.falling_off_days.max(1)))
                    }))
            {
                ww_would_flag += 1;
                if ww_samples.len() < MAX_SIMULATION_SAMPLES {
                    ww_samples.push(WelcomeWagonSampleDto {
                        user_id: m.user_id.to_string(),
                        display_name: m.display_name.clone(),
                        joined_at: joined_iso,
                        joined_days_ago,
                        action: "flag_falling_off".to_string(),
                        message_count: msg_count,
                        reason: format!(
                            "Zero messages after {}+ days since joining.",
                            checkin_settings.falling_off_days
                        ),
                    });
                }
            }
        }
    }

    Ok(SimulateSweepsResponse {
        guild_human_members,
        guild_staff_members,
        pronoun_enforcement: PronounEnforcementSimDto {
            policy: policy.as_str().to_string(),
            evaluated_members: enf_evaluated,
            would_revert_count: enf_would_revert,
            grandfathered_skipped: enf_grandfathered,
            staff_exempted: enf_staff_exempted,
            compliant_count: enf_compliant,
            circuit_breaker_triggered: enf_cb_triggered,
            circuit_breaker_reason: enf_cb_reason,
            would_send_dms,
            would_post_mod_log_cards,
            samples: enf_samples,
        },
        missed_join_reconcile: MissedJoinReconcileSimDto {
            evaluated_members: rec_evaluated,
            would_assign_unapproved: rec_assign_unapp,
            would_auto_approve: rec_auto_approve,
            veterans_protected: rec_veterans_protected,
            circuit_breaker_triggered: rec_cb_triggered,
            circuit_breaker_reason: rec_cb_reason,
            samples: rec_samples,
        },
        welcome_wagon: WelcomeWagonSimDto {
            newcomer_role_holders: ww_holders,
            would_suggest_graduation: ww_would_suggest,
            would_flag_falling_off: ww_would_flag,
            samples: ww_samples,
        },
    })
}

pub async fn simulate_rehearsal_sweeps_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SimulateSweepsRequest>,
) -> Result<Json<SimulateSweepsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;
    let res = run_sweep_simulation(&state, gid, &gcfg, &payload).await?;
    Ok(Json(res))
}

// ── Route 7: POST /api/rehearsal/simulate/member ──────────────────────────────

pub async fn simulate_rehearsal_member_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(req): Json<SimulateMemberRequest>,
) -> Result<Json<SimulateMemberResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let base_cfg = state.guild_config(gid).await;
    let draft = req.draft_config.clone().unwrap_or_default();
    let (eff_cfg, pronoun_re) = apply_draft_overrides(&base_cfg, &draft)?;
    let policy = ExistingMemberPolicy::from_config(&eff_cfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, &eff_cfg).await;
    let now = Utc::now();

    let scenario = req.scenario.trim().to_ascii_lowercase();
    if !matches!(
        scenario.as_str(),
        "join" | "nickname_change" | "enforcement_sweep" | "command_access" | "supporter_claim"
    ) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "scenario must be 'join', 'nickname_change', 'enforcement_sweep', 'command_access', or 'supporter_claim'.",
        ));
    }

    // Load live role names and guild name from cache if connected.
    let mut role_names: HashMap<u64, String> = HashMap::new();
    let mut guild_name = eff_cfg
        .guild_name
        .clone()
        .unwrap_or_else(|| "this server".to_string());
    struct LiveSimMemberData {
        name: String,
        roles: Vec<RoleId>,
        joined_at: Option<DateTime<Utc>>,
        is_staff: bool,
        is_restricted: bool,
    }
    let mut live_member_data: Option<LiveSimMemberData> = None;

    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(gid))
    {
        guild_name = guild.name.to_string();
        for r in guild.roles.iter() {
            role_names.insert(r.id.get(), r.name.to_string());
        }
        if let Some(ref uid_raw) = req.user_id {
            let trimmed = uid_raw.trim();
            if !trimmed.is_empty() {
                let uid = parse_snowflake(trimmed)
                    .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, format!("user_id: {m}")))?
                    .get();
                if let Some(m) = guild.members.get(&UserId::new(uid)) {
                    let is_staff = m.user.id == guild.owner_id
                        || is_staff_member(
                            &state.config,
                            &eff_cfg,
                            uid,
                            &m.roles,
                            guild.member_permissions(m),
                        );
                    let is_restricted = m.roles.iter().any(|rid| {
                        is_restricted_role(
                            rid.get(),
                            role_names.get(&rid.get()).map(String::as_str),
                            &eff_cfg,
                        )
                    });
                    let joined_at = m
                        .joined_at
                        .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0));
                    let eff_name = m
                        .nick
                        .as_deref()
                        .or(m.user.global_name.as_deref())
                        .unwrap_or(&m.user.name)
                        .to_string();
                    live_member_data = Some(LiveSimMemberData {
                        name: eff_name,
                        roles: m.roles.to_vec(),
                        joined_at,
                        is_staff,
                        is_restricted,
                    });
                } else {
                    return Err(ApiError::new(
                        StatusCode::NOT_FOUND,
                        "Member not found in server cache.",
                    ));
                }
            }
        }
    }

    let member_role_name = eff_cfg
        .approval_member_role_id
        .and_then(|id| role_names.get(&id).cloned())
        .map(|n| format!("@{n}"))
        .unwrap_or_else(|| "@Approved Member".to_string());
    let unapproved_role_name = eff_cfg
        .approval_unapproved_role_id
        .and_then(|id| role_names.get(&id).cloned())
        .map(|n| format!("@{n}"))
        .unwrap_or_else(|| "@Unapproved".to_string());
    let nit_role_name = eff_cfg
        .welcome_new_in_town_role_id
        .and_then(|id| role_names.get(&id).cloned())
        .map(|n| format!("@{n}"))
        .unwrap_or_else(|| "@New In Town".to_string());
    let supporter_role_name = "@Supporter".to_string();

    struct SimSubject {
        display_name: String,
        is_real_member: bool,
        joined_days_ago: Option<i64>,
        joined_at: Option<DateTime<Utc>>,
        has_member: bool,
        has_unapproved: bool,
        has_nit: bool,
        is_staff: bool,
        is_restricted: bool,
        before_roles: Vec<String>,
    }

    let subject = if let Some(LiveSimMemberData {
        name,
        roles,
        joined_at,
        is_staff,
        is_restricted,
    }) = live_member_data
    {
        let joined_days_ago = joined_at.map(|dt| now.signed_duration_since(dt).num_days().max(0));
        let before_roles: Vec<String> = roles
            .iter()
            .map(|r| {
                role_names
                    .get(&r.get())
                    .map(|n| format!("@{n}"))
                    .unwrap_or_else(|| format!("@role-{}", r.get()))
            })
            .collect();
        SimSubject {
            display_name: name,
            is_real_member: true,
            joined_days_ago,
            joined_at,
            has_member: eff_cfg
                .approval_member_role_id
                .is_some_and(|id| roles.contains(&RoleId::new(id))),
            has_unapproved: eff_cfg
                .approval_unapproved_role_id
                .is_some_and(|id| roles.contains(&RoleId::new(id))),
            has_nit: eff_cfg
                .welcome_new_in_town_role_id
                .is_some_and(|id| roles.contains(&RoleId::new(id))),
            is_staff,
            is_restricted,
            before_roles,
        }
    } else {
        let persona = req
            .persona
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("newcomer_no_pronouns");

        match persona {
            "newcomer_with_pronouns" => SimSubject {
                display_name: "Alex (they/them)".to_string(),
                is_real_member: false,
                joined_days_ago: Some(0),
                joined_at: Some(now),
                has_member: false,
                has_unapproved: scenario == "nickname_change",
                has_nit: false,
                is_staff: false,
                is_restricted: false,
                before_roles: if scenario == "nickname_change" {
                    vec![unapproved_role_name.clone()]
                } else {
                    vec![]
                },
            },
            "newcomer_no_pronouns" => SimSubject {
                display_name: "Jordan".to_string(),
                is_real_member: false,
                joined_days_ago: Some(0),
                joined_at: Some(now),
                has_member: scenario == "enforcement_sweep",
                has_unapproved: scenario == "nickname_change",
                has_nit: scenario == "enforcement_sweep",
                is_staff: false,
                is_restricted: false,
                before_roles: match scenario.as_str() {
                    "enforcement_sweep" => vec![member_role_name.clone(), nit_role_name.clone()],
                    "nickname_change" => vec![unapproved_role_name.clone()],
                    _ => vec![],
                },
            },
            "veteran_no_pronouns" => {
                let joined = now - Duration::days(730);
                SimSubject {
                    display_name: "Casey".to_string(),
                    is_real_member: false,
                    joined_days_ago: Some(730),
                    joined_at: Some(joined),
                    has_member: true,
                    has_unapproved: false,
                    has_nit: false,
                    is_staff: false,
                    is_restricted: false,
                    before_roles: vec![member_role_name.clone()],
                }
            }
            "staff_no_pronouns" => {
                let joined = now - Duration::days(400);
                SimSubject {
                    display_name: "Taylor".to_string(),
                    is_real_member: false,
                    joined_days_ago: Some(400),
                    joined_at: Some(joined),
                    has_member: true,
                    has_unapproved: false,
                    has_nit: false,
                    is_staff: true,
                    is_restricted: false,
                    before_roles: vec!["@Moderator".to_string(), member_role_name.clone()],
                }
            }
            "restricted_member" => {
                let joined = now - Duration::days(30);
                SimSubject {
                    display_name: "Riley (she/her)".to_string(),
                    is_real_member: false,
                    joined_days_ago: Some(30),
                    joined_at: Some(joined),
                    has_member: false,
                    has_unapproved: false,
                    has_nit: false,
                    is_staff: false,
                    is_restricted: true,
                    before_roles: vec!["@Timeout".to_string()],
                }
            }
            "custom" => {
                let custom = req.custom_member.as_ref().ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "custom_member is required when persona is 'custom'.",
                    )
                })?;
                let days = custom.joined_days_ago.unwrap_or(0).max(0);
                let joined = now - Duration::days(days);
                let parsed_rids: Vec<u64> = custom
                    .role_ids
                    .iter()
                    .filter_map(|s| s.trim().parse::<u64>().ok())
                    .collect();
                let before_roles: Vec<String> = custom
                    .role_ids
                    .iter()
                    .map(|raw| {
                        let t = raw.trim();
                        if let Ok(id) = t.parse::<u64>()
                            && let Some(n) = role_names.get(&id)
                        {
                            return format!("@{n}");
                        }
                        if t.starts_with('@') {
                            t.to_string()
                        } else {
                            format!("@{t}")
                        }
                    })
                    .collect();
                let is_staff = parsed_rids
                    .iter()
                    .any(|id| eff_cfg.flag_moderator_role_ids.contains(id));
                let is_restricted = parsed_rids.iter().any(|id| {
                    is_restricted_role(*id, role_names.get(id).map(String::as_str), &eff_cfg)
                });
                SimSubject {
                    display_name: truncate_chars(custom.display_name.trim(), 64),
                    is_real_member: false,
                    joined_days_ago: Some(days),
                    joined_at: Some(joined),
                    has_member: eff_cfg
                        .approval_member_role_id
                        .is_some_and(|id| parsed_rids.contains(&id)),
                    has_unapproved: eff_cfg
                        .approval_unapproved_role_id
                        .is_some_and(|id| parsed_rids.contains(&id)),
                    has_nit: eff_cfg
                        .welcome_new_in_town_role_id
                        .is_some_and(|id| parsed_rids.contains(&id)),
                    is_staff,
                    is_restricted,
                    before_roles,
                }
            }
            other => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown persona '{other}'."),
                ));
            }
        }
    };

    let mut steps: Vec<SimulatedStepDto> = Vec::new();
    let mut after_roles = subject.before_roles.clone();
    let mut discord_previews: Vec<SimulatedDiscordPreviewDto> = Vec::new();
    let mut after_has_member = subject.has_member;
    let mut after_has_unapproved = subject.has_unapproved;

    fn push_sim_step(
        steps: &mut Vec<SimulatedStepDto>,
        kind: &str,
        target: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let order = steps.len() + 1;
        steps.push(SimulatedStepDto {
            order,
            kind: kind.to_string(),
            target: target.into(),
            detail: detail.into(),
        });
    }

    let (outcome_badge, summary) = match scenario.as_str() {
        "join" => {
            if !eff_cfg.approval_enabled {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Approval Gate",
                    "Member approval is disabled in this configuration; no join roles are modified.",
                );
                (
                    "no_change".to_string(),
                    format!(
                        "{} joins {} with no approval gate changes.",
                        subject.display_name, guild_name
                    ),
                )
            } else if subject.is_restricted {
                push_sim_step(
                    &mut steps,
                    "block",
                    "Restricted Role Guard",
                    "Member carries a restricted role; bot skips automatic onboarding approval.",
                );
                (
                    "blocked".to_string(),
                    format!(
                        "{} is restricted and skipped by automatic onboarding.",
                        subject.display_name
                    ),
                )
            } else {
                let matches = matches_pronoun_policy(&subject.display_name, &pronoun_re);
                push_sim_step(
                    &mut steps,
                    "check",
                    "Pronoun Policy",
                    if matches {
                        format!(
                            "Display name '{}' matches configured pronoun pattern.",
                            subject.display_name
                        )
                    } else {
                        format!(
                            "Display name '{}' does not include pronouns matching the configured pattern.",
                            subject.display_name
                        )
                    },
                );
                if matches {
                    if !after_roles.contains(&member_role_name) {
                        after_roles.push(member_role_name.clone());
                    }
                    after_has_member = true;
                    after_has_unapproved = false;
                    push_sim_step(
                        &mut steps,
                        "role_add",
                        member_role_name.clone(),
                        "Would grant Approved Member role immediately.",
                    );
                    let is_preexisting = is_preexisting_member_for_welcome_enrollment(
                        subject.joined_at,
                        grandfather_cutoff,
                        None,
                        now,
                    );
                    if eff_cfg.welcome_wagon_enabled && !is_preexisting {
                        if !after_roles.contains(&nit_role_name) {
                            after_roles.push(nit_role_name.clone());
                        }
                        push_sim_step(
                            &mut steps,
                            "role_add",
                            nit_role_name.clone(),
                            "Would enroll newcomer into Welcome Wagon queue.",
                        );
                    }
                    discord_previews.push(SimulatedDiscordPreviewDto {
                        destination: format!("DM to {}", subject.display_name),
                        title: format!("Welcome to {guild_name}!"),
                        body: "Your pronouns were already detected, so your full server access is active right away.".to_string(),
                    });
                    (
                        "approved".to_string(),
                        format!(
                            "{} would be auto-approved with {}.",
                            subject.display_name, member_role_name
                        ),
                    )
                } else {
                    if !after_roles.contains(&unapproved_role_name) {
                        after_roles.push(unapproved_role_name.clone());
                    }
                    after_has_unapproved = true;
                    push_sim_step(
                        &mut steps,
                        "role_add",
                        unapproved_role_name.clone(),
                        "Would assign Waiting Room / Unapproved role until pronouns are set.",
                    );
                    push_sim_step(
                        &mut steps,
                        "channel_post",
                        "#waiting-room",
                        "Would post welcome card with one-click pronoun buttons.",
                    );
                    discord_previews.push(SimulatedDiscordPreviewDto {
                        destination: "#waiting-room".to_string(),
                        title: format!("Welcome to {guild_name}, {}!", subject.display_name),
                        body: "Pick your pronouns using the buttons below (or run /pronouns) to unlock the rest of the server.".to_string(),
                    });
                    (
                        "waiting_room".to_string(),
                        format!(
                            "{} would be placed in the waiting room ({}) until pronouns are added.",
                            subject.display_name, unapproved_role_name
                        ),
                    )
                }
            }
        }

        "nickname_change" => {
            let next_nick = req
                .new_nickname
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&subject.display_name);
            let matches = matches_pronoun_policy(next_nick, &pronoun_re);
            push_sim_step(
                &mut steps,
                "check",
                "Updated Nickname",
                format!(
                    "Evaluating nickname '{}' against pronoun regex -> {}.",
                    next_nick,
                    if matches { "MATCH" } else { "NO MATCH" }
                ),
            );

            if subject.is_staff {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Staff Exemption",
                    "Staff members are exempt from automated pronoun gating.",
                );
                (
                    "protected".to_string(),
                    format!(
                        "{} is staff and exempt from pronoun gating.",
                        subject.display_name
                    ),
                )
            } else if subject.is_restricted {
                push_sim_step(
                    &mut steps,
                    "block",
                    "Restricted Role Guard",
                    "Member holds a moderation restriction role and cannot self-approve via nickname edits.",
                );
                (
                    "blocked".to_string(),
                    format!(
                        "{} holds a restricted role; self-approval is blocked.",
                        subject.display_name
                    ),
                )
            } else if subject.has_unapproved && matches {
                after_roles.retain(|r| r != &unapproved_role_name);
                if !after_roles.contains(&member_role_name) {
                    after_roles.push(member_role_name.clone());
                }
                after_has_unapproved = false;
                after_has_member = true;
                push_sim_step(
                    &mut steps,
                    "role_remove",
                    unapproved_role_name.clone(),
                    "Would remove Waiting Room role.",
                );
                push_sim_step(
                    &mut steps,
                    "role_add",
                    member_role_name.clone(),
                    "Would grant Approved Member role.",
                );
                if eff_cfg.welcome_wagon_enabled {
                    if !after_roles.contains(&nit_role_name) {
                        after_roles.push(nit_role_name.clone());
                    }
                    push_sim_step(
                        &mut steps,
                        "role_add",
                        nit_role_name.clone(),
                        "Would add New In Town role for Welcome Wagon.",
                    );
                }
                discord_previews.push(SimulatedDiscordPreviewDto {
                    destination: format!("DM to {next_nick}"),
                    title: format!("You're in! Welcome to {guild_name}"),
                    body: "Thanks for adding your pronouns. Your full server channels are now unlocked.".to_string(),
                });
                (
                    "approved".to_string(),
                    format!(
                        "Changing nickname to '{next_nick}' would auto-approve {} into {}.",
                        subject.display_name, member_role_name
                    ),
                )
            } else if subject.has_member && !matches {
                if is_member_grandfathered(subject.joined_at, policy, grandfather_cutoff) {
                    push_sim_step(
                        &mut steps,
                        "skip",
                        "Grandfather Protection",
                        "Member joined before the grandfathering cutoff; no revert occurs.",
                    );
                    (
                        "protected".to_string(),
                        format!(
                            "{} is grandfathered and will not be reverted for removing pronouns.",
                            subject.display_name
                        ),
                    )
                } else if policy == ExistingMemberPolicy::AuditOnly {
                    push_sim_step(
                        &mut steps,
                        "skip",
                        "Audit-Only Policy",
                        "Policy is audit_only; bot logs observation only with zero role changes.",
                    );
                    (
                        "protected".to_string(),
                        "Audit-only policy prevents automatic role removal.".to_string(),
                    )
                } else {
                    push_sim_step(
                        &mut steps,
                        "check",
                        "Grace Window",
                        "Hourly enforcement sweep would flag missing pronouns if not restored.",
                    );
                    (
                        "reverted".to_string(),
                        format!(
                            "Without pronouns in '{next_nick}', {} would be queued for revert on the next enforcement check.",
                            subject.display_name
                        ),
                    )
                }
            } else {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "No Role Change",
                    "No onboarding transition triggered.",
                );
                (
                    "no_change".to_string(),
                    format!("Nickname change to '{next_nick}' produces no role mutations."),
                )
            }
        }

        "enforcement_sweep" => {
            let eval_name = req
                .new_nickname
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&subject.display_name);
            let input = EnforcementMemberInput {
                is_bot: false,
                is_owner: false,
                is_pending: false,
                is_staff: subject.is_staff,
                above_or_equal_bot: false,
                has_member_role: subject.has_member,
                joined_at: subject.joined_at,
                effective_name: Some(eval_name),
            };
            push_sim_step(
                &mut steps,
                "check",
                "Existing-Member Policy",
                format!("Evaluating under policy '{}'.", policy.as_str()),
            );

            if subject.is_staff {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Staff Exemption",
                    "Staff and owners are always exempt from pronoun enforcement.",
                );
                (
                    "protected".to_string(),
                    format!("{} is staff and always exempt.", subject.display_name),
                )
            } else if !subject.has_member {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Role Check",
                    format!(
                        "Member does not hold {}; sweep skips them.",
                        member_role_name
                    ),
                );
                (
                    "no_change".to_string(),
                    format!(
                        "{} does not hold {}; skipped.",
                        subject.display_name, member_role_name
                    ),
                )
            } else if is_member_grandfathered(subject.joined_at, policy, grandfather_cutoff) {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Grandfather Cutoff",
                    "Member joined at or before the grandfathering cutoff; protected.",
                );
                (
                    "protected".to_string(),
                    format!(
                        "{} is protected by the existing-member grandfathering cutoff (0 changes).",
                        subject.display_name
                    ),
                )
            } else if should_revert_member_for_pronouns(
                &input,
                &pronoun_re,
                policy,
                grandfather_cutoff,
            ) {
                if policy == ExistingMemberPolicy::AuditOnly {
                    push_sim_step(
                        &mut steps,
                        "skip",
                        "Audit-Only Mode",
                        "Would record in audit summary only; zero role mutations or DMs.",
                    );
                    (
                        "protected".to_string(),
                        format!(
                            "{} is missing pronouns, but audit_only policy makes zero Discord edits.",
                            subject.display_name
                        ),
                    )
                } else {
                    after_roles.retain(|r| {
                        r != &member_role_name && (!subject.has_nit || r != &nit_role_name)
                    });
                    if !after_roles.contains(&unapproved_role_name) {
                        after_roles.push(unapproved_role_name.clone());
                    }
                    after_has_member = false;
                    after_has_unapproved = true;
                    push_sim_step(
                        &mut steps,
                        "role_add",
                        unapproved_role_name.clone(),
                        "Would assign Unapproved role first (atomic rollback safe).",
                    );
                    push_sim_step(
                        &mut steps,
                        "role_remove",
                        member_role_name.clone(),
                        "Would remove Approved Member role.",
                    );
                    push_sim_step(
                        &mut steps,
                        "dm",
                        format!("DM to {}", subject.display_name),
                        "Would send friendly pronoun check DM (with waiting-room fallback if DMs closed).",
                    );
                    push_sim_step(
                        &mut steps,
                        "channel_post",
                        "#mod-log",
                        "Would post Missing Pronouns revert card (or digest if >5 members).",
                    );
                    discord_previews.push(SimulatedDiscordPreviewDto {
                        destination: format!("DM to {}", subject.display_name),
                        title: "Quick Pronoun Check".to_string(),
                        body: format!(
                            "Hey there! Looks like your nickname on {guild_name} doesn't have pronouns anymore, so your access is paused for now. Head to #waiting-room or run /pronouns to hop right back in."
                        ),
                    });
                    discord_previews.push(SimulatedDiscordPreviewDto {
                        destination: "#mod-log".to_string(),
                        title: "Missing Pronouns (Reverted)".to_string(),
                        body: format!(
                            "{} was missing pronouns and moved back to {}.",
                            subject.display_name, unapproved_role_name
                        ),
                    });
                    (
                        "reverted".to_string(),
                        format!(
                            "{} would be reverted from {} to {} and sent a pronoun reminder.",
                            subject.display_name, member_role_name, unapproved_role_name
                        ),
                    )
                }
            } else {
                push_sim_step(
                    &mut steps,
                    "skip",
                    "Pronoun Compliant",
                    format!("Nickname '{eval_name}' satisfies the pronoun pattern."),
                );
                (
                    "allowed".to_string(),
                    format!(
                        "{} is compliant; zero actions needed.",
                        subject.display_name
                    ),
                )
            }
        }

        "supporter_claim" => {
            let grandfathered_access = is_member_grandfathered_for_access(
                subject.joined_at,
                subject.has_unapproved,
                &eff_cfg,
            );
            let eligible = !subject.is_restricted
                && !subject.has_unapproved
                && (!eff_cfg.approval_enabled
                    || subject.has_member
                    || subject.is_staff
                    || grandfathered_access);

            if subject.is_restricted {
                push_sim_step(
                    &mut steps,
                    "block",
                    "Restricted Role Guard",
                    "Members with a moderation restriction role cannot claim Supporter perks.",
                );
                (
                    "blocked".to_string(),
                    format!(
                        "{} is restricted and cannot claim Supporter perks.",
                        subject.display_name
                    ),
                )
            } else if !eligible {
                push_sim_step(
                    &mut steps,
                    "block",
                    "Approval Gate",
                    format!(
                        "Member must hold {} (or be grandfathered) before receiving {}.",
                        member_role_name, supporter_role_name
                    ),
                );
                (
                    "blocked".to_string(),
                    format!(
                        "{} must complete waiting-room approval before claiming {}.",
                        subject.display_name, supporter_role_name
                    ),
                )
            } else {
                if !after_roles.contains(&supporter_role_name) {
                    after_roles.push(supporter_role_name.clone());
                }
                push_sim_step(
                    &mut steps,
                    "check",
                    "Verification Code",
                    "Verifies 6-digit Givebutter email challenge cleanly.",
                );
                push_sim_step(
                    &mut steps,
                    "role_add",
                    supporter_role_name.clone(),
                    "Would assign Supporter role.",
                );
                discord_previews.push(SimulatedDiscordPreviewDto {
                    destination: format!("DM to {}", subject.display_name),
                    title: "Supporter Role Activated".to_string(),
                    body: format!("Thank you for supporting {guild_name}! Your {supporter_role_name} role is now active."),
                });
                (
                    "allowed".to_string(),
                    format!(
                        "{} is eligible and would receive {} upon email verification.",
                        subject.display_name, supporter_role_name
                    ),
                )
            }
        }

        "command_access" => {
            push_sim_step(
                &mut steps,
                "check",
                "Command Permissions Matrix",
                "Evaluated all member slash commands against approval, grandfathering, and module toggles.",
            );
            let badge = if subject.is_restricted || subject.has_unapproved {
                "blocked"
            } else {
                "allowed"
            };
            (
                badge.to_string(),
                format!(
                    "Evaluated command eligibility for {} across 7 community commands.",
                    subject.display_name
                ),
            )
        }

        _ => unreachable!(),
    };

    // Always compute the complete command access matrix for the member's post-scenario state.
    let grandfathered_access =
        is_member_grandfathered_for_access(subject.joined_at, after_has_unapproved, &eff_cfg);
    let community_allowed = !subject.is_restricted
        && !after_has_unapproved
        && (!eff_cfg.approval_enabled
            || after_has_member
            || subject.is_staff
            || grandfathered_access);
    let community_reason = if subject.is_restricted {
        "Blocked: member holds a moderation restriction role.".to_string()
    } else if after_has_unapproved {
        format!("Blocked: member is in the waiting room ({unapproved_role_name}).")
    } else if !eff_cfg.approval_enabled {
        "Allowed: approval gate is disabled.".to_string()
    } else if subject.is_staff {
        "Allowed: staff member.".to_string()
    } else if after_has_member {
        format!("Allowed: holds {member_role_name}.")
    } else if grandfathered_access {
        "Allowed: grandfathered existing member.".to_string()
    } else {
        format!("Blocked: missing {member_role_name} role.")
    };

    let pronouns_allowed = !subject.is_restricted;
    let pronouns_reason = if subject.is_restricted {
        "Blocked: restricted members cannot self-approve via /pronouns.".to_string()
    } else if after_has_unapproved {
        "Allowed: unlocks server access from waiting room.".to_string()
    } else {
        "Allowed: can update server nickname pronouns.".to_string()
    };

    let command_access = vec![
        CommandAccessSimDto {
            command: "/pronouns".to_string(),
            allowed: pronouns_allowed,
            reason: pronouns_reason,
        },
        CommandAccessSimDto {
            command: "/roles".to_string(),
            allowed: community_allowed,
            reason: community_reason.clone(),
        },
        CommandAccessSimDto {
            command: "/census".to_string(),
            allowed: community_allowed,
            reason: community_reason.clone(),
        },
        CommandAccessSimDto {
            command: "/tomato".to_string(),
            allowed: community_allowed && eff_cfg.tomato_enabled,
            reason: if !eff_cfg.tomato_enabled {
                "Disabled: Tomato Game is toggled off for this server.".to_string()
            } else {
                community_reason.clone()
            },
        },
        CommandAccessSimDto {
            command: "/ask".to_string(),
            allowed: community_allowed,
            reason: community_reason.clone(),
        },
        CommandAccessSimDto {
            command: "/suggest".to_string(),
            allowed: community_allowed,
            reason: community_reason.clone(),
        },
        CommandAccessSimDto {
            command: "/supporter".to_string(),
            allowed: community_allowed,
            reason: community_reason,
        },
    ];

    Ok(Json(SimulateMemberResponse {
        subject: SimulatedSubjectDto {
            display_name: subject.display_name,
            is_real_member: subject.is_real_member,
            joined_days_ago: subject.joined_days_ago,
            before_roles: subject.before_roles,
        },
        scenario,
        outcome_badge,
        summary,
        steps,
        after_roles,
        discord_previews,
        command_access,
    }))
}

// ── Route 8: GET /api/rehearsal/events & DELETE /api/rehearsal/events ─────────

pub async fn list_rehearsal_events_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<RehearsalEventsQuery>,
) -> Result<Json<RehearsalEventsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.clamp(1, 200);
    let offset = query.offset.max(0);

    let (rows, total) = db::rehearsal::list_shadow_events(
        &state.pool,
        gid,
        &ShadowEventFilter {
            event_type: query.event_type,
            severity: query.severity,
            q: query.q,
            limit,
            offset,
        },
    )
    .await
    .map_err(|err| internal_db_error("list_shadow_events", err))?;

    let events: Vec<ShadowEventDto> = rows.into_iter().map(ShadowEventDto::from).collect();
    Ok(Json(RehearsalEventsResponse {
        events,
        total,
        limit,
        offset,
    }))
}

pub async fn clear_rehearsal_events_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<DeleteRehearsalResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = db::rehearsal::clear_shadow_events(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("clear_shadow_events", err))?;

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "rehearsal.shadow_log_cleared",
            format!("Cleared {deleted} rehearsal shadow observation event(s)"),
        )
        .target(AuditTargetType::Settings, gid, "Rehearsal Shadow Log")
        .details(serde_json::json!({ "deleted": deleted })),
    )
    .await;

    Ok(Json(DeleteRehearsalResponse { ok: true, deleted }))
}

// ── Route 9: POST /api/rehearsal/go-live ──────────────────────────────────────

pub async fn execute_rehearsal_go_live_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<GoLiveRequest>,
) -> Result<Json<GoLiveResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let _guard = lock_rehearsal_plan(&state, gid).await?;
    let pending = db::rehearsal::list_staged_actions(&state.pool, gid, Some("pending"))
        .await
        .map_err(|err| internal_db_error("list_staged_actions", err))?;
    if pending
        .iter()
        .any(|r| matches!(r.status.as_str(), "applying" | "needs_review"))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A previous Discord action has an unconfirmed outcome. Check Discord, then remove that item in Staged Plan before continuing.",
        ));
    }
    let config = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("load_rehearsal_review_config", err))?;
    let actions: Vec<_> = pending.iter().cloned().map(StagedActionDto::from).collect();
    let readiness = compute_readiness_summary(&state, gid, &config, &actions).await;
    let current_version = plan_version(gid, &config, &actions, &readiness)?;
    if payload.review_version.as_deref() != Some(current_version.as_str()) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The plan or readiness checks changed. Refresh and review the current plan before applying it.",
        ));
    }
    if readiness.checks.iter().any(|check| check.status == "block") {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Resolve the readiness blockers before applying the plan.",
        ));
    }
    if !readiness.circuit_breaker_warnings.is_empty() && !payload.acknowledge_sweep_warnings {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Review and acknowledge the automated action warnings first.",
        ));
    }
    let mut staged_map = db::rehearsal::list_applied_resource_map(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("list_applied_resource_map", err))?;

    let mut staged_to_apply: Vec<StagedActionRow> = if payload.apply_staged {
        let all_pending = pending;
        match payload.staged_ids.as_ref() {
            Some(ids) => {
                let wanted: HashSet<String> = ids
                    .iter()
                    .map(|s| strip_staged_prefix(s).to_string())
                    .collect();
                let selected: Vec<_> = all_pending
                    .into_iter()
                    .filter(|r| wanted.contains(&r.id))
                    .collect();
                if selected.len() != ids.len() {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "A selected step is missing or duplicated. Review the current plan.",
                    ));
                }
                selected
            }
            None => all_pending,
        }
    } else {
        Vec::new()
    };

    // Categories with role overwrites must wait for their staged roles.
    staged_to_apply.sort_by_cached_key(|item| {
        if item.action_type == "create_category"
            && serde_json::from_str::<serde_json::Value>(&item.payload_json)
                .ok()
                .and_then(|plan| {
                    plan["staff_role_ids"]
                        .as_array()
                        .map(|ids| ids.iter().filter_map(|v| v.as_str()).any(is_staged_id))
                })
                .unwrap_or(false)
        {
            (1, true)
        } else {
            (dependency_rank(&item.action_type), false)
        }
    });

    let mut steps: Vec<GoLiveStepResultDto> = Vec::with_capacity(staged_to_apply.len());
    let mut failed_count = 0usize;

    if !staged_to_apply.is_empty() {
        let mut ctx = load_live_onboarding_context(&state, gid, &actor).await?;
        let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
            &format!("Rehearsal Go-Live executed by {}.", actor.username),
            512,
        );

        for item in staged_to_apply {
            let claimed = db::rehearsal::claim_staged_action(&state.pool, gid, &item.id)
                .await
                .map_err(|e| internal_db_error("claim_staged_action", e))?;
            if !claimed {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "The staged plan changed. Refresh and review it before continuing.",
                ));
            }
            let step_res = execute_single_staged_action(
                &state,
                gid,
                &mut ctx,
                &item,
                &staged_map,
                &audit_reason,
            )
            .await;
            let success = matches!(step_res.status.as_str(), "applied" | "reused_existing");
            db::rehearsal::mark_staged_action_outcome(
                &state.pool,
                gid,
                &item.id,
                &step_res.status,
                step_res.resource_id.as_deref(),
                step_res.panel_message_id.as_deref(),
                (!success).then_some(step_res.message.as_str()),
            )
            .await
            .map_err(|e| internal_db_error("record_go_live_outcome", e))?;
            if success {
                if let Some(id) = step_res
                    .resource_id
                    .as_ref()
                    .and_then(|id| id.parse::<u64>().ok())
                {
                    staged_map.insert(item.id.clone(), id);
                    staged_map.insert(synthetic_staged_id(&item.id), id);
                }
            } else {
                failed_count += 1;
            }
            steps.push(step_res);
        }
    }

    if failed_count == 0
        && (payload.run_instant_cutoff || payload.disable_rehearsal_mode || payload.complete_setup)
        && db::rehearsal::has_unresolved_go_live(&state.pool, gid)
            .await
            .map_err(|e| internal_db_error("check_unresolved_go_live", e))?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Retry or remove failed steps in Staged Plan before completing the handoff.",
        ));
    }

    // Optional instant grandfathering cutoff (`set_cutoff_only`).
    let mut cutoff_before: Option<String> = None;
    let mut marked_approved_count = 0u64;
    if payload.run_instant_cutoff && failed_count == 0 {
        let resolved_member_role =
            resolve_snowflake_or_staged(payload.member_role_id.as_deref(), &staged_map)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
        let resolved_unapp_role =
            resolve_snowflake_or_staged(payload.unapproved_role_id.as_deref(), &staged_map)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
        let guild_config = state.guild_config(gid).await;
        let prior_cutoff = guild_config.approval_grandfathered_before.as_deref();
        let session_start = parse_rfc3339_utc(guild_config.rehearsal_started_at.as_deref());
        let cutoff_this_session = prior_cutoff.filter(|_| {
            parse_rfc3339_utc(prior_cutoff)
                .zip(session_start)
                .is_some_and(|(cutoff, start)| cutoff >= start)
        });
        let current_policy = &guild_config.approval_existing_member_policy;
        let cutoff_policy = if current_policy == "audit_only" {
            "new_joins_only"
        } else {
            current_policy.as_str()
        };

        let outcome = execute_instant_grandfather_cutoff(
            &state,
            gid,
            &actor,
            resolved_member_role,
            resolved_unapp_role,
            cutoff_this_session,
            true,
            cutoff_policy,
            payload.disable_rehearsal_mode,
            payload.complete_setup,
        )
        .await?;
        cutoff_before = Some(outcome.cutoff_before);
        marked_approved_count = outcome.marked_approved_count;
    }

    // A cutoff already commits these settings in the same transaction as approvals.
    if failed_count == 0 && !payload.run_instant_cutoff {
        db::onboarding::backfill::commit_handoff(
            &state.pool,
            gid,
            None,
            payload.disable_rehearsal_mode,
            payload.complete_setup,
        )
        .await
        .map_err(|err| internal_db_error("commit_go_live", err))?;
        state.invalidate_guild_config(gid);
    }

    let refreshed = state.guild_config(gid).await;
    let ok = failed_count == 0;

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Onboarding,
            "rehearsal.go_live",
            format!(
                "Executed Rehearsal Go-Live ({} step(s), {} failed, rehearsal_mode={})",
                steps.len(),
                failed_count,
                refreshed.rehearsal_mode
            ),
        )
        .target(AuditTargetType::Settings, gid, "Rehearsal Go-Live")
        .details(serde_json::json!({
            "ok": ok,
            "steps_count": steps.len(),
            "failed_count": failed_count,
            "cutoff_before": cutoff_before,
            "marked_approved_count": marked_approved_count,
            "rehearsal_mode": refreshed.rehearsal_mode,
            "setup_completed": refreshed.is_setup_completed(),
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        steps = steps.len(),
        failed_count,
        rehearsal_mode = refreshed.rehearsal_mode,
        "Executed Rehearsal Go-Live"
    );

    Ok(Json(GoLiveResponse {
        ok,
        rehearsal_mode: refreshed.rehearsal_mode,
        setup_completed: refreshed.is_setup_completed(),
        cutoff_before,
        marked_approved_count,
        steps,
        failed_count,
    }))
}

async fn lock_rehearsal_plan(state: &AppState, gid: u64) -> Result<sqlx::PgConnection, ApiError> {
    db::rehearsal::try_lock_plan(&state.pool, gid)
        .await
        .map_err(|e| internal_db_error("lock_rehearsal_plan", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "Another Go Live operation is in progress. Refresh once it finishes.",
            )
        })
}

fn same_overwrites(actual: &[PermissionOverwrite], expected: &[PermissionOverwrite]) -> bool {
    actual.len() == expected.len() && expected.iter().all(|overwrite| actual.contains(overwrite))
}

// Go Live loads the guild once, before any staged steps run. Confirm the channel
// that passed the plan checks is still the same before publishing its ID.
async fn confirm_channel_reuse(
    ctx: &LiveOnboardingGuildContext,
    candidate: &GuildChannel,
) -> Result<(), &'static str> {
    let Ok(Channel::GuildViewable(live)) = ctx.handle.http.get_channel(candidate.id.widen()).await
    else {
        return Err("Could not confirm channel privacy with Discord. Check the channel and retry.");
    };
    if live.id != candidate.id
        || live.base.guild_id != ctx.guild_id
        || live.base.kind != candidate.base.kind
        || live.parent_id != candidate.parent_id
        || normalize_entity_slug(&live.base.name) != normalize_entity_slug(&candidate.base.name)
        || !same_overwrites(
            &live.permission_overwrites,
            &candidate.permission_overwrites,
        )
    {
        return Err(
            "The channel or its privacy settings changed during Go Live. Review it in Discord and retry.",
        );
    }
    Ok(())
}

fn panel_failure(mut step: GoLiveStepResultDto, error: &anyhow::Error) -> GoLiveStepResultDto {
    // These helpers load panel data first, then return the Discord message directly.
    // Database preparation failures and definite client rejections can be retried safely.
    if error.downcast_ref::<sqlx::Error>().is_some() {
        step.status = "failed".into();
        step.message =
            "Could not load the starter panel data. Retry when the database is available.".into();
        return step;
    }
    let rejected = matches!(error.downcast_ref::<serenity::Error>(), Some(serenity::Error::Http(e)) if e.status_code().is_some_and(|s| s.is_client_error()));
    step.status = if rejected { "failed" } else { "needs_review" }.into();
    step.message = if rejected {
        format!("Discord rejected the panel: {error}")
    } else {
        format!(
            "Panel delivery is unconfirmed. Check Discord before removing and restaging this step. {error}"
        )
    };
    step
}

#[allow(clippy::too_many_arguments)]
async fn finish_staged_resource(
    state: &AppState,
    gid: u64,
    ctx: &LiveOnboardingGuildContext,
    item: &StagedActionRow,
    id: u64,
    status: &str,
    post_panel: bool,
    label: &str,
) -> GoLiveStepResultDto {
    let mut step = GoLiveStepResultDto {
        id: item.id.clone(),
        action_type: item.action_type.clone(),
        label: label.to_owned(),
        status: "failed".into(),
        resource_id: Some(id.to_string()),
        panel_message_id: None,
        setting_key: item.setting_key.clone(),
        message: String::new(),
    };
    // A retry can now resume the settings bind against this exact Discord resource.
    if let Err(err) = db::rehearsal::mark_staged_action_outcome(
        &state.pool,
        gid,
        &item.id,
        "binding",
        step.resource_id.as_deref(),
        None,
        None,
    )
    .await
    {
        step.message = format!("Could not checkpoint Discord resource {id}: {err}");
        return step;
    }
    if let Some(key) = item.setting_key.as_deref() {
        let bound = if item.action_type == "create_role" {
            bind_role_to_setting(state, gid, key, id).await
        } else {
            bind_channel_to_setting(state, gid, key, id).await
        };
        match bound {
            Ok(true) => {}
            Ok(false) => {
                step.message = format!("Unrecognized setting {key} for Discord resource {id}.");
                return step;
            }
            Err(err) => {
                step.message = format!(
                    "Could not bind {key} to Discord resource {id}: {}",
                    err.message
                );
                return step;
            }
        }
    }
    if post_panel {
        if let Err(err) = db::rehearsal::mark_staged_action_outcome(
            &state.pool,
            gid,
            &item.id,
            "applying",
            step.resource_id.as_deref(),
            None,
            None,
        )
        .await
        {
            step.message = format!("Could not reserve the starter panel for channel {id}: {err}");
            return step;
        }
        match post_starter_panel_for_purpose(
            &ctx.handle.http,
            state,
            gid,
            &ctx.guild_name,
            ChannelId::new(id),
            &item.purpose,
        )
        .await
        {
            Ok(message_id) => step.panel_message_id = message_id.map(|v| v.to_string()),
            Err(err) => return panel_failure(step, &err),
        }
    }
    step.status = status.into();
    step.message = format!(
        "{} {label}.",
        if status == "applied" {
            "Created"
        } else {
            "Reused"
        }
    );
    step
}

async fn execute_single_staged_action(
    state: &AppState,
    gid: u64,
    ctx: &mut LiveOnboardingGuildContext,
    item: &StagedActionRow,
    staged_map: &HashMap<String, u64>,
    audit_reason: &str,
) -> GoLiveStepResultDto {
    let payload: serde_json::Value =
        serde_json::from_str(&item.payload_json).unwrap_or_else(|_| serde_json::json!({}));
    let label = match item.action_type.as_str() {
        "create_role" => format!("@{}", item.display_name),
        "create_channel" => format!("#{}", item.display_name),
        _ => item.display_name.clone(),
    };

    let fail = |msg: String| GoLiveStepResultDto {
        id: item.id.clone(),
        action_type: item.action_type.clone(),
        label: label.clone(),
        status: "failed".to_string(),
        resource_id: None,
        panel_message_id: None,
        setting_key: item.setting_key.clone(),
        message: msg,
    };

    let discord_failure = |err: &serenity::Error| {
        let mut outcome = fail(format!("Discord could not complete this step: {err}"));
        if !matches!(err, serenity::Error::Http(e) if e.status_code().is_some_and(|s| s.is_client_error()))
        {
            outcome.status = "needs_review".into();
            outcome.message = format!(
                "Discord delivery is unconfirmed. Check Discord before removing and restaging this step. {err}"
            );
        }
        outcome
    };
    let known_resource = item
        .applied_resource_id
        .as_deref()
        .and_then(|id| id.parse::<u64>().ok());
    match item.action_type.as_str() {
        "create_category" => {
            let name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&item.display_name);
            let clean_name = match validate_channel_name(name) {
                Ok(n) => n,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            let slug = normalize_entity_slug(&clean_name);
            if !(ctx.bot_guild_perms.administrator()
                || ctx.bot_guild_perms.contains(Permissions::MANAGE_CHANNELS))
            {
                let msg = "Bot needs Manage Channels permission to create category.".to_string();
                return fail(msg);
            }
            let private_to_staff = payload.get("private_to_staff").and_then(|v| v.as_bool())
                == Some(true)
                || payload
                    .get("privacy_preset")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_some_and(|p| p.eq_ignore_ascii_case("staff_only"));
            let preset = if private_to_staff {
                "staff_only"
            } else {
                "public_chat"
            };
            let gcfg = state.guild_config(gid).await;
            let staff_roles =
                match resolve_staff_role_ids_for_apply(&payload, &gcfg, ctx, staged_map) {
                    Ok(ids) => ids,
                    Err(msg) => return fail(msg),
                };
            let ows = match build_channel_provision_overwrites(
                gid,
                ctx.bot_uid.get(),
                &item.purpose,
                ChannelType::Category,
                preset,
                &staff_roles,
                None,
                None,
                None,
                ctx.bot_guild_perms,
            ) {
                Ok(o) => o,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            if let Err(err) = verify_channel_overwrite_guards(
                ctx,
                &ows,
                "Bot needs Manage Roles to apply category privacy overwrites.",
            ) {
                let msg = err.message.clone();
                return fail(msg);
            }

            let mut matches = ctx.channels.values().filter(|channel| {
                channel.base.kind == ChannelType::Category
                    && normalize_entity_slug(&channel.base.name) == slug
            });
            if !payload
                .get("allow_duplicate")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                && !slug.is_empty()
                && let Some(existing) = matches.next()
            {
                if matches.next().is_some() {
                    return fail("Multiple categories match this name. Select a category explicitly in Setup or stage a unique name.".into());
                }
                if existing.parent_id.is_some()
                    || !same_overwrites(&existing.permission_overwrites, &ows)
                {
                    return fail("A same-name category has different privacy settings. Review it in Discord or stage a different name.".into());
                }
                if let Err(msg) = confirm_channel_reuse(ctx, existing).await {
                    return fail(msg.into());
                }
                let res_id = existing.id.get();
                let res_str = res_id.to_string();

                return GoLiveStepResultDto {
                    id: item.id.clone(),
                    action_type: item.action_type.clone(),
                    label,
                    status: "reused_existing".to_string(),
                    resource_id: Some(res_str),
                    panel_message_id: None,
                    setting_key: item.setting_key.clone(),
                    message: format!("Reused existing category '{}'.", existing.base.name),
                };
            }

            if ctx.channels.len() + 1 > MAX_GUILD_CHANNELS {
                let msg = format!("Server is at Discord's {MAX_GUILD_CHANNELS}-channel limit.");
                return fail(msg);
            }

            let mut builder = CreateChannel::new(clean_name.clone())
                .kind(ChannelType::Category)
                .audit_log_reason(audit_reason);
            if !ows.is_empty() {
                builder = builder.permissions(ows);
            }
            match ctx.guild_id.create_channel(&ctx.handle.http, builder).await {
                Ok(created) => {
                    let res_id = created.id.get();
                    let res_str = res_id.to_string();
                    ctx.channels.insert(created.id, created);

                    GoLiveStepResultDto {
                        id: item.id.clone(),
                        action_type: item.action_type.clone(),
                        label,
                        status: "applied".to_string(),
                        resource_id: Some(res_str),
                        panel_message_id: None,
                        setting_key: item.setting_key.clone(),
                        message: format!("Created category '{clean_name}'."),
                    }
                }
                Err(err) => discord_failure(&err),
            }
        }

        "create_role" => {
            let raw_name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&item.display_name);
            let clean_name = match validate_role_name(raw_name) {
                Ok(n) => n,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            let raw_color = payload
                .get("color")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or_else(|| default_role_color_for_purpose(&item.purpose));
            let color = validate_role_color(raw_color).unwrap_or(0);
            let hoist = payload
                .get("hoist")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mentionable = payload
                .get("mentionable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let allow_duplicate = payload
                .get("allow_duplicate")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let actor_access = evaluate_actor_role_access(
                ctx.actor_is_local_bypass,
                ctx.actor_is_bot_owner,
                ctx.actor_is_guild_owner,
                ctx.actor_guild_perms,
                ctx.actor_top_rank,
            );
            let bot_can_manage_roles = ctx.bot_guild_perms.administrator()
                || ctx.bot_guild_perms.contains(Permissions::MANAGE_ROLES);
            let existing = if let Some(id) = known_resource {
                let Some(role) = ctx.roles.get(&RoleId::new(id)) else {
                    return fail("The previously created role no longer exists. Remove this step and stage a replacement.".into());
                };
                Some(role)
            } else if allow_duplicate {
                None
            } else {
                let mut matches = ctx.roles.values().filter(|r| {
                    r.id.get() != gid && r.name.trim().eq_ignore_ascii_case(&clean_name)
                });
                let first = matches.next();
                if matches.next().is_some() {
                    return fail("Multiple roles match this name. Select a role explicitly in Setup or stage a unique name.".into());
                }
                first
            };
            if let Some(role) = existing {
                let rank = (role.position, std::cmp::Reverse(role.id.get()));
                if !actor_access.actor_can_manage_roles
                    || !bot_can_manage_roles
                    || role.managed()
                    || !role.permissions.is_empty()
                    || ctx.bot_top_rank.is_none_or(|top| rank >= top)
                    || (!actor_access.actor_unrestricted
                        && ctx.actor_top_rank.is_none_or(|top| rank >= top))
                {
                    return fail("The existing role has different permissions or is outside the actor or bot role hierarchy. Review it in Discord or stage a different name.".into());
                }
                if matches!(
                    item.setting_key.as_deref(),
                    Some(
                        "approval_unapproved_role_id"
                            | "approval_member_role_id"
                            | "welcome_new_in_town_role_id"
                    )
                ) && let Err(err) = super::onboarding_setup::validate_onboarding_role_binding(
                    ctx,
                    role,
                    state.guild_config(gid).await.as_ref(),
                ) {
                    return fail(err.message);
                }
                return finish_staged_resource(
                    state,
                    gid,
                    ctx,
                    item,
                    role.id.get(),
                    "reused_existing",
                    false,
                    &label,
                )
                .await;
            }
            let role_req = CreateRoleRequest {
                name: clean_name.clone(),
                color: Some(color),
                hoist: Some(hoist),
                mentionable: Some(mentionable),
                permissions: Some("0".to_string()),
                position: None,
                confirm_administrator: false,
            };
            let validated = match validate_create_role_guard(
                &role_req,
                ctx.roles.len(),
                bot_can_manage_roles,
                ctx.bot_guild_perms,
                ctx.bot_top_rank.map(|(p, _)| p),
                actor_access,
            ) {
                Ok(v) => v,
                Err((_, msg)) => {
                    return fail(msg);
                }
            };

            let builder = EditRole::new()
                .name(&validated.name)
                .colour(Colour::new(validated.color))
                .hoist(validated.hoist)
                .mentionable(validated.mentionable)
                .permissions(Permissions::empty())
                .audit_log_reason(audit_reason);

            match ctx.guild_id.create_role(&ctx.handle.http, builder).await {
                Ok(mut created) => {
                    // Best-effort positioning for cosmetic tomato_splatted role
                    if ctx.bot_top_pos >= 2
                        && matches!(
                            item.purpose.trim().to_ascii_lowercase().as_str(),
                            "tomato_splatted" | "tomato_splatted_role_id"
                        )
                    {
                        let gcfg = state.guild_config(gid).await;
                        let ranks: Vec<GuildRoleRankInfo> = ctx
                            .roles
                            .values()
                            .map(|r| GuildRoleRankInfo {
                                id: r.id.get(),
                                position: r.position,
                                permissions: r.permissions,
                                color: r.colour.0,
                            })
                            .collect();
                        if let Some(target_pos) = compute_target_splatted_role_position(
                            gid,
                            created.id.get(),
                            Some(ctx.bot_top_pos as i16),
                            &ranks,
                            &gcfg,
                            false,
                        ) && target_pos >= 1
                            && target_pos < ctx.bot_top_pos as i16
                            && let Ok(updated) = ctx
                                .guild_id
                                .edit_role_positions(
                                    &ctx.handle.http,
                                    [(created.id, target_pos)],
                                    Some(audit_reason),
                                )
                                .await
                            && let Some(r) = updated.iter().find(|r| r.id == created.id)
                        {
                            created.position = r.position;
                        }
                    }

                    let res_id = created.id.get();
                    ctx.roles.insert(created.id, created);
                    finish_staged_resource(state, gid, ctx, item, res_id, "applied", false, &label)
                        .await
                }
                Err(err) => discord_failure(&err),
            }
        }

        "create_channel" => {
            let raw_name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(&item.display_name);
            let clean_name = match validate_channel_name(raw_name) {
                Ok(n) => n,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            let raw_kind = payload
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("text");
            let kind = match parse_provision_channel_kind(raw_kind) {
                Ok(k) => k,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            let allow_duplicate = payload
                .get("allow_duplicate")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let post_initial_panel = payload
                .get("post_initial_panel")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if kind == ChannelType::Forum && !ctx.has_community {
                let msg = "Forum channel requires Discord Community to be enabled.".to_string();
                return fail(msg);
            }
            if !(ctx.bot_guild_perms.administrator()
                || ctx.bot_guild_perms.contains(Permissions::MANAGE_CHANNELS))
            {
                let msg = "Bot needs Manage Channels permission to create channel.".to_string();
                return fail(msg);
            }
            let resolved_parent_id = match resolve_snowflake_or_staged(
                payload.get("parent_id").and_then(|v| v.as_str()),
                staged_map,
            ) {
                Ok(pid) => pid,
                Err(msg) => {
                    return fail(msg);
                }
            };
            let gcfg = state.guild_config(gid).await;
            let staff_roles =
                match resolve_staff_role_ids_for_apply(&payload, &gcfg, ctx, staged_map) {
                    Ok(ids) => ids,
                    Err(msg) => return fail(msg),
                };
            let unapproved_role_id = match resolve_snowflake_or_staged(
                payload.get("unapproved_role_id").and_then(|v| v.as_str()),
                staged_map,
            ) {
                Ok(v) => v.or(gcfg.approval_unapproved_role_id),
                Err(msg) => {
                    return fail(msg);
                }
            };

            let member_role_id = match resolve_snowflake_or_staged(
                payload.get("member_role_id").and_then(|v| v.as_str()),
                staged_map,
            ) {
                Ok(v) => v.or(gcfg.approval_member_role_id),
                Err(msg) => {
                    return fail(msg);
                }
            };

            let privacy_preset = payload
                .get("privacy_preset")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_privacy_preset_for_purpose(&item.purpose));

            if privacy_preset.eq_ignore_ascii_case("waiting_room_gated")
                && [unapproved_role_id, member_role_id]
                    .into_iter()
                    .flatten()
                    .any(|id| id == gid || !ctx.roles.contains_key(&RoleId::new(id)))
            {
                return fail("A role used by the waiting-room permissions is unavailable. Review the staged plan.".into());
            }

            let parent_ows =
                if let Some(parent_id) = resolved_parent_id {
                    match ctx.channels.get(&ChannelId::new(parent_id)) {
                        Some(parent) if parent.base.kind == ChannelType::Category => {
                            Some(parent.permission_overwrites.as_slice())
                        }
                        _ => return fail(
                            "The staged parent category is unavailable. Review the staged plan."
                                .into(),
                        ),
                    }
                } else {
                    None
                };
            let ows = match build_channel_provision_overwrites(
                gid,
                ctx.bot_uid.get(),
                &item.purpose,
                kind,
                privacy_preset,
                &staff_roles,
                unapproved_role_id,
                member_role_id,
                parent_ows,
                ctx.bot_guild_perms,
            ) {
                Ok(o) => o,
                Err(msg) => {
                    return fail(msg.to_string());
                }
            };
            if let Err(err) = verify_channel_overwrite_guards(
                ctx,
                &ows,
                "Bot needs Manage Roles and required channel permissions to apply privacy overwrites.",
            ) {
                let msg = err.message.clone();
                return fail(msg);
            }

            let slug = normalize_entity_slug(&clean_name);
            let existing = if let Some(id) = known_resource {
                let Some(channel) = ctx.channels.get(&ChannelId::new(id)) else {
                    return fail("The previously created channel no longer exists. Remove this step and stage a replacement.".into());
                };
                Some(channel)
            } else if allow_duplicate || slug.is_empty() {
                None
            } else {
                let mut matches = ctx
                    .channels
                    .values()
                    .filter(|c| c.base.kind == kind && normalize_entity_slug(&c.base.name) == slug);
                let first = matches.next();
                if matches.next().is_some() {
                    return fail("Multiple channels match this name. Select a channel explicitly in Setup or stage a unique name.".into());
                }
                first
            };
            if let Some(channel) = existing {
                if channel.base.kind != kind
                    || channel.parent_id.map(|id| id.get()) != resolved_parent_id
                    || !same_overwrites(&channel.permission_overwrites, &ows)
                {
                    return fail("The existing channel has a different type, parent or privacy settings. Review it in Discord or stage a different name.".into());
                }
                if let Err(msg) = confirm_channel_reuse(ctx, channel).await {
                    return fail(msg.into());
                }
                return finish_staged_resource(
                    state,
                    gid,
                    ctx,
                    item,
                    channel.id.get(),
                    "reused_existing",
                    post_initial_panel && kind == ChannelType::Text,
                    &label,
                )
                .await;
            }
            if ctx.channels.len() + 1 > MAX_GUILD_CHANNELS {
                let msg = format!("Server is at Discord's {MAX_GUILD_CHANNELS}-channel limit.");
                return fail(msg);
            }

            if let Some(pid) = resolved_parent_id {
                let child_count = ctx
                    .channels
                    .values()
                    .filter(|c| c.parent_id == Some(ChannelId::new(pid)))
                    .count();
                if child_count >= MAX_CATEGORY_CHILDREN {
                    let msg = format!(
                        "Parent category already has {MAX_CATEGORY_CHILDREN} channels (Discord limit)."
                    );
                    return fail(msg);
                }
            }

            let mut builder = CreateChannel::new(clean_name.clone())
                .kind(kind)
                .audit_log_reason(audit_reason);
            if let Some(pid) = resolved_parent_id {
                builder = builder.category(ChannelId::new(pid));
            }
            if let Some(topic) = payload
                .get("topic")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                builder = builder.topic(topic);
            }
            if kind == ChannelType::Forum
                && let Some(tags) = payload
                    .get("forum_tags")
                    .and_then(|v| serde_json::from_value::<Vec<StudioForumTagDto>>(v.clone()).ok())
                && !tags.is_empty()
                && let Ok(validated) = validate_forum_tags(&tags, false)
            {
                let create_tags: Vec<CreateForumTag<'static>> = validated
                    .iter()
                    .map(|t| {
                        let mut ct = CreateForumTag::new(t.name.clone()).moderated(t.moderated);
                        if let Some(eid) = t.emoji_id {
                            ct = ct.emoji(ReactionType::Custom {
                                animated: false,
                                id: EmojiId::new(eid),
                                name: None,
                            });
                        } else if let Some(ref ename) = t.emoji_name {
                            ct =
                                ct.emoji(ReactionType::Unicode(FixedString::from_str_trunc(ename)));
                        }
                        ct
                    })
                    .collect();
                builder = builder.available_tags(create_tags);
            }
            if !ows.is_empty() {
                builder = builder.permissions(ows);
            }

            match ctx.guild_id.create_channel(&ctx.handle.http, builder).await {
                Ok(created) => {
                    let res_id = created.id.get();
                    ctx.channels.insert(created.id, created);
                    finish_staged_resource(
                        state,
                        gid,
                        ctx,
                        item,
                        res_id,
                        "applied",
                        post_initial_panel && kind == ChannelType::Text,
                        &label,
                    )
                    .await
                }
                Err(err) => discord_failure(&err),
            }
        }

        "post_panel" => {
            let resolved_cid = match resolve_snowflake_or_staged(
                payload.get("channel_id").and_then(|v| v.as_str()),
                staged_map,
            ) {
                Ok(Some(cid)) => cid,
                Ok(None) => {
                    let msg = "Target channel_id is missing for staged panel.".to_string();
                    return fail(msg);
                }
                Err(msg) => {
                    return fail(msg);
                }
            };

            if !ctx.channels.contains_key(&ChannelId::new(resolved_cid)) {
                return fail("The panel target is unavailable in this server. Review its channel in Staged Plan.".into());
            }

            match post_starter_panel_for_purpose(
                &ctx.handle.http,
                state,
                gid,
                &ctx.guild_name,
                ChannelId::new(resolved_cid),
                &item.purpose,
            )
            .await
            {
                Ok(Some(message_id)) => {
                    let res_str = resolved_cid.to_string();
                    GoLiveStepResultDto {
                        id: item.id.clone(),
                        action_type: item.action_type.clone(),
                        label,
                        status: "applied".to_string(),
                        resource_id: Some(res_str),
                        panel_message_id: Some(message_id.to_string()),
                        setting_key: item.setting_key.clone(),
                        message: format!("Posted {} panel cleanly.", item.display_name),
                    }
                }
                Ok(None) => {
                    let msg = format!("Unsupported panel purpose '{}'.", item.purpose);
                    fail(msg)
                }
                Err(err) => panel_failure(fail(err.to_string()), &err),
            }
        }

        other => fail(format!("Unknown staged action type '{other}'.")),
    }
}

fn resolve_staff_role_ids_for_apply(
    payload: &serde_json::Value,
    gcfg: &ResolvedGuildConfig,
    ctx: &LiveOnboardingGuildContext,
    staged_map: &HashMap<String, u64>,
) -> Result<Vec<u64>, String> {
    let mut roles = Vec::new();
    if let Some(list) = payload
        .get("staff_role_ids")
        .and_then(|value| value.as_array())
    {
        for raw in list {
            let id = resolve_snowflake_or_staged(raw.as_str(), staged_map)?
                .ok_or_else(|| "A staged staff role ID is missing.".to_string())?;
            if id == ctx.guild_id.get() || !ctx.roles.contains_key(&RoleId::new(id)) {
                return Err(format!(
                    "Staff role {id} no longer matches a server role. Review the staged plan."
                ));
            }
            roles.push(id);
        }
    } else {
        roles.extend(
            gcfg.flag_moderator_role_ids.iter().copied().filter(|id| {
                *id != ctx.guild_id.get() && ctx.roles.contains_key(&RoleId::new(*id))
            }),
        );
    }
    roles.sort_unstable();
    roles.dedup();
    Ok(roles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_summary_matches_privacy_presets() {
        let staff = build_channel_permission_summary(
            "staff_only",
            ChannelType::Text,
            "mod_log",
            &["@Moderator".to_string()],
            None,
            None,
            None,
        );
        assert!(staff.iter().any(|s| s.contains("Hidden from @everyone")));
        assert!(staff.iter().any(|s| s.contains("@Moderator")));

        let wr = build_channel_permission_summary(
            "waiting_room_gated",
            ChannelType::Text,
            "waiting_room",
            &["@Moderator".to_string()],
            Some("@Waiting (staged)"),
            Some("@Member"),
            None,
        );
        assert!(wr.iter().any(|s| s.contains("@Waiting (staged)")));
        assert!(wr.iter().any(|s| s.contains("Hidden from @Member")));

        let ask = build_channel_permission_summary(
            "public_readonly",
            ChannelType::Text,
            "ask_mod_parent",
            &[],
            None,
            None,
            None,
        );
        assert!(ask.iter().any(|s| s.contains("private thread")));
    }

    #[test]
    fn dependency_rank_orders_categories_roles_channels_panels() {
        assert!(dependency_rank("create_category") < dependency_rank("create_role"));
        assert!(dependency_rank("create_role") < dependency_rank("create_channel"));
        assert!(dependency_rank("create_channel") < dependency_rank("post_panel"));
    }

    #[test]
    fn resolve_snowflake_or_staged_resolves_placeholders_and_real_ids() {
        let mut map = HashMap::new();
        map.insert("staged:stg_abc".to_string(), 777_000_000_000_000_001);
        assert_eq!(
            resolve_snowflake_or_staged(Some("staged:stg_abc"), &map).unwrap(),
            Some(777_000_000_000_000_001)
        );
        assert_eq!(
            resolve_snowflake_or_staged(Some("888000000000000002"), &map).unwrap(),
            Some(888_000_000_000_000_002)
        );
        assert!(resolve_snowflake_or_staged(Some("staged:stg_missing"), &map).is_err());
    }

    #[test]
    fn simulate_sweeps_request_distinguishes_omitted_null_and_empty_cutoff() {
        let omitted: SimulateSweepsRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(omitted.approval_grandfathered_before, None);

        let explicit_null: SimulateSweepsRequest =
            serde_json::from_str(r#"{"approval_grandfathered_before":null}"#).unwrap();
        assert_eq!(explicit_null.approval_grandfathered_before, Some(None));

        let empty_str: SimulateSweepsRequest =
            serde_json::from_str(r#"{"approval_grandfathered_before":""}"#).unwrap();
        assert_eq!(
            empty_str.approval_grandfathered_before,
            Some(Some(String::new()))
        );

        let explicit_ts: SimulateSweepsRequest =
            serde_json::from_str(r#"{"approval_grandfathered_before":"2026-06-01T00:00:00Z"}"#)
                .unwrap();
        assert_eq!(
            explicit_ts.approval_grandfathered_before,
            Some(Some("2026-06-01T00:00:00Z".to_string()))
        );
    }
}
