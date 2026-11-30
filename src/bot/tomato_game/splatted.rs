use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Color, EditRole, Guild, GuildId, Permissions, Role, RoleId, UserId};
use tracing::{info, warn};

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::ui::{button_row, container, divider, safe_v2_text, text};
use crate::bot::{BotContext, BotError};
use crate::config::AppConfig;
use crate::db;
use crate::db::tomato::SPLATTED_DURATION_SECS;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::ensure_configured_guild;

pub const DEFAULT_SPLATTED_ROLE_NAME: &str = "🍅 Splatted";

/// Verify a Discord role is safe to use as a temporary cosmetic `🍅 Splatted` badge:
/// must not be `@everyone`, must not be managed/integration-owned, must not be a configured
/// staff or onboarding role, must carry zero privileged permissions, and must sit strictly
/// below the bot's highest role.
pub fn validate_cosmetic_splatted_role(
    guild: &Guild,
    bot_id: UserId,
    role: &Role,
    config: &AppConfig,
) -> Result<(), &'static str> {
    let rid = role.id.get();
    if rid == guild.id.get() || role.managed() {
        return Err("Pick a regular cosmetic server role (not @everyone or an integration role).");
    }
    let reserved_role = config.approval_member_role_id == Some(rid)
        || config.approval_unapproved_role_id == Some(rid)
        || config.welcome_wagon_role_id == Some(rid)
        || config.welcome_new_in_town_role_id == Some(rid)
        || config.flag_moderator_role_ids.contains(&rid);
    if reserved_role {
        return Err(
            "That role is used for server staff or onboarding access. Pick a separate cosmetic role for Splatted.",
        );
    }
    let dangerous = Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::MANAGE_CHANNELS
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_MESSAGES
        | Permissions::MENTION_EVERYONE
        | Permissions::MANAGE_WEBHOOKS
        | Permissions::VIEW_AUDIT_LOG
        | Permissions::MANAGE_THREADS
        | Permissions::MANAGE_NICKNAMES
        | Permissions::MUTE_MEMBERS
        | Permissions::DEAFEN_MEMBERS
        | Permissions::MOVE_MEMBERS
        | Permissions::MANAGE_EVENTS
        | Permissions::MANAGE_GUILD_EXPRESSIONS;
    if role.permissions.intersects(dangerous) {
        return Err(
            "For safety, the Splatted role can't have moderation, admin, or management permissions. Pick a cosmetic role with no special permissions.",
        );
    }
    let bot_top = guild
        .members
        .get(&bot_id)
        .and_then(|bm| {
            bm.roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                })
                .max()
        })
        .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
    let target_rank = (role.position, std::cmp::Reverse(rid));
    if bot_top <= target_rank {
        return Err(
            "My highest role needs to sit above the Splatted role so I can add and remove it.",
        );
    }
    Ok(())
}

/// Resolve the configured cosmetic `🍅 Splatted` role, or auto-find / auto-create it once if
/// never configured (respecting explicit admin clearing in `cleared_fields`).
/// Fails closed (returns `None`) on transient SQLite read errors so duplicates are never created.
async fn resolve_or_create_splatted_role(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
) -> Option<RoleId> {
    let settings = match db::settings::get_guild_settings(&state.pool, guild_id.get()).await {
        Ok(s) => s,
        Err(err) => {
            warn!(error = %err, "Failed to read guild settings for 🍅 Splatted role; skipping");
            return None;
        }
    };
    if let Some(ref s) = settings {
        if s.is_field_cleared("tomato_splatted_role_id") {
            return None;
        }
        if let Some(raw) = s.tomato_splatted_role_id.and_then(from_db_id) {
            let rid = RoleId::new(raw.get());
            let bot_id = cache.current_user().id;
            let valid = cache.guild(guild_id).is_some_and(|g| {
                g.roles.get(&rid).is_some_and(|r| {
                    validate_cosmetic_splatted_role(&g, bot_id, r, &state.config).is_ok()
                })
            });
            return valid.then_some(rid);
        }
    }

    // Serialize one-time auto-find / auto-creation so simultaneous splats never create duplicate roles.
    let _guard = state.splatted_role_lock.lock().await;

    // Re-check DB under lock in case another task just created and saved it.
    let bot_id = cache.current_user().id;
    let fresh_settings = match db::settings::get_guild_settings(&state.pool, guild_id.get()).await {
        Ok(s) => s,
        Err(err) => {
            warn!(error = %err, "Failed to re-read guild settings under splatted_role_lock");
            return None;
        }
    };
    if let Some(s) = fresh_settings {
        if s.is_field_cleared("tomato_splatted_role_id") {
            return None;
        }
        if let Some(raw) = s.tomato_splatted_role_id.and_then(from_db_id) {
            let rid = RoleId::new(raw.get());
            let valid = cache.guild(guild_id).is_some_and(|g| {
                g.roles.get(&rid).is_some_and(|r| {
                    validate_cosmetic_splatted_role(&g, bot_id, r, &state.config).is_ok()
                })
            });
            return valid.then_some(rid);
        }
    }

    // Check if a safe `🍅 Splatted` role already exists in the guild cache.
    let existing_safe = cache.guild(guild_id).and_then(|g| {
        g.roles
            .iter()
            .find(|r| {
                r.name.eq_ignore_ascii_case(DEFAULT_SPLATTED_ROLE_NAME)
                    && validate_cosmetic_splatted_role(&g, bot_id, r, &state.config).is_ok()
            })
            .map(|r| r.id)
    });
    if let Some(rid) = existing_safe {
        let _ = db::settings::set_tomato_splatted_role_id(
            &state.pool,
            guild_id.get(),
            Some(rid.get()),
            false,
        )
        .await;
        return Some(rid);
    }

    // Otherwise auto-create a safe, non-hoisted cosmetic `🍅 Splatted` role once.
    match guild_id
        .create_role(
            http,
            EditRole::new()
                .name(DEFAULT_SPLATTED_ROLE_NAME)
                .colour(Color::from_rgb(239, 68, 68))
                .permissions(Permissions::empty())
                .hoist(false)
                .mentionable(false),
        )
        .await
    {
        Ok(role) => {
            info!(
                guild_id = guild_id.get(),
                role_id = role.id.get(),
                "Auto-created cosmetic 🍅 Splatted role for Tomato Game"
            );
            let _ = db::settings::set_tomato_splatted_role_id(
                &state.pool,
                guild_id.get(),
                Some(role.id.get()),
                false,
            )
            .await;
            Some(role.id)
        }
        Err(err) => {
            warn!(
                guild_id = guild_id.get(),
                error = %err,
                "Could not auto-create 🍅 Splatted role (check Manage Roles permission)"
            );
            None
        }
    }
}

/// Mark a member as visibly `🍅 SPLATTED` for 30 minutes and assign the cosmetic `🍅 Splatted` role.
/// Returns `Some(until_unix)` if marked, or `None` if the member switched to Basil-Only / Opted Out
/// mid-throw (or on DB failure).
pub(super) async fn apply_splatted_status(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
) -> Option<i64> {
    let until = Utc::now() + chrono::Duration::seconds(SPLATTED_DURATION_SECS);
    let until_iso = until.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    match db::tomato::mark_user_splatted(&state.pool, user_id.get(), &until_iso).await {
        Ok(true) => {}
        Ok(false) => return None,
        Err(err) => {
            warn!(user_id = user_id.get(), error = %err, "Failed to persist splatted_until");
            return None;
        }
    }

    if let Some(role_id) = resolve_or_create_splatted_role(http, cache, state, guild_id).await {
        let already_has = cache.guild(guild_id).is_some_and(|g| {
            g.members
                .get(&user_id)
                .is_some_and(|m| m.roles.contains(&role_id))
        });
        if !already_has
            && let Err(err) = http
                .add_member_role(
                    guild_id,
                    user_id,
                    role_id,
                    Some("Splatted in the Tomato Game (temporary 30m role)."),
                )
                .await
        {
            warn!(
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Could not add 🍅 Splatted role to member"
            );
        }
    }

    Some(until.timestamp())
}

enum RemoveCheck {
    Proceed,
    Done,
    RetryLater,
}

#[allow(clippy::too_many_arguments)]
async fn remove_role_if_safe(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    role_id: RoleId,
    user_id: UserId,
    check_cached_member_has_role: bool,
    audit_reason: &str,
) -> bool {
    let bot_id = cache.current_user().id;
    let check = match cache.guild(guild_id) {
        None => RemoveCheck::RetryLater,
        Some(g) => {
            if !g.members.contains_key(&bot_id) {
                RemoveCheck::RetryLater
            } else {
                match g.roles.get(&role_id) {
                    None => RemoveCheck::Done,
                    Some(role) => {
                        let invalid_role =
                            validate_cosmetic_splatted_role(&g, bot_id, role, &state.config)
                                .is_err();
                        let already_removed = check_cached_member_has_role
                            && g.members
                                .get(&user_id)
                                .is_some_and(|m| !m.roles.contains(&role_id));
                        if invalid_role || already_removed {
                            RemoveCheck::Done
                        } else {
                            RemoveCheck::Proceed
                        }
                    }
                }
            }
        }
    };
    match check {
        RemoveCheck::Done => return true,
        RemoveCheck::RetryLater => return false,
        RemoveCheck::Proceed => {}
    }

    match http
        .remove_member_role(guild_id, user_id, role_id, Some(audit_reason))
        .await
    {
        Ok(()) => true,
        Err(serenity::Error::Http(ref http_err)) if matches!(http_err.status_code(), Some(s) if s.as_u16() == 404 || s.as_u16() == 403) =>
        {
            warn!(
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %http_err,
                "Permanent error removing 🍅 Splatted role; clearing DB record"
            );
            true
        }
        Err(err) => {
            warn!(
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Transient error removing 🍅 Splatted role; will retry"
            );
            false
        }
    }
}

/// Remove the configured cosmetic `🍅 Splatted` role from a member (never auto-creates).
/// Returns `true` if cleared cleanly (or role/member no longer exists), or `false` on transient
/// cache/DB/Discord failure so the background sweeper retries on its next tick.
pub(super) async fn clear_splatted_role(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
    check_cached_member_has_role: bool,
) -> bool {
    let settings = match db::settings::get_guild_settings(&state.pool, guild_id.get()).await {
        Ok(Some(s)) => s,
        Ok(None) => return true,
        Err(err) => {
            warn!(
                error = %err,
                "Failed to read guild settings while clearing 🍅 Splatted role; will retry"
            );
            return false;
        }
    };
    let Some(raw) = settings.tomato_splatted_role_id.and_then(from_db_id) else {
        return true;
    };
    remove_role_if_safe(
        http,
        cache,
        state,
        guild_id,
        RoleId::new(raw.get()),
        user_id,
        check_cached_member_has_role,
        "Tomato splat wiped clean or expired.",
    )
    .await
}

/// Remove the member's `🍅 Splatted` role after an interactive wipe or opt-out.
/// If removal hits a transient Discord or cache error, queues an already-expired sentinel in
/// SQLite so the 60-second background sweeper retries until the role is cleanly removed.
pub(super) async fn clear_splatted_role_or_queue_retry(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
) {
    if !clear_splatted_role(http, cache, state, guild_id, user_id, false).await
        && let Err(err) = db::tomato::mark_splatted_retry_pending(&state.pool, user_id.get()).await
    {
        warn!(
            user_id = user_id.get(),
            error = %err,
            "Failed to queue splatted role removal retry"
        );
    }
}

/// Best-effort background cleanup when an admin disables or changes the configured `🍅 Splatted`
/// role in the dashboard, removing the previous cosmetic role from any currently tracked wearers.
pub fn spawn_old_splatted_role_cleanup(state: AppState, guild_id: GuildId, old_role_id: RoleId) {
    tokio::spawn(async move {
        let Some(handle) = state.discord_handle().await else {
            return;
        };
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut user_ids = std::collections::HashSet::new();
        if let Ok(active) = db::tomato::list_active_splatted_users(&state.pool, &now_iso).await {
            user_ids.extend(active.into_iter().map(|(uid, _)| uid));
        }
        if let Ok(expired) = db::tomato::list_expired_splatted_users(&state.pool, &now_iso).await {
            user_ids.extend(expired);
        }
        for uid in user_ids {
            if state.shutdown.is_cancelled() {
                break;
            }
            let _ = remove_role_if_safe(
                &handle.http,
                &handle.cache,
                &state,
                guild_id,
                old_role_id,
                UserId::new(uid),
                true,
                "Previous Tomato Splatted role changed or disabled in dashboard.",
            )
            .await;
        }
    });
}

/// Background sweeper that removes expired `🍅 Splatted` roles every 60 seconds (survives restarts).
pub fn spawn_splatted_cleanup_task(state: AppState) {
    tokio::spawn(async move {
        let start = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut interval = tokio::time::interval_at(start, Duration::from_secs(60));
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Tomato Game splatted role sweeper");
                    break;
                }
                _ = interval.tick() => {
                    sweep_expired_splatted_once(&state).await;
                }
            }
        }
    });
}

async fn sweep_expired_splatted_once(state: &AppState) {
    let Some(guild_id_raw) = state.config.guild_id else {
        return;
    };
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expired = match db::tomato::list_expired_splatted_users(&state.pool, &now_iso).await {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => return,
        Err(err) => {
            warn!(error = %err, "Failed to query expired splatted members");
            return;
        }
    };
    let Some(handle) = state.discord_handle().await else {
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);
    for uid in expired {
        let check_now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        match db::tomato::has_expired_splat(&state.pool, uid, &check_now).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(err) => {
                warn!(
                    user_id = uid,
                    error = %err,
                    "Failed to re-check splat expiry before sweep"
                );
                continue;
            }
        }
        if clear_splatted_role(
            &handle.http,
            &handle.cache,
            state,
            guild_id,
            UserId::new(uid),
            true,
        )
        .await
        {
            let clear_now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let _ = db::tomato::clear_expired_user_splatted(&state.pool, uid, &clear_now).await;
        }
    }
}

/// See who is currently 🍅 SPLATTED and ready to be wiped clean with `/basil`!
#[poise::command(slash_command, guild_only)]
pub async fn splatted(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;

    let now = Utc::now();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows = db::tomato::list_active_splatted_users(&ctx.data().pool, &now_iso).await?;

    let member_names = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).map(|g| {
                g.members
                    .iter()
                    .map(|m| (m.user.id.get(), m.display_name().to_string()))
                    .collect::<std::collections::HashMap<u64, String>>()
            })
        })
        .unwrap_or_default();

    let (accent, body) = if rows.is_empty() {
        (
            Color::from_rgb(34, 197, 94),
            "✨ Everyone in the server is squeaky clean right now! Toss a `/tomato` to kick off a food fight.".to_string(),
        )
    } else {
        let lines = rows
            .iter()
            .filter_map(|(uid, ts)| {
                let until = DateTime::parse_from_rfc3339(ts).ok()?.timestamp();
                let label = member_names
                    .get(uid)
                    .map(|n| format!("**{n}** (<@{uid}>)"))
                    .unwrap_or_else(|| format!("<@{uid}>"));
                Some(format!("🍅 {label} · fades <t:{until}:R>"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        (Color::RED, safe_v2_text(&lines, 3_200))
    };

    let count = rows.len();
    let heading = if count == 0 {
        "## 🍅 Currently Splatted".to_string()
    } else {
        let member_word = if count == 1 { "member" } else { "members" };
        format!("## 🍅 Currently Splatted ({count} {member_word})")
    };

    send_ephemeral_with_share(ctx, "Share List", |share_btn, shared_by| {
        let mut children = vec![
            text(heading.clone()),
            divider(),
            text(body.clone()),
            text("-# Use `/basil @member` to wipe someone clean for a +5 coin cleanup hero bonus!"),
        ];
        if let Some(footer) = shared_by {
            children.push(text(footer.to_string()));
        }
        if let Some(btn) = share_btn {
            children.push(divider());
            children.push(button_row(vec![btn]));
        }
        vec![container(accent, children)]
    })
    .await?;
    Ok(())
}
