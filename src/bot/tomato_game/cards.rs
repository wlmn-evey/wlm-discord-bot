use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, CreateAllowedMentions, CreateButton, CreateComponent, EditMessage,
    Message, MessageFlags,
};
use tracing::warn;

use crate::bot::BotContext;
use crate::bot::busy::{ChannelBusyLevel, channel_busy_level};
use crate::bot::ui::{button_row, container, divider, text, update_v2_component};

/// Build a compact Components V2 Tomato Game action/result card with an accent color,
/// markdown body, optional footer note, and optional action buttons inside the Container.
pub(super) fn action_card<'a>(
    accent: Color,
    body: impl Into<String>,
    footer: Option<&str>,
    buttons: Vec<CreateButton<'a>>,
) -> Vec<CreateComponent<'a>> {
    let mut children = vec![text(body.into())];
    if !buttons.is_empty() {
        children.push(divider());
        children.push(button_row(buttons));
    }
    if let Some(foot) = footer
        && !foot.trim().is_empty()
    {
        children.push(text(format!("-# {foot}")));
    }
    vec![container(accent, children)]
}

/// Edit an existing Components V2 public message in place.
pub(super) async fn edit_v2_message<'a>(
    http: &serenity::Http,
    msg: &mut Message,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) -> Result<(), serenity::Error> {
    msg.edit(
        http,
        EditMessage::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .allowed_mentions(allowed_mentions),
    )
    .await
}

/// Update a V2 message via component interaction response, falling back to direct message edit
/// if the interaction token expired or Discord returned a transient error.
pub(super) async fn update_or_edit_v2<'a>(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    msg: &mut Message,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) {
    if let Err(err) =
        update_v2_component(http, comp, components.clone(), allowed_mentions.clone()).await
    {
        warn!(error = %err, "Failed to update Tomato V2 interaction; falling back to edit");
        let _ = edit_v2_message(http, msg, components, allowed_mentions).await;
    }
}

/// Build the settled (buttonless) Tomato throw result card, compacting to a single recap line
/// when the channel is currently busy so completed throws never clog lively chats.
pub(super) async fn settled_throw_card(
    ctx: BotContext<'_>,
    color: Color,
    full_text: &str,
) -> Vec<CreateComponent<'static>> {
    let is_busy = match ctx.guild_id() {
        Some(gid) => {
            channel_busy_level(&ctx.data(), ctx.cache(), gid, ctx.channel_id()).await
                != ChannelBusyLevel::Quiet
        }
        None => false,
    };
    let body = if is_busy {
        let lines: Vec<&str> = full_text.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() >= 2 {
            lines[1..].join(" · ")
        } else {
            full_text.to_string()
        }
    } else {
        full_text.to_string()
    };
    action_card(color, body, None, vec![])
}
