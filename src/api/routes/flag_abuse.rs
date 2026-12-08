use std::collections::HashSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, UserId};

use super::entities::resolve_guild_entities;
use super::flags::format_staff_actor;
use super::{internal_db_error, parse_optional_snowflake};
use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth};
use crate::bot::flag_abuse::{
    format_expiry_discord_timestamp, lift_restriction_button, post_flag_abuse_staff_card,
    send_restriction_imposed_dm_v2, send_restriction_restored_dm_v2, source_display_label,
};
use crate::bot::moderation::{
    ModLogCard, check_member_hierarchy_in_guild_with_bot, member_is_staff_moderator,
    send_mod_log_v2,
};
use crate::db;
use crate::db::flag_abuse::{
    self, EVENT_CHANNEL_VELOCITY, FlagAbuseError, FlagAbuseEventRow, FlagRestrictionRow,
    NewFlagRestriction, SOURCE_MANUAL, SafetyFlagSettings, SafetyFlagSettingsInput,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

fn map_flag_abuse_error(err: FlagAbuseError) -> ApiError {
    match err {
        FlagAbuseError::Validation(msg) => {
            ApiError::with_code(StatusCode::BAD_REQUEST, "validation", msg)
        }
        FlagAbuseError::NotFound(msg) => {
            ApiError::with_code(StatusCode::NOT_FOUND, "not_found", msg)
        }
        FlagAbuseError::Conflict(msg) => {
            ApiError::with_code(StatusCode::CONFLICT, "already_restricted", msg)
        }
        FlagAbuseError::Database(msg) => internal_db_error("flag_abuse", msg),
    }
}

pub type SafetyFlagSettingsDto = SafetyFlagSettings;

#[derive(Debug, Deserialize, Default)]
pub struct FlagRestrictionsQuery {
    pub status: Option<String>,
    pub user_id: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct FlagRestrictionDto {
    pub id: i64,
    pub guild_id: String,
    pub user_id: String,
    pub user_name: String,
    pub user_avatar_url: Option<String>,
    pub source: String,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub trigger_summary: Option<String>,
    pub case_id: Option<i64>,
    pub expires_at: String,
    pub is_active: bool,
    pub lifted_at: Option<String>,
    pub lifted_by: Option<String>,
    pub lifted_by_name: Option<String>,
    pub lifted_reason: Option<String>,
    pub restore_notified: bool,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct FlagRestrictionsListResponse {
    pub active_count: i64,
    pub total_count: i64,
    pub limit: i64,
    pub offset: i64,
    pub restrictions: Vec<FlagRestrictionDto>,
}

#[derive(Debug, Deserialize)]
pub struct CreateFlagRestrictionRequest {
    pub user_id: String,
    pub duration_hours: Option<i64>,
    pub reason: String,
    pub dm_user: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct CreateFlagRestrictionResponse {
    pub restriction: FlagRestrictionDto,
    pub dm_sent: bool,
    pub active_count: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct LiftFlagRestrictionRequest {
    pub reason: Option<String>,
    pub dm_user: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct LiftFlagRestrictionResponse {
    pub lifted: bool,
    pub restriction: FlagRestrictionDto,
    pub dm_sent: bool,
    pub active_count: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct FlagAbuseEventsQuery {
    pub event_type: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct FlagAbuseEventDto {
    pub id: i64,
    pub guild_id: String,
    pub event_type: String,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub user_avatar_url: Option<String>,
    pub trigger_flag_id: Option<i64>,
    pub window_count: i64,
    pub distinct_count: i64,
    pub threshold: i64,
    pub summary: String,
    pub auto_restricted: bool,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct FlagAbuseEventsListResponse {
    pub total_count: i64,
    pub limit: i64,
    pub offset: i64,
    pub events: Vec<FlagAbuseEventDto>,
}

async fn enrich_restrictions(
    state: &AppState,
    guild_id: u64,
    rows: Vec<FlagRestrictionRow>,
) -> Vec<FlagRestrictionDto> {
    let mut user_ids = HashSet::new();
    for r in &rows {
        if let Some(uid) = from_db_id(r.user_id) {
            user_ids.insert(uid.get());
        }
        if let Some(mid) = from_db_id(r.moderator_id) {
            user_ids.insert(mid.get());
        }
        if let Some(lid) = r.lifted_by.and_then(from_db_id) {
            user_ids.insert(lid.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &HashSet::new()).await;
    let now = Utc::now();

    rows.into_iter()
        .map(|r| {
            let is_active = r.is_currently_active(now);
            let moderator_name = if r.moderator_id == 0 {
                if r.source == SOURCE_MANUAL {
                    "Former Staff".to_string()
                } else {
                    "Automatic Policy".to_string()
                }
            } else {
                entities.user_name(r.moderator_id)
            };
            let lifted_by_name = r.lifted_by.map(|lid| {
                if lid == 0 {
                    "Automatic Expiry".to_string()
                } else {
                    entities.user_name(lid)
                }
            });
            FlagRestrictionDto {
                id: r.id,
                guild_id: r.guild_id.to_string(),
                user_name: entities.user_name(r.user_id),
                user_avatar_url: entities.user_avatar(r.user_id),
                user_id: r.user_id.to_string(),
                source: r.source,
                moderator_id: r.moderator_id.to_string(),
                moderator_name,
                reason: r.reason,
                trigger_summary: r.trigger_summary,
                case_id: r.case_id,
                expires_at: r.expires_at,
                is_active,
                lifted_at: r.lifted_at,
                lifted_by: r.lifted_by.map(|v| v.to_string()),
                lifted_by_name,
                lifted_reason: r.lifted_reason,
                restore_notified: r.restore_notified,
                created_at: r.created_at,
            }
        })
        .collect()
}

async fn enrich_abuse_events(
    state: &AppState,
    guild_id: u64,
    rows: Vec<FlagAbuseEventRow>,
) -> Vec<FlagAbuseEventDto> {
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for r in &rows {
        if r.event_type != EVENT_CHANNEL_VELOCITY
            && let Some(uid) = r.user_id.and_then(from_db_id)
        {
            user_ids.insert(uid.get());
        }
        if let Some(cid) = r.channel_id.and_then(from_db_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &channel_ids).await;

    rows.into_iter()
        .map(|r| {
            let safe_uid = if r.event_type == EVENT_CHANNEL_VELOCITY {
                None
            } else {
                r.user_id
            };
            FlagAbuseEventDto {
                id: r.id,
                guild_id: r.guild_id.to_string(),
                event_type: r.event_type,
                channel_name: r.channel_id.map(|cid| entities.channel_name(cid)),
                channel_id: r.channel_id.map(|cid| cid.to_string()),
                user_name: safe_uid.map(|uid| entities.user_name(uid)),
                user_avatar_url: safe_uid.and_then(|uid| entities.user_avatar(uid)),
                user_id: safe_uid.map(|uid| uid.to_string()),
                trigger_flag_id: r.trigger_flag_id,
                window_count: r.window_count,
                distinct_count: r.distinct_count,
                threshold: r.threshold,
                summary: r.summary,
                auto_restricted: r.auto_restricted,
                created_at: r.created_at,
            }
        })
        .collect()
}

pub async fn get_flag_abuse_settings(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<SafetyFlagSettingsDto>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = flag_abuse::get_settings(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    Ok(Json(settings))
}

pub async fn update_flag_abuse_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<SafetyFlagSettingsInput>,
) -> Result<Json<SafetyFlagSettingsDto>, ApiError> {
    let gid = staff.require_guild_id()?;
    let updated = flag_abuse::upsert_settings(&state.pool, gid, &payload)
        .await
        .map_err(map_flag_abuse_error)?;

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Config,
            "config.flag_abuse_settings_updated",
            "Updated safety flag abuse controls settings",
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            gid,
            "Safety Flag Abuse Settings",
        )
        .details(serde_json::json!({
            "daily_flag_cap": updated.daily_flag_cap,
            "velocity_escalation_enabled": updated.velocity_escalation_enabled,
            "repeat_pattern_enabled": updated.repeat_pattern_enabled,
            "auto_restrict_enabled": updated.auto_restrict_enabled,
            "auto_restrict_duration_hours": updated.auto_restrict_duration_hours,
            "default_manual_restriction_hours": updated.default_manual_restriction_hours,
            "dm_on_restriction_change": updated.dm_on_restriction_change,
        })),
    )
    .await;

    Ok(Json(updated))
}

pub async fn list_flag_restrictions(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagRestrictionsQuery>,
) -> Result<Json<FlagRestrictionsListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let user_id = parse_optional_snowflake(query.user_id.as_deref(), "user_id")?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let active_count = flag_abuse::count_active_restrictions(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    let (rows, total_count) = flag_abuse::list_restrictions(
        &state.pool,
        gid,
        query.status.as_deref(),
        user_id,
        limit,
        offset,
    )
    .await
    .map_err(map_flag_abuse_error)?;
    let restrictions = enrich_restrictions(&state, gid, rows).await;

    Ok(Json(FlagRestrictionsListResponse {
        active_count,
        total_count,
        limit,
        offset,
        restrictions,
    }))
}

pub async fn create_flag_restriction(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateFlagRestrictionRequest>,
) -> Result<(StatusCode, Json<CreateFlagRestrictionResponse>), ApiError> {
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&payload.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}")))?
        .get();
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    if staff_uid > 0 && staff_uid == uid {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "self_restriction_forbidden",
            "You cannot restrict your own safety flag access.",
        ));
    }
    if state.config.bot_owner_ids.contains(&uid) {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "staff_target_forbidden",
            "Staff moderators, administrators, and bot owners are exempt from safety flag restrictions.",
        ));
    }

    let handle = state.discord_handle().await;
    if handle.is_none() && state.config.discord_bot_token.is_some() {
        return Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot_offline",
            "Discord bot is temporarily disconnected; member status and role hierarchy cannot be verified right now.",
        ));
    }

    let mut target_label = format!("User {uid}");

    if let Some(ref handle) = handle
        && staff_uid > 0
    {
        let guild_id = GuildId::new(gid);
        let target_user_id = UserId::new(uid);
        let bot_id = handle.cache.current_user().id;
        if uid == bot_id.get() {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "bot_target_forbidden",
                "You cannot restrict this bot.",
            ));
        }

        let resolved_member = match guild_id.member(&handle.http, target_user_id).await {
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
                    "Could not verify target member role hierarchy with Discord; please try again.",
                ));
            }
        };

        if let Some(target_member) = resolved_member {
            target_label = target_member.display_name().to_string();
            if target_member.user.bot() {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "bot_target_forbidden",
                    "Bots cannot be placed on a safety flag restriction.",
                ));
            }
            let gcfg = state.guild_config(gid).await;
            if member_is_staff_moderator(&handle.cache, guild_id, &target_member, &state, &gcfg) {
                return Err(ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "staff_target_forbidden",
                    "Staff moderators and administrators are exempt from safety flag restrictions.",
                ));
            }
            let hierarchy_check = handle.cache.guild(guild_id).map(|guild| {
                check_member_hierarchy_in_guild_with_bot(
                    &guild,
                    bot_id,
                    UserId::new(staff_uid),
                    &target_member,
                    &state.config.bot_owner_ids,
                )
            });
            match hierarchy_check {
                Some(Ok(())) => {}
                Some(Err(msg)) => {
                    return Err(ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", msg));
                }
                None => {
                    return Err(ApiError::with_code(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "cache_unavailable",
                        "Server role hierarchy cache is temporarily unavailable.",
                    ));
                }
            }
        }
    }

    let settings = flag_abuse::get_settings(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    let duration_hours = payload
        .duration_hours
        .unwrap_or(settings.default_manual_restriction_hours);
    let dm_user = payload.dm_user.unwrap_or(settings.dm_on_restriction_change);

    let mut created = flag_abuse::create_restriction(
        &state.pool,
        &NewFlagRestriction {
            guild_id: gid,
            user_id: uid,
            source: SOURCE_MANUAL,
            moderator_id: staff_uid,
            reason: &payload.reason,
            trigger_summary: None,
            case_id: None,
            duration_hours,
        },
    )
    .await
    .map_err(map_flag_abuse_error)?;

    if let Ok(case_id) = db::moderation::record_case(
        &state.pool,
        gid,
        "flag_restricted",
        Some(uid),
        None,
        staff_uid,
        &format!(
            "Manual flag restriction ({duration_hours}h) via dashboard: {}",
            created.reason
        ),
        "conduct",
        0,
        Some(duration_hours * 60),
    )
    .await
    {
        let _ = flag_abuse::set_restriction_case_id(&state.pool, gid, created.id, case_id).await;
        created.case_id = Some(case_id);
    }

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.flag_restriction_imposed",
            format!("Imposed {duration_hours}h safety flag restriction on {target_label}"),
        )
        .target_member(uid, &target_label)
        .details(serde_json::json!({
            "restriction_id": created.id,
            "case_id": created.case_id,
            "duration_hours": duration_hours,
            "automatic": false,
            "source": SOURCE_MANUAL,
        })),
    )
    .await;

    let mut dm_sent = false;
    if let Some(ref handle) = handle {
        let guild_id = GuildId::new(gid);
        let guild_name = handle
            .cache
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        if dm_user {
            dm_sent = send_restriction_imposed_dm_v2(
                &handle.http,
                UserId::new(uid),
                &guild_name,
                &created,
            )
            .await;
        }
        let dm_status = if !dm_user {
            "Skipped"
        } else if dm_sent {
            "DM sent"
        } else {
            "Could not DM (DMs off)"
        };
        let mut card = ModLogCard::new("⏸️ Channel Flag Access Paused (Dashboard)", Color::RED)
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Source", source_display_label(SOURCE_MANUAL))
            .field(
                "Issued By",
                format_staff_actor(&staff.display_name, staff_uid),
            )
            .field("Duration", format!("{duration_hours}h"))
            .field(
                "Expires",
                format_expiry_discord_timestamp(&created.expires_at),
            )
            .field("DM Notice", dm_status)
            .block("Reason", &created.reason)
            .button(lift_restriction_button(gid, uid));
        if let Some(cid) = created.case_id {
            card = card.field("Case", format!("#{cid}"));
        }
        post_flag_abuse_staff_card(&handle.http, Some(&handle.cache), &state, guild_id, card).await;
    }

    let active_count = flag_abuse::count_active_restrictions(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    let mut enriched = enrich_restrictions(&state, gid, vec![created]).await;

    Ok((
        StatusCode::CREATED,
        Json(CreateFlagRestrictionResponse {
            restriction: enriched.remove(0),
            dm_sent,
            active_count,
        }),
    ))
}

pub async fn lift_flag_restriction(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Path(user_id_str): Path<String>,
    body: Bytes,
) -> Result<Json<LiftFlagRestrictionResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}")))?
        .get();
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let payload: LiftFlagRestrictionRequest = if body.is_empty() {
        LiftFlagRestrictionRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let settings = flag_abuse::get_settings(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    let dm_user = payload.dm_user.unwrap_or(settings.dm_on_restriction_change);
    let clean_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Lifted early by {} via dashboard", staff.display_name));

    let lifted =
        flag_abuse::lift_active_restriction(&state.pool, gid, uid, staff_uid, &clean_reason)
            .await
            .map_err(map_flag_abuse_error)?
            .ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "No active safety flag restriction was found for that user.",
                )
            })?;

    let _ = db::moderation::record_case(
        &state.pool,
        gid,
        "flag_unrestricted",
        Some(uid),
        None,
        staff_uid,
        &format!(
            "Flag restriction #{} lifted early via dashboard: {clean_reason}",
            lifted.id
        ),
        "conduct",
        0,
        None,
    )
    .await;

    let handle = state.discord_handle().await;
    let target_label = handle
        .as_ref()
        .and_then(|h| {
            h.cache.guild(GuildId::new(gid)).and_then(|g| {
                g.members
                    .get(&UserId::new(uid))
                    .map(|m| m.display_name().to_string())
            })
        })
        .unwrap_or_else(|| format!("User {uid}"));

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.flag_restriction_lifted",
            format!(
                "Lifted safety flag restriction #{} for {target_label}",
                lifted.id
            ),
        )
        .target_member(uid, &target_label)
        .details(serde_json::json!({
            "restriction_id": lifted.id,
            "case_id": lifted.case_id,
            "automatic": false,
        })),
    )
    .await;

    let mut dm_sent = false;
    if let Some(handle) = handle {
        let guild_id = GuildId::new(gid);
        let guild_name = handle
            .cache
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        if dm_user {
            dm_sent = send_restriction_restored_dm_v2(
                &handle.http,
                UserId::new(uid),
                &guild_name,
                false,
                Some(&clean_reason),
            )
            .await;
            if dm_sent {
                let _ = flag_abuse::mark_restore_notified(&state.pool, gid, lifted.id).await;
            }
        }
        let dm_status = if !dm_user {
            "Skipped"
        } else if dm_sent {
            "DM sent"
        } else {
            "Could not DM (DMs off)"
        };
        let card = ModLogCard::new(
            "✅ Channel Flag Access Restored (Dashboard)",
            Color::DARK_GREEN,
        )
        .field("Member", format!("<@{uid}> (`{uid}`)"))
        .field(
            "Restored By",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .field("DM Notice", dm_status)
        .block("Note", &clean_reason);
        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
    }

    let active_count = flag_abuse::count_active_restrictions(&state.pool, gid)
        .await
        .map_err(map_flag_abuse_error)?;
    let mut enriched = enrich_restrictions(&state, gid, vec![lifted]).await;

    Ok(Json(LiftFlagRestrictionResponse {
        lifted: true,
        restriction: enriched.remove(0),
        dm_sent,
        active_count,
    }))
}

pub async fn list_flag_abuse_events(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagAbuseEventsQuery>,
) -> Result<Json<FlagAbuseEventsListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);

    let (rows, total_count) =
        flag_abuse::list_abuse_events(&state.pool, gid, query.event_type.as_deref(), limit, offset)
            .await
            .map_err(map_flag_abuse_error)?;
    let events = enrich_abuse_events(&state, gid, rows).await;

    Ok(Json(FlagAbuseEventsListResponse {
        total_count,
        limit,
        offset,
        events,
    }))
}
