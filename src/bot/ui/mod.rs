pub mod modals;
pub mod v2;

use std::pin::Pin;
use std::time::Duration;

use ::serenity::small_fixed_array::FixedString;
use futures_util::{Stream, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, CreateAllowedMentions, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, CreateModal, EditInteractionResponse, Message,
    MessageFlags, ModalInteraction, ModalInteractionCollector, ReactionType,
};
use tracing::warn;

use crate::bot::{BotContext, BotError};

pub use modals::{
    ModalValues, modal_checkbox, modal_checkbox_group, modal_note, modal_radio, modal_select_menu,
    modal_text_input, modal_text_input_with_min,
};
pub use v2::{
    V2_MAX_COMPONENTS, V2_MAX_TEXT_CHARS, button_row, container, disable_button_in_v2_components,
    divider, enforce_v2_text_budget, large_divider, pagination_row, revoked_access_card,
    safe_v2_text, section_button, section_thumb, select_row, spacer, text,
};

/// Upper bound (14m) on interactive V2 component collector lifetime, safely under Discord's
/// 15-minute interaction webhook token expiry so final cleanup edits always succeed while
/// per-iteration `timeout_at` enforces true sliding idle timeouts.
pub const V2_COLLECTOR_MAX_SECS: u64 = 14 * 60;

/// Construct a Discord Unicode emoji `ReactionType` safely (supports multi-codepoint emoji).
pub fn unicode_emoji(emoji: &str) -> ReactionType {
    ReactionType::Unicode(FixedString::from_str_trunc(emoji))
}

/// Build a channel `CreateMessage` with `IS_COMPONENTS_V2` set and zero top-level content/embeds.
pub fn v2_channel_message<'a>(
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) -> CreateMessage<'a> {
    CreateMessage::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .components(components)
        .allowed_mentions(allowed_mentions)
}

/// Send a Components V2 payload on an already-deferred slash command context (ephemeral or public).
/// Uses `EditInteractionResponse` directly on application commands so `content` and `embeds` are
/// completely omitted from the JSON payload (required by Discord's `IS_COMPONENTS_V2` contract).
pub async fn send_v2_deferred<'a>(
    ctx: BotContext<'_>,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) -> Result<Message, BotError> {
    match ctx {
        poise::Context::Application(app_ctx) => {
            let msg = app_ctx
                .interaction
                .edit_response(
                    ctx.http(),
                    EditInteractionResponse::new()
                        .flags(MessageFlags::IS_COMPONENTS_V2)
                        .components(components)
                        .allowed_mentions(allowed_mentions),
                )
                .await?;
            Ok(msg)
        }
        poise::Context::Prefix(_) => {
            let msg = ctx
                .channel_id()
                .send_message(ctx.http(), v2_channel_message(components, allowed_mentions))
                .await?;
            Ok(msg)
        }
    }
}

/// Update an existing slash command response in place (works for BOTH public and ephemeral messages,
/// including refreshing after a modal submit or stripping interactive buttons on timeout).
pub async fn edit_v2_deferred<'a>(
    ctx: BotContext<'_>,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) {
    if let poise::Context::Application(app_ctx) = ctx
        && let Err(err) = app_ctx
            .interaction
            .edit_response(
                ctx.http(),
                EditInteractionResponse::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(components)
                    .allowed_mentions(allowed_mentions),
            )
            .await
    {
        warn!(error = %err, "Failed to edit deferred Components V2 interaction response");
    }
}

/// Respond to a component interaction (button/select) by updating its V2 message in place.
pub async fn update_v2_component<'a>(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
) -> Result<(), serenity::Error> {
    let res = comp
        .create_response(
            http,
            CreateInteractionResponse::UpdateMessage(
                CreateInteractionResponseMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(components)
                    .allowed_mentions(allowed_mentions),
            ),
        )
        .await;
    if let Err(ref err) = res {
        warn!(
            custom_id = %comp.data.custom_id,
            error = %err,
            "Failed to update Components V2 interaction response"
        );
    }
    res
}

/// Send an ephemeral feedback notice in response to a component click (non-blocking).
pub fn spawn_ephemeral_click_notice(
    http: std::sync::Arc<serenity::Http>,
    comp: ComponentInteraction,
    msg: impl Into<String>,
) {
    let text = msg.into();
    tokio::spawn(async move {
        let _ = comp
            .create_response(
                &http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content(text)
                        .ephemeral(true),
                ),
            )
            .await;
    });
}

/// Non-blocking collector handle for an open Modals V2 dialog launched from a component click.
pub struct PendingModal<'a, T = ()> {
    pub tag: T,
    stream: Pin<Box<dyn Stream<Item = ModalInteraction> + Send + 'a>>,
    deadline: tokio::time::Instant,
}

impl<'a, T> PendingModal<'a, T> {
    /// Open `modal` in response to `comp` and subscribe a filtered collector for `ctx.author()`.
    pub async fn open(
        ctx: BotContext<'a>,
        comp: &ComponentInteraction,
        modal_id: &str,
        modal: CreateModal<'_>,
        tag: T,
        timeout_secs: u64,
    ) -> Option<Self> {
        let expected = modal_id.to_string();
        let caller_id = ctx.author().id;
        let stream = ModalInteractionCollector::new(ctx.serenity_context())
            .filter(move |m| m.data.custom_id.as_str() == expected && m.user.id == caller_id)
            .timeout(Duration::from_secs(timeout_secs + 5))
            .stream();

        if let Err(err) = comp
            .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
            .await
        {
            warn!(modal_id, error = %err, "Failed to open Modals V2 dialog");
            return None;
        }

        Some(Self {
            tag,
            stream: Box::pin(stream),
            deadline: tokio::time::Instant::now() + Duration::from_secs(timeout_secs),
        })
    }

    /// Wait for the modal submission until `self.deadline` expires.
    pub async fn next(&mut self) -> Option<ModalInteraction> {
        tokio::time::timeout_at(self.deadline, self.stream.next())
            .await
            .ok()
            .flatten()
    }
}

/// Open a Modals V2 dialog directly from a slash command (must be called BEFORE any defer/reply),
/// subscribing the collector stream BEFORE sending the modal response to avoid race windows.
pub async fn open_command_modal(
    ctx: BotContext<'_>,
    modal_id: &str,
    modal: CreateModal<'_>,
    timeout_secs: u64,
) -> Result<Option<ModalInteraction>, BotError> {
    let poise::Context::Application(app_ctx) = ctx else {
        return Ok(None);
    };
    let caller_id = ctx.author().id;
    let expected = modal_id.to_string();
    let mut stream = ModalInteractionCollector::new(ctx.serenity_context())
        .filter(move |m| m.data.custom_id.as_str() == expected && m.user.id == caller_id)
        .timeout(Duration::from_secs(timeout_secs + 5))
        .stream();

    app_ctx
        .interaction
        .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
        .await?;

    let state = ctx.data();
    let sub = tokio::select! {
        _ = state.shutdown.cancelled() => None,
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), stream.next()) => {
            res.ok().flatten()
        }
    };
    Ok(sub)
}

/// Defer a modal submission ephemerally so follow-up DB/Discord work never hits the 3s timeout.
pub async fn defer_modal_ephemeral(http: &serenity::Http, modal: &ModalInteraction) -> bool {
    modal
        .create_response(
            http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
        .is_ok()
}

/// Edit an ephemeral deferred modal response with safe `allowed_mentions`.
pub async fn reply_modal_ephemeral(
    http: &serenity::Http,
    modal: &ModalInteraction,
    content: impl Into<String>,
) {
    let _ = modal
        .edit_response(
            http,
            EditInteractionResponse::new()
                .content(content.into())
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
}
