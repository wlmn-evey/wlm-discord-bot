use poise::serenity_prelude as serenity;
use serenity::{ButtonStyle, Color, CreateButton, CreateComponent, CreateTextDisplay};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, prefix_semantic_glyph, safe_v2_text, text,
};
use crate::db::ask_mod::{AskModThreadRow, is_active_status, status_label, topic_label};
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

pub const LIST_PAGE_SIZE: i64 = 5;

// Persistent custom IDs (`modq:*`)
pub const HUB_BTN_OPEN: &str = "modq:hub:open";
pub const HUB_BTN_MINE: &str = "modq:hub:mine";

pub const THREAD_BTN_CLAIM_PREFIX: &str = "modq:claim:"; // modq:claim:<id> (claim or legacy toggle)
pub const THREAD_BTN_TAKEOVER_PREFIX: &str = "modq:takeover:"; // modq:takeover:<id>
pub const THREAD_BTN_UNCLAIM_PREFIX: &str = "modq:unclaim:"; // modq:unclaim:<id>
pub const THREAD_BTN_CLOSE_PREFIX: &str = "modq:close:"; // modq:close:<id>
pub const THREAD_BTN_CLOSE_CONFIRM_PREFIX: &str = "modq:close_confirm:"; // modq:close_confirm:<id>
pub const THREAD_BTN_CLOSE_CANCEL: &str = "modq:close_cancel";
pub const THREAD_BTN_REOPEN_PREFIX: &str = "modq:reopen:"; // modq:reopen:<id>
pub const MINE_PAGE_PREFIX: &str = "modq:mine:page:"; // modq:mine:page:<page>

fn escape_md_link_label(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

pub fn status_color(status: &str) -> Color {
    match status {
        "open" => Color::from_rgb(59, 130, 246),
        "claimed" => Color::from_rgb(99, 102, 241),
        "resolved" => Color::DARK_GREEN,
        "closed" => Color::DARK_GREY,
        _ => Color::BLURPLE,
    }
}

pub fn status_emoji(status: &str) -> &'static str {
    match status {
        "open" => "💬",
        "claimed" => "🙋",
        "resolved" => "✅",
        "closed" => "🔒",
        _ => "🛡️",
    }
}

pub fn build_info_card<'a>(
    accent: Color,
    title: impl Into<String>,
    body: impl Into<String>,
) -> Vec<CreateComponent<'a>> {
    let heading = prefix_semantic_glyph(accent, &title.into());
    vec![container(
        accent,
        vec![
            text(format!("### {heading}")),
            divider(),
            text(safe_v2_text(&body.into(), 3_500)),
        ],
    )]
}

/// Permanent Ask a Mod panel posted by `/setup-ask-mod-panel` or the Staff Dashboard.
pub fn build_hub_panel_components<'a>(welcome_hint: Option<&str>) -> Vec<CreateComponent<'a>> {
    let extra = welcome_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n{}", truncate_chars(s, 600)))
        .unwrap_or_default();

    vec![container(
        Color::from_rgb(59, 130, 246),
        vec![
            text("## 🛡️ Ask a Mod"),
            text(safe_v2_text(
                &format!(
                    "Have a quick question for the moderation team, need clarification on a rule, or want to discuss something privately?\n\n\
                     Click **Ask a Mod** below to open a **private thread** visible only to you and server moderators — no need to cold-DM a mod!{extra}\n\n\
                     -# For urgent channel situations, moderators also respond to server flags and pings."
                ),
                3_500,
            )),
            divider(),
            button_row(vec![
                CreateButton::new(HUB_BTN_OPEN)
                    .label("Ask a Mod")
                    .style(ButtonStyle::Primary),
                CreateButton::new(HUB_BTN_MINE)
                    .label("My Questions")
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )]
}

/// Starter Components V2 card posted inside the newly created private Discord thread.
/// Pass `ping_banner = Some(...)` on initial creation so Discord pings & adds mod role members,
/// and `None` on subsequent edits so edits never re-ping.
pub fn build_thread_starter_components<'a>(
    inquiry: &AskModThreadRow,
    author_label: &str,
    claimed_label: Option<&str>,
    welcome_message: Option<&str>,
    ping_banner: Option<String>,
) -> Vec<CreateComponent<'a>> {
    let active = is_active_status(&inquiry.status);
    let emoji = status_emoji(&inquiry.status);
    let st_label = status_label(&inquiry.status);
    let top_label = topic_label(&inquiry.topic);
    let created_rel = format_discord_timestamp(&inquiry.created_at);

    let claimed_line = match claimed_label {
        Some(name) => format!("  •  **Claimed by:** {name}"),
        None => String::new(),
    };

    let mut children = vec![
        text(format!(
            "### {emoji} Ask a Mod #{} — {}",
            inquiry.id,
            truncate_chars(&inquiry.subject, 100)
        )),
        text(format!(
            "-# **From:** {author_label}  •  **Topic:** {top_label}  •  **Status:** {st_label}{claimed_line}  •  {created_rel}"
        )),
        divider(),
        text(safe_v2_text(&inquiry.initial_message, 2_200)),
    ];

    if active {
        let welcome = welcome_message
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Thanks for reaching out! Feel free to add any extra details right here — a moderator will be with you soon.");
        children.push(divider());
        children.push(text(safe_v2_text(&format!("-# {welcome}"), 700)));
    }

    if !active
        && let Some(summary) = inquiry
            .close_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("**Closing Summary:**\n> {}", summary.replace('\n', "\n> ")),
            700,
        )));
    }

    children.push(divider());
    if active {
        let mut buttons = Vec::new();
        if inquiry.claimed_by.is_some() {
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_TAKEOVER_PREFIX}{}", inquiry.id))
                    .label("Take Over")
                    .style(ButtonStyle::Primary),
            );
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_UNCLAIM_PREFIX}{}", inquiry.id))
                    .label("Unclaim")
                    .style(ButtonStyle::Secondary),
            );
        } else {
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_CLAIM_PREFIX}{}", inquiry.id))
                    .label("Claim")
                    .style(ButtonStyle::Primary),
            );
        }
        buttons.push(
            CreateButton::new(format!("{THREAD_BTN_CLOSE_PREFIX}{}", inquiry.id))
                .label("Resolve / Close")
                .style(ButtonStyle::Success),
        );
        children.push(button_row(buttons));
    } else {
        children.push(button_row(vec![
            CreateButton::new(format!("{THREAD_BTN_REOPEN_PREFIX}{}", inquiry.id))
                .label("Reopen Thread")
                .style(ButtonStyle::Secondary),
        ]));
    }

    let mut out = Vec::new();
    if let Some(banner) = ping_banner
        && !banner.trim().is_empty()
    {
        out.push(CreateComponent::TextDisplay(CreateTextDisplay::new(banner)));
    }
    out.push(container(status_color(&inquiry.status), children));
    out
}

/// Persistent staff-channel alert card pointing moderators straight to the new private thread.
pub fn build_staff_alert_card<'a>(
    inquiry: &AskModThreadRow,
    staff_author_label: &str,
    claimed_label: Option<&str>,
    thread_url: &str,
) -> Vec<CreateComponent<'a>> {
    let active = is_active_status(&inquiry.status);
    let emoji = status_emoji(&inquiry.status);
    let st_label = status_label(&inquiry.status);
    let top_label = topic_label(&inquiry.topic);
    let created_rel = format_discord_timestamp(&inquiry.created_at);

    let claimed_line = match claimed_label {
        Some(name) => format!("\n**Claimed by:** {name}"),
        None => String::new(),
    };

    let mut children = vec![
        text(format!(
            "### {emoji} Ask a Mod #{} — {}",
            inquiry.id,
            truncate_chars(&inquiry.subject, 100)
        )),
        text(format!(
            "**Member:** {staff_author_label}\n\
             **Topic:** {top_label}  •  **Status:** {st_label}  •  {created_rel}{claimed_line}"
        )),
        divider(),
        text(safe_v2_text(
            &truncate_chars(&inquiry.initial_message, 800),
            900,
        )),
    ];

    if !active
        && let Some(summary) = inquiry
            .close_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        children.push(text(safe_v2_text(
            &format!("**Closing summary:** {}", truncate_chars(summary, 350)),
            450,
        )));
    }

    children.push(divider());
    let mut buttons =
        vec![CreateButton::new_link(thread_url.to_string()).label("Open Private Thread")];
    if active {
        if inquiry.claimed_by.is_some() {
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_TAKEOVER_PREFIX}{}", inquiry.id))
                    .label("Take Over")
                    .style(ButtonStyle::Primary),
            );
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_UNCLAIM_PREFIX}{}", inquiry.id))
                    .label("Unclaim")
                    .style(ButtonStyle::Secondary),
            );
        } else {
            buttons.push(
                CreateButton::new(format!("{THREAD_BTN_CLAIM_PREFIX}{}", inquiry.id))
                    .label("Claim")
                    .style(ButtonStyle::Primary),
            );
        }
    }
    children.push(button_row(buttons));

    vec![container(status_color(&inquiry.status), children)]
}

/// Ephemeral confirmation card shown to a thread author before locking & archiving their thread.
pub fn build_author_close_confirm_card<'a>(
    inquiry_id: i64,
    subject: &str,
) -> Vec<CreateComponent<'a>> {
    vec![container(
        Color::GOLD,
        vec![
            text(format!("### 🔒 Mark Ask a Mod #{inquiry_id} Resolved?")),
            divider(),
            text(safe_v2_text(
                &format!(
                    "Are you sure you want to close **{}**?\n\n\
                     Closing will **lock and archive** this private thread — only moderators can reopen it afterward.",
                    truncate_chars(subject, 120)
                ),
                1_500,
            )),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{THREAD_BTN_CLOSE_CONFIRM_PREFIX}{inquiry_id}"))
                    .label("Confirm Resolve & Archive")
                    .style(ButtonStyle::Danger),
                CreateButton::new(THREAD_BTN_CLOSE_CANCEL)
                    .label("Cancel")
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )]
}

/// Ephemeral confirmation shown right after opening a private thread.
pub fn build_opened_confirmation_card<'a>(
    inquiry: &AskModThreadRow,
    thread_url: &str,
) -> Vec<CreateComponent<'a>> {
    vec![container(
        Color::DARK_GREEN,
        vec![
            text(format!("### 🛡️ Private Thread #{} Created", inquiry.id)),
            divider(),
            text(safe_v2_text(
                &format!(
                    "Your private thread **{}** (<#{}>) is ready!\n\n\
                     Only you and server moderators can see it. Feel free to hop in and share screenshots or follow-up details anytime.",
                    truncate_chars(&inquiry.subject, 100),
                    inquiry.thread_id
                ),
                2_000,
            )),
            divider(),
            button_row(vec![
                CreateButton::new_link(thread_url.to_string()).label("Open Private Thread"),
            ]),
        ],
    )]
}

/// Member's own Ask a Mod threads browser (`/ask-a-mod mine`).
pub fn build_mine_card<'a>(
    items: &[AskModThreadRow],
    guild_id: u64,
    page: i64,
    total: i64,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let page = page.clamp(1, total_pages);
    let mut children = vec![
        text("## 🗂️ My Ask a Mod Questions"),
        text(format!(
            "-# You have **{total}** Ask a Mod {}.",
            if total == 1 { "thread" } else { "threads" }
        )),
        divider(),
    ];

    if items.is_empty() {
        children.push(text(
            "You haven't opened any Ask a Mod threads yet. Click below whenever you have a question for the mods!",
        ));
    } else {
        let mut lines = Vec::with_capacity(items.len());
        for item in items {
            let emoji = status_emoji(&item.status);
            let st = status_label(&item.status);
            let top = topic_label(&item.topic);
            let url = format!("https://discord.com/channels/{guild_id}/{}", item.thread_id);
            let rel = format_discord_timestamp(&item.last_message_at);
            let safe_subject = escape_md_link_label(&truncate_chars(&item.subject, 80));
            lines.push(format!(
                "{emoji} **#{} — [{safe_subject}]({url})**\n-# {st}  •  {top}  •  {} msg{}  •  Updated {rel}",
                item.id,
                item.message_count,
                if item.message_count == 1 { "" } else { "s" }
            ));
        }
        children.push(text(safe_v2_text(&lines.join("\n\n"), 2_600)));
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_OPEN)
            .label("Ask a Mod")
            .style(ButtonStyle::Primary),
    ]));

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{MINE_PAGE_PREFIX}prev:{}", page.saturating_sub(1).max(1)),
            format!("modq:mine:ind:{page}"),
            format!("{MINE_PAGE_PREFIX}next:{}", (page + 1).min(total_pages)),
            page,
            total_pages,
        ));
    }

    vec![container(Color::from_rgb(59, 130, 246), children)]
}
