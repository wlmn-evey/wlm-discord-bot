//! Discord forms that still work however long someone takes over them, and after a restart.
//!
//! The bot keeps no record of the forms it has opened. Everything a form needs is written into its
//! ID (see [`Form`]), Discord sends that ID back with the answers, and [`handle_form_interaction`]
//! works out what to do from there.
//!
//! To add a form:
//!
//! 1. Add it to [`Form`], and to the two `match`es that write and read its ID.
//! 2. Write a builder that calls [`Form::id`], and next to it a function that takes a
//!    [`Submission`] and does the work.
//! 3. In `submit.rs`, say who may send it and call that function.
//!
//! The compiler asks for the last step once the first is done.
//!
//! Opening a form and sending it can be days apart. So the function that does the work has to
//! check everything again, as if the checks made when the form was opened had never happened.

mod id;
mod lists;
mod reply;
mod submit;

use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, CreateInteractionResponse, CreateModal, GuildId, Member,
    ModalInteraction, UserId,
};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::ui::ModalValues;
use crate::bot::{BotContext, BotError};

pub(crate) use id::Form;
pub use lists::OpenLists;
pub(crate) use lists::{ListEvent, OpenList, TakenOff};
pub(crate) use reply::{accept, code_blocks, reply_to, reply_with_typed_text};
pub use submit::{answer_unrecognized_form, submit_form};
pub(crate) use submit::{handle_form_interaction, wait_for_server};

/// How a form ended, in words for the person who sent it.
///
/// `Ok` means what they typed has been saved or sent. `Err` means some or all of it hasn't,
/// whatever the reason, so on an `Err` they also get back everything they typed.
pub(crate) type FormResult = Result<String, String>;

/// How a form ended, and who it took off the list it was opened from.
pub(crate) struct Outcome {
    pub(crate) reply: FormResult,
    pub(crate) dealt_with: Vec<UserId>,
}

impl From<FormResult> for Outcome {
    fn from(reply: FormResult) -> Self {
        Self {
            reply,
            dealt_with: Vec::new(),
        }
    }
}

/// For a form that can be refused before it gets as far as doing anything.
impl From<Result<Self, String>> for Outcome {
    fn from(result: Result<Self, String>) -> Self {
        result.unwrap_or_else(|reason| FormResult::Err(reason).into())
    }
}

/// A form that was sent by someone who is allowed to send it.
#[derive(Clone, Copy)]
pub(crate) struct Submission<'a> {
    pub(crate) ctx: ActionCtx<'a>,
    pub(crate) guild_id: GuildId,
    /// Whoever sent the form, with the roles they have now.
    pub(crate) actor: &'a Member,
    pub(crate) modal: &'a ModalInteraction,
}

impl Submission<'_> {
    pub(crate) fn values(&self) -> ModalValues {
        ModalValues::extract(&self.modal.data.components)
    }
}

/// Shows a form in answer to a command. It has to be the command's first reply.
pub(crate) async fn open_from_command(
    ctx: BotContext<'_>,
    modal: CreateModal<'_>,
) -> Result<(), BotError> {
    if let poise::Context::Application(app_ctx) = ctx {
        app_ctx
            .interaction
            .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
            .await?;
    }
    Ok(())
}

/// Shows a form in answer to a click on a list. The list carries on either way.
pub(crate) async fn open_from_list(
    http: &serenity::Http,
    click: &ComponentInteraction,
    modal: CreateModal<'_>,
) {
    if let Err(err) = click
        .create_response(http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(custom_id = %click.data.custom_id, error = %err, "Failed to open a form");
    }
}
