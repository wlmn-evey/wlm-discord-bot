use poise::serenity_prelude as serenity;
use serenity::{
    CreateModal, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, InputTextStyle,
};

use crate::bot::ui::{
    modal_checkbox, modal_note, modal_select_menu, modal_text_input, modal_text_input_with_min,
};
use crate::db::suggestions::{
    BODY_MAX_LEN, BODY_MIN_LEN, STAFF_RESPONSE_MAX_LEN, SUGGESTION_CATEGORIES, TITLE_MAX_LEN,
    TITLE_MIN_LEN,
};
use crate::serde_snowflake::truncate_chars;

pub const MODAL_SUBMIT: &str = "sug:modal:submit";
pub const MODAL_SUBMIT_ANON: &str = "sug:modal:submit:anon";
pub const MODAL_SUBMIT_NAMED: &str = "sug:modal:submit:named";
pub const MODAL_REJECT_PREFIX: &str = "sug:modal:reject:";

/// Decode `(expect_anonymous_allowed, requested_show_name)` from a Suggestion submit modal (`QA-06`).
pub fn parse_submit_modal_anonymity(
    custom_id: &str,
    show_name_checkbox: Option<bool>,
) -> (bool, bool) {
    if custom_id == MODAL_SUBMIT_ANON {
        (true, show_name_checkbox.unwrap_or(false))
    } else if custom_id == MODAL_SUBMIT_NAMED {
        (false, true)
    } else {
        match show_name_checkbox {
            Some(false) => (true, false),
            Some(true) => (true, true),
            None => (false, true),
        }
    }
}

pub const FIELD_CATEGORY: &str = "sug_category";
pub const FIELD_TITLE: &str = "sug_title";
pub const FIELD_BODY: &str = "sug_body";
pub const FIELD_SHOW_NAME: &str = "sug_show_name";
pub const FIELD_REJECT_REASON: &str = "sug_reject_reason";

/// Modals V2 form for submitting a new Suggestion Box item.
pub fn build_submit_modal<'a>(allow_anonymous: bool, require_approval: bool) -> CreateModal<'a> {
    let options: Vec<CreateSelectMenuOption<'a>> = SUGGESTION_CATEGORIES
        .iter()
        .enumerate()
        .map(|(idx, (value, label))| {
            CreateSelectMenuOption::new(*label, *value).default_selection(idx == 0)
        })
        .collect();

    let cat_menu = CreateSelectMenu::new(
        FIELD_CATEGORY,
        CreateSelectMenuKind::String {
            options: options.into(),
        },
    )
    .placeholder("Choose a category...")
    .min_values(1)
    .max_values(1)
    .required(true);

    let review_hint = if require_approval {
        "Short summary (5–150 chars). Reviewed by staff before posting publicly."
    } else {
        "Short summary (5–150 chars). Posted to the public suggestion board."
    };

    let mut components = vec![
        modal_select_menu(
            "Category",
            "What area of the server is this about?",
            cat_menu,
        ),
        modal_text_input_with_min(
            "Suggestion title",
            review_hint,
            FIELD_TITLE,
            InputTextStyle::Short,
            Some("e.g. Add a monthly book club event".to_string()),
            None,
            true,
            TITLE_MIN_LEN as u16,
            TITLE_MAX_LEN as u16,
        ),
        modal_text_input_with_min(
            "Details & why it helps",
            "Explain your idea clearly (10–3000 characters).",
            FIELD_BODY,
            InputTextStyle::Paragraph,
            Some("Describe your suggestion and how it would benefit the community...".to_string()),
            None,
            true,
            BODY_MIN_LEN as u16,
            BODY_MAX_LEN as u16,
        ),
    ];

    if allow_anonymous {
        components.push(modal_checkbox(
            "Show my name publicly",
            "Leave unchecked to post anonymously publicly (staff still see who submitted).",
            FIELD_SHOW_NAME,
            false,
        ));
    }

    let custom_id = if allow_anonymous {
        MODAL_SUBMIT_ANON
    } else {
        MODAL_SUBMIT_NAMED
    };

    CreateModal::new(custom_id, "Submit a Suggestion").components(components)
}

/// Modals V2 dialog for staff to optionally provide feedback when rejecting a pending suggestion.
pub fn build_reject_modal<'a>(suggestion_id: i64, title: &str) -> CreateModal<'a> {
    CreateModal::new(
        format!("{MODAL_REJECT_PREFIX}{suggestion_id}"),
        "Reject Suggestion",
    )
    .components(vec![
        modal_note(format!(
            "Rejecting **Suggestion #{suggestion_id}**: {}",
            truncate_chars(title, 180)
        )),
        modal_text_input(
            "Feedback for submitter (optional)",
            "Sent privately via DM if provided (e.g., duplicate or out of scope).",
            FIELD_REJECT_REASON,
            InputTextStyle::Paragraph,
            Some("Optional polite explanation...".to_string()),
            None,
            false,
            STAFF_RESPONSE_MAX_LEN.min(1000) as u16,
        ),
    ])
}
