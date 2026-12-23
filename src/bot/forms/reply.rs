//! Accepting a form, and answering whoever sent it.
//!
//! Once a form is accepted it closes on the person's screen, and from then on their words are only
//! here. So the answers in this file keep trying when the connection to Discord is bad.

use poise::serenity_prelude as serenity;
use serenity::{
    CreateAllowedMentions, CreateInteractionResponse, CreateInteractionResponseMessage,
    EditInteractionResponse, ModalInteraction,
};
use tracing::warn;

use crate::bot::retry::{is_unclear, until_clear_answer};
use crate::bot::ui::{send_text_followup, typed_text};
use crate::state::AppState;

/// Discord's limit for one message.
const MESSAGE_MAX_CHARS: usize = 2_000;
/// How much of what someone typed goes in one code block, leaving room for the text around it.
const TYPED_BLOCK_CHARS: usize = 1_900;

/// Accepts a form, with a private reply still to come. Discord allows a bot 3 seconds for this, so
/// it comes before any of the work.
///
/// Returns whether to go on with the form. If not, then it is still open on the person's screen
/// and they can send it again, or it was delivered twice and is already being handled. Doing what
/// it asks for would be wrong either way.
pub(crate) async fn accept(
    http: &serenity::Http,
    state: &AppState,
    modal: &ModalInteraction,
) -> bool {
    if !state.is_first_delivery(modal.id.get()) {
        return false;
    }
    let promise = CreateInteractionResponseMessage::new().ephemeral(true);
    let accepted = match modal
        .create_response(http, CreateInteractionResponse::Defer(promise))
        .await
    {
        // Discord may have accepted it all the same. If so, there is a reply to look up.
        Err(err) if is_unclear(&err) => until_clear_answer(|| modal.get_response(http))
            .await
            .map(|_| ()),
        answer => answer,
    };
    if let Err(err) = &accepted {
        warn!(
            custom_id = %modal.data.custom_id,
            unclear = is_unclear(err),
            error = %err,
            "Discord didn't accept a form as far as we know, so nothing was done"
        );
    }
    accepted.is_ok()
}

/// Fills in the private reply to a form that was accepted. Nobody is pinged by it.
pub(crate) async fn reply_to(http: &serenity::Http, modal: &ModalInteraction, text: &str) {
    let edited = until_clear_answer(|| {
        let reply = EditInteractionResponse::new()
            .content(text)
            .allowed_mentions(CreateAllowedMentions::new());
        modal.edit_response(http, reply)
    })
    .await;
    if let Err(err) = edited {
        warn!(custom_id = %modal.data.custom_id, error = %err, "Couldn't answer whoever sent a form");
    }
}

/// Says why a form didn't go through and gives back everything the person typed, so that they
/// never have to write it again. The form has to have been accepted already.
pub(crate) async fn reply_with_typed_text(
    http: &serenity::Http,
    modal: &ModalInteraction,
    reason: &str,
) {
    let messages = messages_with_typed_text(reason, &typed_text(&modal.data.components));
    let Some((first, rest)) = messages.split_first() else {
        return;
    };
    reply_to(http, modal, first).await;
    for message in rest {
        // This says so in the log each time it doesn't work.
        let _ = until_clear_answer(|| {
            let nobody = CreateAllowedMentions::new();
            send_text_followup(http, &modal.token, message, nobody, true)
        })
        .await;
    }
}

/// The messages to send: the reason first, then what was typed, in blocks that are easy to copy.
/// There is always at least one, and none is longer than Discord allows.
fn messages_with_typed_text(reason: &str, typed: &[String]) -> Vec<String> {
    let mut messages = vec![reason.to_string()];
    let blocks = typed.iter().flat_map(|text| code_blocks(text));
    for (index, block) in blocks.enumerate() {
        let part = if index == 0 {
            format!("Here's what you typed, so you don't have to write it again:\n{block}")
        } else {
            block
        };
        let gap = if index == 0 { "\n\n" } else { "\n" };
        match messages.last_mut() {
            Some(last) if chars(last) + chars(gap) + chars(&part) <= MESSAGE_MAX_CHARS => {
                last.push_str(gap);
                last.push_str(&part);
            }
            _ => messages.push(part),
        }
    }
    messages
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// Someone's own words in blocks that are easy to copy, each short enough for one message.
pub(crate) fn code_blocks(text: &str) -> Vec<String> {
    // Three backticks in a row would end the block early. An invisible character after every
    // second one keeps them apart.
    let text: Vec<char> = text.replace("``", "`\u{200B}`").chars().collect();
    text.chunks(TYPED_BLOCK_CHARS)
        .map(|part| format!("```\n{}\n```", part.iter().collect::<String>()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_comes_back_whole_and_in_order() {
        let typed = ["@".repeat(4_000), "short".to_string(), "é".repeat(1_900)];
        let messages = messages_with_typed_text("It didn't work.", &typed);

        assert!(messages[0].starts_with("It didn't work."));
        for message in &messages {
            assert!(chars(message) <= MESSAGE_MAX_CHARS, "{}", chars(message));
            // Every message closes the blocks it opens.
            assert_eq!(message.matches("```").count() % 2, 0, "{message}");
        }
        let shown = messages.concat();
        assert_eq!(shown.matches('@').count(), 4_000);
        assert_eq!(shown.matches('é').count(), 1_900);
        let position = |text: &str| shown.find(text).unwrap();
        assert!(position("@") < position("short") && position("short") < position("é"));
    }

    #[test]
    fn backticks_never_end_the_block_early() {
        for count in 1..=8 {
            let typed = format!("before {} after", "`".repeat(count));
            let messages = messages_with_typed_text("No.", std::slice::from_ref(&typed));
            let [message] = messages.as_slice() else {
                panic!("one short text fits in one message");
            };
            // The only ones left are the two around the block.
            assert_eq!(message.matches("```").count(), 2, "{message}");
            assert!(
                message.replace('\u{200B}', "").contains(&typed),
                "{message}"
            );
        }
    }

    #[test]
    fn a_form_without_any_text_only_gets_the_reason() {
        assert_eq!(messages_with_typed_text("No.", &[]), ["No."]);
    }
}
