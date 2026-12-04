use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member};

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::levels::format_with_commas;
use crate::bot::ui::{button_row, container, divider, section_thumb, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::BASIL_BUFF_MAX_CHARGES;

use super::ensure_configured_guild;
use super::flavor::player_title;

/// Check your (or someone else's) Tomato Game stats, title, and streaks
#[poise::command(slash_command, guild_only)]
pub async fn tomatostats(
    ctx: BotContext<'_>,
    #[description = "Member to check (leave blank for yourself)"] member: Option<Member>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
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
    ctx.defer_ephemeral().await?;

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

    let is_self = uid == ctx.author().id.get();
    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let privacy_restricted = state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await;
    if !is_self && privacy_restricted {
        let card = container(
            Color::RED,
            vec![text(format!(
                "## 🍅 {display_name}'s Tomato Stats\nTomato Game stats aren't available for this member."
            ))],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let stats_opt = db::tomato::get_stats(&state.pool, scope_key, uid).await?;
    let is_opted_out = privacy_restricted || stats_opt.as_ref().is_some_and(|s| s.opted_out);
    if !is_self && is_opted_out {
        let card = container(
            Color::RED,
            vec![text(format!(
                "## 🍅 {display_name}'s Tomato Stats\nTomato Game stats aren't available for this member."
            ))],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let inv = db::tomato::get_inventory(&state.pool, scope_key, uid).await?;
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
        basil_given,
        basil_received,
        basil_buff,
        caprese_plated,
        msg_count,
        next_ms,
    ) = match stats_opt {
        Some(ref s) => {
            let mode_badge = if is_opted_out {
                " · 🛡️ *Opted Out*"
            } else if s.basil_only {
                " · 🌿 *Basil-Only Cozy Mode*"
            } else {
                ""
            };
            (
                player_title(s),
                format!(
                    "🔥 Daily Streak: **Day {}** (Best: {}){mode_badge}",
                    s.effective_daily_streak(chrono::Utc::now()),
                    s.best_daily_streak,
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
                s.basil_given,
                s.basil_received,
                s.basil_buff_charges,
                s.caprese_plated,
                s.message_count,
                s.next_milestone,
            )
        }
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
            0,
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

    let is_basil_only = stats_opt.as_ref().is_some_and(|s| s.basil_only);
    let now = chrono::Utc::now();
    let splatted_until_unix = db::tomato::get_user_splatted_until(&state.pool, gid, uid)
        .await
        .ok()
        .flatten()
        .and_then(|raw| {
            chrono::DateTime::parse_from_rfc3339(&raw)
                .ok()
                .map(|dt| dt.with_timezone(&chrono::Utc))
        })
        .filter(|until| *until > now)
        .map(|until| until.timestamp());
    let milestone_str = if is_opted_out {
        "Chat bonus drops are paused while opted out.".to_string()
    } else {
        match next_ms {
            Some(target) if target > msg_count => {
                let left = target - msg_count;
                let msg_word = if left == 1 { "message" } else { "messages" };
                let owner_word = if is_self { "your" } else { "their" };
                format!("{left} chat {msg_word} until {owner_word} next bonus drop")
            }
            _ if is_basil_only => {
                "Chat with 5+ words to earn random coin and Fresh Basil drops!".to_string()
            }
            _ => "Chat with 5+ words to earn random coin, Fresh Basil, and lootbox drops!"
                .to_string(),
        }
    };

    let coin_word = if coins == 1 { "Coin" } else { "Coins" };
    let item_word = if total_items == 1 {
        "Bag Item"
    } else {
        "Bag Items"
    };
    let splat_banner = splatted_until_unix
        .map(|until| {
            format!("\n🍅 **SPLATTED!** *(fades <t:{until}:R> · wipe clean with `/basil`!)*")
        })
        .unwrap_or_default();
    let header_lines = vec![
        format!("## 🍅 {display_name}'s Tomato Stats"),
        format!("**{title_badge}**\n{daily_line}{splat_banner}"),
        format!(
            "💰 **{} {coin_word}** · 🎒 **{} {item_word}** · 🤠 Duels **{duels_w}W–{duels_l}L**",
            format_with_commas(coins),
            format_with_commas(total_items)
        ),
    ];
    let stats_body = format!(
        "**🎯 Offense:** **{}** landed / **{}** thrown (**{accuracy}** accuracy)\n\
         **🛡️ Defense:** **{}** dodged / **{}** hit (**{dodge_rate}** dodge rate)\n\
         **🔥 Best Streaks:** **{best_hit}** hit · **{best_dodge}** dodge\n\
         **🧤 Perfect Catches:** **{catches}** · Fastest reflex PB: **{fastest_str}**\n\
         **🌿 Basil & Caprese:** **{}** basil shared · **{}** received · **{}** Caprese plated{}",
        format_with_commas(landed),
        format_with_commas(thrown),
        format_with_commas(dodged),
        format_with_commas(times_hit),
        format_with_commas(basil_given),
        format_with_commas(basil_received),
        format_with_commas(caprese_plated),
        if basil_buff > 0 {
            format!(" · ✨ Buff **{basil_buff}/{BASIL_BUFF_MAX_CHARGES}**")
        } else {
            String::new()
        }
    );
    let base_footer = match super::shared_network_label(&gcfg) {
        Some(net) => format!("-# 💬 {milestone_str} · {net}"),
        None => format!("-# 💬 {milestone_str}"),
    };

    if is_opted_out {
        let card = container(
            Color::RED,
            vec![
                section_thumb(header_lines, avatar, Some("Player avatar".into())),
                divider(),
                text(stats_body),
                divider(),
                text(base_footer),
            ],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    } else {
        send_ephemeral_with_share(ctx, "Share in Chat", |share_btn, shared_by| {
            let mut children = vec![
                section_thumb(
                    header_lines.clone(),
                    avatar.clone(),
                    Some("Player avatar".into()),
                ),
                divider(),
                text(stats_body.clone()),
                divider(),
                text(match shared_by {
                    Some(who) => format!("{base_footer}\n{who}"),
                    None => base_footer.clone(),
                }),
            ];
            if let Some(btn) = share_btn {
                children.push(divider());
                children.push(button_row(vec![btn]));
            }
            vec![container(Color::RED, children)]
        })
        .await?;
    }
    Ok(())
}
