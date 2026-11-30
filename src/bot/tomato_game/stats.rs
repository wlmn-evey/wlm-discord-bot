use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption,
};

use crate::bot::levels::format_with_commas;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, safe_v2_text,
    select_row, send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::TomatoStatField;
use tracing::warn;

use super::ensure_configured_guild;

const BOARD_PER_PAGE: i64 = 10;

fn board_meta(field: TomatoStatField) -> (&'static str, &'static str, &'static str) {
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

fn board_from_key(key: &str) -> TomatoStatField {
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

/// See the Tomato Game leaderboards
#[poise::command(
    slash_command,
    guild_only,
    subcommands(
        "thrown",
        "landed",
        "hit",
        "dodged",
        "coins",
        "catches",
        "streaks",
        "duels",
        "reflex",
        "basil_board",
        "caprese_board"
    ),
    subcommand_required
)]
pub async fn tomatoleaderboard(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Most tomatoes thrown
#[poise::command(slash_command, guild_only)]
pub async fn thrown(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesThrown, page.unwrap_or(1)).await
}

/// Most tomatoes landed
#[poise::command(slash_command, guild_only)]
pub async fn landed(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesLanded, page.unwrap_or(1)).await
}

/// Most times hit by tomatoes
#[poise::command(slash_command, guild_only)]
pub async fn hit(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TimesHit, page.unwrap_or(1)).await
}

/// Most tomatoes dodged
#[poise::command(slash_command, guild_only)]
pub async fn dodged(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesDodged, page.unwrap_or(1)).await
}

/// Richest Tomato Coin holders
#[poise::command(slash_command, guild_only)]
pub async fn coins(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::Coins, page.unwrap_or(1)).await
}

/// Most Perfect Catches
#[poise::command(slash_command, guild_only)]
pub async fn catches(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::PerfectCatches, page.unwrap_or(1)).await
}

/// Longest hit streaks
#[poise::command(slash_command, guild_only)]
pub async fn streaks(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::BestHitStreak, page.unwrap_or(1)).await
}

/// Most High-Noon duel wins
#[poise::command(slash_command, guild_only)]
pub async fn duels(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::DuelsWon, page.unwrap_or(1)).await
}

/// Fastest Perfect Catch reflex times
#[poise::command(slash_command, guild_only)]
pub async fn reflex(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::FastestReflex, page.unwrap_or(1)).await
}

/// Most Fresh Basil shared with friends
#[poise::command(slash_command, guild_only, rename = "basil")]
pub async fn basil_board(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::BasilGiven, page.unwrap_or(1)).await
}

/// Most Caprese salads plated
#[poise::command(slash_command, guild_only, rename = "caprese")]
pub async fn caprese_board(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::CapresePlated, page.unwrap_or(1)).await
}

struct TomatoBoardView<'a> {
    components: Vec<CreateComponent<'a>>,
    current_page: i64,
    total_pages: i64,
    caller_rank: Option<i64>,
}

async fn render_tomato_board<'a>(
    pool: &sqlx::SqlitePool,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    field: TomatoStatField,
    page: i64,
    controls: Option<(&str, &str, &str, &str, &str)>,
) -> Result<TomatoBoardView<'a>, BotError> {
    let total = db::tomato::count_leaderboard_players(pool, field).await?;
    let total_pages = ((total + BOARD_PER_PAGE - 1) / BOARD_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * BOARD_PER_PAGE;

    let board = db::tomato::get_leaderboard_page(pool, field, BOARD_PER_PAGE, offset).await?;
    let caller_rank = db::tomato::get_user_rank(pool, caller_uid, field)
        .await
        .ok()
        .flatten();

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
                let you_tag = if stats.user_id == caller_uid as i64 {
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
        Some(r) => format!("Your Rank: **#{r}** of {}", format_with_commas(total)),
        None => format!("{} ranked {player_word}", format_with_commas(total)),
    };

    let mut children = vec![
        text(format!("## {heading}\n{rank_note}")),
        divider(),
        text(body),
    ];

    if let Some((select_id, prev_id, ind_id, next_id, me_id)) = controls {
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
                select_id.to_string(),
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Switch leaderboard category..."),
        ));
        if total_pages > 1 {
            let caller_page = caller_rank.map(|r| ((r - 1) / BOARD_PER_PAGE) + 1);
            let mut btns = vec![
                CreateButton::new(prev_id.to_string())
                    .label("◀ Prev")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page <= 1),
                CreateButton::new(ind_id.to_string())
                    .label(format!("Page {current_page} / {total_pages}"))
                    .style(ButtonStyle::Secondary)
                    .disabled(true),
                CreateButton::new(next_id.to_string())
                    .label("Next ▶")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page >= total_pages),
            ];
            if let Some(target_p) = caller_page {
                btns.push(
                    CreateButton::new(me_id.to_string())
                        .label("My Rank")
                        .emoji(unicode_emoji("🎯"))
                        .style(ButtonStyle::Primary)
                        .disabled(target_p == current_page),
                );
            }
            children.push(button_row(btns));
        }
        children.push(text("-# Menu expires after 2m."));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/tomatoleaderboard` to browse again."
        )));
    }

    Ok(TomatoBoardView {
        components: vec![container(Color::RED, children)],
        current_page,
        total_pages,
        caller_rank,
    })
}

async fn send_leaderboard(
    ctx: BotContext<'_>,
    initial_field: TomatoStatField,
    page: i64,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer().await?;

    let member_names: HashMap<i64, String> = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).map(|g| {
                g.members
                    .iter()
                    .map(|m| (m.user.id.get() as i64, m.display_name().to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();

    let inv_id = ctx.id();
    let select_id = format!("tlb_cat_{inv_id}");
    let prev_id = format!("tlb_prev_{inv_id}");
    let ind_id = format!("tlb_ind_{inv_id}");
    let next_id = format!("tlb_next_{inv_id}");
    let me_id = format!("tlb_me_{inv_id}");

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let mut field = initial_field;
    let initial = render_tomato_board(
        &state.pool,
        caller_id.get(),
        &member_names,
        field,
        page.clamp(1, 100),
        Some((&select_id, &prev_id, &ind_id, &next_id, &me_id)),
    )
    .await?;

    let mut current_page = initial.current_page;
    let mut total_pages = initial.total_pages;
    let mut caller_rank = initial.caller_rank;
    send_v2_deferred(ctx, initial.components, CreateAllowedMentions::new()).await?;

    let ids = [
        select_id.clone(),
        prev_id.clone(),
        next_id.clone(),
        me_id.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Run `/tomatoleaderboard` to browse your own copy!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == select_id {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
            {
                field = board_from_key(val);
                current_page = 1;
            }
        } else if cid == prev_id {
            current_page = (current_page - 1).max(1);
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
        } else if cid == me_id
            && let Some(r) = caller_rank
        {
            current_page = (((r - 1) / BOARD_PER_PAGE) + 1).clamp(1, total_pages);
        }

        match render_tomato_board(
            &state.pool,
            caller_id.get(),
            &member_names,
            field,
            current_page,
            Some((&select_id, &prev_id, &ind_id, &next_id, &me_id)),
        )
        .await
        {
            Ok(board) => {
                current_page = board.current_page;
                total_pages = board.total_pages;
                caller_rank = board.caller_rank;
                let _ = update_v2_component(
                    ctx.http(),
                    &comp,
                    board.components,
                    CreateAllowedMentions::new(),
                )
                .await;
            }
            Err(err) => {
                warn!(error = %err, "Failed to render tomato leaderboard page");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't load the leaderboard right now. Try again in a moment!",
                );
            }
        }
    }

    if let Ok(final_board) = render_tomato_board(
        &state.pool,
        caller_id.get(),
        &member_names,
        field,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_board.components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
