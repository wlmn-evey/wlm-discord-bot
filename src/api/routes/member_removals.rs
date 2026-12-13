use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, Permissions, UserId};
use tracing::{error, info, warn};

use super::default_true;
use super::flags::format_staff_actor;
use super::member_actions::{
    RequiredMemberPerm, fetch_live_member, verify_member_action_authority,
};
use crate::api::auth::{ApiError, ModeratorAuth, StaffSession};
use crate::bot::moderation::{
    ModLogCard, clear_bot_ban_event, mark_bot_ban_event, resolve_dm_privacy_url, send_ban_dm_v2,
    send_kick_dm_v2, send_mod_log_v2,
};
use crate::db;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, parse_snowflake, strip_nul_bytes,
    truncate_discord_audit_reason,
};
use crate::state::{AppState, DiscordHandle};

const MAX_PURGE_SECONDS: u32 = 604_800; // 7 days

#[derive(Debug, Deserialize)]
pub struct KickMemberRequest {
    pub reason: String,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct KickMemberResponse {
    pub kicked: bool,
    pub user_id: String,
    pub dm_sent: bool,
}

#[derive(Debug, Deserialize)]
pub struct BanMemberRequest {
    pub reason: String,
    #[serde(default)]
    pub delete_message_seconds: u32,
    #[serde(default)]
    pub softban: bool,
    #[serde(default)]
    pub duration_minutes: Option<i64>,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct BanMemberResponse {
    pub banned: bool,
    pub softban: bool,
    pub unban_failed: bool,
    pub user_id: String,
    pub dm_sent: bool,
    pub case_id: Option<i64>,
    pub temp_ban_expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_ban_warning: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct UnbanMemberRequest {
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UnbanMemberResponse {
    pub unbanned: bool,
    pub user_id: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct BansListQuery {
    pub q: Option<String>,
    pub after: Option<String>,
    pub limit: Option<u16>,
}

#[derive(Debug, Serialize)]
pub struct GuildBanDto {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GuildBansResponse {
    pub bot_connected: bool,
    pub can_unban: bool,
    pub bans: Vec<GuildBanDto>,
}

fn format_purge_window(secs: u32) -> Option<String> {
    match secs {
        0 => None,
        3600 => Some("1 hour".into()),
        21600 => Some("6 hours".into()),
        86400 => Some("24 hours".into()),
        259200 => Some("3 days".into()),
        604800 => Some("7 days".into()),
        s if s.is_multiple_of(86400) => {
            let d = s / 86400;
            Some(if d == 1 {
                "1 day".into()
            } else {
                format!("{d} days")
            })
        }
        s if s.is_multiple_of(3600) => {
            let h = s / 3600;
            Some(if h == 1 {
                "1 hour".into()
            } else {
                format!("{h} hours")
            })
        }
        s => Some(format!("{s}s")),
    }
}

/// Verify actor holds live `BAN_MEMBERS` (or Admin/Owner) when target is not in guild (ban by ID / unban).
pub(super) fn verify_actor_ban_permission(
    handle: &DiscordHandle,
    state: &AppState,
    guild_id: GuildId,
    staff: &StaffSession,
    staff_uid: u64,
) -> Result<(), ApiError> {
    if staff_uid == 0 {
        return if staff.capabilities.can_moderate() {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Moderator permissions required.",
            ))
        };
    }
    if state.config.bot_owner_ids.contains(&staff_uid) {
        return Ok(());
    }
    let check = handle.cache.guild(guild_id).map(|guild| {
        let Some(actor) = guild.members.get(&UserId::new(staff_uid)) else {
            return Err((
                StatusCode::FORBIDDEN,
                "Could not verify your live server permissions right now.",
            ));
        };
        let perms = guild.member_permissions(actor);
        if guild.owner_id == actor.user.id
            || perms.administrator()
            || perms.contains(Permissions::BAN_MEMBERS)
        {
            Ok(())
        } else {
            Err((
                StatusCode::FORBIDDEN,
                "Discord's Ban Members or Administrator permission is required for ban actions.",
            ))
        }
    });
    match check {
        Some(Ok(())) => Ok(()),
        Some(Err((status, msg))) => Err(ApiError::new(status, msg)),
        None => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server role cache is temporarily unavailable. Please try again in a moment.",
        )),
    }
}

/// Kick a guild member from the Staff Dashboard.
pub async fn kick_member(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<KickMemberRequest>,
) -> Result<Json<KickMemberResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let cleaned_reason = strip_nul_bytes(&payload.reason);
    let trimmed = cleaned_reason.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Please include a reason for kicking this member.",
        ));
    }
    let safe_reason = normalize_reason(trimmed, 450);

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    if staff_uid > 0 && staff_uid == target_id.get() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot kick yourself.",
        ));
    }

    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::KickMembers,
    )?;

    let target_name = target_member.display_name().to_string();
    let guild_name = handle
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let reserved_case_id = db::moderation::reserve_case_id(&state.pool).await.ok();

    let dm_sent = if payload.dm_user {
        let privacy_url = resolve_dm_privacy_url(&state, gid).await;
        send_kick_dm_v2(
            &handle.http,
            target_id,
            &guild_name,
            &safe_reason,
            privacy_url.as_deref(),
            reserved_case_id,
        )
        .await
    } else {
        false
    };
    let dm_status = if !payload.dm_user {
        "Skipped"
    } else if dm_sent {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let discord_audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    guild_id
        .kick(&handle.http, target_id, Some(&discord_audit_reason))
        .await
        .map_err(|err| {
            error!(user_id = target_id.get(), error = %err, "Failed to kick member via dashboard");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected kicking this member. Verify the bot has Kick Members permission and sits above their roles.",
            )
        })?;

    // Revoke active dashboard/member access for THIS guild immediately after kicking the member.
    let gcfg = state.guild_config(gid).await;
    if let Err(err) =
        db::sessions::revoke_guild_user_sessions(&state.pool, gid, gcfg.is_primary, target_id.get())
            .await
    {
        error!(
            guild_id = gid,
            user_id = target_id.get(),
            error = %err,
            "Failed to revoke web sessions after dashboard kick"
        );
    }

    let audit_reason = format!("{safe_reason} (Dashboard)");
    let case_id = match reserved_case_id {
        Some(cid) => db::moderation::record_case_with_id(
            &state.pool,
            cid,
            gid,
            "kick",
            Some(target_id.get()),
            None,
            staff_uid,
            &audit_reason,
            "conduct",
            db::moderation::default_severity_weight("kick"),
            None,
        )
        .await
        .ok(),
        None => db::moderation::record_action(
            &state.pool,
            gid,
            "kick",
            Some(target_id.get()),
            None,
            staff_uid,
            &audit_reason,
        )
        .await
        .ok(),
    };

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.member_kicked",
            format!("Kicked {target_name}"),
        )
        .target_member(target_id.get(), &target_name)
        .details(serde_json::json!({
            "case_id": case_id,
            "reason": safe_reason,
            "dm_sent": dm_sent,
        })),
    )
    .await;

    let mut log_card = ModLogCard::new("👢 Member Kicked (Dashboard)", Color::DARK_ORANGE)
        .field("Member", format!("{target_name} (`{}`)", target_id.get()))
        .field(
            "Moderator",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .field("DM Notice", dm_status);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case", format!("#{cid}"));
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, log_card).await;

    info!(
        user_id = target_id.get(),
        by = %staff.username,
        "Kicked member via dashboard"
    );

    Ok(Json(KickMemberResponse {
        kicked: true,
        user_id: target_id.get().to_string(),
        dm_sent,
    }))
}

/// Ban or softban a user (in server or by user ID) from the Staff Dashboard.
pub async fn ban_member(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<BanMemberRequest>,
) -> Result<Json<BanMemberResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let cleaned_reason = strip_nul_bytes(&payload.reason);
    let trimmed = cleaned_reason.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Please include a reason for banning this user.",
        ));
    }
    if payload.delete_message_seconds > MAX_PURGE_SECONDS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Message deletion window cannot exceed 7 days (604,800 seconds).",
        ));
    }
    if payload.softban && payload.duration_minutes.is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Softban cannot be combined with a temporary ban duration.",
        ));
    }
    if let Some(mins) = payload.duration_minutes
        && !(1..=db::moderation_cases::MAX_TEMP_BAN_MINUTES).contains(&mins)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Temporary ban duration must be between 1 minute and 365 days (525,600 minutes).",
        ));
    }
    let safe_reason = normalize_reason(trimmed, 450);

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let bot_id = handle.cache.current_user().id;

    if staff_uid > 0 && staff_uid == target_id.get() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot ban yourself.",
        ));
    }
    if target_id == bot_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot ban this bot.",
        ));
    }

    let current_member = match guild_id.member(&handle.http, target_id).await {
        Ok(m) => Some(m),
        Err(serenity::Error::Http(ref e))
            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            None
        }
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Could not verify member details with Discord right now. Please try again.",
            ));
        }
    };

    if let Some(ref m) = current_member {
        verify_member_action_authority(
            &handle,
            &state,
            guild_id,
            &staff,
            staff_uid,
            m,
            RequiredMemberPerm::BanMembers,
        )?;
    } else {
        verify_actor_ban_permission(&handle, &state, guild_id, &staff, staff_uid)?;
        if payload.softban || payload.duration_minutes.is_some() {
            match handle.http.get_ban(guild_id, target_id).await {
                Ok(Some(_)) => {
                    return Err(ApiError::with_code(
                        StatusCode::CONFLICT,
                        "already_banned",
                        "This user is already banned. Check the existing ban before taking further action.",
                    ));
                }
                Ok(None) => {}
                Err(_) => {
                    return Err(ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "Could not verify ban status with Discord right now.",
                    ));
                }
            }
        }
    }

    let display_name = current_member
        .as_ref()
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| format!("User {}", target_id.get()));
    let guild_name = handle
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let purge_label = format_purge_window(payload.delete_message_seconds);
    let audit_reason = match &purge_label {
        Some(lbl) => format!("{safe_reason} (deleted {lbl} of messages, Dashboard)"),
        None => format!("{safe_reason} (Dashboard)"),
    };
    let prepared = if let Some(mins) = payload.duration_minutes {
        Some(
            db::moderation_cases::prepare_temp_ban(
                &state.pool,
                gid,
                target_id.get(),
                None,
                staff_uid,
                &safe_reason,
                &audit_reason,
                mins,
            )
            .await
            .map_err(super::moderation_extended::map_case_error)?,
        )
    } else {
        None
    };
    let temp_ban_until_unix = prepared.as_ref().map(|p| p.expires_at.timestamp());
    let dm_reason = match temp_ban_until_unix {
        Some(ts) => format!("{safe_reason}\n\n**Temporary Ban Expires:** <t:{ts}:F> (<t:{ts}:R>)"),
        None => safe_reason.clone(),
    };

    let reserved_case_id = match &prepared {
        Some(p) => Some(p.case_id),
        None => db::moderation::reserve_case_id(&state.pool).await.ok(),
    };

    let dm_sent = if payload.dm_user && current_member.is_some() {
        let privacy_url = resolve_dm_privacy_url(&state, gid).await;
        if payload.softban {
            send_kick_dm_v2(
                &handle.http,
                target_id,
                &guild_name,
                &safe_reason,
                privacy_url.as_deref(),
                reserved_case_id,
            )
            .await
        } else {
            send_ban_dm_v2(
                &handle.http,
                target_id,
                &guild_name,
                &dm_reason,
                privacy_url.as_deref(),
                reserved_case_id,
            )
            .await
        }
    } else {
        false
    };
    let dm_status = if current_member.is_none() {
        "Not in server (banned by ID)"
    } else if !payload.dm_user {
        "Skipped"
    } else if dm_sent {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let mut temp_ban_warning = if let Some(pending) = &prepared {
        crate::bot::moderation::apply_temporary_ban(
            &state,
            &handle.http,
            guild_id,
            target_id,
            payload.delete_message_seconds,
            pending,
        )
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?
    } else {
        let discord_audit_reason = crate::bot::moderation::ban_audit_reason(&safe_reason, None);
        mark_bot_ban_event(&state, gid, target_id.get(), true);
        if let Err(err) = guild_id
            .ban(
                &handle.http,
                target_id,
                payload.delete_message_seconds,
                Some(&discord_audit_reason),
            )
            .await
        {
            clear_bot_ban_event(&state, gid, target_id.get(), true);
            error!(user_id = target_id.get(), error = %err, "Failed to ban user via dashboard");
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected the ban. Verify the bot has Ban Members permission and sits above this user's roles.",
            ));
        }

        None
    };
    let mut unban_failed = false;
    if payload.softban {
        mark_bot_ban_event(&state, gid, target_id.get(), false);
        if let Err(err) = handle
            .http
            .remove_ban(
                guild_id,
                target_id,
                Some("Softban: automatic immediate unban (Dashboard)"),
            )
            .await
        {
            clear_bot_ban_event(&state, gid, target_id.get(), false);
            warn!(user_id = target_id.get(), error = %err, "Dashboard softban immediate unban failed");
            unban_failed = true;
        }
    }
    // Revoke active dashboard/member access for THIS guild across ban, tempban, and softban (`HYG-08`/`HYG-11`).
    let gcfg = state.guild_config(gid).await;
    if let Err(err) =
        db::sessions::revoke_guild_user_sessions(&state.pool, gid, gcfg.is_primary, target_id.get())
            .await
    {
        error!(
            guild_id = gid,
            user_id = target_id.get(),
            error = %err,
            "Failed to revoke web sessions after dashboard ban"
        );
    }

    let action_name = if payload.softban && !unban_failed {
        "softban"
    } else if payload.duration_minutes.is_some() {
        "tempban"
    } else {
        "ban"
    };

    let case_res = match reserved_case_id {
        Some(cid) if prepared.is_some() => Ok(cid),
        Some(cid) => {
            db::moderation::record_case_with_id(
                &state.pool,
                cid,
                gid,
                action_name,
                Some(target_id.get()),
                None,
                staff_uid,
                &audit_reason,
                "conduct",
                db::moderation::default_severity_weight(action_name),
                payload.duration_minutes,
            )
            .await
        }
        None => {
            db::moderation::record_case(
                &state.pool,
                gid,
                action_name,
                Some(target_id.get()),
                None,
                staff_uid,
                &audit_reason,
                "conduct",
                db::moderation::default_severity_weight(action_name),
                payload.duration_minutes,
            )
            .await
        }
    };
    let case_id = match case_res {
        Ok(id) => Some(id),
        Err(err) => {
            error!(
                user_id = target_id.get(),
                action = action_name,
                error = %err,
                "Failed to record moderation case after dashboard ban"
            );
            None
        }
    };

    let temp_ban_expires_at = if let Some(p) = prepared {
        Some(p.expires_at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    } else {
        if !payload.softban || unban_failed {
            // Supersede any stale active temp ban so auto-unban never lifts this permanent ban later (`HYG-08`).
            if let Err(first_err) = db::moderation_cases::mark_temp_ban_lifted(
                &state.pool,
                gid,
                target_id.get(),
                "Superseded by permanent ban via dashboard",
            )
            .await
            {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if let Err(retry_err) = db::moderation_cases::mark_temp_ban_lifted(
                    &state.pool,
                    gid,
                    target_id.get(),
                    "Superseded by permanent ban via dashboard",
                )
                .await
                {
                    error!(
                        guild_id = gid,
                        user_id = target_id.get(),
                        first_error = %first_err,
                        retry_error = %retry_err,
                        "Dashboard permanent ban succeeded but superseding stale temp_bans row failed"
                    );
                    temp_ban_warning = Some(
                        "User was permanently banned in Discord, but clearing an earlier active temporary ban record failed in the database. Verify no stale temp-ban remains active."
                            .to_string(),
                    );
                }
            }
        }
        None
    };

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            if action_name == "tempban" {
                "moderation.member_tempbanned"
            } else {
                "moderation.member_banned"
            },
            format!("Executed {action_name} on {display_name}"),
        )
        .target_member(target_id.get(), &display_name)
        .details(serde_json::json!({
            "case_id": case_id,
            "mode": action_name,
            "softban": payload.softban,
            "duration_minutes": payload.duration_minutes,
            "delete_message_seconds": payload.delete_message_seconds,
            "reason": safe_reason,
        })),
    )
    .await;

    let (title, color) = if temp_ban_warning.is_some() && payload.duration_minutes.is_some() {
        (
            "⚠️ Temporary ban needs verification (Dashboard)",
            Color::RED,
        )
    } else if temp_ban_warning.is_some() {
        (
            "⚠️ Ban Executed — Stale Temp-Ban Supersede FAILED (Dashboard)",
            Color::RED,
        )
    } else if payload.softban && !unban_failed {
        ("🧹 User Softbanned (Dashboard)", Color::DARK_ORANGE)
    } else if payload.duration_minutes.is_some() {
        ("⏳ User Temporarily Banned (Dashboard)", Color::DARK_RED)
    } else {
        ("🔨 User Banned (Dashboard)", Color::DARK_RED)
    };
    let mut log_card = ModLogCard::new(title, color)
        .field("User", format!("{display_name} (`{}`)", target_id.get()))
        .field(
            "Moderator",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .field("DM Notice", dm_status);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case", format!("#{cid}"));
    }
    if let Some(ts) = temp_ban_until_unix {
        log_card = log_card.field("Expires", format!("<t:{ts}:F> (<t:{ts}:R>)"));
    }
    if let Some(ref warn_msg) = temp_ban_warning {
        log_card = log_card.field("Auto-Unban Warning", warn_msg);
    }
    if let Some(ref lbl) = purge_label {
        log_card = log_card.field("Message Purge", lbl);
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, log_card).await;

    info!(
        user_id = target_id.get(),
        softban = payload.softban,
        by = %staff.username,
        "Banned user via dashboard"
    );

    Ok(Json(BanMemberResponse {
        banned: true,
        softban: payload.softban,
        unban_failed,
        user_id: target_id.get().to_string(),
        dm_sent,
        case_id,
        temp_ban_expires_at,
        temp_ban_warning,
    }))
}

/// Unban a user from the Staff Dashboard.
pub async fn unban_member(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    body: Bytes,
) -> Result<Json<UnbanMemberResponse>, ApiError> {
    let payload: UnbanMemberRequest = if body.is_empty() {
        UnbanMemberRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    verify_actor_ban_permission(&handle, &state, guild_id, &staff, staff_uid)?;

    let cleaned_reason = payload.reason.as_deref().map(strip_nul_bytes);
    let safe_reason = cleaned_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 450))
        .unwrap_or_else(|| "Unbanned via Web Dashboard".to_string());

    let discord_audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    mark_bot_ban_event(&state, gid, target_id.get(), false);
    if let Err(err) = handle
        .http
        .remove_ban(guild_id, target_id, Some(&discord_audit_reason))
        .await
    {
        clear_bot_ban_event(&state, gid, target_id.get(), false);
        if let serenity::Error::Http(ref http_err) = err
            && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
        {
            return Err(ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_banned",
                "That user is not currently banned from this server.",
            ));
        }
        error!(user_id = target_id.get(), error = %err, "Failed to unban user via dashboard");
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected unbanning that user. Verify the bot has Ban Members permission.",
        ));
    }

    let lifted_reason = format!("Unbanned via dashboard: {safe_reason}");
    if let Err(first_err) = db::moderation_cases::mark_temp_ban_lifted(
        &state.pool,
        gid,
        target_id.get(),
        &lifted_reason,
    )
    .await
    {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if let Err(retry_err) = db::moderation_cases::mark_temp_ban_lifted(
            &state.pool,
            gid,
            target_id.get(),
            &lifted_reason,
        )
        .await
        {
            error!(
                guild_id = gid,
                user_id = target_id.get(),
                first_error = %first_err,
                retry_error = %retry_err,
                "Dashboard unban succeeded but marking active temp_bans row lifted failed"
            );
        }
    }

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "unban",
        Some(target_id.get()),
        None,
        staff_uid,
        &format!("{safe_reason} (Dashboard)"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.member_unbanned",
            format!("Unbanned user {}", target_id.get()),
        )
        .target_member(target_id.get(), format!("User {}", target_id.get()))
        .details(serde_json::json!({ "reason": safe_reason })),
    )
    .await;

    let log_card = ModLogCard::new("🔓 User Unbanned (Dashboard)", Color::DARK_GREEN)
        .field(
            "User",
            format!("`{}` (<@{}>)", target_id.get(), target_id.get()),
        )
        .field(
            "Moderator",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, log_card).await;

    info!(
        user_id = target_id.get(),
        by = %staff.username,
        "Unbanned user via dashboard"
    );

    Ok(Json(UnbanMemberResponse {
        unbanned: true,
        user_id: target_id.get().to_string(),
    }))
}

/// List currently banned users for the Moderation -> Bans tab.
pub async fn list_guild_bans(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<BansListQuery>,
) -> Result<Json<GuildBansResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Ok(Json(GuildBansResponse {
            bot_connected: false,
            can_unban: false,
            bans: vec![],
        }));
    };

    let guild_id = GuildId::new(gid);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let can_unban =
        verify_actor_ban_permission(&handle, &state, guild_id, &staff, staff_uid).is_ok();

    let start_after = query
        .after
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            parse_snowflake(s)
                .map(|nz| UserId::new(nz.get()))
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("after: {msg}")))
        })
        .transpose()?;
    let max_results = query.limit.unwrap_or(1_000).clamp(1, 1_000) as usize;
    let page_size: u16 = 200;

    let mut raw_bans = Vec::new();
    let mut cursor = start_after;
    for _ in 0..5 {
        let remaining = max_results.saturating_sub(raw_bans.len());
        if remaining == 0 {
            break;
        }
        let req_count = (remaining as u16).min(page_size).max(1);
        let limit = ::serenity::nonmax::NonMaxU16::new(req_count);
        let pagination = cursor.map(::serenity::http::UserPagination::After);
        let page = handle
            .http
            .get_bans(guild_id, pagination, limit)
            .await
            .map_err(|err| {
                warn!(guild_id = gid, error = %err, "Failed to fetch guild bans from Discord");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not load the server ban list from Discord right now. Verify the bot has Ban Members permission.",
                )
            })?;
        let fetched = page.len();
        if let Some(last) = page.last() {
            cursor = Some(last.user.id);
        }
        raw_bans.extend(page);
        if fetched < req_count as usize {
            break;
        }
    }

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut bans: Vec<GuildBanDto> = raw_bans
        .into_iter()
        .filter(|b| match &needle {
            None => true,
            Some(q) => {
                b.user.id.get().to_string().contains(q)
                    || b.user.name.to_ascii_lowercase().contains(q)
                    || b.user.display_name().to_ascii_lowercase().contains(q)
                    || b.reason
                        .as_deref()
                        .is_some_and(|r| r.to_ascii_lowercase().contains(q))
            }
        })
        .map(|b| GuildBanDto {
            user_id: b.user.id.get().to_string(),
            username: b.user.name.to_string(),
            display_name: b.user.display_name().to_string(),
            avatar_url: b.user.face(),
            reason: b.reason.map(|r| r.to_string()),
        })
        .collect();

    bans.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });

    Ok(Json(GuildBansResponse {
        bot_connected: true,
        can_unban,
        bans,
    }))
}
