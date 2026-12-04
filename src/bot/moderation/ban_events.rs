use std::sync::Arc;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{Cache, Color, GenericId, GuildId, Http, User, UserId};
use tracing::warn;

use crate::db;
use crate::serde_snowflake::normalize_reason;
use crate::state::AppState;

use super::mod_log::{ModLogCard, send_mod_log_v2};

const BOT_BAN_DEDUP_TTL: Duration = Duration::from_secs(30);

/// Record a bot-initiated ban or unban so the native gateway listener skips double-logging it.
pub fn mark_bot_ban_event(state: &AppState, guild_id: u64, user_id: u64, is_ban: bool) {
    let now = Instant::now();
    if state.recent_bot_ban_events.len() > 256 {
        state
            .recent_bot_ban_events
            .retain(|_, ts| now.duration_since(*ts) < BOT_BAN_DEDUP_TTL);
    }
    state
        .recent_bot_ban_events
        .insert((guild_id, user_id, is_ban), now);
}

/// Remove a pre-marked bot ban/unban dedup key if the Discord API call failed.
pub fn clear_bot_ban_event(state: &AppState, guild_id: u64, user_id: u64, is_ban: bool) {
    state
        .recent_bot_ban_events
        .remove(&(guild_id, user_id, is_ban));
}

fn consume_recent_bot_ban_event(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    is_ban: bool,
) -> bool {
    let now = Instant::now();
    if let Some((_, ts)) = state
        .recent_bot_ban_events
        .remove(&(guild_id, user_id, is_ban))
    {
        return now.duration_since(ts) < BOT_BAN_DEDUP_TTL;
    }
    false
}

/// Handle `GuildBanAddition` and `GuildBanRemoval` events so native Discord UI bans/unbans
/// (outside `/ban` and `/unban`) are also captured in `moderation_logs` and `#mod-log`.
pub fn spawn_native_ban_audit_log(
    http: Arc<Http>,
    cache: Arc<Cache>,
    state: AppState,
    guild_id: GuildId,
    target_user: User,
    is_ban: bool,
) {
    if !state.is_guild_allowed(guild_id.get()) {
        return;
    }
    if consume_recent_bot_ban_event(&state, guild_id.get(), target_user.id.get(), is_ban) {
        return;
    }

    tokio::spawn(async move {
        // Brief pause so Discord finishes persisting the Audit Log entry before we query it.
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(1200)) => {}
        }

        // Re-check dedup in case `/ban` marked right around the gateway event.
        if consume_recent_bot_ban_event(&state, guild_id.get(), target_user.id.get(), is_ban) {
            return;
        }

        let bot_id = cache.current_user().id;
        let action_num: u16 = if is_ban { 22 } else { 23 };
        let limit = ::serenity::nonmax::NonMaxU8::new(6);
        let now_unix = chrono::Utc::now().timestamp();

        let (actor_id, raw_reason): (Option<UserId>, Option<String>) = match http
            .get_audit_logs(guild_id, Some(action_num), None, None, None, limit)
            .await
        {
            Ok(logs) => {
                let target_generic = GenericId::new(target_user.id.get());
                let matched = logs.entries.iter().find(|entry| {
                    entry.target_id == Some(target_generic)
                        && (now_unix - entry.id.created_at().unix_timestamp()).abs() <= 45
                });
                match matched {
                    Some(entry) if entry.user_id == Some(bot_id) => {
                        // Action was performed by this bot itself; already logged by command.
                        return;
                    }
                    Some(entry) => (entry.user_id, entry.reason.as_ref().map(|r| r.to_string())),
                    None => (None, None),
                }
            }
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    user_id = target_user.id.get(),
                    error = %err,
                    "Could not read audit log for native ban/unban event (check View Audit Log perm)"
                );
                (None, None)
            }
        };

        let safe_reason = raw_reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| normalize_reason(r, 400))
            .unwrap_or_else(|| {
                if is_ban {
                    "Banned directly in Discord (no reason provided)".to_string()
                } else {
                    "Unbanned directly in Discord (no reason provided)".to_string()
                }
            });

        let action_name = if is_ban { "ban" } else { "unban" };
        let audit_actor = actor_id.map(|id| id.get()).unwrap_or(0);
        let db_reason = format!("{safe_reason} (via Discord)");

        // Supersede or close any active temp_ban record so a native unban or a later native
        // permanent ban never gets unexpectedly auto-unbanned by a stale temp_bans row.
        let lifted_note = if is_ban {
            format!("Superseded by native Discord ban: {safe_reason}")
        } else {
            format!("Unbanned natively in Discord: {safe_reason}")
        };
        if let Err(err) = db::moderation_cases::mark_temp_ban_lifted(
            &state.pool,
            guild_id.get(),
            target_user.id.get(),
            &lifted_note,
        )
        .await
        {
            tracing::error!(
                guild_id = guild_id.get(),
                user_id = target_user.id.get(),
                is_ban,
                error = %err,
                "Failed to supersede/lift temp_bans row on native Discord ban/unban event"
            );
        }

        if let Err(err) = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            action_name,
            Some(target_user.id.get()),
            None,
            audit_actor,
            &db_reason,
        )
        .await
        {
            tracing::warn!(
                guild_id = guild_id.get(),
                user_id = target_user.id.get(),
                action = action_name,
                error = %err,
                "Failed to record native Discord ban/unban audit log"
            );
        }

        let actor_field = actor_id
            .map(|id| format!("<@{}>", id.get()))
            .unwrap_or_else(|| "Unknown (missing View Audit Log permission)".to_string());
        let (title, color) = if is_ban {
            ("🔨 User Banned (Discord)", Color::DARK_RED)
        } else {
            ("🔓 User Unbanned (Discord)", Color::DARK_GREEN)
        };
        let card = ModLogCard::new(title, color)
            .field(
                "User",
                format!(
                    "{} (`{}`)",
                    target_user.display_name(),
                    target_user.id.get()
                ),
            )
            .field("Moderator", actor_field)
            .block("Reason", &safe_reason);
        send_mod_log_v2(&http, &state, guild_id, card).await;
    });
}
