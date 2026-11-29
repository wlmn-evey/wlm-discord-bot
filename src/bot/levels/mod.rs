mod admin;

pub use admin::xp;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateComponent,
    GuildId, Member, Message, MessageType,
};
use tracing::warn;

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, pagination_row, safe_v2_text,
    section_thumb, send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
    v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::state::AppState;

fn roll_xp() -> i64 {
    let mut rng = rand::rng();
    rng.random_range(15..=25)
}

/// Render an ASCII/Unicode progress bar for embeds (e.g. `██████░░░░ 60%`).
pub fn render_progress_bar(current: i64, total: i64, width: usize) -> String {
    let safe_total = total.max(1) as f64;
    let ratio = (current.clamp(0, total.max(1)) as f64 / safe_total).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    let pct = (ratio * 100.0).round() as u32;
    format!("`{}{}` {pct}%", "█".repeat(filled), "░".repeat(empty))
}

/// Award XP on non-bot regular messages outside `#waiting-room` (60-second per-user cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    if message.author.bot() {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }
    if state.config.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    let uid = message.author.id.get();
    let now_inst = Instant::now();
    let cooldown_dur = Duration::from_secs(db::levels::XP_COOLDOWN_SECONDS as u64);

    if let Some(last) = state.xp_cooldowns.get(&uid)
        && now_inst.duration_since(*last) < cooldown_dur
    {
        return;
    }

    // Periodically evict stale cooldown entries to bound memory over long uptimes.
    if state.xp_cooldowns.len() > 1000 {
        state
            .xp_cooldowns
            .retain(|_, ts| now_inst.duration_since(*ts) < cooldown_dur);
    }

    let xp_gain = roll_xp();
    let outcome =
        match db::levels::award_message_xp(&state.pool, uid, guild_id.get(), xp_gain, Utc::now())
            .await
        {
            Ok(o) => o,
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to award message XP");
                return;
            }
        };

    state.xp_cooldowns.insert(uid, now_inst);

    if !outcome.leveled_up() {
        return;
    }

    let settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();

    let announce_enabled = settings
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);
    if !announce_enabled {
        return;
    }

    let configured_channel = settings
        .as_ref()
        .and_then(|s| s.resolve_opt_u64(s.level_up_channel_id, "level_up_channel_id", None))
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()).widen());
    let target_channel = configured_channel.unwrap_or(message.channel_id);

    // Prefer guild nickname (which includes pronouns) & server avatar.
    let (display_name, avatar_url) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&message.author.id)
                .map(|m| (m.display_name().to_string(), m.face()))
        })
        .unwrap_or_else(|| {
            (
                message.author.display_name().to_string(),
                message.author.face(),
            )
        });

    let is_dedicated_channel = configured_channel.is_some() && target_channel != message.channel_id;
    let build_card = |with_ping: bool| {
        let heading = if with_ping {
            format!("### ✨ Level Up, <@{uid}>!")
        } else {
            "### ✨ Level Up!".to_string()
        };
        vec![container(
            Color::GOLD,
            vec![section_thumb(
                vec![
                    heading,
                    format!(
                        "Way to go, **{display_name}**! You just hit **Level {}** (`{} XP` total).",
                        outcome.new_level, outcome.total_xp
                    ),
                ],
                avatar_url.clone(),
                Some("Member avatar".into()),
            )],
        )]
    };

    let primary_mentions = if is_dedicated_channel {
        CreateAllowedMentions::new().users(vec![message.author.id])
    } else {
        CreateAllowedMentions::new()
    };
    let msg = v2_channel_message(build_card(is_dedicated_channel), primary_mentions);

    if let Err(err) = target_channel.send_message(&ctx.http, msg).await {
        warn!(channel_id = target_channel.get(), error = %err, "Could not send level-up announcement to target channel");
        // Fall back to the channel where the member leveled up if the dedicated channel failed.
        if is_dedicated_channel {
            let _ = message
                .channel_id
                .send_message(
                    &ctx.http,
                    v2_channel_message(build_card(false), CreateAllowedMentions::new()),
                )
                .await;
        }
    }
}

/// Shared rank card renderer used by `/rank` and the `✨ Check Rank` user context menu.
pub(crate) async fn show_rank_for_member(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    member: Option<Member>,
    ephemeral: bool,
) -> Result<(), BotError> {
    if let Some(ref m) = member
        && m.user.bot()
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if ephemeral {
        ctx.defer_ephemeral().await?;
    } else {
        ctx.defer().await?;
    }

    let (target_id, display_name, avatar_url) = match &member {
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

    let xp = db::levels::get_user(&ctx.data().pool, target_id, guild_id.get())
        .await?
        .map(|p| p.xp)
        .unwrap_or(0);
    let server_rank =
        db::levels::get_user_rank(&ctx.data().pool, target_id, guild_id.get()).await?;
    let total_ranked = db::levels::count_ranked_users(&ctx.data().pool, guild_id.get()).await?;
    let msg_count = db::activity::get_message_count(&ctx.data().pool, target_id)
        .await
        .unwrap_or(0);

    let rank_str = match server_rank {
        Some(r) if total_ranked > 0 => format!("#{r} of {total_ranked}"),
        Some(r) => format!("#{r}"),
        None => "Unranked".to_string(),
    };

    let (level, into_level, needed) = db::levels::level_progress(xp);
    let remaining = (needed - into_level).max(0);
    let bar = render_progress_bar(into_level, needed, 16);

    let card = container(
        Color::from_rgb(99, 102, 241),
        vec![
            section_thumb(
                vec![
                    format!("## ✨ {display_name}'s Rank"),
                    format!("🏆 **Rank {rank_str}** · **Level {level}** · `{xp} Total XP`"),
                ],
                avatar_url,
                Some("Member avatar".into()),
            ),
            divider(),
            text(format!(
                "**Progress to Level {}**\n{bar}\n`{into_level} / {needed} XP` *({remaining} XP to go)*",
                level + 1
            )),
            divider(),
            text(format!(
                "-# 💬 {msg_count} {} · Earn 15–25 XP a minute just by chatting",
                if msg_count == 1 {
                    "message"
                } else {
                    "messages"
                }
            )),
        ],
    );

    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Check your (or someone else's) level, rank, and XP
#[poise::command(slash_command, guild_only)]
pub async fn rank(
    ctx: BotContext<'_>,
    #[description = "Member to check (leave blank for yourself)"] member: Option<Member>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    show_rank_for_member(ctx, guild_id, member, false).await
}

async fn render_xp_leaderboard<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    page: i64,
    controls: Option<(&str, &str, &str)>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64), BotError> {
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
                format!("{medal}{label} · Level **{}** (`{} XP`)", row.level, row.xp)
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
        Some(r) => format!("Your Rank: **#{r}** of {total_ranked}"),
        None => format!("{total_ranked} ranked {member_word}"),
    };

    let mut children = vec![
        text(format!("## 🏆 Server XP Leaderboard\n{subtitle}")),
        divider(),
        text(body),
    ];

    if let Some((prev_id, ind_id, next_id)) = controls
        && total_pages > 1
    {
        children.push(divider());
        children.push(pagination_row(
            prev_id,
            ind_id,
            next_id,
            current_page,
            total_pages,
        ));
    } else {
        children.push(text(format!("-# Page {current_page} of {total_pages}")));
    }

    Ok((
        vec![container(Color::GOLD, children)],
        current_page,
        total_pages,
    ))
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

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let (components, mut current_page, mut total_pages) = render_xp_leaderboard(
        &state.pool,
        guild_id,
        caller_id.get(),
        &member_names,
        page.unwrap_or(1).clamp(1, 10_000),
        Some((&prev_id, &ind_id, &next_id)),
    )
    .await?;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;
    if total_pages <= 1 {
        return Ok(());
    }

    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == p_f || cid == n_f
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
        if comp.data.custom_id.as_str() == prev_id {
            current_page = (current_page - 1).max(1);
        } else {
            current_page = (current_page + 1).min(total_pages);
        }
        match render_xp_leaderboard(
            &state.pool,
            guild_id,
            caller_id.get(),
            &member_names,
            current_page,
            Some((&prev_id, &ind_id, &next_id)),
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
                warn!(error = %err, "Failed to render XP leaderboard page");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't load that page right now. Try again in a moment!",
                );
            }
        }
    }

    if let Ok((final_card, _, _)) = render_xp_leaderboard(
        &state.pool,
        guild_id,
        caller_id.get(),
        &member_names,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_progress_bar_cleanly() {
        assert_eq!(render_progress_bar(0, 100, 10), "`░░░░░░░░░░` 0%");
        assert_eq!(render_progress_bar(50, 100, 10), "`█████░░░░░` 50%");
        assert_eq!(render_progress_bar(100, 100, 10), "`██████████` 100%");
    }
}
