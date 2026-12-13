use std::collections::HashSet;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{
    ChannelId, ChannelType, CreateAllowedMentions, GuildId, Member, Permissions, RoleId, UserId,
};
use tracing::{error, info, warn};

use super::{internal_db_error, parse_optional_snowflake};
use crate::api::auth::{ApiError, StaffSession, WelcomeWagonAuth};
use crate::bot::moderation::{check_member_hierarchy_in_guild, member_is_staff_moderator};
use crate::bot::ui::v2_channel_message;
use crate::bot::welcome_wagon::{
    GraduationInFlightGuard, build_batch_graduation_celebration_v2,
    build_graduation_celebration_v2, member_has_welcome_wagon_permission_with_config,
};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::parse_snowflake;
use crate::state::{AppState, DiscordHandle};

#[derive(Debug, Deserialize, Default)]
pub struct GraduateMemberRequest {
    #[serde(default)]
    pub announce: bool,
    pub channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GraduateResponse {
    pub status: String,
    pub user_id: String,
    pub announced: bool,
}

#[derive(Debug, Deserialize)]
pub struct BatchGraduateRequest {
    pub user_ids: Vec<String>,
    #[serde(default)]
    pub announce: bool,
    pub channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchGraduateResponse {
    pub graduated: Vec<String>,
    pub queued: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
    pub announced: bool,
}

#[derive(Debug, Serialize)]
pub struct UngraduateResponse {
    pub status: String,
    pub user_id: String,
}

async fn resolve_announcement_channel(
    handle: &DiscordHandle,
    state: &AppState,
    guild_id: GuildId,
    staff_uid: Option<u64>,
    requested_channel_id: Option<&str>,
) -> Result<ChannelId, ApiError> {
    let explicit = parse_optional_snowflake(requested_channel_id, "channel_id")?;
    let cid_raw = match explicit {
        Some(id) => id,
        None => {
            let gcfg = state.guild_config(guild_id.get()).await;
            let fallback = gcfg
                .welcome_celebration_channel_id
                .or(gcfg.welcome_wagon_report_channel_id);
            fallback.ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Choose a channel to post the graduation celebration in.",
                )
            })?
        }
    };

    let channel_id = ChannelId::new(cid_raw);
    let bot_id = handle.cache.current_user().id;
    let check = handle.cache.guild(guild_id).map(|g| {
        let Some(ch) = g.viewable_channels.get(&channel_id) else {
            return Err((
                StatusCode::BAD_REQUEST,
                "That announcement channel was not found or cannot be viewed by the bot.",
            ));
        };
        if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Celebrations can only be posted in text or announcement channels.",
            ));
        }
        if let Some(bot_member) = g.members.get(&bot_id) {
            let bot_perms = g.user_permissions_in(ch, bot_member);
            if !bot_perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "The bot needs View Channel and Send Messages permission in that channel.",
                ));
            }
        }
        // Verify the requesting staff member can actually view and send in the chosen channel
        // so volunteers cannot post celebration pings into restricted channels like #rules or #mod-log.
        if let Some(uid) = staff_uid
            && !state.config.bot_owner_ids.contains(&uid)
        {
            let Some(actor) = g.members.get(&UserId::new(uid)) else {
                return Err((
                    StatusCode::FORBIDDEN,
                    "Could not verify your permissions in that channel right now.",
                ));
            };
            let perms = g.user_permissions_in(ch, actor);
            let can_post = g.owner_id == actor.user.id
                || perms.administrator()
                || perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES);
            if !can_post {
                return Err((
                    StatusCode::FORBIDDEN,
                    "You can only post graduation celebrations in channels you have permission to message in.",
                ));
            }
        }
        Ok(())
    });

    match check {
        Some(Ok(())) => Ok(channel_id),
        Some(Err((status, msg))) => Err(ApiError::new(status, msg)),
        // Fail closed when guild cache is unavailable so arbitrary channel IDs can never be targeted.
        None => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel list is temporarily unavailable. Please try again in a moment.",
        )),
    }
}

/// Verify non-bot, non-self, non-staff, and Discord role hierarchy constraints before
/// modifying a member's `New In Town` role via the Welcome Wagon dashboard routes.
#[allow(clippy::too_many_arguments)]
fn verify_welcome_wagon_target_authority(
    handle: &DiscordHandle,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
    guild_id: GuildId,
    nit_role_id: RoleId,
    staff: &StaffSession,
    staff_uid: Option<u64>,
    target: &Member,
    allow_admin_on_staff: bool,
) -> Result<(), ApiError> {
    if target.user.bot() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Bots cannot be placed in or graduated from New In Town.",
        ));
    }

    if staff_uid == Some(target.user.id.get()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot modify your own New In Town status.",
        ));
    }

    let is_bot_owner = staff_uid.is_some_and(|id| state.config.bot_owner_ids.contains(&id));
    let target_is_staff = member_is_staff_moderator(&handle.cache, guild_id, target, state, gcfg)
        || member_has_welcome_wagon_permission_with_config(
            &handle.cache,
            guild_id,
            target,
            state,
            gcfg,
        );

    let bot_id = handle.cache.current_user().id;
    let check = handle.cache.guild(guild_id).map(|guild| {
        if target.user.id == guild.owner_id {
            return Err((
                StatusCode::FORBIDDEN,
                "You cannot change New In Town status for the server owner.",
            ));
        }

        let target_is_admin_or_staff =
            target_is_staff || guild.member_permissions(target).administrator();
        if target_is_admin_or_staff {
            if !allow_admin_on_staff {
                return Err((
                    StatusCode::FORBIDDEN,
                    "Staff members cannot be returned to the New In Town program.",
                ));
            }
            if !staff.capabilities.is_admin && !is_bot_owner {
                return Err((
                    StatusCode::FORBIDDEN,
                    "Only admins can graduate staff members from New In Town.",
                ));
            }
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

        if let Some(nit_role) = guild.roles.get(&nit_role_id) {
            let nit_rank = (nit_role.position, std::cmp::Reverse(nit_role.id.get()));
            let bot_rank = guild
                .members
                .get(&bot_id)
                .map(|bm| top_rank(&bm.roles))
                .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
            if bot_rank <= nit_rank {
                return Err((
                    StatusCode::FORBIDDEN,
                    "The bot's highest role must be above the New In Town role.",
                ));
            }
        }

        if let Some(actor_raw) = staff_uid {
            if let Err(msg) = check_member_hierarchy_in_guild(
                &guild,
                UserId::new(actor_raw),
                target,
                &state.config.bot_owner_ids,
            ) {
                return Err((StatusCode::FORBIDDEN, msg));
            }
        } else if !staff.capabilities.is_admin {
            return Err((
                StatusCode::FORBIDDEN,
                "Could not verify your live server role hierarchy right now.",
            ));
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

/// Check whether `user_id` is a known non-staff server member in local PostgreSQL tables before
/// allowing offline graduation queueing while the Discord bot is disconnected.
async fn verify_offline_graduation_candidate(
    state: &AppState,
    guild_id_raw: u64,
    user_id: u64,
    staff: &StaffSession,
    staff_uid: Option<u64>,
) -> Result<(), ApiError> {
    if staff_uid == Some(user_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot graduate yourself.",
        ));
    }

    let known: bool = sqlx::query_scalar(
        r#"
        SELECT (
            EXISTS (SELECT 1 FROM users WHERE guild_id = $1 AND user_id = $2)
            OR EXISTS (SELECT 1 FROM activity WHERE guild_id = $1 AND user_id = $2)
            OR EXISTS (SELECT 1 FROM welcome_queue_items WHERE guild_id = $1 AND user_id = $2)
        )
        "#,
    )
    .bind(guild_id_raw as i64)
    .bind(user_id as i64)
    .fetch_one(&state.pool)
    .await
    .map_err(|err| internal_db_error("verify_offline_graduation_candidate", err))?;

    if !known {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is offline and that user ID cannot be verified as a server member.",
        ));
    }

    let is_bot_owner = staff_uid.is_some_and(|id| state.config.bot_owner_ids.contains(&id));
    if !staff.capabilities.is_admin && !is_bot_owner {
        let target_known_staff: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1
                FROM session_guild_access sga
                JOIN sessions s ON s.id = sga.session_id
                WHERE s.user_id = $1
                  AND sga.guild_id = $2
                  AND (sga.is_admin OR sga.is_moderator OR sga.is_welcome_wagon)
            )
            "#,
        )
        .bind(user_id as i64)
        .bind(guild_id_raw as i64)
        .fetch_one(&state.pool)
        .await
        .map_err(|err| internal_db_error("verify_offline_graduation_staff_check", err))?;
        if target_known_staff {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Only admins can graduate staff members from New In Town.",
            ));
        }
    }

    Ok(())
}

pub async fn graduate_member(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    body: Bytes,
) -> Result<Json<GraduateResponse>, ApiError> {
    graduate_member_inner(staff, state, user_id_str, body, true).await
}

async fn graduate_member_inner(
    staff: StaffSession,
    state: AppState,
    user_id_str: String,
    body: Bytes,
    record_audit: bool,
) -> Result<Json<GraduateResponse>, ApiError> {
    let payload: GraduateMemberRequest = if body.is_empty() {
        GraduateMemberRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let user_id_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let user_id = user_id_nz.get();

    let guild_id_raw = staff.require_guild_id()?;
    super::require_live_member_actions(&state, guild_id_raw).await?;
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

    let _in_flight_guard =
        GraduationInFlightGuard::try_acquire(guild_id_raw, user_id).ok_or_else(|| {
            ApiError::with_code(
                StatusCode::CONFLICT,
                "graduation_in_flight",
                "This member is already being graduated.",
            )
        })?;

    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let role_id = RoleId::new(role_id_raw);

    let handle = state.discord_handle().await;
    if let Some(handle) = handle {
        let guild_id = GuildId::new(guild_id_raw);
        let announce_channel = if payload.announce {
            Some(
                resolve_announcement_channel(
                    &handle,
                    &state,
                    guild_id,
                    staff_uid,
                    payload.channel_id.as_deref(),
                )
                .await?,
            )
        } else {
            None
        };

        let target_uid = UserId::new(user_id_nz.get());
        let member = match guild_id.member(&handle.http, target_uid).await {
            Ok(m) => m,
            Err(serenity::Error::Http(ref http_err))
                if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                let _ =
                    db::graduations::remove_from_queue(&state.pool, guild_id_raw, user_id as i64)
                        .await;
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "Member was not found in the server.",
                ));
            }
            Err(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not verify member roles with Discord right now.",
                ));
            }
        };

        verify_welcome_wagon_target_authority(
            &handle, &state, &gcfg, guild_id, role_id, &staff, staff_uid, &member, true,
        )?;

        let has_nit = member.roles.contains(&role_id);
        let display_name = member.display_name().to_string();
        let avatar_url = member.face();
        if !has_nit {
            let _ =
                db::graduations::remove_from_queue(&state.pool, guild_id_raw, user_id as i64).await;
            return Err(ApiError::with_code(
                StatusCode::CONFLICT,
                "not_in_program",
                "This member is no longer in the New In Town program.",
            ));
        }

        let reason = format!("Graduated via Web Dashboard by {}", staff.display_name);
        handle
            .http
            .remove_member_role(guild_id, target_uid, role_id, Some(&reason))
            .await
            .map_err(|err| {
                if let serenity::Error::Http(ref http_err) = err
                    && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
                {
                    return ApiError::new(
                        StatusCode::NOT_FOUND,
                        "Member was not found in the server.",
                    );
                }
                error!(user_id, error = %err, "Failed to remove New In Town role via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected role removal. Verify bot permissions and role hierarchy.",
                )
            })?;

        let _ = db::graduations::remove_from_queue(&state.pool, guild_id_raw, user_id as i64).await;
        let _ = db::onboarding::welcome_queue::mark_welcome_graduated(
            &state.pool,
            guild_id_raw,
            user_id,
        )
        .await;
        let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
            &state.pool,
            guild_id_raw,
            user_id,
            "cancelled",
        )
        .await;
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id_raw,
            "graduate",
            Some(user_id),
            announce_channel.map(|c| c.get()),
            staff_uid.unwrap_or(0),
            &reason,
        )
        .await;
        if record_audit {
            db::admin_audit::record(
                &state.pool,
                super::audit_log::staff_audit_entry(
                    &staff,
                    guild_id_raw,
                    db::admin_audit::AuditCategory::Onboarding,
                    "onboarding.member_graduated",
                    "Graduated member from New In Town",
                )
                .target_member(user_id, &display_name)
                .details(serde_json::json!({ "announced": payload.announce })),
            )
            .await;
        }

        let mut announced = false;
        if let Some(cid) = announce_channel {
            let card = build_graduation_celebration_v2(target_uid, &display_name, avatar_url, None);
            match cid
                .widen()
                .send_message(
                    &handle.http,
                    v2_channel_message(card, CreateAllowedMentions::new().users(vec![target_uid])),
                )
                .await
            {
                Ok(_) => announced = true,
                Err(err) => {
                    warn!(channel_id = cid.get(), user_id, error = %err, "Failed to post dashboard graduation celebration");
                }
            }
        }

        info!(user_id, by = %staff.username, announced, "Graduated member immediately via dashboard API");
        return Ok(Json(GraduateResponse {
            status: "graduated".to_string(),
            user_id: user_id.to_string(),
            announced,
        }));
    }

    verify_offline_graduation_candidate(&state, guild_id_raw, user_id, &staff, staff_uid).await?;

    let inserted =
        db::graduations::enqueue_graduation(&state.pool, guild_id_raw, user_id, staff_uid)
            .await
            .map_err(|err| internal_db_error("enqueue_graduation", err))?;
    if record_audit && inserted {
        db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &staff,
                guild_id_raw,
                db::admin_audit::AuditCategory::Onboarding,
                "onboarding.member_graduated",
                "Queued member graduation",
            )
            .target_member(user_id, format!("User {user_id}"))
            .details(serde_json::json!({ "queued": true })),
        )
        .await;
    }

    Ok(Json(GraduateResponse {
        status: if inserted { "queued" } else { "already_queued" }.to_string(),
        user_id: user_id.to_string(),
        announced: false,
    }))
}

pub async fn graduate_members_batch(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Json(payload): Json<BatchGraduateRequest>,
) -> Result<Json<BatchGraduateResponse>, ApiError> {
    if payload.user_ids.is_empty() || payload.user_ids.len() > 50 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Provide between 1 and 50 user IDs to graduate.",
        ));
    }

    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;
    if !gcfg.welcome_wagon_ready() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Welcome Wagon is not enabled or its required roles are not configured for this server yet.",
        ));
    }
    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let handle = state.discord_handle().await;
    let announce_channel = if payload.announce {
        if let Some(h) = &handle {
            Some(
                resolve_announcement_channel(
                    h,
                    &state,
                    GuildId::new(gid),
                    staff_uid,
                    payload.channel_id.as_deref(),
                )
                .await?,
            )
        } else {
            None
        }
    } else {
        None
    };

    let mut seen: HashSet<u64> = HashSet::with_capacity(payload.user_ids.len());
    let mut graduated = Vec::new();
    let mut queued = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();

    for uid_str in payload.user_ids {
        let trimmed = uid_str.trim().to_string();
        let Ok(nz) = parse_snowflake(&trimmed) else {
            failed.push(trimmed);
            continue;
        };
        let canonical = nz.get().to_string();
        if !seen.insert(nz.get()) {
            skipped.push(canonical);
            continue;
        }
        match graduate_member_inner(
            staff.clone(),
            state.clone(),
            canonical.clone(),
            Bytes::new(),
            false,
        )
        .await
        {
            Ok(Json(res)) => match res.status.as_str() {
                "graduated" => graduated.push(res.user_id),
                "queued" | "already_queued" => queued.push(res.user_id),
                _ => skipped.push(res.user_id),
            },
            Err(err) if err.code == Some("live_member_actions_paused") => failed.push(canonical),
            Err(err) if err.status == StatusCode::CONFLICT => skipped.push(canonical),
            Err(_) => failed.push(canonical),
        }
    }

    let mut announced = false;
    if let (Some(cid), Some(h)) = (announce_channel, &handle)
        && !graduated.is_empty()
        && super::require_live_member_actions(&state, gid)
            .await
            .is_ok()
    {
        let guild_id = GuildId::new(gid);
        let mut grad_entries: Vec<(UserId, String)> = Vec::with_capacity(graduated.len());
        for id_str in &graduated {
            let Ok(nz) = parse_snowflake(id_str) else {
                continue;
            };
            let uid = UserId::new(nz.get());
            let cached_name = h
                .cache
                .guild(guild_id)
                .and_then(|g| g.members.get(&uid).map(|m| m.display_name().to_string()));
            let name = match cached_name {
                Some(n) => n,
                None => guild_id
                    .member(&h.http, uid)
                    .await
                    .map(|m| m.display_name().to_string())
                    .unwrap_or_else(|_| format!("Member {}", nz.get())),
            };
            grad_entries.push((uid, name));
        }
        if !grad_entries.is_empty() {
            let user_mentions: Vec<UserId> = grad_entries.iter().map(|(u, _)| *u).collect();
            let card = build_batch_graduation_celebration_v2(&grad_entries, None);
            match cid
                .widen()
                .send_message(
                    &h.http,
                    v2_channel_message(card, CreateAllowedMentions::new().users(user_mentions)),
                )
                .await
            {
                Ok(_) => announced = true,
                Err(err) => {
                    warn!(channel_id = cid.get(), error = %err, "Failed to post batch graduation celebration");
                }
            }
        }
    }

    if !graduated.is_empty() || !queued.is_empty() {
        db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &staff,
                gid,
                db::admin_audit::AuditCategory::Onboarding,
                "onboarding.batch_graduated",
                format!(
                    "Batch graduated {} member(s) (queued={}, skipped={}, failed={})",
                    graduated.len(),
                    queued.len(),
                    skipped.len(),
                    failed.len()
                ),
            )
            .target(
                db::admin_audit::AuditTargetType::Guild,
                gid,
                "Welcome Wagon",
            )
            .details(serde_json::json!({
                "graduated_count": graduated.len(),
                "queued_count": queued.len(),
                "skipped_count": skipped.len(),
                "failed_count": failed.len(),
                "announced": announced,
            })),
        )
        .await;
    }

    Ok(Json(BatchGraduateResponse {
        graduated,
        queued,
        skipped,
        failed,
        announced,
    }))
}

/// Undo a graduation and place an approved member back into the New In Town program.
pub async fn ungraduate_member(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<UngraduateResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let user_id = uid_nz.get();

    let guild_id_raw = staff.require_guild_id()?;
    super::require_live_member_actions(&state, guild_id_raw).await?;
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
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(guild_id_raw);
    let target_id = UserId::new(user_id);
    let role_id = RoleId::new(role_id_raw);

    let member = guild_id
        .member(&handle.http, target_id)
        .await
        .map_err(|err| {
            if let serenity::Error::Http(ref http_err) = err
                && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
            {
                return ApiError::new(StatusCode::NOT_FOUND, "Member was not found in the server.");
            }
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Could not verify member with Discord right now.",
            )
        })?;

    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    verify_welcome_wagon_target_authority(
        &handle, &state, &gcfg, guild_id, role_id, &staff, staff_uid, &member, false,
    )?;

    if gcfg
        .approval_unapproved_role_id
        .is_some_and(|ur| member.roles.contains(&RoleId::new(ur)))
    {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "still_unapproved",
            "This member is still in the waiting room and needs to be approved first.",
        ));
    }
    if member.roles.contains(&role_id) {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_in_program",
            "This member is already in the New In Town program.",
        ));
    }

    crate::bot::approval::check_onboarding_grant(&handle.cache, guild_id, role_id, &gcfg)
        .map_err(|reason| ApiError::new(StatusCode::FORBIDDEN, reason))?;
    let reason = format!(
        "Returned to New In Town via Web Dashboard by {}",
        staff.display_name
    );
    handle
        .http
        .add_member_role(guild_id, target_id, role_id, Some(&reason))
        .await
        .map_err(|err| {
            error!(user_id, error = %err, "Failed to re-add New In Town role via API");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected adding the New In Town role. Verify bot permissions and role hierarchy.",
            )
        })?;

    let _ = db::graduations::remove_from_queue(&state.pool, guild_id_raw, user_id as i64).await;
    let _ =
        db::onboarding::welcome_queue::mark_welcome_ungraduated(&state.pool, guild_id_raw, user_id)
            .await;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id_raw,
        "ungraduate",
        Some(user_id),
        None,
        staff_uid,
        &reason,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            guild_id_raw,
            db::admin_audit::AuditCategory::Onboarding,
            "onboarding.member_ungraduated",
            "Returned member to New In Town",
        )
        .target_member(user_id, member.display_name()),
    )
    .await;

    info!(user_id, by = %staff.username, "Ungraduated member via dashboard API");
    Ok(Json(UngraduateResponse {
        status: "ungraduated".to_string(),
        user_id: user_id.to_string(),
    }))
}
