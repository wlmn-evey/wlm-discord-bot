use std::collections::HashSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{ChannelId, ChannelType, GuildId, Permissions, UserId};
use tracing::info;

use super::entities::{ModerationLogDto, enrich_mod_log_rows, resolve_guild_entities};
use super::flags::format_staff_actor;
use super::{default_true, internal_db_error, parse_optional_snowflake};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::{UnlockChannelError, unlock_channel_with_handle};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{from_db_id, normalize_reason, parse_snowflake};
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct ModLogsQuery {
    pub action: Option<String>,
    pub target_user_id: Option<String>,
    pub moderator_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub disciplinary_only: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ModerationLogsResponse {
    pub total_count: i64,
    pub available_actions: Vec<String>,
    pub logs: Vec<ModerationLogDto>,
}

/// Parse an optional date/timestamp boundary (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM:SS`, or RFC 3339)
/// and normalize it into SQLite's canonical UTC `YYYY-MM-DDTHH:MM:SSZ` format.
fn parse_date_bound(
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
        let formatted = bound_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((raw_utc, formatted)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let utc = naive.and_utc();
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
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
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
    }

    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid {label} timestamp (use YYYY-MM-DD or RFC 3339 UTC)."),
    ))
}

pub async fn get_moderation_logs(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let target_user_id =
        parse_optional_snowflake(query.target_user_id.as_deref(), "target_user_id")?;
    let moderator_id = parse_optional_snowflake(query.moderator_id.as_deref(), "moderator_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;
    let from_bound = parse_date_bound(query.from.as_deref(), "from", false)?;
    let to_bound = parse_date_bound(query.to.as_deref(), "to", true)?;
    if let (Some((f_dt, _)), Some((t_dt, _))) = (&from_bound, &to_bound)
        && f_dt > t_dt
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "'from' timestamp must be on or before 'to'.",
        ));
    }

    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: query.action.as_deref(),
            category: None,
            target_user_id,
            moderator_id,
            channel_id,
            search: query.q.as_deref(),
            from: from_bound.as_ref().map(|(_, s)| s.as_str()),
            to: to_bound.as_ref().map(|(_, s)| s.as_str()),
            disciplinary_only: query.disciplinary_only.unwrap_or(false),
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_actions_filtered", err))?;

    let available_actions = db::moderation::list_distinct_actions(&state.pool, gid)
        .await
        .unwrap_or_default();
    let handle = state.discord_handle().await;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let mut logs = enrich_mod_log_rows(&state, gid, rows).await;
    let search_needle = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let mut redacted_search_hits = 0i64;
    if let Some(ref needle) = search_needle {
        logs.retain_mut(|entry| {
            if !super::members::is_private_note_log_action(&entry.action) {
                return true;
            }
            let target_uid = entry
                .target_user_id
                .as_deref()
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&id| id > 0);
            if super::members::should_hide_private_note_for_opt_target(
                &state,
                handle.as_ref(),
                gid,
                &staff,
                staff_uid,
                target_uid,
            ) {
                entry.reason = super::members::REDACTED_PRIVATE_NOTE_REASON.to_string();
                if !entry.action.to_lowercase().contains(needle) {
                    redacted_search_hits += 1;
                    return false;
                }
            }
            true
        });
    } else {
        super::members::redact_private_note_mod_logs(
            &state,
            handle.as_ref(),
            gid,
            &staff,
            staff_uid,
            &mut logs,
        );
    }
    let total_count = (total_count - redacted_search_hits).max(0);

    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions,
        logs,
    }))
}

#[derive(Debug, Serialize)]
pub struct ChannelLockDto {
    pub channel_id: String,
    pub channel_name: String,
    pub locked_by: String,
    pub locked_by_name: String,
    pub locked_at: String,
    pub unlock_at: Option<String>,
    pub is_thread: bool,
    pub role_count: i64,
}

#[derive(Debug, Serialize)]
pub struct ChannelLocksResponse {
    pub bot_connected: bool,
    pub locks: Vec<ChannelLockDto>,
}

#[derive(Debug, Deserialize, Default)]
pub struct UnlockChannelRequest {
    pub reason: Option<String>,
    #[serde(default = "default_true")]
    pub announce: bool,
}

#[derive(Debug, Serialize)]
pub struct UnlockChannelResponse {
    pub unlocked: bool,
    pub channel_id: String,
    pub channel_name: String,
}

/// List all channels currently locked via `/lock` in this server.
pub async fn get_channel_locks(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<ChannelLocksResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let bot_connected = state.discord_handle().await.is_some();
    let rows = db::channel_locks::list_locked_channels(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("list_locked_channels", err))?;

    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for r in &rows {
        if let Some(uid) = from_db_id(r.locked_by) {
            user_ids.insert(uid.get());
        }
        if let Some(cid) = from_db_id(r.channel_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(&state, gid, &user_ids, &channel_ids).await;

    let locks = rows
        .into_iter()
        .map(|r| ChannelLockDto {
            channel_id: r.channel_id.to_string(),
            channel_name: entities.channel_name(r.channel_id),
            locked_by: r.locked_by.to_string(),
            locked_by_name: entities.user_name(r.locked_by),
            locked_at: r.locked_at,
            unlock_at: r.unlock_at,
            is_thread: r.is_thread,
            role_count: r.role_count,
        })
        .collect();

    Ok(Json(ChannelLocksResponse {
        bot_connected,
        locks,
    }))
}

/// Unlock a channel that was locked via `/lock` and restore its pre-lock role overwrites.
pub async fn unlock_channel(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(channel_id_str): AxumPath<String>,
    body: Bytes,
) -> Result<Json<UnlockChannelResponse>, ApiError> {
    let payload: UnlockChannelRequest = if body.is_empty() {
        UnlockChannelRequest {
            reason: None,
            announce: true,
        }
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let cid_nz = parse_snowflake(&channel_id_str).map_err(|msg| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid channel ID: {msg}"),
        )
    })?;
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = ChannelId::new(cid_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let bot_id = handle.cache.current_user().id;

    let perm_check = handle.cache.guild(guild_id).map(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&target_id) {
            if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Only text channels, announcement channels, or threads can be unlocked here.",
                ));
            }
            if let Some(bot_member) = guild.members.get(&bot_id) {
                let bot_perms = guild.user_permissions_in(ch, bot_member);
                if !bot_perms.contains(
                    Permissions::VIEW_CHANNEL
                        | Permissions::MANAGE_CHANNELS
                        | Permissions::MANAGE_ROLES,
                ) {
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        "The bot needs View Channel, Manage Channels, and Manage Permissions in that channel.",
                    ));
                }
            }
            if staff_uid > 0 && !state.config.bot_owner_ids.contains(&staff_uid) {
                let Some(actor_member) = guild.members.get(&UserId::new(staff_uid)) else {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "Could not verify your channel permissions right now.",
                    ));
                };
                let user_perms = guild.user_permissions_in(ch, actor_member);
                let is_mod_role = actor_member
                    .roles
                    .iter()
                    .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
                    || guild
                        .member_permissions(actor_member)
                        .contains(Permissions::MODERATE_MEMBERS);
                let can_manage = guild.owner_id == actor_member.user.id
                    || user_perms.administrator()
                    || (user_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS)
                        && (user_perms.contains(Permissions::MANAGE_ROLES) || is_mod_role));
                if !can_manage {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "You need Manage Channels and Manage Permissions (or a Moderator role) in that channel to unlock it.",
                    ));
                }
            }
            return Ok(Some(format!("#{}", ch.base.name)));
        }
        if let Some(th) = guild.threads.iter().find(|t| t.id.get() == target_id.get()) {
            let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
                return Err((
                    StatusCode::NOT_FOUND,
                    "Could not inspect that thread's parent channel.",
                ));
            };
            if let Some(bot_member) = guild.members.get(&bot_id)
                && !guild
                    .user_permissions_in(parent, bot_member)
                    .contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS)
            {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "The bot needs View Channel and Manage Threads in that thread's channel.",
                ));
            }
            if staff_uid > 0 && !state.config.bot_owner_ids.contains(&staff_uid) {
                let Some(actor_member) = guild.members.get(&UserId::new(staff_uid)) else {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "Could not verify your thread permissions right now.",
                    ));
                };
                let perms = guild.user_permissions_in(parent, actor_member);
                if !(guild.owner_id == actor_member.user.id
                    || perms.administrator()
                    || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS))
                {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "You need Manage Threads permission in that channel to unlock this thread.",
                    ));
                }
            }
            return Ok(Some(format!("🧵 {}", th.base.name)));
        }
        Ok(None)
    });

    let channel_name = match perm_check {
        Some(Ok(Some(name))) => name,
        Some(Ok(None)) => match handle.http.get_channel(target_id.widen()).await {
            Ok(serenity::all::Channel::GuildThread(th)) if th.base.guild_id == guild_id => {
                let thread_perm = handle.cache.guild(guild_id).map(|guild| {
                    let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
                        return Err((
                            StatusCode::NOT_FOUND,
                            "Could not inspect that thread's parent channel.",
                        ));
                    };
                    if let Some(bot_member) = guild.members.get(&bot_id)
                        && !guild
                            .user_permissions_in(parent, bot_member)
                            .contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS)
                    {
                        return Err((
                            StatusCode::BAD_GATEWAY,
                            "The bot needs View Channel and Manage Threads in that thread's channel.",
                        ));
                    }
                    if staff_uid > 0 && !state.config.bot_owner_ids.contains(&staff_uid) {
                        let Some(actor_member) = guild.members.get(&UserId::new(staff_uid)) else {
                            return Err((
                                StatusCode::FORBIDDEN,
                                "Could not verify your thread permissions right now.",
                            ));
                        };
                        let perms = guild.user_permissions_in(parent, actor_member);
                        if !(guild.owner_id == actor_member.user.id
                            || perms.administrator()
                            || perms
                                .contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS))
                        {
                            return Err((
                                StatusCode::FORBIDDEN,
                                "You need Manage Threads permission in that channel to unlock this thread.",
                            ));
                        }
                    }
                    Ok(format!("🧵 {}", th.base.name))
                });
                match thread_perm {
                    Some(Ok(name)) => name,
                    Some(Err((status, msg))) => return Err(ApiError::new(status, msg)),
                    None => {
                        return Err(ApiError::new(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "Server channel cache is temporarily unavailable.",
                        ));
                    }
                }
            }
            _ => {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "That channel or thread was not found or cannot be viewed by the bot.",
                ));
            }
        },
        Some(Err((status, msg))) => return Err(ApiError::new(status, msg)),
        None => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Server channel cache is temporarily unavailable.",
            ));
        }
    };

    let custom_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| normalize_reason(r, 400));

    unlock_channel_with_handle(
        &handle.http,
        &handle.cache,
        &state,
        guild_id,
        target_id,
        staff_uid,
        format_staff_actor(&staff.display_name, staff_uid),
        custom_reason,
        payload.announce,
    )
    .await
    .map_err(|err| match err {
        UnlockChannelError::NotLocked => ApiError::with_code(
            StatusCode::NOT_FOUND,
            "not_locked",
            "That channel does not have an active lock saved by the bot.",
        ),
        UnlockChannelError::GuildCacheUnavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server role cache is temporarily unavailable. Please try again in a moment.",
        ),
        UnlockChannelError::DiscordRestoreFailed => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected restoring that channel's permissions. Verify bot permissions.",
        ),
        UnlockChannelError::Database(e) => internal_db_error("unlock_channel", e),
    })?;

    info!(channel_id = target_id.get(), by = %staff.username, "Unlocked channel via dashboard");
    Ok(Json(UnlockChannelResponse {
        unlocked: true,
        channel_id: target_id.get().to_string(),
        channel_name,
    }))
}
