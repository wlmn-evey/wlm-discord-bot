use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent,
};

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, section_button,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    GOLDEN_PITY_THRESHOLD, ITEM_TOMATO_UMBRELLA, LootboxRollResult, ShopPurchaseResult,
};
use tracing::warn;

use super::{LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_unit};

pub(super) const SHOP_UMBRELLA_COST: i64 = 120;
pub(super) const SHOP_UMBRELLA_MAX: i64 = 3;
pub(super) const SHOP_REGULAR_PACK_COST: i64 = 240;
pub(super) const SHOP_MYSTERY_COST: i64 = 150;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ShopItemChoice {
    #[name = "☂️ Tomato Umbrella — 120 coins (auto-blocks 1 missed dodge, max 3)"]
    Umbrella,
    #[name = "🍅 Regular 3-Pack — 240 coins (3 Regular Tomatoes, no RNG)"]
    RegularPack,
    #[name = "🎲 Mystery Tomato — 150 coins (1 chaotic wildcard tomato)"]
    Mystery,
}

pub(super) struct ShopButtonIds {
    pub buy_umbrella: String,
    pub buy_pack: String,
    pub buy_mystery: String,
    pub buy_lootbox: String,
    pub back_to_bag: Option<String>,
}

/// Render the Components V2 Tomato Shop storefront with inline per-item `Section` buy buttons.
pub(super) async fn render_shop_card<'a>(
    pool: &sqlx::SqlitePool,
    uid: u64,
    banner: Option<&str>,
    buttons: Option<&ShopButtonIds>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let stats = db::tomato::get_stats(pool, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let inv = db::tomato::get_inventory(pool, uid).await?;

    let count_of = |name: &str| -> i64 {
        inv.iter()
            .find(|i| i.item_name == name)
            .map(|i| i.quantity)
            .unwrap_or(0)
    };
    let umbrellas = count_of(ITEM_TOMATO_UMBRELLA);
    let regulars = count_of("Regular Tomato");
    let mysteries = count_of("Mystery Tomato");

    let mut header = format!(
        "## 🛒 Mini Tomato Shop\nDirect-buy guaranteed items with zero RNG · 💰 Balance: **{coins} Tomato Coins**"
    );
    if let Some(msg) = banner {
        header.push_str(&format!("\n> {msg}"));
    }

    let mut children = vec![text(header), divider()];

    let umbrella_lines = vec![
        format!("### ☂️ Tomato Umbrella *(owned: {umbrellas}/{SHOP_UMBRELLA_MAX})*"),
        "Passive auto-defense! Pops open if you miss a dodge — blocks the splat & saves your Dodge Streak."
            .to_string(),
    ];
    let pack_lines = vec![
        format!("### 🍅 Regular 3-Pack *(owned: {regulars})*"),
        "3 guaranteed Regular Tomatoes (80c each) for instant food-fight ammo.".to_string(),
    ];
    let mystery_lines = vec![
        format!("### 🎲 Mystery Tomato *(owned: {mysteries})*"),
        "1 chaotic wildcard tomato — Double Splat, Coin Piñata, Boomerang, Golden Jackpot, or Dud!"
            .to_string(),
    ];
    let box_lines = vec![
        format!("### 🎁 Lootbox *(Golden Pity: {pity}/{GOLDEN_PITY_THRESHOLD})*"),
        "Random drop: 55% Regular · 22% Rotten · 11% Spicy · 7% Mystery · 5% Golden.".to_string(),
    ];

    if let Some(ids) = buttons {
        let can_umbrella = coins >= SHOP_UMBRELLA_COST && umbrellas < SHOP_UMBRELLA_MAX;
        children.push(section_button(
            umbrella_lines,
            CreateButton::new(ids.buy_umbrella.clone())
                .label(if umbrellas >= SHOP_UMBRELLA_MAX {
                    format!("Max ({SHOP_UMBRELLA_MAX}/{SHOP_UMBRELLA_MAX})")
                } else {
                    format!("Buy {SHOP_UMBRELLA_COST}c")
                })
                .style(if can_umbrella {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(!can_umbrella),
        ));
        children.push(divider());
        children.push(section_button(
            pack_lines,
            CreateButton::new(ids.buy_pack.clone())
                .label(format!("Buy {SHOP_REGULAR_PACK_COST}c"))
                .style(if coins >= SHOP_REGULAR_PACK_COST {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < SHOP_REGULAR_PACK_COST),
        ));
        children.push(divider());
        children.push(section_button(
            mystery_lines,
            CreateButton::new(ids.buy_mystery.clone())
                .label(format!("Buy {SHOP_MYSTERY_COST}c"))
                .style(if coins >= SHOP_MYSTERY_COST {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < SHOP_MYSTERY_COST),
        ));
        children.push(divider());
        children.push(section_button(
            box_lines,
            CreateButton::new(ids.buy_lootbox.clone())
                .label(format!("Open {LOOTBOX_COST}c"))
                .style(if coins >= LOOTBOX_COST {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < LOOTBOX_COST),
        ));
        if let Some(ref back_id) = ids.back_to_bag {
            children.push(divider());
            children.push(button_row(vec![
                CreateButton::new(back_id.clone())
                    .label("Back to Bag")
                    .emoji(unicode_emoji("🎒"))
                    .style(ButtonStyle::Secondary),
            ]));
        }
        children.push(text(
            "-# Tap any button to purchase instantly — updates live · Closes after 2m idle.",
        ));
    } else {
        children.push(text(format!(
            "{}\n{}\n\n{}\n{}\n\n{}\n{}\n\n{}\n{}",
            umbrella_lines[0],
            umbrella_lines[1],
            pack_lines[0],
            pack_lines[1],
            mystery_lines[0],
            mystery_lines[1],
            box_lines[0],
            box_lines[1]
        )));
        children.push(text(
            "-# Shop buttons closed after inactivity · Run `/tomato-shop` again to buy.",
        ));
    }

    Ok(vec![container(Color::TEAL, children)])
}

/// Process a single shop button click and return the status banner text.
pub(super) async fn execute_shop_action(
    pool: &sqlx::SqlitePool,
    uid: u64,
    cid: &str,
    ids: &ShopButtonIds,
) -> Result<Option<String>, BotError> {
    if cid == ids.buy_lootbox {
        let roll = roll_unit();
        let msg = match db::tomato::purchase_lootboxes_with_pity(pool, uid, LOOTBOX_COST, &[roll])
            .await?
        {
            LootboxRollResult::Purchased {
                items,
                new_balance,
                new_pity,
            } => {
                let (name, _) = items.first().copied().unwrap_or(("Regular Tomato", 1));
                let kind = TomatoKind::from_item_name(name);
                let emoji = kind.map(|k| k.emoji()).unwrap_or("🍅");
                let rarity = kind.map(|k| k.rarity_label()).unwrap_or("Item");
                format!(
                    "🎁 Opened a lootbox: {emoji} **{name}** *({rarity})*! Balance: **{new_balance}c** · Pity: **{new_pity}/{GOLDEN_PITY_THRESHOLD}**"
                )
            }
            LootboxRollResult::InsufficientFunds { current_balance } => {
                format!(
                    "💸 Need **{LOOTBOX_COST} coins** to open a lootbox (you have **{current_balance}c**)."
                )
            }
        };
        return Ok(Some(msg));
    }

    let (cost, item_name, qty, cap, emoji) = if cid == ids.buy_umbrella {
        (
            SHOP_UMBRELLA_COST,
            ITEM_TOMATO_UMBRELLA,
            1,
            Some(SHOP_UMBRELLA_MAX),
            "☂️",
        )
    } else if cid == ids.buy_pack {
        (SHOP_REGULAR_PACK_COST, "Regular Tomato", 3, None, "🍅")
    } else if cid == ids.buy_mystery {
        (SHOP_MYSTERY_COST, "Mystery Tomato", 1, None, "🎲")
    } else {
        return Ok(None);
    };

    let msg = match db::tomato::purchase_shop_item(pool, uid, cost, item_name, qty, cap).await? {
        ShopPurchaseResult::Purchased {
            new_balance,
            new_quantity,
        } => format!(
            "✅ Purchased {emoji} **{qty}× {item_name}** for **{cost}c**! Now owned: **{new_quantity}** · Balance: **{new_balance}c**"
        ),
        ShopPurchaseResult::InsufficientFunds { current_balance } => format!(
            "💸 Not enough coins! **{item_name}** costs **{cost}c** (you have **{current_balance}c**)."
        ),
        ShopPurchaseResult::InventoryCapReached {
            current_quantity,
            max_quantity,
        } => format!("☂️ You already hold **{current_quantity}/{max_quantity}** {item_name}s."),
    };
    Ok(Some(msg))
}

/// Browse or buy guaranteed items from the interactive V2 Mini Tomato Shop.
#[poise::command(slash_command, guild_only, rename = "tomato-shop", user_cooldown = 2)]
pub async fn tomato_shop(
    ctx: BotContext<'_>,
    #[description = "Optional item to buy directly (omit to open the interactive V2 shop)"]
    item: Option<ShopItemChoice>,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();
    let state = ctx.data();

    if let Some(choice) = item {
        let (cost, item_name, qty, cap, emoji) = match choice {
            ShopItemChoice::Umbrella => (
                SHOP_UMBRELLA_COST,
                ITEM_TOMATO_UMBRELLA,
                1,
                Some(SHOP_UMBRELLA_MAX),
                "☂️",
            ),
            ShopItemChoice::RegularPack => {
                (SHOP_REGULAR_PACK_COST, "Regular Tomato", 3, None, "🍅")
            }
            ShopItemChoice::Mystery => (SHOP_MYSTERY_COST, "Mystery Tomato", 1, None, "🎲"),
        };

        match db::tomato::purchase_shop_item(&state.pool, uid, cost, item_name, qty, cap).await? {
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
        return Ok(());
    }

    let inv_id = ctx.id();
    let ids = ShopButtonIds {
        buy_umbrella: format!("tshop_umb_{inv_id}"),
        buy_pack: format!("tshop_pack_{inv_id}"),
        buy_mystery: format!("tshop_mys_{inv_id}"),
        buy_lootbox: format!("tshop_box_{inv_id}"),
        back_to_bag: None,
    };

    let initial = render_shop_card(&state.pool, uid, None, Some(&ids)).await?;
    send_v2_deferred(ctx, initial, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let u_f = ids.buy_umbrella.clone();
    let p_f = ids.buy_pack.clone();
    let m_f = ids.buy_mystery.clone();
    let b_f = ids.buy_lootbox.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == u_f || cid == p_f || cid == m_f || cid == b_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut last_banner: Option<String> = None;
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
                "Open your own shop with `/tomato-shop`!",
            );
            continue;
        }
        match execute_shop_action(&state.pool, uid, comp.data.custom_id.as_str(), &ids).await {
            Ok(Some(banner)) => last_banner = Some(banner),
            Ok(None) => {}
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to execute tomato shop action");
                last_banner = Some(
                    "⚠️ Something went wrong with that purchase—please try again.".to_string(),
                );
            }
        }
        match render_shop_card(&state.pool, uid, last_banner.as_deref(), Some(&ids)).await {
            Ok(updated) => {
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to render tomato shop card");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Database error refreshing the shop; please try again.",
                );
            }
        }
    }

    if let Ok(final_card) = render_shop_card(&state.pool, uid, last_banner.as_deref(), None).await {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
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
