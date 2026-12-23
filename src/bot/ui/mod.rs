pub mod modals;
pub mod v2;

use ::serenity::small_fixed_array::FixedString;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, CreateAllowedMentions, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditInteractionResponse, Message,
    MessageFlags, ReactionType, UserId,
};
use tracing::warn;

use crate::bot::{BotContext, BotError};

pub use modals::{
    ModalValues, modal_checkbox, modal_checkbox_group, modal_note, modal_radio, modal_select_menu,
    modal_text_input, modal_text_input_with_min, typed_text,
};
pub use v2::{
    SemanticTone, V2_MAX_COMPONENTS, V2_MAX_TEXT_CHARS, button_row, container,
    disable_button_in_v2_components, divider, enforce_v2_text_budget, has_leading_status_glyph,
    is_status_glyph_char, large_divider, pagination_row, prefix_semantic_glyph,
    revoked_access_card, safe_v2_text, section_button, section_thumb, select_row, semantic_card,
    semantic_glyph_for_color, spacer, text,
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

/// Sends someone a card in private. `false` if it didn't reach them, mostly because they don't take
/// private messages from the bot.
pub async fn send_private_card(
    http: &serenity::Http,
    member: UserId,
    card: CreateComponent<'_>,
) -> bool {
    let Ok(chat) = member.create_dm_channel(http).await else {
        return false;
    };
    let message = v2_channel_message(vec![card], CreateAllowedMentions::new());
    chat.id.widen().send_message(http, message).await.is_ok()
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

#[derive(serde::Serialize)]
struct V2FollowupPayload<'a> {
    components: Vec<CreateComponent<'a>>,
    flags: MessageFlags,
    allowed_mentions: CreateAllowedMentions<'a>,
}

#[derive(serde::Serialize)]
struct TextFollowupPayload<'a> {
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    flags: Option<MessageFlags>,
    allowed_mentions: CreateAllowedMentions<'a>,
}

/// Send a Components V2 interaction followup message (public or ephemeral) without relying on
/// Serenity's `CreateInteractionResponseFollowup`, whose pinned revision serializes `"embeds": null`
/// (which Discord rejects with HTTP 400 / 50035 when `IS_COMPONENTS_V2` is set).
pub async fn send_v2_followup<'a>(
    http: &serenity::Http,
    interaction_token: &str,
    components: Vec<CreateComponent<'a>>,
    allowed_mentions: CreateAllowedMentions<'a>,
    ephemeral: bool,
) -> Result<Message, serenity::Error> {
    let flags = if ephemeral {
        MessageFlags::IS_COMPONENTS_V2 | MessageFlags::EPHEMERAL
    } else {
        MessageFlags::IS_COMPONENTS_V2
    };
    let payload = V2FollowupPayload {
        components,
        flags,
        allowed_mentions,
    };
    let res = http
        .create_followup_message(interaction_token, &payload, Vec::new())
        .await;
    if let Err(ref err) = res {
        warn!(ephemeral, error = %err, "Failed to send Components V2 interaction followup");
    }
    res
}

/// Send a plain-text interaction followup message (public or ephemeral) while omitting `embeds`
/// cleanly from the serialized JSON body.
pub async fn send_text_followup<'a>(
    http: &serenity::Http,
    interaction_token: &str,
    content: &'a str,
    allowed_mentions: CreateAllowedMentions<'a>,
    ephemeral: bool,
) -> Result<Message, serenity::Error> {
    let payload = TextFollowupPayload {
        content,
        flags: ephemeral.then_some(MessageFlags::EPHEMERAL),
        allowed_mentions,
    };
    let res = http
        .create_followup_message(interaction_token, &payload, Vec::new())
        .await;
    if let Err(ref err) = res {
        warn!(ephemeral, error = %err, "Failed to send text interaction followup");
    }
    res
}

#[cfg(test)]
mod tests {
    use super::serenity::Color;
    use super::*;

    #[test]
    fn v2_followup_payload_omits_legacy_fields() {
        let payload = V2FollowupPayload {
            components: vec![container(Color::BLUE, vec![text("Hello Goose!")])],
            flags: MessageFlags::IS_COMPONENTS_V2,
            allowed_mentions: CreateAllowedMentions::new(),
        };
        let json = serde_json::to_value(&payload).expect("serialize V2 followup payload");
        let obj = json.as_object().expect("JSON object");
        assert!(!obj.contains_key("embeds"), "V2 followup must omit embeds");
        assert!(
            !obj.contains_key("content"),
            "V2 followup must omit content"
        );
        assert!(
            !obj.contains_key("attachments"),
            "V2 followup must omit empty attachments"
        );
        assert_eq!(obj["flags"], MessageFlags::IS_COMPONENTS_V2.bits());
        assert!(obj["components"].is_array());
    }

    #[test]
    fn text_followup_payload_omits_embeds_and_sets_ephemeral_flag() {
        let eph = TextFollowupPayload {
            content: "Cooldown active",
            flags: Some(MessageFlags::EPHEMERAL),
            allowed_mentions: CreateAllowedMentions::new(),
        };
        let json = serde_json::to_value(&eph).expect("serialize text followup payload");
        let obj = json.as_object().expect("JSON object");
        assert!(
            !obj.contains_key("embeds"),
            "text followup must omit embeds"
        );
        assert_eq!(obj["content"], "Cooldown active");
        assert_eq!(obj["flags"], MessageFlags::EPHEMERAL.bits());

        let pub_msg = TextFollowupPayload {
            content: "Public followup",
            flags: None,
            allowed_mentions: CreateAllowedMentions::new(),
        };
        let pub_json = serde_json::to_value(&pub_msg).expect("serialize public text followup");
        assert!(!pub_json.as_object().unwrap().contains_key("flags"));
    }
}
