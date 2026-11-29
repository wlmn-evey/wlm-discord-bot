use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, Member,
};

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    CoinTransferResult, DAILY_COOLDOWN_HOURS, DailyClaimResult, GOLDEN_PITY_THRESHOLD,
    LootboxRollResult, STARTER_COINS,
};

use super::lootbox::{render_lootbox_reveal_card, render_pity_bar, roll_and_sort_lootboxes};
use super::{
    LOOTBOX_COST, TomatoKind, ensure_configured_guild, reject_with_cooldown_refund, roll_range,
    roll_unit,
};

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

/// Claim your starter pack of 5 Regular Tomatoes + 50 Tomato Coins.
#[poise::command(slash_command, guild_only)]
pub async fn claim(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let claimed =
        db::tomato::claim_starter_tomatoes(&ctx.data().pool, ctx.author().id.get()).await?;
    let card = if claimed {
        vec![container(
            Color::DARK_GREEN,
            vec![
                text("## 🍅 Starter Pack Claimed!"),
                divider(),
                text(format!(
                    "You got **5× Regular Tomatoes** and **{STARTER_COINS} Tomato Coins**!"
                )),
                text(
                    "-# Check `/inventory` to see your bag, or `/tomato` to toss one at a friend.",
                ),
            ],
        )]
    } else {
        vec![container(
            Color::DARK_GREY,
            vec![
                text("## 🍅 Starter Pack Already Claimed"),
                text(
                    "You've already grabbed your starter pack! Pick up coins with `/daily`, or stock up with `/lootbox` and `/tomato-shop`.",
                ),
            ],
        )]
    };
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Claim your daily Tomato Coins (every 22h) with streak bonuses and a 7-day free lootbox!
#[poise::command(slash_command, guild_only)]
pub async fn daily(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();
    let base_roll = roll_range(75, 125);
    let bonus_roll = roll_unit();
    let outcome = db::tomato::process_daily_claim_with_bonus(
        &ctx.data().pool,
        uid,
        base_roll,
        Utc::now(),
        bonus_roll,
    )
    .await?;

    match outcome {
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
            let card = vec![container(
                Color::GOLD,
                vec![
                    text(format!(
                        "## ☀️ Daily Reward Claimed!\nYou picked up **{reward} Tomato Coins**{bonus_note}!"
                    )),
                    divider(),
                    text(format!(
                        "🔥 **Daily Streak:** Day **{streak}** *(Best: {best_streak})*\n{weekly_line}\n💰 **Balance:** **{new_balance} {bal_word}**"
                    )),
                    text(
                        "-# Spend coins in `/lootbox` or `/tomato-shop`, or check `/balance` anytime.",
                    ),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        DailyClaimResult::OnCooldown {
            next_available_unix,
            ..
        } => {
            let card = vec![container(
                Color::DARK_GREY,
                vec![
                    text("## ⏳ Daily Reward Cooling Down"),
                    text(format!(
                        "You can grab your next daily reward **<t:{next_available_unix}:R>**."
                    )),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
    }
    Ok(())
}

async fn render_balance_card<'a>(
    pool: &sqlx::SqlitePool,
    uid: u64,
    controls: Option<(&str, &str)>,
) -> Result<(Vec<CreateComponent<'a>>, i64, bool), BotError> {
    let now = Utc::now();
    let stats = db::tomato::get_stats(pool, uid).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let streak = stats
        .as_ref()
        .map(|s| s.effective_daily_streak(now))
        .unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let can_buy = coins / LOOTBOX_COST;
    let lootbox_hint = if can_buy > 0 {
        let box_word = if can_buy == 1 { "lootbox" } else { "lootboxes" };
        format!("Enough for **{can_buy}** {box_word}, or browse `/tomato-shop`.")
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
            "## 💰 Tomato Wallet\n**{coins} {coin_word}** · {lootbox_hint}"
        )),
        divider(),
        text(format!(
            "⏰ {daily_status}\n🔥 **Daily Streak:** Day **{streak}**\n✨ **Golden Pity:** `{pity_bar}` **{pity}/{GOLDEN_PITY_THRESHOLD}**"
        )),
    ];

    if let Some((daily_id, box_id)) = controls {
        let mut btns = Vec::new();
        if daily_ready {
            btns.push(
                CreateButton::new(daily_id.to_string())
                    .label("Claim Daily")
                    .emoji(unicode_emoji("☀️"))
                    .style(ButtonStyle::Success),
            );
        }
        if coins >= LOOTBOX_COST {
            btns.push(
                CreateButton::new(box_id.to_string())
                    .label(format!("Open 1 Lootbox ({LOOTBOX_COST}c)"))
                    .emoji(unicode_emoji("🎁"))
                    .style(ButtonStyle::Primary),
            );
        }
        if !btns.is_empty() {
            children.push(divider());
            children.push(button_row(btns));
            children.push(text("-# Buttons expire after 2m."));
        }
    } else {
        children.push(text(
            "-# Run `/balance` again for quick actions, or `/inventory` to see your bag.",
        ));
    }

    Ok((vec![container(Color::GOLD, children)], coins, daily_ready))
}

/// Check your Tomato Coin balance, daily streak, and Golden pity progress.
#[poise::command(slash_command, guild_only)]
pub async fn balance(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;

    let uid = ctx.author().id.get();
    let inv_id = ctx.id();
    let daily_id = format!("bal_daily_{inv_id}");
    let box_id = format!("bal_lbox_{inv_id}");
    let box5_id = format!("bal_lbox5_{inv_id}");
    let back_id = format!("bal_back_{inv_id}");
    let state = ctx.data();

    let (card, coins, daily_ready) =
        render_balance_card(&state.pool, uid, Some((&daily_id, &box_id))).await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    if !daily_ready && coins < LOOTBOX_COST {
        return Ok(());
    }

    let caller_id = ctx.author().id;
    let ids = [
        daily_id.clone(),
        box_id.clone(),
        box5_id.clone(),
        back_id.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    struct LastWalletReveal {
        qty: i64,
        items: Vec<(&'static str, i64)>,
        balance: i64,
        pity: i64,
    }
    let mut last_reveal: Option<LastWalletReveal> = None;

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
                "Run `/balance` to check your own wallet!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == back_id {
            match render_balance_card(&state.pool, uid, Some((&daily_id, &box_id))).await {
                Ok((updated, coins_now, daily_ready_now)) => {
                    last_reveal = None;
                    let _ = update_v2_component(
                        ctx.http(),
                        &comp,
                        updated,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                    if !daily_ready_now && coins_now < LOOTBOX_COST {
                        break;
                    }
                }
                Err(_) => {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Couldn't load your wallet right now. Try again in a moment!",
                    );
                }
            }
        } else if cid == daily_id {
            let outcome = db::tomato::process_daily_claim_with_bonus(
                &state.pool,
                uid,
                roll_range(75, 125),
                Utc::now(),
                roll_unit(),
            )
            .await;
            let notice = match outcome {
                Ok(DailyClaimResult::Claimed {
                    reward,
                    streak,
                    weekly_bonus_item,
                    ..
                }) => match weekly_bonus_item {
                    Some(item) => format!(
                        "☀️ Claimed **{reward} coins** (Day {streak}) + **7-Day Bonus {item}**!"
                    ),
                    None => format!("☀️ Claimed **{reward} coins** (Day {streak} streak)!"),
                },
                Ok(DailyClaimResult::OnCooldown {
                    next_available_unix,
                    ..
                }) => format!("⏳ Daily reward is ready again <t:{next_available_unix}:R>."),
                Err(_) => "Couldn't claim your daily right now. Try again in a moment!".into(),
            };
            spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, notice);
            if let Ok((updated, _, _)) =
                render_balance_card(&state.pool, uid, Some((&daily_id, &box_id))).await
            {
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
        } else if cid == box_id || cid == box5_id {
            let qty = if cid == box5_id { 5 } else { 1 };
            match roll_and_sort_lootboxes(&state.pool, uid, qty).await {
                Ok(LootboxRollResult::Purchased {
                    items,
                    new_balance,
                    new_pity,
                }) => {
                    let reveal = render_lootbox_reveal_card(
                        qty,
                        &items,
                        new_balance,
                        new_pity,
                        Some((&box_id, &box5_id, Some(&back_id))),
                    );
                    last_reveal = Some(LastWalletReveal {
                        qty,
                        items,
                        balance: new_balance,
                        pity: new_pity,
                    });
                    let _ = update_v2_component(
                        ctx.http(),
                        &comp,
                        reveal,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                }
                Ok(LootboxRollResult::InsufficientFunds { current_balance }) => {
                    let cost = qty * LOOTBOX_COST;
                    let box_word = if qty == 1 { "lootbox" } else { "lootboxes" };
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        format!(
                            "Not enough coins! Opening {qty} {box_word} costs **{cost} coins**, and you have **{current_balance}**."
                        ),
                    );
                    if let Ok((updated, _, _)) =
                        render_balance_card(&state.pool, uid, Some((&daily_id, &box_id))).await
                    {
                        last_reveal = None;
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
                }
                Err(_) => {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Couldn't open a lootbox right now. Try again in a moment!",
                    );
                }
            }
        }
    }

    if let Some(rev) = last_reveal {
        let final_card =
            render_lootbox_reveal_card(rev.qty, &rev.items, rev.balance, rev.pity, None);
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    } else if let Ok((final_card, _, _)) = render_balance_card(&state.pool, uid, None).await {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

/// Gift Tomato Coins to another member.
#[poise::command(slash_command, guild_only, user_cooldown = 5)]
pub async fn give(
    ctx: BotContext<'_>,
    #[description = "Who to send coins to"] recipient: Member,
    #[description = "How many Tomato Coins to send"]
    #[min = 1]
    #[max = 1_000_000]
    amount: i64,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    if recipient.user.id == ctx.author().id {
        return reject_with_cooldown_refund(ctx, "You can't send coins to yourself!").await;
    }
    if recipient.user.bot() {
        return reject_with_cooldown_refund(ctx, "Bots don't need Tomato Coins!").await;
    }

    let pool = &ctx.data().pool;
    if db::tomato::get_stats(pool, ctx.author().id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` first to jump back in!",
        )
        .await;
    }
    if db::tomato::get_stats(pool, recipient.user.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of the Tomato Game.",
                recipient.display_name()
            ),
        )
        .await;
    }

    let sender_name = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).and_then(|g| {
                g.members
                    .get(&ctx.author().id)
                    .map(|m| m.display_name().to_string())
            })
        })
        .unwrap_or_else(|| ctx.author().display_name().to_string());

    match db::tomato::transfer_coins(pool, ctx.author().id.get(), recipient.user.id.get(), amount)
        .await?
    {
        CoinTransferResult::Transferred { .. } => {
            ctx.defer().await?;
            let coin_word = if amount == 1 { "Coin" } else { "Coins" };
            let card = vec![container(
                Color::GOLD,
                vec![text(format!(
                    "### 💸 Coin Gift!\n**{sender_name}** sent **{amount} Tomato {coin_word}** to <@{}>!",
                    recipient.user.id.get()
                ))],
            )];
            send_v2_deferred(
                ctx,
                card,
                CreateAllowedMentions::new().users(vec![recipient.user.id]),
            )
            .await?;
        }
        CoinTransferResult::InsufficientFunds { sender_balance } => {
            return reject_with_cooldown_refund(
                ctx,
                format!("Not enough coins! You have **{sender_balance} Tomato Coins** right now."),
            )
            .await;
        }
    }
    Ok(())
}
