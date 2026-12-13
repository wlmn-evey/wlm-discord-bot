use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, EditMember, GuildId, Member, Permissions, RoleId, Timestamp, UserId};
use tracing::{error, info};

use super::default_true;
use super::flags::format_staff_actor;
use crate::api::auth::{ApiError, ModeratorAuth, StaffSession};
use crate::bot::moderation::{
    ModLogCard, check_member_hierarchy_in_guild, resolve_dm_privacy_url, send_mod_log_v2,
    send_timeout_dm_v2,
};
use crate::db;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::{AppState, DiscordHandle};

const MAX_TIMEOUT_MINUTES: i64 = 28 * 24 * 60;
const MAX_28_DAYS_SECS: i64 = 28 * 86_400;

#[derive(Debug, Deserialize)]
pub struct TimeoutMemberRequest {
    pub duration_minutes: i64,
    pub reason: String,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct TimeoutMemberResponse {
    pub timed_out: bool,
    pub user_id: String,
    pub until: String,
    pub dm_sent: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct UntimeoutMemberRequest {
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UntimeoutMemberResponse {
    pub lifted: bool,
    pub user_id: String,
}

fn format_timeout_minutes(minutes: i64) -> String {
    if minutes % 1440 == 0 {
        let d = minutes / 1440;
        if d == 1 {
            "1 day".to_string()
        } else {
            format!("{d} days")
        }
    } else if minutes % 60 == 0 {
        let h = minutes / 60;
        if h == 1 {
            "1 hour".to_string()
        } else {
            format!("{h} hours")
        }
    } else if minutes == 1 {
        "1 minute".to_string()
    } else {
        format!("{minutes} minutes")
    }
}

/// Fetch live member state from Discord HTTP so timeout and approval checks never act on stale cache.
pub(super) async fn fetch_live_member(
    handle: &DiscordHandle,
    guild_id: GuildId,
    target_id: UserId,
) -> Result<Member, ApiError> {
    match guild_id.member(&handle.http, target_id).await {
        Ok(m) => Ok(m),
        Err(serenity::Error::Http(ref e))
            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "That member is no longer in this server.",
            ))
        }
        Err(_) => Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Could not load member details from Discord right now. Please try again.",
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequiredMemberPerm {
    None,
    ModerateMembers,
    KickMembers,
    BanMembers,
    ManageRoles,
}

/// Verify staff-vs-target and bot-vs-target role hierarchy (failing closed on guild cache miss),
/// plus live Discord guild permission checks for `required_perm`.
pub(super) fn verify_member_action_authority(
    handle: &DiscordHandle,
    state: &AppState,
    guild_id: GuildId,
    staff: &StaffSession,
    staff_uid: u64,
    target: &Member,
    required_perm: RequiredMemberPerm,
) -> Result<(), ApiError> {
    if target.user.bot() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "You cannot run this action on a bot.",
        ));
    }

    let bot_id = handle.cache.current_user().id;
    let check = handle.cache.guild(guild_id).map(|guild| {
        if target.user.id == guild.owner_id {
            return Err((StatusCode::FORBIDDEN, "You can't modify the server owner."));
        }
        if required_perm == RequiredMemberPerm::ModerateMembers
            && guild.member_permissions(target).administrator()
        {
            return Err((
                StatusCode::FORBIDDEN,
                "Discord does not allow timing out a server Administrator.",
            ));
        }

        let top_rank = |roles: &[RoleId]| -> (i16, std::cmp::Reverse<u64>) {
            roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
                })
                .max()
                .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
        };

        let target_rank = top_rank(&target.roles);
        let bot_rank = guild
            .members
            .get(&bot_id)
            .map(|bm| top_rank(&bm.roles))
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
        if bot_rank <= target_rank {
            return Err((
                StatusCode::FORBIDDEN,
                "The bot's highest role must be above this member's roles to perform that action.",
            ));
        }

        if staff_uid > 0 {
            let actor_id = UserId::new(staff_uid);
            let is_bot_owner = state.config.bot_owner_ids.contains(&staff_uid);
            if required_perm != RequiredMemberPerm::None && !is_bot_owner {
                let Some(actor_member) = guild.members.get(&actor_id) else {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "Could not verify your live server permissions right now.",
                    ));
                };
                let perms = guild.member_permissions(actor_member);
                let (needed_flag, err_msg) = match required_perm {
                    RequiredMemberPerm::ModerateMembers => (
                        Permissions::MODERATE_MEMBERS,
                        "Discord's Moderate Members or Administrator permission is required to time out members.",
                    ),
                    RequiredMemberPerm::KickMembers => (
                        Permissions::KICK_MEMBERS,
                        "Discord's Kick Members or Administrator permission is required to kick members.",
                    ),
                    RequiredMemberPerm::BanMembers => (
                        Permissions::BAN_MEMBERS,
                        "Discord's Ban Members or Administrator permission is required to ban members.",
                    ),
                    RequiredMemberPerm::ManageRoles => (
                        Permissions::MANAGE_ROLES,
                        "Discord's Manage Roles or Administrator permission is required to manage member roles.",
                    ),
                    RequiredMemberPerm::None => (Permissions::empty(), ""),
                };
                let has_perm = guild.owner_id == actor_member.user.id
                    || perms.administrator()
                    || perms.contains(needed_flag);
                if !has_perm {
                    return Err((StatusCode::FORBIDDEN, err_msg));
                }
            }
            if let Err(msg) = check_member_hierarchy_in_guild(
                &guild,
                actor_id,
                target,
                &state.config.bot_owner_ids,
            ) {
                return Err((StatusCode::FORBIDDEN, msg));
            }
        } else if !staff.capabilities.can_moderate() {
            return Err((StatusCode::FORBIDDEN, "Moderator permissions required."));
        }
        Ok(())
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

/// Apply a Discord timeout (1 minute to 28 days) to a guild member from the Dashboard.
pub async fn timeout_member(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<TimeoutMemberRequest>,
) -> Result<Json<TimeoutMemberResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    if !(1..=MAX_TIMEOUT_MINUTES).contains(&payload.duration_minutes) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Timeout duration must be between 1 minute and 28 days.",
        ));
    }
    let trimmed_reason = payload.reason.trim();
    if trimmed_reason.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Please include a reason for the timeout.",
        ));
    }
    let safe_reason = normalize_reason(trimmed_reason, 450);

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::ModerateMembers,
    )?;

    let total_secs = (payload.duration_minutes * 60).min(MAX_28_DAYS_SECS - 30);
    let until_dt = Utc::now() + Duration::seconds(total_secs);
    let until_unix = until_dt.timestamp();
    let until_ts = Timestamp::from_unix_timestamp(until_unix).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to compute timeout timestamp.",
        )
    })?;

    guild_id
        .edit_member(
            &handle.http,
            target_id,
            EditMember::new()
                .disable_communication_until(until_ts)
                .audit_log_reason(&safe_reason),
        )
        .await
        .map_err(|err| {
            error!(user_id = uid_nz.get(), error = %err, "Failed to timeout member via dashboard");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected the timeout. Verify the bot has Moderate Members permission and sits above this member's roles.",
            )
        })?;

    let human_dur = format_timeout_minutes(payload.duration_minutes);
    let guild_name = handle
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let case_id = db::moderation::record_case(
        &state.pool,
        gid,
        "timeout",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &format!("{human_dur} (Dashboard): {safe_reason}"),
        "conduct",
        db::moderation::default_severity_weight("timeout"),
        Some(payload.duration_minutes),
    )
    .await
    .ok();
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.member_timed_out",
            format!("Timed out {} for {human_dur}", target_member.display_name()),
        )
        .target_member(uid_nz.get(), target_member.display_name())
        .details(serde_json::json!({
            "case_id": case_id,
            "duration_minutes": payload.duration_minutes,
            "reason": safe_reason,
        })),
    )
    .await;

    let dm_sent = if payload.dm_user {
        let privacy_url = resolve_dm_privacy_url(&state, gid).await;
        send_timeout_dm_v2(
            &handle.http,
            target_id,
            &guild_name,
            &human_dur,
            until_unix,
            &safe_reason,
            privacy_url.as_deref(),
            case_id,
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

    let mut log_card = ModLogCard::new("🔇 Member Timed Out (Dashboard)", Color::ORANGE)
        .field("Member", format!("<@{}>", uid_nz.get()))
        .field("Duration", format!("{human_dur} (ends <t:{until_unix}:R>)"))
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
        user_id = uid_nz.get(),
        minutes = payload.duration_minutes,
        by = %staff.username,
        "Timed out member via dashboard"
    );

    Ok(Json(TimeoutMemberResponse {
        timed_out: true,
        user_id: uid_nz.get().to_string(),
        until: until_dt.to_rfc3339(),
        dm_sent,
    }))
}

/// Lift an active Discord timeout from a guild member via the Dashboard.
pub async fn untimeout_member(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    body: Bytes,
) -> Result<Json<UntimeoutMemberResponse>, ApiError> {
    let payload: UntimeoutMemberRequest = if body.is_empty() {
        UntimeoutMemberRequest::default()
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
    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::ModerateMembers,
    )?;

    let is_timed_out = target_member
        .communication_disabled_until
        .is_some_and(|ts| ts.unix_timestamp() > Utc::now().timestamp());
    if !is_timed_out {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "not_timed_out",
            "This member is not currently timed out.",
        ));
    }

    let safe_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 450))
        .unwrap_or_else(|| "Timeout lifted early via dashboard".to_string());

    guild_id
        .edit_member(
            &handle.http,
            target_id,
            EditMember::new()
                .enable_communication()
                .audit_log_reason(&safe_reason),
        )
        .await
        .map_err(|err| {
            error!(user_id = uid_nz.get(), error = %err, "Failed to lift timeout via dashboard");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected lifting the timeout. Check bot permissions and role hierarchy.",
            )
        })?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "untimeout",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_reason,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.member_untimed_out",
            format!("Lifted timeout on {}", target_member.display_name()),
        )
        .target_member(uid_nz.get(), target_member.display_name())
        .details(serde_json::json!({ "reason": safe_reason })),
    )
    .await;

    let log_card = ModLogCard::new("🔊 Member Timeout Lifted (Dashboard)", Color::DARK_GREEN)
        .field("Member", format!("<@{}>", uid_nz.get()))
        .field(
            "Moderator",
            format_staff_actor(&staff.display_name, staff_uid),
        )
        .block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, log_card).await;

    info!(user_id = uid_nz.get(), by = %staff.username, "Lifted member timeout via dashboard");
    Ok(Json(UntimeoutMemberResponse {
        lifted: true,
        user_id: uid_nz.get().to_string(),
    }))
}
