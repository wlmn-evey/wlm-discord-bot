use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption,
};

use crate::bot::BotError;
use crate::bot::busy::{make_share_button, make_shared_done_button};
use crate::bot::levels::format_with_commas;
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, select_row, text, unicode_emoji,
};
use crate::db;
use crate::db::tomato::TomatoStatField;

pub(super) const BOARD_PER_PAGE: i64 = 10;

pub(super) fn board_meta(field: TomatoStatField) -> (&'static str, &'static str, &'static str) {
    match field {
        TomatoStatField::TomatoesThrown => ("thrown", "🍅 Most Tomatoes Thrown", "thrown"),
        TomatoStatField::TomatoesLanded => ("landed", "🎯 Most Tomatoes Landed", "landed"),
        TomatoStatField::TimesHit => ("hit", "💥 Most Times Hit", "hits"),
        TomatoStatField::TomatoesDodged => ("dodged", "💨 Most Tomatoes Dodged", "dodges"),
        TomatoStatField::Coins => ("coins", "💰 Richest Tomato Coin Holders", "coins"),
        TomatoStatField::PerfectCatches => ("catches", "🧤 Most Perfect Catches", "catches"),
        TomatoStatField::BestHitStreak => ("streaks", "🔥 Longest Hit Streaks", "best streak"),
        TomatoStatField::DuelsWon => ("duels", "🤠 Most Duel Wins", "duel wins"),
        TomatoStatField::FastestReflex => ("reflex", "⚡ Fastest Reflex Catch", "fastest catch"),
        TomatoStatField::BasilGiven => ("basil", "🌿 Most Fresh Basil Shared", "sprigs"),
        TomatoStatField::CapresePlated => ("caprese", "🥗 Most Caprese Plated", "plates"),
    }
}

fn unit_label_for(field: TomatoStatField, value: i64) -> &'static str {
    match (field, value == 1) {
        (TomatoStatField::TimesHit, true) => "hit",
        (TomatoStatField::TomatoesDodged, true) => "dodge",
        (TomatoStatField::Coins, true) => "coin",
        (TomatoStatField::PerfectCatches, true) => "catch",
        (TomatoStatField::DuelsWon, true) => "duel win",
        (TomatoStatField::BasilGiven, true) => "sprig",
        (TomatoStatField::CapresePlated, true) => "plate",
        _ => board_meta(field).2,
    }
}

pub(super) fn board_from_key(key: &str) -> TomatoStatField {
    match key {
        "thrown" => TomatoStatField::TomatoesThrown,
        "landed" => TomatoStatField::TomatoesLanded,
        "hit" => TomatoStatField::TimesHit,
        "dodged" => TomatoStatField::TomatoesDodged,
        "coins" => TomatoStatField::Coins,
        "catches" => TomatoStatField::PerfectCatches,
        "streaks" => TomatoStatField::BestHitStreak,
        "duels" => TomatoStatField::DuelsWon,
        "reflex" => TomatoStatField::FastestReflex,
        "basil" => TomatoStatField::BasilGiven,
        "caprese" => TomatoStatField::CapresePlated,
        _ => TomatoStatField::TomatoesLanded,
    }
}

pub(super) struct TomatoBoardView<'a> {
    pub components: Vec<CreateComponent<'a>>,
    pub current_page: i64,
    pub total_pages: i64,
    pub caller_rank: Option<i64>,
}

pub(super) struct TomatoBoardControls<'a> {
    pub select_id: &'a str,
    pub prev_id: &'a str,
    pub ind_id: &'a str,
    pub next_id: &'a str,
    pub me_id: &'a str,
    pub share_id: &'a str,
    pub shared: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn render_tomato_board<'a>(
    pool: &sqlx::PgPool,
    scope_key: &str,
    privacy_scope_key: &str,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    field: TomatoStatField,
    page: i64,
    controls: Option<TomatoBoardControls<'a>>,
    shared_by: Option<&str>,
    shared_network: Option<&str>,
) -> Result<TomatoBoardView<'a>, BotError> {
    let total =
        db::tomato::count_public_leaderboard_players(pool, scope_key, privacy_scope_key, field)
            .await?;
    let total_pages = ((total + BOARD_PER_PAGE - 1) / BOARD_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * BOARD_PER_PAGE;

    let board = db::tomato::get_public_leaderboard_page(
        pool,
        scope_key,
        privacy_scope_key,
        field,
        BOARD_PER_PAGE,
        offset,
    )
    .await?;
    let caller_rank =
        db::tomato::get_public_user_rank(pool, scope_key, privacy_scope_key, caller_uid, field)
            .await
            .ok()
            .flatten()
            .map(|(r, _)| r);

    let (cur_key, heading, _) = board_meta(field);

    let body = if board.is_empty() {
        if current_page == 1 {
            match field {
                TomatoStatField::BasilGiven => {
                    "The leaderboard is empty! Garnish a friend with `/basil`!".to_string()
                }
                TomatoStatField::CapresePlated => {
                    "The leaderboard is empty! Start a `/caprese` Kitchen Rush or plate a splat combo!"
                        .to_string()
                }
                _ => "The leaderboard is empty! Start throwing tomatoes!".to_string(),
            }
        } else {
            format!("Nothing on page {current_page} (there are {total_pages} pages total).")
        }
    } else {
        let lines = board
            .iter()
            .enumerate()
            .map(|(idx, stats)| {
                let rank_pos = offset + idx as i64 + 1;
                let badge = match rank_pos {
                    1 => "🥇".to_string(),
                    2 => "🥈".to_string(),
                    3 => "🥉".to_string(),
                    n => format!("**#{n}**"),
                };
                let value = field.value_of(stats);
                let val_fmt = if field == TomatoStatField::FastestReflex {
                    format!("`{:.2}s`", value as f64 / 1000.0)
                } else {
                    format!(
                        "**{}** {}",
                        format_with_commas(value),
                        unit_label_for(field, value)
                    )
                };
                let label = member_names
                    .get(&stats.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", stats.user_id));
                let you_tag = if shared_by.is_none() && stats.user_id == caller_uid as i64 {
                    " *(you)*"
                } else {
                    ""
                };
                format!("{badge} {label}{you_tag} · {val_fmt}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 3_200)
    };

    let player_word = if total == 1 { "player" } else { "players" };
    let rank_note = match caller_rank {
        Some(r) if shared_by.is_none() => {
            format!("Your Rank: **#{r}** of {}", format_with_commas(total))
        }
        _ => format!("{} ranked {player_word}", format_with_commas(total)),
    };

    let mut children = vec![
        text(format!("## {heading}\n{rank_note}")),
        divider(),
        text(body),
    ];

    let net_suffix = shared_network
        .map(|n| format!(" · {n}"))
        .unwrap_or_default();
    if let Some(ctrl) = controls {
        let all_fields = [
            TomatoStatField::TomatoesLanded,
            TomatoStatField::TomatoesDodged,
            TomatoStatField::PerfectCatches,
            TomatoStatField::FastestReflex,
            TomatoStatField::DuelsWon,
            TomatoStatField::CapresePlated,
            TomatoStatField::BasilGiven,
            TomatoStatField::BestHitStreak,
            TomatoStatField::Coins,
            TomatoStatField::TomatoesThrown,
            TomatoStatField::TimesHit,
        ];
        let options: Vec<CreateSelectMenuOption<'a>> = all_fields
            .into_iter()
            .map(|f| {
                let (k, title, _) = board_meta(f);
                CreateSelectMenuOption::new(title, k).default_selection(k == cur_key)
            })
            .collect();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.select_id.to_string(),
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Switch leaderboard category..."),
        ));
        let mut btns = Vec::new();
        if total_pages > 1 {
            let caller_page = caller_rank.map(|r| ((r - 1) / BOARD_PER_PAGE) + 1);
            btns.push(
                CreateButton::new(ctrl.prev_id.to_string())
                    .label("◀ Prev")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page <= 1),
            );
            btns.push(
                CreateButton::new(ctrl.ind_id.to_string())
                    .label(format!("Page {current_page} / {total_pages}"))
                    .style(ButtonStyle::Secondary)
                    .disabled(true),
            );
            btns.push(
                CreateButton::new(ctrl.next_id.to_string())
                    .label("Next ▶")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page >= total_pages),
            );
            if let Some(target_p) = caller_page {
                btns.push(
                    CreateButton::new(ctrl.me_id.to_string())
                        .label("My Rank")
                        .emoji(unicode_emoji("🎯"))
                        .style(ButtonStyle::Primary)
                        .disabled(target_p == current_page),
                );
            }
        }
        btns.push(if ctrl.shared {
            make_shared_done_button(ctrl.share_id)
        } else {
            make_share_button(ctrl.share_id, "Share Board")
        });
        children.push(button_row(btns));
        children.push(text(format!(
            "-# Only you can see this menu · Menu expires after 2m.{net_suffix}"
        )));
    } else {
        let footer = match shared_by {
            Some(who) => {
                format!("-# Page {current_page} of {total_pages} · Shared by {who}{net_suffix}")
            }
            None => format!(
                "-# Page {current_page} of {total_pages} · Run `/tomatoleaderboard` to browse again.{net_suffix}"
            ),
        };
        children.push(text(footer));
    }

    Ok(TomatoBoardView {
        components: vec![container(Color::RED, children)],
        current_page,
        total_pages,
        caller_rank,
    })
}
