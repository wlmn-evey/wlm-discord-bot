use std::collections::{HashMap, HashSet};

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, EditMessage, EditThread, GuildChannel, GuildId,
    GuildThread, MessageFlags, MessageId, PermissionOverwriteType, Permissions, RoleId, TargetId,
    ThreadId,
};
use tracing::{error, warn};

use crate::bot::BotContext;
use crate::bot::ui::{
    container, disable_button_in_v2_components, divider, safe_v2_text, text, v2_channel_message,
};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::auth::is_staff_moderator;
use super::locks::BTN_UNLOCK_CHANNEL_PREFIX;
use super::mod_log::{ModLogCard, send_mod_log_v2};

#[derive(Debug)]
pub enum UnlockChannelError {
    NotLocked,
    GuildCacheUnavailable,
    Database(sqlx::Error),
    DiscordRestoreFailed,
}

pub(super) const LOCK_PERM_MASK: Permissions = Permissions::from_bits_truncate(
    Permissions::SEND_MESSAGES.bits() | Permissions::SEND_MESSAGES_IN_THREADS.bits(),
);

/// Compute the surgical `/unlock` overwrite state for a role by restoring ONLY `LOCK_PERM_MASK`
/// (`SEND_MESSAGES | SEND_MESSAGES_IN_THREADS`) from the pre-lock snapshot while preserving all
/// unrelated allow/deny bits modified on Discord while the channel was locked (such as
/// `DENY: VIEW_CHANNEL` added to privatize the channel mid-lock).
///
/// Returns `(should_delete, merged_allow, merged_deny)`. `should_delete` is `true` ONLY when the
/// role had no overwrite prior to `/lock` AND both merged allow & deny bitmasks are empty.
pub(super) fn merge_surgical_unlock_overwrite(
    live_overwrite: Option<(Permissions, Permissions)>,
    had_overwrite: bool,
    prev_allow: Permissions,
    prev_deny: Permissions,
) -> (bool, Permissions, Permissions) {
    let (live_allow, live_deny) =
        live_overwrite.unwrap_or((Permissions::empty(), Permissions::empty()));
    let merged_allow = (live_allow & !LOCK_PERM_MASK) | (prev_allow & LOCK_PERM_MASK);
    let merged_deny = (live_deny & !LOCK_PERM_MASK) | (prev_deny & LOCK_PERM_MASK);
    let should_delete = !had_overwrite && merged_allow.is_empty() && merged_deny.is_empty();
    (should_delete, merged_allow, merged_deny)
}

pub(super) enum ChannelPermTarget<'a> {
    Channel(&'a GuildChannel),
    Thread(&'a GuildThread),
}

pub(super) fn format_lock_duration(minutes: u32) -> String {
    if minutes.is_multiple_of(1440) {
        let d = minutes / 1440;
        if d == 1 {
            "1 day".into()
        } else {
            format!("{d} days")
        }
    } else if minutes.is_multiple_of(60) {
        let h = minutes / 60;
        if h == 1 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        }
    } else if minutes == 1 {
        "1 minute".into()
    } else {
        format!("{minutes} minutes")
    }
}

/// Restore saved pre-lock role overwrites for a channel (or unlock a locked thread), delete its
/// lock record, log to DB and `#mod-log`, and optionally announce in the unlocked channel.
#[allow(clippy::too_many_arguments)]
pub async fn unlock_channel_with_handle(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    target_id: ChannelId,
    actor_id: u64,
    actor_label: String,
    custom_reason: Option<String>,
    announce: bool,
) -> Result<(), UnlockChannelError> {
    unlock_channel_with_token(
        http,
        cache,
        state,
        guild_id,
        target_id,
        actor_id,
        actor_label,
        custom_reason,
        announce,
        None,
        None,
    )
    .await
}

/// Token-checked variant of `unlock_channel_with_handle` that optionally enforces a specific
/// `expected_token` (so stale `#mod-log` buttons cannot unlock newer locks) and syncs the
/// original `#mod-log` lock card's Unlock button after unlocking.
#[allow(clippy::too_many_arguments)]
pub(super) async fn unlock_channel_with_token(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    target_id: ChannelId,
    actor_id: u64,
    actor_label: String,
    custom_reason: Option<String>,
    announce: bool,
    expected_token: Option<&str>,
    skip_sync_message_id: Option<u64>,
) -> Result<(), UnlockChannelError> {
    let snapshots =
        db::channel_locks::get_lock_snapshots(&state.pool, guild_id.get(), target_id.get())
            .await
            .map_err(UnlockChannelError::Database)?;
    if snapshots.is_empty() {
        return Err(UnlockChannelError::NotLocked);
    }
    if let Some(expected) = expected_token {
        let current_tok = snapshots.first().and_then(|s| s.lock_token.as_deref());
        if current_tok != Some(expected) {
            return Err(UnlockChannelError::NotLocked);
        }
    }

    let safe_reason = custom_reason
        .clone()
        .unwrap_or_else(|| "Channel unlocked by staff".to_string());
    let is_thread = snapshots.iter().any(|s| s.is_thread);

    let mut channel_deleted = false;
    if is_thread {
        let thread_id = ThreadId::new(target_id.get());
        if let Err(err) = thread_id
            .edit(
                http,
                EditThread::new()
                    .archived(false)
                    .locked(false)
                    .audit_log_reason(&safe_reason),
            )
            .await
        {
            let is_not_found = matches!(
                err,
                serenity::Error::Http(ref e)
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
            );
            if is_not_found {
                warn!(
                    channel_id = target_id.get(),
                    "Locked thread no longer exists in Discord; clearing stale lock record"
                );
                channel_deleted = true;
            } else {
                error!(channel_id = target_id.get(), error = %err, "Failed to unlock thread");
                return Err(UnlockChannelError::DiscordRestoreFailed);
            }
        }
    } else {
        let Some(existing_roles): Option<HashSet<RoleId>> = cache
            .guild(guild_id)
            .map(|g| g.roles.iter().map(|r| r.id).collect())
        else {
            return Err(UnlockChannelError::GuildCacheUnavailable);
        };

        let live_overwrites: Option<HashMap<RoleId, (Permissions, Permissions)>> = match http
            .get_channel(target_id.widen())
            .await
        {
            Ok(serenity::Channel::GuildViewable(gc)) => Some(
                gc.permission_overwrites
                    .iter()
                    .filter_map(|ow| match ow.kind {
                        PermissionOverwriteType::Role(rid) => Some((rid, (ow.allow, ow.deny))),
                        _ => None,
                    })
                    .collect(),
            ),
            Ok(_) => {
                error!(
                    channel_id = target_id.get(),
                    "Unexpected non-guild channel type while fetching live overwrites for unlock"
                );
                return Err(UnlockChannelError::DiscordRestoreFailed);
            }
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                warn!(
                    channel_id = target_id.get(),
                    "Locked channel no longer exists in Discord; clearing stale lock record"
                );
                channel_deleted = true;
                None
            }
            Err(err) => {
                error!(
                    channel_id = target_id.get(),
                    error = %err,
                    "Failed to fetch live channel overwrites before unlock"
                );
                return Err(UnlockChannelError::DiscordRestoreFailed);
            }
        };

        if let Some(live_overwrites) = live_overwrites {
            for snap in &snapshots {
                let Some(role_nz) = from_db_id(snap.role_id) else {
                    continue;
                };
                let role_id = RoleId::new(role_nz.get());
                if !existing_roles.contains(&role_id) {
                    warn!(
                        channel_id = target_id.get(),
                        role_id = role_id.get(),
                        "Skipping deleted role during channel unlock"
                    );
                    continue;
                }
                let live_ow = live_overwrites.get(&role_id).copied();
                let (should_delete, merged_allow, merged_deny) = merge_surgical_unlock_overwrite(
                    live_ow,
                    snap.had_overwrite,
                    Permissions::from_bits_truncate(snap.prev_allow as u64),
                    Permissions::from_bits_truncate(snap.prev_deny as u64),
                );
                if live_ow.is_none() && merged_allow.is_empty() && merged_deny.is_empty() {
                    continue;
                }
                if let Err(err) = apply_role_overwrite(
                    http,
                    target_id,
                    role_id,
                    !should_delete,
                    merged_allow,
                    merged_deny,
                    &safe_reason,
                )
                .await
                {
                    let is_not_found = matches!(
                        err.as_ref(),
                        serenity::Error::Http(e)
                            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
                    );
                    if is_not_found {
                        warn!(
                            channel_id = target_id.get(),
                            "Locked channel no longer exists in Discord; clearing stale lock record"
                        );
                        channel_deleted = true;
                        break;
                    }
                    error!(
                        channel_id = target_id.get(),
                        role_id = role_id.get(),
                        error = %err,
                        "Failed to restore pre-lock permissions during unlock"
                    );
                    return Err(UnlockChannelError::DiscordRestoreFailed);
                }
            }
        }
    }

    let claimed_rows = db::channel_locks::delete_lock_snapshots_returning(
        &state.pool,
        guild_id.get(),
        target_id.get(),
        expected_token,
    )
    .await
    .map_err(UnlockChannelError::Database)?;
    if claimed_rows.is_empty() {
        return Err(UnlockChannelError::NotLocked);
    }

    let effective_reason = if channel_deleted {
        format!("{safe_reason} (cleared stale lock for deleted channel)")
    } else {
        safe_reason.clone()
    };

    db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "unlock",
        None,
        Some(target_id.get()),
        actor_id,
        &effective_reason,
    )
    .await
    .map_err(UnlockChannelError::Database)?;

    // Sync/disable the original `#mod-log` lock card's Unlock button so it doesn't stay live.
    if let Some(first) = claimed_rows.first()
        && let (Some(log_ch_nz), Some(log_msg_nz)) = (
            first.log_channel_id.and_then(from_db_id),
            first.log_message_id.and_then(from_db_id),
        )
        && skip_sync_message_id != Some(log_msg_nz.get())
    {
        let log_ch = ChannelId::new(log_ch_nz.get());
        let log_msg_id = MessageId::new(log_msg_nz.get());
        if let Ok(msg) = log_ch.widen().message(http, log_msg_id).await {
            let cid_raw = target_id.get();
            let candidate_ids: Vec<String> = match first.lock_token.as_deref() {
                Some(tok) => vec![
                    format!("{BTN_UNLOCK_CHANNEL_PREFIX}{cid_raw}_{tok}"),
                    format!("{BTN_UNLOCK_CHANNEL_PREFIX}{cid_raw}"),
                ],
                None => vec![format!("{BTN_UNLOCK_CHANNEL_PREFIX}{cid_raw}")],
            };
            let done_id = format!("{BTN_UNLOCK_CHANNEL_PREFIX}{cid_raw}_done");
            let label = if actor_label == "Auto-Unlock Timer" {
                "Auto-Unlocked".to_string()
            } else {
                "Unlocked".to_string()
            };
            for btn_id in candidate_ids {
                if let Some(updated) = disable_button_in_v2_components(
                    &msg.components,
                    &btn_id,
                    &done_id,
                    &label,
                    Some(Color::DARK_GREEN),
                ) {
                    let _ = msg
                        .clone()
                        .edit(
                            http,
                            EditMessage::new()
                                .flags(MessageFlags::IS_COMPONENTS_V2)
                                .components(updated)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                    break;
                }
            }
        }
    }

    if announce && !channel_deleted {
        let heading = if is_thread {
            "### 🔓 This thread is open again."
        } else {
            "### 🔓 This channel is open again."
        };
        let mut children = vec![text(heading)];
        if let Some(r) = &custom_reason {
            children.push(divider());
            children.push(text(safe_v2_text(&format!("**Note:** {r}"), 600)));
        }
        let _ = target_id
            .widen()
            .send_message(
                http,
                v2_channel_message(
                    vec![container(Color::DARK_GREEN, children)],
                    CreateAllowedMentions::new(),
                ),
            )
            .await;
    }

    let title = if is_thread {
        "🔓 Thread Unlocked"
    } else {
        "🔓 Channel Unlocked"
    };
    let log_card = ModLogCard::new(title, Color::DARK_GREEN)
        .field(
            if is_thread { "Thread" } else { "Channel" },
            format!("<#{}>", target_id.get()),
        )
        .field("Moderator", actor_label)
        .block("Reason", &effective_reason);
    send_mod_log_v2(http, state, guild_id, log_card).await;

    Ok(())
}

pub(super) async fn check_channel_permissions(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target: ChannelPermTarget<'_>,
    require_manage_roles_or_mod: bool,
) -> Result<(), &'static str> {
    let target_guild_id = match target {
        ChannelPermTarget::Channel(ch) => ch.base.guild_id,
        ChannelPermTarget::Thread(th) => th.base.guild_id,
    };
    if target_guild_id != guild_id {
        return Err("Pick a channel in this server.");
    }

    let Some(invoker) = ctx.author_member().await else {
        return Err("Couldn't check your permissions in that channel right now.");
    };
    let bot_id = ctx.framework().bot_id();
    let is_mod = if require_manage_roles_or_mod {
        is_staff_moderator(ctx).await
    } else {
        false
    };

    let is_thread = matches!(target, ChannelPermTarget::Thread(_));
    let check = ctx.cache().guild(guild_id).map(|guild| {
        let perm_channel: &GuildChannel = match target {
            ChannelPermTarget::Thread(th) => {
                let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
                    return Err("Couldn't check permissions on that thread's channel right now.");
                };
                parent
            }
            ChannelPermTarget::Channel(ch) => ch,
        };

        let base_perm = if is_thread {
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS
        } else {
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS
        };
        let user_perms = guild.user_permissions_in(perm_channel, &invoker);
        if !user_perms.contains(base_perm) {
            return Err(if is_thread {
                "You need View Channel and Manage Threads permission in that thread's channel."
            } else {
                "You need View Channel and Manage Channels permission in that channel."
            });
        }
        if !is_thread
            && require_manage_roles_or_mod
            && !user_perms.contains(Permissions::MANAGE_ROLES)
            && !user_perms.administrator()
            && !is_mod
        {
            return Err(
                "You need Manage Permissions (or a Moderator role) there to lock or unlock it.",
            );
        }

        if let Some(bot_member) = guild.members.get(&bot_id) {
            let bot_perms = guild.user_permissions_in(perm_channel, bot_member);
            let needed = if !is_thread && require_manage_roles_or_mod {
                base_perm | Permissions::MANAGE_ROLES
            } else {
                base_perm
            };
            if !bot_perms.contains(needed) {
                return Err(if !is_thread && require_manage_roles_or_mod {
                    "I need View Channel, Manage Channels, and Manage Permissions in that channel."
                } else if is_thread {
                    "I need View Channel and Manage Threads in that thread's channel."
                } else {
                    "I need View Channel and Manage Channels in that channel."
                });
            }
        }
        Ok(())
    });

    check.unwrap_or(Err(
        "Couldn't check channel permissions right now. Try again in a moment.",
    ))
}

pub(super) async fn apply_role_overwrite(
    http: &serenity::Http,
    channel_id: ChannelId,
    role_id: RoleId,
    had_overwrite: bool,
    allow: Permissions,
    deny: Permissions,
    reason: &str,
) -> Result<(), Box<serenity::Error>> {
    let target_id = TargetId::new(role_id.get());
    if !had_overwrite && allow.is_empty() && deny.is_empty() {
        match http
            .delete_permission(channel_id, target_id, Some(reason))
            .await
        {
            Ok(()) => Ok(()),
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                Ok(())
            }
            Err(err) => Err(Box::new(err)),
        }
    } else {
        let payload = serde_json::json!({
            "id": role_id.get().to_string(),
            "type": 0,
            "allow": allow.bits().to_string(),
            "deny": deny.bits().to_string(),
        });
        http.create_permission(channel_id, target_id, &payload, Some(reason))
            .await
            .map_err(Box::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surgical_unlock_deletes_when_no_prior_overwrite_and_no_mid_lock_edits() {
        let (should_delete, allow, deny) = merge_surgical_unlock_overwrite(
            Some((Permissions::empty(), LOCK_PERM_MASK)),
            false,
            Permissions::empty(),
            Permissions::empty(),
        );
        assert!(should_delete);
        assert!(allow.is_empty());
        assert!(deny.is_empty());
    }

    #[test]
    fn surgical_unlock_preserves_mid_lock_deny_view_channel_without_deleting() {
        let (should_delete, allow, deny) = merge_surgical_unlock_overwrite(
            Some((
                Permissions::empty(),
                LOCK_PERM_MASK | Permissions::VIEW_CHANNEL,
            )),
            false,
            Permissions::empty(),
            Permissions::empty(),
        );
        assert!(!should_delete);
        assert!(allow.is_empty());
        assert_eq!(deny, Permissions::VIEW_CHANNEL);
    }

    #[test]
    fn surgical_unlock_merges_lock_bits_only_and_preserves_unrelated_edits() {
        let (should_delete, allow, deny) = merge_surgical_unlock_overwrite(
            Some((
                Permissions::READ_MESSAGE_HISTORY,
                LOCK_PERM_MASK | Permissions::VIEW_CHANNEL | Permissions::ATTACH_FILES,
            )),
            true,
            Permissions::SEND_MESSAGES,
            Permissions::ATTACH_FILES,
        );
        assert!(!should_delete);
        assert_eq!(
            allow,
            Permissions::READ_MESSAGE_HISTORY | Permissions::SEND_MESSAGES
        );
        assert_eq!(deny, Permissions::VIEW_CHANNEL | Permissions::ATTACH_FILES);
    }

    #[test]
    fn surgical_unlock_preserves_prior_empty_overwrite_when_had_overwrite_true() {
        let (should_delete, allow, deny) = merge_surgical_unlock_overwrite(
            Some((Permissions::empty(), LOCK_PERM_MASK)),
            true,
            Permissions::empty(),
            Permissions::empty(),
        );
        assert!(!should_delete);
        assert!(allow.is_empty());
        assert!(deny.is_empty());
    }
}
