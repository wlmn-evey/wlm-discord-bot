use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateContainerComponent, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption,
};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, prefix_semantic_glyph, safe_v2_text,
    select_row, text, unicode_emoji,
};
use crate::db::qa::{QaAnswerRow, QaCategoryRow, QaPendingAnswerRow, QaQuestionRow, QaTagRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};

pub const HUB_BTN_ASK: &str = "qa:hub:ask";
pub const HUB_BTN_BROWSE: &str = "qa:hub:browse";
pub const HUB_BTN_MINE: &str = "qa:hub:mine";
pub const HUB_BTN_MINE_ANSWERS: &str = "qa:hub:mine_answers";

pub const ASK_CAT_PICK: &str = "qa:ask_cat_pick";
pub const ASK_CAT_PAGE_PREFIX: &str = "qa:ask_cat_page:";
pub const BROWSE_CAT_SELECT: &str = "qa:browse:cat";
pub const BROWSE_PAGE_PREFIX: &str = "qa:browse:page:";
pub const SEARCH_PAGE_PREFIX: &str = "qa:search:page:";
pub const MINE_PAGE_PREFIX: &str = "qa:mine:page:";
pub const MINE_ANSWERS_PAGE_PREFIX: &str = "qa:mine_a:page:";
pub const MINE_ANS_ATTR_SELECT: &str = "qa:mine_a:attr";
pub const OPEN_QUESTION_SELECT: &str = "qa:open_pick";

const SEARCH_CACHE_TTL_SECS: u64 = 15 * 60;
const SEARCH_CACHE_MAX_ENTRIES: usize = 2_000;
/// Strict ceiling for combined `TextDisplay` chars in a single Components V2 card (Discord limit is 4,000).
const V2_COMBINED_TEXT_BUDGET: usize = 3_750;

static SEARCH_QUERY_CACHE: OnceLock<DashMap<String, (String, Instant)>> = OnceLock::new();
static SEARCH_QUERY_SEQ: AtomicU64 = AtomicU64::new(1);

/// Store a search query under a short opaque token so multi-page `/qa search` buttons never
/// truncate long or UTF-8 queries against Discord's 100-char `custom_id` limit.
pub fn register_search_query(query: &str) -> String {
    let map = SEARCH_QUERY_CACHE.get_or_init(DashMap::new);
    let now = Instant::now();
    let ttl = Duration::from_secs(SEARCH_CACHE_TTL_SECS);
    if map.len() >= SEARCH_CACHE_MAX_ENTRIES {
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) < ttl);
        if map.len() >= SEARCH_CACHE_MAX_ENTRIES {
            let mut to_remove = Vec::with_capacity(256);
            for entry in map.iter().take(256) {
                to_remove.push(entry.key().clone());
            }
            for k in to_remove {
                map.remove(&k);
            }
        }
    }
    let seq = SEARCH_QUERY_SEQ.fetch_add(1, Ordering::Relaxed);
    let token = format!("t:{seq:x}");
    map.insert(token.clone(), (query.to_string(), now));
    token
}

/// Resolve a search pagination token back to the original query string.
pub fn resolve_search_query(token_or_raw: &str) -> Option<String> {
    if token_or_raw.starts_with("t:") {
        let map = SEARCH_QUERY_CACHE.get_or_init(DashMap::new);
        let now = Instant::now();
        let ttl = Duration::from_secs(SEARCH_CACHE_TTL_SECS);
        if let Some(entry) = map.get(token_or_raw)
            && now.saturating_duration_since(entry.1) < ttl
        {
            return Some(entry.0.clone());
        }
        return None;
    }
    let trimmed = token_or_raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Allocate up to `max_block` characters from a shared combined Components V2 text budget.
fn take_v2_budget(remaining: &mut usize, raw: &str, max_block: usize) -> String {
    let cap = (*remaining).min(max_block);
    if cap == 0 {
        return String::new();
    }
    let out = safe_v2_text(raw, cap);
    *remaining = remaining.saturating_sub(out.chars().count());
    out
}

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

/// Step-1 paginated category picker card used when a server has >25 enabled categories.
pub fn build_ask_category_picker_card<'a>(
    categories: &[QaCategoryRow],
    page: i64,
) -> Vec<CreateComponent<'a>> {
    const CATS_PER_PAGE: usize = 25;
    let total_pages = categories.len().div_ceil(CATS_PER_PAGE).max(1) as i64;
    let current_page = page.clamp(1, total_pages);
    let start = ((current_page - 1) as usize).saturating_mul(CATS_PER_PAGE);
    let page_slice = &categories[start.min(categories.len())..];

    let options: Vec<CreateSelectMenuOption<'a>> = page_slice
        .iter()
        .take(CATS_PER_PAGE)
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
    .placeholder(if total_pages > 1 {
        format!("Step 1 of 2 — choose a category (Page {current_page}/{total_pages})...")
    } else {
        "Step 1 of 2 — choose a category...".to_string()
    });

    let mut children = vec![
        text("### ✍️ Ask a Q&A Question (Step 1 of 2)"),
        text(if total_pages > 1 {
            format!(
                "Choose a topic below to open the question form (showing page {current_page} of {total_pages}, {} categories total).",
                categories.len()
            )
        } else {
            "Choose a topic below to open the question form.".to_string()
        }),
        divider(),
        select_row(menu),
    ];

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{ASK_CAT_PAGE_PREFIX}{}", current_page - 1),
            format!("qa:noop:ask_cat:{current_page}"),
            format!("{ASK_CAT_PAGE_PREFIX}{}", current_page + 1),
            current_page,
            total_pages,
        ));
    }

    vec![container(Color::BLURPLE, children)]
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

    // Store the full query behind a short opaque token so multi-page search works cleanly for
    // queries up to 200 chars (including UTF-8 and special characters) without truncation.
    if total_pages > 1 {
        let token = register_search_query(query);
        children.push(pagination_row(
            format!("{SEARCH_PAGE_PREFIX}{}:{token}", current_page - 1),
            format!("qa:noop:search:{current_page}"),
            format!("{SEARCH_PAGE_PREFIX}{}:{token}", current_page + 1),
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
        CreateButton::new(HUB_BTN_MINE_ANSWERS)
            .label("My Answers")
            .emoji(unicode_emoji("💬"))
            .style(ButtonStyle::Secondary),
        CreateButton::new(HUB_BTN_BROWSE)
            .label("Browse Q&A")
            .emoji(unicode_emoji("📚"))
            .style(ButtonStyle::Secondary),
    ]));

    vec![container(Color::BLURPLE, children)]
}

/// Caller's own answers card (all statuses) with name-visibility toggle select.
/// Direct Discord Forum answers (`forum_answer_ids`) are excluded from the anonymity toggle
/// because Discord Forum messages remain attributed to the author's Discord account unless
/// deleted directly in Discord.
pub fn build_mine_answers_card<'a>(
    answers: &[QaPendingAnswerRow],
    forum_answer_ids: &std::collections::HashSet<i64>,
    page: i64,
    total: i64,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let total_pages = ((total + LIST_PAGE_SIZE - 1) / LIST_PAGE_SIZE).max(1);
    let current_page = page.clamp(1, total_pages);

    let mut children: Vec<CreateContainerComponent<'a>> =
        vec![text(format!("### 💬 Your Q&A Answers ({total})"))];

    if let Some(notice) = flash_notice {
        children.push(text(format!("> {}", truncate_chars(notice, 260))));
    }

    if answers.is_empty() {
        children.push(text(
            "You haven't submitted any answers yet. Browse approved questions to share your perspective!",
        ));
    } else {
        let mut lines = Vec::new();
        let mut has_forum_answers = false;
        for a in answers {
            let badge = format_status_badge(&a.status);
            let is_forum = forum_answer_ids.contains(&a.id);
            if is_forum {
                has_forum_answers = true;
            }
            let name_flag = if is_forum {
                "Discord Forum reply (attributed)"
            } else if a.show_author_name {
                "Name shown"
            } else {
                "Anonymous"
            };
            lines.push(format!(
                "**Answer #{id}** on **#{qid} — {title}**\n-# {badge} · {name_flag} · ▲ {votes}\n{snippet}",
                id = a.id,
                qid = a.question_id,
                title = truncate_chars(&a.question_title, 90),
                votes = a.vote_score,
                snippet = truncate_chars(&a.body, 140),
            ));
        }
        children.push(divider());
        children.push(text(safe_v2_text(&lines.join("\n\n"), 3_100)));
        children.push(divider());

        let toggle_opts: Vec<CreateSelectMenuOption<'a>> = answers
            .iter()
            .filter(|a| !forum_answer_ids.contains(&a.id))
            .take(25)
            .map(|a| {
                let next_flag = if a.show_author_name { "0" } else { "1" };
                let action_lbl = if a.show_author_name {
                    "Hide my name"
                } else {
                    "Show my name"
                };
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("Answer #{} — {action_lbl}", a.id), 100),
                    format!("{}:{next_flag}:{current_page}", a.id),
                )
                .description(truncate_chars(
                    &format!("On #{} — {}", a.question_id, a.question_title),
                    100,
                ))
            })
            .collect();
        if !toggle_opts.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    MINE_ANS_ATTR_SELECT,
                    CreateSelectMenuKind::String {
                        options: toggle_opts.into(),
                    },
                )
                .placeholder("Toggle name visibility on one of your answers..."),
            ));
        }
        if has_forum_answers {
            children.push(text(
                "-# Direct Discord Forum replies remain attributed to your Discord account unless deleted directly in Discord.",
            ));
        }
    }

    if total_pages > 1 {
        children.push(pagination_row(
            format!("{MINE_ANSWERS_PAGE_PREFIX}{}", current_page - 1),
            format!("qa:noop:mine_a:{current_page}"),
            format!("{MINE_ANSWERS_PAGE_PREFIX}{}", current_page + 1),
            current_page,
            total_pages,
        ));
    }

    children.push(button_row(vec![
        CreateButton::new(HUB_BTN_MINE)
            .label("My Questions")
            .emoji(unicode_emoji("📋"))
            .style(ButtonStyle::Secondary),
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

    let mut remaining_chars = V2_COMBINED_TEXT_BUDGET;
    let tag_str = format_tags_inline(tags);
    let header_raw = format!(
        "### Q&A #{}: {}\n-# {} · **{}**{} · Asked by **{}** · ▲ {} · 👀 {} · 💬 {}",
        question.id,
        truncate_chars(&question.title, 180),
        format_status_badge(&question.status),
        truncate_chars(&question.category_name, 50),
        truncate_chars(&tag_str, 120),
        truncate_chars(question_author_label, 50),
        question.vote_score,
        question.view_count,
        question.answer_count,
    );
    let header_text = take_v2_budget(&mut remaining_chars, &header_raw, 450);

    let flash_text = flash_notice
        .map(|notice| take_v2_budget(&mut remaining_chars, &format!("> {notice}"), 200));

    let status_banner = if is_closed {
        let reason = question
            .close_reason
            .as_deref()
            .unwrap_or("This question is no longer accepting new answers.");
        Some(take_v2_budget(
            &mut remaining_chars,
            &format!("🔒 **Closed:** {}", truncate_chars(reason, 300)),
            320,
        ))
    } else if question.status == "rejected" && is_author {
        let fb = question
            .moderation_reason
            .as_deref()
            .map(|r| format!("\n> {}", truncate_chars(r, 260)))
            .unwrap_or_default();
        Some(take_v2_budget(
            &mut remaining_chars,
            &format!(
                "🟠 **Not approved yet.** Click **Edit Question** below to revise and resubmit.{fb}"
            ),
            340,
        ))
    } else if question.status == "pending" && is_author {
        Some(take_v2_budget(
            &mut remaining_chars,
            "🟡 **Pending moderation.** Your question will appear publicly once a moderator approves it.",
            120,
        ))
    } else {
        None
    };

    let body_cap = if is_approved || is_closed {
        1_400
    } else {
        2_400
    };
    let body_text = take_v2_budget(&mut remaining_chars, &question.body, body_cap);

    let mut children: Vec<CreateContainerComponent<'a>> = vec![text(header_text)];
    if let Some(ft) = flash_text {
        children.push(text(ft));
    }
    children.push(divider());
    children.push(text(body_text));
    if let Some(banner) = status_banner {
        children.push(text(banner));
    }

    // Render approved answers (up to 5 shown directly on the card), staying strictly within budget.
    let visible_answers: &[AnswerRenderItem] = &answers[..answers.len().min(5)];
    if is_approved || is_closed {
        children.push(divider());
        if visible_answers.is_empty() {
            children.push(text(take_v2_budget(
                &mut remaining_chars,
                "-# No approved answers yet. Click **Answer** below if you can help!",
                100,
            )));
        } else {
            let mut ans_blocks = Vec::new();
            for item in visible_answers {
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
                    body = truncate_chars(&item.answer.body, 280),
                ));
            }
            if total_answers > 5 {
                ans_blocks.push(format!(
                    "-# Showing top 5 of {total_answers} approved answers."
                ));
            }
            let ans_text = take_v2_budget(&mut remaining_chars, &ans_blocks.join("\n\n"), 1_500);
            children.push(text(ans_text));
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

    // Author can accept an approved answer from the answers visible on this card.
    if is_author && is_approved && !visible_answers.is_empty() {
        let opts: Vec<CreateSelectMenuOption<'a>> = visible_answers
            .iter()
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

    // Members can upvote/downvote other people's rendered approved answers via a compact select menu.
    if is_approved || is_closed {
        let mut vote_opts: Vec<CreateSelectMenuOption<'a>> = Vec::new();
        for item in visible_answers {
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

    let mut nav_row = vec![
        CreateButton::new(HUB_BTN_BROWSE)
            .label("◀ Back to Browse")
            .style(ButtonStyle::Secondary),
        CreateButton::new(HUB_BTN_MINE)
            .label("My Questions")
            .style(ButtonStyle::Secondary),
    ];
    if let Some(tid) = question.forum_thread_id.and_then(from_db_id) {
        nav_row.push(
            CreateButton::new_link(super::forum::forum_thread_url(
                question.guild_id as u64,
                tid.get(),
            ))
            .label("Open Forum Thread")
            .emoji(unicode_emoji("📌")),
        );
    }
    children.push(button_row(nav_row));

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

    let rev = crate::db::qa::question_revision_token(
        &question.title,
        &question.body,
        &question.updated_at,
    );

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
                CreateButton::new(format!("{MOD_Q_PREFIX}{}:approve:{rev}", question.id))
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
        _ => (Color::GOLD, "⚠️ Updated"),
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
        _ => (Color::GOLD, "⚠️ Updated"),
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

/// Public Discord Forum starter card for an approved/closed/under-review Q&A question.
/// Keeps anonymous-by-default attribution while enforcing a strict combined V2 text budget <= 3,750 chars.
pub fn build_forum_question_card<'a>(
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    author_label: &str,
    accepted_preview: Option<(&str, &str)>,
) -> Vec<CreateComponent<'a>> {
    let is_approved = question.status == "approved";
    let is_closed = question.status == "closed";
    let is_pending = question.status == "pending";
    // Only `"approved"` questions and previously-moderated `"closed"` questions may render
    // user-authored title/body text publicly on Discord Forums. Pending edits, rejected
    // questions, and unmoderated closed questions always render a safe redacted placeholder.
    let is_redacted = !(is_approved || (is_closed && question.moderated_at.is_some()));
    let interactions_locked = is_closed || is_redacted;

    let accent = if is_closed {
        Color::DARK_GREY
    } else if is_pending {
        Color::GOLD
    } else if is_redacted {
        Color::RED
    } else if question.accepted_answer_id.is_some() {
        Color::DARK_GREEN
    } else {
        Color::BLURPLE
    };

    let status_label = if is_closed {
        "🔒 Closed"
    } else if is_pending {
        "🟡 Under Moderator Review"
    } else if is_redacted {
        "❌ Not Published"
    } else if question.accepted_answer_id.is_some() {
        "✅ Answered"
    } else {
        "🟢 Open"
    };

    let mut remaining_chars = V2_COMBINED_TEXT_BUDGET;

    let title_text = if is_pending {
        take_v2_budget(
            &mut remaining_chars,
            &format!("## Question #{} · Under Moderator Review", question.id),
            210,
        )
    } else if is_redacted {
        take_v2_budget(
            &mut remaining_chars,
            &format!("## Question #{} · Not Published", question.id),
            210,
        )
    } else {
        take_v2_budget(
            &mut remaining_chars,
            &format!("## {}", truncate_chars(&question.title, 200)),
            210,
        )
    };
    let tag_str = if is_redacted {
        String::new()
    } else {
        truncate_chars(&format_tags_inline(tags), 120)
    };
    let meta_text = take_v2_budget(
        &mut remaining_chars,
        &format!(
            "-# Question #{id} · {status_label} · **{cat}**{tags}\n\
             -# Asked by **{author}** · ▲ {votes} · 💬 {answers} answer{ans_s}",
            id = question.id,
            cat = truncate_chars(&question.category_name, 60),
            tags = tag_str,
            author = truncate_chars(author_label, 50),
            votes = question.vote_score,
            answers = question.answer_count,
            ans_s = if question.answer_count == 1 { "" } else { "s" },
        ),
        360,
    );

    let footer_text = if is_closed {
        let reason = question
            .close_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Closed by staff.");
        take_v2_budget(
            &mut remaining_chars,
            &format!(
                "🔒 **This question is closed:** {}",
                truncate_chars(reason, 300)
            ),
            335,
        )
    } else if is_pending {
        take_v2_budget(
            &mut remaining_chars,
            "🟡 **This question was recently edited and is temporarily locked while moderators review the update.**",
            160,
        )
    } else if is_redacted {
        take_v2_budget(
            &mut remaining_chars,
            "❌ **This question is not currently published and interactions are locked.**",
            160,
        )
    } else {
        take_v2_budget(
            &mut remaining_chars,
            "-# 💬 Reply in this thread to answer openly (recorded in Q&A), or click **Submit Answer** below to submit anonymously.",
            160,
        )
    };

    let accepted_text = if is_redacted {
        None
    } else {
        accepted_preview.map(|(acc_author, acc_body)| {
            take_v2_budget(
                &mut remaining_chars,
                &format!(
                    "### ✅ Accepted Answer *(by {})*\n{}",
                    truncate_chars(acc_author, 50),
                    truncate_chars(acc_body, 480)
                ),
                550,
            )
        })
    };

    let body_text = if is_pending {
        take_v2_budget(
            &mut remaining_chars,
            "This question is currently under moderator review.",
            2_200,
        )
    } else if is_redacted {
        take_v2_budget(
            &mut remaining_chars,
            "This question is not currently published.",
            2_200,
        )
    } else {
        take_v2_budget(&mut remaining_chars, &question.body, 2_200)
    };

    let mut children: Vec<CreateContainerComponent<'a>> = vec![
        text(title_text),
        text(meta_text),
        divider(),
        text(body_text),
    ];

    if let Some(acc) = accepted_text {
        children.push(divider());
        children.push(text(acc));
    }

    children.push(divider());
    children.push(text(footer_text));

    let up_btn = CreateButton::new(format!("{FORUM_VOTE_Q_PREFIX}{}:1", question.id))
        .label(format!("Upvote ({})", question.vote_score))
        .emoji(unicode_emoji("👍"))
        .style(ButtonStyle::Secondary)
        .disabled(interactions_locked);
    let down_btn = CreateButton::new(format!("{FORUM_VOTE_Q_PREFIX}{}:-1", question.id))
        .label("Downvote")
        .emoji(unicode_emoji("👎"))
        .style(ButtonStyle::Secondary)
        .disabled(interactions_locked);
    let answer_btn = CreateButton::new(format!("{ANSWER_BTN_PREFIX}{}", question.id))
        .label("Submit Answer")
        .emoji(unicode_emoji("✍️"))
        .style(ButtonStyle::Primary)
        .disabled(interactions_locked);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sum_v2_text_display_chars(value: &serde_json::Value) -> usize {
        match value {
            serde_json::Value::Array(arr) => arr.iter().map(sum_v2_text_display_chars).sum(),
            serde_json::Value::Object(map) => {
                let own = if map.get("type").and_then(|v| v.as_u64()) == Some(10) {
                    map.get("content")
                        .and_then(|v| v.as_str())
                        .map(|s| s.chars().count())
                        .unwrap_or(0)
                } else {
                    0
                };
                own + map
                    .get("components")
                    .map(sum_v2_text_display_chars)
                    .unwrap_or(0)
            }
            _ => 0,
        }
    }

    fn worst_case_question() -> QaQuestionRow {
        QaQuestionRow {
            id: 999_999,
            guild_id: 123_456_789,
            category_id: 1,
            category_name: "Category".repeat(12),
            author_id: 42,
            show_author_name: true,
            title: "T".repeat(200),
            body: "B".repeat(5_000),
            status: "closed".to_string(),
            vote_score: 999,
            answer_count: 25,
            view_count: 10_000,
            accepted_answer_id: Some(100),
            escalation_level: 2,
            moderated_by: Some(1),
            moderated_at: Some("2026-01-01T00:00:00Z".to_string()),
            moderation_reason: Some("R".repeat(1_000)),
            closed_at: Some("2026-01-02T00:00:00Z".to_string()),
            closed_by: Some(1),
            close_reason: Some("C".repeat(500)),
            internal_close_note: Some("I".repeat(500)),
            mod_alert_channel_id: None,
            mod_alert_message_id: None,
            forum_channel_id: Some(111),
            forum_thread_id: Some(222),
            forum_starter_message_id: Some(222),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-02T00:00:00Z".to_string(),
        }
    }

    fn worst_case_answer(id: i64) -> QaAnswerRow {
        QaAnswerRow {
            id,
            question_id: 999_999,
            guild_id: 123_456_789,
            author_id: 77,
            show_author_name: true,
            body: "A".repeat(5_000),
            status: "approved".to_string(),
            is_accepted: id == 100,
            vote_score: 123,
            moderated_by: Some(1),
            moderated_at: Some("2026-01-01T00:00:00Z".to_string()),
            moderation_reason: None,
            mod_alert_channel_id: None,
            mod_alert_message_id: None,
            source: "forum".to_string(),
            forum_message_id: Some(333),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn detail_and_forum_cards_stay_within_v2_4000_char_limit() {
        let q = worst_case_question();
        let tags: Vec<QaTagRow> = (1..=5)
            .map(|i| QaTagRow {
                id: i,
                guild_id: q.guild_id,
                name: "X".repeat(40),
                slug: format!("tag-{i}"),
                question_count: 10,
                created_at: "2026-01-01T00:00:00Z".to_string(),
            })
            .collect();
        let answers: Vec<AnswerRenderItem> = (100..110)
            .map(|id| AnswerRenderItem {
                answer: worst_case_answer(id),
                author_label: "LongAuthorName".repeat(5),
                viewer_vote: Some(1),
            })
            .collect();

        let detail = build_question_detail_card(
            &q,
            &tags,
            &"Author".repeat(12),
            42,
            Some(1),
            &answers,
            10,
            Some(&"F".repeat(600)),
        );
        let detail_json = serde_json::to_value(&detail).expect("serialize detail card");
        let detail_chars = sum_v2_text_display_chars(&detail_json);
        assert!(
            detail_chars <= 3_800,
            "detail card TextDisplay chars {detail_chars} exceeded 3,800 safety cap"
        );

        let helper_name = "Helper".repeat(12);
        let accepted_body = "P".repeat(1_000);
        let forum_card = build_forum_question_card(
            &q,
            &tags,
            &"Author".repeat(12),
            Some((helper_name.as_str(), accepted_body.as_str())),
        );
        let forum_json = serde_json::to_value(&forum_card).expect("serialize forum card");
        let forum_chars = sum_v2_text_display_chars(&forum_json);
        assert!(
            forum_chars <= 3_800,
            "forum card TextDisplay chars {forum_chars} exceeded 3,800 safety cap"
        );

        let ans_card = build_forum_answer_card(&q, &worst_case_answer(100), &helper_name);
        let ans_json = serde_json::to_value(&ans_card).expect("serialize answer card");
        let ans_chars = sum_v2_text_display_chars(&ans_json);
        assert!(
            ans_chars <= 3_800,
            "forum answer card TextDisplay chars {ans_chars} exceeded 3,800 safety cap"
        );
    }

    #[test]
    fn category_picker_paginates_more_than_25_categories() {
        let categories: Vec<QaCategoryRow> = (1..=32)
            .map(|i| QaCategoryRow {
                id: i,
                guild_id: 1,
                name: format!("Category {i}"),
                slug: format!("cat-{i}"),
                description: Some("Desc".to_string()),
                display_order: i,
                enabled: true,
                forum_channel_id: None,
                created_by: 1,
                question_count: 0,
                created_at: "2026-01-01T00:00:00Z".to_string(),
                updated_at: "2026-01-01T00:00:00Z".to_string(),
            })
            .collect();

        let p1 = serde_json::to_value(build_ask_category_picker_card(&categories, 1))
            .expect("serialize page 1");
        let p2 = serde_json::to_value(build_ask_category_picker_card(&categories, 2))
            .expect("serialize page 2");
        assert!(p1.to_string().contains("Category 25"));
        assert!(!p1.to_string().contains("Category 26"));
        assert!(p2.to_string().contains("Category 26"));
        assert!(p2.to_string().contains("Category 32"));
    }

    #[test]
    fn search_query_cache_preserves_long_queries_with_colons() {
        let raw = "how to: handle: super long search query with colons & spaces beyond 50 chars!";
        let token = register_search_query(raw);
        assert_eq!(resolve_search_query(&token).as_deref(), Some(raw));
    }
}
