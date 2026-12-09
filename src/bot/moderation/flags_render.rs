use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateComponent, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, GuildId,
};

use crate::bot::BotError;
use crate::bot::ui::{container, divider, pagination_row, safe_v2_text, select_row, text};
use crate::db;
use crate::db::warnings::{WarningFilter, WarningRow};
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

pub(super) const FLAGS_PER_PAGE: i64 = 10;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagStatusFilter {
    #[name = "Active Only"]
    Active,
    #[name = "Resolved Only"]
    Resolved,
    #[name = "All"]
    All,
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagScopeFilter {
    #[name = "All (Flags & Warnings)"]
    All,
    #[name = "Channel Flags Only"]
    Channel,
    #[name = "Member Warnings Only"]
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FlagsViewFilter {
    pub active_only: Option<bool>,
    pub severity: Option<&'static str>,
    pub scope: Option<&'static str>,
}

impl FlagsViewFilter {
    pub fn key(self) -> &'static str {
        match (self.active_only, self.severity) {
            (Some(true), Some("red")) => "active_red",
            (Some(true), Some("yellow")) => "active_yellow",
            (Some(true), _) => "active_all",
            (Some(false), _) => "resolved_all",
            (None, Some("red")) => "all_red",
            (None, Some("yellow")) => "all_yellow",
            (None, _) => "all_all",
        }
    }

    pub fn apply_status_key(&mut self, key: &str) {
        let (a, s) = match key {
            "active_red" => (Some(true), Some("red")),
            "active_yellow" => (Some(true), Some("yellow")),
            "resolved_all" => (Some(false), None),
            "all_red" => (None, Some("red")),
            "all_yellow" => (None, Some("yellow")),
            "all_all" => (None, None),
            _ => (Some(true), None),
        };
        self.active_only = a;
        self.severity = s;
    }

    pub fn accent(self) -> Color {
        match (self.active_only, self.severity) {
            (Some(false), _) => Color::DARK_GREEN,
            (_, Some("yellow")) => Color::from_rgb(250, 204, 21),
            (Some(true), _) => Color::RED,
            _ => Color::from_rgb(59, 130, 246),
        }
    }

    pub fn glyph(self) -> &'static str {
        match (self.active_only, self.severity) {
            (Some(false), _) => "✅",
            (Some(true), Some("red")) => "🚨",
            (_, Some("yellow")) => "⚠️",
            (Some(true), _) => "🚩",
            _ => "📋",
        }
    }

    pub fn heading(self) -> &'static str {
        match self.key() {
            "active_red" => "Active Red Flags",
            "active_yellow" => "Active Yellow Flags",
            "resolved_all" => "Resolved Flags & Warnings",
            "all_red" => "All Red Flags & Warnings",
            "all_yellow" => "All Yellow Flags & Warnings",
            "all_all" => "All Flags & Warnings",
            _ => "Active Flags & Warnings",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FlagsQueryContext {
    pub user_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub search: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct FlagsControls<'a> {
    pub filter_id: &'a str,
    pub resolve_id: &'a str,
    pub reopen_id: &'a str,
    pub prev_id: &'a str,
    pub ind_id: &'a str,
    pub next_id: &'a str,
}

pub(super) async fn render_flags_card<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    filter: FlagsViewFilter,
    query: &FlagsQueryContext,
    page: i64,
    controls: Option<FlagsControls<'_>>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64, Vec<WarningRow>), BotError> {
    let (_, total) = db::warnings::list_warnings_filtered(
        pool,
        guild_id.get(),
        &WarningFilter {
            active_only: filter.active_only,
            severity: filter.severity,
            scope: filter.scope,
            user_id: query.user_id,
            channel_id: query.channel_id,
            search: query.search.as_deref(),
            limit: 1,
            offset: 0,
        },
    )
    .await?;
    let total_pages = ((total + FLAGS_PER_PAGE - 1) / FLAGS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * FLAGS_PER_PAGE;

    let (rows, _) = db::warnings::list_warnings_filtered(
        pool,
        guild_id.get(),
        &WarningFilter {
            active_only: filter.active_only,
            severity: filter.severity,
            scope: filter.scope,
            user_id: query.user_id,
            channel_id: query.channel_id,
            search: query.search.as_deref(),
            limit: FLAGS_PER_PAGE,
            offset,
        },
    )
    .await?;

    let body = if rows.is_empty() {
        "✅ No matching flags or warnings found!".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let scope = match (w.user_id, w.channel_id) {
                    (Some(uid), Some(cid)) => format!("User <@{uid}> in <#{cid}>"),
                    (Some(uid), None) => format!("User <@{uid}>"),
                    (None, Some(cid)) => format!("Channel <#{cid}>"),
                    _ => "Server".to_string(),
                };
                let badge = if w.warning_type.eq_ignore_ascii_case("red") {
                    "🚨"
                } else {
                    "🟨"
                };
                let state_tag = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                let resolution_line = if !w.is_active {
                    match (w.resolved_by, w.resolution_note.as_deref()) {
                        (Some(rb), Some(note)) => {
                            format!("\n  ↳ Resolved by <@{rb}>: _{}_", truncate_chars(note, 100))
                        }
                        (Some(rb), None) => format!("\n  ↳ Resolved by <@{rb}>"),
                        (None, Some(note)) => {
                            format!("\n  ↳ Resolution: _{}_", truncate_chars(note, 100))
                        }
                        (None, None) => String::new(),
                    }
                } else {
                    String::new()
                };
                format!(
                    "{badge} **#{}** `[{state_tag}]` {scope} · by <@{}> ({ts})\n↳ {}{resolution_line}",
                    w.id,
                    w.moderator_id,
                    truncate_chars(&w.reason, 120),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_100)
    };

    let mut chips = Vec::new();
    if let Some(sev) = filter.severity {
        chips.push(format!("Severity: {}", sev.to_uppercase()));
    }
    if let Some(sc) = filter.scope {
        chips.push(if sc == "user" {
            "Member warnings only".to_string()
        } else {
            "Channel flags only".to_string()
        });
    }
    if let Some(uid) = query.user_id {
        chips.push(format!("Member: <@{uid}>"));
    }
    if let Some(cid) = query.channel_id {
        chips.push(format!("Channel: <#{cid}>"));
    }
    if let Some(ref q) = query.search {
        chips.push(format!("Search: \"{}\"", truncate_chars(q, 32)));
    }
    let header_line = if chips.is_empty() {
        format!(
            "## {} {} ({total} matching)",
            filter.glyph(),
            filter.heading()
        )
    } else {
        format!(
            "## {} {} ({total} matching)\n{}",
            filter.glyph(),
            filter.heading(),
            chips.join(" · ")
        )
    };

    let mut children = vec![text(header_line), divider(), text(body)];

    if let Some(ctrl) = controls {
        let cur_key = filter.key();
        let options = vec![
            CreateSelectMenuOption::new("🚩 Active Flags & Warnings", "active_all")
                .default_selection(cur_key == "active_all"),
            CreateSelectMenuOption::new("🚨 Active Red Only", "active_red")
                .default_selection(cur_key == "active_red"),
            CreateSelectMenuOption::new("🟨 Active Yellow Only", "active_yellow")
                .default_selection(cur_key == "active_yellow"),
            CreateSelectMenuOption::new("✅ Resolved Only", "resolved_all")
                .default_selection(cur_key == "resolved_all"),
            CreateSelectMenuOption::new("📋 All Flags & Warnings", "all_all")
                .default_selection(cur_key == "all_all"),
            CreateSelectMenuOption::new("🚨 All Red Only", "all_red")
                .default_selection(cur_key == "all_red"),
            CreateSelectMenuOption::new("🟨 All Yellow Only", "all_yellow")
                .default_selection(cur_key == "all_yellow"),
        ];
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.filter_id.to_string(),
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Filter flags & warnings..."),
        ));

        let active_opts: Vec<CreateSelectMenuOption<'a>> = rows
            .iter()
            .filter(|w| w.is_active)
            .take(10)
            .map(|w| {
                let kind = if w.user_id.is_some() { "Warn" } else { "Flag" };
                let sev = w.warning_type.to_uppercase();
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} [{kind} · {sev}] {}", w.id, w.reason), 95),
                    w.id.to_string(),
                )
                .description("Open resolution form")
            })
            .collect();
        if !active_opts.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    ctrl.resolve_id.to_string(),
                    CreateSelectMenuKind::String {
                        options: active_opts.into(),
                    },
                )
                .placeholder("Resolve an active flag or warning..."),
            ));
        }

        let resolved_opts: Vec<CreateSelectMenuOption<'a>> = rows
            .iter()
            .filter(|w| !w.is_active)
            .take(10)
            .map(|w| {
                let kind = if w.user_id.is_some() { "Warn" } else { "Flag" };
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} [{kind}] {}", w.id, w.reason), 95),
                    w.id.to_string(),
                )
                .description("Reopen this resolved item")
            })
            .collect();
        if !resolved_opts.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    ctrl.reopen_id.to_string(),
                    CreateSelectMenuKind::String {
                        options: resolved_opts.into(),
                    },
                )
                .placeholder("Reopen a resolved flag or warning..."),
            ));
        }

        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(
            "-# Resolve or reopen items right here · Use `/delwarn` to remove mistakes · Expires after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/flags` again for live filters."
        )));
    }

    Ok((
        vec![container(filter.accent(), children)],
        current_page,
        total_pages,
        rows,
    ))
}
