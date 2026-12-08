use std::collections::{HashMap, HashSet};

use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, ChannelType, Color, CreateAllowedMentions, CreateButton, EditThread,
    GenericChannelId, GuildId, PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId,
};
use tracing::{error, info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::channel_locks::NewChannelLockEntry;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, parse_snowflake,
    truncate_discord_audit_reason,
};

use super::channel_ops::{
    ChannelPermTarget, LOCK_PERM_MASK, UnlockChannelError, apply_role_overwrite,
    check_channel_permissions, format_lock_duration, unlock_channel_with_handle,
};
use super::locks::{BTN_UNLOCK_CHANNEL_PREFIX, autocomplete_locked_channels};
use super::mod_log::{ModLogCard, send_mod_log_v2};

const LOCK_EXEMPT_STAFF_PERMS: Permissions = Permissions::from_bits_truncate(
    Permissions::ADMINISTRATOR.bits()
        | Permissions::MANAGE_GUILD.bits()
        | Permissions::MANAGE_ROLES.bits()
        | Permissions::MANAGE_CHANNELS.bits()
        | Permissions::KICK_MEMBERS.bits()
        | Permissions::BAN_MEMBERS.bits()
        | Permissions::MODERATE_MEMBERS.bits()
        | Permissions::MANAGE_MESSAGES.bits(),
);

#[derive(Debug, Clone, Copy)]
struct GuildRoleMeta {
    permissions: Permissions,
    is_bot_role: bool,
}

/// Collect every role that `/lock` must lock on a guild text/news channel:
/// 1. `@everyone` (always)
/// 2. Configured `approval_member_role_id` and `approval_unapproved_role_id` (when present in guild)
/// 3. Any non-staff, non-bot role carrying an explicit `Allow: SEND_MESSAGES` or
///    `Allow: SEND_MESSAGES_IN_THREADS` overwrite on the target channel so custom supporter,
///    level-reward, or booster overwrites cannot bypass a lock.
fn collect_lock_target_roles(
    guild_id: GuildId,
    approval_member_role_id: Option<u64>,
    approval_unapproved_role_id: Option<u64>,
    welcome_wagon_role_id: Option<u64>,
    flag_moderator_role_ids: &HashSet<u64>,
    guild_roles: &HashMap<RoleId, GuildRoleMeta>,
    overwrites: &[PermissionOverwrite],
) -> Vec<RoleId> {
    let mut roles_to_lock = vec![RoleId::new(guild_id.get())];

    for raw_id in [approval_member_role_id, approval_unapproved_role_id]
        .into_iter()
        .flatten()
    {
        let rid = RoleId::new(raw_id);
        if guild_roles.contains_key(&rid) && !roles_to_lock.contains(&rid) {
            roles_to_lock.push(rid);
        }
    }

    let mut extra_roles: Vec<RoleId> = Vec::new();
    for ow in overwrites {
        let PermissionOverwriteType::Role(rid) = ow.kind else {
            continue;
        };
        if !ow.allow.intersects(LOCK_PERM_MASK) {
            continue;
        }
        if roles_to_lock.contains(&rid) || extra_roles.contains(&rid) {
            continue;
        }
        let Some(meta) = guild_roles.get(&rid) else {
            continue;
        };
        let is_staff_or_bot = meta.is_bot_role
            || meta.permissions.intersects(LOCK_EXEMPT_STAFF_PERMS)
            || flag_moderator_role_ids.contains(&rid.get())
            || welcome_wagon_role_id == Some(rid.get());
        if !is_staff_or_bot {
            extra_roles.push(rid);
        }
    }
    extra_roles.sort_unstable();
    roles_to_lock.extend(extra_roles);
    roles_to_lock
}

/// Temporarily lock a channel or thread (with optional auto-unlock) and remember its permissions.
#[poise::command(slash_command, guild_only)]
pub async fn lock(
    ctx: BotContext<'_>,
    #[description = "Text channel, announcement channel, or thread to lock (defaults to here)"]
    channel: Option<GenericChannelId>,
    #[description = "Why you're locking this channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Auto-unlock after this many minutes (1-10080, up to 7 days)"]
    #[min = 1]
    #[max = 10080]
    duration_minutes: Option<u32>,
    #[description = "Post a notice in the channel (default: true)"] announce: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_generic = channel.unwrap_or_else(|| ctx.channel_id());
    ctx.defer_ephemeral().await?;

    let custom_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| normalize_reason(r, 400));
    let safe_reason = custom_reason
        .clone()
        .unwrap_or_else(|| "Channel locked by staff".to_string());

    let unlock_schedule = duration_minutes.map(|mins| {
        let dt = Utc::now() + ChronoDuration::minutes(i64::from(mins));
        (
            mins,
            dt.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            dt.timestamp(),
        )
    });
    let unlock_at_iso = unlock_schedule.as_ref().map(|(_, iso, _)| iso.as_str());

    match target_generic.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildThread(thread)) => {
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Thread(&thread), true)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            let marker = [NewChannelLockEntry {
                role_id: 0,
                had_overwrite: false,
                prev_allow: 0,
                prev_deny: 0,
            }];
            let Some(lock_token) = db::channel_locks::save_lock_snapshots_with_token(
                &ctx.data().pool,
                guild_id.get(),
                thread.id.get(),
                ctx.author().id.get(),
                &marker,
                unlock_at_iso,
                true,
            )
            .await?
            else {
                ctx.say(format!(
                    "🔒 <#{}> is already locked! Run `/unlock` to reopen it.",
                    thread.id.get()
                ))
                .await?;
                return Ok(());
            };
            let audit_reason =
                truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
            if let Err(err) = thread
                .id
                .edit(
                    ctx.http(),
                    EditThread::new()
                        .locked(true)
                        .audit_log_reason(&audit_reason),
                )
                .await
            {
                error!(thread_id = thread.id.get(), error = %err, "Failed to lock thread");
                let _ = db::channel_locks::delete_lock_snapshots(
                    &ctx.data().pool,
                    guild_id.get(),
                    thread.id.get(),
                )
                .await;
                ctx.say(
                    "Couldn't lock that thread. Make sure I have Manage Threads permission there.",
                )
                .await?;
                return Ok(());
            }
            finish_lock_reporting(
                ctx,
                guild_id,
                ChannelId::new(thread.id.get()),
                true,
                &lock_token,
                custom_reason.as_deref(),
                &safe_reason,
                unlock_schedule.as_ref().map(|(m, _, u)| (*m, *u)),
                announce.unwrap_or(true),
            )
            .await
        }
        Ok(serenity::Channel::GuildViewable(target_channel)) => {
            if !matches!(
                target_channel.base.kind,
                ChannelType::Text | ChannelType::News
            ) {
                ctx.say("You can only lock text channels, announcement channels, or threads.")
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
            let target_id = target_channel.id;
            let gcfg = ctx.data().guild_config(guild_id.get()).await;
            let bot_id = ctx.framework().bot_id();
            let guild_roles: HashMap<RoleId, GuildRoleMeta> = ctx
                .cache()
                .guild(guild_id)
                .map(|g| {
                    let bot_role_ids: HashSet<RoleId> = g
                        .members
                        .get(&bot_id)
                        .map(|m| m.roles.iter().copied().collect())
                        .unwrap_or_default();
                    g.roles
                        .iter()
                        .map(|r| {
                            (
                                r.id,
                                GuildRoleMeta {
                                    permissions: r.permissions,
                                    is_bot_role: r.tags.bot_id.is_some()
                                        || bot_role_ids.contains(&r.id),
                                },
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let roles_to_lock = collect_lock_target_roles(
                guild_id,
                gcfg.approval_member_role_id,
                gcfg.approval_unapproved_role_id,
                gcfg.welcome_wagon_role_id,
                &gcfg.flag_moderator_role_ids,
                &guild_roles,
                &target_channel.permission_overwrites,
            );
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

            let Some(lock_token) = db::channel_locks::save_lock_snapshots_with_token(
                &ctx.data().pool,
                guild_id.get(),
                target_id.get(),
                ctx.author().id.get(),
                &snapshots,
                unlock_at_iso,
                false,
            )
            .await?
            else {
                ctx.say(format!(
                    "🔒 <#{}> is already locked! Run `/unlock` to restore its original permissions.",
                    target_id.get()
                ))
                .await?;
                return Ok(());
            };

            let audit_reason =
                truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
            let lock_bits = LOCK_PERM_MASK;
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
                    &audit_reason,
                )
                .await
                {
                    error!(
                        channel_id = target_id.get(),
                        role_id = role_id.get(),
                        error = %err,
                        "Failed to apply channel lock; rolling back"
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

            finish_lock_reporting(
                ctx,
                guild_id,
                target_id,
                false,
                &lock_token,
                custom_reason.as_deref(),
                &safe_reason,
                unlock_schedule.as_ref().map(|(m, _, u)| (*m, *u)),
                announce.unwrap_or(true),
            )
            .await
        }
        _ => {
            ctx.say("You can only lock text channels, announcement channels, or threads.")
                .await?;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_lock_reporting(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target_id: ChannelId,
    is_thread: bool,
    lock_token: &str,
    custom_reason: Option<&str>,
    safe_reason: &str,
    auto_unlock: Option<(u32, i64)>,
    announce: bool,
) -> Result<(), BotError> {
    let audit_reason = match auto_unlock {
        Some((mins, _)) => format!(
            "{safe_reason} (auto-unlocks in {})",
            format_lock_duration(mins)
        ),
        None => safe_reason.to_string(),
    };
    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "lock",
        None,
        Some(target_id.get()),
        ctx.author().id.get(),
        &audit_reason,
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            channel_id = target_id.get(),
            error = %err,
            "Failed to record lock audit action after locking channel/thread"
        );
    }
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.channel_locked",
            format!(
                "Locked {} {}",
                if is_thread { "thread" } else { "channel" },
                target_id.get()
            ),
        )
        .target(
            AuditTargetType::Channel,
            target_id.get().to_string(),
            format!("#{}", target_id.get()),
        )
        .details(serde_json::json!({
            "is_thread": is_thread,
            "auto_unlock_minutes": auto_unlock.map(|(m, _)| m),
            "reason": safe_reason,
        })),
    )
    .await;

    if announce {
        let heading = if is_thread {
            "### 🔒 This thread is locked for now."
        } else {
            "### 🔒 This channel is locked for now."
        };
        let mut children = vec![text(heading)];
        if let Some((_, unix)) = auto_unlock {
            children.push(text(format!("⏱️ Automatically reopens <t:{unix}:R>.")));
        }
        if let Some(r) = custom_reason {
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

    let title = if is_thread {
        "🔒 Thread Locked"
    } else {
        "🔒 Channel Locked"
    };
    let mut log_card = ModLogCard::new(title, Color::RED)
        .field(
            if is_thread { "Thread" } else { "Channel" },
            format!("<#{}>", target_id.get()),
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()));
    if let Some((mins, unix)) = auto_unlock {
        log_card = log_card.field(
            "Auto-Unlock",
            format!("{} (<t:{unix}:R>)", format_lock_duration(mins)),
        );
    }
    log_card = log_card.block("Reason", safe_reason).button(
        CreateButton::new(format!(
            "{BTN_UNLOCK_CHANNEL_PREFIX}{}_{lock_token}",
            target_id.get()
        ))
        .label(if is_thread {
            "Unlock Thread"
        } else {
            "Unlock Channel"
        })
        .style(ButtonStyle::Success),
    );
    if let Some((log_ch, log_msg)) =
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await
    {
        let _ = db::channel_locks::set_lock_log_message(
            &ctx.data().pool,
            guild_id.get(),
            target_id.get(),
            log_ch.get(),
            log_msg.get(),
        )
        .await;
    }

    info!(channel_id = target_id.get(), is_thread, by = %ctx.author().name, "Locked channel/thread");
    let sched_note = auto_unlock
        .map(|(_, unix)| format!(" (auto-unlocks <t:{unix}:R>)"))
        .unwrap_or_default();
    ctx.say(format!("🔒 Locked <#{}>{sched_note}.", target_id.get()))
        .await?;
    Ok(())
}

/// Unlock a channel or thread locked with /lock and restore its permissions.
#[poise::command(slash_command, guild_only)]
pub async fn unlock(
    ctx: BotContext<'_>,
    #[description = "Locked channel or thread to unlock (defaults to here)"]
    #[autocomplete = "autocomplete_locked_channels"]
    channel: Option<String>,
    #[description = "Why you're unlocking this channel"]
    #[max_length = 400]
    reason: Option<String>,
    #[description = "Post a notice in the channel (default: true)"] announce: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_generic = match channel.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => ctx.channel_id(),
        Some(raw) => {
            let cleaned = raw.trim_start_matches("<#").trim_end_matches('>');
            match parse_snowflake(cleaned) {
                Ok(nz) => GenericChannelId::new(nz.get()),
                Err(_) => {
                    ctx.send(
                        poise::CreateReply::default()
                            .content("Pick a locked channel from the autocomplete list (or paste its channel ID).")
                            .ephemeral(true),
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
    };

    ctx.defer_ephemeral().await?;

    let target_id = match target_generic.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildViewable(gc)) => {
            if !matches!(gc.base.kind, ChannelType::Text | ChannelType::News) {
                ctx.say("You can only unlock text channels, announcement channels, or threads.")
                    .await?;
                return Ok(());
            }
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Channel(&gc), true)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            gc.id
        }
        Ok(serenity::Channel::GuildThread(th)) => {
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Thread(&th), true).await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            ChannelId::new(th.id.get())
        }
        _ => {
            ctx.say("You can only unlock server text channels, announcement channels, or threads.")
                .await?;
            return Ok(());
        }
    };

    let custom_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| {
            truncate_discord_audit_reason(
                &normalize_reason(r, 400),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            )
        });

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
            let _ = db::admin_audit::record(
                &ctx.data().pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Moderation,
                    "moderation.channel_unlocked",
                    format!("Unlocked channel {} via /unlock", target_id.get()),
                )
                .target(
                    AuditTargetType::Channel,
                    target_id.get().to_string(),
                    format!("#{}", target_id.get()),
                ),
            )
            .await;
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
            ctx.say("Couldn't restore the permissions there. Make sure I have Manage Channels and Manage Permissions (or Manage Threads) in that channel.")
                .await?;
        }
        Err(UnlockChannelError::Database(err)) => return Err(err.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role_ow(role_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
        PermissionOverwrite {
            allow,
            deny,
            kind: PermissionOverwriteType::Role(RoleId::new(role_id)),
        }
    }

    #[test]
    fn collect_lock_targets_includes_unapproved_and_non_staff_allow_overwrites() {
        let guild_id = GuildId::new(100);
        let member_role = RoleId::new(201);
        let unapproved_role = RoleId::new(202);
        let supporter_role = RoleId::new(203);
        let booster_role = RoleId::new(204);
        let view_only_role = RoleId::new(205);
        let mod_role = RoleId::new(301);
        let welcome_wagon_role = RoleId::new(302);
        let staff_perm_role = RoleId::new(303);
        let bot_role = RoleId::new(304);

        let mut guild_roles = HashMap::new();
        guild_roles.insert(
            RoleId::new(100),
            GuildRoleMeta {
                permissions: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                is_bot_role: false,
            },
        );
        for rid in [
            member_role,
            unapproved_role,
            supporter_role,
            booster_role,
            view_only_role,
        ] {
            guild_roles.insert(
                rid,
                GuildRoleMeta {
                    permissions: Permissions::VIEW_CHANNEL,
                    is_bot_role: false,
                },
            );
        }
        guild_roles.insert(
            mod_role,
            GuildRoleMeta {
                permissions: Permissions::VIEW_CHANNEL,
                is_bot_role: false,
            },
        );
        guild_roles.insert(
            welcome_wagon_role,
            GuildRoleMeta {
                permissions: Permissions::VIEW_CHANNEL,
                is_bot_role: false,
            },
        );
        guild_roles.insert(
            staff_perm_role,
            GuildRoleMeta {
                permissions: Permissions::MANAGE_MESSAGES,
                is_bot_role: false,
            },
        );
        guild_roles.insert(
            bot_role,
            GuildRoleMeta {
                permissions: Permissions::SEND_MESSAGES,
                is_bot_role: true,
            },
        );

        let flag_mods: HashSet<u64> = [mod_role.get()].into_iter().collect();
        let overwrites = vec![
            role_ow(
                supporter_role.get(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                booster_role.get(),
                Permissions::SEND_MESSAGES_IN_THREADS,
                Permissions::empty(),
            ),
            role_ow(
                view_only_role.get(),
                Permissions::VIEW_CHANNEL,
                Permissions::empty(),
            ),
            role_ow(
                mod_role.get(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                welcome_wagon_role.get(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                staff_perm_role.get(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                bot_role.get(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
        ];

        let targets = collect_lock_target_roles(
            guild_id,
            Some(member_role.get()),
            Some(unapproved_role.get()),
            Some(welcome_wagon_role.get()),
            &flag_mods,
            &guild_roles,
            &overwrites,
        );

        assert_eq!(
            targets,
            vec![
                RoleId::new(100),
                member_role,
                unapproved_role,
                supporter_role,
                booster_role,
            ]
        );
    }
}
