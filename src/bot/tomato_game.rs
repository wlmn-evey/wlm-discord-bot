use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateMessage, Member, Message, ReactionType,
};
use tracing::{info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    CoinTransferResult, DailyClaimResult, LootboxPurchaseResult, TomatoStatField,
};
use crate::state::AppState;

const LOOTBOX_COST: i64 = 100;
const GOLDEN_BONUS_COINS: i64 = 25;
const TOMATO_MSG_COOLDOWN_SECS: u64 = 45;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum TomatoChoice {
    #[name = "Regular Tomato"]
    Regular,
    #[name = "Rotten Tomato"]
    Rotten,
    #[name = "Golden Tomato"]
    Golden,
}

impl TomatoChoice {
    pub fn as_str(&self) -> &'static str {
        match self {
            TomatoChoice::Regular => "Regular Tomato",
            TomatoChoice::Rotten => "Rotten Tomato",
            TomatoChoice::Golden => "Golden Tomato",
        }
    }
}

/// Deterministic weighted roll mapper: 70% Regular, 25% Rotten, 5% Golden.
pub fn roll_lootbox_from_unit(roll: f64) -> &'static str {
    if roll < 0.70 {
        "Regular Tomato"
    } else if roll < 0.95 {
        "Rotten Tomato"
    } else {
        "Golden Tomato"
    }
}

fn roll_lootbox_item() -> &'static str {
    let mut rng = rand::rng();
    roll_lootbox_from_unit(rng.random::<f64>())
}

fn roll_range(min: i64, max: i64) -> i64 {
    let mut rng = rand::rng();
    rng.random_range(min..=max)
}

fn roll_chance(probability: f64) -> bool {
    let mut rng = rand::rng();
    rng.random::<f64>() < probability
}

/// Claim your starter pack of 5 Regular Tomatoes.
#[poise::command(slash_command, guild_only)]
pub async fn claim(ctx: BotContext<'_>) -> Result<(), BotError> {
    let claimed =
        db::tomato::claim_starter_tomatoes(&ctx.data().pool, ctx.author().id.get()).await?;
    let msg = if claimed {
        "You received 5 Regular Tomatoes! Use `/inventory` to see them."
    } else {
        "You have already claimed your starter pack."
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
            "🎉 You received {reward} Tomato Coins! Your new balance is {new_balance} coins."
        ),
        DailyClaimResult::OnCooldown { hours, minutes } => {
            format!("⏳ You can claim again in {hours}h {minutes}m.")
        }
    };

    ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
        .await?;
    Ok(())
}

/// Check your Tomato Coin balance.
#[poise::command(slash_command, guild_only)]
pub async fn balance(ctx: BotContext<'_>) -> Result<(), BotError> {
    let coins = db::tomato::get_stats(&ctx.data().pool, ctx.author().id.get())
        .await?
        .map(|s| s.coins)
        .unwrap_or(0);
    ctx.send(
        poise::CreateReply::default()
            .content(format!("💰 You have {coins} Tomato Coins."))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Buy a tomato lootbox for 100 Tomato Coins.
#[poise::command(slash_command, guild_only, user_cooldown = 3)]
pub async fn lootbox(ctx: BotContext<'_>) -> Result<(), BotError> {
    let chosen_item = roll_lootbox_item();
    let result = db::tomato::purchase_lootbox(
        &ctx.data().pool,
        ctx.author().id.get(),
        LOOTBOX_COST,
        chosen_item,
    )
    .await?;

    match result {
        LootboxPurchaseResult::Purchased { new_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "You open the lootbox and find... a **{chosen_item}**! It has been added to your inventory. (Remaining balance: {new_balance} coins)"
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await?;
        }
        LootboxPurchaseResult::InsufficientFunds { current_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "You don't have enough coins! A lootbox costs {LOOTBOX_COST} coins (you have {current_balance})."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}

/// Check your tomato inventory.
#[poise::command(slash_command, guild_only)]
pub async fn inventory(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let inv = db::tomato::get_inventory(&ctx.data().pool, ctx.author().id.get()).await?;

    let description = if inv.is_empty() {
        "Your inventory is empty. Use `/claim` to get some starter tomatoes!".to_string()
    } else {
        inv.iter()
            .map(|item| format!("- **{}**: {}", item.item_name, item.quantity))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("{}'s Inventory", ctx.author().display_name()))
        .description(description)
        .color(Color::DARK_GREEN);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Pelt another member with a tomato from your inventory!
#[poise::command(slash_command, guild_only, user_cooldown = 5)]
pub async fn tomato(
    ctx: BotContext<'_>,
    #[description = "Who do you want to throw a tomato at?"] target: Member,
    #[description = "Which tomato to throw? (Defaults to Regular Tomato)"] item: Option<
        TomatoChoice,
    >,
) -> Result<(), BotError> {
    let thrower = ctx.author();
    if target.user.id == thrower.id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't throw a tomato at yourself!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if target.user.bot {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't throw tomatoes at bots—they can't dodge!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let item_choice = item.unwrap_or(TomatoChoice::Regular);
    let item_name = item_choice.as_str();

    let removed =
        db::tomato::remove_from_inventory(&ctx.data().pool, thrower.id.get(), item_name, 1).await?;
    if !removed {
        ctx.send(
            poise::CreateReply::default()
                .content(format!("You don't have any '{item_name}'s to throw!"))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Rotten Tomato 10% backfire
    if matches!(item_choice, TomatoChoice::Rotten) && roll_chance(0.10) {
        db::tomato::increment_stat(
            &ctx.data().pool,
            thrower.id.get(),
            TomatoStatField::TomatoesThrown,
            1,
        )
        .await?;
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🤢 Oh no! Your {item_name} was so rotten it fell apart in your hand! You've made a mess of yourself."
                ))
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    let dodge_id = format!("tomato_dodge_{}", ctx.id());
    let button = CreateButton::new(&dodge_id)
        .label("Dodge!")
        .emoji(ReactionType::Unicode("🏃".into()))
        .style(ButtonStyle::Primary);

    let announcement = format!(
        "🍅 **{}** is throwing a **{item_name}** at **{}**! Quick, dodge it!",
        thrower.display_name(),
        target.display_name()
    );

    // Pre-register the collector stream BEFORE sending the message so instant target clicks can never be missed.
    let mut collector_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .custom_ids(vec![dodge_id])
        .timeout(Duration::from_secs(15))
        .stream();

    let reply_handle = match ctx
        .send(
            poise::CreateReply::default()
                .content(announcement)
                .components(vec![CreateActionRow::Buttons(vec![button])])
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(h) => h,
        Err(err) => {
            let _ = db::tomato::add_to_inventory(&ctx.data().pool, thrower.id.get(), item_name, 1)
                .await;
            return Err(err.into());
        }
    };

    let _ = db::tomato::increment_stat(
        &ctx.data().pool,
        thrower.id.get(),
        TomatoStatField::TomatoesThrown,
        1,
    )
    .await;

    let mut dodged = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while let Ok(Some(comp)) = tokio::time::timeout_at(deadline, collector_stream.next()).await {
        if comp.user.id != target.user.id {
            let _ = comp
                .create_response(
                    ctx.http(),
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content("This isn't for you to dodge!")
                            .ephemeral(true),
                    ),
                )
                .await;
            continue;
        }

        match comp
            .create_response(
                ctx.http(),
                CreateInteractionResponse::UpdateMessage(
                    CreateInteractionResponseMessage::new()
                        .content(format!(
                            "💨 Whoosh! **{}** dodged the tomato from **{}**!",
                            target.display_name(),
                            thrower.display_name()
                        ))
                        .components(vec![])
                        .allowed_mentions(CreateAllowedMentions::new()),
                ),
            )
            .await
        {
            Ok(()) => {
                dodged = true;
                break;
            }
            Err(err) => {
                warn!(error = %err, "Failed to update message on dodge click");
            }
        }
    }

    if dodged {
        db::tomato::increment_stat(
            &ctx.data().pool,
            target.user.id.get(),
            TomatoStatField::TomatoesDodged,
            1,
        )
        .await?;
    } else {
        db::tomato::increment_stat(
            &ctx.data().pool,
            thrower.id.get(),
            TomatoStatField::TomatoesLanded,
            1,
        )
        .await?;
        db::tomato::increment_stat(
            &ctx.data().pool,
            target.user.id.get(),
            TomatoStatField::TimesHit,
            1,
        )
        .await?;

        let mut hit_message = format!(
            "Splat! 🍅 **{}** wasn't fast enough and got hit by **{}**'s {item_name}!",
            target.display_name(),
            thrower.display_name()
        );

        match item_choice {
            TomatoChoice::Rotten => {
                hit_message.push_str("\nUgh, the smell! That's gonna leave a stain.");
            }
            TomatoChoice::Golden => {
                db::tomato::increment_stat(
                    &ctx.data().pool,
                    thrower.id.get(),
                    TomatoStatField::Coins,
                    GOLDEN_BONUS_COINS,
                )
                .await?;
                hit_message.push_str(&format!(
                    "\n✨ Shiny! **{}** earned {GOLDEN_BONUS_COINS} Tomato Coins for the successful hit!",
                    thrower.display_name()
                ));
            }
            TomatoChoice::Regular => {}
        }

        if let Err(err) = reply_handle
            .edit(
                ctx,
                poise::CreateReply::default()
                    .content(hit_message)
                    .components(vec![])
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
        {
            warn!(error = %err, "Could not edit tomato throw result message (may have been deleted)");
        }
    }

    Ok(())
}

/// View the tomato game leaderboards.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("thrown", "landed", "hit", "dodged"),
    subcommand_required
)]
pub async fn tomatoleaderboard(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Top 10 tomato throwers.
#[poise::command(slash_command, guild_only)]
pub async fn thrown(ctx: BotContext<'_>) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesThrown, "Most Tomatoes Thrown").await
}

/// Top 10 most accurate throwers.
#[poise::command(slash_command, guild_only)]
pub async fn landed(ctx: BotContext<'_>) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesLanded, "Most Tomatoes Landed").await
}

/// Top 10 most pelted members.
#[poise::command(slash_command, guild_only)]
pub async fn hit(ctx: BotContext<'_>) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TimesHit, "Most Times Hit").await
}

/// Top 10 best dodgers.
#[poise::command(slash_command, guild_only)]
pub async fn dodged(ctx: BotContext<'_>) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesDodged, "Most Tomatoes Dodged").await
}

async fn send_leaderboard(
    ctx: BotContext<'_>,
    field: TomatoStatField,
    title: &str,
) -> Result<(), BotError> {
    ctx.defer().await?;
    let board = db::tomato::get_leaderboard(&ctx.data().pool, field, 10).await?;

    let description = if board.is_empty() {
        "The leaderboard is empty! Start throwing tomatoes!".to_string()
    } else {
        board
            .iter()
            .enumerate()
            .map(|(idx, stats)| {
                let value = match field {
                    TomatoStatField::TomatoesThrown => stats.tomatoes_thrown,
                    TomatoStatField::TomatoesLanded => stats.tomatoes_landed,
                    TomatoStatField::TomatoesDodged => stats.tomatoes_dodged,
                    TomatoStatField::TimesHit => stats.times_hit,
                    TomatoStatField::Coins => stats.coins,
                };
                format!("**{}.** <@{}> - {value}", idx + 1, stats.user_id)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("🍅 {title} 🍅"))
        .description(description)
        .color(Color::RED);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// View your (or another member's) detailed Tomato Game statistics.
#[poise::command(slash_command, guild_only)]
pub async fn tomatostats(
    ctx: BotContext<'_>,
    #[description = "Member whose tomato stats to inspect (defaults to yourself)"] member: Option<
        Member,
    >,
) -> Result<(), BotError> {
    let (uid, display_name, avatar) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
        None => (
            ctx.author().id.get(),
            ctx.author().display_name().to_string(),
            ctx.author().face(),
        ),
    };

    // Read-only lookup: inspecting a bot or non-player never creates an empty player row.
    let stats = db::tomato::get_stats(&ctx.data().pool, uid).await?;
    let inv = db::tomato::get_inventory(&ctx.data().pool, uid).await?;
    let total_tomatoes: i64 = inv.iter().map(|i| i.quantity).sum();

    let (coins, thrown, landed, dodged, times_hit) = stats
        .map(|s| {
            (
                s.coins,
                s.tomatoes_thrown,
                s.tomatoes_landed,
                s.tomatoes_dodged,
                s.times_hit,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0));

    let accuracy = if thrown > 0 {
        format!("{:.1}%", (landed as f64 / thrown as f64) * 100.0)
    } else {
        "—".to_string()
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
        .field("Times Hit", times_hit.to_string(), true);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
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

    match db::tomato::transfer_coins(
        &ctx.data().pool,
        ctx.author().id.get(),
        recipient.user.id.get(),
        amount,
    )
    .await?
    {
        CoinTransferResult::Transferred { sender_balance, .. } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "💸 **{}** sent **{amount} Tomato Coins** to **{}**! (Remaining balance: {sender_balance} coins)",
                        ctx.author().display_name(),
                        recipient.display_name()
                    ))
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await?;
        }
        CoinTransferResult::InsufficientFunds { sender_balance } => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "You don't have enough coins! You currently have {sender_balance} Tomato Coins."
                    ))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}

/// Grant occasional coin or free lootbox rewards for active chatting in the configured guild (5+ words, 45s cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }
    if message.content.split_whitespace().count() < 5 {
        return;
    }

    let user_id = message.author.id.get();
    let now_inst = Instant::now();
    if let Some(last) = state.tomato_msg_cooldowns.get(&user_id)
        && now_inst.duration_since(*last) < Duration::from_secs(TOMATO_MSG_COOLDOWN_SECS)
    {
        return;
    }
    state.tomato_msg_cooldowns.insert(user_id, now_inst);

    let next_gap = roll_range(15, 30);

    let progress = match db::tomato::record_activity_message(&state.pool, user_id, next_gap).await {
        Ok(p) => p,
        Err(err) => {
            warn!(user_id, error = %err, "Failed to update tomato activity progress");
            return;
        }
    };

    if !progress.reached_milestone {
        return;
    }

    let notification = if roll_chance(0.80) {
        let reward_amount = roll_range(5, 25);
        if let Err(err) =
            db::tomato::increment_stat(&state.pool, user_id, TomatoStatField::Coins, reward_amount)
                .await
        {
            warn!(user_id, error = %err, "Failed to award milestone coins");
            return;
        }
        info!(
            user_id,
            reward_amount, "Granted tomato activity coin milestone"
        );
        format!(
            "🎉 **{}**, your activity has earned you {reward_amount} Tomato Coins!",
            message.author.display_name()
        )
    } else {
        let chosen_item = roll_lootbox_item();
        if let Err(err) = db::tomato::add_to_inventory(&state.pool, user_id, chosen_item, 1).await {
            warn!(user_id, error = %err, "Failed to award milestone lootbox");
            return;
        }
        info!(
            user_id,
            chosen_item, "Granted tomato activity lootbox milestone"
        );
        format!(
            "🎁 **{}**, your activity has earned you a free lootbox! You found a **{chosen_item}** inside!",
            message.author.display_name()
        )
    };

    match message
        .channel_id
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .content(notification)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(sent) => {
            let http = ctx.http.clone();
            let shutdown = state.shutdown.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                    _ = shutdown.cancelled() => {}
                }
                let _ = sent.delete(&http).await;
            });
        }
        Err(err) => {
            warn!(channel_id = message.channel_id.get(), error = %err, "Could not send activity reward notice");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lootbox_thresholds_match_configured_odds() {
        assert_eq!(roll_lootbox_from_unit(0.0), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.699), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.70), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.949), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.95), "Golden Tomato");
        assert_eq!(roll_lootbox_from_unit(0.999), "Golden Tomato");
    }
}
