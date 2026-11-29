use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateActionRow, CreateButton, CreateComponent, CreateContainer,
    CreateContainerComponent, CreateSection, CreateSectionAccessory, CreateSectionComponent,
    CreateSelectMenu, CreateSeparator, CreateTextDisplay, CreateThumbnail, CreateUnfurledMediaItem,
    SeparatorSpacingSize,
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

/// Wrap a `Container` with a colored left accent bar as a top-level `CreateComponent`.
pub fn container<'a>(
    accent: Color,
    children: Vec<CreateContainerComponent<'a>>,
) -> CreateComponent<'a> {
    CreateComponent::Container(CreateContainer::new(children).accent_color(accent))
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
    fn text_guards_blank_content_for_discord_v2() {
        let blank = serde_json::to_value(text("   ")).expect("serialize blank text");
        assert_eq!(blank["type"], 10);
        assert_eq!(blank["content"], "\u{200B}");
    }
}
