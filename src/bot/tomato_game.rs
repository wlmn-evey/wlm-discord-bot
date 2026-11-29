use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, Member, Message, MessageType, Permissions,
    ReactionType,
};
use tracing::{info, warn};

use crate::bot::moderation::invoker_display_name;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    CoinTransferResult, DailyClaimResult, LootboxPurchaseResult, TomatoStatField,
};
use crate::state::AppState;

const LOOTBOX_COST: i64 = 100;
const GOLDEN_BONUS_COINS: i64 = 50;
const ROTTEN_BONUS_COINS: i64 = 15;
const TOMATO_MSG_COOLDOWN_SECS: u64 = 45;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum TomatoChoice {
    #[name = "Regular Tomato (8s dodge)"]
    Regular,
    #[name = "Rotten Tomato (5s dodge, 10% backfire, +15 coins on hit)"]
    Rotten,
    #[name = "Golden Tomato (8s dodge, +50 coins on hit)"]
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

    pub fn dodge_window_secs(&self) -> u64 {
        match self {
            TomatoChoice::Rotten => 5,
            TomatoChoice::Regular | TomatoChoice::Golden => 8,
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

    // Prevent farming unreachable targets in private channels or threads they cannot view.
    if let Some(guild_id) = ctx.guild_id() {
        let target_can_view = ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| {
                let ch = g.channels.get(&ctx.channel_id()).or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id == ctx.channel_id())
                        .and_then(|t| t.parent_id.and_then(|pid| g.channels.get(&pid)))
                })?;
                Some(
                    g.user_permissions_in(ch, &target)
                        .contains(Permissions::VIEW_CHANNEL),
                )
            })
            .unwrap_or(true);
        if !target_can_view {
            ctx.send(
                poise::CreateReply::default()
                    .content("You can't throw a tomato at someone who can't view this channel!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let item_choice = item.unwrap_or(TomatoChoice::Regular);
    let item_name = item_choice.as_str();
    let thrower_name = invoker_display_name(ctx).await;

    let removed =
        db::tomato::remove_from_inventory(&ctx.data().pool, thrower.id.get(), item_name, 1).await?;
    if !removed {
        let inv = db::tomato::get_inventory(&ctx.data().pool, thrower.id.get()).await?;
        let hint = if inv.is_empty() {
            "Your bag is empty—use `/claim` or `/lootbox` to get tomatoes!".to_string()
        } else {
            let owned = inv
                .iter()
                .map(|i| format!("{} (×{})", i.item_name, i.quantity))
                .collect::<Vec<_>>()
                .join(", ");
            format!("You currently own: {owned}.")
        };
        ctx.send(
            poise::CreateReply::default()
                .content(format!("You don't have any **{item_name}**! {hint}"))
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
                    "🤢 Oh no! **{thrower_name}**'s {item_name} was so rotten it fell apart in their hand!"
                ))
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    let dodge_secs = item_choice.dodge_window_secs();
    let deadline_unix = (Utc::now() + chrono::Duration::seconds(dodge_secs as i64)).timestamp();
    let dodge_id = format!("tomato_dodge_{}", ctx.id());
    let button = CreateButton::new(&dodge_id)
        .label("Dodge!")
        .emoji(ReactionType::Unicode("🏃".into()))
        .style(ButtonStyle::Primary);

    // Ping ONLY the target so they actually get notified in time to click Dodge!
    let announcement = format!(
        "🍅 **{thrower_name}** is throwing a **{item_name}** at <@{}>! Dodge <t:{deadline_unix}:R>!",
        target.user.id.get(),
    );

    let mut collector_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .custom_ids(vec![dodge_id])
        .timeout(Duration::from_secs(dodge_secs + 7))
        .stream();

    let reply_handle = match ctx
        .send(
            poise::CreateReply::default()
                .content(announcement)
                .components(vec![CreateActionRow::Buttons(vec![button])])
                .allowed_mentions(CreateAllowedMentions::new().users([target.user.id])),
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(dodge_secs);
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
                            "💨 Whoosh! **{}** dodged the **{item_name}** from **{thrower_name}**!",
                            target.display_name(),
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
            "Splat! 🍅 **{}** wasn't fast enough and got hit by **{thrower_name}**'s **{item_name}**!",
            target.display_name(),
        );

        match item_choice {
            TomatoChoice::Rotten => {
                db::tomato::increment_stat(
                    &ctx.data().pool,
                    thrower.id.get(),
                    TomatoStatField::Coins,
                    ROTTEN_BONUS_COINS,
                )
                .await?;
                hit_message.push_str(&format!(
                    "\n🤢 Direct rotten hit! **{thrower_name}** earned **+{ROTTEN_BONUS_COINS} Tomato Coins** for the fast splat!"
                ));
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
                    "\n✨ Shiny! **{thrower_name}** earned **+{GOLDEN_BONUS_COINS} Tomato Coins** for the Golden hit!"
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
    subcommands("thrown", "landed", "hit", "dodged", "coins"),
    subcommand_required
)]
pub async fn tomatoleaderboard(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Top tomato throwers.
#[poise::command(slash_command, guild_only)]
pub async fn thrown(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesThrown,
        "Most Tomatoes Thrown",
        page.unwrap_or(1),
    )
    .await
}

/// Top most accurate throwers.
#[poise::command(slash_command, guild_only)]
pub async fn landed(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesLanded,
        "Most Tomatoes Landed",
        page.unwrap_or(1),
    )
    .await
}

/// Top most pelted members.
#[poise::command(slash_command, guild_only)]
pub async fn hit(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TimesHit,
        "Most Times Hit",
        page.unwrap_or(1),
    )
    .await
}

/// Top best dodgers.
#[poise::command(slash_command, guild_only)]
pub async fn dodged(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::TomatoesDodged,
        "Most Tomatoes Dodged",
        page.unwrap_or(1),
    )
    .await
}

/// Richest Tomato Coin holders.
#[poise::command(slash_command, guild_only)]
pub async fn coins(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(
        ctx,
        TomatoStatField::Coins,
        "Richest Tomato Coin Holders",
        page.unwrap_or(1),
    )
    .await
}

async fn send_leaderboard(
    ctx: BotContext<'_>,
    field: TomatoStatField,
    title: &str,
    page: i64,
) -> Result<(), BotError> {
    ctx.defer().await?;
    let page_num = page.clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let total = db::tomato::count_leaderboard_players(&ctx.data().pool, field).await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);
    let board = db::tomato::get_leaderboard_page(&ctx.data().pool, field, per_page, offset).await?;

    let member_names: std::collections::HashMap<i64, String> = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).map(|g| {
                g.members
                    .iter()
                    .map(|(uid, m)| (uid.get() as i64, m.display_name().to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();

    let description = if board.is_empty() {
        if page_num == 1 {
            "The leaderboard is empty! Start throwing tomatoes!".to_string()
        } else {
            format!("No entries on page {page_num} (total pages: {total_pages}).")
        }
    } else {
        board
            .iter()
            .enumerate()
            .map(|(idx, stats)| {
                let rank_pos = offset + idx as i64 + 1;
                let value = match field {
                    TomatoStatField::TomatoesThrown => stats.tomatoes_thrown,
                    TomatoStatField::TomatoesLanded => stats.tomatoes_landed,
                    TomatoStatField::TomatoesDodged => stats.tomatoes_dodged,
                    TomatoStatField::TimesHit => stats.times_hit,
                    TomatoStatField::Coins => stats.coins,
                };
                let label = member_names
                    .get(&stats.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", stats.user_id));
                format!("**#{rank_pos}** {label} — {value}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("🍅 {title} 🍅"))
        .description(description)
        .color(Color::RED)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// View your (or another member's) detailed Tomato Game statistics and activity milestone progress.
#[poise::command(slash_command, guild_only)]
pub async fn tomatostats(
    ctx: BotContext<'_>,
    #[description = "Member whose tomato stats to inspect (defaults to yourself)"] member: Option<
        Member,
    >,
) -> Result<(), BotError> {
    if let Some(ref m) = member
        && m.user.bot
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't play the Tomato Game!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let (uid, display_name, avatar) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
        None => match ctx.author_member().await {
            Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
            None => (
                ctx.author().id.get(),
                ctx.author().display_name().to_string(),
                ctx.author().face(),
            ),
        },
    };

    let stats = db::tomato::get_stats(&ctx.data().pool, uid).await?;
    let inv = db::tomato::get_inventory(&ctx.data().pool, uid).await?;
    let total_tomatoes: i64 = inv.iter().map(|i| i.quantity).sum();

    let (coins, thrown, landed, dodged, times_hit, msg_count, next_ms) = stats
        .map(|s| {
            (
                s.coins,
                s.tomatoes_thrown,
                s.tomatoes_landed,
                s.tomatoes_dodged,
                s.times_hit,
                s.message_count,
                s.next_milestone,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0, None));

    let accuracy = if thrown > 0 {
        format!("{:.1}%", (landed as f64 / thrown as f64) * 100.0)
    } else {
        "—".to_string()
    };

    let milestone_str = match next_ms {
        Some(target) if target > msg_count => {
            format!("{} chat msgs until next bonus reward", target - msg_count)
        }
        _ => "Chat with 5+ words to earn random coin/lootbox drops!".to_string(),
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
        .field("Times Hit", times_hit.to_string(), true)
        .field("Chat Activity Bonus", milestone_str, false);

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

/// Grant occasional coin or free lootbox rewards for active chatting outside `#waiting-room` (5+ words, 45s cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }
    if state.config.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }
    if message.content.split_whitespace().count() < 5 {
        return;
    }

    let user_id = message.author.id.get();
    let now_inst = Instant::now();
    let cooldown_dur = Duration::from_secs(TOMATO_MSG_COOLDOWN_SECS);
    if let Some(last) = state.tomato_msg_cooldowns.get(&user_id)
        && now_inst.duration_since(*last) < cooldown_dur
    {
        return;
    }
    if state.tomato_msg_cooldowns.len() > 1000 {
        state
            .tomato_msg_cooldowns
            .retain(|_, ts| now_inst.duration_since(*ts) < cooldown_dur);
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

    let display_name = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&message.author.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| message.author.display_name().to_string());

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
        format!("🎉 **{display_name}**, your activity earned you **{reward_amount} Tomato Coins**!")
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
            "🎁 **{display_name}**, your activity earned you a free lootbox containing a **{chosen_item}**!"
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
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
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
