use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::id::{ChannelId, GuildId, RoleId};
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, WelcomeWagonAuth};
use crate::bot::approval::{
    post_census_panel, post_roles_panel, resolve_reserved_extra_roles,
    validate_self_assignable_role_in_guild,
};
use crate::bot::welcome_wagon::{post_welcome_escalation_card, run_falling_off_sweep_once};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::onboarding::{
    OnboardingError,
    census::{
        self, CensusAggregateSummary, CensusCategoryRow, CensusCategoryWithOptions,
        CensusOptionRow, CensusSettingsRow, UpdateCensusSettingsInput, UpsertCensusCategoryInput,
        UpsertCensusOptionInput,
    },
    checkins::{
        self, CheckinDmRow, CheckinSettings, CheckinStatsSummary, UpdateCheckinSettingsInput,
    },
    self_roles::{
        self, SelfRoleGroupRow, SelfRoleGroupWithOptions, SelfRoleOptionRow,
        UpsertSelfRoleGroupInput, UpsertSelfRoleOptionInput,
    },
    welcome_queue::{self, WelcomeQueueItemRow},
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::admin::ActionResultResponse;
use super::audit_log::staff_audit_entry;
use super::entities::resolve_guild_entities;
use super::{
    AllowedChannelKinds, internal_db_error, parse_optional_snowflake, validate_guild_channel_strict,
};

fn map_onboarding_err(err: OnboardingError) -> ApiError {
    match err {
        OnboardingError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        OnboardingError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        OnboardingError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        OnboardingError::AlreadyClaimedBy(uid) => ApiError::with_code(
            StatusCode::CONFLICT,
            "already_claimed",
            format!("This member is already claimed by another volunteer (user {uid})."),
        ),
        OnboardingError::Database(msg) => internal_db_error("onboarding", msg),
    }
}

/// Validate a Discord role ID for self-assignment (`/roles` or Onboarding Census).
/// Always enforces offline-known system/supporter/splatted/@everyone blocks; when the live Discord
/// guild cache is ready, also enforces role existence, `!managed`, zero dangerous permissions, and
/// strict bot role hierarchy.
async fn validate_role_for_self_assignment(
    state: &AppState,
    guild_id: u64,
    role_id: u64,
) -> Result<(), ApiError> {
    if role_id == 0 || role_id == guild_id {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pick a regular server role (not @everyone).",
        ));
    }
    let gcfg = state.guild_config(guild_id).await;
    if gcfg.is_system_role(role_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "System, staff, and onboarding access roles cannot be made self-assignable.",
        ));
    }
    let (supporter_role_id, splatted_role_id) = resolve_reserved_extra_roles(state, guild_id).await;
    if supporter_role_id == Some(role_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The Givebutter Supporter role is managed automatically and cannot be self-assigned.",
        ));
    }
    if splatted_role_id == Some(role_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The cosmetic Splatted role is managed by Tomato Game and cannot be self-assigned.",
        ));
    }
    let is_level_reward = db::levels::list_level_role_rewards(&state.pool, guild_id)
        .await
        .map_err(|err| internal_db_error("list_level_role_rewards", err))?
        .into_iter()
        .any(|r| from_db_id(r.role_id).is_some_and(|nz| nz.get() == role_id));
    if is_level_reward {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "XP level milestone reward roles cannot also be configured as self-assignable or census roles.",
        ));
    }

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is currently offline; reconnect the bot before validating self-assignable roles.",
        ));
    };
    let bot_id = handle.cache.current_user().id;
    let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server role cache is not ready yet. Try again in a moment.",
        ));
    };
    let Some(role) = guild.roles.get(&RoleId::new(role_id)) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "That Discord role does not exist in this server.",
        ));
    };
    validate_self_assignable_role_in_guild(
        &guild,
        bot_id,
        role,
        &gcfg,
        supporter_role_id,
        splatted_role_id,
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(())
}

// =============================================================================
// 1. Self-Assignable Role Picker (/roles)
// =============================================================================

#[derive(Debug, Serialize)]
pub struct SelfRolesListResponse {
    pub groups: Vec<SelfRoleGroupWithOptions>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertSelfRoleGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_multi")]
    pub selection_mode: String,
    #[serde(default = "default_max_multi")]
    pub max_selections: i32,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default = "super::default_true")]
    pub is_enabled: bool,
}

fn default_multi() -> String {
    "multi".to_string()
}

fn default_single() -> String {
    "single".to_string()
}

fn default_max_multi() -> i32 {
    10
}

fn default_max_single() -> i32 {
    1
}

#[derive(Debug, Deserialize)]
pub struct UpsertSelfRoleOptionRequest {
    pub role_id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub emoji: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Deserialize, Default)]
pub struct SetupRolesPanelRequest {
    pub channel_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
}

pub async fn list_self_roles_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<SelfRolesListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let groups = self_roles::list_groups_with_options(&state.pool, gid, false)
        .await
        .map_err(map_onboarding_err)?;
    Ok(Json(SelfRolesListResponse { groups }))
}

pub async fn create_self_role_group_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertSelfRoleGroupRequest>,
) -> Result<(StatusCode, Json<SelfRoleGroupRow>), ApiError> {
    let gid = staff.require_guild_id()?;
    let actor_uid = staff.user_id.parse::<u64>().ok().filter(|&v| v > 0);
    let row = self_roles::create_group(
        &state.pool,
        gid,
        actor_uid,
        &UpsertSelfRoleGroupInput {
            name: payload.name,
            description: payload.description,
            selection_mode: payload.selection_mode,
            max_selections: payload.max_selections,
            sort_order: payload.sort_order,
            is_enabled: payload.is_enabled,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_group_created",
            format!("Created self-role group `{}`", row.name),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            row.id.to_string(),
            &row.name,
        )
        .details(serde_json::json!({
            "group_id": row.id,
            "selection_mode": row.selection_mode,
            "max_selections": row.max_selections,
            "is_enabled": row.is_enabled,
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_self_role_group_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(group_id): AxumPath<i64>,
    Json(payload): Json<UpsertSelfRoleGroupRequest>,
) -> Result<Json<SelfRoleGroupRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let row = self_roles::update_group(
        &state.pool,
        gid,
        group_id,
        &UpsertSelfRoleGroupInput {
            name: payload.name,
            description: payload.description,
            selection_mode: payload.selection_mode,
            max_selections: payload.max_selections,
            sort_order: payload.sort_order,
            is_enabled: payload.is_enabled,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_group_updated",
            format!("Updated self-role group #{group_id} (`{}`)", row.name),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            group_id.to_string(),
            &row.name,
        )
        .details(serde_json::json!({
            "group_id": group_id,
            "selection_mode": row.selection_mode,
            "max_selections": row.max_selections,
            "is_enabled": row.is_enabled,
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_self_role_group_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(group_id): AxumPath<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = self_roles::delete_group(&state.pool, gid, group_id)
        .await
        .map_err(map_onboarding_err)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Self-role group not found.",
        ));
    }
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_group_deleted",
            format!("Deleted self-role group #{group_id}"),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            group_id.to_string(),
            format!("Group #{group_id}"),
        )
        .details(serde_json::json!({ "group_id": group_id })),
    )
    .await;
    Ok(Json(ActionResultResponse {
        ok: true,
        message: "Self-role group deleted.".into(),
    }))
}

pub async fn add_self_role_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(group_id): AxumPath<i64>,
    Json(payload): Json<UpsertSelfRoleOptionRequest>,
) -> Result<(StatusCode, Json<SelfRoleOptionRow>), ApiError> {
    let gid = staff.require_guild_id()?;
    let role_id = parse_snowflake(&payload.role_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("role_id: {msg}")))?
        .get();
    validate_role_for_self_assignment(&state, gid, role_id).await?;

    let row = self_roles::add_option(
        &state.pool,
        gid,
        group_id,
        &UpsertSelfRoleOptionInput {
            role_id,
            label: payload.label,
            description: payload.description,
            emoji: payload.emoji,
            sort_order: payload.sort_order,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_option_added",
            format!(
                "Added self-role option `{}` to group #{group_id}",
                row.label
            ),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            group_id.to_string(),
            &row.label,
        )
        .details(serde_json::json!({
            "group_id": group_id,
            "option_id": row.id,
            "role_id": role_id.to_string(),
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_self_role_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(option_id): AxumPath<i64>,
    Json(payload): Json<UpsertSelfRoleOptionRequest>,
) -> Result<Json<SelfRoleOptionRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let role_id = parse_snowflake(&payload.role_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("role_id: {msg}")))?
        .get();
    validate_role_for_self_assignment(&state, gid, role_id).await?;

    let row = self_roles::update_option(
        &state.pool,
        gid,
        option_id,
        &UpsertSelfRoleOptionInput {
            role_id,
            label: payload.label,
            description: payload.description,
            emoji: payload.emoji,
            sort_order: payload.sort_order,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_option_updated",
            format!("Updated self-role option #{option_id} (`{}`)", row.label),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            row.group_id.to_string(),
            &row.label,
        )
        .details(serde_json::json!({
            "group_id": row.group_id,
            "option_id": option_id,
            "role_id": role_id.to_string(),
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_self_role_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(option_id): AxumPath<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = self_roles::delete_option(&state.pool, gid, option_id)
        .await
        .map_err(map_onboarding_err)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Self-role option not found.",
        ));
    }
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_option_deleted",
            format!("Deleted self-role option #{option_id}"),
        )
        .target(
            AuditTargetType::SelfRoleGroup,
            option_id.to_string(),
            format!("Option #{option_id}"),
        )
        .details(serde_json::json!({ "option_id": option_id })),
    )
    .await;
    Ok(Json(ActionResultResponse {
        ok: true,
        message: "Self-role option deleted.".into(),
    }))
}

pub async fn action_setup_roles_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let payload: SetupRolesPanelRequest = if body.is_empty() {
        SetupRolesPanelRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };
    let target_cid = parse_optional_snowflake(payload.channel_id.as_deref(), "channel_id")?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Choose a channel to post the role picker panel in.",
            )
        })?;
    let Some((guild_name, channel_label)) = validate_guild_channel_strict(
        &state,
        gid,
        target_cid,
        "Role Picker channel",
        AllowedChannelKinds::TextOrNews,
        false,
        true,
    )
    .await?
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel cache is not ready yet. Try again in a moment.",
        ));
    };

    post_roles_panel(
        &handle.http,
        &state.pool,
        gid,
        ChannelId::new(target_cid),
        &guild_name,
        payload.title.as_deref(),
        payload.description.as_deref(),
    )
    .await
    .map_err(|err| {
        warn!(guild_id = gid, channel_id = target_cid, error = %err, "Failed to post self-roles panel via API");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected posting to that channel. Check bot View/Send Messages permissions.",
        )
    })?;

    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.self_role_panel_posted",
            format!("Posted self-assignable role picker panel in {channel_label}"),
        )
        .target(
            AuditTargetType::Channel,
            target_cid.to_string(),
            &channel_label,
        )
        .details(serde_json::json!({ "channel_id": target_cid.to_string() })),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, channel_id = target_cid, "Posted self-roles panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the self-assignable role picker panel in {channel_label}."),
    }))
}

// =============================================================================
// 2. Onboarding Census (/census)
// =============================================================================

#[derive(Debug, Serialize)]
pub struct CensusOverviewResponse {
    pub settings: CensusSettingsRow,
    pub categories: Vec<CensusCategoryWithOptions>,
    pub summary: CensusAggregateSummary,
}

#[derive(Debug, Deserialize)]
pub struct UpdateCensusSettingsRequest {
    pub enabled: bool,
    pub prompt_in_welcome_dm: bool,
    #[serde(default)]
    pub intro_text: String,
}

#[derive(Debug, Deserialize)]
pub struct UpsertCensusCategoryRequest {
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default = "default_single")]
    pub selection_mode: String,
    #[serde(default = "default_max_single")]
    pub max_selections: i32,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default = "super::default_true")]
    pub is_enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpsertCensusOptionRequest {
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub emoji: Option<String>,
    pub role_id: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Deserialize, Default)]
pub struct SetupCensusPanelRequest {
    pub channel_id: Option<String>,
}

pub async fn get_census_overview_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<CensusOverviewResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = census::get_settings(&state.pool, gid)
        .await
        .map_err(map_onboarding_err)?;
    let categories = census::list_categories_with_options(&state.pool, gid, false)
        .await
        .map_err(map_onboarding_err)?;
    let summary = census::get_aggregate_summary(&state.pool, gid)
        .await
        .map_err(map_onboarding_err)?;
    Ok(Json(CensusOverviewResponse {
        settings,
        categories,
        summary,
    }))
}

pub async fn update_census_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateCensusSettingsRequest>,
) -> Result<Json<CensusSettingsRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let row = census::upsert_settings(
        &state.pool,
        gid,
        &UpdateCensusSettingsInput {
            enabled: payload.enabled,
            prompt_in_welcome_dm: payload.prompt_in_welcome_dm,
            intro_text: payload.intro_text,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_settings_updated",
            format!(
                "Updated Onboarding Census settings (enabled={}, prompt_in_welcome_dm={})",
                row.enabled, row.prompt_in_welcome_dm
            ),
        )
        .target(AuditTargetType::Settings, "census", "Onboarding Census")
        .details(serde_json::json!({
            "enabled": row.enabled,
            "prompt_in_welcome_dm": row.prompt_in_welcome_dm,
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn create_census_category_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertCensusCategoryRequest>,
) -> Result<(StatusCode, Json<CensusCategoryRow>), ApiError> {
    let gid = staff.require_guild_id()?;
    let actor_uid = staff.user_id.parse::<u64>().ok().filter(|&v| v > 0);
    let row = census::create_category(
        &state.pool,
        gid,
        actor_uid,
        &UpsertCensusCategoryInput {
            name: payload.name,
            prompt: payload.prompt,
            selection_mode: payload.selection_mode,
            max_selections: payload.max_selections,
            sort_order: payload.sort_order,
            is_enabled: payload.is_enabled,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_category_created",
            format!("Created census category `{}`", row.name),
        )
        .target(
            AuditTargetType::CensusCategory,
            row.id.to_string(),
            &row.name,
        )
        .details(serde_json::json!({
            "category_id": row.id,
            "selection_mode": row.selection_mode,
            "is_enabled": row.is_enabled,
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_census_category_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(category_id): AxumPath<i64>,
    Json(payload): Json<UpsertCensusCategoryRequest>,
) -> Result<Json<CensusCategoryRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let row = census::update_category(
        &state.pool,
        gid,
        category_id,
        &UpsertCensusCategoryInput {
            name: payload.name,
            prompt: payload.prompt,
            selection_mode: payload.selection_mode,
            max_selections: payload.max_selections,
            sort_order: payload.sort_order,
            is_enabled: payload.is_enabled,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_category_updated",
            format!("Updated census category #{category_id} (`{}`)", row.name),
        )
        .target(
            AuditTargetType::CensusCategory,
            category_id.to_string(),
            &row.name,
        )
        .details(serde_json::json!({
            "category_id": category_id,
            "selection_mode": row.selection_mode,
            "is_enabled": row.is_enabled,
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_census_category_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(category_id): AxumPath<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = census::delete_category(&state.pool, gid, category_id)
        .await
        .map_err(map_onboarding_err)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Census category not found.",
        ));
    }
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_category_deleted",
            format!("Deleted census category #{category_id}"),
        )
        .target(
            AuditTargetType::CensusCategory,
            category_id.to_string(),
            format!("Category #{category_id}"),
        )
        .details(serde_json::json!({ "category_id": category_id })),
    )
    .await;
    Ok(Json(ActionResultResponse {
        ok: true,
        message: "Census category deleted.".into(),
    }))
}

pub async fn add_census_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(category_id): AxumPath<i64>,
    Json(payload): Json<UpsertCensusOptionRequest>,
) -> Result<(StatusCode, Json<CensusOptionRow>), ApiError> {
    let gid = staff.require_guild_id()?;
    let role_id = parse_optional_snowflake(payload.role_id.as_deref(), "role_id")?;
    if let Some(rid) = role_id {
        validate_role_for_self_assignment(&state, gid, rid).await?;
    }
    let row = census::add_option(
        &state.pool,
        gid,
        category_id,
        &UpsertCensusOptionInput {
            label: payload.label,
            description: payload.description,
            emoji: payload.emoji,
            role_id,
            sort_order: payload.sort_order,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_option_added",
            format!(
                "Added census option `{}` to category #{category_id}",
                row.label
            ),
        )
        .target(
            AuditTargetType::CensusCategory,
            category_id.to_string(),
            &row.label,
        )
        .details(serde_json::json!({
            "category_id": category_id,
            "option_id": row.id,
            "role_id": role_id.map(|r| r.to_string()),
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn update_census_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(option_id): AxumPath<i64>,
    Json(payload): Json<UpsertCensusOptionRequest>,
) -> Result<Json<CensusOptionRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let role_id = parse_optional_snowflake(payload.role_id.as_deref(), "role_id")?;
    if let Some(rid) = role_id {
        validate_role_for_self_assignment(&state, gid, rid).await?;
    }
    let row = census::update_option(
        &state.pool,
        gid,
        option_id,
        &UpsertCensusOptionInput {
            label: payload.label,
            description: payload.description,
            emoji: payload.emoji,
            role_id,
            sort_order: payload.sort_order,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_option_updated",
            format!("Updated census option #{option_id} (`{}`)", row.label),
        )
        .target(
            AuditTargetType::CensusCategory,
            row.category_id.to_string(),
            &row.label,
        )
        .details(serde_json::json!({
            "category_id": row.category_id,
            "option_id": option_id,
            "role_id": role_id.map(|r| r.to_string()),
        })),
    )
    .await;
    Ok(Json(row))
}

pub async fn delete_census_option_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(option_id): AxumPath<i64>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = census::delete_option(&state.pool, gid, option_id)
        .await
        .map_err(map_onboarding_err)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Census option not found.",
        ));
    }
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_option_deleted",
            format!("Deleted census option #{option_id}"),
        )
        .target(
            AuditTargetType::CensusCategory,
            option_id.to_string(),
            format!("Option #{option_id}"),
        )
        .details(serde_json::json!({ "option_id": option_id })),
    )
    .await;
    Ok(Json(ActionResultResponse {
        ok: true,
        message: "Census option deleted.".into(),
    }))
}

pub async fn action_setup_census_panel(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let payload: SetupCensusPanelRequest = if body.is_empty() {
        SetupCensusPanelRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };
    let target_cid = parse_optional_snowflake(payload.channel_id.as_deref(), "channel_id")?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Choose a channel to post the Onboarding Census panel in.",
            )
        })?;
    let Some((guild_name, channel_label)) = validate_guild_channel_strict(
        &state,
        gid,
        target_cid,
        "Onboarding Census channel",
        AllowedChannelKinds::TextOrNews,
        false,
        true,
    )
    .await?
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel cache is not ready yet. Try again in a moment.",
        ));
    };

    post_census_panel(
        &handle.http,
        &state.pool,
        gid,
        ChannelId::new(target_cid),
        &guild_name,
    )
    .await
    .map_err(|err| {
        warn!(guild_id = gid, channel_id = target_cid, error = %err, "Failed to post Census panel via API");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected posting to that channel. Check bot View/Send Messages permissions.",
        )
    })?;

    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.census_panel_posted",
            format!("Posted Onboarding Census panel in {channel_label}"),
        )
        .target(
            AuditTargetType::Channel,
            target_cid.to_string(),
            &channel_label,
        )
        .details(serde_json::json!({ "channel_id": target_cid.to_string() })),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, channel_id = target_cid, "Posted Onboarding Census panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the Onboarding Census panel in {channel_label}."),
    }))
}

// =============================================================================
// 3. Welcome Queue Claiming, Notes, Engaged Undo & Escalation
// =============================================================================

#[derive(Debug, Deserialize, Default)]
pub struct WelcomeQueueQuery {
    pub status: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub q: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WelcomeQueueCountsDto {
    pub pending: usize,
    pub claimed: usize,
    pub engaged: usize,
    pub escalated: usize,
    pub falling_off: usize,
    pub claimed_by_me: usize,
}

#[derive(Debug, Serialize)]
pub struct WelcomeQueueEntryDto {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub status: String,
    pub approved_at: String,
    pub message_count: i64,
    pub xp: i64,
    pub claimed_by: Option<String>,
    pub claimed_by_name: Option<String>,
    pub claimed_at: Option<String>,
    pub engaged_by: Option<String>,
    pub engaged_by_name: Option<String>,
    pub engaged_at: Option<String>,
    pub escalated_by: Option<String>,
    pub escalated_by_name: Option<String>,
    pub escalated_at: Option<String>,
    pub escalation_reason: Option<String>,
    pub falling_off_flagged_at: Option<String>,
    pub notes: String,
    pub checkins_sent: i64,
    pub checkins_pending: i64,
    pub last_checkin_response: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct WelcomeQueueResponse {
    pub bot_connected: bool,
    pub counts: WelcomeQueueCountsDto,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub items: Vec<WelcomeQueueEntryDto>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ClaimWelcomeItemRequest {
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize)]
pub struct EscalateWelcomeItemRequest {
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct ResolveEscalationRequest {
    #[serde(default = "default_pending")]
    pub next_status: String,
}

fn default_pending() -> String {
    "pending".to_string()
}

#[derive(Debug, Deserialize)]
pub struct UpdateWelcomeNoteRequest {
    #[serde(default)]
    pub notes: String,
}

pub async fn get_welcome_queue_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<WelcomeQueueQuery>,
) -> Result<Json<WelcomeQueueResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;
    let viewer_uid = staff.user_id.parse::<u64>().ok().filter(|&v| v > 0);

    let db_rows = welcome_queue::list_welcome_queue(&state.pool, gid, false)
        .await
        .map_err(map_onboarding_err)?;
    let mut by_user: HashMap<u64, WelcomeQueueItemRow> = db_rows
        .into_iter()
        .filter_map(|r| from_db_id(r.user_id).map(|nz| (nz.get(), r)))
        .collect();

    // Seamlessly include any live cached New In Town members who don't yet have a DB queue row.
    let mut bot_connected = false;
    if let Some(handle) = state.discord_handle().await {
        bot_connected = true;
        if let Some(nit_raw) = gcfg.welcome_new_in_town_role_id
            && let Some(guild) = handle.cache.guild(GuildId::new(gid))
        {
            let nit_role = RoleId::new(nit_raw);
            for m in guild.members.iter() {
                if m.user.bot() || !m.roles.contains(&nit_role) {
                    continue;
                }
                let uid = m.user.id.get();
                by_user.entry(uid).or_insert_with(|| {
                    let joined = m
                        .joined_at
                        .map(|ts| {
                            chrono::DateTime::from_timestamp(ts.unix_timestamp(), 0)
                                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
                                .unwrap_or_default()
                        })
                        .unwrap_or_default();
                    WelcomeQueueItemRow {
                        guild_id: gid as i64,
                        user_id: uid as i64,
                        status: "pending".to_string(),
                        approved_at: joined.clone(),
                        claimed_by: None,
                        claimed_at: None,
                        engaged_by: None,
                        engaged_at: None,
                        escalated_by: None,
                        escalated_at: None,
                        escalation_reason: None,
                        falling_off_flagged_at: None,
                        notes: String::new(),
                        updated_at: joined,
                    }
                });
            }
        }
    }

    let activity_map = db::activity::get_all_message_counts(&state.pool, gid)
        .await
        .unwrap_or_default();
    let xp_rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT user_id, xp FROM users WHERE guild_id = $1")
            .bind(gid as i64)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
    let xp_map: HashMap<u64, i64> = xp_rows
        .into_iter()
        .filter_map(|(uid, xp)| from_db_id(uid).map(|nz| (nz.get(), xp)))
        .collect();

    let queue_uids: Vec<u64> = by_user.keys().copied().collect();
    let mut checkin_summary_map =
        checkins::summarize_checkins_for_users(&state.pool, gid, &queue_uids)
            .await
            .unwrap_or_default();

    let mut resolve_ids: HashSet<u64> = HashSet::new();
    for (&uid, item) in &by_user {
        resolve_ids.insert(uid);
        if let Some(id) = item.claimed_by.and_then(from_db_id) {
            resolve_ids.insert(id.get());
        }
        if let Some(id) = item.engaged_by.and_then(from_db_id) {
            resolve_ids.insert(id.get());
        }
        if let Some(id) = item.escalated_by.and_then(from_db_id) {
            resolve_ids.insert(id.get());
        }
    }
    let entities = resolve_guild_entities(&state, gid, &resolve_ids, &HashSet::new()).await;

    let mut counts = WelcomeQueueCountsDto {
        pending: 0,
        claimed: 0,
        engaged: 0,
        escalated: 0,
        falling_off: 0,
        claimed_by_me: 0,
    };

    let mut all_entries: Vec<WelcomeQueueEntryDto> = Vec::with_capacity(by_user.len());
    for (uid, row) in by_user {
        match row.status.as_str() {
            "pending" => counts.pending += 1,
            "claimed" => counts.claimed += 1,
            "engaged" => counts.engaged += 1,
            "escalated" => counts.escalated += 1,
            _ => {}
        }
        if row.falling_off_flagged_at.is_some() {
            counts.falling_off += 1;
        }
        if viewer_uid.is_some()
            && row.claimed_by.and_then(from_db_id).map(|n| n.get()) == viewer_uid
            && matches!(row.status.as_str(), "claimed" | "escalated")
        {
            counts.claimed_by_me += 1;
        }

        let display_name = entities.user_name(uid as i64);
        let avatar_url = entities.user_avatar(uid as i64);
        let checkin_summary = checkin_summary_map.remove(&uid).unwrap_or_default();
        all_entries.push(WelcomeQueueEntryDto {
            user_id: uid.to_string(),
            display_name,
            avatar_url,
            status: row.status,
            approved_at: row.approved_at,
            message_count: activity_map.get(&uid).copied().unwrap_or(0),
            xp: xp_map.get(&uid).copied().unwrap_or(0),
            claimed_by: row
                .claimed_by
                .and_then(from_db_id)
                .map(|n| n.get().to_string()),
            claimed_by_name: row.claimed_by.map(|id| entities.user_name(id)),
            claimed_at: row.claimed_at,
            engaged_by: row
                .engaged_by
                .and_then(from_db_id)
                .map(|n| n.get().to_string()),
            engaged_by_name: row.engaged_by.map(|id| entities.user_name(id)),
            engaged_at: row.engaged_at,
            escalated_by: row
                .escalated_by
                .and_then(from_db_id)
                .map(|n| n.get().to_string()),
            escalated_by_name: row.escalated_by.map(|id| entities.user_name(id)),
            escalated_at: row.escalated_at,
            escalation_reason: row.escalation_reason,
            falling_off_flagged_at: row.falling_off_flagged_at,
            notes: row.notes,
            checkins_sent: checkin_summary.sent,
            checkins_pending: checkin_summary.pending,
            last_checkin_response: checkin_summary.last_response,
            updated_at: row.updated_at,
        });
    }

    let filter = query
        .status
        .as_deref()
        .unwrap_or("all")
        .trim()
        .to_ascii_lowercase();
    let mut filtered: Vec<WelcomeQueueEntryDto> = all_entries
        .into_iter()
        .filter(|item| match filter.as_str() {
            "pending" | "needs_welcome" => item.status == "pending",
            "claimed" => item.status == "claimed",
            "mine" | "claimed_by_me" => {
                viewer_uid.is_some()
                    && item.claimed_by.as_deref() == viewer_uid.map(|u| u.to_string()).as_deref()
                    && matches!(item.status.as_str(), "claimed" | "escalated")
            }
            "engaged" => item.status == "engaged",
            "escalated" => item.status == "escalated",
            "falling_off" => item.falling_off_flagged_at.is_some(),
            _ => true,
        })
        .collect();

    filtered.sort_by(|a, b| {
        let rank = |s: &str, fo: bool| match (s, fo) {
            ("escalated", _) => 0,
            (_, true) => 1,
            ("pending", _) => 2,
            ("claimed", _) => 3,
            ("engaged", _) => 4,
            _ => 5,
        };
        rank(&a.status, a.falling_off_flagged_at.is_some())
            .cmp(&rank(&b.status, b.falling_off_flagged_at.is_some()))
            .then_with(|| a.approved_at.cmp(&b.approved_at))
    });

    if let Some(needle) = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
    {
        filtered.retain(|item| {
            item.display_name.to_lowercase().contains(&needle)
                || item.user_id.contains(needle.as_str())
                || item.notes.to_lowercase().contains(&needle)
        });
    }

    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let total = filtered.len();
    let page: Vec<WelcomeQueueEntryDto> = filtered.into_iter().skip(offset).take(limit).collect();

    Ok(Json(WelcomeQueueResponse {
        bot_connected,
        counts,
        total,
        limit,
        offset,
        items: page,
    }))
}

pub async fn claim_welcome_queue_item_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
    body: Bytes,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let payload: ClaimWelcomeItemRequest = if body.is_empty() {
        ClaimWelcomeItemRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };
    let actor_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let force = payload.force && staff.capabilities.is_admin;
    let row = welcome_queue::claim_welcome_item(&state.pool, gid, target_uid, actor_uid, force)
        .await
        .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_claimed",
            "Claimed welcome queue member",
        )
        .target_member(target_uid, format!("User {target_uid}"))
        .details(serde_json::json!({ "force": force })),
    )
    .await;
    Ok(Json(row))
}

pub async fn unclaim_welcome_queue_item_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let actor_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = welcome_queue::unclaim_welcome_item(
        &state.pool,
        gid,
        target_uid,
        actor_uid,
        staff.capabilities.is_admin,
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_unclaimed",
            "Unclaimed welcome queue member",
        )
        .target_member(target_uid, format!("User {target_uid}")),
    )
    .await;
    Ok(Json(row))
}

pub async fn engage_welcome_queue_item_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let actor_uid = staff.user_id.parse::<u64>().ok().filter(|&v| v > 0);
    let row = welcome_queue::mark_welcome_engaged(&state.pool, gid, target_uid, actor_uid)
        .await
        .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_engaged",
            "Marked welcome queue member as engaged",
        )
        .target_member(target_uid, format!("User {target_uid}")),
    )
    .await;
    Ok(Json(row))
}

pub async fn revert_welcome_queue_item_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let row = welcome_queue::revert_welcome_engaged(&state.pool, gid, target_uid)
        .await
        .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_reverted",
            "Reverted welcome queue engaged state for member",
        )
        .target_member(target_uid, format!("User {target_uid}")),
    )
    .await;
    Ok(Json(row))
}

pub async fn escalate_welcome_queue_item_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
    Json(payload): Json<EscalateWelcomeItemRequest>,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let actor_uid = staff.user_id.parse::<u64>().ok().filter(|&v| v > 0);
    let row = welcome_queue::escalate_welcome_item(
        &state.pool,
        gid,
        target_uid,
        actor_uid,
        &payload.reason,
    )
    .await
    .map_err(map_onboarding_err)?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "welcome_escalate",
        Some(target_uid),
        None,
        actor_uid.unwrap_or(0),
        payload.reason.trim(),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_escalated",
            "Escalated welcome queue member",
        )
        .target_member(target_uid, format!("User {target_uid}"))
        .details(serde_json::json!({ "reason": payload.reason.trim() })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let actor_label = match actor_uid {
            Some(uid) => format!("{} (<@{uid}>)", staff.display_name),
            None => staff.display_name.clone(),
        };
        post_welcome_escalation_card(
            &handle.http,
            &handle.cache,
            &state,
            GuildId::new(gid),
            target_uid,
            &actor_label,
            payload.reason.trim(),
        )
        .await;
    }

    Ok(Json(row))
}

pub async fn resolve_welcome_escalation_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
    body: Bytes,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let payload: ResolveEscalationRequest = if body.is_empty() {
        ResolveEscalationRequest {
            next_status: default_pending(),
        }
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };
    let row = welcome_queue::resolve_welcome_escalation(
        &state.pool,
        gid,
        target_uid,
        &payload.next_status,
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_resolved",
            format!("Resolved welcome queue escalation -> {}", row.status),
        )
        .target_member(target_uid, format!("User {target_uid}"))
        .details(serde_json::json!({ "next_status": row.status })),
    )
    .await;
    Ok(Json(row))
}

pub async fn update_welcome_queue_note_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_raw): AxumPath<String>,
    Json(payload): Json<UpdateWelcomeNoteRequest>,
) -> Result<Json<WelcomeQueueItemRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let target_uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();
    let row = welcome_queue::update_welcome_notes(&state.pool, gid, target_uid, &payload.notes)
        .await
        .map_err(map_onboarding_err)?
        .row;
    // Metadata only — never persist private welcome queue note text in admin_audit_logs.
    let note_len = payload.notes.trim().chars().count();
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.welcome_queue_note_updated",
            "Updated welcome queue note for member",
        )
        .target_member(target_uid, format!("User {target_uid}"))
        .details(serde_json::json!({
            "has_note": note_len > 0,
            "note_len": note_len,
        })),
    )
    .await;
    Ok(Json(row))
}

// =============================================================================
// 4. Automated Check-In DMs & Falling-Off Detection
// =============================================================================

#[derive(Debug, Serialize)]
pub struct CheckinDeliveryDto {
    pub id: i64,
    pub user_id: String,
    pub display_name: String,
    pub step_index: i32,
    pub scheduled_for: String,
    pub status: String,
    pub sent_at: Option<String>,
    pub member_response: Option<String>,
    pub responded_at: Option<String>,
    pub error_detail: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CheckinOverviewResponse {
    pub settings: CheckinSettings,
    pub stats: CheckinStatsSummary,
    pub recent_deliveries: Vec<CheckinDeliveryDto>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateCheckinSettingsRequest {
    pub checkin_dms_enabled: bool,
    pub checkin_delays_hours: Vec<i32>,
    #[serde(default)]
    pub checkin_templates: Vec<String>,
    pub falling_off_enabled: bool,
    pub falling_off_days: i32,
    pub falling_off_channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FallingOffRunResponse {
    pub flagged_count: usize,
    pub departed_cleaned: usize,
    pub posted_channel_id: Option<String>,
}

pub async fn get_checkin_overview_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<CheckinOverviewResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = checkins::get_settings(&state.pool, gid)
        .await
        .map_err(map_onboarding_err)?;
    let stats = checkins::get_stats_summary(&state.pool, gid)
        .await
        .map_err(map_onboarding_err)?;
    let rows: Vec<CheckinDmRow> = checkins::list_checkins_for_guild(&state.pool, gid, 50)
        .await
        .map_err(map_onboarding_err)?;

    let user_ids: HashSet<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.user_id).map(|n| n.get()))
        .collect();
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;

    let recent_deliveries = rows
        .into_iter()
        .map(|r| CheckinDeliveryDto {
            id: r.id,
            user_id: r.user_id.to_string(),
            display_name: entities.user_name(r.user_id),
            step_index: r.step_index,
            scheduled_for: r.scheduled_for,
            status: r.status,
            sent_at: r.sent_at,
            member_response: r.member_response,
            responded_at: r.responded_at,
            error_detail: r.error_detail,
        })
        .collect();

    Ok(Json(CheckinOverviewResponse {
        settings,
        stats,
        recent_deliveries,
    }))
}

pub async fn update_checkin_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateCheckinSettingsRequest>,
) -> Result<Json<CheckinSettings>, ApiError> {
    let gid = staff.require_guild_id()?;
    let falling_off_channel_id = parse_optional_snowflake(
        payload.falling_off_channel_id.as_deref(),
        "falling_off_channel_id",
    )?;
    if let Some(cid) = falling_off_channel_id {
        let _ = validate_guild_channel_strict(
            &state,
            gid,
            cid,
            "Falling-Off report channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }

    let updated = checkins::upsert_settings(
        &state.pool,
        gid,
        &UpdateCheckinSettingsInput {
            checkin_dms_enabled: payload.checkin_dms_enabled,
            checkin_delays_hours: payload.checkin_delays_hours,
            checkin_templates: payload.checkin_templates,
            falling_off_enabled: payload.falling_off_enabled,
            falling_off_days: payload.falling_off_days,
            falling_off_channel_id,
        },
    )
    .await
    .map_err(map_onboarding_err)?;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.checkin_settings_updated",
            format!(
                "Updated check-in & falling-off settings (checkins={}, falling_off={})",
                updated.checkin_dms_enabled, updated.falling_off_enabled
            ),
        )
        .target(AuditTargetType::Settings, "checkins", "Check-in Settings")
        .details(serde_json::json!({
            "checkin_dms_enabled": updated.checkin_dms_enabled,
            "falling_off_enabled": updated.falling_off_enabled,
            "falling_off_days": updated.falling_off_days,
            "falling_off_channel_id": falling_off_channel_id.map(|c| c.to_string()),
        })),
    )
    .await;
    Ok(Json(updated))
}

pub async fn run_falling_off_sweep_api(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<FallingOffRunResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot must be connected to Discord to verify active newcomers.",
        ));
    };
    let result = run_falling_off_sweep_once(&handle.http, &handle.cache, &state, gid)
        .await
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    let _ =
        db::jobs::record_run(&state.pool, gid, crate::bot::welcome_wagon::JOB_FALLING_OFF).await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.falling_off_run",
            format!(
                "Ran falling-off sweep (flagged={}, departed_cleaned={})",
                result.flagged_count, result.departed_cleaned
            ),
        )
        .target(AuditTargetType::Guild, gid.to_string(), "Falling-Off Sweep")
        .details(serde_json::json!({
            "flagged_count": result.flagged_count,
            "departed_cleaned": result.departed_cleaned,
            "posted_channel_id": result.posted_channel_id.map(|id| id.to_string()),
        })),
    )
    .await;
    Ok(Json(FallingOffRunResponse {
        flagged_count: result.flagged_count,
        departed_cleaned: result.departed_cleaned,
        posted_channel_id: result.posted_channel_id.map(|id| id.to_string()),
    }))
}
