use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent,
};

use crate::bot::levels::format_with_commas;
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    DAILY_COOLDOWN_HOURS, DailyClaimResult, GOLDEN_PITY_THRESHOLD, LootboxRollResult, STARTER_COINS,
};

use super::bag::{BagButtons, render_bag_card};
use super::lootbox::{render_lootbox_reveal_card, render_pity_bar, roll_and_sort_lootboxes};
use super::shop::{ShopButtonIds, execute_shop_action, render_shop_card};
use super::{LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_range, roll_unit};

const WALLET_IDLE_SECS: u64 = 120;

fn render_weekly_streak_bar(streak: i64) -> String {
    let day_in_cycle = if streak <= 0 {
        0
    } else {
        let rem = (streak % 7) as usize;
        if rem == 0 { 7 } else { rem }
    };
    let mut parts = Vec::with_capacity(7);
    for i in 1..=7 {
        if i == 7 {
            parts.push(if day_in_cycle == 7 { "🎁" } else { "📦" });
        } else if i <= day_in_cycle {
            parts.push("🔥");
        } else {
            parts.push("⬜");
        }
    }
    parts.join("")
}

/// Claim your starter pack of 5 Regular Tomatoes + 2 Fresh Basil + 50 Tomato Coins.
#[poise::command(slash_command, guild_only)]
pub async fn claim(ctx: BotContext<'_>) -> Result<(), BotError> {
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
        ctx.say(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
        )
        .await?;
        return Ok(());
    }
    let gcfg = state.guild_config(gid).await;
    let claimed =
        db::tomato::claim_starter_tomatoes(&state.pool, &gcfg.tomato_scope_key, uid).await?;
    let banner = if claimed {
        format!(
            "🍅 Starter Pack Claimed! You got **5× Regular Tomatoes**, **2× 🌿 Fresh Basil**, and **{STARTER_COINS} Tomato Coins**!"
        )
    } else {
        "You already claimed your starter pack! Check your bag or hop into the shop below."
            .to_string()
    };
    super::bag::run_bag_or_shop_hub(ctx, gid, false, Some(banner)).await
}

/// Claim your daily Tomato Coins (every 22h) with streak bonuses and a 7-day free lootbox!
#[poise::command(slash_command, guild_only)]
pub async fn daily(ctx: BotContext<'_>) -> Result<(), BotError> {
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
        ctx.say(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
        )
        .await?;
        return Ok(());
    }
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let base_roll = roll_range(75, 125);
    let bonus_roll = roll_unit();
    let outcome = db::tomato::process_daily_claim_with_bonus(
        &state.pool,
        scope_key,
        uid,
        base_roll,
        Utc::now(),
        bonus_roll,
    )
    .await?;

    let (title_card, initial_coins) = match outcome {
        DailyClaimResult::Claimed {
            reward,
            streak_bonus,
            new_balance,
            streak,
            best_streak,
            weekly_bonus_item,
        } => {
            let bonus_note = if streak_bonus > 0 {
                format!(" *(includes **+{streak_bonus}** streak bonus!)*")
            } else {
                String::new()
            };
            let weekly_bar = render_weekly_streak_bar(streak);
            let weekly_line = match weekly_bonus_item {
                Some(item) => {
                    let emoji = TomatoKind::from_item_name(item)
                        .map(|k| k.emoji())
                        .unwrap_or("🍅");
                    format!(
                        "🎁 **7-Day Milestone!** You scored a free bonus box with {emoji} **{item}**!"
                    )
                }
                None => {
                    let days_left = 7 - (streak % 7);
                    let day_word = if days_left == 1 { "day" } else { "days" };
                    format!("{weekly_bar} · **{days_left} {day_word}** until your free bonus box")
                }
            };
            let bal_word = if new_balance == 1 { "coin" } else { "coins" };
            let summary = format!(
                "## ☀️ Daily Reward Claimed!\nYou picked up **{reward} Tomato Coins**{bonus_note} + **🌿 1× Fresh Basil**!\n\n\
                 🔥 **Daily Streak:** Day **{streak}** *(Best: {best_streak})*\n\
                 {weekly_line}\n\
                 💰 **Balance:** **{} {bal_word}**",
                format_with_commas(new_balance)
            );
            (summary, new_balance)
        }
        DailyClaimResult::OnCooldown {
            next_available_unix,
            ..
        } => {
            let coins = db::tomato::get_stats(&state.pool, scope_key, uid)
                .await?
                .map(|s| s.coins)
                .unwrap_or(0);
            let bal_word = if coins == 1 { "coin" } else { "coins" };
            let summary = format!(
                "## ⏳ Daily Reward Cooling Down\nYou can grab your next daily reward **<t:{next_available_unix}:R>**.\n💰 **Balance:** **{} {bal_word}**",
                format_with_commas(coins)
            );
            (summary, coins)
        }
    };

    run_wallet_hub(ctx, gid, Some((title_card, initial_coins))).await
}

struct WalletIds {
    daily_id: String,
    box_id: String,
    box5_id: String,
    bag_id: String,
    shop_id: String,
    back_id: String,
    bag_btns: BagButtons,
    shop_ids: ShopButtonIds,
}

async fn render_balance_card<'a>(
    pool: &sqlx::PgPool,
    scope_key: &str,
    uid: u64,
    shared_network: Option<&str>,
    ids: Option<&WalletIds>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let now = Utc::now();
    let stats = db::tomato::get_stats(pool, scope_key, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let streak = stats
        .as_ref()
        .map(|s| s.effective_daily_streak(now))
        .unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let can_buy = coins / LOOTBOX_COST;
    let lootbox_hint = if can_buy > 0 {
        let box_word = if can_buy == 1 { "lootbox" } else { "lootboxes" };
        format!("Enough for **{can_buy}** {box_word}, or browse the shop below.")
    } else {
        format!(
            "Lootboxes cost {LOOTBOX_COST} coins. Claim `/daily` or dodge tomatoes to earn more!"
        )
    };
    let (daily_ready, daily_status) = match stats
        .as_ref()
        .and_then(|s| s.last_daily_claim.as_deref())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
    {
        Some(last) => {
            let next_at = last.with_timezone(&Utc) + chrono::Duration::hours(DAILY_COOLDOWN_HOURS);
            if next_at <= now {
                (true, "Daily reward: **Ready now!**".to_string())
            } else {
                (
                    false,
                    format!("Next daily reward **<t:{}:R>**.", next_at.timestamp()),
                )
            }
        }
        None => (true, "Daily reward: **Ready now!**".to_string()),
    };

    let pity_bar = render_pity_bar(pity);
    let coin_word = if coins == 1 {
        "Tomato Coin"
    } else {
        "Tomato Coins"
    };
    let mut children = vec![
        text(format!(
            "## 💰 Tomato Wallet\n**{} {coin_word}** · {lootbox_hint}",
            format_with_commas(coins)
        )),
        divider(),
        text(format!(
            "⏰ {daily_status}\n🔥 **Daily Streak:** Day **{streak}**\n✨ **Golden Pity:** `{pity_bar}` **{pity}/{GOLDEN_PITY_THRESHOLD}**"
        )),
    ];

    let net_suffix = shared_network
        .map(|n| format!(" · {n}"))
        .unwrap_or_default();
    if let Some(w) = ids {
        let mut btns = Vec::new();
        if daily_ready {
            btns.push(
                CreateButton::new(w.daily_id.clone())
                    .label("Claim Daily")
                    .emoji(unicode_emoji("☀️"))
                    .style(ButtonStyle::Success),
            );
        }
        if coins >= LOOTBOX_COST {
            btns.push(
                CreateButton::new(w.box_id.clone())
                    .label(format!("Open 1 ({LOOTBOX_COST}c)"))
                    .emoji(unicode_emoji("🎁"))
                    .style(ButtonStyle::Primary),
            );
        }
        btns.push(
            CreateButton::new(w.bag_id.clone())
                .label("View Bag")
                .emoji(unicode_emoji("🎒"))
                .style(ButtonStyle::Secondary),
        );
        btns.push(
            CreateButton::new(w.shop_id.clone())
                .label("Browse Shop")
                .emoji(unicode_emoji("🛒"))
                .style(ButtonStyle::Secondary),
        );
        children.push(divider());
        children.push(button_row(btns));
        children.push(text(format!("-# Buttons expire after 2m.{net_suffix}")));
    } else {
        children.push(text(format!(
            "-# Run `/balance` again for quick actions, or `/inventory` to see your bag.{net_suffix}"
        )));
    }

    Ok(vec![container(Color::GOLD, children)])
}

fn render_daily_card<'a>(
    summary: &str,
    coins: i64,
    ids: Option<&WalletIds>,
) -> Vec<CreateComponent<'a>> {
    let mut children = vec![text(summary.to_string())];
    if let Some(w) = ids {
        let mut btns = Vec::new();
        if coins >= LOOTBOX_COST {
            btns.push(
                CreateButton::new(w.box_id.clone())
                    .label(format!("Open 1 ({LOOTBOX_COST}c)"))
                    .emoji(unicode_emoji("🎁"))
                    .style(ButtonStyle::Primary),
            );
        }
        btns.push(
            CreateButton::new(w.bag_id.clone())
                .label("View Bag")
                .emoji(unicode_emoji("🎒"))
                .style(ButtonStyle::Secondary),
        );
        btns.push(
            CreateButton::new(w.shop_id.clone())
                .label("Browse Shop")
                .emoji(unicode_emoji("🛒"))
                .style(ButtonStyle::Secondary),
        );
        children.push(divider());
        children.push(button_row(btns));
        children.push(text("-# Buttons expire after 2m."));
    }
    vec![container(Color::GOLD, children)]
}

/// Check your Tomato Coin balance, daily streak, and Golden pity progress.
#[poise::command(slash_command, guild_only)]
pub async fn balance(ctx: BotContext<'_>) -> Result<(), BotError> {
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
    run_wallet_hub(ctx, gid, None).await
}

enum HubScreen {
    Wallet,
    Daily(String, i64),
    Bag(Option<String>),
    Shop(Option<String>),
    Reveal {
        qty: i64,
        items: Vec<(&'static str, i64)>,
        balance: i64,
        pity: i64,
    },
}

async fn run_wallet_hub(
    ctx: BotContext<'_>,
    gid: u64,
    initial_daily: Option<(String, i64)>,
) -> Result<(), BotError> {
    let uid = ctx.author().id.get();
    let display_name = invoker_display_name(ctx).await;
    let avatar_url = ctx
        .author_member()
        .await
        .map(|m| m.face())
        .unwrap_or_else(|| ctx.author().face());
    let inv_id = ctx.id();
    let w = WalletIds {
        daily_id: format!("bal_daily_{inv_id}"),
        box_id: format!("bal_lbox_{inv_id}"),
        box5_id: format!("bal_lbox5_{inv_id}"),
        bag_id: format!("bal_bag_{inv_id}"),
        shop_id: format!("bal_shop_{inv_id}"),
        back_id: format!("bal_back_{inv_id}"),
        bag_btns: BagButtons {
            open_box: format!("bal_b_box_{inv_id}"),
            open_shop: format!("bal_shop_{inv_id}"),
            claim_daily: format!("bal_daily_{inv_id}"),
            claim_starter: format!("bal_b_start_{inv_id}"),
        },
        shop_ids: ShopButtonIds {
            buy_umbrella: format!("bal_s_umb_{inv_id}"),
            buy_pack: format!("bal_s_pack_{inv_id}"),
            buy_spicy: format!("bal_s_spi_{inv_id}"),
            buy_mystery: format!("bal_s_mys_{inv_id}"),
            buy_basil: format!("bal_s_bas_{inv_id}"),
            buy_crate: format!("bal_s_crt_{inv_id}"),
            buy_lootbox: format!("bal_s_box_{inv_id}"),
            view_bag: Some(format!("bal_bag_{inv_id}")),
        },
    };
    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let shared_net = super::shared_network_label(&gcfg);
    let mut screen = match initial_daily {
        Some((summary, coins)) => HubScreen::Daily(summary, coins),
        None => HubScreen::Wallet,
    };

    let first_card = match &screen {
        HubScreen::Daily(summary, coins) => render_daily_card(summary, *coins, Some(&w)),
        _ => {
            render_balance_card(&state.pool, scope_key, uid, shared_net.as_deref(), Some(&w))
                .await?
        }
    };
    send_v2_deferred(ctx, first_card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let all_ids = [
        w.daily_id.clone(),
        w.box_id.clone(),
        w.box5_id.clone(),
        w.bag_id.clone(),
        w.shop_id.clone(),
        w.back_id.clone(),
        w.bag_btns.open_box.clone(),
        w.bag_btns.claim_starter.clone(),
        w.shop_ids.buy_umbrella.clone(),
        w.shop_ids.buy_pack.clone(),
        w.shop_ids.buy_spicy.clone(),
        w.shop_ids.buy_mystery.clone(),
        w.shop_ids.buy_basil.clone(),
        w.shop_ids.buy_crate.clone(),
        w.shop_ids.buy_lootbox.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| all_ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(WALLET_IDLE_SECS);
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
                "Run `/balance` or `/daily` to open your own wallet!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        let is_mutation = cid != w.back_id && cid != w.bag_id && cid != w.shop_id;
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
        if cid == w.back_id {
            screen = HubScreen::Wallet;
        } else if cid == w.bag_id {
            screen = HubScreen::Bag(None);
        } else if cid == w.shop_id {
            screen = HubScreen::Shop(None);
        } else if cid == w.bag_btns.claim_starter {
            let note = match db::tomato::claim_starter_tomatoes(&state.pool, scope_key, uid).await {
                Ok(true) => format!(
                    "🍅 Claimed **5 Regular Tomatoes + 2 Fresh Basil + {STARTER_COINS} coins**!"
                ),
                Ok(false) => "You already claimed your starter pack.".to_string(),
                Err(_) => "⚠️ Couldn't claim your starter pack right now.".to_string(),
            };
            screen = HubScreen::Bag(Some(note));
        } else if cid == w.daily_id {
            let note = match db::tomato::process_daily_claim_with_bonus(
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
                        "☀️ Claimed **{reward} coins** + **🌿 1× Fresh Basil** (Day {streak}) + **7-Day Bonus {item}**!"
                    ),
                    None => format!(
                        "☀️ Claimed **{reward} coins** + **🌿 1× Fresh Basil** (Day {streak} streak)!"
                    ),
                },
                Ok(DailyClaimResult::OnCooldown {
                    next_available_unix,
                    ..
                }) => format!("⏳ Daily reward is ready again <t:{next_available_unix}:R>."),
                Err(_) => "Couldn't claim your daily right now. Try again in a moment!".into(),
            };
            if matches!(screen, HubScreen::Bag(_)) {
                screen = HubScreen::Bag(Some(note));
            } else {
                spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, note);
                if let Ok(updated) = render_balance_card(
                    &state.pool,
                    scope_key,
                    uid,
                    shared_net.as_deref(),
                    Some(&w),
                )
                .await
                {
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
                continue;
            }
        } else if cid == w.box_id || cid == w.box5_id || cid == w.bag_btns.open_box {
            let qty = if cid == w.box5_id { 5 } else { 1 };
            match roll_and_sort_lootboxes(&state.pool, scope_key, uid, qty).await {
                Ok(LootboxRollResult::Purchased {
                    items,
                    new_balance,
                    new_pity,
                }) => {
                    screen = HubScreen::Reveal {
                        qty,
                        items,
                        balance: new_balance,
                        pity: new_pity,
                    };
                }
                Ok(LootboxRollResult::InsufficientFunds { current_balance }) => {
                    let cost = qty * LOOTBOX_COST;
                    let box_word = if qty == 1 { "lootbox" } else { "lootboxes" };
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        format!(
                            "Not enough coins! Opening {qty} {box_word} costs **{cost} coins**, and you have **{}**.",
                            format_with_commas(current_balance)
                        ),
                    );
                    continue;
                }
                Err(_) => {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Couldn't open a lootbox right now. Try again in a moment!",
                    );
                    continue;
                }
            }
        } else {
            match execute_shop_action(&state, gid, scope_key, uid, cid, &w.shop_ids).await {
                Ok(Some(shop_msg)) => {
                    screen = HubScreen::Shop(Some(shop_msg));
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to execute shop action in wallet hub");
                    screen = HubScreen::Shop(Some(
                        "Couldn't complete that purchase right now. Try again in a moment!".into(),
                    ));
                }
            }
        }

        let rendered: Result<Vec<CreateComponent<'_>>, BotError> = match &screen {
            HubScreen::Wallet => {
                render_balance_card(&state.pool, scope_key, uid, shared_net.as_deref(), Some(&w))
                    .await
            }
            HubScreen::Daily(summary, coins) => Ok(render_daily_card(summary, *coins, Some(&w))),
            HubScreen::Bag(note) => {
                render_bag_card(
                    &state.pool,
                    scope_key,
                    uid,
                    &display_name,
                    &avatar_url,
                    note.as_deref(),
                    Some(&w.bag_btns),
                )
                .await
            }
            HubScreen::Shop(note) => {
                render_shop_card(
                    &state.pool,
                    scope_key,
                    uid,
                    note.as_deref(),
                    Some(&w.shop_ids),
                )
                .await
            }
            HubScreen::Reveal {
                qty,
                items,
                balance,
                pity,
            } => Ok(render_lootbox_reveal_card(
                *qty,
                items,
                *balance,
                *pity,
                Some((&w.box_id, &w.box5_id, Some(&w.back_id), Some(&w.bag_id))),
            )),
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
                tracing::warn!(error = %err, "Failed to render wallet hub screen");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't refresh that view right now. Try again in a moment!",
                );
            }
        }
    }

    let final_card: Result<Vec<CreateComponent<'_>>, BotError> = match &screen {
        HubScreen::Wallet => {
            render_balance_card(&state.pool, scope_key, uid, shared_net.as_deref(), None).await
        }
        HubScreen::Daily(summary, coins) => Ok(render_daily_card(summary, *coins, None)),
        HubScreen::Bag(note) => {
            render_bag_card(
                &state.pool,
                scope_key,
                uid,
                &display_name,
                &avatar_url,
                note.as_deref(),
                None,
            )
            .await
        }
        HubScreen::Shop(note) => {
            render_shop_card(&state.pool, scope_key, uid, note.as_deref(), None).await
        }
        HubScreen::Reveal {
            qty,
            items,
            balance,
            pity,
        } => Ok(render_lootbox_reveal_card(
            *qty, items, *balance, *pity, None,
        )),
    };
    if let Ok(components) = final_card {
        edit_v2_deferred(ctx, components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
