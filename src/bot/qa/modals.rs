use std::collections::HashSet;

use poise::serenity_prelude as serenity;
use serenity::{
    CreateModal, CreateModalComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, InputTextStyle,
};

use crate::bot::ui::{modal_checkbox, modal_note, modal_select_menu, modal_text_input};
use crate::db::qa::{
    DISCORD_MODAL_BODY_MAX_LEN, MAX_TAGS_PER_QUESTION, MOD_REASON_MAX_LEN, QaCategoryRow,
    QaQuestionRow, QaTagRow, TITLE_MAX_LEN,
};
use crate::serde_snowflake::truncate_chars;

pub const MODAL_ASK: &str = "qa:modal:ask";
pub const MODAL_ASK_CAT_PREFIX: &str = "qa:modal:ask_cat:";
pub const MODAL_ANSWER_PREFIX: &str = "qa:modal:answer:";
pub const MODAL_EDIT_PREFIX: &str = "qa:modal:edit:";
pub const MODAL_REJECT_Q_PREFIX: &str = "qa:modal:reject:q:";
pub const MODAL_REJECT_A_PREFIX: &str = "qa:modal:reject:a:";

pub const FIELD_CATEGORY: &str = "qa_category";
pub const FIELD_TITLE: &str = "qa_title";
pub const FIELD_BODY: &str = "qa_body";
pub const FIELD_TAGS: &str = "qa_tags";
pub const FIELD_SHOW_NAME: &str = "qa_show_name";
pub const FIELD_REJECT_REASON: &str = "qa_reject_reason";

pub const MAX_DISCORD_SELECT_OPTIONS: usize = 25;

/// Merge tag IDs submitted from a Discord edit modal (which can only display the first
/// `MAX_DISCORD_SELECT_OPTIONS` = 25 guild tags) with any previously attached tags beyond index 25
/// so editing a question via Discord modal never silently strips hidden tags.
pub fn merge_modal_edited_tag_ids(
    all_tags: &[QaTagRow],
    existing_tags: &[QaTagRow],
    submitted_visible_ids: &[i64],
) -> Vec<i64> {
    let visible_ids: HashSet<i64> = all_tags
        .iter()
        .take(MAX_DISCORD_SELECT_OPTIONS)
        .map(|t| t.id)
        .collect();

    let mut hidden_existing: Vec<i64> = Vec::new();
    for tag in existing_tags {
        if !visible_ids.contains(&tag.id) && !hidden_existing.contains(&tag.id) {
            hidden_existing.push(tag.id);
        }
    }

    let mut merged: Vec<i64> = Vec::with_capacity(MAX_TAGS_PER_QUESTION);
    let visible_cap = MAX_TAGS_PER_QUESTION.saturating_sub(hidden_existing.len());
    for &id in submitted_visible_ids {
        if merged.len() >= visible_cap {
            break;
        }
        if !merged.contains(&id) {
            merged.push(id);
        }
    }
    for id in hidden_existing {
        if merged.len() >= MAX_TAGS_PER_QUESTION {
            break;
        }
        if !merged.contains(&id) {
            merged.push(id);
        }
    }
    merged
}

fn build_tags_select<'a>(
    tags: &[QaTagRow],
    selected_ids: &HashSet<i64>,
) -> Option<CreateModalComponent<'a>> {
    if tags.is_empty() {
        return None;
    }
    let visible_tags: Vec<&QaTagRow> = tags.iter().take(MAX_DISCORD_SELECT_OPTIONS).collect();
    let visible_id_set: HashSet<i64> = visible_tags.iter().map(|t| t.id).collect();
    let hidden_selected_count = selected_ids
        .iter()
        .filter(|id| !visible_id_set.contains(id))
        .count();
    let available_slots = MAX_TAGS_PER_QUESTION.saturating_sub(hidden_selected_count);
    if available_slots == 0 {
        return None;
    }
    let options: Vec<CreateSelectMenuOption<'a>> = visible_tags
        .iter()
        .map(|t| {
            CreateSelectMenuOption::new(truncate_chars(&t.name, 100), t.id.to_string())
                .default_selection(selected_ids.contains(&t.id))
        })
        .collect();
    let max_vals = (visible_tags.len().min(available_slots)) as u8;
    let menu = CreateSelectMenu::new(
        FIELD_TAGS,
        CreateSelectMenuKind::String {
            options: options.into(),
        },
    )
    .placeholder("Optional — choose up to 5 tags")
    .min_values(0)
    .max_values(max_vals)
    .required(false);

    let desc = if hidden_selected_count > 0 {
        format!(
            "Pick up to {max_vals} visible tags ({hidden_selected_count} existing tag(s) beyond the first {MAX_DISCORD_SELECT_OPTIONS} will be preserved)."
        )
    } else if tags.len() > MAX_DISCORD_SELECT_OPTIONS {
        format!(
            "Pick up to {max_vals} tags (showing first {MAX_DISCORD_SELECT_OPTIONS} of {}).",
            tags.len()
        )
    } else {
        format!("Pick up to {max_vals} tags to help people find this question.")
    };

    Some(modal_select_menu("Tags (optional)", desc, menu))
}

/// One-form Modals V2 dialog for asking a question (used when 1..=25 enabled categories exist).
/// Holds at most 5 components: Category, Question title, Details, optional Tags, Show-name checkbox.
pub fn build_ask_modal<'a>(categories: &[QaCategoryRow], tags: &[QaTagRow]) -> CreateModal<'a> {
    let cat_options: Vec<CreateSelectMenuOption<'a>> = categories
        .iter()
        .take(MAX_DISCORD_SELECT_OPTIONS)
        .map(|c| {
            let mut opt =
                CreateSelectMenuOption::new(truncate_chars(&c.name, 100), c.id.to_string());
            if let Some(desc) = &c.description
                && !desc.trim().is_empty()
            {
                opt = opt.description(truncate_chars(desc.trim(), 100));
            }
            opt
        })
        .collect();

    let cat_menu = CreateSelectMenu::new(
        FIELD_CATEGORY,
        CreateSelectMenuKind::String {
            options: cat_options.into(),
        },
    )
    .placeholder("Pick a category...")
    .min_values(1)
    .max_values(1)
    .required(true);

    let mut components = vec![
        modal_select_menu("Category", "Which topic fits your question best?", cat_menu),
        modal_text_input(
            "Your question",
            "A clear, short question (5–200 characters). Reviewed before appearing publicly.",
            FIELD_TITLE,
            InputTextStyle::Short,
            Some("e.g. How do I respectfully ask someone's pronouns?".to_string()),
            None,
            true,
            TITLE_MAX_LEN as u16,
        ),
        modal_text_input(
            "Tell us more",
            "Context helps people answer well. There are no silly questions here.",
            FIELD_BODY,
            InputTextStyle::Paragraph,
            Some("Add any helpful background or context (10–4000 characters)...".to_string()),
            None,
            true,
            DISCORD_MODAL_BODY_MAX_LEN as u16,
        ),
    ];

    if let Some(tag_field) = build_tags_select(tags, &HashSet::new()) {
        components.push(tag_field);
    }

    components.push(modal_checkbox(
        "Show my name publicly",
        "Leave unchecked to stay anonymous publicly (only moderators see who submitted).",
        FIELD_SHOW_NAME,
        false,
    ));

    CreateModal::new(MODAL_ASK, "Ask a Q&A Question").components(components)
}

/// Step-2 ask modal used when a guild has >25 categories and the member picked a category first.
pub fn build_ask_step2_modal<'a>(category: &QaCategoryRow, tags: &[QaTagRow]) -> CreateModal<'a> {
    let mut components = vec![
        modal_note(format!(
            "**Category:** {} — Reviewed by staff before appearing publicly.",
            truncate_chars(&category.name, 80)
        )),
        modal_text_input(
            "Your question",
            "A clear, short question (5–200 characters).",
            FIELD_TITLE,
            InputTextStyle::Short,
            Some("e.g. How do I respectfully ask someone's pronouns?".to_string()),
            None,
            true,
            TITLE_MAX_LEN as u16,
        ),
        modal_text_input(
            "Tell us more",
            "Context helps people answer well. There are no silly questions here.",
            FIELD_BODY,
            InputTextStyle::Paragraph,
            Some("Add any helpful background or context (10–4000 characters)...".to_string()),
            None,
            true,
            DISCORD_MODAL_BODY_MAX_LEN as u16,
        ),
    ];

    if let Some(tag_field) = build_tags_select(tags, &HashSet::new()) {
        components.push(tag_field);
    }

    components.push(modal_checkbox(
        "Show my name publicly",
        "Leave unchecked to stay anonymous publicly (only moderators see who submitted).",
        FIELD_SHOW_NAME,
        false,
    ));

    CreateModal::new(
        format!("{MODAL_ASK_CAT_PREFIX}{}", category.id),
        "Ask a Q&A Question",
    )
    .components(components)
}

/// Modals V2 dialog for submitting an answer to an approved question.
pub fn build_answer_modal<'a>(question: &QaQuestionRow) -> CreateModal<'a> {
    CreateModal::new(
        format!("{MODAL_ANSWER_PREFIX}{}", question.id),
        "Answer Q&A Question",
    )
    .components(vec![
        modal_note(format!(
            "**Question #{}:** {}\n-# Answers are reviewed by moderators before appearing publicly.",
            question.id,
            truncate_chars(&question.title, 200)
        )),
        modal_text_input(
            "Your answer",
            "Share a thoughtful, honest answer (10–4000 characters).",
            FIELD_BODY,
            InputTextStyle::Paragraph,
            Some("Write your answer here...".to_string()),
            None,
            true,
            DISCORD_MODAL_BODY_MAX_LEN as u16,
        ),
        modal_checkbox(
            "Show my name publicly",
            "Leave unchecked to answer anonymously publicly (moderators still see who submitted).",
            FIELD_SHOW_NAME,
            false,
        ),
    ])
}

/// Modals V2 dialog for an author editing their own question.
/// Warns clearly in the title & note when editing an approved question sends it back to review.
pub fn build_edit_modal<'a>(
    question: &QaQuestionRow,
    all_tags: &[QaTagRow],
    current_tags: &[QaTagRow],
) -> CreateModal<'a> {
    let is_approved = question.status == "approved";
    let modal_title = if is_approved {
        "Edit: goes back to review"
    } else {
        "Edit your question"
    };
    let mut components = vec![
        modal_note(if is_approved {
            "⚠️ Editing an approved question returns it to the moderation queue until a moderator approves the updated version."
        } else {
            "Update your question below. It will be reviewed by moderators before appearing publicly."
        }),
        modal_text_input(
            "Your question",
            "5–200 characters.",
            FIELD_TITLE,
            InputTextStyle::Short,
            None,
            Some(question.title.clone()),
            true,
            TITLE_MAX_LEN as u16,
        ),
        modal_text_input(
            "Tell us more",
            "10–4000 characters.",
            FIELD_BODY,
            InputTextStyle::Paragraph,
            None,
            Some(question.body.clone()),
            true,
            DISCORD_MODAL_BODY_MAX_LEN as u16,
        ),
    ];

    let selected_ids: HashSet<i64> = current_tags.iter().map(|t| t.id).collect();
    if let Some(tag_field) = build_tags_select(all_tags, &selected_ids) {
        components.push(tag_field);
    }

    CreateModal::new(format!("{MODAL_EDIT_PREFIX}{}", question.id), modal_title)
        .components(components)
}

/// Modals V2 dialog for staff rejecting a pending question or answer from a Discord alert card.
pub fn build_reject_modal<'a>(is_question: bool, target_id: i64, preview: &str) -> CreateModal<'a> {
    let (custom_id, title, kind_label) = if is_question {
        (
            format!("{MODAL_REJECT_Q_PREFIX}{target_id}"),
            format!("Reject Question #{target_id}"),
            "question",
        )
    } else {
        (
            format!("{MODAL_REJECT_A_PREFIX}{target_id}"),
            format!("Reject Answer #{target_id}"),
            "answer",
        )
    };

    CreateModal::new(custom_id, title).components(vec![
        modal_note(format!(
            "**Pending {kind_label} #{target_id}:** {}",
            truncate_chars(preview, 220)
        )),
        modal_text_input(
            "Feedback for the author (optional)",
            "Sent privately via DM so they know why (and can edit & resubmit if it's a question).",
            FIELD_REJECT_REASON,
            InputTextStyle::Paragraph,
            Some("e.g. Could you rephrase this without naming specific people?".to_string()),
            None,
            false,
            MOD_REASON_MAX_LEN as u16,
        ),
    ])
}
