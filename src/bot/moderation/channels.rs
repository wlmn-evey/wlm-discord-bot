use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, GuildChannel, GuildId, GuildThread,
    PermissionOverwriteType, Permissions, RoleId, TargetId,
};
use tracing::{error, info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::channel_locks::NewChannelLockEntry;
use crate::serde_snowflake::{from_db_id, normalize_reason};
use crate::state::AppState;

use super::auth::is_staff_moderator;
use super::mod_log::{ModLogCard, send_mod_log_v2};

#[derive(Debug)]
pub enum UnlockChannelError {
    NotLocked,
    GuildCacheUnavailable,
    Database(sqlx::Error),
    DiscordRestoreFailed,
}

/// Restore saved pre-lock role overwrites for a channel, delete its lock record, log to DB and
/// `#mod-log`, and optionally announce in the unlocked channel. Shared by `/unlock` and Dashboard.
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
    let snapshots =
        db::channel_locks::get_lock_snapshots(&state.pool, guild_id.get(), target_id.get())
            .await
            .map_err(UnlockChannelError::Database)?;
    if snapshots.is_empty() {
        return Err(UnlockChannelError::NotLocked);
    }

    let Some(existing_roles): Option<std::collections::HashSet<RoleId>> = cache
        .guild(guild_id)
        .map(|g| g.roles.iter().map(|r| r.id).collect())
    else {
        return Err(UnlockChannelError::GuildCacheUnavailable);
    };

    let safe_reason = custom_reason
        .clone()
        .unwrap_or_else(|| "Channel unlocked by staff".to_string());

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
        if let Err(err) = apply_role_overwrite(
            http,
            target_id,
            role_id,
            snap.had_overwrite,
            Permissions::from_bits_truncate(snap.prev_allow as u64),
            Permissions::from_bits_truncate(snap.prev_deny as u64),
            &safe_reason,
        )
        .await
        {
            error!(
                channel_id = target_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Failed to restore pre-lock permissions during unlock"
            );
            return Err(UnlockChannelError::DiscordRestoreFailed);
        }
    }

    db::channel_locks::delete_lock_snapshots(&state.pool, guild_id.get(), target_id.get())
        .await
        .map_err(UnlockChannelError::Database)?;

    db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "unlock",
        None,
        Some(target_id.get()),
        actor_id,
        &safe_reason,
    )
    .await
    .map_err(UnlockChannelError::Database)?;

    if announce {
        let mut children = vec![text("### 🔓 This channel is open again.")];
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

    let log_card = ModLogCard::new("🔓 Channel Unlocked", Color::DARK_GREEN)
        .field("Channel", format!("<#{}>", target_id.get()))
        .field("Moderator", actor_label)
        .block("Reason", &safe_reason);
    send_mod_log_v2(http, state, guild_id, log_card).await;

    Ok(())
}

pub(super) enum ChannelPermTarget<'a> {
    Channel(&'a GuildChannel),
    Thread(&'a GuildThread),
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
        if require_manage_roles_or_mod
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
            let needed = if require_manage_roles_or_mod {
                base_perm | Permissions::MANAGE_ROLES
            } else {
                base_perm
            };
            if !bot_perms.contains(needed) {
                return Err(if require_manage_roles_or_mod {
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

async fn apply_role_overwrite(
    http: &serenity::Http,
    channel_id: ChannelId,
    role_id: RoleId,
    had_overwrite: bool,
    allow: Permissions,
    deny: Permissions,
    reason: &str,
) -> Result<(), Box<serenity::Error>> {
    let target_id = TargetId::new(role_id.get());
    if !had_overwrite || (allow.is_empty() && deny.is_empty()) {
        match http
            .delete_permission(channel_id, target_id, Some(reason))
            .await
        {
            Ok(()) => Ok(()),
            // Treat 404 Not Found as already clean when removing an overwrite.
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

/// Temporarily lock a channel and remember its permissions for /unlock.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS | MANAGE_ROLES",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn lock(
    ctx: BotContext<'_>,
    #[description = "Text or announcement channel to lock (defaults to here)"] channel: Option<
        GuildChannel,
    >,
    #[description = "Why you're locking this channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Post a notice in the channel (default: true)"] announce: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_generic = channel
        .as_ref()
        .map(|c| c.id.widen())
        .unwrap_or_else(|| ctx.channel_id());

    ctx.defer_ephemeral().await?;

    let target_channel = match target_generic.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildViewable(gc)) => gc,
        _ => {
            ctx.say("You can only lock regular server text channels.")
                .await?;
            return Ok(());
        }
    };
    let target_id = target_channel.id;
    if !matches!(
        target_channel.base.kind,
        ChannelType::Text | ChannelType::News
    ) {
        ctx.say("You can only lock text or announcement channels.")
            .await?;
        return Ok(());
    }
    if let Err(msg) = check_channel_permissions(
        ctx,
        guild_id,
        ChannelPermTarget::Channel(&target_channel),
        true,
    )
    .await
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let custom_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| normalize_reason(r, 400));
    let safe_reason = custom_reason
        .clone()
        .unwrap_or_else(|| "Channel locked by staff".to_string());

    let mut roles_to_lock = vec![RoleId::new(guild_id.get())];
    if let Some(member_role_id) = ctx.data().config.approval_member_role_id {
        let mr = RoleId::new(member_role_id);
        let role_exists = ctx
            .cache()
            .guild(guild_id)
            .is_some_and(|g| g.roles.contains_key(&mr));
        if role_exists && !roles_to_lock.contains(&mr) {
            roles_to_lock.push(mr);
        }
    }

    let snapshots: Vec<NewChannelLockEntry> = roles_to_lock
        .iter()
        .map(|&role_id| {
            let existing = target_channel
                .permission_overwrites
                .iter()
                .find(|ow| ow.kind == PermissionOverwriteType::Role(role_id));
            NewChannelLockEntry {
                role_id: role_id.get(),
                had_overwrite: existing.is_some(),
                prev_allow: existing.map(|ow| ow.allow.bits()).unwrap_or(0),
                prev_deny: existing.map(|ow| ow.deny.bits()).unwrap_or(0),
            }
        })
        .collect();

    let saved = db::channel_locks::save_lock_snapshots(
        &ctx.data().pool,
        guild_id.get(),
        target_id.get(),
        ctx.author().id.get(),
        &snapshots,
    )
    .await?;
    if !saved {
        ctx.say(format!(
            "🔒 <#{}> is already locked! Run `/unlock` to restore its original permissions.",
            target_id.get()
        ))
        .await?;
        return Ok(());
    }

    let lock_bits = Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS;
    let mut applied: Vec<NewChannelLockEntry> = Vec::new();
    for entry in &snapshots {
        let role_id = RoleId::new(entry.role_id);
        let mut allow = Permissions::from_bits_truncate(entry.prev_allow);
        let mut deny = Permissions::from_bits_truncate(entry.prev_deny);
        allow.remove(lock_bits);
        deny.insert(lock_bits);

        if let Err(err) = apply_role_overwrite(
            ctx.http(),
            target_id,
            role_id,
            true,
            allow,
            deny,
            &safe_reason,
        )
        .await
        {
            error!(
                channel_id = target_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Failed to apply channel lock; rolling back prior role overwrites"
            );
            for prev in applied.iter().rev() {
                let _ = apply_role_overwrite(
                    ctx.http(),
                    target_id,
                    RoleId::new(prev.role_id),
                    prev.had_overwrite,
                    Permissions::from_bits_truncate(prev.prev_allow),
                    Permissions::from_bits_truncate(prev.prev_deny),
                    "Rollback after partial /lock failure",
                )
                .await;
            }
            let _ = db::channel_locks::delete_lock_snapshots(
                &ctx.data().pool,
                guild_id.get(),
                target_id.get(),
            )
            .await;
            ctx.say("Couldn't lock that channel. Make sure I have Manage Channels and Manage Permissions there (anything changed was undone).")
                .await?;
            return Ok(());
        }
        applied.push(*entry);
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "lock",
        None,
        Some(target_id.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    if announce.unwrap_or(true) {
        let mut children = vec![text("### 🔒 This channel is locked for now.")];
        if let Some(r) = &custom_reason {
            children.push(divider());
            children.push(text(safe_v2_text(&format!("**Reason:** {r}"), 600)));
        }
        let _ = target_id
            .widen()
            .send_message(
                ctx.http(),
                v2_channel_message(
                    vec![container(Color::RED, children)],
                    CreateAllowedMentions::new(),
                ),
            )
            .await;
    }

    let log_card = ModLogCard::new("🔒 Channel Locked", Color::RED)
        .field("Channel", format!("<#{}>", target_id.get()))
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    info!(channel_id = target_id.get(), by = %ctx.author().name, "Locked channel");
    ctx.say(format!("🔒 Locked <#{}>.", target_id.get()))
        .await?;
    Ok(())
}

/// Unlock a channel you locked with /lock and restore its permissions.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS | MANAGE_ROLES",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn unlock(
    ctx: BotContext<'_>,
    #[description = "Text or announcement channel to unlock (defaults to here)"] channel: Option<
        GuildChannel,
    >,
    #[description = "Why you're unlocking this channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Post a notice in the channel (default: true)"] announce: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_generic = channel
        .as_ref()
        .map(|c| c.id.widen())
        .unwrap_or_else(|| ctx.channel_id());

    ctx.defer_ephemeral().await?;

    let target_channel = match target_generic.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildViewable(gc)) => gc,
        _ => {
            ctx.say("You can only unlock regular server text channels.")
                .await?;
            return Ok(());
        }
    };
    let target_id = target_channel.id;
    if !matches!(
        target_channel.base.kind,
        ChannelType::Text | ChannelType::News
    ) {
        ctx.say("You can only unlock text or announcement channels.")
            .await?;
        return Ok(());
    }
    if let Err(msg) = check_channel_permissions(
        ctx,
        guild_id,
        ChannelPermTarget::Channel(&target_channel),
        true,
    )
    .await
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let custom_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| normalize_reason(r, 400));

    match unlock_channel_with_handle(
        ctx.http(),
        ctx.cache(),
        &ctx.data(),
        guild_id,
        target_id,
        ctx.author().id.get(),
        format!("<@{}>", ctx.author().id.get()),
        custom_reason,
        announce.unwrap_or(true),
    )
    .await
    {
        Ok(()) => {
            info!(channel_id = target_id.get(), by = %ctx.author().name, "Unlocked channel");
            ctx.say(format!(
                "🔓 Unlocked <#{}> and restored its previous permissions.",
                target_id.get()
            ))
            .await?;
        }
        Err(UnlockChannelError::NotLocked) => {
            ctx.say(format!(
                "⚠️ <#{}> wasn't locked with `/lock`, so I won't touch its permissions (to keep read-only channels like `#rules` safe).",
                target_id.get()
            ))
            .await?;
        }
        Err(UnlockChannelError::GuildCacheUnavailable) => {
            ctx.say("Couldn't check server roles right now. Try again in a moment.")
                .await?;
        }
        Err(UnlockChannelError::DiscordRestoreFailed) => {
            ctx.say("Couldn't restore the permissions there. Make sure I have Manage Channels and Manage Permissions in that channel.")
                .await?;
        }
        Err(UnlockChannelError::Database(err)) => return Err(err.into()),
    }
    Ok(())
}
