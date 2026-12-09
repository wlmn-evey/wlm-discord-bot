use poise::serenity_prelude as serenity;
use serenity::{
    ActionRow, ActionRowComponent, Button, ButtonKind, ButtonStyle, Color, Component,
    ContainerComponent, CreateActionRow, CreateButton, CreateComponent, CreateContainer,
    CreateContainerComponent, CreateSection, CreateSectionAccessory, CreateSectionComponent,
    CreateSelectMenu, CreateSeparator, CreateTextDisplay, CreateThumbnail, CreateUnfurledMediaItem,
    SectionAccessory, SeparatorSpacingSize,
};

use crate::serde_snowflake::truncate_chars;

/// Discord Components V2 hard limit on total nested components per message.
pub const V2_MAX_COMPONENTS: usize = 40;
/// Discord Components V2 hard limit on combined characters across all TextDisplay blocks.
pub const V2_MAX_TEXT_CHARS: usize = 4_000;

/// Truncate a single `TextDisplay` payload safely on UTF-8 char boundaries.
pub fn safe_v2_text(input: &str, max_chars: usize) -> String {
    truncate_chars(input, max_chars.min(V2_MAX_TEXT_CHARS))
}

/// Enforce Discord's combined `TextDisplay` character ceiling across multiple text blocks by
/// iteratively truncating the longest block until the sum fits within `max_total_chars` (<= 4,000).
pub fn enforce_v2_text_budget(blocks: &mut [String], max_total_chars: usize) {
    let ceiling = max_total_chars.min(V2_MAX_TEXT_CHARS);
    loop {
        let total: usize = blocks.iter().map(|s| s.chars().count()).sum();
        if total <= ceiling {
            break;
        }
        let excess = total - ceiling;
        let Some((idx, longest_len)) = blocks
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.chars().count()))
            .max_by_key(|&(_, len)| len)
        else {
            break;
        };
        if longest_len <= 1 {
            break;
        }
        let target = longest_len.saturating_sub(excess.max(1)).max(1);
        blocks[idx] = truncate_chars(&blocks[idx], target);
    }
}

/// Create a `TextDisplay` child for a `Container`.
pub fn text<'a>(content: impl Into<String>) -> CreateContainerComponent<'a> {
    let raw = content.into();
    let bounded = if raw.trim().is_empty() {
        "\u{200B}".to_string()
    } else if raw.chars().count() > V2_MAX_TEXT_CHARS {
        truncate_chars(&raw, V2_MAX_TEXT_CHARS)
    } else {
        raw
    };
    CreateContainerComponent::TextDisplay(CreateTextDisplay::new(bounded))
}

/// Thin visual divider line inside a `Container`.
pub fn divider<'a>() -> CreateContainerComponent<'a> {
    CreateContainerComponent::Separator(
        CreateSeparator::new()
            .divider(true)
            .spacing(SeparatorSpacingSize::Small),
    )
}

/// Wider visual divider line inside a `Container`.
pub fn large_divider<'a>() -> CreateContainerComponent<'a> {
    CreateContainerComponent::Separator(
        CreateSeparator::new()
            .divider(true)
            .spacing(SeparatorSpacingSize::Large),
    )
}

/// Clean invisible vertical spacer inside a `Container`.
pub fn spacer<'a>() -> CreateContainerComponent<'a> {
    CreateContainerComponent::Separator(
        CreateSeparator::new()
            .divider(false)
            .spacing(SeparatorSpacingSize::Small),
    )
}

/// Build a `Section` with up to 3 `TextDisplay` blocks paired with a right-hand `Thumbnail`.
pub fn section_thumb<'a>(
    lines: Vec<String>,
    image_url: impl Into<String>,
    alt: Option<String>,
) -> CreateContainerComponent<'a> {
    let mut blocks: Vec<CreateSectionComponent<'a>> = lines
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(3)
        .map(|s| CreateSectionComponent::TextDisplay(CreateTextDisplay::new(s)))
        .collect();
    if blocks.is_empty() {
        blocks.push(CreateSectionComponent::TextDisplay(CreateTextDisplay::new(
            "\u{200B}",
        )));
    }
    let mut thumb = CreateThumbnail::new(CreateUnfurledMediaItem::new(image_url.into()));
    if let Some(desc) = alt {
        thumb = thumb.description(desc);
    }
    CreateContainerComponent::Section(CreateSection::new(
        blocks,
        CreateSectionAccessory::Thumbnail(thumb),
    ))
}

/// Build a `Section` with up to 3 `TextDisplay` blocks paired with a right-hand `Button` accessory.
pub fn section_button<'a>(
    lines: Vec<String>,
    button: CreateButton<'a>,
) -> CreateContainerComponent<'a> {
    let mut blocks: Vec<CreateSectionComponent<'a>> = lines
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .take(3)
        .map(|s| CreateSectionComponent::TextDisplay(CreateTextDisplay::new(s)))
        .collect();
    if blocks.is_empty() {
        blocks.push(CreateSectionComponent::TextDisplay(CreateTextDisplay::new(
            "\u{200B}",
        )));
    }
    CreateContainerComponent::Section(CreateSection::new(
        blocks,
        CreateSectionAccessory::Button(button),
    ))
}

/// Wrap up to 5 buttons in an `ActionRow` inside a `Container`.
pub fn button_row<'a>(buttons: Vec<CreateButton<'a>>) -> CreateContainerComponent<'a> {
    CreateContainerComponent::ActionRow(CreateActionRow::Buttons(buttons.into()))
}

/// Wrap a select menu in an `ActionRow` inside a `Container`.
pub fn select_row<'a>(menu: CreateSelectMenu<'a>) -> CreateContainerComponent<'a> {
    CreateContainerComponent::ActionRow(CreateActionRow::SelectMenu(menu))
}

/// Semantic state tone for Discord Components V2 cards, pairing left-edge accent color with an
/// unmistakable non-color Unicode glyph and plain-text status label so color is never the sole
/// indicator of meaning (WCAG 1.4.1 Use of Color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticTone {
    Danger,
    Warning,
    Success,
    Info,
    Neutral,
}

impl SemanticTone {
    /// Default Discord container left-edge accent color for this semantic tone.
    pub const fn accent_color(self) -> Color {
        match self {
            Self::Danger => Color::RED,
            Self::Warning => Color::GOLD,
            Self::Success => Color::DARK_GREEN,
            Self::Info => Color::BLURPLE,
            Self::Neutral => Color::DARK_GREY,
        }
    }

    /// Unmistakable non-color Unicode glyph conveying this state without relying on color vision.
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Danger => "❌",
            Self::Warning => "⚠️",
            Self::Success => "✅",
            Self::Info => "ℹ️",
            Self::Neutral => "ℹ️",
        }
    }

    /// Short plain-text label describing the state for headings and accessible summaries.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Danger => "Alert",
            Self::Warning => "Notice",
            Self::Success => "Success",
            Self::Info => "Info",
            Self::Neutral => "Status",
        }
    }

    /// Infer the semantic tone from a Discord container accent `Color`.
    pub fn from_color(accent: Color) -> Self {
        if accent == Color::RED || accent == Color::DARK_RED {
            return Self::Danger;
        }
        if accent == Color::GOLD || accent == Color::ORANGE || accent == Color::DARK_ORANGE {
            return Self::Warning;
        }
        if accent == Color::DARK_GREEN || accent == Color::FOOYOO {
            return Self::Success;
        }
        if accent == Color::DARK_GREY
            || accent == Color::LIGHT_GREY
            || accent == Color::DARKER_GREY
            || accent == Color::LIGHTER_GREY
        {
            return Self::Neutral;
        }
        if accent == Color::BLUE
            || accent == Color::BLURPLE
            || accent == Color::TEAL
            || accent == Color::DARK_TEAL
            || accent == Color::DARK_BLUE
        {
            return Self::Info;
        }

        let (r, g, b) = (accent.r(), accent.g(), accent.b());
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c.saturating_sub(min_c) <= 40 {
            return Self::Neutral;
        }
        if r > g && r > b {
            if g.saturating_mul(2) >= r && b < 120 {
                Self::Warning
            } else {
                Self::Danger
            }
        } else if g >= r && g > b && b < 140 {
            Self::Success
        } else {
            Self::Info
        }
    }
}

/// True for non-color Unicode symbols, pictographs, dingbats, and emojis commonly used as status
/// glyphs on Discord cards (excluding plain ASCII and general punctuation like quotes/dashes).
pub fn is_status_glyph_char(ch: char) -> bool {
    let cp = ch as u32;
    cp == 0x2139 || matches!(cp, 0x2190..=0x2BFF | 0x1F000..=0x1FAFF)
}

/// Returns `true` when `text` (ignoring leading Discord markdown heading/emphasis markers such as
/// `## `, `### `, `-# `, `**`, `> `) begins with a non-color symbol or emoji glyph.
pub fn has_leading_status_glyph(text: &str) -> bool {
    let mut trimmed = text.trim_start();
    loop {
        if let Some(rest) = trimmed.strip_prefix("-#") {
            trimmed = rest.trim_start();
        } else if let Some(rest) = trimmed.strip_prefix('#') {
            trimmed = rest.trim_start_matches('#').trim_start();
        } else if let Some(rest) = trimmed.strip_prefix('>') {
            trimmed = rest.trim_start();
        } else if let Some(rest) = trimmed.strip_prefix("**") {
            trimmed = rest.trim_start();
        } else if let Some(rest) = trimmed.strip_prefix('*') {
            trimmed = rest.trim_start();
        } else {
            break;
        }
    }
    trimmed.chars().next().is_some_and(is_status_glyph_char)
}

/// Return the default non-color Unicode status glyph for a Discord container accent `Color`.
pub fn semantic_glyph_for_color(accent: Color) -> &'static str {
    SemanticTone::from_color(accent).glyph()
}

/// Ensure a Discord card heading or notice begins with a non-color status glyph matching `accent`.
/// Leaves strings that already start with a status glyph untouched, and preserves leading markdown
/// heading markers (such as `## ` or `### `).
pub fn prefix_semantic_glyph(accent: Color, title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() || has_leading_status_glyph(trimmed) {
        return trimmed.to_string();
    }
    let glyph = semantic_glyph_for_color(accent);
    if trimmed.starts_with('#') {
        let hashes_len = trimmed.bytes().take_while(|&b| b == b'#').count();
        let rest = trimmed[hashes_len..].trim_start();
        return format!("{} {glyph} {rest}", &trimmed[..hashes_len]);
    }
    format!("{glyph} {trimmed}")
}

/// Wrap a `Container` with a colored left accent bar as a top-level `CreateComponent`.
pub fn container<'a>(
    accent: Color,
    children: Vec<CreateContainerComponent<'a>>,
) -> CreateComponent<'a> {
    CreateComponent::Container(CreateContainer::new(children).accent_color(accent))
}

/// Build a semantic Components V2 card whose left-edge accent color is always paired with an
/// unmistakable non-color glyph and plain-text heading.
pub fn semantic_card<'a>(
    tone: SemanticTone,
    title: impl Into<String>,
    body: impl Into<String>,
) -> Vec<CreateComponent<'a>> {
    let accent = tone.accent_color();
    let heading = prefix_semantic_glyph(accent, &title.into());
    vec![container(
        accent,
        vec![
            text(format!("### {}", safe_v2_text(&heading, 250))),
            divider(),
            text(safe_v2_text(&body.into(), 3_500)),
        ],
    )]
}

/// Build a neutral closed-access V2 card used when a staff member's permissions are revoked
/// while an interactive panel is open (avoids re-querying sensitive records on exit).
pub fn revoked_access_card<'a>(notice: impl Into<String>) -> Vec<CreateComponent<'a>> {
    vec![container(
        Color::DARK_GREY,
        vec![text(format!("🔒 {}", notice.into()))],
    )]
}

/// Build a standard `[◀ Prev]  [Page X / Y]  [Next ▶]` pagination row inside a `Container`.
pub fn pagination_row<'a>(
    prev_id: impl Into<String>,
    indicator_id: impl Into<String>,
    next_id: impl Into<String>,
    page: i64,
    total_pages: i64,
) -> CreateContainerComponent<'a> {
    let total = total_pages.max(1);
    let current = page.clamp(1, total);
    button_row(vec![
        CreateButton::new(prev_id.into())
            .label("◀ Prev")
            .style(ButtonStyle::Secondary)
            .disabled(current <= 1),
        CreateButton::new(indicator_id.into())
            .label(format!("Page {current} / {total}"))
            .style(ButtonStyle::Secondary)
            .disabled(true),
        CreateButton::new(next_id.into())
            .label("Next ▶")
            .style(ButtonStyle::Secondary)
            .disabled(current >= total),
    ])
}

fn rewrite_button_if_matching(
    btn: &Button,
    target_custom_id: &str,
    new_custom_id: &str,
    new_label: &str,
) -> (CreateButton<'static>, bool) {
    let matches = matches!(
        &btn.data,
        ButtonKind::NonLink { custom_id, .. } if custom_id.as_str() == target_custom_id
    );
    if matches {
        (
            CreateButton::new(new_custom_id.to_string())
                .label(truncate_chars(new_label, 80))
                .style(ButtonStyle::Secondary)
                .disabled(true),
            true,
        )
    } else {
        (CreateButton::from(btn.clone()).into_owned(), false)
    }
}

fn rewrite_action_row_buttons(
    row: &ActionRow,
    target_custom_id: &str,
    new_custom_id: &str,
    new_label: &str,
) -> Option<(CreateActionRow<'static>, bool)> {
    let all_buttons = row
        .components
        .iter()
        .all(|c| matches!(c, ActionRowComponent::Button(_)));
    if all_buttons {
        let mut matched_any = false;
        let buttons: Vec<CreateButton<'static>> = row
            .components
            .iter()
            .filter_map(|c| match c {
                ActionRowComponent::Button(b) => {
                    let (cb, matched) =
                        rewrite_button_if_matching(b, target_custom_id, new_custom_id, new_label);
                    matched_any |= matched;
                    Some(cb)
                }
                _ => None,
            })
            .collect();
        Some((CreateActionRow::Buttons(buttons.into()), matched_any))
    } else {
        CreateActionRow::try_from(row.clone())
            .ok()
            .map(|r| (r.into_owned(), false))
    }
}

fn rewrite_section_button(
    sec: &serenity::Section,
    target_custom_id: &str,
    new_custom_id: &str,
    new_label: &str,
) -> (CreateSection<'static>, bool) {
    let mut matched = false;
    let accessory = match &*sec.accessory {
        SectionAccessory::Button(b) => {
            let (cb, m) = rewrite_button_if_matching(b, target_custom_id, new_custom_id, new_label);
            matched = m;
            CreateSectionAccessory::Button(cb)
        }
        other => CreateSectionAccessory::from(other.clone()).into_owned(),
    };
    let blocks: Vec<CreateSectionComponent<'static>> = sec
        .components
        .iter()
        .cloned()
        .map(|b| CreateSectionComponent::from(b).into_owned())
        .collect();
    (CreateSection::new(blocks, accessory), matched)
}

/// Clone an existing Components V2 (or legacy ActionRow) message tree while replacing any button
/// whose `custom_id` equals `target_custom_id` with a disabled secondary button (`new_custom_id`,
/// `new_label`). Preserves all text displays, sections, separators, and link buttons verbatim;
/// optionally updates the `accent_color` of containers that held the matched button.
/// Returns `None` if `target_custom_id` was not found anywhere in `components`.
pub fn disable_button_in_v2_components(
    components: &[Component],
    target_custom_id: &str,
    new_custom_id: &str,
    new_label: &str,
    new_accent: Option<Color>,
) -> Option<Vec<CreateComponent<'static>>> {
    let mut out = Vec::with_capacity(components.len());
    let mut matched_any = false;

    for comp in components {
        match comp {
            Component::Container(c) => {
                let mut container_matched = false;
                let mut children = Vec::with_capacity(c.components.len() as usize);
                for child in &c.components {
                    match child {
                        ContainerComponent::ActionRow(row) => {
                            if let Some((rebuilt, matched)) = rewrite_action_row_buttons(
                                row,
                                target_custom_id,
                                new_custom_id,
                                new_label,
                            ) {
                                container_matched |= matched;
                                children.push(CreateContainerComponent::ActionRow(rebuilt));
                            }
                        }
                        ContainerComponent::Section(sec) => {
                            let (rebuilt, matched) = rewrite_section_button(
                                sec,
                                target_custom_id,
                                new_custom_id,
                                new_label,
                            );
                            container_matched |= matched;
                            children.push(CreateContainerComponent::Section(rebuilt));
                        }
                        other => {
                            if let Ok(converted) = CreateContainerComponent::try_from(other.clone())
                            {
                                children.push(converted.into_owned());
                            }
                        }
                    }
                }
                matched_any |= container_matched;
                let mut rebuilt = CreateContainer::new(children);
                let accent = if container_matched {
                    new_accent.or(c.accent_color)
                } else {
                    c.accent_color
                };
                if let Some(color) = accent {
                    rebuilt = rebuilt.accent_color(color);
                }
                if let Some(spoiler) = c.spoiler {
                    rebuilt = rebuilt.spoiler(spoiler);
                }
                out.push(CreateComponent::Container(rebuilt));
            }
            Component::ActionRow(row) => {
                if let Some((rebuilt, matched)) =
                    rewrite_action_row_buttons(row, target_custom_id, new_custom_id, new_label)
                {
                    matched_any |= matched;
                    out.push(CreateComponent::ActionRow(rebuilt));
                }
            }
            Component::Section(sec) => {
                let (rebuilt, matched) =
                    rewrite_section_button(sec, target_custom_id, new_custom_id, new_label);
                matched_any |= matched;
                out.push(CreateComponent::Section(rebuilt));
            }
            other => {
                if let Ok(converted) = CreateComponent::try_from(other.clone()) {
                    out.push(converted.into_owned());
                }
            }
        }
    }

    (matched_any && !out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_container_serializes_with_expected_component_types() {
        let card = container(
            Color::BLUE,
            vec![
                section_thumb(
                    vec!["## Hello World".into(), "Line 2".into()],
                    "https://example.com/avatar.png",
                    Some("Avatar".into()),
                ),
                divider(),
                section_button(
                    vec!["**Item A**\nCosts 100 coins".into()],
                    CreateButton::new("buy_a")
                        .label("Buy 100c")
                        .style(ButtonStyle::Success),
                ),
                pagination_row("p_prev", "p_ind", "p_next", 1, 3),
            ],
        );

        let json = serde_json::to_value(&card).expect("V2 container should serialize");
        assert_eq!(json["type"], 17); // Container
        assert!(json["accent_color"].is_number());
        let children = json["components"].as_array().expect("components array");
        assert_eq!(children.len(), 4);
        assert_eq!(children[0]["type"], 9); // Section
        assert_eq!(children[0]["accessory"]["type"], 11); // Thumbnail
        assert_eq!(children[1]["type"], 14); // Separator
        assert_eq!(children[2]["type"], 9); // Section
        assert_eq!(children[2]["accessory"]["type"], 2); // Button
        assert_eq!(children[3]["type"], 1); // ActionRow
    }

    #[test]
    fn safe_v2_text_respects_unicode_and_discord_ceiling() {
        let long = "🍅".repeat(5_000);
        let bounded = safe_v2_text(&long, 5_000);
        assert!(bounded.chars().count() <= V2_MAX_TEXT_CHARS);
    }

    #[test]
    fn enforce_v2_text_budget_caps_combined_blocks() {
        let mut blocks = vec!["a".repeat(2_000), "b".repeat(1_800), "c".repeat(1_000)];
        enforce_v2_text_budget(&mut blocks, 3_800);
        let total: usize = blocks.iter().map(|s| s.chars().count()).sum();
        assert!(total <= 3_800);
    }

    #[test]
    fn text_guards_blank_content_for_discord_v2() {
        let blank = serde_json::to_value(text("   ")).expect("serialize blank text");
        assert_eq!(blank["type"], 10);
        assert_eq!(blank["content"], "\u{200B}");
    }

    #[test]
    fn disable_button_in_v2_components_preserves_body_and_link_buttons() {
        let original: Vec<CreateComponent<'_>> = vec![
            CreateComponent::TextDisplay(CreateTextDisplay::new(
                "🚨 Urgent Red Flag **#42** needs attention: <@&999>",
            )),
            container(
                Color::DARK_RED,
                vec![
                    text("## 🚨 Red Flag #42\n**Alice** flagged <#123>."),
                    divider(),
                    button_row(vec![
                        CreateButton::new_link("https://discord.com/channels/1/2/3")
                            .label("Jump to Message"),
                        CreateButton::new("resolve_flag_42")
                            .label("Resolve Flag #42")
                            .style(ButtonStyle::Success),
                    ]),
                ],
            ),
        ];

        let raw_json = serde_json::to_string(&original).expect("serialize original V2");
        let parsed: Vec<Component> =
            serde_json::from_str(&raw_json).expect("deserialize original V2");

        let updated = disable_button_in_v2_components(
            &parsed,
            "resolve_flag_42",
            "resolve_flag_42_done",
            "Resolved (Addressed) by Mod",
            Some(Color::DARK_GREEN),
        )
        .expect("updated V2 components");

        let json = serde_json::to_value(&updated).expect("serialize updated V2");
        let arr = json.as_array().expect("top-level array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["type"], 10);
        assert!(arr[0]["content"].as_str().unwrap().contains("<@&999>"));
        assert_eq!(arr[1]["type"], 17);
        assert_eq!(arr[1]["accent_color"], Color::DARK_GREEN.0);
        let row = &arr[1]["components"][2]["components"];
        assert_eq!(row[0]["url"], "https://discord.com/channels/1/2/3");
        assert_eq!(row[1]["custom_id"], "resolve_flag_42_done");
        assert_eq!(row[1]["label"], "Resolved (Addressed) by Mod");
        assert_eq!(row[1]["disabled"], true);

        // Unmatched target returns None (avoids redundant message edits).
        assert!(
            disable_button_in_v2_components(
                &parsed,
                "resolve_flag_999",
                "resolve_flag_999_done",
                "Resolved",
                Some(Color::DARK_GREEN),
            )
            .is_none()
        );

        // Top-level Section accessory button is rewritten cleanly too.
        let top_sec: Vec<CreateComponent<'_>> = vec![CreateComponent::Section(CreateSection::new(
            vec![CreateSectionComponent::TextDisplay(CreateTextDisplay::new(
                "Flag #7",
            ))],
            CreateSectionAccessory::Button(
                CreateButton::new("resolve_flag_7")
                    .label("Resolve")
                    .style(ButtonStyle::Success),
            ),
        ))];
        let parsed_sec: Vec<Component> =
            serde_json::from_str(&serde_json::to_string(&top_sec).unwrap()).unwrap();
        let updated_sec = disable_button_in_v2_components(
            &parsed_sec,
            "resolve_flag_7",
            "resolve_flag_7_done",
            "Resolved",
            None,
        )
        .expect("top-level section should match");
        let sec_json = serde_json::to_value(&updated_sec).unwrap();
        assert_eq!(sec_json[0]["accessory"]["custom_id"], "resolve_flag_7_done");
        assert_eq!(sec_json[0]["accessory"]["disabled"], true);
    }

    #[test]
    fn semantic_tone_and_glyph_helpers_pair_every_accent_with_non_color_glyph() {
        assert_eq!(SemanticTone::from_color(Color::RED), SemanticTone::Danger);
        assert_eq!(
            SemanticTone::from_color(Color::DARK_RED),
            SemanticTone::Danger
        );
        assert_eq!(SemanticTone::from_color(Color::GOLD), SemanticTone::Warning);
        assert_eq!(
            SemanticTone::from_color(Color::ORANGE),
            SemanticTone::Warning
        );
        assert_eq!(
            SemanticTone::from_color(Color::from_rgb(250, 204, 21)),
            SemanticTone::Warning
        );
        assert_eq!(
            SemanticTone::from_color(Color::DARK_GREEN),
            SemanticTone::Success
        );
        assert_eq!(
            SemanticTone::from_color(Color::from_rgb(16, 185, 129)),
            SemanticTone::Success
        );
        assert_eq!(SemanticTone::from_color(Color::BLURPLE), SemanticTone::Info);
        assert_eq!(
            SemanticTone::from_color(Color::from_rgb(15, 118, 129)),
            SemanticTone::Info
        );
        assert_eq!(
            SemanticTone::from_color(Color::DARK_GREY),
            SemanticTone::Neutral
        );

        assert!(has_leading_status_glyph("### ✅ Saved"));
        assert!(has_leading_status_glyph("## ℹ️ Info Notice"));
        assert!(has_leading_status_glyph("⚠️ Warning"));
        assert!(has_leading_status_glyph("-# 🛡️ Staff reply"));
        assert!(!has_leading_status_glyph("### Admin Permission Required"));
        assert!(!has_leading_status_glyph("Plain text without glyph"));

        assert_eq!(
            prefix_semantic_glyph(Color::RED, "Admin Permission Required"),
            "❌ Admin Permission Required"
        );
        assert_eq!(
            prefix_semantic_glyph(Color::DARK_GREEN, "✅ Already Prefixed"),
            "✅ Already Prefixed"
        );
        assert_eq!(
            prefix_semantic_glyph(Color::GOLD, "### Watch Out"),
            "### ⚠️ Watch Out"
        );

        let card = semantic_card(
            SemanticTone::Danger,
            "Access Denied",
            "Only server admins can run this command.",
        );
        let json = serde_json::to_value(&card).expect("serialize semantic card");
        assert_eq!(json[0]["accent_color"], Color::RED.0);
        let heading = json[0]["components"][0]["content"].as_str().unwrap();
        assert!(heading.contains("❌"));
        assert!(heading.contains("Access Denied"));
    }
}
