use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, Member};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    CoinTransferResult, DAILY_COOLDOWN_HOURS, DailyClaimResult, GOLDEN_PITY_THRESHOLD,
    LootboxRollResult, STARTER_COINS,
};

use super::{
    DODGE_COINS, LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_range, roll_unit,
};

/// See Tomato Game rules, items, streaks, duels, and lootbox odds
#[poise::command(slash_command, guild_only, rename = "tomato-info")]
pub async fn tomato_info(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    let embed = CreateEmbed::new()
        .title("🍅 Tomato Game Guide")
        .description(
            "Toss tomatoes at friends, pull off lightning-fast **Perfect Catches**, start live **Throw Back!** food fights, and face off in **High-Noon Duels**!",
        )
        .color(Color::RED)
        .field(
            "Getting Started & Earning Coins",
            format!(
                "• `/claim` · Free starter pack: **5 Regular Tomatoes + {STARTER_COINS} coins**\n\
                 • `/daily` · **75–125 coins** every {DAILY_COOLDOWN_HOURS}h + **+10/day streak bonus** (up to +100, 48h grace) & a **free bonus lootbox every 7 days!**\n\
                 • Chatting (5+ words, 45s cooldown) drops **15–35 coins** or a free lootbox every 15–30 messages!"
            ),
            false,
        )
        .field(
            format!(
                "Lootboxes (`/lootbox` · {LOOTBOX_COST} coins, Golden guaranteed every {GOLDEN_PITY_THRESHOLD})"
            ),
            "• **55%** 🍅 Regular Tomato (8s dodge, +15 coins on hit)\n\
             • **22%** 🤢 Rotten Tomato (5s dodge, 10% backfire, +25 coins)\n\
             • **11%** 🌶️ Spicy Tomato (4s dodge, +35 coins)\n\
             • **7%** 🎲 Mystery Tomato (7s dodge, 5 chaotic wildcard outcomes!)\n\
             • **5%** ✨ Golden Tomato (8s dodge, +75 coins)",
            false,
        )
        .field(
            "Reflexes, Streaks & Shop",
            format!(
                "• **⚡ Perfect Catch (≤1.75s):** Snatch an incoming tomato out of mid-air and **keep it in your bag**!\n\
                 • **💨 Dodge:** Earn **+{DODGE_COINS} coins** and build your Dodge Streak.\n\
                 • **🔥 Hot-Hand Streak:** 3+ consecutive hits earn **+5 to +25 bonus coins**!\n\
                 • **🍅 Throw Back!:** Click the button after any throw to launch an instant food-fight volley.\n\
                 • **☂️ `/tomato-shop`:** Buy **Tomato Umbrellas** (passive splat block), Regular 3-Packs, or Mystery Tomatoes.\n\
                 • **🤠 `/tomato-duel`:** Quick-draw showdown with optional coin wagers!"
            ),
            false,
        )
        .footer(CreateEmbedFooter::new(
            "Use /inventory, /balance, /tomatostats, /give, /tomatoleaderboard, and /tomato-optout",
        ));

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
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
    let msg = if claimed {
        format!(
            "🍅 You got **5 Regular Tomatoes** and **{STARTER_COINS} Tomato Coins**! Check `/inventory` to see your bag or `/tomato` to toss one."
        )
    } else {
        "You already claimed your starter pack! Grab coins with `/daily`, or stock up with `/lootbox` and `/tomato-shop`.".to_string()
    };
    ctx.say(msg).await?;
    Ok(())
}

/// Claim your daily Tomato Coins (every 22h) with streak bonuses and a 7-day free lootbox!
#[poise::command(slash_command, guild_only)]
pub async fn daily(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let base_roll = roll_range(75, 125);
    let bonus_roll = roll_unit();
    let outcome = db::tomato::process_daily_claim_with_bonus(
        &ctx.data().pool,
        ctx.author().id.get(),
        base_roll,
        Utc::now(),
        bonus_roll,
    )
    .await?;

    let msg = match outcome {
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
            let weekly_note = match weekly_bonus_item {
                Some(item) => {
                    let emoji = TomatoKind::from_item_name(item)
                        .map(|k| k.emoji())
                        .unwrap_or("🍅");
                    format!(
                        "\n🎁 **7-Day Streak Milestone!** You scored a free bonus lootbox containing {emoji} **{item}**!"
                    )
                }
                None => {
                    let days_left = 7 - (streak % 7);
                    format!(" · {days_left}d until free bonus box")
                }
            };
            format!(
                "🎉 You got **{reward} Tomato Coins**{bonus_note}!\n\
                 🔥 Daily Streak: **Day {streak}** (Best: {best_streak}){weekly_note}\n\
                 💰 New balance: **{new_balance} coins**."
            )
        }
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

/// Check your Tomato Coin balance, daily streak, and Golden pity progress.
#[poise::command(slash_command, guild_only)]
pub async fn balance(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let now = Utc::now();
    let stats = db::tomato::get_stats(&ctx.data().pool, ctx.author().id.get()).await?;
    let coins = stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let streak = stats
        .as_ref()
        .map(|s| s.effective_daily_streak(now))
        .unwrap_or(0);
    let pity = stats.as_ref().map(|s| s.lootbox_pity).unwrap_or(0);
    let can_buy = coins / LOOTBOX_COST;
    let lootbox_hint = if can_buy > 0 {
        let box_word = if can_buy == 1 { "lootbox" } else { "lootboxes" };
        format!("Enough for **{can_buy}** {box_word} with `/lootbox`, or check out `/tomato-shop`.")
    } else {
        format!("Lootboxes cost {LOOTBOX_COST} coins. Run `/daily` or dodge tomatoes to earn more!")
    };
    let daily_status = match stats
        .as_ref()
        .and_then(|s| s.last_daily_claim.as_deref())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
    {
        Some(last) => {
            let next_at = last.with_timezone(&Utc) + chrono::Duration::hours(DAILY_COOLDOWN_HOURS);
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
                "💰 You have **{coins} Tomato Coins**. {lootbox_hint}\n\
                 ⏰ {daily_status} · 🔥 Streak: **Day {streak}** · ✨ Golden Pity: **{pity}/{GOLDEN_PITY_THRESHOLD}**"
            ))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Open tomato lootboxes (100 coins each, Golden guaranteed every 15!)
#[poise::command(slash_command, guild_only, user_cooldown = 3)]
pub async fn lootbox(
    ctx: BotContext<'_>,
    #[description = "Number of lootboxes to open (1–25, defaults to 1)"]
    #[min = 1]
    #[max = 25]
    count: Option<i64>,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let qty = count.unwrap_or(1).clamp(1, 25);
    let total_cost = qty * LOOTBOX_COST;
    let rolls: Vec<f64> = (0..qty).map(|_| roll_unit()).collect();

    let result = db::tomato::purchase_lootboxes_with_pity(
        &ctx.data().pool,
        ctx.author().id.get(),
        LOOTBOX_COST,
        &rolls,
    )
    .await?;

    match result {
        LootboxRollResult::Purchased {
            mut items,
            new_balance,
            new_pity,
        } => {
            items.sort_by(|a, b| {
                let ra = TomatoKind::from_item_name(a.0)
                    .map(|k| k.rarity_rank())
                    .unwrap_or(0);
                let rb = TomatoKind::from_item_name(b.0)
                    .map(|k| k.rarity_rank())
                    .unwrap_or(0);
                rb.cmp(&ra).then_with(|| a.0.cmp(b.0))
            });

            let best_kind = items
                .first()
                .and_then(|(name, _)| TomatoKind::from_item_name(name))
                .unwrap_or(TomatoKind::Regular);

            let title = if qty == 1 {
                format!("🎁 Lootbox Opened ({}!)", best_kind.rarity_label())
            } else {
                format!("🎁 Opened {qty} Lootboxes!")
            };

            let desc = items
                .iter()
                .map(|(name, n)| {
                    let kind = TomatoKind::from_item_name(name);
                    let emoji = kind.map(|k| k.emoji()).unwrap_or("🍅");
                    let rarity = kind.map(|k| k.rarity_label()).unwrap_or("Item");
                    format!("{emoji} **{n}× {name}** *({rarity})*")
                })
                .collect::<Vec<_>>()
                .join("\n");

            let embed = CreateEmbed::new()
                .title(title)
                .description(desc)
                .color(best_kind.embed_color())
                .footer(CreateEmbedFooter::new(format!(
                    "✨ Golden Pity: {new_pity}/{GOLDEN_PITY_THRESHOLD} · Remaining balance: {new_balance} coins"
                )));

            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        LootboxRollResult::InsufficientFunds { current_balance } => {
            let box_word = if qty == 1 { "lootbox" } else { "lootboxes" };
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "Not enough coins! Opening {qty} {box_word} costs **{total_cost} coins**, and you have **{current_balance}**."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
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
        ctx.send(
            poise::CreateReply::default()
                .content("You can't send coins to yourself!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if recipient.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't need Tomato Coins!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let pool = &ctx.data().pool;
    if db::tomato::get_stats(pool, ctx.author().id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        ctx.send(
            poise::CreateReply::default()
                .content("You're opted out of the Tomato Game. Run `/tomato-optout` first to jump back in!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if db::tomato::get_stats(pool, recipient.user.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🛡️ **{}** has opted out of the Tomato Game.",
                    recipient.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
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
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "💸 **{sender_name}** sent **{amount} Tomato Coins** to <@{}>!",
                        recipient.user.id.get(),
                    ))
                    .allowed_mentions(CreateAllowedMentions::new().users(vec![recipient.user.id])),
            )
            .await?;
        }
        CoinTransferResult::InsufficientFunds { sender_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "Not enough coins! You have **{sender_balance} Tomato Coins** right now."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}
