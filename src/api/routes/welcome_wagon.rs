use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use poise::serenity_prelude::{GuildId, GuildMemberFlags, RoleId};
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use super::entities::{enrich_mod_log_rows, resolve_guild_entities};
use super::moderation::{ModLogsQuery, ModerationLogsResponse};
use super::{internal_db_error, parse_optional_snowflake, resolve_graduation_threshold};
use crate::api::auth::{ApiError, WelcomeWagonAuth};
use crate::bot::welcome_wagon::{SuggestReportError, run_suggest_graduates_once};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct WelcomeWagonMemberDto {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub message_count: i64,
    pub ready_for_graduation: bool,
    pub graduation_queued: bool,
    pub queued_at: Option<String>,
    pub queued_by_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct QueuedGraduationDto {
    pub user_id: String,
    pub user_name: String,
    pub requested_by: Option<String>,
    pub requested_by_name: Option<String>,
    pub added_at: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct WelcomeListQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub q: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonResponse {
    pub bot_connected: bool,
    pub graduation_threshold: i64,
    pub ready_count: usize,
    pub queued_count: usize,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub pending_queue: Vec<QueuedGraduationDto>,
    pub members: Vec<WelcomeWagonMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomMemberDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomResponse {
    pub bot_connected: bool,
    pub count: usize,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub members: Vec<WaitingRoomMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct SendReportResponse {
    pub suggested_count: usize,
}

struct CachedNewMember {
    user_id: u64,
    username: String,
    display_name: String,
    avatar_url: String,
    joined_at: Option<String>,
}

pub async fn get_new_members(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<WelcomeListQuery>,
) -> Result<Json<WelcomeWagonResponse>, ApiError> {
    let guild_id_raw = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let gcfg = state.guild_config(guild_id_raw).await;
    let Some(role_id_raw) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Welcome Wagon is not enabled or its required roles are not configured for this server yet.",
        ));
    };

    let threshold = resolve_graduation_threshold(&state, guild_id_raw).await;
    let queued_rows = db::graduations::list_pending_graduations(&state.pool, guild_id_raw)
        .await
        .map_err(|err| internal_db_error("list_pending_graduations", err))?;

    let mut queue_user_ids: HashSet<u64> = HashSet::new();
    for q in &queued_rows {
        if let Some(uid) = from_db_id(q.user_id) {
            queue_user_ids.insert(uid.get());
        }
        if let Some(req) = q.requested_by.and_then(from_db_id) {
            queue_user_ids.insert(req.get());
        }
    }
    let queue_entities =
        resolve_guild_entities(&state, guild_id_raw, &queue_user_ids, &HashSet::new()).await;
    let queued_map: HashMap<u64, (&str, Option<String>)> = queued_rows
        .iter()
        .filter_map(|q| {
            let uid = from_db_id(q.user_id)?.get();
            let by_name = q.requested_by.map(|rid| queue_entities.user_name(rid));
            Some((uid, (q.added_at.as_str(), by_name)))
        })
        .collect();

    let pending_queue: Vec<QueuedGraduationDto> = queued_rows
        .iter()
        .map(|q| QueuedGraduationDto {
            user_id: q.user_id.to_string(),
            user_name: queue_entities.user_name(q.user_id),
            requested_by: q.requested_by.map(|r| r.to_string()),
            requested_by_name: q.requested_by.map(|r| queue_entities.user_name(r)),
            added_at: q.added_at.clone(),
        })
        .collect();

    let Some(handle) = state.discord_handle().await else {
        return Ok(Json(WelcomeWagonResponse {
            bot_connected: false,
            graduation_threshold: threshold,
            ready_count: 0,
            queued_count: pending_queue.len(),
            total: 0,
            limit,
            offset,
            pending_queue,
            members: vec![],
        }));
    };

    let role_id = RoleId::new(role_id_raw);
    let raw_members: Vec<CachedNewMember> = handle
        .cache
        .guild(GuildId::new(guild_id_raw))
        .map(|guild| {
            guild
                .members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| CachedNewMember {
                    user_id: m.user.id.get(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();

    let counts = db::activity::get_all_message_counts(&state.pool, guild_id_raw)
        .await
        .map_err(|err| internal_db_error("get_all_message_counts", err))?;

    let mut members: Vec<WelcomeWagonMemberDto> = raw_members
        .into_iter()
        .map(|m| {
            let message_count = counts.get(&m.user_id).copied().unwrap_or(0);
            let queue_info = queued_map.get(&m.user_id);
            WelcomeWagonMemberDto {
                id: m.user_id.to_string(),
                name: m.username,
                display_name: m.display_name,
                avatar_url: m.avatar_url,
                joined_at: m.joined_at,
                message_count,
                ready_for_graduation: message_count >= threshold,
                graduation_queued: queue_info.is_some(),
                queued_at: queue_info.map(|(at, _)| (*at).to_string()),
                queued_by_name: queue_info.and_then(|(_, by)| by.clone()),
            }
        })
        .collect();

    members.sort_by(|a, b| {
        b.message_count.cmp(&a.message_count).then_with(|| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        })
    });

    let ready_count = members.iter().filter(|m| m.ready_for_graduation).count();
    if let Some(ref needle) = search {
        members.retain(|m| {
            m.display_name.to_lowercase().contains(needle)
                || m.name.to_lowercase().contains(needle)
                || m.id.contains(needle.as_str())
        });
    }
    let total = members.len();
    let page: Vec<WelcomeWagonMemberDto> = members.into_iter().skip(offset).take(limit).collect();

    Ok(Json(WelcomeWagonResponse {
        bot_connected: true,
        graduation_threshold: threshold,
        ready_count,
        queued_count: pending_queue.len(),
        total,
        limit,
        offset,
        pending_queue,
        members: page,
    }))
}

pub async fn cancel_queued_graduation(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gid = staff.require_guild_id()?;
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let removed = db::graduations::remove_from_queue(&state.pool, gid, uid_nz.get() as i64)
        .await
        .map_err(|err| internal_db_error("remove_from_queue", err))?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "No queued graduation found for that user.",
        ));
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Onboarding,
            "onboarding.graduation_queue_cancelled",
            format!("Cancelled queued graduation for user {}", uid_nz.get()),
        )
        .target_member(uid_nz.get(), format!("User {}", uid_nz.get())),
    )
    .await;
    Ok(Json(
        serde_json::json!({ "cancelled": true, "user_id": uid_nz.get().to_string() }),
    ))
}

fn parse_history_date_bound(
    raw: Option<&str>,
    label: &str,
    is_upper: bool,
) -> Result<Option<(DateTime<Utc>, String)>, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let raw_utc = dt.with_timezone(&Utc);
        let mut bound_utc = raw_utc.with_nanosecond(0).unwrap_or(raw_utc);
        if !is_upper && raw_utc.nanosecond() > 0 {
            bound_utc += Duration::seconds(1);
        }
        return Ok(Some((
            raw_utc,
            bound_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        )));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let utc = naive.and_utc();
        return Ok(Some((utc, utc.format("%Y-%m-%dT%H:%M:%SZ").to_string())));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let naive = if is_upper {
            date.and_hms_opt(23, 59, 59)
        } else {
            date.and_hms_opt(0, 0, 0)
        }
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid {label} date boundary."),
            )
        })?;
        let utc = naive.and_utc();
        return Ok(Some((utc, utc.format("%Y-%m-%dT%H:%M:%SZ").to_string())));
    }
    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid {label} timestamp (use YYYY-MM-DD or RFC 3339 UTC)."),
    ))
}

pub async fn get_graduation_history(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let target_user_id =
        parse_optional_snowflake(query.target_user_id.as_deref(), "target_user_id")?;
    let moderator_id = parse_optional_snowflake(query.moderator_id.as_deref(), "moderator_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;
    let from_bound = parse_history_date_bound(query.from.as_deref(), "from", false)?;
    let to_bound = parse_history_date_bound(query.to.as_deref(), "to", true)?;
    if let (Some((f_dt, _)), Some((t_dt, _))) = (&from_bound, &to_bound)
        && f_dt > t_dt
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "'from' timestamp must be on or before 'to'.",
        ));
    }

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: Some("graduate"),
            category: None,
            target_user_id,
            moderator_id,
            channel_id,
            search: query.q.as_deref(),
            from: from_bound.as_ref().map(|(_, s)| s.as_str()),
            to: to_bound.as_ref().map(|(_, s)| s.as_str()),
            disciplinary_only: false,
            limit,
            offset,
        },
    )
    .await
    .map_err(|err| internal_db_error("list_graduation_history", err))?;

    let logs = enrich_mod_log_rows(&state, gid, rows).await;
    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions: vec!["graduate".into()],
        logs,
    }))
}

pub async fn get_waiting_room_members(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<WelcomeListQuery>,
) -> Json<WaitingRoomResponse> {
    let limit = query.limit.unwrap_or(100).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let Some(gid) = staff.guild_id_u64 else {
        return Json(WaitingRoomResponse {
            bot_connected: false,
            count: 0,
            total: 0,
            limit,
            offset,
            members: vec![],
        });
    };
    let Some(handle) = state.discord_handle().await else {
        return Json(WaitingRoomResponse {
            bot_connected: false,
            count: 0,
            total: 0,
            limit,
            offset,
            members: vec![],
        });
    };
    let gcfg = state.guild_config(gid).await;
    if !gcfg.approval_ready() {
        return Json(WaitingRoomResponse {
            bot_connected: true,
            count: 0,
            total: 0,
            limit,
            offset,
            members: vec![],
        });
    }

    let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);
    let member_role = gcfg.approval_member_role_id.map(RoleId::new);
    let grandfather_cutoff = if gcfg.approval_existing_member_policy == "new_joins_only" {
        gcfg.approval_grandfathered_before
            .as_deref()
            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&Utc))
    } else {
        None
    };

    let mut members: Vec<WaitingRoomMemberDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            g.members
                .iter()
                .filter(|m| {
                    !m.user.bot()
                        && m.user.id != g.owner_id
                        && !m.pending()
                        && !m.flags.contains(GuildMemberFlags::IS_GUEST)
                })
                .filter(|m| {
                    let has_unapp = unapproved_role.is_some_and(|r| m.roles.contains(&r));
                    let has_member = member_role.is_some_and(|r| m.roles.contains(&r));
                    if !has_unapp && has_member {
                        return false;
                    }
                    if !has_unapp && member_role.is_none() {
                        return false;
                    }
                    if !has_unapp
                        && let Some(cutoff) = grandfather_cutoff
                        && let Some(joined) = m.joined_at
                        && let Some(joined_dt) =
                            DateTime::from_timestamp(joined.unix_timestamp(), 0)
                        && joined_dt <= cutoff
                    {
                        return false;
                    }
                    let has_restricted = m.roles.iter().any(|rid| {
                        gcfg.restricted_role_ids.contains(&rid.get())
                            || g.roles.get(rid).is_some_and(|r| {
                                crate::bot::approval::is_restricted_role_name(&r.name)
                            })
                    });
                    if has_restricted {
                        return false;
                    }
                    has_unapp
                        || !crate::bot::approval::is_staff_member(
                            &state.config,
                            &gcfg,
                            m.user.id.get(),
                            &m.roles,
                            g.member_permissions(m),
                        )
                })
                .map(|m| WaitingRoomMemberDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();
    members.sort_by(|a, b| a.joined_at.cmp(&b.joined_at));

    if let Some(ref needle) = search {
        members.retain(|m| {
            m.display_name.to_lowercase().contains(needle)
                || m.username.to_lowercase().contains(needle)
                || m.id.contains(needle.as_str())
        });
    }
    let total = members.len();
    let page: Vec<WaitingRoomMemberDto> = members.into_iter().skip(offset).take(limit).collect();

    Json(WaitingRoomResponse {
        bot_connected: true,
        count: total,
        total,
        limit,
        offset,
        members: page,
    })
}

pub async fn send_graduation_report(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<SendReportResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };
    let suggested_count = run_suggest_graduates_once(&handle.http, &handle.cache, &state, gid)
        .await
        .map_err(|err| match err {
            SuggestReportError::Misconfigured(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
            SuggestReportError::DiscordFailed(detail)
            | SuggestReportError::PartialDiscordFailed { detail, .. } => {
                warn!(error = %detail, "Discord rejected graduation report post");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected posting the graduation report. Check report channel permissions.",
                )
            }
            SuggestReportError::DatabaseFailed(detail) => {
                error!(error = %detail, "Database error preparing graduation report");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to query member activity counts for the graduation report.",
                )
            }
        })?;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Onboarding,
            "onboarding.graduation_report_sent",
            format!("Posted Welcome Wagon graduation report ({suggested_count} suggested)"),
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            gid,
            "Graduation Report",
        )
        .details(serde_json::json!({ "suggested_count": suggested_count })),
    )
    .await;
    Ok(Json(SendReportResponse { suggested_count }))
}
