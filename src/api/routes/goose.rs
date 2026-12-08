use std::collections::HashSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, StaffAuth};
use crate::bot::goose::{force_end_rampage, force_spawn_rampage};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::goose::{
    GooseActionRow, GooseAmmoType, GooseArsenalRow, GooseChaosLevel, GooseError, GooseGazetteData,
    GoosePlayerStats, GooseRampageRow, GooseSettingsRow, UpdateGooseSettings,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::entities::{ResolvedEntities, resolve_guild_entities};
use super::{AllowedChannelKinds, internal_db_error, validate_guild_channel_strict};

fn map_goose_error(ctx: &str, err: GooseError) -> ApiError {
    match err {
        GooseError::Validation(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        GooseError::Disabled(m) => ApiError::new(StatusCode::BAD_REQUEST, m),
        GooseError::NotFound(m) => ApiError::new(StatusCode::NOT_FOUND, m),
        GooseError::AlreadyActive(m) => ApiError::new(StatusCode::CONFLICT, m),
        GooseError::Cooldown { .. } => {
            ApiError::new(StatusCode::TOO_MANY_REQUESTS, err.to_string())
        }
        GooseError::NoAmmo(m) | GooseError::AmmoExpired(m) => {
            ApiError::new(StatusCode::BAD_REQUEST, m)
        }
        GooseError::Restricted(m) => ApiError::new(StatusCode::FORBIDDEN, m),
        GooseError::Database(m) => internal_db_error(ctx, m),
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct GoosePaginationQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct GooseRampageDto {
    pub id: i64,
    pub guild_id: String,
    pub goose_name: String,
    pub chaos_level: String,
    pub chaos_label: &'static str,
    pub chaos_emoji: &'static str,
    pub next_chaos_level: Option<&'static str>,
    pub next_chaos_threshold: Option<i64>,
    pub harvester_id: String,
    pub harvester_name: String,
    pub spawn_source: String,
    pub total_feedings: i64,
    pub total_actions: i64,
    pub nemesis_id: Option<String>,
    pub nemesis_name: Option<String>,
    pub champion_id: Option<String>,
    pub champion_name: Option<String>,
    pub channel_id: Option<String>,
    pub watch_thread_id: Option<String>,
    pub started_at: String,
    pub expires_at: String,
    pub remaining_seconds: i64,
    pub last_action_at: Option<String>,
    pub next_action_at: String,
    pub ended_at: Option<String>,
    pub end_reason: Option<String>,
    pub gazette_channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GooseActionDto {
    pub id: i64,
    pub rampage_id: i64,
    pub action_type: String,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub target_id: Option<String>,
    pub target_name: Option<String>,
    pub channel_id: Option<String>,
    pub detail: serde_json::Value,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct GooseActiveResponse {
    pub active: Option<GooseRampageDto>,
    pub recent_actions: Vec<GooseActionDto>,
    pub settings: GooseSettingsRow,
}

#[derive(Debug, Serialize)]
pub struct GooseHistoryResponse {
    pub rampages: Vec<GooseRampageDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct GooseRampageDetailResponse {
    pub rampage: GooseRampageDto,
    pub actions: Vec<GooseActionDto>,
    pub total_actions: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateGooseSettingsRequest {
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_opt_string")]
    pub channel_id: Option<Option<String>>,
    pub spawn_chance: Option<f64>,
    pub base_duration_minutes: Option<i64>,
    pub max_duration_minutes: Option<i64>,
    pub feed_cooldown_seconds: Option<i64>,
    pub action_interval_min_minutes: Option<i64>,
    pub action_interval_max_minutes: Option<i64>,
    pub ammo_expiry_hours: Option<i64>,
    pub footprints_enabled: Option<bool>,
    pub new_member_bonus_enabled: Option<bool>,
}

fn deserialize_opt_opt_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[derive(Debug, Deserialize, Default)]
pub struct ForceSpawnRequest {
    pub channel_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ForceEndRequest {
    #[serde(default = "default_true")]
    pub post_gazette: bool,
}

impl Default for ForceEndRequest {
    fn default() -> Self {
        Self { post_gazette: true }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct ForceSpawnResponse {
    pub rampage: GooseRampageDto,
}

#[derive(Debug, Serialize)]
pub struct ForceEndResponse {
    pub gazette: GooseGazetteData,
}

#[derive(Debug, Serialize)]
pub struct GooseArsenalItemDto {
    pub id: i64,
    pub ammo_type: String,
    pub display_name: String,
    pub emoji: &'static str,
    pub description: &'static str,
    pub quantity: i64,
    pub remaining_uses: Option<i64>,
    pub expires_at: String,
    pub expiring_soon: bool,
    pub source_rampage_id: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct GooseMemberArsenalResponse {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub stats: GoosePlayerStats,
    pub items: Vec<GooseArsenalItemDto>,
}

fn collect_rampage_user_ids(r: &GooseRampageRow, ids: &mut HashSet<u64>) {
    if r.harvester_id > 0 {
        ids.insert(r.harvester_id as u64);
    }
    if let Some(id) = r.nemesis_id.filter(|&v| v > 0) {
        ids.insert(id as u64);
    }
    if let Some(id) = r.champion_id.filter(|&v| v > 0) {
        ids.insert(id as u64);
    }
}

fn collect_action_user_ids(a: &GooseActionRow, ids: &mut HashSet<u64>) {
    if let Some(id) = a.actor_id.filter(|&v| v > 0) {
        ids.insert(id as u64);
    }
    if let Some(id) = a.target_id.filter(|&v| v > 0) {
        ids.insert(id as u64);
    }
}

fn map_rampage_dto(
    r: GooseRampageRow,
    entities: &ResolvedEntities,
    now: chrono::DateTime<Utc>,
) -> GooseRampageDto {
    let chaos = GooseChaosLevel::from_db_str(&r.chaos_level);
    let (next_level, next_threshold) = match chaos.next_tier() {
        Some((nl, thr)) => (Some(nl.label()), Some(thr)),
        None => (None, None),
    };
    let remaining_seconds = if r.ended_at.is_some() {
        0
    } else {
        r.remaining_seconds(now)
    };
    let harvester_name = if r.harvester_id > 0 {
        entities.user_name(r.harvester_id)
    } else {
        "Former Member".to_string()
    };
    let nemesis_name = r
        .nemesis_id
        .filter(|&v| v > 0)
        .map(|id| entities.user_name(id));
    let champion_name = r
        .champion_id
        .filter(|&v| v > 0)
        .map(|id| entities.user_name(id));

    GooseRampageDto {
        id: r.id,
        guild_id: r.guild_id.to_string(),
        goose_name: r.goose_name,
        chaos_level: r.chaos_level,
        chaos_label: chaos.label(),
        chaos_emoji: chaos.emoji(),
        next_chaos_level: next_level,
        next_chaos_threshold: next_threshold,
        harvester_id: r.harvester_id.to_string(),
        harvester_name,
        spawn_source: r.spawn_source,
        total_feedings: r.total_feedings,
        total_actions: r.total_actions,
        nemesis_id: r.nemesis_id.filter(|&v| v > 0).map(|v| v.to_string()),
        nemesis_name,
        champion_id: r.champion_id.filter(|&v| v > 0).map(|v| v.to_string()),
        champion_name,
        channel_id: r.channel_id.and_then(from_db_id).map(|v| v.to_string()),
        watch_thread_id: r
            .watch_thread_id
            .and_then(from_db_id)
            .map(|v| v.to_string()),
        started_at: r.started_at,
        expires_at: r.expires_at,
        remaining_seconds,
        last_action_at: r.last_action_at,
        next_action_at: r.next_action_at,
        ended_at: r.ended_at,
        end_reason: r.end_reason,
        gazette_channel_id: r
            .gazette_channel_id
            .and_then(from_db_id)
            .map(|v| v.to_string()),
    }
}

fn map_action_dto(a: GooseActionRow, entities: &ResolvedEntities) -> GooseActionDto {
    let actor_name = a
        .actor_id
        .filter(|&v| v > 0)
        .map(|id| entities.user_name(id));
    let target_name = a
        .target_id
        .filter(|&v| v > 0)
        .map(|id| entities.user_name(id));
    let detail = serde_json::from_str(&a.detail_json).unwrap_or_else(|_| serde_json::json!({}));

    GooseActionDto {
        id: a.id,
        rampage_id: a.rampage_id,
        action_type: a.action_type,
        actor_id: a.actor_id.filter(|&v| v > 0).map(|v| v.to_string()),
        actor_name,
        target_id: a.target_id.filter(|&v| v > 0).map(|v| v.to_string()),
        target_name,
        channel_id: a.channel_id.and_then(from_db_id).map(|v| v.to_string()),
        detail,
        created_at: a.created_at,
    }
}

fn map_arsenal_dto(item: GooseArsenalRow, now: chrono::DateTime<Utc>) -> GooseArsenalItemDto {
    let parsed = GooseAmmoType::from_str_key(&item.ammo_type);
    let expiring_soon = db::goose::parse_utc_iso(&item.expires_at)
        .is_some_and(|exp| exp.signed_duration_since(now).num_hours() < 12);
    GooseArsenalItemDto {
        id: item.id,
        ammo_type: item.ammo_type.clone(),
        display_name: parsed
            .map(|a| a.display_name().to_string())
            .unwrap_or(item.ammo_type),
        emoji: parsed.map(|a| a.emoji()).unwrap_or("🪿"),
        description: parsed.map(|a| a.description()).unwrap_or(""),
        quantity: item.quantity,
        remaining_uses: item.remaining_uses,
        expires_at: item.expires_at,
        expiring_soon,
        source_rampage_id: item.source_rampage_id,
    }
}

/// `GET /api/goose/active` — Active rampage + recent 10 actions + current settings.
pub async fn get_goose_active(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<GooseActiveResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = db::goose::get_settings(&state.pool, gid)
        .await
        .map_err(|e| map_goose_error("get_goose_settings", e))?;
    let active_row = db::goose::get_active_rampage(&state.pool, gid)
        .await
        .map_err(|e| map_goose_error("get_active_rampage", e))?;

    let recent_rows = if let Some(ref r) = active_row {
        db::goose::list_rampage_actions(&state.pool, gid, r.id, 10, 0)
            .await
            .map_err(|e| map_goose_error("list_rampage_actions", e))?
            .0
    } else {
        vec![]
    };

    let mut user_ids = HashSet::new();
    if let Some(ref r) = active_row {
        collect_rampage_user_ids(r, &mut user_ids);
    }
    for a in &recent_rows {
        collect_action_user_ids(a, &mut user_ids);
    }
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;
    let now = Utc::now();

    Ok(Json(GooseActiveResponse {
        active: active_row.map(|r| map_rampage_dto(r, &entities, now)),
        recent_actions: recent_rows
            .into_iter()
            .map(|a| map_action_dto(a, &entities))
            .collect(),
        settings,
    }))
}

/// `GET /api/goose/settings` — Read current Goose settings.
pub async fn get_goose_settings_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<GooseSettingsRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = db::goose::get_settings(&state.pool, gid)
        .await
        .map_err(|e| map_goose_error("get_goose_settings", e))?;
    Ok(Json(settings))
}

/// Validate a Goose target/default channel (`GAME-11`): rejects waiting-room, mod-log,
/// flag-alert, and staff report channels, runs strict guild/type/send checks, and verifies
/// public visibility when Discord cache is connected.
async fn validate_goose_target_channel(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    label: &str,
    require_send_permissions: bool,
    require_live_cache: bool,
) -> Result<(), ApiError> {
    let gcfg = state.guild_config(guild_id).await;
    if gcfg.approval_waiting_room_channel_id == Some(channel_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label} cannot be set to the server's waiting-room channel."),
        ));
    }
    if gcfg.mod_log_channel_id == Some(channel_id)
        || gcfg.flag_alert_channel_id == Some(channel_id)
        || gcfg.welcome_wagon_report_channel_id == Some(channel_id)
        || gcfg.sam_report_channel_id == Some(channel_id)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label} cannot be set to a moderation or staff log channel."),
        ));
    }
    validate_guild_channel_strict(
        state,
        guild_id,
        channel_id,
        label,
        AllowedChannelKinds::TextOrNews,
        require_send_permissions,
        require_live_cache,
    )
    .await?;
    if let Some(handle) = state.discord_handle().await
        && !crate::bot::goose::is_public_community_channel(
            &handle.cache,
            &gcfg,
            guild_id,
            channel_id,
        )
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "{label} must be a public community channel (not private, staff-only, or XP-excluded)."
            ),
        ));
    }
    Ok(())
}

/// `PUT /api/goose/settings` — Update Goose Chaos Event configuration (Admin only).
pub async fn update_goose_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateGooseSettingsRequest>,
) -> Result<Json<GooseSettingsRow>, ApiError> {
    let gid = staff.require_guild_id()?;

    let parsed_channel: Option<Option<u64>> = match payload.channel_id {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                let nz = parse_snowflake(trimmed).map_err(|msg| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Invalid channel_id: {msg}"),
                    )
                })?;
                Some(Some(nz.get()))
            }
        }
    };

    if let Some(Some(cid)) = parsed_channel {
        let gcfg = state.guild_config(gid).await;
        if gcfg.approval_waiting_room_channel_id == Some(cid) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Goose event channel cannot be set to the server's waiting-room channel.",
            ));
        }
        if gcfg.mod_log_channel_id == Some(cid)
            || gcfg.flag_alert_channel_id == Some(cid)
            || gcfg.welcome_wagon_report_channel_id == Some(cid)
            || gcfg.sam_report_channel_id == Some(cid)
        {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Goose event channel cannot be set to a moderation or staff log channel.",
            ));
        }
        let prev_cid = db::goose::get_settings(&state.pool, gid)
            .await
            .map_err(|e| map_goose_error("get_goose_settings", e))?
            .channel_id
            .and_then(from_db_id)
            .map(|n| n.get());
        if prev_cid != Some(cid) {
            validate_goose_target_channel(&state, gid, cid, "Goose event channel", false, false)
                .await?;
        }
    }

    let patch = UpdateGooseSettings {
        enabled: payload.enabled,
        channel_id: parsed_channel,
        spawn_chance: payload.spawn_chance,
        base_duration_minutes: payload.base_duration_minutes,
        max_duration_minutes: payload.max_duration_minutes,
        feed_cooldown_seconds: payload.feed_cooldown_seconds,
        action_interval_min_minutes: payload.action_interval_min_minutes,
        action_interval_max_minutes: payload.action_interval_max_minutes,
        ammo_expiry_hours: payload.ammo_expiry_hours,
        footprints_enabled: payload.footprints_enabled,
        new_member_bonus_enabled: payload.new_member_bonus_enabled,
    };

    let saved = db::goose::upsert_settings(&state.pool, gid, &patch)
        .await
        .map_err(|e| map_goose_error("upsert_goose_settings", e))?;
    state.invalidate_goose_settings(gid);

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let detail = format!(
        "Updated Goose settings (enabled={}, spawn={:.1}%, base={}m, max={}m)",
        saved.enabled,
        saved.spawn_chance * 100.0,
        saved.base_duration_minutes,
        saved.max_duration_minutes
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "goose_settings_updated",
        None,
        saved.channel_id.and_then(from_db_id).map(|n| n.get()),
        staff_uid,
        &detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Community,
            "community.goose_settings_updated",
            &detail,
        )
        .target(AuditTargetType::Settings, "goose", "Goose Event Settings")
        .details(serde_json::json!({
            "enabled": saved.enabled,
            "channel_id": saved.channel_id.and_then(from_db_id).map(|n| n.get().to_string()),
            "spawn_chance": saved.spawn_chance,
            "base_duration_minutes": saved.base_duration_minutes,
            "max_duration_minutes": saved.max_duration_minutes,
        })),
    )
    .await;

    info!(guild_id = gid, by = %staff.username, "Updated Goose settings via dashboard");
    Ok(Json(saved))
}

/// `POST /api/goose/force-spawn` — Force-spawn a Goose immediately (Admin only).
pub async fn force_spawn_goose_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<(StatusCode, Json<ForceSpawnResponse>), ApiError> {
    let gid = staff.require_guild_id()?;
    let payload: ForceSpawnRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ForceSpawnRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid JSON request body: {err}"),
            )
        })?
    };

    let channel_override = match payload.channel_id {
        Some(raw) if !raw.trim().is_empty() => {
            let nz = parse_snowflake(raw.trim()).map_err(|msg| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid channel_id: {msg}"),
                )
            })?;
            let target_cid = nz.get();
            validate_goose_target_channel(
                &state,
                gid,
                target_cid,
                "Goose target channel",
                true,
                true,
            )
            .await?;
            Some(target_cid)
        }
        _ => {
            // Require an enabled Goose configuration and a resolved public default channel so
            // force-spawning never launches a silent "ghost" rampage with channel_id = NULL (`GAME-11`).
            let settings = db::goose::get_settings(&state.pool, gid)
                .await
                .map_err(|e| map_goose_error("get_goose_settings", e))?;
            if !settings.enabled {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Goose Chaos Events are currently paused. Enable them in Settings before force-spawning.",
                ));
            }
            let Some(saved_cid) = settings.channel_id.and_then(from_db_id).map(|n| n.get()) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Select a target channel or configure a default Goose channel first.",
                ));
            };
            validate_goose_target_channel(
                &state,
                gid,
                saved_cid,
                "Goose default channel",
                true,
                false,
            )
            .await?;
            None
        }
    };

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let rampage = force_spawn_rampage(&state, gid, staff_uid, channel_override)
        .await
        .map_err(|e| map_goose_error("force_spawn_rampage", e))?;
    state.invalidate_goose_active_rampage(gid);

    let detail = format!(
        "Force-spawned Goose '{}' (rampage #{})",
        rampage.goose_name, rampage.id
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "goose_force_spawn",
        None,
        rampage.channel_id.and_then(from_db_id).map(|n| n.get()),
        staff_uid,
        &detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Community,
            "community.goose_force_spawned",
            &detail,
        )
        .target(
            AuditTargetType::Rampage,
            rampage.id.to_string(),
            &rampage.goose_name,
        )
        .details(serde_json::json!({
            "rampage_id": rampage.id,
            "goose_name": rampage.goose_name,
            "channel_id": rampage.channel_id.and_then(from_db_id).map(|n| n.get().to_string()),
        })),
    )
    .await;

    let mut user_ids = HashSet::new();
    collect_rampage_user_ids(&rampage, &mut user_ids);
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;

    info!(
        guild_id = gid,
        rampage_id = rampage.id,
        goose_name = %rampage.goose_name,
        by = %staff.username,
        "Force-spawned Goose rampage via dashboard"
    );

    Ok((
        StatusCode::CREATED,
        Json(ForceSpawnResponse {
            rampage: map_rampage_dto(rampage, &entities, Utc::now()),
        }),
    ))
}

/// `POST /api/goose/force-end` — Immediately end the active Goose rampage (Admin only).
pub async fn force_end_goose_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ForceEndResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let payload: ForceEndRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        ForceEndRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|err| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid JSON request body: {err}"),
            )
        })?
    };
    let post_gazette = payload.post_gazette;
    let gazette = force_end_rampage(&state, gid, post_gazette)
        .await
        .map_err(|e| map_goose_error("force_end_rampage", e))?;
    state.invalidate_goose_active_rampage(gid);

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let detail = format!(
        "Force-ended Goose '{}' (rampage #{}, post_gazette={post_gazette})",
        gazette.rampage.goose_name, gazette.rampage.id
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "goose_force_end",
        None,
        gazette
            .rampage
            .channel_id
            .and_then(from_db_id)
            .map(|n| n.get()),
        staff_uid,
        &detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Community,
            "community.goose_force_ended",
            &detail,
        )
        .target(
            AuditTargetType::Rampage,
            gazette.rampage.id.to_string(),
            &gazette.rampage.goose_name,
        )
        .details(serde_json::json!({
            "rampage_id": gazette.rampage.id,
            "goose_name": gazette.rampage.goose_name,
            "post_gazette": post_gazette,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        rampage_id = gazette.rampage.id,
        by = %staff.username,
        "Force-ended Goose rampage via dashboard"
    );

    Ok(Json(ForceEndResponse { gazette }))
}

/// `GET /api/goose/history` — Paginated guild rampage history.
pub async fn list_goose_history_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<GoosePaginationQuery>,
) -> Result<Json<GooseHistoryResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);

    let (rows, total) = db::goose::list_rampage_history(&state.pool, gid, limit, offset)
        .await
        .map_err(|e| map_goose_error("list_rampage_history", e))?;

    let mut user_ids = HashSet::new();
    for r in &rows {
        collect_rampage_user_ids(r, &mut user_ids);
    }
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;
    let now = Utc::now();

    Ok(Json(GooseHistoryResponse {
        rampages: rows
            .into_iter()
            .map(|r| map_rampage_dto(r, &entities, now))
            .collect(),
        total,
        limit,
        offset,
    }))
}

/// `GET /api/goose/history/{rampage_id}` — Single rampage detail + paginated actions.
pub async fn get_goose_rampage_detail_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(rampage_id): AxumPath<i64>,
    Query(query): Query<GoosePaginationQuery>,
) -> Result<Json<GooseRampageDetailResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);

    let Some(rampage) = db::goose::get_rampage(&state.pool, gid, rampage_id)
        .await
        .map_err(|e| map_goose_error("get_rampage", e))?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("Goose rampage #{rampage_id} not found."),
        ));
    };

    let (actions, total_actions) =
        db::goose::list_rampage_actions(&state.pool, gid, rampage_id, limit, offset)
            .await
            .map_err(|e| map_goose_error("list_rampage_actions", e))?;

    let mut user_ids = HashSet::new();
    collect_rampage_user_ids(&rampage, &mut user_ids);
    for a in &actions {
        collect_action_user_ids(a, &mut user_ids);
    }
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;
    let now = Utc::now();

    Ok(Json(GooseRampageDetailResponse {
        rampage: map_rampage_dto(rampage, &entities, now),
        actions: actions
            .into_iter()
            .map(|a| map_action_dto(a, &entities))
            .collect(),
        total_actions,
        limit,
        offset,
    }))
}

/// `GET /api/goose/arsenal/{user_id}` — Inspect a member's 72h Goose Ammo stash + lifetime stats.
pub async fn get_goose_member_arsenal_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<GooseMemberArsenalResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}")))?
        .get();

    let now = Utc::now();
    let stats = db::goose::compute_player_stats(&state.pool, gid, uid)
        .await
        .map_err(|e| map_goose_error("compute_player_stats", e))?;
    let items = db::goose::list_player_arsenal(&state.pool, gid, uid, now)
        .await
        .map_err(|e| map_goose_error("list_player_arsenal", e))?;

    let mut user_ids = HashSet::new();
    user_ids.insert(uid);
    let entities = resolve_guild_entities(&state, gid, &user_ids, &HashSet::new()).await;

    Ok(Json(GooseMemberArsenalResponse {
        user_id: uid.to_string(),
        display_name: entities.user_name(uid as i64),
        avatar_url: entities.user_avatar(uid as i64),
        stats,
        items: items.into_iter().map(|i| map_arsenal_dto(i, now)).collect(),
    }))
}
