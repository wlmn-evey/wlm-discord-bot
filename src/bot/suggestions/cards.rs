use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption,
};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, prefix_semantic_glyph, safe_v2_text,
    select_row, text,
};
use crate::db::suggestions::{
    SuggestionRow, SuggestionSort, category_label, is_votable_status, status_label,
};
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

pub const LIST_PAGE_SIZE: i64 = 5;

// Persistent custom IDs (`sug:*`)
pub const HUB_BTN_SUBMIT: &str = "sug:hub:submit";
pub const HUB_BTN_BROWSE: &str = "sug:hub:browse";
pub const HUB_BTN_MINE: &str = "sug:hub:mine";

pub const BOARD_VOTE_PREFIX: &str = "sug:bvote:"; // sug:bvote:<id>:up|down
pub const DETAIL_VOTE_PREFIX: &str = "sug:dvote:"; // sug:dvote:<id>:up|down
pub const ATTR_TOGGLE_PREFIX: &str = "sug:attr:"; // sug:attr:<id>
pub const MINE_ATTR_SELECT: &str = "sug:mine:attr";

pub const BROWSE_STATUS_SELECT: &str = "sug:browse:status:"; // sug:browse:status:<sort>
pub const BROWSE_SORT_PREFIX: &str = "sug:browse:sort:"; // sug:browse:sort:<status>:<sort>
pub const BROWSE_PAGE_PREFIX: &str = "sug:browse:page:"; // sug:browse:page:<status>:<sort>:<page>
pub const BROWSE_OPEN_SELECT: &str = "sug:browse:open";
pub const BROWSE_BACK_BTN: &str = "sug:browse:back";
pub const MINE_PAGE_PREFIX: &str = "sug:mine:page:"; // sug:mine:page:<page>

pub const MOD_ACTION_PREFIX: &str = "sug:mod:"; // sug:mod:approve:<id> | sug:mod:reject:<id>

pub fn status_color(status: &str) -> Color {
    match status {
        "pending" => Color::GOLD,
        "open" => Color::from_rgb(59, 130, 246),
        "under_review" => Color::from_rgb(245, 158, 11),
        "planned" => Color::from_rgb(99, 102, 241),
        "implemented" => Color::DARK_GREEN,
        "declined" => Color::DARK_GREY,
        "rejected" => Color::DARK_RED,
        _ => Color::BLURPLE,
    }
}

pub fn status_emoji(status: &str) -> &'static str {
    match status {
        "pending" => "⏳",
        "open" => "💡",
        "under_review" => "🔎",
        "planned" => "🗓️",
        "implemented" => "✅",
        "declined" => "🚫",
        "rejected" => "❌",
        _ => "💬",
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

/// Permanent Suggestion Box Hub panel posted by `/setup-suggestion-panel` or the dashboard.
pub fn build_hub_panel_components<'a>(
    public_count: i64,
    require_approval: bool,
    allow_anonymous: bool,
) -> Vec<CreateComponent<'a>> {
    let privacy_note = if allow_anonymous {
        "Suggestions are **anonymous publicly by default** (you can opt in to show your name; staff always see who submitted for accountability)."
    } else {
        "Submitted suggestions display your server name publicly on the board."
    };
    let review_note = if require_approval {
        "New ideas go through a quick moderator check before appearing on the public voting board."
    } else {
        "New ideas appear directly on the public board where members can vote on them."
    };
    let count_line = match public_count {
        0 => "Be the first to drop an idea into the Suggestion Box!".to_string(),
        1 => "**1** community suggestion is currently on the board.".to_string(),
        n => format!("**{n}** community suggestions are currently on the board."),
    };

    vec![container(
        Color::from_rgb(99, 102, 241),
        vec![
            text("## 💡 Server Suggestion Box"),
            text(safe_v2_text(
                &format!(
                    "Have an idea for events, channels, bots, or community improvements? Drop it in the Suggestion Box!\n\n\
                     {privacy_note}\n\
                     {review_note}\n\n\
                     -# {count_line}"
                ),
                3_500,
            )),
            divider(),
            button_row(vec![
                CreateButton::new(HUB_BTN_SUBMIT)
                    .label("Submit a Suggestion")
                    .style(ButtonStyle::Primary),
                CreateButton::new(HUB_BTN_BROWSE)
                    .label("Browse Suggestions")
                    .style(ButtonStyle::Secondary),
                CreateButton::new(HUB_BTN_MINE)
                    .label("My Suggestions")
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )]
}

/// Public board card posted in the configured Suggestion Board channel or Forum post.
pub fn build_board_card<'a>(
    suggestion: &SuggestionRow,
    author_label: &str,
) -> Vec<CreateComponent<'a>> {
    let emoji = status_emoji(&suggestion.status);
    let st_label = status_label(&suggestion.status);
    let cat_label = category_label(&suggestion.category);
    let created_rel = format_discord_timestamp(&suggestion.created_at);
    let votable = is_votable_status(&suggestion.status);

    let mut children = vec![
        text(format!(
            "### {emoji} Suggestion #{} — {}",
            suggestion.id,
            truncate_chars(&suggestion.title, 150)
        )),
        text(format!(
            "-# **Status:** {st_label}  •  **Category:** {cat_label}  •  **By:** {author_label}  •  {created_rel}"
        )),
        divider(),
        text(safe_v2_text(&suggestion.body, 2_400)),
    ];

    if let Some(resp) = suggestion
        .staff_response
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("**🛡️ Staff Update:**\n> {}", resp.replace('\n', "\n> ")),
            900,
        )));
    }

    children.push(divider());
    let score_str = if suggestion.vote_score > 0 {
        format!("+{}", suggestion.vote_score)
    } else {
        suggestion.vote_score.to_string()
    };
    let footer_hint = if votable {
        format!(
            "-# Net score: **{score_str}** ({} up / {} down)  •  Click a button below to vote",
            suggestion.upvotes, suggestion.downvotes
        )
    } else {
        format!(
            "-# Final score: **{score_str}** ({} up / {} down)  •  Voting closed",
            suggestion.upvotes, suggestion.downvotes
        )
    };
    children.push(text(footer_hint));

    children.push(button_row(vec![
        CreateButton::new(format!("{BOARD_VOTE_PREFIX}{}:up", suggestion.id))
            .label(format!("👍 {}", suggestion.upvotes))
            .style(ButtonStyle::Success)
            .disabled(!votable),
        CreateButton::new(format!("{BOARD_VOTE_PREFIX}{}:down", suggestion.id))
            .label(format!("👎 {}", suggestion.downvotes))
            .style(ButtonStyle::Secondary)
            .disabled(!votable),
    ]));

    vec![container(status_color(&suggestion.status), children)]
}

/// Persistent staff-channel moderation alert card for a pending suggestion.
pub fn build_mod_alert_card<'a>(
    suggestion: &SuggestionRow,
    staff_author_label: &str,
) -> Vec<CreateComponent<'a>> {
    let visibility = if suggestion.show_author_name {
        "Public name shown"
    } else {
        "Anonymous publicly"
    };
    let cat_label = category_label(&suggestion.category);
    let created_rel = format_discord_timestamp(&suggestion.created_at);

    vec![container(
        Color::GOLD,
        vec![
            text(format!(
                "### 💡 New Suggestion Pending Approval — #{}",
                suggestion.id
            )),
            text(format!(
                "**Submitted by:** {staff_author_label} (*{visibility}*)\n\
                 **Category:** {cat_label}  •  {created_rel}"
            )),
            divider(),
            text(format!("**{}**", truncate_chars(&suggestion.title, 150))),
            text(safe_v2_text(&suggestion.body, 2_200)),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{MOD_ACTION_PREFIX}approve:{}", suggestion.id))
                    .label("Approve & Publish")
                    .style(ButtonStyle::Success),
                CreateButton::new(format!("{MOD_ACTION_PREFIX}reject:{}", suggestion.id))
                    .label("Reject...")
                    .style(ButtonStyle::Danger),
            ]),
        ],
    )]
}

/// Updated staff-channel alert card after a pending suggestion has been reviewed.
pub fn build_mod_alert_resolved_card<'a>(
    suggestion: &SuggestionRow,
    staff_author_label: &str,
    moderator_label: &str,
    board_url: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let is_rejected = suggestion.status == "rejected";
    let accent = if is_rejected {
        Color::DARK_RED
    } else {
        status_color(&suggestion.status)
    };
    let heading = if is_rejected {
        format!("### ❌ Suggestion #{} — Rejected", suggestion.id)
    } else {
        format!(
            "### {} Suggestion #{} — {}",
            status_emoji(&suggestion.status),
            suggestion.id,
            status_label(&suggestion.status)
        )
    };

    let mut children = vec![
        text(heading),
        text(format!(
            "**Submitted by:** {staff_author_label}  •  **Category:** {}\n\
             **Reviewed by:** {moderator_label}",
            category_label(&suggestion.category)
        )),
        divider(),
        text(format!("**{}**", truncate_chars(&suggestion.title, 150))),
        text(safe_v2_text(&suggestion.body, 1_500)),
    ];

    if let Some(resp) = suggestion
        .staff_response
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        children.push(text(safe_v2_text(
            &format!("**Staff note:** {}", truncate_chars(resp, 500)),
            600,
        )));
    }

    if let Some(url) = board_url {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new_link(url.to_string()).label("Jump to Board Post"),
        ]));
    }

    vec![container(accent, children)]
}

/// Confirmation card shown ephemerally right after a member submits a suggestion.
pub fn build_submitted_card<'a>(
    suggestion: &SuggestionRow,
    board_url: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let is_pending = suggestion.status == "pending";
    let heading = if is_pending {
        "### ✅ Suggestion Submitted for Review"
    } else {
        "### 💡 Suggestion Published!"
    };
    let visibility = if suggestion.show_author_name {
        "with your server name visible"
    } else {
        "anonymously (only staff can see who submitted)"
    };
    let body = if is_pending {
        format!(
            "Thanks for sharing **{}** (`#{}`) {visibility}!\n\n\
             Server staff will review it shortly and you'll get a DM once it's approved or if they have feedback.\n\
             -# Check status anytime with `/suggest mine`.",
            truncate_chars(&suggestion.title, 150),
            suggestion.id
        )
    } else {
        format!(
            "Your suggestion **{}** (`#{}`) is now live {visibility}!\n\n\
             -# Check votes and staff updates anytime with `/suggest mine`.",
            truncate_chars(&suggestion.title, 150),
            suggestion.id
        )
    };

    let mut children = vec![text(heading), divider(), text(safe_v2_text(&body, 3_000))];
    if let Some(url) = board_url {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new_link(url.to_string()).label("View on Suggestion Board"),
        ]));
    }

    vec![container(
        if is_pending {
            Color::GOLD
        } else {
            Color::DARK_GREEN
        },
        children,
    )]
}

/// Interactive ephemeral browser for public suggestions.
pub fn build_browse_card<'a>(
    status_filter: &str,
    sort: SuggestionSort,
    items: &[SuggestionRow],
    page: i64,
    total: i64,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let page = page.clamp(1, total_pages);
    let sort_key = match sort {
        SuggestionSort::TopVoted => "top",
        SuggestionSort::Oldest => "oldest",
        SuggestionSort::Newest => "newest",
    };

    let mut children = vec![
        text("## 💡 Community Suggestion Box"),
        text(format!(
            "-# Showing **{}** • Sorted by **{}** • **{total}** total",
            if status_filter == "all" {
                "All Public"
            } else {
                status_label(status_filter)
            },
            match sort {
                SuggestionSort::TopVoted => "Top Voted",
                SuggestionSort::Oldest => "Oldest",
                SuggestionSort::Newest => "Newest",
            }
        )),
        divider(),
    ];

    if items.is_empty() {
        children.push(text("No suggestions match this filter yet."));
    } else {
        let mut lines = Vec::with_capacity(items.len());
        for s in items {
            let emoji = status_emoji(&s.status);
            let score = if s.vote_score > 0 {
                format!("+{}", s.vote_score)
            } else {
                s.vote_score.to_string()
            };
            lines.push(format!(
                "{emoji} **#{} — {}**\n-# {}  •  {}  •  Score **{score}** (👍 {} / 👎 {})",
                s.id,
                truncate_chars(&s.title, 95),
                status_label(&s.status),
                category_label(&s.category),
                s.upvotes,
                s.downvotes
            ));
        }
        children.push(text(safe_v2_text(&lines.join("\n\n"), 2_600)));

        let open_opts: Vec<CreateSelectMenuOption<'a>> = items
            .iter()
            .map(|s| {
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} {}", s.id, s.title), 100),
                    s.id.to_string(),
                )
                .description(truncate_chars(
                    &format!(
                        "{} • Score {} (👍 {} / 👎 {})",
                        status_label(&s.status),
                        s.vote_score,
                        s.upvotes,
                        s.downvotes
                    ),
                    100,
                ))
            })
            .collect();
        children.push(select_row(
            CreateSelectMenu::new(
                BROWSE_OPEN_SELECT,
                CreateSelectMenuKind::String {
                    options: open_opts.into(),
                },
            )
            .placeholder("Inspect or vote on a suggestion..."),
        ));
    }

    let status_opts = vec![
        CreateSelectMenuOption::new("All Public Suggestions", "all")
            .default_selection(status_filter == "all"),
        CreateSelectMenuOption::new("💡 Open", "open").default_selection(status_filter == "open"),
        CreateSelectMenuOption::new("🔎 Under Review", "under_review")
            .default_selection(status_filter == "under_review"),
        CreateSelectMenuOption::new("🗓️ Planned", "planned")
            .default_selection(status_filter == "planned"),
        CreateSelectMenuOption::new("✅ Implemented", "implemented")
            .default_selection(status_filter == "implemented"),
        CreateSelectMenuOption::new("🚫 Declined", "declined")
            .default_selection(status_filter == "declined"),
    ];
    children.push(select_row(
        CreateSelectMenu::new(
            format!("{BROWSE_STATUS_SELECT}{sort_key}"),
            CreateSelectMenuKind::String {
                options: status_opts.into(),
            },
        )
        .placeholder("Filter by status..."),
    ));

    let next_sort = if sort == SuggestionSort::TopVoted {
        "newest"
    } else {
        "top"
    };
    let next_sort_label = if sort == SuggestionSort::TopVoted {
        "Sort: Newest"
    } else {
        "Sort: Top Voted"
    };

    children.push(button_row(vec![
        CreateButton::new(format!("{BROWSE_SORT_PREFIX}{status_filter}:{next_sort}"))
            .label(next_sort_label)
            .style(ButtonStyle::Secondary),
        CreateButton::new(HUB_BTN_SUBMIT)
            .label("Submit New")
            .style(ButtonStyle::Primary),
    ]));

    if total_pages > 1 {
        children.push(pagination_row(
            format!(
                "{BROWSE_PAGE_PREFIX}{status_filter}:{sort_key}:prev:{}",
                page.saturating_sub(1).max(1)
            ),
            format!("sug:browse:ind:{page}"),
            format!(
                "{BROWSE_PAGE_PREFIX}{status_filter}:{sort_key}:next:{}",
                (page + 1).min(total_pages)
            ),
            page,
            total_pages,
        ));
    }

    vec![container(Color::from_rgb(99, 102, 241), children)]
}

/// Interactive ephemeral detail card for inspecting and voting on a suggestion.
#[allow(clippy::too_many_arguments)]
pub fn build_detail_card<'a>(
    suggestion: &SuggestionRow,
    author_label: &str,
    viewer_id: u64,
    viewer_vote: Option<i16>,
    allow_anonymous: bool,
    board_url: Option<&str>,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let emoji = status_emoji(&suggestion.status);
    let st_label = status_label(&suggestion.status);
    let cat_label = category_label(&suggestion.category);
    let created_rel = format_discord_timestamp(&suggestion.created_at);
    let is_author = suggestion.author_id == viewer_id as i64;
    let votable = is_votable_status(&suggestion.status);

    let mut children = Vec::new();
    if let Some(notice) = flash_notice {
        children.push(text(format!("ℹ️ {notice}")));
        children.push(divider());
    }

    children.push(text(format!(
        "### {emoji} Suggestion #{} — {}",
        suggestion.id,
        truncate_chars(&suggestion.title, 150)
    )));
    children.push(text(format!(
        "-# **Status:** {st_label}  •  **Category:** {cat_label}  •  **By:** {author_label}  •  {created_rel}"
    )));
    children.push(divider());
    children.push(text(safe_v2_text(&suggestion.body, 2_400)));

    if let Some(resp) = suggestion
        .staff_response
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("**🛡️ Staff Update:**\n> {}", resp.replace('\n', "\n> ")),
            800,
        )));
    }

    children.push(divider());
    let mut actions = Vec::new();
    if votable && !is_author {
        let up_style = if viewer_vote == Some(1) {
            ButtonStyle::Primary
        } else {
            ButtonStyle::Success
        };
        let down_style = if viewer_vote == Some(-1) {
            ButtonStyle::Danger
        } else {
            ButtonStyle::Secondary
        };
        actions.push(
            CreateButton::new(format!("{DETAIL_VOTE_PREFIX}{}:up", suggestion.id))
                .label(format!("👍 {}", suggestion.upvotes))
                .style(up_style),
        );
        actions.push(
            CreateButton::new(format!("{DETAIL_VOTE_PREFIX}{}:down", suggestion.id))
                .label(format!("👎 {}", suggestion.downvotes))
                .style(down_style),
        );
    }

    if is_author && allow_anonymous {
        let toggle_label = if suggestion.show_author_name {
            "Switch to Anonymous"
        } else {
            "Show My Name"
        };
        actions.push(
            CreateButton::new(format!("{ATTR_TOGGLE_PREFIX}{}", suggestion.id))
                .label(toggle_label)
                .style(ButtonStyle::Secondary),
        );
    }

    if let Some(url) = board_url {
        actions.push(CreateButton::new_link(url.to_string()).label("Jump to Board"));
    }

    actions.push(
        CreateButton::new(BROWSE_BACK_BTN)
            .label("◀ Back to Browse")
            .style(ButtonStyle::Secondary),
    );

    if !actions.is_empty() {
        children.push(button_row(actions));
    }

    vec![container(status_color(&suggestion.status), children)]
}

/// Interactive ephemeral view of the caller's own suggestions (`/suggest mine`).
pub fn build_mine_card<'a>(
    items: &[SuggestionRow],
    page: i64,
    total: i64,
    allow_anonymous: bool,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let page = page.clamp(1, total_pages);
    let mut children = Vec::new();
    if let Some(notice) = flash_notice {
        children.push(text(format!("ℹ️ {notice}")));
        children.push(divider());
    }
    children.push(text("## 🗂️ My Suggestions"));
    children.push(text(format!(
        "-# You have submitted **{total}** suggestion{}.",
        if total == 1 { "" } else { "s" }
    )));
    children.push(divider());

    if items.is_empty() {
        children.push(text(
            "You haven't submitted any suggestions yet. Click below to share an idea!",
        ));
    } else {
        let mut lines = Vec::with_capacity(items.len());
        for s in items {
            let emoji = status_emoji(&s.status);
            let vis = if s.show_author_name {
                "Named"
            } else {
                "Anonymous"
            };
            let mut entry = format!(
                "{emoji} **#{} — {}**\n-# {}  •  {}  •  {}  •  👍 {} / 👎 {}",
                s.id,
                truncate_chars(&s.title, 95),
                status_label(&s.status),
                category_label(&s.category),
                vis,
                s.upvotes,
                s.downvotes
            );
            if let Some(resp) = s
                .staff_response
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                entry.push_str(&format!("\n> **Staff:** {}", truncate_chars(resp, 140)));
            }
            lines.push(entry);
        }
        children.push(text(safe_v2_text(&lines.join("\n\n"), 2_600)));

        if allow_anonymous {
            let toggle_opts: Vec<CreateSelectMenuOption<'a>> = items
                .iter()
                .map(|s| {
                    let action = if s.show_author_name {
                        "Hide name (Anonymous)"
                    } else {
                        "Show my name"
                    };
                    CreateSelectMenuOption::new(
                        truncate_chars(&format!("#{} — {action}", s.id), 100),
                        format!("{}:{}", s.id, page),
                    )
                    .description(truncate_chars(&s.title, 100))
                })
                .collect();
            children.push(select_row(
                CreateSelectMenu::new(
                    MINE_ATTR_SELECT,
                    CreateSelectMenuKind::String {
                        options: toggle_opts.into(),
                    },
                )
                .placeholder("Toggle anonymous / show name on a suggestion..."),
            ));
        }
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_SUBMIT)
            .label("Submit a Suggestion")
            .style(ButtonStyle::Primary),
        CreateButton::new(HUB_BTN_BROWSE)
            .label("Browse Public Board")
            .style(ButtonStyle::Secondary),
    ]));

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{MINE_PAGE_PREFIX}prev:{}", page.saturating_sub(1).max(1)),
            format!("sug:mine:ind:{page}"),
            format!("{MINE_PAGE_PREFIX}next:{}", (page + 1).min(total_pages)),
            page,
            total_pages,
        ));
    }

    vec![container(Color::from_rgb(99, 102, 241), children)]
}
