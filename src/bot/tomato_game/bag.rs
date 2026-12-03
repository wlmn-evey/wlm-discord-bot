use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent,
};
use tracing::warn;

use crate::bot::levels::format_with_commas;
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, section_thumb,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    BASIL_BUFF_MAX_CHARGES, DAILY_COOLDOWN_HOURS, DailyClaimResult, GOLDEN_PITY_THRESHOLD,
    ITEM_FRESH_BASIL, ITEM_TOMATO_UMBRELLA, LootboxRollResult, STARTER_COINS,
};

use super::shop::{ShopButtonIds, execute_shop_action, render_shop_card};
use super::{LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_range, roll_unit};

pub(super) struct BagButtons {
    pub open_box: String,
    pub open_shop: String,
    pub claim_daily: String,
    pub claim_starter: String,
}

pub(super) async fn render_bag_card<'a>(
    pool: &sqlx::PgPool,
    scope_key: &str,
    uid: u64,
    display_name: &str,
    avatar_url: &str,
    banner: Option<&str>,
    buttons: Option<&BagButtons>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let now = Utc::now();
    let inv = db::tomato::get_inventory(pool, scope_key, uid).await?;
    let stats = db::tomato::get_stats(pool, scope_key, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let streak = stats
        .as_ref()
        .map(|s| s.effective_daily_streak(now))
        .unwrap_or(0);
    let claimed_starter = stats.as_ref().is_some_and(|s| s.claimed_starter);
    let daily_ready = stats
        .as_ref()
        .and_then(|s| s.last_daily_claim.as_deref())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .is_none_or(|last| {
            last.with_timezone(&Utc) + chrono::Duration::hours(DAILY_COOLDOWN_HOURS) <= now
        });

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
            } else if item.item_name == ITEM_FRESH_BASIL {
                "🌿"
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
                "Empty! Hit **Claim Free Starter** below for **5 Regular Tomatoes + 2 Fresh Basil + {STARTER_COINS} coins**."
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
        "None yet. Claim `/daily` for **🌿 Fresh Basil** or grab a **☂️ Tomato Umbrella** in the shop!".to_string()
    } else {
        gear.join("\n")
    };

    let buff_charges = stats.as_ref().map(|s| s.basil_buff_charges).unwrap_or(0);
    let buff_tag = if buff_charges > 0 {
        format!(" · 🌿 Buff **{buff_charges}/{BASIL_BUFF_MAX_CHARGES}**")
    } else {
        String::new()
    };
    let coin_word = if coins == 1 { "Coin" } else { "Coins" };
    let mut header_lines = vec![
        format!("## 🎒 {display_name}'s Tomato Bag"),
        format!(
            "💰 **{} {coin_word}** · ✨ Pity **{pity}/{GOLDEN_PITY_THRESHOLD}** · 🔥 Streak **Day {streak}**{buff_tag}",
            format_with_commas(coins)
        ),
    ];
    if let Some(note) = banner {
        header_lines.push(format!("> {note}"));
    }

    let mut children = vec![
        section_thumb(header_lines, avatar_url, Some("Player avatar".into())),
        divider(),
        text(format!("**🍅 Throwables**\n{throwable_text}")),
        text(format!("**🌿 Herbs & Gear**\n{gear_text}")),
    ];

    if let Some(btns) = buttons {
        let mut row = vec![
            CreateButton::new(btns.open_box.clone())
                .label(format!("Open 1 ({LOOTBOX_COST}c)"))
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
        if daily_ready {
            row.push(
                CreateButton::new(btns.claim_daily.clone())
                    .label("Claim Daily")
                    .emoji(unicode_emoji("☀️"))
                    .style(ButtonStyle::Success),
            );
        }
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
            "-# Use `/tomato @member` to throw · `/give` to gift coins or items · Buttons expire after 2m.",
        ));
    } else {
        children.push(text(
            "-# Use `/tomato @member` to throw · `/tomato-shop` or `/lootbox` to restock.",
        ));
    }

    Ok(vec![container(Color::DARK_GREEN, children)])
}

/// Shared connected Bag ↔ Shop interactive hub used by `/inventory`, `/tomato-shop`, `/claim`,
/// and `/daily` (assumes `ctx.defer_ephemeral().await` has already been called).
pub(super) async fn run_bag_or_shop_hub(
    ctx: BotContext<'_>,
    gid: u64,
    start_in_shop: bool,
    initial_banner: Option<String>,
) -> Result<(), BotError> {
    let uid = ctx.author().id.get();
    let display_name = invoker_display_name(ctx).await;
    let avatar_url = ctx
        .author_member()
        .await
        .map(|m| m.face())
        .unwrap_or_else(|| ctx.author().face());

    let inv_id = ctx.id();
    let bag_btns = BagButtons {
        open_box: format!("thub_box_{inv_id}"),
        open_shop: format!("thub_shop_{inv_id}"),
        claim_daily: format!("thub_daily_{inv_id}"),
        claim_starter: format!("thub_claim_{inv_id}"),
    };
    let shop_ids = ShopButtonIds {
        buy_umbrella: format!("thub_s_umb_{inv_id}"),
        buy_pack: format!("thub_s_pack_{inv_id}"),
        buy_spicy: format!("thub_s_spi_{inv_id}"),
        buy_mystery: format!("thub_s_mys_{inv_id}"),
        buy_basil: format!("thub_s_bas_{inv_id}"),
        buy_crate: format!("thub_s_crt_{inv_id}"),
        buy_lootbox: format!("thub_s_box_{inv_id}"),
        view_bag: Some(format!("thub_bag_{inv_id}")),
    };

    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let mut in_shop = start_in_shop;
    let mut banner = initial_banner;

    let initial = if in_shop {
        render_shop_card(
            &state.pool,
            scope_key,
            uid,
            banner.as_deref(),
            Some(&shop_ids),
        )
        .await?
    } else {
        render_bag_card(
            &state.pool,
            scope_key,
            uid,
            &display_name,
            &avatar_url,
            banner.as_deref(),
            Some(&bag_btns),
        )
        .await?
    };
    send_v2_deferred(ctx, initial, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let all_ids = [
        bag_btns.open_box.clone(),
        bag_btns.open_shop.clone(),
        bag_btns.claim_daily.clone(),
        bag_btns.claim_starter.clone(),
        shop_ids.buy_umbrella.clone(),
        shop_ids.buy_pack.clone(),
        shop_ids.buy_spicy.clone(),
        shop_ids.buy_mystery.clone(),
        shop_ids.buy_basil.clone(),
        shop_ids.buy_crate.clone(),
        shop_ids.buy_lootbox.clone(),
        shop_ids.view_bag.clone().unwrap_or_default(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| all_ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Run `/inventory` or `/tomato-shop` to open your own menu!",
            );
            continue;
        }

        let cid = comp.data.custom_id.as_str();
        let is_mutation = cid != bag_btns.open_shop && shop_ids.view_bag.as_deref() != Some(cid);
        if is_mutation
            && state
                .is_privacy_restricted(gid, uid, "game_participation")
                .await
        {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
            );
            continue;
        }
        if cid == bag_btns.open_shop {
            in_shop = true;
            banner = None;
        } else if shop_ids.view_bag.as_deref() == Some(cid) {
            in_shop = false;
            banner = None;
        } else if cid == bag_btns.claim_daily {
            banner = Some(
                match db::tomato::process_daily_claim_with_bonus(
                    &state.pool,
                    scope_key,
                    uid,
                    roll_range(75, 125),
                    Utc::now(),
                    roll_unit(),
                )
                .await
                {
                    Ok(DailyClaimResult::Claimed {
                        reward,
                        streak,
                        weekly_bonus_item,
                        ..
                    }) => match weekly_bonus_item {
                        Some(item) => format!(
                            "☀️ Claimed **+{reward}c** + **🌿 1× Fresh Basil** (Day {streak}) + **7-Day Bonus {item}**!"
                        ),
                        None => format!(
                            "☀️ Claimed **+{reward}c** + **🌿 1× Fresh Basil** (Day {streak} streak)!"
                        ),
                    },
                    Ok(DailyClaimResult::OnCooldown {
                        next_available_unix,
                        ..
                    }) => format!("⏳ Daily reward is ready again <t:{next_available_unix}:R>."),
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Failed to claim daily from bag hub");
                        "⚠️ Couldn't claim your daily just now. Try again!".to_string()
                    }
                },
            );
        } else if cid == bag_btns.claim_starter {
            banner = Some(
                match db::tomato::claim_starter_tomatoes(&state.pool, scope_key, uid).await {
                    Ok(true) => {
                        format!(
                            "🍅 Claimed **5 Regular Tomatoes + 2 Fresh Basil + {STARTER_COINS} coins**!"
                        )
                    }
                    Ok(false) => "You already claimed your starter pack.".to_string(),
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Failed to claim starter pack from bag");
                        "⚠️ Couldn't claim your starter pack just now. Try again!".to_string()
                    }
                },
            );
        } else if cid == bag_btns.open_box {
            let roll = roll_unit();
            banner = Some(
                match db::tomato::purchase_lootboxes_with_pity(
                    &state.pool,
                    scope_key,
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
                            "🎁 Pulled {emoji} **{name}** *({rarity})*! Balance: **{}c** · Pity: **{new_pity}/{GOLDEN_PITY_THRESHOLD}**",
                            format_with_commas(new_balance)
                        )
                    }
                    Ok(LootboxRollResult::InsufficientFunds { current_balance }) => format!(
                        "💸 Need **{LOOTBOX_COST}c** for a lootbox (you have **{}c**).",
                        format_with_commas(current_balance)
                    ),
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Failed to open lootbox from bag");
                        "⚠️ Couldn't open that lootbox just now. Try again!".to_string()
                    }
                },
            );
        } else {
            match execute_shop_action(&state, gid, scope_key, uid, cid, &shop_ids).await {
                Ok(Some(shop_msg)) => banner = Some(shop_msg),
                Ok(None) => {}
                Err(err) => {
                    warn!(user_id = uid, error = %err, "Failed to execute shop action from hub");
                    banner =
                        Some("⚠️ Something went wrong with that purchase. Try again!".to_string());
                }
            }
        }

        let rendered = if in_shop {
            render_shop_card(
                &state.pool,
                scope_key,
                uid,
                banner.as_deref(),
                Some(&shop_ids),
            )
            .await
        } else {
            render_bag_card(
                &state.pool,
                scope_key,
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
                if update_v2_component(
                    ctx.http(),
                    &comp,
                    components.clone(),
                    CreateAllowedMentions::new(),
                )
                .await
                .is_err()
                {
                    edit_v2_deferred(ctx, components, CreateAllowedMentions::new()).await;
                }
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to render tomato bag/shop card");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't refresh right now. Try again in a second!",
                );
            }
        }
    }

    let final_card = if in_shop {
        render_shop_card(&state.pool, scope_key, uid, banner.as_deref(), None).await
    } else {
        render_bag_card(
            &state.pool,
            scope_key,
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

/// Check your tomato bag, claim daily coins, open lootboxes, or browse the shop
#[poise::command(slash_command, guild_only)]
pub async fn inventory(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    if ctx
        .data()
        .is_privacy_restricted(gid, ctx.author().id.get(), "game_participation")
        .await
    {
        ctx.say(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
        )
        .await?;
        return Ok(());
    }
    run_bag_or_shop_hub(ctx, gid, false, None).await
}
