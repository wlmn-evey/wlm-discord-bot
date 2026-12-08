use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, UserId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, StaffAuth};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::db::xp_ledger::{
    GuildResetExecution, GuildResetPreview, MemberDailyXpUsage, UpdateXpSettingsInput, XpError,
    XpLeaderboardWindow, XpRoleMultiplierRow, XpSettingsRow, XpSource,
    effective_multiplier_for_roles,
};
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

use super::entities::resolve_guild_entities;
use super::flags::format_staff_actor;
use super::{internal_db_error, validate_snowflake_vec};

#[derive(Debug, Serialize)]
pub struct XpRoleMultiplierDto {
    pub role_id: String,
    pub role_name: String,
    pub role_color: Option<String>,
    pub multiplier: f64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct XpSettingsResponse {
    pub settings: XpSettingsRow,
    pub excluded_role_ids: Vec<String>,
    pub multipliers: Vec<XpRoleMultiplierDto>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateXpSettingsRequest {
    pub message_xp_enabled: bool,
    pub message_xp_min: i64,
    pub message_xp_max: i64,
    pub message_cooldown_seconds: i64,
    pub message_min_length: i64,
    pub message_daily_cap: i64,
    pub voice_xp_enabled: bool,
    pub voice_xp_per_interval: i64,
    pub voice_interval_minutes: i64,
    pub voice_daily_cap: i64,
    pub voice_min_channel_members: i64,
    pub reaction_xp_enabled: bool,
    pub reaction_xp_min: i64,
    pub reaction_xp_max: i64,
    pub reaction_cooldown_seconds: i64,
    pub reaction_daily_cap: i64,
    pub admin_daily_award_cap: i64,
    #[serde(default)]
    pub excluded_role_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertRoleMultiplierRequest {
    pub multiplier: f64,
}

#[derive(Debug, Serialize)]
pub struct DeleteRoleMultiplierResponse {
    pub deleted: bool,
    pub role_id: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct XpLedgerQuery {
    pub user_id: Option<String>,
    pub source: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct XpLedgerEntryDto {
    pub id: i64,
    pub user_id: String,
    pub user_name: String,
    pub user_avatar_url: Option<String>,
    pub amount: i64,
    pub source: String,
    pub reason: String,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub idempotency_key: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct XpLedgerListResponse {
    pub entries: Vec<XpLedgerEntryDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct MemberXpQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct MemberXpDetailResponse {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub xp: i64,
    pub level: i64,
    pub xp_into_level: i64,
    pub xp_for_next_level: i64,
    pub rank: Option<i64>,
    pub rank_7d: Option<i64>,
    pub period_xp_7d: i64,
    pub rank_30d: Option<i64>,
    pub period_xp_30d: i64,
    pub active_multiplier: f64,
    pub daily_usage: MemberDailyXpUsage,
    pub ledger: Vec<XpLedgerEntryDto>,
    pub total_ledger_entries: i64,
}

#[derive(Debug, Deserialize)]
pub struct ExecuteGuildResetRequest {
    pub confirmation_token: String,
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ExportXpCsvQuery {
    pub window: Option<String>,
}

fn map_xp_error(context: &str, err: XpError) -> ApiError {
    match err {
        XpError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        XpError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        XpError::DailyCapExceeded { .. } => ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            err.to_string(),
        ),
        XpError::Database(msg) => internal_db_error(context, msg),
    }
}

async fn role_meta_lookup(
    state: &AppState,
    guild_id: u64,
) -> HashMap<u64, (String, Option<String>)> {
    let mut map = HashMap::new();
    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
    {
        for role in guild.roles.iter() {
            let color = if role.colour.0 == 0 {
                None
            } else {
                Some(format!("#{:06x}", role.colour.0))
            };
            map.insert(role.id.get(), (role.name.to_string(), color));
        }
    }
    map
}

fn enrich_multipliers(
    rows: Vec<XpRoleMultiplierRow>,
    role_meta: &HashMap<u64, (String, Option<String>)>,
) -> Vec<XpRoleMultiplierDto> {
    rows.into_iter()
        .map(|row| {
            let rid = row.role_id as u64;
            let (role_name, role_color) = role_meta
                .get(&rid)
                .cloned()
                .unwrap_or_else(|| (format!("Role {rid}"), None));
            XpRoleMultiplierDto {
                role_id: rid.to_string(),
                role_name,
                role_color,
                multiplier: row.multiplier,
                created_at: row.created_at,
                updated_at: row.updated_at,
            }
        })
        .collect()
}

fn parse_excluded_role_strings(settings: &XpSettingsRow) -> Vec<String> {
    let mut roles: Vec<String> = settings
        .excluded_roles()
        .into_iter()
        .map(|id| id.to_string())
        .collect();
    roles.sort();
    roles
}

async fn enrich_ledger_rows(
    state: &AppState,
    guild_id: u64,
    rows: Vec<db::xp_ledger::XpLedgerRow>,
) -> Vec<XpLedgerEntryDto> {
    let needed_ids: HashSet<u64> = rows
        .iter()
        .flat_map(|r| {
            let uid = (r.user_id > 0).then_some(r.user_id as u64);
            let aid = r.actor_id.filter(|&id| id > 0).map(|id| id as u64);
            [uid, aid]
        })
        .flatten()
        .collect();
    let entities = resolve_guild_entities(state, guild_id, &needed_ids, &HashSet::new()).await;

    rows.into_iter()
        .map(|row| {
            let actor_id_str = row.actor_id.filter(|&id| id > 0).map(|id| id.to_string());
            let actor_name = row
                .actor_id
                .filter(|&id| id > 0)
                .map(|id| entities.user_name(id));
            XpLedgerEntryDto {
                id: row.id,
                user_id: row.user_id.to_string(),
                user_name: entities.user_name(row.user_id),
                user_avatar_url: entities.user_avatar(row.user_id),
                amount: row.amount,
                source: row.source,
                reason: row.reason,
                actor_id: actor_id_str,
                actor_name,
                idempotency_key: row.idempotency_key,
                created_at: row.created_at,
            }
        })
        .collect()
}

/// Admin: fetch guild XP engine settings and configured per-role XP multipliers.
pub async fn get_xp_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<XpSettingsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let settings = db::xp_ledger::get_xp_settings(&state.pool, gid)
        .await
        .map_err(|err| map_xp_error("get_xp_settings", err))?;
    let mult_rows = db::xp_ledger::list_role_multipliers(&state.pool, gid)
        .await
        .map_err(|err| map_xp_error("list_role_multipliers", err))?;
    let role_meta = role_meta_lookup(&state, gid).await;
    let excluded_role_ids = parse_excluded_role_strings(&settings);

    Ok(Json(XpSettingsResponse {
        settings,
        excluded_role_ids,
        multipliers: enrich_multipliers(mult_rows, &role_meta),
    }))
}

/// Admin: update guild XP engine settings (Message/Voice/Reaction XP, daily caps, excluded roles).
pub async fn update_xp_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateXpSettingsRequest>,
) -> Result<Json<XpSettingsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let clean_excluded_roles =
        validate_snowflake_vec(&payload.excluded_role_ids, "excluded_role_ids")?;
    let prev_excluded: HashSet<u64> = db::xp_ledger::get_xp_settings(&state.pool, gid)
        .await
        .map(|s| s.excluded_roles())
        .unwrap_or_default();
    for raw_id in &clean_excluded_roles {
        if let Ok(rid) = raw_id.parse::<u64>() {
            if rid == gid {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "XP excluded roles cannot include the @everyone role.",
                ));
            }
            if !prev_excluded.contains(&rid) {
                super::config::validate_guild_role_strict(&state, gid, rid, "XP excluded role")
                    .await?;
            }
        }
    }

    let input = UpdateXpSettingsInput {
        message_xp_enabled: payload.message_xp_enabled,
        message_xp_min: payload.message_xp_min,
        message_xp_max: payload.message_xp_max,
        message_cooldown_seconds: payload.message_cooldown_seconds,
        message_min_length: payload.message_min_length,
        message_daily_cap: payload.message_daily_cap,
        voice_xp_enabled: payload.voice_xp_enabled,
        voice_xp_per_interval: payload.voice_xp_per_interval,
        voice_interval_minutes: payload.voice_interval_minutes,
        voice_daily_cap: payload.voice_daily_cap,
        voice_min_channel_members: payload.voice_min_channel_members,
        reaction_xp_enabled: payload.reaction_xp_enabled,
        reaction_xp_min: payload.reaction_xp_min,
        reaction_xp_max: payload.reaction_xp_max,
        reaction_cooldown_seconds: payload.reaction_cooldown_seconds,
        reaction_daily_cap: payload.reaction_daily_cap,
        admin_daily_award_cap: payload.admin_daily_award_cap,
        excluded_role_ids: clean_excluded_roles,
    };

    let settings = db::xp_ledger::upsert_xp_settings(&state.pool, gid, &input)
        .await
        .map_err(|err| map_xp_error("upsert_xp_settings", err))?;
    state.invalidate_xp_settings(gid);

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "config_updated",
        None,
        None,
        staff_uid,
        &format!(
            "Updated XP engine settings via dashboard (msg={}, voice={}, react={}, admin_cap={})",
            settings.message_xp_enabled,
            settings.voice_xp_enabled,
            settings.reaction_xp_enabled,
            settings.admin_daily_award_cap
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Xp,
            "xp.settings_updated",
            "Updated XP engine settings",
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            gid,
            "XP Settings",
        )
        .details(serde_json::json!({
            "message_xp_enabled": settings.message_xp_enabled,
            "voice_xp_enabled": settings.voice_xp_enabled,
            "reaction_xp_enabled": settings.reaction_xp_enabled,
            "admin_daily_award_cap": settings.admin_daily_award_cap,
        })),
    )
    .await;

    let mult_rows = db::xp_ledger::list_role_multipliers(&state.pool, gid)
        .await
        .map_err(|err| map_xp_error("list_role_multipliers", err))?;
    let role_meta = role_meta_lookup(&state, gid).await;
    let excluded_role_ids = parse_excluded_role_strings(&settings);

    info!(by = %staff.username, "Updated guild XP engine settings via dashboard");

    Ok(Json(XpSettingsResponse {
        settings,
        excluded_role_ids,
        multipliers: enrich_multipliers(mult_rows, &role_meta),
    }))
}

/// Admin: upsert a role XP multiplier (`0.1` to `10.0`; highest matching role wins).
pub async fn upsert_xp_multiplier_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(role_id_str): AxumPath<String>,
    Json(payload): Json<UpsertRoleMultiplierRequest>,
) -> Result<Json<XpRoleMultiplierDto>, ApiError> {
    let gid = staff.require_guild_id()?;
    let role_nz = parse_snowflake(&role_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid role ID: {msg}")))?;
    if role_nz.get() == gid {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Cannot set an XP multiplier on the @everyone role.",
        ));
    }
    super::config::validate_guild_role_strict(&state, gid, role_nz.get(), "XP multiplier role")
        .await?;

    let saved =
        db::xp_ledger::upsert_role_multiplier(&state.pool, gid, role_nz.get(), payload.multiplier)
            .await
            .map_err(|err| map_xp_error("upsert_role_multiplier", err))?;
    state.invalidate_xp_role_multipliers(gid);

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "config_updated",
        None,
        None,
        staff_uid,
        &format!(
            "Set XP role multiplier for role {} to {:.2}x (Dashboard)",
            role_nz.get(),
            saved.multiplier
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Xp,
            "xp.multiplier_upserted",
            format!(
                "Set XP multiplier for role {} to {:.2}x",
                role_nz.get(),
                saved.multiplier
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Role,
            role_nz.get(),
            format!("Role {}", role_nz.get()),
        )
        .details(serde_json::json!({ "multiplier": saved.multiplier })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new(
            "⚡ Role XP Multiplier Updated (Dashboard)",
            Color::from_rgb(99, 102, 241),
        )
        .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
        .field("Role", format!("<@&{}>", role_nz.get()))
        .field("Multiplier", format!("**{:.2}×**", saved.multiplier));
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    let role_meta = role_meta_lookup(&state, gid).await;
    let dto = enrich_multipliers(vec![saved], &role_meta)
        .into_iter()
        .next()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to build XP role multiplier response.",
            )
        })?;

    Ok(Json(dto))
}

/// Admin: delete a role XP multiplier.
pub async fn delete_xp_multiplier_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(role_id_str): AxumPath<String>,
) -> Result<Json<DeleteRoleMultiplierResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let role_nz = parse_snowflake(&role_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid role ID: {msg}")))?;

    let deleted = db::xp_ledger::delete_role_multiplier(&state.pool, gid, role_nz.get())
        .await
        .map_err(|err| map_xp_error("delete_role_multiplier", err))?;

    if deleted {
        state.invalidate_xp_role_multipliers(gid);
        let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "config_updated",
            None,
            None,
            staff_uid,
            &format!(
                "Removed XP role multiplier for role {} (Dashboard)",
                role_nz.get()
            ),
        )
        .await;
        db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &staff,
                gid,
                db::admin_audit::AuditCategory::Xp,
                "xp.multiplier_deleted",
                format!("Removed XP multiplier for role {}", role_nz.get()),
            )
            .target(
                db::admin_audit::AuditTargetType::Role,
                role_nz.get(),
                format!("Role {}", role_nz.get()),
            ),
        )
        .await;
        if let Some(handle) = state.discord_handle().await {
            let card = ModLogCard::new(
                "⚡ Role XP Multiplier Removed (Dashboard)",
                Color::from_rgb(99, 102, 241),
            )
            .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
            .field("Role", format!("<@&{}>", role_nz.get()));
            send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
        }
    }

    Ok(Json(DeleteRoleMultiplierResponse {
        deleted,
        role_id: role_nz.get().to_string(),
    }))
}

/// Staff: query the paginated immutable guild XP ledger with optional user & source filters.
pub async fn list_xp_ledger_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<XpLedgerQuery>,
) -> Result<Json<XpLedgerListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let user_filter = match query
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            parse_snowflake(raw)
                .map_err(|msg| {
                    ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}"))
                })?
                .get(),
        ),
        None => None,
    };

    let source_filter = match query
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        Some(raw) => Some(XpSource::from_raw(raw).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "source must be one of: message, voice, reaction, admin_award, system, reset, user_reset.",
            )
        })?),
        None => None,
    };

    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);

    let (rows, total) =
        db::xp_ledger::list_xp_ledger(&state.pool, gid, user_filter, source_filter, limit, offset)
            .await
            .map_err(|err| map_xp_error("list_xp_ledger", err))?;

    let entries = enrich_ledger_rows(&state, gid, rows).await;
    Ok(Json(XpLedgerListResponse {
        entries,
        total,
        limit,
        offset,
    }))
}

/// Staff: inspect a single member's XP profile, active role multiplier, UTC daily caps, and ledger.
pub async fn get_member_xp_detail_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Query(query): Query<MemberXpQuery>,
) -> Result<Json<MemberXpDetailResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;

    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);
    let now = Utc::now();

    let user_row = db::levels::get_user(&state.pool, uid_nz.get(), gid)
        .await
        .map_err(|err| internal_db_error("get_user", err))?;
    let xp = user_row.as_ref().map(|u| u.xp).unwrap_or(0);
    let (level, xp_into_level, xp_for_next_level) = db::levels::level_progress(xp);

    let rank = db::xp_ledger::get_user_rank_window(
        &state.pool,
        uid_nz.get(),
        gid,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .map_err(|err| map_xp_error("get_user_rank_all_time", err))?
    .map(|(r, _)| r);

    let r7 = db::xp_ledger::get_user_rank_window(
        &state.pool,
        uid_nz.get(),
        gid,
        XpLeaderboardWindow::Days7,
        now,
    )
    .await
    .map_err(|err| map_xp_error("get_user_rank_7d", err))?;

    let r30 = db::xp_ledger::get_user_rank_window(
        &state.pool,
        uid_nz.get(),
        gid,
        XpLeaderboardWindow::Days30,
        now,
    )
    .await
    .map_err(|err| map_xp_error("get_user_rank_30d", err))?;

    let daily_usage = db::xp_ledger::get_member_daily_xp_usage(&state.pool, gid, uid_nz.get(), now)
        .await
        .map_err(|err| map_xp_error("get_member_daily_xp_usage", err))?;

    let multipliers = db::xp_ledger::list_role_multipliers(&state.pool, gid)
        .await
        .map_err(|err| map_xp_error("list_role_multipliers", err))?;
    let member_role_ids: Vec<u64> = if let Some(handle) = state.discord_handle().await {
        handle
            .cache
            .guild(GuildId::new(gid))
            .and_then(|g| {
                g.members
                    .get(&UserId::new(uid_nz.get()))
                    .map(|m| m.roles.iter().map(|r| r.get()).collect())
            })
            .unwrap_or_default()
    } else {
        vec![]
    };
    let active_multiplier = effective_multiplier_for_roles(&multipliers, &member_role_ids);

    let (ledger_rows, total_ledger_entries) =
        db::xp_ledger::list_xp_ledger(&state.pool, gid, Some(uid_nz.get()), None, limit, offset)
            .await
            .map_err(|err| map_xp_error("list_member_xp_ledger", err))?;

    let ledger = enrich_ledger_rows(&state, gid, ledger_rows).await;
    let mut ids = HashSet::new();
    ids.insert(uid_nz.get());
    let entities = resolve_guild_entities(&state, gid, &ids, &HashSet::new()).await;

    Ok(Json(MemberXpDetailResponse {
        user_id: uid_nz.get().to_string(),
        display_name: entities.user_name(uid_nz.get() as i64),
        avatar_url: entities.user_avatar(uid_nz.get() as i64),
        xp,
        level,
        xp_into_level,
        xp_for_next_level,
        rank,
        rank_7d: r7.map(|(r, _)| r),
        period_xp_7d: r7.map(|(_, x)| x).unwrap_or(0),
        rank_30d: r30.map(|(r, _)| r),
        period_xp_30d: r30.map(|(_, x)| x).unwrap_or(0),
        active_multiplier,
        daily_usage,
        ledger,
        total_ledger_entries,
    }))
}

/// Admin: Step 1 of two-step guild-wide XP reset — preview affected users and issue 10m confirmation token.
pub async fn preview_guild_xp_reset_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<GuildResetPreview>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let preview =
        db::xp_ledger::create_guild_reset_preview(&state.pool, gid, staff_uid, Utc::now())
            .await
            .map_err(|err| map_xp_error("create_guild_reset_preview", err))?;

    Ok(Json(preview))
}

/// Admin: Step 2 of two-step guild-wide XP reset — consume token, append negative compensating ledger rows, and reset guild XP.
pub async fn execute_guild_xp_reset_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ExecuteGuildResetRequest>,
) -> Result<Json<GuildResetExecution>, ApiError> {
    let gid = staff.require_guild_id()?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let safe_reason = normalize_reason(payload.reason.as_deref().unwrap_or(""), 200);

    let result = db::xp_ledger::execute_guild_reset(
        &state.pool,
        gid,
        staff_uid,
        &payload.confirmation_token,
        &safe_reason,
        Utc::now(),
    )
    .await
    .map_err(|err| map_xp_error("execute_guild_reset", err))?;

    let detail = format!(
        "Guild-wide XP reset via dashboard: {} members reset, {} total XP cleared | {}",
        result.users_reset, result.total_xp_cleared, safe_reason
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "xp_guild_reset",
        None,
        None,
        staff_uid,
        &detail,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Xp,
            "xp.guild_reset_executed",
            format!(
                "Executed guild-wide XP reset ({} members, {} XP cleared)",
                result.users_reset, result.total_xp_cleared
            ),
        )
        .target(db::admin_audit::AuditTargetType::Guild, gid, "Guild XP")
        .details(serde_json::json!({
            "users_reset": result.users_reset,
            "total_xp_cleared": result.total_xp_cleared,
            "reason": safe_reason,
        })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new(
            "⚠️ Guild-Wide XP Reset (Dashboard)",
            Color::from_rgb(239, 68, 68),
        )
        .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
        .field("Members Reset", result.users_reset.to_string())
        .field("Total XP Cleared", result.total_xp_cleared.to_string())
        .block("Reason", &safe_reason);
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    info!(
        users_reset = result.users_reset,
        total_xp_cleared = result.total_xp_cleared,
        by = %staff.username,
        "Executed two-step guild-wide XP reset via dashboard"
    );

    Ok(Json(result))
}

/// Staff: export ranked server XP leaderboard as CSV with spreadsheet formula neutralization.
pub async fn export_xp_leaderboard_csv_api(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<ExportXpCsvQuery>,
) -> Result<Response, ApiError> {
    let gid = staff.require_guild_id()?;
    let window = XpLeaderboardWindow::from_raw(query.window.as_deref());
    let now = Utc::now();

    const XP_CSV_MAX_ROWS: i64 = 500;
    let mut rows = db::xp_ledger::get_leaderboard_window(
        &state.pool,
        gid,
        window,
        XP_CSV_MAX_ROWS + 1,
        0,
        now,
    )
    .await
    .map_err(|err| map_xp_error("export_xp_csv", err))?;
    let truncated = rows.len() > XP_CSV_MAX_ROWS as usize;
    if truncated {
        rows.truncate(XP_CSV_MAX_ROWS as usize);
    }

    let needed_ids: HashSet<u64> = rows
        .iter()
        .filter(|r| r.user_id > 0)
        .map(|r| r.user_id as u64)
        .collect();
    let entities = resolve_guild_entities(&state, gid, &needed_ids, &HashSet::new()).await;

    // Prepend UTF-8 BOM so Excel/Sheets reliably decode non-ASCII display names.
    let mut csv =
        String::from("\u{FEFF}rank,user_id,display_name,level,total_xp,period_xp,window\r\n");
    for (idx, row) in rows.iter().enumerate() {
        let rank = idx + 1;
        let line = [
            escape_csv_cell(&rank.to_string()),
            // Quote-prefix protects 19-digit Discord snowflakes from Excel float rounding.
            escape_csv_cell(&format!("'{}", row.user_id)),
            escape_csv_cell(&entities.user_name(row.user_id)),
            escape_csv_cell(&row.level.to_string()),
            escape_csv_cell(&row.total_xp.to_string()),
            escape_csv_cell(&row.period_xp.to_string()),
            escape_csv_cell(window.as_str()),
        ];
        csv.push_str(&line.join(","));
        csv.push_str("\r\n");
    }

    let filename = format!("wlm-xp-leaderboard-{}.csv", window.as_str());
    let mut resp = (StatusCode::OK, csv).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-wlm-truncated"),
        HeaderValue::from_static(if truncated { "true" } else { "false" }),
    );
    if let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    Ok(resp)
}

fn escape_csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '\t' | '\r' | '\n'));
    let starts_formula = raw
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '|'));
    let guarded = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = guarded.replace('"', "\"\"");
    format!("\"{escaped}\"")
}
