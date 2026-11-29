use std::collections::BTreeMap;

use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, Member};

use crate::bot::moderation::invoker_display_name;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{CoinTransferResult, DailyClaimResult, LootboxPurchaseResult};

use super::{GOLDEN_BONUS_COINS, LOOTBOX_COST, ROTTEN_BONUS_COINS, roll_lootbox_item, roll_range};

/// Learn how the Tomato Game works: rules, item effects, lootbox odds, and ways to earn coins.
#[poise::command(slash_command, guild_only, rename = "tomato-info")]
pub async fn tomato_info(ctx: BotContext<'_>) -> Result<(), BotError> {
    let embed = CreateEmbed::new()
        .title("🍅 Tomato Game Guide")
        .description("Toss tomatoes at your friends, dodge incoming splats, and climb the leaderboards!")
        .color(Color::RED)
        .field(
            "Getting Started",
            "• `/claim` — Grab your free starter pack of **5 Regular Tomatoes**\n\
             • `/daily` — Collect **50–150 Tomato Coins** every 22 hours\n\
             • Active chatting (5+ words, 45s cooldown) earns bonus coins or free lootboxes every 15–30 messages!",
            false,
        )
        .field(
            format!("Lootboxes (`/lootbox` — {LOOTBOX_COST} coins each, up to 25 at once)"),
            "• **70%** Regular Tomato\n\
             • **25%** Rotten Tomato\n\
             • **5%** Golden Tomato",
            false,
        )
        .field(
            "Tomato Types",
            format!(
                "• **Regular Tomato:** Classic throw, 8-second dodge window.\n\
                 • **Rotten Tomato:** High-risk throw! 10% chance to splat in your hand, but targets only get **5 seconds** to dodge and hits award **+{ROTTEN_BONUS_COINS} coins**!\n\
                 • **Golden Tomato:** Rare shiny throw! Successful hits award **+{GOLDEN_BONUS_COINS} coins**."
            ),
            false,
        )
        .footer(CreateEmbedFooter::new(
            "Use /inventory, /balance, /tomatostats, /give, and /tomatoleaderboard",
        ));

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Claim your starter pack of 5 Regular Tomatoes.
#[poise::command(slash_command, guild_only)]
pub async fn claim(ctx: BotContext<'_>) -> Result<(), BotError> {
    let claimed =
        db::tomato::claim_starter_tomatoes(&ctx.data().pool, ctx.author().id.get()).await?;
    let msg = if claimed {
        "🍅 You received **5 Regular Tomatoes**! Use `/inventory` to see them or `/tomato` to throw one."
    } else {
        "You have already claimed your starter pack. Use `/daily` to earn coins and `/lootbox` for more tomatoes!"
    };
    ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
        .await?;
    Ok(())
}

/// Claim your daily Tomato Coins (every 22 hours).
#[poise::command(slash_command, guild_only)]
pub async fn daily(ctx: BotContext<'_>) -> Result<(), BotError> {
    let reward_roll = roll_range(50, 150);
    let outcome = db::tomato::process_daily_claim(
        &ctx.data().pool,
        ctx.author().id.get(),
        reward_roll,
        Utc::now(),
    )
    .await?;

    let msg = match outcome {
        DailyClaimResult::Claimed {
            reward,
            new_balance,
        } => format!(
            "🎉 You received **{reward} Tomato Coins**! Your new balance is **{new_balance} coins**."
        ),
        DailyClaimResult::OnCooldown {
            next_available_unix,
            ..
        } => {
            format!("⏳ You can claim your next daily reward <t:{next_available_unix}:R>.")
        }
    };

    ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
        .await?;
    Ok(())
}

/// Check your Tomato Coin balance and next daily claim status.
#[poise::command(slash_command, guild_only)]
pub async fn balance(ctx: BotContext<'_>) -> Result<(), BotError> {
    let stats = db::tomato::get_stats(&ctx.data().pool, ctx.author().id.get()).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let can_buy = coins / LOOTBOX_COST;
    let lootbox_hint = if can_buy > 0 {
        format!("You can buy up to **{can_buy}** lootbox(es) with `/lootbox`.")
    } else {
        format!("Lootboxes cost {LOOTBOX_COST} coins — run `/daily` to earn more!")
    };
    let daily_status = match stats
        .as_ref()
        .and_then(|s| s.last_daily_claim.as_deref())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
    {
        Some(last) => {
            let next_at = last.with_timezone(&Utc) + chrono::Duration::hours(22);
            if next_at <= Utc::now() {
                "Daily reward: **Ready now** (`/daily`)!".to_string()
            } else {
                format!("Next `/daily` available **<t:{}:R>**.", next_at.timestamp())
            }
        }
        None => "Daily reward: **Ready now** (`/daily`)!".to_string(),
    };
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "💰 You have **{coins} Tomato Coins**. {lootbox_hint}\n⏰ {daily_status}"
            ))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Buy one or more tomato lootboxes (100 Tomato Coins each; up to 25 at once).
#[poise::command(slash_command, guild_only, user_cooldown = 3)]
pub async fn lootbox(
    ctx: BotContext<'_>,
    #[description = "Number of lootboxes to open (1–25, defaults to 1)"]
    #[min = 1]
    #[max = 25]
    count: Option<i64>,
) -> Result<(), BotError> {
    let qty = count.unwrap_or(1).clamp(1, 25);
    let total_cost = qty * LOOTBOX_COST;

    let mut rolled_counts: BTreeMap<&'static str, i64> = BTreeMap::new();
    for _ in 0..qty {
        *rolled_counts.entry(roll_lootbox_item()).or_insert(0) += 1;
    }
    let items_vec: Vec<(&str, i64)> = rolled_counts.iter().map(|(&k, &v)| (k, v)).collect();

    let result = db::tomato::purchase_lootboxes_bulk(
        &ctx.data().pool,
        ctx.author().id.get(),
        total_cost,
        &items_vec,
    )
    .await?;

    match result {
        LootboxPurchaseResult::Purchased { new_balance } => {
            let summary = if qty == 1 {
                let item = items_vec[0].0;
                format!("🎁 You opened a lootbox and found a **{item}**!")
            } else {
                let list = items_vec
                    .iter()
                    .map(|(name, n)| format!("• **{n}×** {name}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("🎁 You opened **{qty} lootboxes** and found:\n{list}")
            };
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "{summary}\n💰 Remaining balance: **{new_balance} coins**."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
        LootboxPurchaseResult::InsufficientFunds { current_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "You don't have enough coins! Opening {qty} lootbox(es) costs **{total_cost} coins** (you have **{current_balance}**)."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}

/// Check your tomato inventory and coin balance.
#[poise::command(slash_command, guild_only)]
pub async fn inventory(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();
    let inv = db::tomato::get_inventory(&ctx.data().pool, uid).await?;
    let stats = db::tomato::get_stats(&ctx.data().pool, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let claimed_starter = stats.as_ref().is_some_and(|s| s.claimed_starter);
    let display_name = invoker_display_name(ctx).await;

    let description = if inv.is_empty() {
        if claimed_starter {
            "Your tomato bag is empty! Use `/daily` to collect coins and `/lootbox` to restock."
                .to_string()
        } else {
            "Your tomato bag is empty! Use `/claim` to get **5 free Regular Tomatoes**!".to_string()
        }
    } else {
        inv.iter()
            .map(|item| format!("• **{}**: {}", item.item_name, item.quantity))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("🎒 {display_name}'s Inventory"))
        .description(description)
        .field("Tomato Coins", format!("💰 {coins}"), true)
        .color(Color::DARK_GREEN)
        .footer(CreateEmbedFooter::new(
            "Use /tomato-info to see item effects & lootbox odds",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Gift Tomato Coins to another member.
#[poise::command(slash_command, guild_only, user_cooldown = 5)]
pub async fn give(
    ctx: BotContext<'_>,
    #[description = "Member to receive Tomato Coins"] recipient: Member,
    #[description = "Amount of Tomato Coins to send"]
    #[min = 1]
    amount: i64,
) -> Result<(), BotError> {
    if recipient.user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't send coins to yourself!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if recipient.user.bot {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't need Tomato Coins!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let sender_name = invoker_display_name(ctx).await;

    match db::tomato::transfer_coins(
        &ctx.data().pool,
        ctx.author().id.get(),
        recipient.user.id.get(),
        amount,
    )
    .await?
    {
        CoinTransferResult::Transferred { .. } => {
            // Ping only the recipient and don't expose sender's remaining balance publicly.
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "💸 **{sender_name}** sent **{amount} Tomato Coins** to <@{}>!",
                        recipient.user.id.get(),
                    ))
                    .allowed_mentions(CreateAllowedMentions::new().users([recipient.user.id])),
            )
            .await?;
        }
        CoinTransferResult::InsufficientFunds { sender_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "You don't have enough coins! You currently have **{sender_balance} Tomato Coins**."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}
