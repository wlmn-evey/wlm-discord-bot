use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member};

use crate::bot::busy::{ChannelBusyLevel, channel_busy_level, spawn_auto_delete};
use crate::bot::levels::format_with_commas;
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{container, prefix_semantic_glyph, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    CoinTransferResult, ITEM_FRESH_BASIL, ITEM_TOMATO_UMBRELLA, ItemTransferResult,
};

use super::shop::SHOP_UMBRELLA_MAX;
use super::{
    TomatoKind, ensure_configured_guild, ensure_game_channel_allowed, reject_with_cooldown_refund,
    target_can_view_current_channel,
};

async fn autocomplete_gift_items<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(gid) = ctx.guild_id().map(|g| g.get()) else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let state = ctx.data();
    if !state.is_guild_allowed(gid) {
        return serenity::CreateAutocompleteResponse::new();
    }
    let uid = ctx.author().id.get();
    let pool = &state.pool;
    let scope_key = state.tomato_scope_key(gid).await;
    let needle = partial.trim().to_lowercase();
    let mut choices: Vec<serenity::AutocompleteChoice<'a>> = Vec::new();

    let coins = db::tomato::get_stats(pool, &scope_key, uid)
        .await
        .ok()
        .flatten()
        .map(|s| s.coins)
        .unwrap_or(0);
    if needle.is_empty() || "tomato coins".contains(&needle) || "coins".contains(&needle) {
        choices.push(serenity::AutocompleteChoice::new(
            format!("💰 Tomato Coins (you have {}c)", format_with_commas(coins)),
            "Tomato Coins".to_string(),
        ));
    }

    let inv = db::tomato::get_inventory(pool, &scope_key, uid)
        .await
        .unwrap_or_default();
    for item in inv {
        if item.quantity <= 0 {
            continue;
        }
        if !needle.is_empty() && !item.item_name.to_lowercase().contains(&needle) {
            continue;
        }
        let emoji = if item.item_name == ITEM_TOMATO_UMBRELLA {
            "☂️"
        } else if item.item_name == ITEM_FRESH_BASIL {
            "🌿"
        } else {
            TomatoKind::from_item_name(&item.item_name)
                .map(|k| k.emoji())
                .unwrap_or("🍅")
        };
        choices.push(serenity::AutocompleteChoice::new(
            format!("{emoji} {} (×{})", item.item_name, item.quantity),
            item.item_name,
        ));
    }
    choices.truncate(25);
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

enum GiftAsset {
    Coins,
    Tomato(TomatoKind),
    Basil,
    Umbrella,
}

fn parse_gift_asset(raw: Option<&str>) -> Option<GiftAsset> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(GiftAsset::Coins);
    };
    let lower = s.to_lowercase();
    if matches!(
        lower.as_str(),
        "coin" | "coins" | "tomato coin" | "tomato coins"
    ) {
        return Some(GiftAsset::Coins);
    }
    if lower == "basil" || lower == "fresh basil" {
        return Some(GiftAsset::Basil);
    }
    if lower == "umbrella" || lower == "tomato umbrella" {
        return Some(GiftAsset::Umbrella);
    }
    TomatoKind::from_item_name(s).map(GiftAsset::Tomato)
}

async fn send_gift_receipt(
    ctx: BotContext<'_>,
    accent: Color,
    heading: &str,
    line: String,
    recipient_id: serenity::UserId,
    allow_ping: bool,
) -> Result<(), BotError> {
    let state = ctx.data();
    let busy_level = match ctx.guild_id() {
        Some(gid) => channel_busy_level(&state, ctx.cache(), gid, ctx.channel_id()).await,
        None => ChannelBusyLevel::Quiet,
    };
    let body = if busy_level == ChannelBusyLevel::Quiet {
        format!("### {heading}\n{line}")
    } else {
        line
    };
    let card = vec![container(accent, vec![text(body)])];
    let mentions = if allow_ping {
        CreateAllowedMentions::new().users(vec![recipient_id])
    } else {
        CreateAllowedMentions::new()
    };
    let sent = send_v2_deferred(ctx, card, mentions).await?;
    if busy_level == ChannelBusyLevel::VeryBusy {
        spawn_auto_delete(&state, ctx.serenity_context().http.clone(), sent, 30);
    }
    Ok(())
}

async fn send_deferred_rejection(
    ctx: BotContext<'_>,
    msg: impl Into<String>,
) -> Result<(), BotError> {
    super::refund_user_cooldown(ctx);
    let body = prefix_semantic_glyph(Color::GOLD, &msg.into());
    let card = vec![container(Color::DARK_GREY, vec![text(body)])];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Gift Tomato Coins, tomatoes, Fresh Basil, or Tomato Umbrellas to another member.
#[poise::command(slash_command, guild_only, user_cooldown = 5)]
pub async fn give(
    ctx: BotContext<'_>,
    #[description = "Who to send your gift to"] recipient: Member,
    #[description = "How many coins or items to send"]
    #[min = 1]
    #[max = 1_000_000]
    amount: i64,
    #[description = "What to gift (defaults to Tomato Coins, or pick an item from your bag)"]
    #[autocomplete = "autocomplete_gift_items"]
    item: Option<String>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    let Some(asset) = parse_gift_asset(item.as_deref()) else {
        return reject_with_cooldown_refund(
            ctx,
            "I don't recognize that gift! Leave `item` blank for Tomato Coins, or pick a tomato, Fresh Basil, or Tomato Umbrella from your bag.",
        )
        .await;
    };

    if recipient.user.id == ctx.author().id {
        return reject_with_cooldown_refund(ctx, "You can't send gifts to yourself!").await;
    }
    if recipient.user.bot() {
        return reject_with_cooldown_refund(ctx, "Bots don't play the Tomato Game!").await;
    }

    let state = ctx.data();
    let pool = &state.pool;
    if state
        .is_privacy_restricted(gid, ctx.author().id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to gift again.",
        )
        .await;
    }
    if state
        .is_privacy_restricted(gid, recipient.user.id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** is not participating in the Tomato Game.",
                recipient.display_name()
            ),
        )
        .await;
    }
    let gcfg = state.guild_config(gid).await;
    if !ensure_game_channel_allowed(ctx, gid, &gcfg).await? {
        return Ok(());
    }
    let scope_key = gcfg.tomato_scope_key.as_str();
    let sender_stats = db::tomato::get_stats(pool, scope_key, ctx.author().id.get()).await?;
    if sender_stats.as_ref().is_some_and(|s| s.opted_out) {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` first to jump back in!",
        )
        .await;
    }
    if db::tomato::get_stats(pool, scope_key, recipient.user.id.get())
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

    // Pre-check bounds and read-only balances/inventory BEFORE deferring publicly so ordinary
    // validation errors stay ephemeral, then defer BEFORE mutating balances/inventory.
    match &asset {
        GiftAsset::Coins => {
            let sender_balance = sender_stats.as_ref().map(|s| s.coins).unwrap_or(0);
            if sender_balance < amount {
                let bal_word = if sender_balance == 1 {
                    "Tomato Coin"
                } else {
                    "Tomato Coins"
                };
                return reject_with_cooldown_refund(
                    ctx,
                    format!(
                        "Not enough coins! You have **{} {bal_word}** right now.",
                        format_with_commas(sender_balance)
                    ),
                )
                .await;
            }
        }
        GiftAsset::Tomato(kind) => {
            if amount > 100 {
                return reject_with_cooldown_refund(
                    ctx,
                    "You can gift up to **100** tomatoes at a time.",
                )
                .await;
            }
            let owned = db::tomato::get_item_quantity(
                pool,
                scope_key,
                ctx.author().id.get(),
                kind.as_str(),
            )
            .await?;
            if owned < amount {
                return reject_with_cooldown_refund(
                    ctx,
                    format!(
                        "Not enough in your bag! You have **{owned}× {}** right now.",
                        kind.as_str()
                    ),
                )
                .await;
            }
        }
        GiftAsset::Basil => {
            if amount > 100 {
                return reject_with_cooldown_refund(
                    ctx,
                    "You can gift up to **100** sprigs of Fresh Basil at a time.",
                )
                .await;
            }
            let owned = db::tomato::get_item_quantity(
                pool,
                scope_key,
                ctx.author().id.get(),
                ITEM_FRESH_BASIL,
            )
            .await?;
            if owned < amount {
                return reject_with_cooldown_refund(
                    ctx,
                    format!("Not enough in your bag! You have **{owned}× Fresh Basil** right now."),
                )
                .await;
            }
        }
        GiftAsset::Umbrella => {
            if amount > SHOP_UMBRELLA_MAX {
                return reject_with_cooldown_refund(
                    ctx,
                    format!(
                        "Players can only hold up to **{SHOP_UMBRELLA_MAX}** Tomato Umbrellas at once."
                    ),
                )
                .await;
            }
            let owned = db::tomato::get_item_quantity(
                pool,
                scope_key,
                ctx.author().id.get(),
                ITEM_TOMATO_UMBRELLA,
            )
            .await?;
            if owned < amount {
                return reject_with_cooldown_refund(
                    ctx,
                    format!(
                        "Not enough in your bag! You have **{owned}× Tomato Umbrella** right now."
                    ),
                )
                .await;
            }
            let recipient_owned = db::tomato::get_item_quantity(
                pool,
                scope_key,
                recipient.user.id.get(),
                ITEM_TOMATO_UMBRELLA,
            )
            .await?;
            if recipient_owned.saturating_add(amount) > SHOP_UMBRELLA_MAX {
                return reject_with_cooldown_refund(
                    ctx,
                    format!(
                        "☂️ **{}** already has **{recipient_owned}/{SHOP_UMBRELLA_MAX}** Tomato Umbrellas (max {SHOP_UMBRELLA_MAX}).",
                        recipient.display_name()
                    ),
                )
                .await;
            }
        }
    }

    let allow_ping = target_can_view_current_channel(ctx, serenity::GuildId::new(gid), &recipient);
    ctx.defer().await?;
    let sender_name = invoker_display_name(ctx).await;

    match asset {
        GiftAsset::Coins => {
            match db::tomato::transfer_coins(
                pool,
                scope_key,
                ctx.author().id.get(),
                recipient.user.id.get(),
                amount,
            )
            .await?
            {
                CoinTransferResult::Transferred { .. } => {
                    let coin_word = if amount == 1 { "Coin" } else { "Coins" };
                    send_gift_receipt(
                        ctx,
                        Color::GOLD,
                        "💸 Coin Gift!",
                        format!(
                            "💸 **{sender_name}** sent **{} Tomato {coin_word}** to <@{}>!",
                            format_with_commas(amount),
                            recipient.user.id.get()
                        ),
                        recipient.user.id,
                        allow_ping,
                    )
                    .await?;
                }
                CoinTransferResult::InsufficientFunds { sender_balance } => {
                    let bal_word = if sender_balance == 1 {
                        "Tomato Coin"
                    } else {
                        "Tomato Coins"
                    };
                    return send_deferred_rejection(
                        ctx,
                        format!(
                            "Not enough coins! You have **{} {bal_word}** right now.",
                            format_with_commas(sender_balance)
                        ),
                    )
                    .await;
                }
            }
        }
        GiftAsset::Tomato(kind) => {
            match db::tomato::transfer_item(
                pool,
                scope_key,
                ctx.author().id.get(),
                recipient.user.id.get(),
                kind.as_str(),
                amount,
                None,
            )
            .await?
            {
                ItemTransferResult::Transferred { .. } => {
                    send_gift_receipt(
                        ctx,
                        kind.embed_color(),
                        "🎁 Tomato Gift!",
                        format!(
                            "🎁 **{sender_name}** gifted {} **{amount}× {}** to <@{}>!",
                            kind.emoji(),
                            kind.as_str(),
                            recipient.user.id.get()
                        ),
                        recipient.user.id,
                        allow_ping,
                    )
                    .await?;
                }
                ItemTransferResult::InsufficientItems { sender_owned } => {
                    return send_deferred_rejection(
                        ctx,
                        format!(
                            "Not enough in your bag! You have **{sender_owned}× {}** right now.",
                            kind.as_str()
                        ),
                    )
                    .await;
                }
                ItemTransferResult::RecipientCapReached { .. } => {}
            }
        }
        GiftAsset::Basil => {
            match db::tomato::transfer_item(
                pool,
                scope_key,
                ctx.author().id.get(),
                recipient.user.id.get(),
                ITEM_FRESH_BASIL,
                amount,
                None,
            )
            .await?
            {
                ItemTransferResult::Transferred { .. } => {
                    send_gift_receipt(
                        ctx,
                        Color::from_rgb(34, 197, 94),
                        "🌿 Fresh Basil Gift!",
                        format!(
                            "🌿 **{sender_name}** gifted **🌿 {amount}× Fresh Basil** to <@{}>!",
                            recipient.user.id.get()
                        ),
                        recipient.user.id,
                        allow_ping,
                    )
                    .await?;
                }
                ItemTransferResult::InsufficientItems { sender_owned } => {
                    return send_deferred_rejection(
                        ctx,
                        format!(
                            "Not enough in your bag! You have **{sender_owned}× Fresh Basil** right now."
                        ),
                    )
                    .await;
                }
                ItemTransferResult::RecipientCapReached { .. } => {}
            }
        }
        GiftAsset::Umbrella => {
            match db::tomato::transfer_item(
                pool,
                scope_key,
                ctx.author().id.get(),
                recipient.user.id.get(),
                ITEM_TOMATO_UMBRELLA,
                amount,
                Some(SHOP_UMBRELLA_MAX),
            )
            .await?
            {
                ItemTransferResult::Transferred { .. } => {
                    let word = if amount == 1 {
                        "Tomato Umbrella"
                    } else {
                        "Tomato Umbrellas"
                    };
                    send_gift_receipt(
                        ctx,
                        Color::TEAL,
                        "☂️ Umbrella Gift!",
                        format!(
                            "☂️ **{sender_name}** gifted **☂️ {amount}× {word}** to <@{}>!",
                            recipient.user.id.get()
                        ),
                        recipient.user.id,
                        allow_ping,
                    )
                    .await?;
                }
                ItemTransferResult::InsufficientItems { sender_owned } => {
                    return send_deferred_rejection(
                        ctx,
                        format!(
                            "Not enough in your bag! You have **{sender_owned}× Tomato Umbrella** right now."
                        ),
                    )
                    .await;
                }
                ItemTransferResult::RecipientCapReached {
                    recipient_owned,
                    max_owned,
                } => {
                    return send_deferred_rejection(
                        ctx,
                        format!(
                            "☂️ **{}** already has **{recipient_owned}/{max_owned}** Tomato Umbrellas (max {max_owned}).",
                            recipient.display_name()
                        ),
                    )
                    .await;
                }
            }
        }
    }
    Ok(())
}
