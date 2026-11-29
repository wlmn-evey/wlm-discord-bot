use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member};

use crate::bot::levels::format_with_commas;
use crate::bot::ui::{container, divider, section_thumb, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::ensure_configured_guild;
use super::flavor::player_title;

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
                        "💰 **{} Coins** · 🎒 **{} Bag Items** · 🤠 Duels **{duels_w}W–{duels_l}L**",
                        format_with_commas(coins),
                        format_with_commas(total_items)
                    ),
                ],
                avatar,
                Some("Player avatar".into()),
            ),
            divider(),
            text(format!(
                "**🎯 Offense:** **{}** landed / **{}** thrown (**{accuracy}** accuracy)\n\
                 **🛡️ Defense:** **{}** dodged / **{}** hit (**{dodge_rate}** dodge rate)\n\
                 **🔥 Best Streaks:** **{best_hit}** hit · **{best_dodge}** dodge\n\
                 **🧤 Perfect Catches:** **{catches}** · Fastest reflex PB: **{fastest_str}**",
                format_with_commas(landed),
                format_with_commas(thrown),
                format_with_commas(dodged),
                format_with_commas(times_hit),
            )),
            divider(),
            text(format!("-# 💬 {milestone_str}")),
        ],
    );

    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}
