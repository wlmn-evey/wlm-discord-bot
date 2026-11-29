use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateEmbed, CreateMessage, GuildChannel,
    GuildId, GuildThread, PermissionOverwriteType, Permissions, RoleId, TargetId,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::channel_locks::NewChannelLockEntry;
use crate::serde_snowflake::{from_db_id, normalize_reason};

use super::auth::{is_staff_moderator, send_mod_log};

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
        return Err("Please select a channel belonging to this server.");
    }

    let Some(invoker) = ctx.author_member().await else {
        return Err("Could not verify your permissions in that channel.");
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
                    return Err("Could not verify parent channel permissions for that thread.");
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
                "You need Manage Permissions (or a staff Moderator role) in that channel to lock or unlock it.",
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
        "Server channel permissions are temporarily unavailable; please try again shortly.",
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

/// Lock a channel (denies Send Messages) while saving exact pre-lock permissions for /unlock.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS | MANAGE_ROLES",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn lock(
    ctx: BotContext<'_>,
    #[description = "Text/Announcement channel to lock (defaults to current channel)"]
    channel: Option<GuildChannel>,
    #[description = "Reason for locking the channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Post a public lock notice in the channel (default: true)"] announce: Option<
        bool,
    >,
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
            ctx.say("This command can only lock standard server text channels.")
                .await?;
            return Ok(());
        }
    };
    let target_id = target_channel.id;
    if !matches!(
        target_channel.base.kind,
        ChannelType::Text | ChannelType::News
    ) {
        ctx.say("Only standard Text or Announcement channels can be locked.")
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

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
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
            ctx.say("Could not lock channel—verify the bot has Manage Channels and Manage Permissions here (changes rolled back).")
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
        let _ = target_id
            .widen()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(format!(
                        "🔒 **This channel has been temporarily locked by staff.**\n*Reason: {safe_reason}*"
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }

    let log_embed = CreateEmbed::new()
        .title("🔒 Channel Locked")
        .color(Color::RED)
        .field("Channel", format!("<#{}>", target_id.get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    info!(channel_id = target_id.get(), by = %ctx.author().name, "Locked channel");
    ctx.say(format!("🔒 Locked <#{}>.", target_id.get()))
        .await?;
    Ok(())
}

/// Unlock a channel previously locked with `/lock`, restoring its exact pre-lock permissions.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS | MANAGE_ROLES",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn unlock(
    ctx: BotContext<'_>,
    #[description = "Text/Announcement channel to unlock (defaults to current channel)"]
    channel: Option<GuildChannel>,
    #[description = "Reason for unlocking the channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Post a public unlock notice in the channel (default: true)"] announce: Option<
        bool,
    >,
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
            ctx.say("This command can only unlock standard server text channels.")
                .await?;
            return Ok(());
        }
    };
    let target_id = target_channel.id;
    if !matches!(
        target_channel.base.kind,
        ChannelType::Text | ChannelType::News
    ) {
        ctx.say("Only standard Text or Announcement channels can be unlocked.")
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

    let snapshots =
        db::channel_locks::get_lock_snapshots(&ctx.data().pool, guild_id.get(), target_id.get())
            .await?;
    if snapshots.is_empty() {
        ctx.say(format!(
            "⚠️ <#{}> was not locked via `/lock` (refusing to strip read-only permissions from channels like `#rules` or `#announcements` automatically).",
            target_id.get()
        ))
        .await?;
        return Ok(());
    }

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
        .unwrap_or_else(|| "Channel unlocked by staff".to_string());

    for snap in &snapshots {
        let Some(role_nz) = from_db_id(snap.role_id) else {
            continue;
        };
        let role_id = RoleId::new(role_nz.get());
        let role_exists = ctx
            .cache()
            .guild(guild_id)
            .is_some_and(|g| g.roles.contains_key(&role_id));
        if !role_exists {
            warn!(
                channel_id = target_id.get(),
                role_id = role_id.get(),
                "Skipping deleted role during /unlock"
            );
            continue;
        }
        if let Err(err) = apply_role_overwrite(
            ctx.http(),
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
                "Failed to restore pre-lock permissions during /unlock"
            );
            ctx.say("Could not restore channel permissions—verify the bot has Manage Channels and Manage Permissions here.")
                .await?;
            return Ok(());
        }
    }

    db::channel_locks::delete_lock_snapshots(&ctx.data().pool, guild_id.get(), target_id.get())
        .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "unlock",
        None,
        Some(target_id.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    if announce.unwrap_or(true) {
        let _ = target_id
            .widen()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(format!(
                        "🔓 **This channel has been unlocked.**\n*Note: {safe_reason}*"
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }

    let log_embed = CreateEmbed::new()
        .title("🔓 Channel Unlocked")
        .color(Color::DARK_GREEN)
        .field("Channel", format!("<#{}>", target_id.get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    info!(channel_id = target_id.get(), by = %ctx.author().name, "Unlocked channel");
    ctx.say(format!(
        "🔓 Unlocked <#{}> and restored its pre-lock permissions.",
        target_id.get()
    ))
    .await?;
    Ok(())
}
