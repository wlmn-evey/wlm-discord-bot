mod admin;

pub use admin::xp;

use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, CreateMessage, Member,
    Message, MessageType,
};
use tracing::warn;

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
    if message.author.bot {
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
        .map(ChannelId::from);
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

    let embed = CreateEmbed::new()
        .title("✨ Level Up!")
        .thumbnail(avatar_url)
        .description(format!(
            "Congratulations **{display_name}**! You reached **Level {}** (`{} total XP`).",
            outcome.new_level, outcome.total_xp
        ))
        .color(Color::GOLD);

    let is_dedicated_channel = configured_channel.is_some() && target_channel != message.channel_id;
    let mut msg = CreateMessage::new().embed(embed.clone());
    if is_dedicated_channel {
        msg = msg
            .content(format!("🎉 <@{uid}>"))
            .allowed_mentions(CreateAllowedMentions::new().users([message.author.id]));
    } else {
        msg = msg.allowed_mentions(CreateAllowedMentions::new());
    }

    if let Err(err) = target_channel.send_message(&ctx.http, msg).await {
        warn!(channel_id = target_channel.get(), error = %err, "Could not send level-up announcement to target channel");
        // Fall back to the channel where the member leveled up if the dedicated channel failed.
        if is_dedicated_channel {
            let _ = message
                .channel_id
                .send_message(
                    &ctx.http,
                    CreateMessage::new()
                        .embed(embed)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
        }
    }
}

/// Check your (or another member's) XP, level, server rank, and message count.
#[poise::command(slash_command, guild_only)]
pub async fn rank(
    ctx: BotContext<'_>,
    #[description = "Member whose rank you want to inspect (defaults to yourself)"] member: Option<
        Member,
    >,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    if let Some(ref m) = member
        && m.user.bot
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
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
    let bar = render_progress_bar(into_level, needed, 14);

    let embed = CreateEmbed::new()
        .title(format!("{display_name}'s Rank"))
        .thumbnail(avatar_url)
        .color(Color::from_rgb(99, 102, 241))
        .field("Server Rank", rank_str, true)
        .field("Level", format!("{level}"), true)
        .field("Total XP", format!("{xp} XP"), true)
        .field(
            "Progress to Next Level",
            format!(
                "{bar}\n`{into_level} / {needed} XP` ({remaining} XP to Level {})",
                level + 1
            ),
            false,
        )
        .footer(CreateEmbedFooter::new(format!(
            "Tracked messages: {msg_count} · Earn 15–25 XP per minute while chatting"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// View the server XP leaderboard.
#[poise::command(slash_command, guild_only)]
pub async fn leaderboard(
    ctx: BotContext<'_>,
    #[description = "Leaderboard page number (10 members per page)"]
    #[min = 1]
    #[max = 10000]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let page_num = page.unwrap_or(1).clamp(1, 10_000);
    let per_page = 10i64;
    let offset = page_num.saturating_sub(1).saturating_mul(per_page);

    let total_ranked = db::levels::count_ranked_users(&ctx.data().pool, guild_id.get()).await?;
    let total_pages = ((total_ranked + per_page - 1) / per_page).max(1);
    let entries =
        db::levels::get_xp_leaderboard(&ctx.data().pool, guild_id.get(), per_page, offset).await?;
    let caller_rank =
        db::levels::get_user_rank(&ctx.data().pool, ctx.author().id.get(), guild_id.get()).await?;

    let member_names: std::collections::HashMap<i64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.members
                .iter()
                .map(|(uid, m)| (uid.get() as i64, m.display_name().to_string()))
                .collect()
        })
        .unwrap_or_default();

    let description = if entries.is_empty() {
        if page_num == 1 {
            "No XP has been earned yet—start chatting to climb the leaderboard!".to_string()
        } else {
            format!("No entries found on page {page_num} (total pages: {total_pages}).")
        }
    } else {
        entries
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let rank_pos = offset.saturating_add(i as i64).saturating_add(1);
                let medal = match rank_pos {
                    1 => "🥇",
                    2 => "🥈",
                    3 => "🥉",
                    _ => "",
                };
                let label = member_names
                    .get(&row.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", row.user_id));
                format!(
                    "{medal}**#{rank_pos}** {label} — Level **{}** (`{} XP`)",
                    row.level, row.xp
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let footer_text = match caller_rank {
        Some(r) => format!("Page {page_num} of {total_pages} · Your Rank: #{r}"),
        None => format!("Page {page_num} of {total_pages} · {total_ranked} ranked members"),
    };

    let embed = CreateEmbed::new()
        .title("🏆 Server XP Leaderboard")
        .description(description)
        .color(Color::GOLD)
        .footer(CreateEmbedFooter::new(footer_text));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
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
