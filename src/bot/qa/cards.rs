use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateContainerComponent, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption,
};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, safe_v2_text, select_row, text, unicode_emoji,
};
use crate::db::qa::{QaAnswerRow, QaCategoryRow, QaQuestionRow, QaTagRow};
use crate::serde_snowflake::truncate_chars;

pub const HUB_BTN_ASK: &str = "qa:hub:ask";
pub const HUB_BTN_BROWSE: &str = "qa:hub:browse";
pub const HUB_BTN_MINE: &str = "qa:hub:mine";

pub const ASK_CAT_PICK: &str = "qa:ask_cat_pick";
pub const BROWSE_CAT_SELECT: &str = "qa:browse:cat";
pub const BROWSE_PAGE_PREFIX: &str = "qa:browse:page:";
pub const SEARCH_PAGE_PREFIX: &str = "qa:search:page:";
pub const MINE_PAGE_PREFIX: &str = "qa:mine:page:";
pub const OPEN_QUESTION_SELECT: &str = "qa:open_pick";

pub const VOTE_Q_PREFIX: &str = "qa:vote:q:";
pub const ANSWER_BTN_PREFIX: &str = "qa:answer:";
pub const EDIT_BTN_PREFIX: &str = "qa:edit:";
pub const ATTR_Q_PREFIX: &str = "qa:attr:q:";
pub const ATTR_A_PREFIX: &str = "qa:attr:a:";
pub const ACCEPT_PICK_PREFIX: &str = "qa:accept_pick:";
pub const VOTE_ANS_PICK_PREFIX: &str = "qa:vote_ans_pick:";

pub const MOD_Q_PREFIX: &str = "qa:mod:q:";
pub const MOD_A_PREFIX: &str = "qa:mod:a:";

pub const FORUM_VOTE_Q_PREFIX: &str = "qa:fvote:q:";
pub const FORUM_VOTE_A_PREFIX: &str = "qa:fvote:a:";
pub const FORUM_ACCEPT_PREFIX: &str = "qa:faccept:";

pub const LIST_PAGE_SIZE: i64 = 8;

/// Permanent Q&A Hub panel posted via `/setup-qa-panel` or the Staff Dashboard.
pub fn build_hub_panel_components<'a>(
    approved_count: i64,
    category_count: usize,
) -> Vec<CreateComponent<'a>> {
    let stats_line = if approved_count > 0 {
        format!(
            "-# {approved_count} community question{} answered & browsable across {category_count} topic{}.",
            if approved_count == 1 { "" } else { "s" },
            if category_count == 1 { "" } else { "s" }
        )
    } else {
        "-# Everything you click below opens privately just for you — no channel clutter."
            .to_string()
    };

    vec![container(
        Color::BLURPLE,
        vec![
            text("## 💬 Community Q&A Hub"),
            text(
                "Have a question you've been wanting to ask? Curious to learn from community answers? \
                 Use the buttons below to ask, browse, or check your submissions privately.\n\n\
                 • **Private & safe:** Questions and answers stay **anonymous by default** — you choose whether to show your name.\n\
                 • **Moderated:** Staff review new questions and answers before they go live.\n\
                 • **Always available:** You can also use `/qa ask`, `/qa browse`, `/qa search`, or `/qa mine` anywhere.",
            ),
            text(stats_line),
            divider(),
            button_row(vec![
                CreateButton::new(HUB_BTN_ASK)
                    .label("Ask a Question")
                    .emoji(unicode_emoji("✍️"))
                    .style(ButtonStyle::Primary),
                CreateButton::new(HUB_BTN_BROWSE)
                    .label("Browse Q&A")
                    .emoji(unicode_emoji("📚"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(HUB_BTN_MINE)
                    .label("My Questions")
                    .emoji(unicode_emoji("📋"))
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )]
}

pub fn build_info_card<'a>(
    accent: Color,
    title: impl Into<String>,
    body: impl Into<String>,
) -> Vec<CreateComponent<'a>> {
    vec![container(
        accent,
        vec![
            text(format!("### {}", title.into())),
            divider(),
            text(safe_v2_text(&body.into(), 3_500)),
        ],
    )]
}

/// Step-1 category picker card used only when a server has >25 enabled categories.
pub fn build_ask_category_picker_card<'a>(
    categories: &[QaCategoryRow],
) -> Vec<CreateComponent<'a>> {
    let options: Vec<CreateSelectMenuOption<'a>> = categories
        .iter()
        .take(25)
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

    let menu = CreateSelectMenu::new(
        ASK_CAT_PICK,
        CreateSelectMenuKind::String {
            options: options.into(),
        },
    )
    .placeholder("Step 1 of 2 — choose a category...");

    vec![container(
        Color::BLURPLE,
        vec![
            text("### ✍️ Ask a Q&A Question (Step 1 of 2)"),
            text("Choose a topic below to open the question form."),
            divider(),
            select_row(menu),
        ],
    )]
}

fn format_status_badge(status: &str) -> &str {
    match status {
        "approved" => "🟢 Approved",
        "pending" => "🟡 Pending Review",
        "rejected" => "🟠 Needs Revision",
        "closed" => "🔒 Closed",
        _ => status,
    }
}

fn format_tags_inline(tags: &[QaTagRow]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        let chips: Vec<String> = tags.iter().map(|t| format!("`#{}`", t.name)).collect();
        format!(" · {}", chips.join(" "))
    }
}

/// Browse card (approved questions, optional category filter, pagination, question picker).
pub fn build_browse_card<'a>(
    categories: &[QaCategoryRow],
    selected_category: Option<i64>,
    questions: &[QaQuestionRow],
    tags_by_q: &HashMap<i64, Vec<QaTagRow>>,
    page: i64,
    total: i64,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let current_page = page.clamp(1, total_pages);
    let cat_token = selected_category
        .map(|id| id.to_string())
        .unwrap_or_else(|| "all".to_string());

    let mut children: Vec<CreateContainerComponent<'a>> = vec![text(format!(
        "### 📚 Community Q&A ({total} question{})",
        if total == 1 { "" } else { "s" }
    ))];

    if questions.is_empty() {
        children.push(text(
            "No approved questions match this filter yet. Be the first to ask!",
        ));
    } else {
        let mut lines = Vec::new();
        for q in questions {
            let solved = if q.accepted_answer_id.is_some() {
                " ✅"
            } else {
                ""
            };
            let tag_str = tags_by_q
                .get(&q.id)
                .map(|t| format_tags_inline(t))
                .unwrap_or_default();
            lines.push(format!(
                "**#{id}** · {title}{solved}\n-# {cat}{tags} · ▲ {votes} · 💬 {ans} answer{plural}",
                id = q.id,
                title = truncate_chars(&q.title, 110),
                cat = truncate_chars(&q.category_name, 40),
                tags = tag_str,
                votes = q.vote_score,
                ans = q.answer_count,
                plural = if q.answer_count == 1 { "" } else { "s" },
            ));
        }
        children.push(divider());
        children.push(text(safe_v2_text(&lines.join("\n\n"), 3_200)));
    }

    children.push(divider());

    // Category filter select (up to 24 categories + "All categories").
    if !categories.is_empty() {
        let mut opts = vec![
            CreateSelectMenuOption::new("All Categories", "all")
                .default_selection(selected_category.is_none()),
        ];
        for c in categories.iter().take(24) {
            opts.push(
                CreateSelectMenuOption::new(
                    format!("{} ({})", truncate_chars(&c.name, 75), c.question_count),
                    c.id.to_string(),
                )
                .default_selection(selected_category == Some(c.id)),
            );
        }
        let cat_menu = CreateSelectMenu::new(
            BROWSE_CAT_SELECT,
            CreateSelectMenuKind::String {
                options: opts.into(),
            },
        )
        .placeholder("Filter by category...");
        children.push(select_row(cat_menu));
    }

    if !questions.is_empty() {
        let q_opts: Vec<CreateSelectMenuOption<'a>> = questions
            .iter()
            .take(25)
            .map(|q| {
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} — {}", q.id, q.title), 100),
                    q.id.to_string(),
                )
                .description(truncate_chars(
                    &format!(
                        "{} · ▲ {} · {} answer{}",
                        q.category_name,
                        q.vote_score,
                        q.answer_count,
                        if q.answer_count == 1 { "" } else { "s" }
                    ),
                    100,
                ))
            })
            .collect();
        let open_menu = CreateSelectMenu::new(
            OPEN_QUESTION_SELECT,
            CreateSelectMenuKind::String {
                options: q_opts.into(),
            },
        )
        .placeholder("Open a question to read, vote, or answer...");
        children.push(select_row(open_menu));
    }

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{BROWSE_PAGE_PREFIX}{cat_token}:{}", current_page - 1),
            format!("qa:noop:browse:{current_page}"),
            format!("{BROWSE_PAGE_PREFIX}{cat_token}:{}", current_page + 1),
            current_page,
            total_pages,
        ));
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_ASK)
            .label("Ask a Question")
            .emoji(unicode_emoji("✍️"))
            .style(ButtonStyle::Primary),
        CreateButton::new(HUB_BTN_MINE)
            .label("My Questions")
            .emoji(unicode_emoji("📋"))
            .style(ButtonStyle::Secondary),
    ]));

    vec![container(Color::BLURPLE, children)]
}

/// Search results card (approved questions matching FTS5 query).
pub fn build_search_card<'a>(
    query: &str,
    questions: &[QaQuestionRow],
    tags_by_q: &HashMap<i64, Vec<QaTagRow>>,
    page: i64,
    total: i64,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let current_page = page.clamp(1, total_pages);

    let mut children: Vec<CreateContainerComponent<'a>> = vec![text(format!(
        "### 🔍 Q&A Search: \"{}\" ({total} match{})",
        truncate_chars(query, 80),
        if total == 1 { "" } else { "es" }
    ))];

    if questions.is_empty() {
        children.push(text(
            "No approved questions matched your search. Try different words or ask a new question!",
        ));
    } else {
        let mut lines = Vec::new();
        for q in questions {
            let solved = if q.accepted_answer_id.is_some() {
                " ✅"
            } else {
                ""
            };
            let tag_str = tags_by_q
                .get(&q.id)
                .map(|t| format_tags_inline(t))
                .unwrap_or_default();
            lines.push(format!(
                "**#{id}** · {title}{solved}\n-# {cat}{tags} · ▲ {votes} · 💬 {ans} answer{plural}",
                id = q.id,
                title = truncate_chars(&q.title, 110),
                cat = truncate_chars(&q.category_name, 40),
                tags = tag_str,
                votes = q.vote_score,
                ans = q.answer_count,
                plural = if q.answer_count == 1 { "" } else { "s" },
            ));
        }
        children.push(divider());
        children.push(text(safe_v2_text(&lines.join("\n\n"), 3_200)));
        children.push(divider());

        let q_opts: Vec<CreateSelectMenuOption<'a>> = questions
            .iter()
            .take(25)
            .map(|q| {
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} — {}", q.id, q.title), 100),
                    q.id.to_string(),
                )
                .description(truncate_chars(
                    &format!(
                        "{} · ▲ {} · {} answers",
                        q.category_name, q.vote_score, q.answer_count
                    ),
                    100,
                ))
            })
            .collect();
        children.push(select_row(
            CreateSelectMenu::new(
                OPEN_QUESTION_SELECT,
                CreateSelectMenuKind::String {
                    options: q_opts.into(),
                },
            )
            .placeholder("Open a question..."),
        ));
    }

    // Include pagination when query fits cleanly inside Discord's 100-char custom_id limit.
    let encoded_q = truncate_chars(query, 65);
    if total_pages > 1 && encoded_q.len() <= 70 && !encoded_q.contains('\n') {
        children.push(pagination_row(
            format!("{SEARCH_PAGE_PREFIX}{}:{encoded_q}", current_page - 1),
            format!("qa:noop:search:{current_page}"),
            format!("{SEARCH_PAGE_PREFIX}{}:{encoded_q}", current_page + 1),
            current_page,
            total_pages,
        ));
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_ASK)
            .label("Ask a Question")
            .emoji(unicode_emoji("✍️"))
            .style(ButtonStyle::Primary),
        CreateButton::new(HUB_BTN_BROWSE)
            .label("Browse All")
            .emoji(unicode_emoji("📚"))
            .style(ButtonStyle::Secondary),
    ]));

    vec![container(Color::BLURPLE, children)]
}

/// Caller's own questions card (all statuses: pending, approved, rejected, closed).
pub fn build_mine_card<'a>(
    questions: &[QaQuestionRow],
    tags_by_q: &HashMap<i64, Vec<QaTagRow>>,
    page: i64,
    total: i64,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let current_page = page.clamp(1, total_pages);

    let mut children: Vec<CreateContainerComponent<'a>> =
        vec![text(format!("### 📋 Your Q&A Questions ({total})"))];

    if questions.is_empty() {
        children.push(text(
            "You haven't asked any questions yet. Click **Ask a Question** below whenever you're ready!",
        ));
    } else {
        let mut lines = Vec::new();
        for q in questions {
            let badge = format_status_badge(&q.status);
            let name_flag = if q.show_author_name {
                "Name shown"
            } else {
                "Anonymous"
            };
            let tag_str = tags_by_q
                .get(&q.id)
                .map(|t| format_tags_inline(t))
                .unwrap_or_default();
            let extra = if q.status == "rejected" {
                q.moderation_reason
                    .as_deref()
                    .map(|r| format!("\n> Feedback: {}", truncate_chars(r, 120)))
                    .unwrap_or_else(|| "\n> Open to edit and resubmit.".to_string())
            } else {
                String::new()
            };
            lines.push(format!(
                "**#{id}** · {title}\n-# {badge} · {cat}{tags} · {name_flag} · ▲ {votes} · 💬 {ans}{extra}",
                id = q.id,
                title = truncate_chars(&q.title, 100),
                cat = truncate_chars(&q.category_name, 35),
                tags = tag_str,
                votes = q.vote_score,
                ans = q.answer_count,
            ));
        }
        children.push(divider());
        children.push(text(safe_v2_text(&lines.join("\n\n"), 3_200)));
        children.push(divider());

        let q_opts: Vec<CreateSelectMenuOption<'a>> = questions
            .iter()
            .take(25)
            .map(|q| {
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} — {}", q.id, q.title), 100),
                    q.id.to_string(),
                )
                .description(truncate_chars(
                    &format!("{} · {}", format_status_badge(&q.status), q.category_name),
                    100,
                ))
            })
            .collect();
        children.push(select_row(
            CreateSelectMenu::new(
                OPEN_QUESTION_SELECT,
                CreateSelectMenuKind::String {
                    options: q_opts.into(),
                },
            )
            .placeholder("Open one of your questions to view, edit, or toggle name..."),
        ));
    }

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{MINE_PAGE_PREFIX}{}", current_page - 1),
            format!("qa:noop:mine:{current_page}"),
            format!("{MINE_PAGE_PREFIX}{}", current_page + 1),
            current_page,
            total_pages,
        ));
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_ASK)
            .label("Ask a Question")
            .emoji(unicode_emoji("✍️"))
            .style(ButtonStyle::Primary),
        CreateButton::new(HUB_BTN_BROWSE)
            .label("Browse Q&A")
            .emoji(unicode_emoji("📚"))
            .style(ButtonStyle::Secondary),
    ]));

    vec![container(Color::BLURPLE, children)]
}

pub struct AnswerRenderItem {
    pub answer: QaAnswerRow,
    pub author_label: String,
    pub viewer_vote: Option<i64>,
}

/// Full interactive Question Detail card (for both public readers and the question author).
#[allow(clippy::too_many_arguments)]
pub fn build_question_detail_card<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    question_author_label: &str,
    viewer_id: u64,
    viewer_q_vote: Option<i64>,
    answers: &[AnswerRenderItem],
    total_answers: i64,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let is_author = question.author_id == viewer_id as i64;
    let is_approved = question.status == "approved";
    let is_closed = question.status == "closed";

    let accent = match question.status.as_str() {
        "approved" => Color::BLURPLE,
        "pending" => Color::GOLD,
        "rejected" => Color::ORANGE,
        "closed" => Color::DARK_GREY,
        _ => Color::BLURPLE,
    };

    let tag_str = format_tags_inline(tags);
    let mut header_lines = vec![format!(
        "### Q&A #{}: {}",
        question.id,
        truncate_chars(&question.title, 180)
    )];
    header_lines.push(format!(
        "-# {} · **{}**{} · Asked by **{}** · ▲ {} · 👀 {} · 💬 {}",
        format_status_badge(&question.status),
        truncate_chars(&question.category_name, 50),
        tag_str,
        truncate_chars(question_author_label, 50),
        question.vote_score,
        question.view_count,
        question.answer_count,
    ));

    let mut children: Vec<CreateContainerComponent<'a>> = vec![text(header_lines.join("\n"))];

    if let Some(notice) = flash_notice {
        children.push(text(format!("> {notice}")));
    }

    children.push(divider());
    children.push(text(safe_v2_text(&question.body, 1_800)));

    if is_closed {
        let reason = question
            .close_reason
            .as_deref()
            .unwrap_or("This question is no longer accepting new answers.");
        children.push(text(format!(
            "🔒 **Closed:** {}",
            truncate_chars(reason, 300)
        )));
    } else if question.status == "rejected" && is_author {
        let fb = question
            .moderation_reason
            .as_deref()
            .map(|r| format!("\n> {}", truncate_chars(r, 300)))
            .unwrap_or_default();
        children.push(text(format!(
            "🟠 **Not approved yet.** Click **Edit Question** below to revise and resubmit.{fb}"
        )));
    } else if question.status == "pending" && is_author {
        children.push(text(
            "🟡 **Pending moderation.** Your question will appear publicly once a moderator approves it.",
        ));
    }

    // Render approved answers (up to 5 shown directly on the card).
    if is_approved || is_closed {
        children.push(divider());
        if answers.is_empty() {
            children.push(text(
                "-# No approved answers yet. Click **Answer** below if you can help!",
            ));
        } else {
            let mut ans_blocks = Vec::new();
            for item in answers.iter().take(5) {
                let accepted_tag = if item.answer.is_accepted {
                    " ✅ **Accepted Answer**"
                } else {
                    ""
                };
                let vote_mark = match item.viewer_vote {
                    Some(1) => " *(you upvoted)*",
                    Some(-1) => " *(you downvoted)*",
                    _ => "",
                };
                let source_tag = if item.answer.source == "forum" {
                    " *(Forum reply)*"
                } else {
                    ""
                };
                ans_blocks.push(format!(
                    "**Answer #{id}** by **{author}**{source}{accepted} · ▲ {score}{vm}\n{body}",
                    id = item.answer.id,
                    author = truncate_chars(&item.author_label, 45),
                    source = source_tag,
                    accepted = accepted_tag,
                    score = item.answer.vote_score,
                    vm = vote_mark,
                    body = truncate_chars(&item.answer.body, 320),
                ));
            }
            if total_answers > 5 {
                ans_blocks.push(format!(
                    "-# Showing top 5 of {total_answers} approved answers."
                ));
            }
            children.push(text(safe_v2_text(&ans_blocks.join("\n\n"), 1_800)));
        }
    }

    children.push(divider());

    // Action row 1: Vote / Answer / Author controls.
    let mut row1: Vec<CreateButton<'a>> = Vec::new();
    if (is_approved || is_closed) && !is_author {
        row1.push(
            CreateButton::new(format!("{VOTE_Q_PREFIX}{}:up", question.id))
                .label(format!("Upvote ({})", question.vote_score))
                .emoji(unicode_emoji("👍"))
                .style(if viewer_q_vote == Some(1) {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                }),
        );
        row1.push(
            CreateButton::new(format!("{VOTE_Q_PREFIX}{}:down", question.id))
                .label("Downvote")
                .emoji(unicode_emoji("👎"))
                .style(if viewer_q_vote == Some(-1) {
                    ButtonStyle::Danger
                } else {
                    ButtonStyle::Secondary
                }),
        );
    }
    if is_approved {
        row1.push(
            CreateButton::new(format!("{ANSWER_BTN_PREFIX}{}", question.id))
                .label("Answer")
                .emoji(unicode_emoji("💬"))
                .style(ButtonStyle::Primary),
        );
    }
    if is_author && !is_closed {
        row1.push(
            CreateButton::new(format!("{EDIT_BTN_PREFIX}{}", question.id))
                .label("Edit Question")
                .emoji(unicode_emoji("✏️"))
                .style(ButtonStyle::Secondary),
        );
    }
    if is_author {
        let next_flag = if question.show_author_name { "0" } else { "1" };
        let label = if question.show_author_name {
            "Hide my name"
        } else {
            "Show my name"
        };
        row1.push(
            CreateButton::new(format!("{ATTR_Q_PREFIX}{}:{next_flag}", question.id))
                .label(label)
                .emoji(unicode_emoji("👤"))
                .style(ButtonStyle::Secondary),
        );
    }
    if !row1.is_empty() {
        children.push(button_row(row1));
    }

    // Author can accept an approved answer via select menu.
    if is_author && is_approved && !answers.is_empty() {
        let opts: Vec<CreateSelectMenuOption<'a>> = answers
            .iter()
            .take(25)
            .map(|item| {
                let prefix = if item.answer.is_accepted { "✅ " } else { "" };
                CreateSelectMenuOption::new(
                    truncate_chars(
                        &format!(
                            "{prefix}Answer #{} by {} (▲ {})",
                            item.answer.id, item.author_label, item.answer.vote_score
                        ),
                        100,
                    ),
                    item.answer.id.to_string(),
                )
                .description(truncate_chars(&item.answer.body, 100))
            })
            .collect();
        children.push(select_row(
            CreateSelectMenu::new(
                format!("{ACCEPT_PICK_PREFIX}{}", question.id),
                CreateSelectMenuKind::String {
                    options: opts.into(),
                },
            )
            .placeholder("Accept an answer as the solution..."),
        ));
    }

    // Members can upvote/downvote other people's approved answers via a compact select menu.
    if is_approved || is_closed {
        let mut vote_opts: Vec<CreateSelectMenuOption<'a>> = Vec::new();
        for item in answers.iter().take(10) {
            if item.answer.author_id == viewer_id as i64 {
                continue;
            }
            vote_opts.push(
                CreateSelectMenuOption::new(
                    truncate_chars(
                        &format!(
                            "👍 Upvote Answer #{} (▲ {})",
                            item.answer.id, item.answer.vote_score
                        ),
                        100,
                    ),
                    format!("{}:up", item.answer.id),
                )
                .description(truncate_chars(&item.answer.body, 90)),
            );
            vote_opts.push(
                CreateSelectMenuOption::new(
                    truncate_chars(
                        &format!(
                            "👎 Downvote Answer #{} (▲ {})",
                            item.answer.id, item.answer.vote_score
                        ),
                        100,
                    ),
                    format!("{}:down", item.answer.id),
                )
                .description(truncate_chars(&item.answer.body, 90)),
            );
        }
        if !vote_opts.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    format!("{VOTE_ANS_PICK_PREFIX}{}", question.id),
                    CreateSelectMenuKind::String {
                        options: vote_opts.into(),
                    },
                )
                .placeholder("Vote on an answer..."),
            ));
        }
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_BROWSE)
            .label("◀ Back to Browse")
            .style(ButtonStyle::Secondary),
        CreateButton::new(HUB_BTN_MINE)
            .label("My Questions")
            .style(ButtonStyle::Secondary),
    ]));

    vec![container(accent, children)]
}

/// Confirmation card shown right after submitting a question, with instant attribution toggle.
pub fn build_question_submitted_card<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    was_edit: bool,
) -> Vec<CreateComponent<'a>> {
    let name_line = if question.show_author_name {
        "Your **display name will be shown** once approved."
    } else {
        "Your question is **anonymous publicly** (only moderators see who submitted)."
    };
    let next_flag = if question.show_author_name { "0" } else { "1" };
    let toggle_label = if question.show_author_name {
        "Switch to Anonymous"
    } else {
        "Show my name"
    };
    let heading = if was_edit {
        "### ✅ Question Updated & Sent for Review"
    } else {
        "### ✅ Question Submitted"
    };

    vec![container(
        Color::DARK_GREEN,
        vec![
            text(heading),
            divider(),
            text(format!(
                "**#{id}** · **{title}**\n-# Category: {cat}{tags}\n\n\
                 Your question is **pending moderation**. We'll DM you as soon as staff review it.\n\
                 {name_line}",
                id = question.id,
                title = truncate_chars(&question.title, 180),
                cat = truncate_chars(&question.category_name, 50),
                tags = format_tags_inline(tags),
            )),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{ATTR_Q_PREFIX}{}:{next_flag}", question.id))
                    .label(toggle_label)
                    .emoji(unicode_emoji("👤"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(HUB_BTN_MINE)
                    .label("View My Questions")
                    .emoji(unicode_emoji("📋"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(HUB_BTN_ASK)
                    .label("Ask Another")
                    .emoji(unicode_emoji("✍️"))
                    .style(ButtonStyle::Primary),
            ]),
        ],
    )]
}

/// Confirmation card shown right after submitting an answer, with instant attribution toggle.
pub fn build_answer_submitted_card<'a>(
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
) -> Vec<CreateComponent<'a>> {
    let name_line = if answer.show_author_name {
        "Your **display name will be shown** on this answer once approved."
    } else {
        "Your answer is **anonymous publicly** (only moderators see who submitted)."
    };
    let next_flag = if answer.show_author_name { "0" } else { "1" };
    let toggle_label = if answer.show_author_name {
        "Switch to Anonymous"
    } else {
        "Show my name"
    };

    vec![container(
        Color::DARK_GREEN,
        vec![
            text("### ✅ Answer Submitted"),
            divider(),
            text(format!(
                "Answer **#{aid}** on **#{qid} — {title}**\n\n\
                 Your answer is **pending moderation**. We'll DM you once staff review it!\n\
                 {name_line}",
                aid = answer.id,
                qid = question.id,
                title = truncate_chars(&question.title, 160),
            )),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{ATTR_A_PREFIX}{}:{next_flag}", answer.id))
                    .label(toggle_label)
                    .emoji(unicode_emoji("👤"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(HUB_BTN_BROWSE)
                    .label("Browse Q&A")
                    .emoji(unicode_emoji("📚"))
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )]
}

/// Persistent staff Discord alert card for a pending question.
pub fn build_mod_alert_question<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    staff_author_label: &str,
    is_resubmission: bool,
) -> Vec<CreateComponent<'a>> {
    let heading = if is_resubmission {
        format!("### 🟡 Q&A Question Edited (Re-review) · #{}", question.id)
    } else {
        format!("### 🟡 New Pending Q&A Question · #{}", question.id)
    };
    let attr = if question.show_author_name {
        "Opted in to show name"
    } else {
        "Anonymous publicly"
    };

    vec![container(
        Color::GOLD,
        vec![
            text(heading),
            text(format!(
                "**Submitted by:** {staff_author_label} ({attr})\n\
                 **Category:** {cat}{tags}",
                cat = truncate_chars(&question.category_name, 60),
                tags = format_tags_inline(tags),
            )),
            divider(),
            text(safe_v2_text(
                &format!("**{}**\n\n{}", question.title, question.body),
                2_600,
            )),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{MOD_Q_PREFIX}{}:approve", question.id))
                    .label("Approve")
                    .emoji(unicode_emoji("✅"))
                    .style(ButtonStyle::Success),
                CreateButton::new(format!("{MOD_Q_PREFIX}{}:reject", question.id))
                    .label("Reject (with feedback)")
                    .emoji(unicode_emoji("✖️"))
                    .style(ButtonStyle::Danger),
            ]),
        ],
    )]
}

/// Updated staff Discord alert card once a question has been moderated.
pub fn build_mod_alert_question_resolved<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    staff_author_label: &str,
    moderator_label: &str,
) -> Vec<CreateComponent<'a>> {
    let (accent, verb) = match question.status.as_str() {
        "approved" => (Color::DARK_GREEN, "✅ Approved"),
        "rejected" => (Color::RED, "❌ Rejected"),
        "closed" => (Color::DARK_GREY, "🔒 Closed"),
        _ => (Color::GOLD, "Updated"),
    };
    let reason_line = question
        .moderation_reason
        .as_deref()
        .or(question.close_reason.as_deref())
        .map(|r| format!("\n**Reason / Feedback:** {}", truncate_chars(r, 300)))
        .unwrap_or_default();

    vec![container(
        accent,
        vec![
            text(format!("### {verb} · Q&A Question #{}", question.id)),
            text(format!(
                "**Submitted by:** {staff_author_label} · **Category:** {cat}{tags}\n\
                 **Handled by:** {moderator_label}{reason_line}",
                cat = truncate_chars(&question.category_name, 60),
                tags = format_tags_inline(tags),
            )),
            divider(),
            text(safe_v2_text(
                &format!("**{}**\n\n{}", question.title, question.body),
                2_400,
            )),
        ],
    )]
}

/// Persistent staff Discord alert card for a pending answer (includes parent question title!).
pub fn build_mod_alert_answer<'a>(
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
    staff_author_label: &str,
) -> Vec<CreateComponent<'a>> {
    let attr = if answer.show_author_name {
        "Opted in to show name"
    } else {
        "Anonymous publicly"
    };

    vec![container(
        Color::GOLD,
        vec![
            text(format!("### 🟡 New Pending Q&A Answer · #{}", answer.id)),
            text(format!(
                "**For Question #{qid}:** {qtitle}\n\
                 **Submitted by:** {staff_author_label} ({attr})",
                qid = question.id,
                qtitle = truncate_chars(&question.title, 180),
            )),
            divider(),
            text(safe_v2_text(&answer.body, 2_600)),
            divider(),
            button_row(vec![
                CreateButton::new(format!("{MOD_A_PREFIX}{}:approve", answer.id))
                    .label("Approve")
                    .emoji(unicode_emoji("✅"))
                    .style(ButtonStyle::Success),
                CreateButton::new(format!("{MOD_A_PREFIX}{}:reject", answer.id))
                    .label("Reject (with feedback)")
                    .emoji(unicode_emoji("✖️"))
                    .style(ButtonStyle::Danger),
            ]),
        ],
    )]
}

/// Updated staff Discord alert card once an answer has been moderated.
pub fn build_mod_alert_answer_resolved<'a>(
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
    staff_author_label: &str,
    moderator_label: &str,
) -> Vec<CreateComponent<'a>> {
    let (accent, verb) = match answer.status.as_str() {
        "approved" => (Color::DARK_GREEN, "✅ Approved"),
        "rejected" => (Color::RED, "❌ Rejected"),
        _ => (Color::GOLD, "Updated"),
    };
    let reason_line = answer
        .moderation_reason
        .as_deref()
        .map(|r| format!("\n**Reason / Feedback:** {}", truncate_chars(r, 300)))
        .unwrap_or_default();

    vec![container(
        accent,
        vec![
            text(format!("### {verb} · Q&A Answer #{}", answer.id)),
            text(format!(
                "**For Question #{qid}:** {qtitle}\n\
                 **Submitted by:** {staff_author_label}\n\
                 **Handled by:** {moderator_label}{reason_line}",
                qid = question.id,
                qtitle = truncate_chars(&question.title, 180),
            )),
            divider(),
            text(safe_v2_text(&answer.body, 2_400)),
        ],
    )]
}

/// Public Discord Forum starter card for an approved/closed Q&A question.
/// Keeps anonymous-by-default attribution while offering inline vote + anonymous/official answer buttons.
pub fn build_forum_question_card<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    author_label: &str,
    accepted_preview: Option<(&str, &str)>,
) -> Vec<CreateComponent<'a>> {
    let is_closed = question.status == "closed";
    let accent = if is_closed {
        Color::DARK_GREY
    } else if question.accepted_answer_id.is_some() {
        Color::DARK_GREEN
    } else {
        Color::BLURPLE
    };

    let status_label = if is_closed {
        "🔒 Closed"
    } else if question.accepted_answer_id.is_some() {
        "✅ Answered"
    } else {
        "🟢 Open"
    };

    let mut children: Vec<CreateContainerComponent<'a>> = vec![
        text(format!("## {}", truncate_chars(&question.title, 200))),
        text(format!(
            "-# Question #{id} · {status_label} · **{cat}**{tags}\n\
             -# Asked by **{author_label}** · ▲ {votes} · 💬 {answers} answer{ans_s}",
            id = question.id,
            cat = truncate_chars(&question.category_name, 60),
            tags = format_tags_inline(tags),
            votes = question.vote_score,
            answers = question.answer_count,
            ans_s = if question.answer_count == 1 { "" } else { "s" },
        )),
        divider(),
        text(safe_v2_text(&question.body, 2_800)),
    ];

    if let Some((acc_author, acc_body)) = accepted_preview {
        children.push(divider());
        children.push(text(format!(
            "### ✅ Accepted Answer *(by {acc_author})*\n{}",
            safe_v2_text(&truncate_chars(acc_body, 600), 650)
        )));
    }

    if is_closed {
        let reason = question
            .close_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Closed by staff.");
        children.push(divider());
        children.push(text(format!(
            "🔒 **This question is closed:** {}",
            truncate_chars(reason, 300)
        )));
    } else {
        children.push(divider());
        children.push(text(
            "-# 💬 Reply in this thread to answer openly (recorded in Q&A), or click **Submit Answer** below to submit anonymously.",
        ));
    }

    let up_btn = CreateButton::new(format!("{FORUM_VOTE_Q_PREFIX}{}:1", question.id))
        .label(format!("Upvote ({})", question.vote_score))
        .emoji(unicode_emoji("👍"))
        .style(ButtonStyle::Secondary)
        .disabled(is_closed);
    let down_btn = CreateButton::new(format!("{FORUM_VOTE_Q_PREFIX}{}:-1", question.id))
        .label("Downvote")
        .emoji(unicode_emoji("👎"))
        .style(ButtonStyle::Secondary)
        .disabled(is_closed);
    let answer_btn = CreateButton::new(format!("{ANSWER_BTN_PREFIX}{}", question.id))
        .label("Submit Answer")
        .emoji(unicode_emoji("✍️"))
        .style(ButtonStyle::Primary)
        .disabled(is_closed);
    let hub_btn = CreateButton::new(HUB_BTN_BROWSE)
        .label("Q&A Hub")
        .emoji(unicode_emoji("📚"))
        .style(ButtonStyle::Secondary);

    children.push(button_row(vec![up_btn, down_btn, answer_btn, hub_btn]));

    vec![container(accent, children)]
}

/// Public Discord Forum answer card posted by the bot inside a question's Forum thread
/// once an official/anonymous answer is approved by staff.
pub fn build_forum_answer_card<'a>(
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
    author_label: &str,
) -> Vec<CreateComponent<'a>> {
    let is_closed = question.status == "closed";
    let accent = if answer.is_accepted {
        Color::DARK_GREEN
    } else {
        Color::BLURPLE
    };
    let heading = if answer.is_accepted {
        format!("### ✅ Accepted Official Answer · #{}", answer.id)
    } else {
        format!("### 💡 Official Answer · #{}", answer.id)
    };

    let mut buttons = vec![
        CreateButton::new(format!(
            "{FORUM_VOTE_A_PREFIX}{}:{}:1",
            question.id, answer.id
        ))
        .label(format!("Upvote ({})", answer.vote_score))
        .emoji(unicode_emoji("👍"))
        .style(ButtonStyle::Secondary)
        .disabled(is_closed),
        CreateButton::new(format!(
            "{FORUM_VOTE_A_PREFIX}{}:{}:-1",
            question.id, answer.id
        ))
        .label("Downvote")
        .emoji(unicode_emoji("👎"))
        .style(ButtonStyle::Secondary)
        .disabled(is_closed),
    ];

    if !answer.is_accepted && !is_closed {
        buttons.push(
            CreateButton::new(format!(
                "{FORUM_ACCEPT_PREFIX}{}:{}",
                question.id, answer.id
            ))
            .label("Accept Answer")
            .emoji(unicode_emoji("✅"))
            .style(ButtonStyle::Success),
        );
    }

    vec![container(
        accent,
        vec![
            text(heading),
            text(format!(
                "-# By **{author_label}** · ▲ {} · Question #{}",
                answer.vote_score, question.id
            )),
            divider(),
            text(safe_v2_text(&answer.body, 3_000)),
            divider(),
            button_row(buttons),
        ],
    )]
}
