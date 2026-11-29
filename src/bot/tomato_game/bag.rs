use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent,
};

use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, section_thumb,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    GOLDEN_PITY_THRESHOLD, ITEM_TOMATO_UMBRELLA, LootboxRollResult, STARTER_COINS,
};
use tracing::warn;

use super::shop::{ShopButtonIds, execute_shop_action, render_shop_card};
use super::{LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_unit};

struct BagButtons {
    open_box: String,
    open_shop: String,
    claim_starter: String,
}

async fn render_bag_card<'a>(
    pool: &sqlx::SqlitePool,
    uid: u64,
    display_name: &str,
    avatar_url: &str,
    banner: Option<&str>,
    buttons: Option<&BagButtons>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let inv = db::tomato::get_inventory(pool, uid).await?;
    let stats = db::tomato::get_stats(pool, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let streak = stats
        .as_ref()
        .map(|s| s.effective_daily_streak(Utc::now()))
        .unwrap_or(0);
    let claimed_starter = stats.as_ref().is_some_and(|s| s.claimed_starter);

    let mut throwables: Vec<(u8, String)> = Vec::new();
    let mut gear: Vec<String> = Vec::new();

    for item in &inv {
        if let Some(kind) = TomatoKind::from_item_name(&item.item_name) {
            throwables.push((
                kind.rarity_rank(),
                format!(
                    "{} **{}**: ×{}",
                    kind.emoji(),
                    item.item_name,
                    item.quantity
                ),
            ));
        } else {
            let emoji = if item.item_name == ITEM_TOMATO_UMBRELLA {
                "☂️"
            } else {
                "🛡️"
            };
            gear.push(format!(
                "{emoji} **{}**: ×{}",
                item.item_name, item.quantity
            ));
        }
    }
    throwables.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let throwable_text = if throwables.is_empty() {
        if claimed_starter {
            "Empty! Open a lootbox or browse the shop below to restock.".to_string()
        } else {
            format!(
                "Empty! Tap **Claim Starter** below for **5 free Regular Tomatoes + {STARTER_COINS} coins**!"
            )
        }
    } else {
        throwables
            .into_iter()
            .map(|(_, line)| line)
            .collect::<Vec<_>>()
            .join("\n")
    };

    let gear_text = if gear.is_empty() {
        "None — grab a **☂️ Tomato Umbrella** in the Shop!".to_string()
    } else {
        gear.join("\n")
    };

    let mut header_lines = vec![
        format!("## 🎒 {display_name}'s Tomato Bag"),
        format!(
            "💰 **{coins} Coins** · ✨ Pity **{pity}/{GOLDEN_PITY_THRESHOLD}** · 🔥 Streak **Day {streak}**"
        ),
    ];
    if let Some(note) = banner {
        header_lines.push(format!("> {note}"));
    }

    let mut children = vec![
        section_thumb(header_lines, avatar_url, Some("Player avatar".into())),
        divider(),
        text(format!("**🍅 Throwables**\n{throwable_text}")),
        text(format!("**🛡️ Passive Gear**\n{gear_text}")),
    ];

    if let Some(btns) = buttons {
        let mut row = vec![
            CreateButton::new(btns.open_box.clone())
                .label(format!("Open Lootbox ({LOOTBOX_COST}c)"))
                .emoji(unicode_emoji("🎁"))
                .style(if coins >= LOOTBOX_COST {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(coins < LOOTBOX_COST),
            CreateButton::new(btns.open_shop.clone())
                .label("Browse Shop")
                .emoji(unicode_emoji("🛒"))
                .style(ButtonStyle::Secondary),
        ];
        if !claimed_starter {
            row.push(
                CreateButton::new(btns.claim_starter.clone())
                    .label("Claim Free Starter")
                    .emoji(unicode_emoji("🍅"))
                    .style(ButtonStyle::Success),
            );
        }
        children.push(divider());
        children.push(button_row(row));
        children.push(text(
            "-# Use `/tomato @member` to throw · `/tomato-info` for full odds · Controls close after 2m idle.",
        ));
    } else {
        children.push(text(
            "-# Use `/tomato @member` to throw · `/tomato-shop` or `/lootbox` to restock.",
        ));
    }

    Ok(vec![container(Color::DARK_GREEN, children)])
}

/// Check your interactive V2 tomato bag with quick lootbox opening and instant shop browsing.
#[poise::command(slash_command, guild_only)]
pub async fn inventory(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;

    let uid = ctx.author().id.get();
    let display_name = invoker_display_name(ctx).await;
    let avatar_url = ctx
        .author_member()
        .await
        .map(|m| m.face())
        .unwrap_or_else(|| ctx.author().face());

    let inv_id = ctx.id();
    let bag_btns = BagButtons {
        open_box: format!("tbag_box_{inv_id}"),
        open_shop: format!("tbag_shop_{inv_id}"),
        claim_starter: format!("tbag_claim_{inv_id}"),
    };
    let shop_ids = ShopButtonIds {
        buy_umbrella: format!("tbag_s_umb_{inv_id}"),
        buy_pack: format!("tbag_s_pack_{inv_id}"),
        buy_mystery: format!("tbag_s_mys_{inv_id}"),
        buy_lootbox: format!("tbag_s_box_{inv_id}"),
        back_to_bag: Some(format!("tbag_back_{inv_id}")),
    };

    let state = ctx.data();
    let initial = render_bag_card(
        &state.pool,
        uid,
        &display_name,
        &avatar_url,
        None,
        Some(&bag_btns),
    )
    .await?;
    send_v2_deferred(ctx, initial, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let all_ids = [
        bag_btns.open_box.clone(),
        bag_btns.open_shop.clone(),
        bag_btns.claim_starter.clone(),
        shop_ids.buy_umbrella.clone(),
        shop_ids.buy_pack.clone(),
        shop_ids.buy_mystery.clone(),
        shop_ids.buy_lootbox.clone(),
        shop_ids.back_to_bag.clone().unwrap_or_default(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| all_ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut in_shop = false;
    let mut banner: Option<String> = None;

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
                "Run `/inventory` to open your own tomato bag!",
            );
            continue;
        }

        let cid = comp.data.custom_id.as_str();
        if cid == bag_btns.open_shop {
            in_shop = true;
            banner = None;
        } else if shop_ids.back_to_bag.as_deref() == Some(cid) {
            in_shop = false;
            banner = None;
        } else if cid == bag_btns.claim_starter {
            banner = Some(
                match db::tomato::claim_starter_tomatoes(&state.pool, uid).await {
                    Ok(true) => {
                        format!("🍅 Claimed **5 Regular Tomatoes + {STARTER_COINS} coins**!")
                    }
                    Ok(false) => "You already claimed your starter pack.".to_string(),
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Failed to claim starter pack from bag");
                        "⚠️ Could not claim starter pack—please try again.".to_string()
                    }
                },
            );
        } else if cid == bag_btns.open_box {
            let roll = roll_unit();
            banner = Some(
                match db::tomato::purchase_lootboxes_with_pity(
                    &state.pool,
                    uid,
                    LOOTBOX_COST,
                    &[roll],
                )
                .await
                {
                    Ok(LootboxRollResult::Purchased {
                        items,
                        new_balance,
                        new_pity,
                    }) => {
                        let (name, _) = items.first().copied().unwrap_or(("Regular Tomato", 1));
                        let kind = TomatoKind::from_item_name(name);
                        let emoji = kind.map(|k| k.emoji()).unwrap_or("🍅");
                        let rarity = kind.map(|k| k.rarity_label()).unwrap_or("Item");
                        format!(
                            "🎁 Pulled {emoji} **{name}** *({rarity})*! Balance: **{new_balance}c** · Pity: **{new_pity}/{GOLDEN_PITY_THRESHOLD}**"
                        )
                    }
                    Ok(LootboxRollResult::InsufficientFunds { current_balance }) => format!(
                        "💸 Need **{LOOTBOX_COST}c** for a lootbox (you have **{current_balance}c**)."
                    ),
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Failed to open lootbox from bag");
                        "⚠️ Could not open lootbox—please try again.".to_string()
                    }
                },
            );
        } else {
            match execute_shop_action(&state.pool, uid, cid, &shop_ids).await {
                Ok(Some(shop_msg)) => banner = Some(shop_msg),
                Ok(None) => {}
                Err(err) => {
                    warn!(user_id = uid, error = %err, "Failed to execute shop action from bag");
                    banner = Some(
                        "⚠️ Something went wrong with that purchase—please try again.".to_string(),
                    );
                }
            }
        }

        let rendered = if in_shop {
            render_shop_card(&state.pool, uid, banner.as_deref(), Some(&shop_ids)).await
        } else {
            render_bag_card(
                &state.pool,
                uid,
                &display_name,
                &avatar_url,
                banner.as_deref(),
                Some(&bag_btns),
            )
            .await
        };
        match rendered {
            Ok(components) => {
                let _ = update_v2_component(
                    ctx.http(),
                    &comp,
                    components,
                    CreateAllowedMentions::new(),
                )
                .await;
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to render tomato bag/shop card");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Database error refreshing your bag; please try again.",
                );
            }
        }
    }

    let final_card = if in_shop {
        render_shop_card(&state.pool, uid, banner.as_deref(), None).await
    } else {
        render_bag_card(
            &state.pool,
            uid,
            &display_name,
            &avatar_url,
            banner.as_deref(),
            None,
        )
        .await
    };
    if let Ok(components) = final_card {
        edit_v2_deferred(ctx, components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
