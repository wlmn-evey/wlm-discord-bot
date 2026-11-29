use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, CreateEmbedFooter};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{ITEM_TOMATO_UMBRELLA, ShopPurchaseResult};

use super::ensure_configured_guild;

const SHOP_UMBRELLA_COST: i64 = 120;
const SHOP_UMBRELLA_MAX: i64 = 3;
const SHOP_REGULAR_PACK_COST: i64 = 240;
const SHOP_MYSTERY_COST: i64 = 150;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ShopItemChoice {
    #[name = "☂️ Tomato Umbrella — 120 coins (auto-blocks 1 missed dodge, max 3)"]
    Umbrella,
    #[name = "🍅 Regular 3-Pack — 240 coins (3 Regular Tomatoes, no RNG)"]
    RegularPack,
    #[name = "🎲 Mystery Tomato — 150 coins (1 chaotic wildcard tomato)"]
    Mystery,
}

/// Browse or buy guaranteed items from the Mini Tomato Shop (Tomato Umbrella, Regular 3-Pack, Mystery).
#[poise::command(slash_command, guild_only, rename = "tomato-shop", user_cooldown = 2)]
pub async fn tomato_shop(
    ctx: BotContext<'_>,
    #[description = "Item to buy (leave blank to browse the shop catalog)"] item: Option<
        ShopItemChoice,
    >,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();

    let Some(choice) = item else {
        let stats = db::tomato::get_stats(&ctx.data().pool, uid).await?;
        let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
        let umbrellas = db::tomato::get_item_quantity(&ctx.data().pool, uid, ITEM_TOMATO_UMBRELLA)
            .await
            .unwrap_or(0);

        let embed = CreateEmbed::new()
            .title("🛒 Mini Tomato Shop")
            .description(
                "Direct-buy items with zero RNG! Run `/tomato-shop item:<choice>` to purchase.",
            )
            .color(Color::TEAL)
            .field(
                format!(
                    "☂️ Tomato Umbrella — {SHOP_UMBRELLA_COST} coins (you own {umbrellas}/{SHOP_UMBRELLA_MAX})"
                ),
                "Passive auto-defense! Automatically pops open if you miss a dodge — blocks the splat, protects your Dodge Streak, and snaps the thrower's Hit Streak.",
                false,
            )
            .field(
                format!("🍅 Regular 3-Pack — {SHOP_REGULAR_PACK_COST} coins"),
                "3 guaranteed Regular Tomatoes (80 coins each) for instant food-fight ammo.",
                false,
            )
            .field(
                format!("🎲 Mystery Tomato — {SHOP_MYSTERY_COST} coins"),
                "1 chaotic wildcard tomato with 5 hilarious outcomes (Double Splat, Coin Piñata, Boomerang, Golden Jackpot, or Confetti Dud).",
                false,
            )
            .footer(CreateEmbedFooter::new(format!(
                "💰 Your balance: {coins} Tomato Coins"
            )));

        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    };

    let (cost, item_name, qty, cap, emoji) = match choice {
        ShopItemChoice::Umbrella => (
            SHOP_UMBRELLA_COST,
            ITEM_TOMATO_UMBRELLA,
            1,
            Some(SHOP_UMBRELLA_MAX),
            "☂️",
        ),
        ShopItemChoice::RegularPack => (SHOP_REGULAR_PACK_COST, "Regular Tomato", 3, None, "🍅"),
        ShopItemChoice::Mystery => (SHOP_MYSTERY_COST, "Mystery Tomato", 1, None, "🎲"),
    };

    match db::tomato::purchase_shop_item(&ctx.data().pool, uid, cost, item_name, qty, cap).await? {
        ShopPurchaseResult::Purchased {
            new_balance,
            new_quantity,
        } => {
            ctx.say(format!(
                "🛒 Purchased {emoji} **{qty}× {item_name}** for **{cost} coins**! (You now have **{new_quantity}**, remaining balance: **{new_balance} coins**.)"
            ))
            .await?;
        }
        ShopPurchaseResult::InsufficientFunds { current_balance } => {
            ctx.say(format!(
                "Not enough coins! **{item_name}** costs **{cost} coins** and you have **{current_balance}**."
            ))
            .await?;
        }
        ShopPurchaseResult::InventoryCapReached {
            current_quantity,
            max_quantity,
        } => {
            ctx.say(format!(
                "☂️ You already hold **{current_quantity}/{max_quantity}** {item_name}s (max {max_quantity} at a time)."
            ))
            .await?;
        }
    }
    Ok(())
}

/// Opt out of (or back into) incoming tomato throws, passive drops, and quick-draw duels.
#[poise::command(slash_command, guild_only, rename = "tomato-optout")]
pub async fn tomato_optout(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let opted_out = db::tomato::toggle_opt_out(&ctx.data().pool, ctx.author().id.get()).await?;
    let msg = if opted_out {
        "🛡️ You have **opted out** of the Tomato Game. Nobody can throw tomatoes at you, gift you coins, or challenge you to duels, and passive chat drops are paused (run `/tomato-optout` again anytime to rejoin)."
    } else {
        "🍅 Welcome back to the food fight! You have **opted back into** the Tomato Game."
    };
    ctx.say(msg).await?;
    Ok(())
}
