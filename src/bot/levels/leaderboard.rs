use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, GuildId,
};
use tracing::warn;

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, safe_v2_text,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::rewards::format_with_commas;

struct XpBoardState<'a> {
    components: Vec<CreateComponent<'a>>,
    current_page: i64,
    total_pages: i64,
    caller_rank: Option<i64>,
}

async fn render_xp_leaderboard<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    page: i64,
    controls: Option<(&str, &str, &str, &str)>,
) -> Result<XpBoardState<'a>, BotError> {
    let per_page = 10i64;
    let total_ranked = db::levels::count_ranked_users(pool, guild_id.get()).await?;
    let total_pages = ((total_ranked + per_page - 1) / per_page).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = current_page.saturating_sub(1).saturating_mul(per_page);

    let entries = db::levels::get_xp_leaderboard(pool, guild_id.get(), per_page, offset).await?;
    let caller_rank = db::levels::get_user_rank(pool, caller_uid, guild_id.get()).await?;

    let body = if entries.is_empty() {
        if current_page == 1 {
            "Nobody's on the board yet. Start chatting to grab the #1 spot!".to_string()
        } else {
            format!("Nothing on page {current_page} (there are {total_pages} pages total).")
        }
    } else {
        let joined = entries
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let rank_pos = offset.saturating_add(i as i64).saturating_add(1);
                let medal = match rank_pos {
                    1 => "🥇 ".to_string(),
                    2 => "🥈 ".to_string(),
                    3 => "🥉 ".to_string(),
                    _ => format!("**#{rank_pos}** "),
                };
                let label = member_names
                    .get(&row.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", row.user_id));
                let you_tag = if row.user_id == caller_uid as i64 {
                    " *(you)*"
                } else {
                    ""
                };
                format!(
                    "{medal}{label}{you_tag} · Level **{}** (`{} XP`)",
                    row.level,
                    format_with_commas(row.xp)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_300)
    };

    let member_word = if total_ranked == 1 {
        "member"
    } else {
        "members"
    };
    let subtitle = match caller_rank {
        Some(r) => format!(
            "Your Rank: **#{r}** of {}",
            format_with_commas(total_ranked)
        ),
        None => format!("{} ranked {member_word}", format_with_commas(total_ranked)),
    };

    let mut children = vec![
        text(format!("## 🏆 Server XP Leaderboard\n{subtitle}")),
        divider(),
        text(body),
    ];

    if let Some((prev_id, ind_id, next_id, my_rank_id)) = controls
        && total_pages > 1
    {
        let caller_page = caller_rank.map(|r| ((r - 1) / per_page) + 1);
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
                CreateButton::new(my_rank_id.to_string())
                    .label("My Rank")
                    .emoji(unicode_emoji("🎯"))
                    .style(ButtonStyle::Primary)
                    .disabled(target_p == current_page),
            );
        }
        children.push(divider());
        children.push(button_row(btns));
    } else {
        children.push(text(format!("-# Page {current_page} of {total_pages}")));
    }

    Ok(XpBoardState {
        components: vec![container(Color::GOLD, children)],
        current_page,
        total_pages,
        caller_rank,
    })
}

/// See the server XP leaderboard
#[poise::command(slash_command, guild_only)]
pub async fn leaderboard(
    ctx: BotContext<'_>,
    #[description = "Page to start on (10 members per page)"]
    #[min = 1]
    #[max = 10000]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer().await?;

    let member_names: HashMap<i64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.members
                .iter()
                .map(|m| (m.user.id.get() as i64, m.display_name().to_string()))
                .collect()
        })
        .unwrap_or_default();

    let inv_id = ctx.id();
    let prev_id = format!("xplb_prev_{inv_id}");
    let ind_id = format!("xplb_ind_{inv_id}");
    let next_id = format!("xplb_next_{inv_id}");
    let my_rank_id = format!("xplb_me_{inv_id}");

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let initial = render_xp_leaderboard(
        &state.pool,
        guild_id,
        caller_id.get(),
        &member_names,
        page.unwrap_or(1).clamp(1, 10_000),
        Some((&prev_id, &ind_id, &next_id, &my_rank_id)),
    )
    .await?;

    let mut current_page = initial.current_page;
    let mut total_pages = initial.total_pages;
    let mut caller_rank = initial.caller_rank;
    send_v2_deferred(ctx, initial.components, CreateAllowedMentions::new()).await?;
    if total_pages <= 1 {
        return Ok(());
    }

    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let m_f = my_rank_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == p_f || cid == n_f || cid == m_f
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
                "Run `/leaderboard` to browse your own copy!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == prev_id {
            current_page = (current_page - 1).max(1);
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
        } else if cid == my_rank_id
            && let Some(r) = caller_rank
        {
            current_page = (((r - 1) / 10) + 1).clamp(1, total_pages);
        }
        match render_xp_leaderboard(
            &state.pool,
            guild_id,
            caller_id.get(),
            &member_names,
            current_page,
            Some((&prev_id, &ind_id, &next_id, &my_rank_id)),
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
                warn!(error = %err, "Failed to render XP leaderboard page");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't load that page right now. Try again in a moment!",
                );
            }
        }
    }

    if let Ok(final_board) = render_xp_leaderboard(
        &state.pool,
        guild_id,
        caller_id.get(),
        &member_names,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_board.components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
