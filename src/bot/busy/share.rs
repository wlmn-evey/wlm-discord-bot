use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, ComponentInteraction, ComponentInteractionCollector,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseFollowup, EditInteractionResponse, MessageFlags, Permissions,
};

use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{edit_v2_deferred, send_v2_deferred, unicode_emoji, v2_channel_message};
use crate::bot::{BotContext, BotError};
use crate::state::AppState;

use super::{ChannelBusyLevel, channel_busy_level};

const SHARE_BUTTON_TIMEOUT_SECS: u64 = 90;
const SHARE_USER_COOLDOWN: Duration = Duration::from_secs(30);

fn try_claim_share_slot(state: &AppState, guild_id: u64, user_id: u64) -> bool {
    let now = Instant::now();
    if state.share_cooldowns.len() > 500 {
        state.share_cooldowns.retain(|_, until| *until > now);
    }
    let next = now + SHARE_USER_COOLDOWN;
    match state.share_cooldowns.entry((guild_id, user_id)) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            if *occ.get() > now {
                false
            } else {
                *occ.get_mut() = next;
                true
            }
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert(next);
            true
        }
    }
}

/// Verify the clicking member is actually allowed to post publicly in `ctx.channel_id()`
/// (blocks `#waiting-room`, timed-out members, `/lock`'d or read-only channels, and locked threads).
async fn check_member_can_share_in_channel(
    ctx: BotContext<'_>,
    comp: &ComponentInteraction,
) -> Result<serenity::GuildId, &'static str> {
    let Some(guild_id) = ctx.guild_id() else {
        return Err("Cards can only be shared inside a server channel.");
    };
    let state = ctx.data();
    let cid = ctx.channel_id().get();
    let gcfg = state.guild_config(guild_id.get()).await;
    if gcfg.approval_waiting_room_channel_id == Some(cid) {
        return Err("Cards can't be shared in the waiting room.");
    }
    let Some(guild) = ctx.cache().guild(guild_id) else {
        return Err("I couldn't verify your channel permissions right now. Try again in a moment!");
    };
    let Some(member) = comp
        .member
        .as_deref()
        .or_else(|| guild.members.get(&comp.user.id))
    else {
        return Err("I couldn't verify your server membership right now.");
    };
    if member
        .communication_disabled_until
        .is_some_and(|until| until.unix_timestamp() > Utc::now().timestamp())
    {
        return Err("You can't share cards to chat while timed out.");
    }

    if let Some(ch) = guild.viewable_channels.get(&ChannelId::new(cid)) {
        let perms = guild.user_permissions_in(ch, member);
        if !perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES) {
            return Err("You don't have permission to post messages in this channel.");
        }
        return Ok(guild_id);
    }

    if let Some(th) = guild.threads.iter().find(|t| t.id.get() == cid) {
        let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
            return Err("I couldn't verify posting permissions for this thread.");
        };
        let perms = guild.user_permissions_in(parent, member);
        let thread_closed = th.thread_metadata.locked() || th.thread_metadata.archived();
        if thread_closed && !perms.contains(Permissions::MANAGE_THREADS) {
            return Err("This thread is locked or archived, so cards can't be shared here.");
        }
        if !perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS) {
            return Err("You don't have permission to post messages in this thread.");
        }
        return Ok(guild_id);
    }

    Err("I couldn't verify posting permissions for this channel.")
}

/// Build the standard `📢 Share in Chat` button for private (ephemeral) info screens.
pub fn make_share_button<'a>(custom_id: impl Into<String>, label: &str) -> CreateButton<'a> {
    CreateButton::new(custom_id.into())
        .label(label.to_string())
        .emoji(unicode_emoji("📢"))
        .style(ButtonStyle::Secondary)
}

/// Build the disabled `✅ Shared to Chat` confirmation button after sharing succeeds.
pub fn make_shared_done_button<'a>(custom_id: impl Into<String>) -> CreateButton<'a> {
    CreateButton::new(custom_id.into())
        .label("Shared to Chat")
        .emoji(unicode_emoji("✅"))
        .style(ButtonStyle::Success)
        .disabled(true)
}

/// Check member posting permissions, busy-awareness, and per-user share cooldown, then post a
/// public V2 card snapshot into `ctx.channel_id()` with zero pings.
pub async fn post_shared_card(
    ctx: BotContext<'_>,
    comp: &ComponentInteraction,
    public_card: Vec<CreateComponent<'_>>,
) -> Result<(), &'static str> {
    let guild_id = check_member_can_share_in_channel(ctx, comp).await?;
    let gid = guild_id.get();

    let state = ctx.data();
    if channel_busy_level(&state, ctx.cache(), guild_id, ctx.channel_id()).await
        == ChannelBusyLevel::VeryBusy
    {
        return Err(
            "Chat is moving super fast right now—try sharing once things calm down (or in a bot channel)!",
        );
    }
    let uid = ctx.author().id.get();
    if !try_claim_share_slot(&state, gid, uid) {
        return Err("Give chat a quick breather before sharing another card (30s cooldown).");
    }
    if ctx
        .channel_id()
        .send_message(
            ctx.http(),
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
        .is_err()
    {
        state.share_cooldowns.remove(&(gid, uid));
        return Err(
            "I couldn't post in this channel—check that I have Send Messages permission here.",
        );
    }
    Ok(())
}

/// Send an already-deferred ephemeral V2 card with an optional `📢 Share in Chat` button and
/// handle clicks cleanly for up to 90 seconds before removing the expired button.
pub async fn send_ephemeral_with_share<F>(
    ctx: BotContext<'_>,
    share_label: &str,
    render_card: F,
) -> Result<(), BotError>
where
    F: for<'a> Fn(Option<CreateButton<'a>>, Option<&str>) -> Vec<CreateComponent<'a>>,
{
    let share_id = format!("share_card_{}", ctx.id());
    let initial = render_card(Some(make_share_button(&share_id, share_label)), None);
    send_v2_deferred(ctx, initial, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let filter_id = share_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == filter_id)
        .timeout(Duration::from_secs(SHARE_BUTTON_TIMEOUT_SECS))
        .stream();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(SHARE_BUTTON_TIMEOUT_SECS);
    let mut shared = false;
    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() || comp.user.id != caller_id {
            continue;
        }
        // ACK immediately (<3s) before any display-name lookup, DB read, or channel send_message.
        let _ = comp
            .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
            .await;

        let sharer_name = invoker_display_name(ctx).await;
        let footer = format!("-# Shared by {sharer_name}");
        let public_card = render_card(None, Some(&footer));
        match post_shared_card(ctx, &comp, public_card).await {
            Ok(()) => {
                let done_card = render_card(Some(make_shared_done_button(&share_id)), None);
                let _ = comp
                    .edit_response(
                        ctx.http(),
                        EditInteractionResponse::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(done_card)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                shared = true;
                break;
            }
            Err(reason) => {
                let _ = comp
                    .create_followup(
                        ctx.http(),
                        CreateInteractionResponseFollowup::new()
                            .content(reason)
                            .ephemeral(true),
                    )
                    .await;
            }
        }
    }

    if !shared {
        let cleaned = render_card(None, None);
        edit_v2_deferred(ctx, cleaned, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

/// Complete an already-ACKed `📢 Share` button click inside an existing paginated collector loop.
/// Caller MUST ACK `comp` with `CreateInteractionResponse::Acknowledge` before rendering cards.
pub async fn handle_paginated_share_click(
    ctx: BotContext<'_>,
    comp: &ComponentInteraction,
    public_card: Vec<CreateComponent<'_>>,
    updated_ephemeral_card: Vec<CreateComponent<'_>>,
) -> bool {
    match post_shared_card(ctx, comp, public_card).await {
        Ok(()) => {
            let _ = comp
                .edit_response(
                    ctx.http(),
                    EditInteractionResponse::new()
                        .flags(MessageFlags::IS_COMPONENTS_V2)
                        .components(updated_ephemeral_card)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
            true
        }
        Err(reason) => {
            let _ = comp
                .create_followup(
                    ctx.http(),
                    CreateInteractionResponseFollowup::new()
                        .content(reason)
                        .ephemeral(true),
                )
                .await;
            false
        }
    }
}
