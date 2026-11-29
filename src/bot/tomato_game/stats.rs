use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateComponent, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, Member,
};

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, pagination_row, safe_v2_text,
    section_thumb, select_row, send_v2_deferred, spawn_ephemeral_click_notice, text,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::TomatoStatField;
use tracing::warn;

use super::ensure_configured_guild;
use super::flavor::player_title;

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
        _ => TomatoStatField::TomatoesLanded,
    }
}

/// See the Tomato Game leaderboards
#[poise::command(
    slash_command,
    guild_only,
    subcommands("thrown", "landed", "hit", "dodged", "coins", "catches", "streaks"),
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

async fn render_tomato_board<'a>(
    pool: &sqlx::SqlitePool,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    field: TomatoStatField,
    page: i64,
    controls: Option<(&str, &str, &str, &str)>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64), BotError> {
    let total = db::tomato::count_leaderboard_players(pool, field).await?;
    let total_pages = ((total + BOARD_PER_PAGE - 1) / BOARD_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * BOARD_PER_PAGE;

    let board = db::tomato::get_leaderboard_page(pool, field, BOARD_PER_PAGE, offset).await?;
    let caller_rank = db::tomato::get_user_rank(pool, caller_uid, field)
        .await
        .ok()
        .flatten();

    let (cur_key, heading, unit_label) = board_meta(field);

    let body = if board.is_empty() {
        if current_page == 1 {
            "The leaderboard is empty! Start throwing tomatoes!".to_string()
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
                let label = member_names
                    .get(&stats.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", stats.user_id));
                format!("{badge} {label} · **{value}** {unit_label}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 3_200)
    };

    let player_word = if total == 1 { "player" } else { "players" };
    let rank_note = match caller_rank {
        Some(r) => format!("Your Rank: **#{r}** of {total}"),
        None => format!("{total} ranked {player_word}"),
    };

    let mut children = vec![
        text(format!("## {heading}\n{rank_note}")),
        divider(),
        text(body),
    ];

    if let Some((select_id, prev_id, ind_id, next_id)) = controls {
        let all_fields = [
            TomatoStatField::TomatoesLanded,
            TomatoStatField::TomatoesDodged,
            TomatoStatField::PerfectCatches,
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
            children.push(pagination_row(
                prev_id,
                ind_id,
                next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text("-# Menu expires after 2m."));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/tomatoleaderboard` to browse again."
        )));
    }

    Ok((
        vec![container(Color::RED, children)],
        current_page,
        total_pages,
    ))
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

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let mut field = initial_field;
    let (components, mut current_page, mut total_pages) = render_tomato_board(
        &state.pool,
        caller_id.get(),
        &member_names,
        field,
        page.clamp(1, 100),
        Some((&select_id, &prev_id, &ind_id, &next_id)),
    )
    .await?;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let s_f = select_id.clone();
    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == s_f || cid == p_f || cid == n_f
        })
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
        }

        match render_tomato_board(
            &state.pool,
            caller_id.get(),
            &member_names,
            field,
            current_page,
            Some((&select_id, &prev_id, &ind_id, &next_id)),
        )
        .await
        {
            Ok((updated, p, tp)) => {
                current_page = p;
                total_pages = tp;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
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

    if let Ok((final_card, _, _)) = render_tomato_board(
        &state.pool,
        caller_id.get(),
        &member_names,
        field,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

/// Check your (or someone else's) Tomato Game stats, title, and streaks
#[poise::command(slash_command, guild_only)]
pub async fn tomatostats(
    ctx: BotContext<'_>,
    #[description = "Member to check (leave blank for yourself)"] member: Option<Member>,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    if let Some(ref m) = member
        && m.user.bot()
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't play the Tomato Game!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    ctx.defer().await?;

    let (uid, display_name, avatar) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
        None => match ctx.author_member().await {
            Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
            None => (
                ctx.author().id.get(),
                ctx.author().display_name().to_string(),
                ctx.author().face(),
            ),
        },
    };

    let stats_opt = db::tomato::get_stats(&ctx.data().pool, uid).await?;
    let inv = db::tomato::get_inventory(&ctx.data().pool, uid).await?;
    let total_items: i64 = inv.iter().map(|i| i.quantity).sum();

    let (
        title_badge,
        daily_line,
        coins,
        thrown,
        landed,
        dodged,
        times_hit,
        best_hit,
        best_dodge,
        catches,
        fastest_ms,
        duels_w,
        duels_l,
        msg_count,
        next_ms,
    ) = match stats_opt {
        Some(ref s) => (
            player_title(s),
            format!(
                "🔥 Daily Streak: **Day {}** (Best: {}){}",
                s.effective_daily_streak(chrono::Utc::now()),
                s.best_daily_streak,
                if s.opted_out {
                    " · 🛡️ *Opted Out*"
                } else {
                    ""
                }
            ),
            s.coins,
            s.tomatoes_thrown,
            s.tomatoes_landed,
            s.tomatoes_dodged,
            s.times_hit,
            s.best_hit_streak,
            s.best_dodge_streak,
            s.perfect_catches,
            s.fastest_dodge_ms,
            s.duels_won,
            s.duels_lost,
            s.message_count,
            s.next_milestone,
        ),
        None => (
            "🌱 Freshly Picked",
            "🔥 Daily Streak: **Day 0** (run `/daily` to start!)".to_string(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            None,
            0,
            0,
            0,
            None,
        ),
    };

    let accuracy = if thrown > 0 {
        format!("{:.1}%", (landed as f64 / thrown as f64) * 100.0)
    } else {
        "—".to_string()
    };
    let incoming = dodged + times_hit;
    let dodge_rate = if incoming > 0 {
        format!("{:.1}%", (dodged as f64 / incoming as f64) * 100.0)
    } else {
        "—".to_string()
    };
    let fastest_str = fastest_ms
        .map(|ms| format!("{:.2}s", ms as f64 / 1000.0))
        .unwrap_or_else(|| "—".to_string());

    let is_self = uid == ctx.author().id.get();
    let milestone_str = match next_ms {
        Some(target) if target > msg_count => {
            let left = target - msg_count;
            let msg_word = if left == 1 { "message" } else { "messages" };
            let owner_word = if is_self { "your" } else { "their" };
            format!("{left} chat {msg_word} until {owner_word} next bonus drop")
        }
        _ => "Chat with 5+ words to earn random coin and lootbox drops!".to_string(),
    };

    let card = container(
        Color::RED,
        vec![
            section_thumb(
                vec![
                    format!("## 🍅 {display_name}'s Tomato Stats"),
                    format!("**{title_badge}**\n{daily_line}"),
                    format!(
                        "💰 **{coins} Coins** · 🎒 **{total_items} Bag Items** · 🤠 Duels **{duels_w}W–{duels_l}L**"
                    ),
                ],
                avatar,
                Some("Player avatar".into()),
            ),
            divider(),
            text(format!(
                "**🎯 Offense:** **{landed}** landed / **{thrown}** thrown (**{accuracy}** accuracy)\n\
                 **🛡️ Defense:** **{dodged}** dodged / **{times_hit}** hit (**{dodge_rate}** dodge rate)\n\
                 **🔥 Best Streaks:** **{best_hit}** hit · **{best_dodge}** dodge\n\
                 **🧤 Perfect Catches:** **{catches}** · Fastest reflex PB: **{fastest_str}**"
            )),
            divider(),
            text(format!("-# 💬 {milestone_str}")),
        ],
    );

    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}
