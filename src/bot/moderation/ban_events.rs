use std::sync::Arc;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{Cache, Color, GenericId, GuildId, Http, User, UserId};
use tracing::warn;

use crate::db;
use crate::db::moderation_cases::{self, PreparedTempBan};
use crate::serde_snowflake::{from_db_id, normalize_reason};
use crate::state::AppState;

use super::appeals_void::ban_audit_reason;
use super::mod_log::{ModLogCard, send_mod_log_v2};

const BOT_BAN_DEDUP_TTL: Duration = Duration::from_secs(30);

pub(crate) const PENDING_TEMP_BAN_WARNING: &str = "Discord confirmed the ban and its expiry is saved. The case record still needs verification. Check the moderation log before taking further action.";

/// Used by both moderator entry points. A ban must be prepared durably before sending.
/// An ambiguous transport failure never causes a second ban request.
pub(crate) async fn apply_temporary_ban(
    state: &AppState,
    http: &Http,
    guild_id: GuildId,
    user_id: UserId,
    delete_secs: u32,
    pending: &PreparedTempBan,
) -> Result<Option<String>, String> {
    let gid = guild_id.get();
    let uid = user_id.get();
    let cid = pending.case_id;
    // A slow DM or an intervening manual action must not leave a live ban without a timer.
    let current = moderation_cases::get_active_temp_ban(&state.pool, gid, uid).await;
    let can_send = matches!(current, Ok(Some(ref row)) if row.id == pending.timer_id
        && row.confirmation_pending
        && row.case_id == Some(cid)
        && chrono::DateTime::parse_from_rfc3339(&row.created_at)
            .is_ok_and(|t| (chrono::Utc::now() - t.to_utc()).num_seconds() < 30));
    if !can_send {
        if let Err(err) = moderation_cases::finish_pending_temp_ban(
            &state.pool,
            gid,
            pending.timer_id,
            cid,
            false,
        )
        .await
        {
            warn!(guild_id = gid, case_id = cid, error = %err, "Could not retire unsent temp ban");
        }
        return Err(format!(
            "Case #{cid} was interrupted before the ban could be sent. Check the active bans before retrying."
        ));
    }

    let marker = ban_audit_reason(&pending.reason, Some(cid));
    mark_bot_ban_event(state, gid, uid, true);
    let result = tokio::time::timeout(
        Duration::from_secs(25),
        guild_id.ban(http, user_id, delete_secs, Some(&marker)),
    )
    .await;
    if !matches!(result, Ok(Ok(()))) {
        // A failed HTTP response can arrive after the action committed on Discord.
        let rejected = matches!(&result, Ok(Err(serenity::Error::Http(e)))
            if e.status_code().is_some_and(|s| s.is_client_error()));
        let observed = http.get_ban(guild_id, user_id).await;
        if !matches!(&observed, Ok(Some(ban)) if ban.reason.as_deref() == Some(marker.as_str())) {
            if rejected && matches!(observed, Ok(None)) {
                clear_bot_ban_event(state, gid, uid, true);
                if let Err(err) = moderation_cases::finish_pending_temp_ban(
                    &state.pool,
                    gid,
                    pending.timer_id,
                    cid,
                    false,
                )
                .await
                {
                    warn!(guild_id = gid, case_id = cid, error = %err, "Could not retire rejected temp ban");
                }
                return Err(format!(
                    "Discord rejected temporary ban #{cid}. Check Ban Members permission and role order."
                ));
            }
            let note = format!(
                "Discord did not confirm temporary ban #{cid} for user {uid}. The timer is saved. Check the current ban before retrying."
            );
            warn!(
                guild_id = gid,
                case_id = cid,
                "Temporary ban delivery uncertain, pending verification"
            );
            let card = ModLogCard::new("Temporary ban needs verification", Color::GOLD)
                .field("Status", &note);
            send_mod_log_v2(http, state, guild_id, card).await;
            return Err(note);
        }
    }

    match moderation_cases::finish_pending_temp_ban(&state.pool, gid, pending.timer_id, cid, true)
        .await
    {
        Ok(true) => Ok(None),
        Ok(false) => Ok(Some(format!(
            "Discord confirmed ban #{cid} but the timer has changed. Verify the live ban and its expiry now."
        ))),
        Err(err) => {
            warn!(guild_id=gid, case_id=cid, error=%err, "Confirmed temp ban awaits case finalization");
            Ok(Some(PENDING_TEMP_BAN_WARNING.into()))
        }
    }
}

/// Recover after a crash, including loss of Discord's acknowledgement. Never resend the
/// action. In particular, leave a different live Discord ban alone.
pub(super) async fn reconcile_pending_temp_bans(state: &AppState, http: &Http, gid: u64) {
    let pending = match moderation_cases::list_pending_temp_bans(&state.pool, gid).await {
        Ok(rows) => rows,
        Err(err) => {
            warn!(guild_id=gid, error=%err, "Could not list pending temporary bans");
            return;
        }
    };
    let guild_id = GuildId::new(gid);
    for row in pending {
        if state.shutdown.is_cancelled() {
            return;
        }
        let (Some(uid), Some(cid)) = (from_db_id(row.user_id), row.case_id) else {
            continue;
        };
        let marker = ban_audit_reason(&row.reason, Some(cid));
        let confirmed = match http.get_ban(guild_id, UserId::new(uid.get())).await {
            Ok(Some(ban)) => ban.reason.as_deref() == Some(marker.as_str()),
            Ok(None) => false,
            Err(err) => {
                warn!(guild_id=gid, case_id=cid, error=%err, "Temporary ban delivery remains uncertain");
                continue;
            }
        };
        if confirmed {
            let primary = state.guild_config(gid).await.is_primary;
            if let Err(err) =
                db::sessions::revoke_guild_user_sessions(&state.pool, gid, primary, uid.get()).await
            {
                warn!(guild_id=gid, case_id=cid, error=%err, "Could not revoke sessions for recovered ban");
                continue;
            }
        }
        match moderation_cases::finish_pending_temp_ban(&state.pool, gid, row.id, cid, confirmed)
            .await
        {
            Ok(true) => {
                let status = if confirmed {
                    "Found the matching ban and restored its case. The original expiry still applies."
                } else {
                    "No matching ban found. Closed the pending attempt without changing Discord. Check the audit history before retrying."
                };
                let card = ModLogCard::new("Temporary ban verification", Color::GOLD)
                    .field("Case", format!("#{cid}"))
                    .field("User", uid.get().to_string())
                    .field("Status", status);
                send_mod_log_v2(http, state, guild_id, card).await;
            }
            Ok(false) => {}
            Err(err) => {
                warn!(guild_id=gid, case_id=cid, error=%err, "Pending ban verification write failed")
            }
        }
    }
}

/// Record a bot-initiated ban or unban so the native gateway listener skips double-logging it.
pub fn mark_bot_ban_event(state: &AppState, guild_id: u64, user_id: u64, is_ban: bool) {
    let now = Instant::now();
    state.record_recent_bot_ban_event(guild_id, user_id, is_ban, now, BOT_BAN_DEDUP_TTL);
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

    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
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

        // The in-memory dedup key can be lost on restart. A delayed gateway event
        // must not retire a prepared timer or a newer ban that is still on Discord.
        let timer = match moderation_cases::get_active_temp_ban(
            &state.pool, guild_id.get(), target_user.id.get(),
        ).await {
            Ok(timer) => timer,
            Err(err) => {
                warn!(guild_id=guild_id.get(), error=%err, "Could not verify the active temporary ban");
                None
            }
        };
        let retire_timer = match timer {
            Some(ref row) if row.case_id.is_some() => {
                match http.get_ban(guild_id, target_user.id).await {
                    Ok(Some(live)) if live.reason.as_deref()
                        == Some(ban_audit_reason(&row.reason, row.case_id).as_str()) => {
                        if is_ban && actor_id.is_none() {
                            return;
                        }
                        None
                    }
                    Ok(_) if !row.confirmation_pending => Some(row.id),
                    _ => None,
                }
            }
            other => other.map(|row| row.id),
        };
        let lifted_note = if is_ban {
            format!("Superseded by native Discord ban: {safe_reason}")
        } else {
            format!("Unbanned natively in Discord: {safe_reason}")
        };
        if let Some(timer_id) = retire_timer
            && let Err(err) = db::moderation_cases::mark_temp_ban_lifted_by_id(
            &state.pool,
            guild_id.get(),
            timer_id,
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
