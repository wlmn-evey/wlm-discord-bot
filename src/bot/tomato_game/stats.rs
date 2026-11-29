use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, Member};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::TomatoStatField;

/// View the tomato game leaderboards.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("thrown", "landed", "hit", "dodged", "coins"),
    subcommand_required
)]
pub async fn tomatoleaderboard(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Top tomato throwers.
#[poise::command(slash_command, guild_only)]
pub async fn thrown(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesThrown,
        "Most Tomatoes Thrown",
        page.unwrap_or(1),
    )
    .await
}

/// Top most accurate throwers.
#[poise::command(slash_command, guild_only)]
pub async fn landed(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesLanded,
        "Most Tomatoes Landed",
        page.unwrap_or(1),
    )
    .await
}

/// Top most pelted members.
#[poise::command(slash_command, guild_only)]
pub async fn hit(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TimesHit,
        "Most Times Hit",
        page.unwrap_or(1),
    )
    .await
}

/// Top best dodgers.
#[poise::command(slash_command, guild_only)]
pub async fn dodged(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesDodged,
        "Most Tomatoes Dodged",
        page.unwrap_or(1),
    )
    .await
}

/// Richest Tomato Coin holders.
#[poise::command(slash_command, guild_only)]
pub async fn coins(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::Coins,
        "Richest Tomato Coin Holders",
        page.unwrap_or(1),
    )
    .await
}

async fn send_leaderboard(
    ctx: BotContext<'_>,
    field: TomatoStatField,
    title: &str,
    page: i64,
) -> Result<(), BotError> {
    ctx.defer().await?;
    let page_num = page.clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let total = db::tomato::count_leaderboard_players(&ctx.data().pool, field).await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);
    let board = db::tomato::get_leaderboard_page(&ctx.data().pool, field, per_page, offset).await?;

    let member_names: std::collections::HashMap<i64, String> = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).map(|g| {
                g.members
                    .iter()
                    .map(|(uid, m)| (uid.get() as i64, m.display_name().to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();

    let description = if board.is_empty() {
        if page_num == 1 {
            "The leaderboard is empty! Start throwing tomatoes!".to_string()
        } else {
            format!("No entries on page {page_num} (total pages: {total_pages}).")
        }
    } else {
        board
            .iter()
            .enumerate()
            .map(|(idx, stats)| {
                let rank_pos = offset + idx as i64 + 1;
                let value = match field {
                    TomatoStatField::TomatoesThrown => stats.tomatoes_thrown,
                    TomatoStatField::TomatoesLanded => stats.tomatoes_landed,
                    TomatoStatField::TomatoesDodged => stats.tomatoes_dodged,
                    TomatoStatField::TimesHit => stats.times_hit,
                    TomatoStatField::Coins => stats.coins,
                };
                let label = member_names
                    .get(&stats.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", stats.user_id));
                format!("**#{rank_pos}** {label} — {value}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("🍅 {title} 🍅"))
        .description(description)
        .color(Color::RED)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// View your (or another member's) detailed Tomato Game statistics and activity milestone progress.
#[poise::command(slash_command, guild_only)]
pub async fn tomatostats(
    ctx: BotContext<'_>,
    #[description = "Member whose tomato stats to inspect (defaults to yourself)"] member: Option<
        Member,
    >,
) -> Result<(), BotError> {
    if let Some(ref m) = member
        && m.user.bot
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't play the Tomato Game!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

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

    let stats = db::tomato::get_stats(&ctx.data().pool, uid).await?;
    let inv = db::tomato::get_inventory(&ctx.data().pool, uid).await?;
    let total_tomatoes: i64 = inv.iter().map(|i| i.quantity).sum();

    let (coins, thrown, landed, dodged, times_hit, msg_count, next_ms) = stats
        .map(|s| {
            (
                s.coins,
                s.tomatoes_thrown,
                s.tomatoes_landed,
                s.tomatoes_dodged,
                s.times_hit,
                s.message_count,
                s.next_milestone,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0, None));

    let accuracy = if thrown > 0 {
        format!("{:.1}%", (landed as f64 / thrown as f64) * 100.0)
    } else {
        "—".to_string()
    };

    let milestone_str = match next_ms {
        Some(target) if target > msg_count => {
            format!("{} chat msgs until next bonus reward", target - msg_count)
        }
        _ => "Chat with 5+ words to earn random coin/lootbox drops!".to_string(),
    };

    let embed = CreateEmbed::new()
        .title(format!("🍅 {display_name}'s Tomato Stats"))
        .thumbnail(avatar)
        .color(Color::RED)
        .field("Tomato Coins", format!("💰 {coins}"), true)
        .field("Tomatoes in Bag", format!("🎒 {total_tomatoes}"), true)
        .field("Accuracy", accuracy, true)
        .field("Thrown", thrown.to_string(), true)
        .field("Landed", landed.to_string(), true)
        .field("Dodged", dodged.to_string(), true)
        .field("Times Hit", times_hit.to_string(), true)
        .field("Chat Activity Bonus", milestone_str, false);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
