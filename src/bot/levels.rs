use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, CreateMessage, Member,
    Message,
};
use tracing::warn;

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;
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

/// Award XP on non-bot messages in the configured guild (60-second per-user cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }

    let uid = message.author.id.get();
    let now_inst = Instant::now();
    // Fast-path in-memory cooldown check avoids acquiring a SQLite write lock on message bursts.
    if let Some(last) = state.xp_cooldowns.get(&uid)
        && now_inst.duration_since(*last)
            < Duration::from_secs(db::levels::XP_COOLDOWN_SECONDS as u64)
    {
        return;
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

    let target_channel = settings
        .and_then(|s| s.level_up_channel_id)
        .and_then(from_db_id)
        .map(ChannelId::from)
        .unwrap_or(message.channel_id);

    let embed = CreateEmbed::new()
        .title("✨ Level Up!")
        .description(format!(
            "Congratulations **{}**! You reached **Level {}** (`{} total XP`).",
            message.author.display_name(),
            outcome.new_level,
            outcome.total_xp
        ))
        .color(Color::GOLD);

    if let Err(err) = target_channel
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .embed(embed)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(channel_id = target_channel.get(), error = %err, "Could not send level-up announcement");
    }
}

/// Check your (or another member's) XP, level, and server rank.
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

    let (target_id, display_name, avatar_url) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
        None => (
            ctx.author().id.get(),
            ctx.author().display_name().to_string(),
            ctx.author().face(),
        ),
    };

    // Read-only lookup: inspecting a bot or lurker never pollutes the `users` table.
    let xp = db::levels::get_user(&ctx.data().pool, target_id, guild_id.get())
        .await?
        .map(|p| p.xp)
        .unwrap_or(0);
    let server_rank =
        db::levels::get_user_rank(&ctx.data().pool, target_id, guild_id.get()).await?;
    let rank_str = server_rank
        .map(|r| format!("#{r}"))
        .unwrap_or_else(|| "Unranked".to_string());

    let (level, into_level, needed) = db::levels::level_progress(xp);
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
            format!("{bar}\n`{into_level} / {needed} XP`"),
            false,
        );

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

    let entries =
        db::levels::get_xp_leaderboard(&ctx.data().pool, guild_id.get(), per_page, offset).await?;

    let description = if entries.is_empty() {
        if page_num == 1 {
            "No XP has been earned yet—start chatting to climb the leaderboard!".to_string()
        } else {
            format!("No entries found on page {page_num}.")
        }
    } else {
        entries
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let rank_pos = offset.saturating_add(i as i64).saturating_add(1);
                format!(
                    "**#{rank_pos}** <@{}> — Level **{}** (`{} XP`)",
                    row.user_id, row.level, row.xp
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title("🏆 Server XP Leaderboard")
        .description(description)
        .color(Color::GOLD)
        .footer(CreateEmbedFooter::new(format!("Page {page_num}")));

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
