use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, ChannelType, Color, ComponentInteractionCollector,
    CreateAllowedMentions, CreateButton, EditChannel, EditThread, GenericChannelId, GetMessages,
    MessageType, Permissions, User,
};
use tracing::{error, info, warn};

use crate::bot::ui::{
    button_row, container, divider, edit_v2_deferred, revoked_access_card, safe_v2_text,
    send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, truncate_discord_audit_reason,
};

use super::auth::resolve_live_member;
use super::channel_ops::{ChannelPermTarget, check_channel_permissions};
use super::mod_log::{ModLogCard, send_mod_log_v2};

/// Set or turn off slowmode in a text channel, forum, or thread.
#[poise::command(slash_command, guild_only)]
pub async fn slowmode(
    ctx: BotContext<'_>,
    #[description = "Delay in seconds (0 = off, up to 21600 = 6 hours)"]
    #[min = 0]
    #[max = 21600]
    seconds: u16,
    #[description = "Channel or thread to update (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_id = channel.unwrap_or_else(|| ctx.channel_id());

    ctx.defer_ephemeral().await?;

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
        .unwrap_or_else(|| "Slowmode updated by staff".to_string());
    let audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    let rate_limit =
        ::serenity::nonmax::NonMaxU16::new(seconds).unwrap_or(::serenity::nonmax::NonMaxU16::ZERO);

    match target_id.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildViewable(gc)) => {
            if !matches!(gc.base.kind, ChannelType::Text | ChannelType::Forum) {
                ctx.say("Slowmode only works on text channels, forums, and threads.")
                    .await?;
                return Ok(());
            }
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Channel(&gc), false)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            if let Err(err) = gc
                .id
                .edit(
                    ctx.http(),
                    EditChannel::new()
                        .rate_limit_per_user(rate_limit)
                        .audit_log_reason(&audit_reason),
                )
                .await
            {
                error!(channel_id = target_id.get(), error = %err, "Failed to update channel slowmode");
                ctx.say("Couldn't update slowmode there. Make sure I have Manage Channels permission in that channel.")
                    .await?;
                return Ok(());
            }
        }
        Ok(serenity::Channel::GuildThread(th)) => {
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Thread(&th), false)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            if let Err(err) = th
                .id
                .edit(
                    ctx.http(),
                    EditThread::new()
                        .rate_limit_per_user(rate_limit)
                        .audit_log_reason(&audit_reason),
                )
                .await
            {
                error!(channel_id = target_id.get(), error = %err, "Failed to update thread slowmode");
                ctx.say("Couldn't update slowmode there. Make sure I have Manage Threads permission in that thread.")
                    .await?;
                return Ok(());
            }
        }
        _ => {
            ctx.say("Slowmode only works on text channels, forums, or threads.")
                .await?;
            return Ok(());
        }
    }

    let label = format_slowmode_duration(seconds);
    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "slowmode",
        None,
        Some(target_id.get()),
        ctx.author().id.get(),
        &format!("Set slowmode to {label}: {safe_reason}"),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            channel_id = target_id.get(),
            error = %err,
            "Failed to record slowmode audit action"
        );
    }
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.channel_slowmode",
            format!("Set slowmode in channel {} to {label}", target_id.get()),
        )
        .target(
            AuditTargetType::Channel,
            target_id.get().to_string(),
            format!("#{}", target_id.get()),
        )
        .details(serde_json::json!({
            "seconds": seconds,
            "reason": safe_reason,
        })),
    )
    .await;

    let log_card = ModLogCard::new(
        "🐢 Channel Slowmode Updated",
        if seconds > 0 {
            Color::ORANGE
        } else {
            Color::DARK_GREEN
        },
    )
    .field("Channel", format!("<#{}>", target_id.get()))
    .field("Delay", &label)
    .field("Moderator", format!("<@{}>", ctx.author().id.get()))
    .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    info!(channel_id = target_id.get(), seconds, by = %ctx.author().name, "Updated slowmode");
    let reply = if seconds == 0 {
        format!("🐢 Turned slowmode off in <#{}>.", target_id.get())
    } else {
        format!("🐢 Slowmode in <#{}> is now **{label}**.", target_id.get())
    };
    ctx.say(reply).await?;
    Ok(())
}

fn format_slowmode_duration(seconds: u16) -> String {
    if seconds == 0 {
        return "Off".to_string();
    }
    let hours = seconds / 3600;
    let mins = (seconds % 3600) / 60;
    let secs = seconds % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if secs > 0 {
        parts.push(format!("{secs}s"));
    }
    parts.join(" ")
}

fn is_bulk_deletable_message_type(kind: MessageType) -> bool {
    matches!(
        kind,
        MessageType::Regular
            | MessageType::InlineReply
            | MessageType::ChatInputCommand
            | MessageType::ContextMenuCommand
            | MessageType::PinsAdd
            | MessageType::MemberJoin
            | MessageType::NitroBoost
            | MessageType::NitroTier1
            | MessageType::NitroTier2
            | MessageType::NitroTier3
            | MessageType::ChannelFollowAdd
            | MessageType::ThreadCreated
    )
}

/// Delete recent messages in this channel (keeps pins and >14d messages safe).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES | READ_MESSAGE_HISTORY",
    default_member_permissions = "MANAGE_MESSAGES"
)]
#[allow(clippy::too_many_arguments)]
pub async fn purge(
    ctx: BotContext<'_>,
    #[description = "How many messages to delete (1-100; scans up to 100 when filtering)"]
    #[min = 1]
    #[max = 100]
    count: u8,
    #[description = "Only delete messages from this person (optional)"] user: Option<User>,
    #[description = "Only delete messages from bots (optional)"] bots_only: Option<bool>,
    #[description = "Only delete messages containing links or invites (optional)"]
    links_only: Option<bool>,
    #[description = "Only delete messages with files or attachments (optional)"]
    attachments_only: Option<bool>,
    #[description = "Only delete messages containing this text (case-insensitive)"]
    #[max_length = 100]
    contains: Option<String>,
    #[description = "Also delete pinned messages (default: false)"] include_pinned: Option<bool>,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let only_bots = bots_only.unwrap_or(false);
    let only_links = links_only.unwrap_or(false);
    let only_attachments = attachments_only.unwrap_or(false);
    let contains_needle = contains
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let allow_pinned = include_pinned.unwrap_or(false);
    let channel_id = ctx.channel_id();
    // Always fetch up to 100 messages so skipped system/>14d messages never under-fetch the requested count.
    let fetch_limit = 100u8;
    let fetched = match channel_id
        .messages(ctx.http(), GetMessages::new().limit(fetch_limit))
        .await
    {
        Ok(msgs) => msgs,
        Err(err) => {
            error!(channel_id = channel_id.get(), error = %err, "Failed to fetch messages for /purge");
            ctx.say(
                "Couldn't read messages here. Make sure I have Read Message History permission.",
            )
            .await?;
            return Ok(());
        }
    };

    let cutoff_unix = (Utc::now() - Duration::days(14) + Duration::minutes(5)).timestamp();
    let target_limit = count as usize;
    let mut to_delete = Vec::new();
    let mut author_counts: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    let mut skipped_old = 0usize;
    let mut skipped_pinned = 0usize;
    let mut skipped_system = 0usize;
    let mut matched_pinned = 0usize;

    for m in fetched {
        if to_delete.len() >= target_limit {
            break;
        }
        if let Some(ref filter_user) = user
            && m.author.id != filter_user.id
        {
            continue;
        }
        if only_bots && !m.author.bot() {
            continue;
        }
        if only_links && !message_contains_link(&m.content) {
            continue;
        }
        if only_attachments && m.attachments.is_empty() {
            continue;
        }
        if let Some(ref needle) = contains_needle
            && !m.content.to_lowercase().contains(needle)
        {
            continue;
        }
        if !is_bulk_deletable_message_type(m.kind) {
            skipped_system += 1;
            continue;
        }
        if m.pinned() {
            if !allow_pinned {
                skipped_pinned += 1;
                continue;
            }
            matched_pinned += 1;
        }
        if m.timestamp.unix_timestamp() < cutoff_unix {
            skipped_old += 1;
            continue;
        }
        *author_counts.entry(m.author.id.get()).or_insert(0) += 1;
        to_delete.push(m.id);
    }

    if to_delete.is_empty() {
        let mut skipped = Vec::new();
        if skipped_pinned > 0 {
            skipped.push(format!("{skipped_pinned} pinned"));
        }
        if skipped_old > 0 {
            skipped.push(format!("{skipped_old} older than 14 days"));
        }
        if skipped_system > 0 {
            skipped.push(format!("{skipped_system} system"));
        }
        let msg = if skipped.is_empty() {
            "Didn't find any matching messages to delete.".to_string()
        } else {
            format!(
                "No messages could be deleted (skipped {}).",
                skipped.join(", ")
            )
        };
        ctx.say(msg).await?;
        return Ok(());
    }

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
        .unwrap_or_else(|| "Channel cleanup via /purge".to_string());

    let mut active_filters = Vec::new();
    if let Some(ref u) = user {
        active_filters.push(format!("user {}", u.name));
    }
    if only_bots {
        active_filters.push("bots only".into());
    }
    if only_links {
        active_filters.push("links only".into());
    }
    if only_attachments {
        active_filters.push("attachments only".into());
    }
    if let Some(raw_contains) = contains.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        active_filters.push(format!(
            "contains \"{}\"",
            crate::serde_snowflake::truncate_chars(raw_contains, 30)
        ));
    }

    let deleted_count = to_delete.len();
    let msg_word = if deleted_count == 1 {
        "message"
    } else {
        "messages"
    };

    // Require explicit ephemeral confirmation for high-impact purges (`include_pinned: true` or `count >= 25`).
    let mut confirmed_comp = None;
    if allow_pinned || count >= 25 {
        let state = ctx.data();
        let caller_id = ctx.author().id;
        let inv_id = ctx.id();
        let confirm_id = format!("purge_confirm_{inv_id}");
        let cancel_id = format!("purge_cancel_{inv_id}");

        let mut details = vec![format!(
            "About to permanently delete **{deleted_count}** {msg_word} in <#{}>.",
            channel_id.get()
        )];
        if allow_pinned {
            let pin_note = if matched_pinned > 0 {
                format!("⚠️ **Includes {matched_pinned} pinned message(s)!**")
            } else {
                "⚠️ **`include_pinned` is enabled** (0 pinned messages matched this batch)."
                    .to_string()
            };
            details.push(pin_note);
        }
        if !active_filters.is_empty() {
            details.push(format!("**Filters:** {}", active_filters.join(" · ")));
        }
        details.push(format!("**Reason:** {safe_reason}"));
        details.push("-# This cannot be undone · Confirmation expires in 30 seconds.".to_string());

        let confirm_card = vec![container(
            Color::RED,
            vec![
                text("### ⚠️ Confirm High-Impact Message Purge"),
                divider(),
                text(safe_v2_text(&details.join("\n"), 1_500)),
                divider(),
                button_row(vec![
                    CreateButton::new(confirm_id.clone())
                        .label(format!("Confirm Purge ({deleted_count})"))
                        .style(ButtonStyle::Danger),
                    CreateButton::new(cancel_id.clone())
                        .label("Cancel")
                        .style(ButtonStyle::Secondary),
                ]),
            ],
        )];
        send_v2_deferred(ctx, confirm_card, CreateAllowedMentions::new()).await?;

        let c_id = confirm_id.clone();
        let x_id = cancel_id.clone();
        let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
            .filter(move |i| {
                let cid = i.data.custom_id.as_str();
                cid == c_id || cid == x_id
            })
            .timeout(StdDuration::from_secs(30))
            .stream();
        let deadline = tokio::time::Instant::now() + StdDuration::from_secs(30);

        confirmed_comp = loop {
            let click = tokio::select! {
                _ = state.shutdown.cancelled() => None,
                res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
            };
            let Some(comp) = click else {
                break None;
            };
            if comp.user.id != caller_id {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Only the moderator who ran `/purge` can confirm this.",
                );
                continue;
            }
            if comp.guild_id != Some(guild_id) {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "This confirmation only works in the server where you ran `/purge`.",
                );
                continue;
            }
            if comp.data.custom_id.as_str() == cancel_id {
                let cancelled = vec![container(
                    Color::DARK_GREY,
                    vec![text("✅ Purge cancelled — no messages were deleted.")],
                )];
                let _ =
                    update_v2_component(ctx.http(), &comp, cancelled, CreateAllowedMentions::new())
                        .await;
                return Ok(());
            }
            let _ = comp
                .create_response(ctx.http(), serenity::CreateInteractionResponse::Acknowledge)
                .await;
            break Some(comp);
        };

        if let Some(ref comp) = confirmed_comp {
            // Re-verify live Manage Messages permission at confirmation click time so a mod
            // whose roles were revoked during the 30-second prompt cannot bulk-delete messages.
            let live_actor =
                resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
            let still_allowed = state.config.is_bot_owner(caller_id.get())
                || live_actor.is_some_and(|actor| {
                    ctx.cache().guild(guild_id).is_some_and(|g| {
                        if g.owner_id == caller_id || g.member_permissions(&actor).administrator() {
                            return true;
                        }
                        if let Some(gc) = g.viewable_channels.get(&ChannelId::new(channel_id.get()))
                        {
                            return g
                                .user_permissions_in(gc, &actor)
                                .contains(Permissions::MANAGE_MESSAGES);
                        }
                        if let Some(th) = g.threads.iter().find(|t| t.id.get() == channel_id.get())
                            && let Some(parent) = g.viewable_channels.get(&th.parent_id)
                        {
                            return g
                                .user_permissions_in(parent, &actor)
                                .contains(Permissions::MANAGE_MESSAGES);
                        }
                        g.member_permissions(&actor)
                            .contains(Permissions::MANAGE_MESSAGES)
                    })
                });
            if !still_allowed {
                edit_v2_deferred(
                    ctx,
                    revoked_access_card(
                        "Your Manage Messages permission changed before confirmation — no messages were deleted.",
                    ),
                    CreateAllowedMentions::new(),
                )
                .await;
                return Ok(());
            }
        } else {
            let expired = vec![container(
                Color::DARK_GREY,
                vec![text(
                    "⏱️ Purge confirmation timed out — no messages were deleted.",
                )],
            )];
            edit_v2_deferred(ctx, expired, CreateAllowedMentions::new()).await;
            return Ok(());
        }
    }

    let audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    let delete_res = if deleted_count == 1 {
        ctx.http()
            .delete_message(channel_id, to_delete[0], Some(&audit_reason))
            .await
    } else {
        let payload = serde_json::json!({ "messages": to_delete });
        ctx.http()
            .delete_messages(channel_id, &payload, Some(&audit_reason))
            .await
    };
    if let Err(err) = delete_res {
        error!(channel_id = channel_id.get(), error = %err, "Bulk message delete failed");
        let err_msg =
            "Couldn't delete those messages. Make sure I have Manage Messages permission here.";
        if confirmed_comp.is_some() {
            let err_card = vec![container(Color::RED, vec![text(format!("❌ {err_msg}"))])];
            edit_v2_deferred(ctx, err_card, CreateAllowedMentions::new()).await;
        } else {
            ctx.say(err_msg).await?;
        }
        return Ok(());
    }

    let target_uid = user.as_ref().map(|u| u.id.get());
    let filter_note = if active_filters.is_empty() {
        String::new()
    } else {
        format!(" [{}]", active_filters.join(", "))
    };
    let audit_detail = format!("Purged {deleted_count} {msg_word}{filter_note}: {safe_reason}");

    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "purge",
        target_uid,
        Some(channel_id.get()),
        ctx.author().id.get(),
        &audit_detail,
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            channel_id = channel_id.get(),
            error = %err,
            "Failed to record purge audit action after deleting messages"
        );
    }
    let mut audit = audit_entry(
        ctx,
        guild_id.get(),
        AuditCategory::Moderation,
        "moderation.channel_purged",
        format!(
            "Purged {deleted_count} {msg_word} in channel {}",
            channel_id.get()
        ),
    )
    .target(
        AuditTargetType::Channel,
        channel_id.get().to_string(),
        format!("#{}", channel_id.get()),
    )
    .details(serde_json::json!({
        "deleted_count": deleted_count,
        "include_pinned": allow_pinned,
        "reason": safe_reason,
    }));
    if let Some(uid) = target_uid {
        audit = audit.target_user_ref(uid);
    }
    let _ = db::admin_audit::record(&ctx.data().pool, audit).await;

    let mut sorted_authors: Vec<(u64, usize)> = author_counts.into_iter().collect();
    sorted_authors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let author_summary = sorted_authors
        .iter()
        .take(5)
        .map(|(uid, c)| format!("<@{uid}> ×{c}"))
        .collect::<Vec<_>>()
        .join(" · ");
    let extra_authors = sorted_authors.len().saturating_sub(5);
    let authors_line = if extra_authors > 0 {
        format!("{author_summary} (+{extra_authors} more)")
    } else {
        author_summary
    };

    let mut log_card = ModLogCard::new("🧹 Messages Purged", Color::DARK_ORANGE)
        .field("Channel", format!("<#{}>", channel_id.get()))
        .field("Deleted", deleted_count.to_string())
        .field("Moderator", format!("<@{}>", ctx.author().id.get()));
    if !active_filters.is_empty() {
        log_card = log_card.field("Filters", active_filters.join(" · "));
    }
    if !authors_line.is_empty() {
        log_card = log_card.field("Authors", authors_line);
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    let mut extras = Vec::new();
    if skipped_pinned > 0 {
        extras.push(format!("{skipped_pinned} pinned kept"));
    }
    if skipped_old > 0 {
        extras.push(format!("{skipped_old} >14d skipped"));
    }
    if skipped_system > 0 {
        extras.push(format!("{skipped_system} system skipped"));
    }
    let suffix = if extras.is_empty() {
        String::new()
    } else {
        format!(" *({})*", extras.join(", "))
    };
    let done_msg = format!(
        "🧹 Deleted **{deleted_count}** {msg_word} in <#{}>.{suffix}",
        channel_id.get()
    );
    if confirmed_comp.is_some() {
        let done_card = vec![container(Color::DARK_GREEN, vec![text(done_msg)])];
        edit_v2_deferred(ctx, done_card, CreateAllowedMentions::new()).await;
    } else {
        ctx.say(done_msg).await?;
    }
    Ok(())
}

fn message_contains_link(content: &str) -> bool {
    let lower = content.to_lowercase();
    lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("discord.gg/")
        || lower.contains("discord.com/invite/")
        || lower.contains("www.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_slowmode_durations_cleanly() {
        assert_eq!(format_slowmode_duration(0), "Off");
        assert_eq!(format_slowmode_duration(45), "45s");
        assert_eq!(format_slowmode_duration(120), "2m");
        assert_eq!(format_slowmode_duration(3600), "1h");
        assert_eq!(format_slowmode_duration(3660), "1h 1m");
        assert_eq!(format_slowmode_duration(3665), "1h 1m 5s");
    }
}
