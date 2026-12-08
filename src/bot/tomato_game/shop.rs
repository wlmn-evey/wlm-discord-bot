use poise::serenity_prelude as serenity;
use serenity::{ButtonStyle, Color, CreateButton, CreateComponent};

use crate::bot::levels::format_with_commas;
use crate::bot::ui::{button_row, container, divider, section_button, text, unicode_emoji};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    GOLDEN_PITY_THRESHOLD, ITEM_FRESH_BASIL, ITEM_TOMATO_UMBRELLA, LootboxRollResult,
    ShopPurchaseResult,
};
use crate::state::AppState;

use super::bag::run_bag_or_shop_hub;
use super::{LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_unit};

pub(super) const SHOP_UMBRELLA_COST: i64 = 120;
pub(crate) const SHOP_UMBRELLA_MAX: i64 = 3;
pub(super) const SHOP_REGULAR_PACK_COST: i64 = 120;
pub(super) const SHOP_SPICY_COST: i64 = 85;
pub(super) const SHOP_MYSTERY_COST: i64 = 150;
pub(super) const SHOP_BASIL_PACK_COST: i64 = 105;
pub(super) const SHOP_GIFT_CRATE_COST: i64 = 150;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ShopItemChoice {
    #[name = "☂️ Tomato Umbrella (120c) · blocks 1 missed dodge, max 3"]
    Umbrella,
    #[name = "🍅 Regular 3-Pack (120c) · 3 Regular Tomatoes (40c each)"]
    RegularPack,
    #[name = "🌶️ Spicy Tomato (85c) · fast 4s dodge, +35c hit"]
    Spicy,
    #[name = "🎲 Mystery Tomato (150c) · 1 chaotic wildcard tomato"]
    Mystery,
    #[name = "🌿 Fresh Basil 3-Pack (105c) · garnish friends with /basil"]
    BasilPack,
    #[name = "🎁 Gift Crate (150c) · 2 lootbox drops with Golden pity"]
    GiftCrate,
}

pub(super) struct ShopButtonIds {
    pub buy_umbrella: String,
    pub buy_pack: String,
    pub buy_spicy: String,
    pub buy_mystery: String,
    pub buy_basil: String,
    pub buy_crate: String,
    pub buy_lootbox: String,
    pub view_bag: Option<String>,
}

/// Render the Components V2 Tomato Shop storefront with inline per-item `Section` buy buttons.
pub(super) async fn render_shop_card<'a>(
    pool: &sqlx::PgPool,
    scope_key: &str,
    uid: u64,
    banner: Option<&str>,
    buttons: Option<&ShopButtonIds>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let stats = db::tomato::get_stats(pool, scope_key, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let inv = db::tomato::get_inventory(pool, scope_key, uid).await?;

    let count_of = |name: &str| -> i64 {
        inv.iter()
            .find(|i| i.item_name == name)
            .map(|i| i.quantity)
            .unwrap_or(0)
    };
    let umbrellas = count_of(ITEM_TOMATO_UMBRELLA);
    let regulars = count_of("Regular Tomato");
    let spicys = count_of("Spicy Tomato");
    let mysteries = count_of("Mystery Tomato");
    let basils = count_of(ITEM_FRESH_BASIL);

    let coin_word = if coins == 1 {
        "Tomato Coin"
    } else {
        "Tomato Coins"
    };
    let mut header = format!(
        "## 🛒 Tomato Shop\nPick exact items or grab a discounted 2-pack crate · 💰 **{} {coin_word}** · ✨ Pity **{pity}/{GOLDEN_PITY_THRESHOLD}**",
        format_with_commas(coins)
    );
    if let Some(msg) = banner {
        header.push_str(&format!("\n> {msg}"));
    }

    let mut children = vec![text(header), divider()];

    let umbrella_line = format!(
        "### ☂️ Tomato Umbrella *(owned: {umbrellas}/{SHOP_UMBRELLA_MAX})*\nPops open automatically if you miss a dodge, blocking the splat and saving your streak."
    );
    let pack_line = format!(
        "### 🍅 Regular 3-Pack *(owned: {regulars})*\nThree Regular Tomatoes for 40c each, ready to throw."
    );
    let spicy_line = format!(
        "### 🌶️ Spicy Tomato *(owned: {spicys})*\nFast 4-second dodge window and +35 coins on hit."
    );
    let mystery_line = format!(
        "### 🎲 Mystery Tomato *(owned: {mysteries})*\nWildcard: Double Splat, Coin Piñata, Boomerang, Golden Jackpot, or Confetti Dud!"
    );
    let basil_line = format!(
        "### 🌿 Fresh Basil 3-Pack *(owned: {basils})*\nThree sprigs for `/basil` to share coins, clear splats, and grant a +10c Fresh Basil Buff!"
    );
    let crate_line = "### 🎁 Gift Crate *(2× Lootboxes)*\nRolls 2 lootbox drops for 75c each and advances your Golden pity counter twice.".to_string();

    if let Some(ids) = buttons {
        let can_umbrella = coins >= SHOP_UMBRELLA_COST && umbrellas < SHOP_UMBRELLA_MAX;
        children.push(section_button(
            vec![umbrella_line],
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
            vec![pack_line],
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
            vec![spicy_line],
            CreateButton::new(ids.buy_spicy.clone())
                .label(format!("Buy {SHOP_SPICY_COST}c"))
                .style(if coins >= SHOP_SPICY_COST {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < SHOP_SPICY_COST),
        ));
        children.push(divider());
        children.push(section_button(
            vec![mystery_line],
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
            vec![basil_line],
            CreateButton::new(ids.buy_basil.clone())
                .label(format!("Buy {SHOP_BASIL_PACK_COST}c"))
                .style(if coins >= SHOP_BASIL_PACK_COST {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < SHOP_BASIL_PACK_COST),
        ));
        children.push(divider());
        children.push(section_button(
            vec![crate_line],
            CreateButton::new(ids.buy_crate.clone())
                .label(format!("Open {SHOP_GIFT_CRATE_COST}c"))
                .style(if coins >= SHOP_GIFT_CRATE_COST {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < SHOP_GIFT_CRATE_COST),
        ));
        children.push(divider());
        let mut footer_btns = vec![
            CreateButton::new(ids.buy_lootbox.clone())
                .label(format!("1 Lootbox ({LOOTBOX_COST}c)"))
                .emoji(unicode_emoji("📦"))
                .style(if coins >= LOOTBOX_COST {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < LOOTBOX_COST),
        ];
        if let Some(ref bag_id) = ids.view_bag {
            footer_btns.push(
                CreateButton::new(bag_id.clone())
                    .label("View Bag")
                    .emoji(unicode_emoji("🎒"))
                    .style(ButtonStyle::Secondary),
            );
        }
        children.push(button_row(footer_btns));
        children.push(text(
            "-# Click any button to buy right away · Shop closes after 2m.",
        ));
    } else {
        children.push(text(format!(
            "{umbrella_line}\n\n{pack_line}\n\n{spicy_line}\n\n{mystery_line}\n\n{basil_line}\n\n{crate_line}"
        )));
        children.push(text(
            "-# Shop closed · Run `/tomato-shop` anytime to open it again.",
        ));
    }

    Ok(vec![container(Color::TEAL, children)])
}

/// Process a single shop button click and return the status banner text.
pub(super) async fn execute_shop_action(
    state: &AppState,
    gid: u64,
    scope_key: &str,
    uid: u64,
    cid: &str,
    ids: &ShopButtonIds,
) -> Result<Option<String>, BotError> {
    let pool = &state.pool;
    if state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await
    {
        return Ok(Some(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.".to_string(),
        ));
    }
    if cid == ids.buy_lootbox || cid == ids.buy_crate {
        let is_crate = cid == ids.buy_crate;
        let (unit_cost, rolls): (i64, Vec<f64>) = if is_crate {
            (SHOP_GIFT_CRATE_COST / 2, vec![roll_unit(), roll_unit()])
        } else {
            (LOOTBOX_COST, vec![roll_unit()])
        };
        let total_cost = unit_cost * rolls.len() as i64;
        let msg = match db::tomato::purchase_lootboxes_with_pity(
            pool, scope_key, uid, unit_cost, &rolls,
        )
        .await?
        {
            LootboxRollResult::Purchased {
                items,
                new_balance,
                new_pity,
            } => {
                let pulled = items
                    .iter()
                    .map(|(name, qty)| {
                        let emoji = TomatoKind::from_item_name(name)
                            .map(|k| k.emoji())
                            .unwrap_or("🍅");
                        format!("{emoji} **{qty}× {name}**")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = if is_crate { "Gift Crate" } else { "lootbox" };
                format!(
                    "🎁 Opened {label}: {pulled}! Balance: **{}c** · Pity: **{new_pity}/{GOLDEN_PITY_THRESHOLD}**",
                    format_with_commas(new_balance)
                )
            }
            LootboxRollResult::InsufficientFunds { current_balance } => {
                let label = if is_crate {
                    "a Gift Crate"
                } else {
                    "a lootbox"
                };
                format!(
                    "💸 You need **{total_cost} coins** for {label} (you have **{}c**).",
                    format_with_commas(current_balance)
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
    } else if cid == ids.buy_spicy {
        (SHOP_SPICY_COST, "Spicy Tomato", 1, None, "🌶️")
    } else if cid == ids.buy_mystery {
        (SHOP_MYSTERY_COST, "Mystery Tomato", 1, None, "🎲")
    } else if cid == ids.buy_basil {
        (SHOP_BASIL_PACK_COST, ITEM_FRESH_BASIL, 3, None, "🌿")
    } else {
        return Ok(None);
    };

    let msg = match db::tomato::purchase_shop_item(pool, scope_key, uid, cost, item_name, qty, cap)
        .await?
    {
        ShopPurchaseResult::Purchased {
            new_balance,
            new_quantity,
        } => format!(
            "✅ Bought {emoji} **{qty}× {item_name}** for **{cost}c**! You now have **{new_quantity}** · Balance: **{}c**",
            format_with_commas(new_balance)
        ),
        ShopPurchaseResult::InsufficientFunds { current_balance } => format!(
            "💸 Not enough coins! **{item_name}** costs **{cost}c** (you have **{}c**).",
            format_with_commas(current_balance)
        ),
        ShopPurchaseResult::InventoryCapReached {
            current_quantity,
            max_quantity,
        } => format!("☂️ You already have **{current_quantity}/{max_quantity}** {item_name}s."),
    };
    Ok(Some(msg))
}

/// Browse the Tomato Shop and buy umbrellas, tomatoes, or Gift Crates
#[poise::command(slash_command, guild_only, rename = "tomato-shop", user_cooldown = 2)]
pub async fn tomato_shop(
    ctx: BotContext<'_>,
    #[description = "Item to buy right away (leave blank to browse the shop)"] item: Option<
        ShopItemChoice,
    >,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();
    let state = ctx.data();
    if state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await
    {
        super::refund_user_cooldown(ctx);
        ctx.say(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
        )
        .await?;
        return Ok(());
    }

    if let Some(choice) = item {
        let gcfg = state.guild_config(gid).await;
        let scope_key = gcfg.tomato_scope_key.as_str();
        if matches!(choice, ShopItemChoice::GiftCrate) {
            let rolls = [roll_unit(), roll_unit()];
            match db::tomato::purchase_lootboxes_with_pity(
                &state.pool,
                scope_key,
                uid,
                SHOP_GIFT_CRATE_COST / 2,
                &rolls,
            )
            .await?
            {
                LootboxRollResult::Purchased {
                    items,
                    new_balance,
                    new_pity,
                } => {
                    let pulled = items
                        .iter()
                        .map(|(name, qty)| {
                            let emoji = TomatoKind::from_item_name(name)
                                .map(|k| k.emoji())
                                .unwrap_or("🍅");
                            format!("{emoji} **{qty}× {name}**")
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let bal_word = if new_balance == 1 { "coin" } else { "coins" };
                    ctx.say(format!(
                        "🎁 Opened a **Gift Crate** for **{SHOP_GIFT_CRATE_COST} coins**: {pulled}! Balance: **{} {bal_word}** · Pity: **{new_pity}/{GOLDEN_PITY_THRESHOLD}**.",
                        format_with_commas(new_balance)
                    ))
                    .await?;
                }
                LootboxRollResult::InsufficientFunds { current_balance } => {
                    super::refund_user_cooldown(ctx);
                    ctx.say(format!(
                        "Not enough coins! A **Gift Crate** costs **{SHOP_GIFT_CRATE_COST} coins** and you have **{}**.",
                        format_with_commas(current_balance)
                    ))
                    .await?;
                }
            }
            return Ok(());
        }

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
            ShopItemChoice::Spicy => (SHOP_SPICY_COST, "Spicy Tomato", 1, None, "🌶️"),
            ShopItemChoice::Mystery => (SHOP_MYSTERY_COST, "Mystery Tomato", 1, None, "🎲"),
            ShopItemChoice::BasilPack => (SHOP_BASIL_PACK_COST, ITEM_FRESH_BASIL, 3, None, "🌿"),
            ShopItemChoice::GiftCrate => unreachable!(),
        };

        match db::tomato::purchase_shop_item(&state.pool, scope_key, uid, cost, item_name, qty, cap)
            .await?
        {
            ShopPurchaseResult::Purchased {
                new_balance,
                new_quantity,
            } => {
                let bal_word = if new_balance == 1 { "coin" } else { "coins" };
                ctx.say(format!(
                    "🛒 Bought {emoji} **{qty}× {item_name}** for **{cost} coins**! You now have **{new_quantity}** and **{} {bal_word}** left.",
                    format_with_commas(new_balance)
                ))
                .await?;
            }
            ShopPurchaseResult::InsufficientFunds { current_balance } => {
                super::refund_user_cooldown(ctx);
                ctx.say(format!(
                    "Not enough coins! **{item_name}** costs **{cost} coins** and you have **{}**.",
                    format_with_commas(current_balance)
                ))
                .await?;
            }
            ShopPurchaseResult::InventoryCapReached {
                current_quantity,
                max_quantity,
            } => {
                super::refund_user_cooldown(ctx);
                ctx.say(format!(
                    "☂️ You already have **{current_quantity}/{max_quantity}** {item_name}s (that's the max!)."
                ))
                .await?;
            }
        }
        return Ok(());
    }

    run_bag_or_shop_hub(ctx, gid, true, None).await
}
