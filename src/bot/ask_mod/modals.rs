use poise::serenity_prelude as serenity;
use serenity::{
    CreateModal, CreateRadioGroupOption, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, InputTextStyle,
};

use crate::bot::ui::{
    modal_note, modal_radio, modal_select_menu, modal_text_input, modal_text_input_with_min,
};
use crate::db::ask_mod::{
    ASK_MOD_TOPICS, MESSAGE_MAX_LEN, MESSAGE_MIN_LEN, SUBJECT_MAX_LEN, SUBJECT_MIN_LEN,
    SUMMARY_MAX_LEN,
};
use crate::serde_snowflake::truncate_chars;

pub const MODAL_OPEN: &str = "modq:modal:open";
pub const MODAL_CLOSE_PREFIX: &str = "modq:modal:close:";

pub const FIELD_TOPIC: &str = "modq_topic";
pub const FIELD_SUBJECT: &str = "modq_subject";
pub const FIELD_MESSAGE: &str = "modq_message";
pub const FIELD_CLOSE_OUTCOME: &str = "modq_close_outcome";
pub const FIELD_CLOSE_SUMMARY: &str = "modq_close_summary";

/// Modals V2 dialog for opening a private Ask a Mod thread.
pub fn build_ask_mod_modal<'a>() -> CreateModal<'a> {
    let options: Vec<CreateSelectMenuOption<'a>> = ASK_MOD_TOPICS
        .iter()
        .enumerate()
        .map(|(idx, (value, label))| {
            CreateSelectMenuOption::new(*label, *value).default_selection(idx == 0)
        })
        .collect();

    let topic_menu = CreateSelectMenu::new(
        FIELD_TOPIC,
        CreateSelectMenuKind::String {
            options: options.into(),
        },
    )
    .placeholder("What is your question about?")
    .min_values(1)
    .max_values(1)
    .required(true);

    CreateModal::new(MODAL_OPEN, "Ask a Mod").components(vec![
        modal_note("You and moderators can use this **private thread**. The staff dashboard keeps the transcript after closure until erasure. When the bot receives a deletion for a thread reply, it removes that reply’s text and attachment links. To erase the original inquiry, use Privacy Settings."),
        modal_select_menu("Topic", "Helps route your question to the right moderator.", topic_menu),
        modal_text_input_with_min(
            "Subject",
            "A brief summary (3–100 characters).",
            FIELD_SUBJECT,
            InputTextStyle::Short,
            Some("e.g. Question about event hosting rules".to_string()),
            None,
            true,
            SUBJECT_MIN_LEN as u16,
            SUBJECT_MAX_LEN as u16,
        ),
        modal_text_input_with_min(
            "Your question",
            "Share as much detail as you'd like — you can keep chatting in the private thread too.",
            FIELD_MESSAGE,
            InputTextStyle::Paragraph,
            Some("What would you like to ask the moderation team?".to_string()),
            None,
            true,
            MESSAGE_MIN_LEN as u16,
            MESSAGE_MAX_LEN as u16,
        ),
    ])
}

/// Modals V2 dialog for staff closing or resolving an Ask a Mod thread.
pub fn build_close_modal<'a>(inquiry_id: i64, subject: &str) -> CreateModal<'a> {
    CreateModal::new(
        format!("{MODAL_CLOSE_PREFIX}{inquiry_id}"),
        "Close Ask a Mod Thread",
    )
    .components(vec![
        modal_note(format!(
            "Closing **Inquiry #{inquiry_id}**: {}\n-# The private thread will be locked and archived.",
            truncate_chars(subject, 160)
        )),
        modal_radio(
            "Outcome",
            "Choose how to record this thread.",
            FIELD_CLOSE_OUTCOME,
            vec![
                CreateRadioGroupOption::new("Resolved — Question answered", "resolved")
                    .default_selection(true),
                CreateRadioGroupOption::new("Closed — No further action needed", "closed"),
            ],
            true,
        ),
        modal_text_input(
            "Closing summary (optional)",
            "Shown in the thread and optional close DM to the member.",
            FIELD_CLOSE_SUMMARY,
            InputTextStyle::Paragraph,
            Some("Optional brief wrap-up note...".to_string()),
            None,
            false,
            SUMMARY_MAX_LEN as u16,
        ),
    ])
}
