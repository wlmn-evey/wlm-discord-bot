mod admin;
mod exclusions;
mod leaderboard;
mod rewards;

pub use admin::xp;
pub use leaderboard::leaderboard;
pub use rewards::format_with_commas;

use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{ChannelId, Color, CreateAllowedMentions, GuildId, Member, Message, MessageType};
use tracing::warn;

use crate::bot::ui::{
    container, divider, section_thumb, send_v2_deferred, text, v2_channel_message,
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

/// Award XP on non-bot regular messages outside `#waiting-room` and excluded channels/categories
/// (60-second per-user cooldown).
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

    let settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    if exclusions::is_channel_xp_excluded(
        &ctx.cache,
        guild_id,
        message.channel_id,
        settings.as_ref(),
    ) {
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

    // Grant milestone role rewards & bonus coins even when level-up chat announcements are off.
    let unlocked_rewards = rewards::grant_level_rewards(
        ctx,
        guild_id,
        message.author.id,
        outcome.old_level,
        outcome.new_level,
        state,
    )
    .await;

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
    let total_xp_str = format_with_commas(outcome.total_xp);
    let build_card = |with_ping: bool| {
        let heading = if with_ping {
            format!("### ✨ Level Up, <@{uid}>!")
        } else {
            "### ✨ Level Up!".to_string()
        };
        let mut children = vec![section_thumb(
            vec![
                heading,
                format!(
                    "Way to go, **{display_name}**! You just hit **Level {}** (`{total_xp_str} XP` total).",
                    outcome.new_level
                ),
            ],
            avatar_url.clone(),
            Some("Member avatar".into()),
        )];
        if !unlocked_rewards.is_empty() {
            children.push(divider());
            children.push(text(unlocked_rewards.join("\n")));
        }
        vec![container(Color::GOLD, children)]
    };

    let primary_mentions = if is_dedicated_channel {
        CreateAllowedMentions::new().users(vec![message.author.id])
    } else {
        CreateAllowedMentions::new()
    };
    let msg = v2_channel_message(build_card(is_dedicated_channel), primary_mentions);

    if let Err(err) = target_channel.send_message(&ctx.http, msg).await {
        warn!(channel_id = target_channel.get(), error = %err, "Could not send level-up announcement to target channel");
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

    let pool = &ctx.data().pool;
    let xp = db::levels::get_user(pool, target_id, guild_id.get())
        .await?
        .map(|p| p.xp)
        .unwrap_or(0);
    let server_rank = db::levels::get_user_rank(pool, target_id, guild_id.get()).await?;
    let total_ranked = db::levels::count_ranked_users(pool, guild_id.get()).await?;
    let next_gap = db::levels::get_xp_gap_to_next_rank(pool, target_id, guild_id.get())
        .await
        .ok()
        .flatten();
    let msg_count = db::activity::get_message_count(pool, target_id)
        .await
        .unwrap_or(0);
    let rewards = db::levels::list_level_role_rewards(pool, guild_id.get())
        .await
        .unwrap_or_default();

    let rank_str = match server_rank {
        Some(r) if total_ranked > 0 => format!("#{r} of {}", format_with_commas(total_ranked)),
        Some(r) => format!("#{r}"),
        None => "Unranked".to_string(),
    };

    let (level, into_level, needed) = db::levels::level_progress(xp);
    let remaining = (needed - into_level).max(0);
    let bar = render_progress_bar(into_level, needed, 16);

    let gap_note = match (server_rank, next_gap) {
        (Some(1), _) => " · 👑 Leading the server!".to_string(),
        (_, Some((ahead_rank, gap))) => {
            format!(
                " · **{} XP** behind **#{ahead_rank}**",
                format_with_commas(gap)
            )
        }
        _ => String::new(),
    };

    let next_reward = rewards.into_iter().find(|r| r.level > level);
    let mut children = vec![
        section_thumb(
            vec![
                format!("## ✨ {display_name}'s Rank"),
                format!(
                    "🏆 **Rank {rank_str}** · **Level {level}** · `{} Total XP`{gap_note}",
                    format_with_commas(xp)
                ),
            ],
            avatar_url,
            Some("Member avatar".into()),
        ),
        divider(),
        text(format!(
            "**Progress to Level {}**\n{bar}\n`{} / {} XP` *({} XP to go)*",
            level + 1,
            format_with_commas(into_level),
            format_with_commas(needed),
            format_with_commas(remaining)
        )),
    ];

    if let Some(nr) = next_reward {
        let bonus = if nr.bonus_coins > 0 {
            format!(" + **{}c**", format_with_commas(nr.bonus_coins))
        } else {
            String::new()
        };
        children.push(text(format!(
            "🎁 **Next Milestone:** Level **{}** unlocks <@&{}>{bonus}",
            nr.level, nr.role_id
        )));
    }

    children.push(divider());
    children.push(text(format!(
        "-# 💬 {} {} · Earn 15–25 XP a minute just by chatting",
        format_with_commas(msg_count),
        if msg_count == 1 {
            "message"
        } else {
            "messages"
        }
    )));

    let card = container(Color::from_rgb(99, 102, 241), children);
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Check your (or someone else's) level, rank, and XP
#[poise::command(slash_command, guild_only)]
pub async fn rank(
    ctx: BotContext<'_>,
    #[description = "Member to check (leave blank for yourself)"] member: Option<Member>,
    #[description = "Only show the card to you? (off by default)"] private: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    show_rank_for_member(ctx, guild_id, member, private.unwrap_or(false)).await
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

    #[test]
    fn formats_numbers_with_commas() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(999), "999");
        assert_eq!(format_with_commas(1000), "1,000");
        assert_eq!(format_with_commas(12450), "12,450");
        assert_eq!(format_with_commas(-1234567), "-1,234,567");
    }
}
