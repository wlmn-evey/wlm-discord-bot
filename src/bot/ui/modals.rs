use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{
    CreateCheckbox, CreateCheckboxGroup, CreateCheckboxGroupOption, CreateInputText, CreateLabel,
    CreateModalComponent, CreateRadioGroup, CreateRadioGroupOption, CreateSelectMenu,
    CreateTextDisplay, InputTextStyle, LabelComponent, ModalComponent,
};

/// Everything someone typed into a form, field by field in the order the form shows them.
pub fn typed_text(components: &[ModalComponent]) -> Vec<String> {
    components
        .iter()
        .filter_map(|component| match component {
            ModalComponent::Label(label) => match &label.component {
                LabelComponent::InputText(input) => Some(input.value.trim()),
                _ => None,
            },
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// Parsed values submitted from a Discord Modals V2 dialog (`ModalInteractionData::components`).
#[derive(Debug, Default)]
pub struct ModalValues {
    texts: HashMap<String, String>,
    radios: HashMap<String, Option<String>>,
    checkboxes: HashMap<String, bool>,
    checkbox_groups: HashMap<String, Vec<String>>,
    selects: HashMap<String, Vec<String>>,
}

impl ModalValues {
    /// Extract all `LabelComponent` values from a V2 modal submission.
    pub fn extract(components: &[ModalComponent]) -> Self {
        let mut out = Self::default();
        for comp in components {
            if let ModalComponent::Label(label) = comp {
                match &label.component {
                    LabelComponent::InputText(input) => {
                        out.texts
                            .insert(input.custom_id.to_string(), input.value.to_string());
                    }
                    LabelComponent::RadioGroup(rg) => {
                        out.radios.insert(
                            rg.custom_id.to_string(),
                            rg.value.as_ref().map(|v| v.to_string()),
                        );
                    }
                    LabelComponent::Checkbox(cb) => {
                        out.checkboxes.insert(cb.custom_id.to_string(), cb.value);
                    }
                    LabelComponent::CheckboxGroup(cbg) => {
                        out.checkbox_groups.insert(
                            cbg.custom_id.to_string(),
                            cbg.values.iter().cloned().collect(),
                        );
                    }
                    LabelComponent::SelectMenu(sm) => {
                        out.selects.insert(
                            sm.custom_id.to_string(),
                            sm.values.iter().cloned().collect(),
                        );
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// Trimmed, non-empty text input value for `custom_id`.
    pub fn text(&self, custom_id: &str) -> Option<&str> {
        self.texts
            .get(custom_id)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }

    /// Raw text input value for `custom_id` (even if empty).
    pub fn text_raw(&self, custom_id: &str) -> Option<&str> {
        self.texts.get(custom_id).map(String::as_str)
    }

    /// Selected option value from a `RadioGroup` for `custom_id`.
    pub fn radio(&self, custom_id: &str) -> Option<&str> {
        self.radios.get(custom_id).and_then(|v| v.as_deref())
    }

    /// Checked state of a single `Checkbox` for `custom_id`.
    pub fn checkbox(&self, custom_id: &str) -> Option<bool> {
        self.checkboxes.get(custom_id).copied()
    }

    /// Selected option values from a `CheckboxGroup` for `custom_id`.
    pub fn checkbox_group(&self, custom_id: &str) -> &[String] {
        self.checkbox_groups
            .get(custom_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Selected values from a `SelectMenu` inside a modal for `custom_id`.
    pub fn select_values(&self, custom_id: &str) -> &[String] {
        self.selects
            .get(custom_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

use super::v2::V2_MAX_TEXT_CHARS;
use crate::serde_snowflake::truncate_chars;

const MODAL_LABEL_MAX: usize = 45;
const MODAL_DESC_MAX: usize = 100;
const MODAL_PLACEHOLDER_MAX: usize = 100;

fn clamp_modal_label(label: impl Into<String>) -> String {
    let raw = label.into();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Details".to_string()
    } else {
        truncate_chars(trimmed, MODAL_LABEL_MAX)
    }
}

/// Always produce a non-empty description (<= 100 chars).
/// Serenity `next`'s `CreateLabel::description` lacks `skip_serializing_if`, so leaving it `None`
/// serializes `"description": null` which Discord rejects with HTTP 400.
fn clamp_modal_desc(description: impl Into<String>) -> String {
    let raw = description.into();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Fill this in below.".to_string()
    } else {
        truncate_chars(trimmed, MODAL_DESC_MAX)
    }
}

/// Build an informational markdown `TextDisplay` block inside a Modals V2 dialog.
pub fn modal_note<'a>(content: impl Into<String>) -> CreateModalComponent<'a> {
    let raw = content.into();
    let bounded = if raw.trim().is_empty() {
        "\u{200B}".to_string()
    } else if raw.chars().count() > V2_MAX_TEXT_CHARS {
        truncate_chars(&raw, V2_MAX_TEXT_CHARS)
    } else {
        raw
    };
    CreateModalComponent::TextDisplay(CreateTextDisplay::new(bounded))
}

/// Build a labeled text input inside a Modals V2 dialog with an explicit `min_length`.
#[allow(clippy::too_many_arguments)]
pub fn modal_text_input_with_min<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    custom_id: impl Into<String>,
    style: InputTextStyle,
    placeholder: Option<String>,
    prefill: Option<String>,
    required: bool,
    min_length: u16,
    max_length: u16,
) -> CreateModalComponent<'a> {
    let max_len = max_length.clamp(1, 4_000);
    let min_len = if required {
        min_length.clamp(1, max_len)
    } else {
        min_length.min(max_len)
    };
    let mut input = CreateInputText::new(style, custom_id.into())
        .required(required)
        .min_length(min_len)
        .max_length(max_len);
    if let Some(ph) = placeholder
        && !ph.trim().is_empty()
    {
        input = input.placeholder(truncate_chars(ph.trim(), MODAL_PLACEHOLDER_MAX));
    }
    if let Some(val) = prefill {
        let clamped: String = val.chars().take(max_len as usize).collect();
        let trimmed = clamped.trim();
        if !trimmed.is_empty() {
            input = input.value(trimmed.to_string());
        }
    }
    let lbl = CreateLabel::input_text(clamp_modal_label(label), input)
        .description(clamp_modal_desc(description));
    CreateModalComponent::Label(lbl)
}

/// Build a labeled text input inside a Modals V2 dialog.
#[allow(clippy::too_many_arguments)]
pub fn modal_text_input<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    custom_id: impl Into<String>,
    style: InputTextStyle,
    placeholder: Option<String>,
    prefill: Option<String>,
    required: bool,
    max_length: u16,
) -> CreateModalComponent<'a> {
    modal_text_input_with_min(
        label,
        description,
        custom_id,
        style,
        placeholder,
        prefill,
        required,
        if required { 1 } else { 0 },
        max_length,
    )
}

/// Build a labeled `RadioGroup` inside a Modals V2 dialog.
pub fn modal_radio<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    custom_id: impl Into<String>,
    options: Vec<CreateRadioGroupOption<'a>>,
    required: bool,
) -> CreateModalComponent<'a> {
    let rg = CreateRadioGroup::new(custom_id.into(), options).required(required);
    let lbl = CreateLabel::radio_group(clamp_modal_label(label), rg)
        .description(clamp_modal_desc(description));
    CreateModalComponent::Label(lbl)
}

/// Build a labeled single `Checkbox` inside a Modals V2 dialog.
pub fn modal_checkbox<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    custom_id: impl Into<String>,
    default_selected: bool,
) -> CreateModalComponent<'a> {
    let cb = CreateCheckbox::new(custom_id.into()).default_selected(default_selected);
    let lbl = CreateLabel::checkbox(clamp_modal_label(label), cb)
        .description(clamp_modal_desc(description));
    CreateModalComponent::Label(lbl)
}

/// Build a labeled `CheckboxGroup` inside a Modals V2 dialog.
pub fn modal_checkbox_group<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    custom_id: impl Into<String>,
    options: Vec<CreateCheckboxGroupOption<'a>>,
    min_values: Option<u8>,
    max_values: Option<u8>,
    required: bool,
) -> CreateModalComponent<'a> {
    let mut group = CreateCheckboxGroup::new(custom_id.into(), options).required(required);
    if let Some(min) = min_values {
        group = group.min_values(min);
    }
    if let Some(max) = max_values {
        group = group.max_values(max);
    }
    let lbl = CreateLabel::checkbox_group(clamp_modal_label(label), group)
        .description(clamp_modal_desc(description));
    CreateModalComponent::Label(lbl)
}

/// Build a labeled `SelectMenu` (String, User, Role, Mentionable, or Channel) inside a Modals V2 dialog.
pub fn modal_select_menu<'a>(
    label: impl Into<String>,
    description: impl Into<String>,
    select_menu: CreateSelectMenu<'a>,
) -> CreateModalComponent<'a> {
    let lbl = CreateLabel::select_menu(clamp_modal_label(label), select_menu)
        .description(clamp_modal_desc(description));
    CreateModalComponent::Label(lbl)
}

#[cfg(test)]
mod tests {
    use super::serenity::{ChannelType, CreateModal, CreateSelectMenuKind, CreateSelectMenuOption};
    use super::*;

    fn assert_no_null_fields(val: &serde_json::Value) {
        match val {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    assert!(
                        !child.is_null(),
                        "Discord rejects null modal field `{key}`; got: {val}"
                    );
                    assert_no_null_fields(child);
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    assert_no_null_fields(item);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn v2_modal_builders_serialize_label_radio_checkbox_and_text_display() {
        let modal = CreateModal::new("test_modal", "Test V2 Dialog").components(vec![
            modal_note("Pick an option and leave a note."),
            modal_radio(
                "Outcome",
                "Select how this flag was handled",
                "outcome",
                vec![
                    CreateRadioGroupOption::new("Addressed", "addressed").default_selection(true),
                    CreateRadioGroupOption::new("False Alarm", "false_alarm"),
                ],
                true,
            ),
            modal_checkbox("DM User", "Send a private notice", "dm_user", true),
            modal_text_input(
                "Note",
                "Optional context recorded for staff",
                "note",
                InputTextStyle::Paragraph,
                Some("Optional context...".into()),
                None,
                false,
                300,
            ),
        ]);

        let json = serde_json::to_value(&modal).expect("V2 modal should serialize");
        assert_no_null_fields(&json);
        let comps = json["components"].as_array().expect("modal components");
        assert_eq!(comps.len(), 4);
        assert_eq!(comps[0]["type"], 10); // TextDisplay
        assert_eq!(comps[1]["type"], 18); // Label
        assert_eq!(comps[1]["component"]["type"], 21); // RadioGroup
        assert_eq!(comps[2]["type"], 18); // Label
        assert_eq!(comps[2]["component"]["type"], 23); // Checkbox
        assert_eq!(comps[3]["type"], 18); // Label
        assert_eq!(comps[3]["component"]["type"], 4); // InputText
    }

    #[test]
    fn modal_values_extracts_all_v2_label_component_types() {
        let raw = serde_json::json!([
            {
                "type": 18,
                "label": "Outcome",
                "component": { "type": 21, "custom_id": "outcome", "value": "addressed" }
            },
            {
                "type": 18,
                "label": "DM User",
                "component": { "type": 23, "custom_id": "dm_user", "value": true }
            },
            {
                "type": 18,
                "label": "Reason",
                "component": { "type": 4, "custom_id": "reason", "value": "  Spam links  " }
            },
            {
                "type": 18,
                "label": "Tags",
                "component": { "type": 22, "custom_id": "tags", "values": ["a", "b"] }
            },
            {
                "type": 18,
                "label": "Category",
                "component": { "type": 3, "custom_id": "cat", "values": ["mod"] }
            }
        ]);
        let parsed: Vec<ModalComponent> =
            serde_json::from_str(&raw.to_string()).expect("ModalComponent JSON should deserialize");
        let vals = ModalValues::extract(&parsed);

        assert_eq!(vals.radio("outcome"), Some("addressed"));
        assert_eq!(vals.checkbox("dm_user"), Some(true));
        assert_eq!(vals.text("reason"), Some("Spam links"));
        assert_eq!(
            vals.checkbox_group("tags"),
            &["a".to_string(), "b".to_string()]
        );
        assert_eq!(vals.select_values("cat"), &["mod".to_string()]);
        assert_eq!(vals.text("missing"), None);
    }

    #[test]
    fn typed_text_keeps_the_order_of_the_form() {
        let field = |id: &str, value: &str| {
            serde_json::json!({
                "type": 18,
                "label": id,
                "component": { "type": 4, "custom_id": id, "value": value }
            })
        };
        let raw = serde_json::json!([
            field("z", "First"),
            field("empty", "   "),
            {
                "type": 18,
                "label": "Not typed",
                "component": { "type": 21, "custom_id": "radio", "value": "yes" }
            },
            field("a", "Second"),
        ]);
        let parsed: Vec<ModalComponent> = serde_json::from_str(&raw.to_string()).unwrap();
        assert_eq!(typed_text(&parsed), ["First", "Second"]);
    }

    #[test]
    fn v2_modal_select_menu_and_checkbox_group_serialize_without_nulls() {
        let modal = CreateModal::new("test_select_modal", "Select & Group Test").components(vec![
            modal_select_menu(
                "Pick Channels",
                "Choose text channels or categories to update.",
                CreateSelectMenu::new(
                    "channels",
                    CreateSelectMenuKind::Channel {
                        channel_types: Some(
                            vec![ChannelType::Text, ChannelType::News, ChannelType::Category]
                                .into(),
                        ),
                        default_channels: None,
                    },
                )
                .placeholder("Select one or more channels...")
                .min_values(1)
                .max_values(10)
                .required(true),
            ),
            modal_select_menu(
                "Member",
                "Choose a member from the list.",
                CreateSelectMenu::new(
                    "member",
                    CreateSelectMenuKind::String {
                        options: vec![CreateSelectMenuOption::new("Alice", "12345")].into(),
                    },
                )
                .required(true),
            ),
            modal_checkbox_group(
                "Options",
                "Pick any options that apply.",
                "opts",
                vec![
                    CreateCheckboxGroupOption::new("Option A", "a"),
                    CreateCheckboxGroupOption::new("Option B", "b"),
                ],
                Some(0),
                Some(2),
                false,
            ),
        ]);

        let json = serde_json::to_value(&modal).expect("select/group modal should serialize");
        assert_no_null_fields(&json);
        let comps = json["components"].as_array().expect("modal components");
        assert_eq!(comps.len(), 3);
        assert_eq!(comps[0]["type"], 18);
        assert_eq!(comps[0]["component"]["type"], 8); // ChannelSelect
        assert_eq!(comps[1]["type"], 18);
        assert_eq!(comps[1]["component"]["type"], 3); // StringSelect
        assert_eq!(comps[2]["type"], 18);
        assert_eq!(comps[2]["component"]["type"], 22); // CheckboxGroup
    }

    #[test]
    fn modal_text_input_with_min_clamps_and_serializes_min_length() {
        let modal = CreateModal::new("min_test", "Min Length Test").components(vec![
            modal_text_input_with_min(
                "Details",
                "At least 10 characters.",
                "details",
                InputTextStyle::Paragraph,
                None,
                None,
                true,
                10,
                500,
            ),
        ]);
        let json = serde_json::to_value(&modal).expect("serialize modal with min_length");
        assert_no_null_fields(&json);
        assert_eq!(json["components"][0]["component"]["min_length"], 10);
        assert_eq!(json["components"][0]["component"]["max_length"], 500);
    }
}
