pub mod modals;
pub mod v2;

use ::serenity::small_fixed_array::FixedString;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, CreateAllowedMentions, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditInteractionResponse, Message,
    MessageFlags, ReactionType,
};
use tracing::warn;

use crate::bot::{BotContext, BotError};

pub use modals::{ModalValues, modal_checkbox, modal_note, modal_radio, modal_text_input};
pub use v2::{
    V2_MAX_COMPONENTS, V2_MAX_TEXT_CHARS, button_row, container, divider, large_divider,
    pagination_row, revoked_access_card, safe_v2_text, section_button, section_thumb, select_row,
    spacer, text,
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
            let handle = ctx
                .send(
                    poise::CreateReply::default()
                        .flags(MessageFlags::IS_COMPONENTS_V2)
                        .components(components)
                        .allowed_mentions(allowed_mentions),
                )
                .await?;
            Ok(handle.into_message().await?)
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
