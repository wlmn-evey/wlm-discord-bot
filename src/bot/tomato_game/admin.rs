use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member};
use tracing::info;

use crate::bot::levels::format_with_commas;
use crate::bot::moderation::{
    ModLogCard, invoker_display_name, send_mod_log_v2, send_tomato_gift_dm_v2,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::tomato::{
    ALL_TOMATO_ITEMS, CoinAdjustMode, ITEM_FRESH_BASIL, ITEM_TOMATO_UMBRELLA, InventoryAdjustMode,
    MAX_TOMATO_COINS, normalize_tomato_item_name,
};
use crate::serde_snowflake::normalize_reason;

use super::splatted::{apply_splatted_status, clear_splatted_role_or_queue_retry};
use super::{TomatoKind, ensure_configured_guild, roll_unit};

async fn is_admin_or_owner(ctx: BotContext<'_>) -> bool {
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    is_owner
        || ctx
            .guild_id()
            .zip(ctx.author_member().await)
            .and_then(|(gid, m)| {
                ctx.cache()
                    .guild(gid)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false)
}

async fn autocomplete_admin_tomato_items<'a>(
    _ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let needle = partial.trim().to_ascii_lowercase();
    let mut choices: Vec<serenity::AutocompleteChoice<'a>> = Vec::new();
    if needle.is_empty() || "tomato coins".contains(&needle) || "coins".contains(&needle) {
        choices.push(serenity::AutocompleteChoice::new(
            "🪙 Tomato Coins",
            "Tomato Coins",
        ));
    }
    for &item in &ALL_TOMATO_ITEMS {
        if !needle.is_empty() && !item.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        let emoji = item_emoji(item);
        choices.push(serenity::AutocompleteChoice::new(
            format!("{emoji} {item}"),
            item,
        ));
    }
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

fn item_emoji(item_name: &str) -> &'static str {
    if item_name == ITEM_FRESH_BASIL {
        "🌿"
    } else if item_name == ITEM_TOMATO_UMBRELLA {
        "☂️"
    } else {
        TomatoKind::from_item_name(item_name)
            .map(|k| k.emoji())
            .unwrap_or("🍅")
    }
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum AdminCoinsAction {
    #[name = "add (use negative to deduct)"]
    Add,
    #[name = "set exact balance"]
    Set,
    #[name = "reset to 0"]
    Reset,
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum AdminSplatAction {
    #[name = "clear splatted status & role"]
    Clear,
    #[name = "apply 30m splatted status & role"]
    Apply,
}

/// Manage a member's Tomato Game coins, tomatoes, lootboxes, and splatted status (Admin).
#[poise::command(
    slash_command,
    guild_only,
    rename = "tomato-admin",
    default_member_permissions = "ADMINISTRATOR",
    subcommands("give_item", "coins", "lootbox", "splat")
)]
pub async fn tomato_admin(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Grant Tomato Coins, tomatoes, Fresh Basil, or Tomato Umbrellas to a member (Admin).
#[poise::command(slash_command, guild_only, rename = "give")]
pub async fn give_item(
    ctx: BotContext<'_>,
    #[description = "Member to grant items or coins to"] member: Member,
    #[description = "Item to grant (Tomato Coins, any tomato type, Fresh Basil, or Tomato Umbrella)"]
    #[autocomplete = "autocomplete_admin_tomato_items"]
    item: String,
    #[description = "How many to grant (1–1,000,000 for coins; 1–1,000 for items)"]
    #[min = 1]
    #[max = 1_000_000]
    amount: i64,
    #[description = "Optional reason for the audit log"]
    #[max_length = 250]
    reason: Option<String>,
    #[description = "Send a friendly gift DM to the member (default: false)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server administrators can use `/tomato-admin`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let guild_id = serenity::GuildId::new(gid);
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't play the Tomato Game.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let raw_item = item.trim();
    let lower = raw_item.to_ascii_lowercase();
    let is_coins = matches!(
        lower.as_str(),
        "coin" | "coins" | "tomato coin" | "tomato coins"
    );

    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    if state
        .is_privacy_restricted(gid, member.user.id.get(), "game_participation")
        .await
    {
        ctx.say(format!(
            "🛡️ Cannot update Tomato Game assets for **{}** because they have opted out of game participation via privacy settings.",
            member.display_name()
        ))
        .await?;
        return Ok(());
    }
    let pool = &state.pool;
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let raw_reason = reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let safe_reason = raw_reason
        .map(|s| normalize_reason(s, 250))
        .unwrap_or_else(|| "Admin grant via /tomato-admin".to_string());

    let (summary, log_detail) = if is_coins {
        let adj = db::tomato::admin_adjust_coins(
            pool,
            scope_key,
            member.user.id.get(),
            CoinAdjustMode::Add,
            amount,
        )
        .await?;
        let actual_delta = adj.new_coins - adj.old_coins;
        let word = if actual_delta == 1 {
            "Tomato Coin"
        } else {
            "Tomato Coins"
        };
        let cap_note = if actual_delta < amount {
            " *(capped at max balance)*"
        } else {
            ""
        };
        (
            format!(
                "🪙 **+{} {word}**{cap_note} (balance: {}c)",
                format_with_commas(actual_delta),
                format_with_commas(adj.new_coins)
            ),
            format!(
                "coins +{} ({} -> {}): {safe_reason}",
                actual_delta, adj.old_coins, adj.new_coins
            ),
        )
    } else {
        let Some(canonical) = normalize_tomato_item_name(raw_item) else {
            ctx.say("Unrecognized item. Pick Tomato Coins, Regular/Rotten/Spicy/Mystery/Golden Tomato, Fresh Basil, or Tomato Umbrella.")
                .await?;
            return Ok(());
        };
        if amount > 1_000 {
            ctx.say("You can grant up to **1,000** items at once.")
                .await?;
            return Ok(());
        }
        let cap = if canonical == ITEM_TOMATO_UMBRELLA {
            Some(super::SHOP_UMBRELLA_MAX)
        } else {
            None
        };
        let adj = db::tomato::admin_adjust_inventory_item(
            pool,
            scope_key,
            member.user.id.get(),
            canonical,
            InventoryAdjustMode::Add,
            amount,
            cap,
        )
        .await?;
        let actual_delta = adj.new_quantity - adj.old_quantity;
        let cap_note = if actual_delta < amount && canonical == ITEM_TOMATO_UMBRELLA {
            format!(" *(capped at max {} umbrellas)*", super::SHOP_UMBRELLA_MAX)
        } else if actual_delta < amount {
            " *(capped at max quantity)*".to_string()
        } else {
            String::new()
        };
        let emoji = item_emoji(canonical);
        (
            format!(
                "{emoji} **+{actual_delta}× {canonical}**{cap_note} (now holding **{}**)",
                adj.new_quantity
            ),
            format!(
                "item {canonical} +{actual_delta} ({} -> {}): {safe_reason}",
                adj.old_quantity, adj.new_quantity
            ),
        )
    };

    let _ = db::moderation::record_action(
        pool,
        guild_id.get(),
        "tomato_adjust",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &log_detail,
    )
    .await;
    let _ = db::admin_audit::record(
        pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Community,
            "community.tomato_adjusted",
            format!(
                "Adjusted Tomato Game asset for {}: {log_detail}",
                member.display_name()
            ),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({ "op": "give", "reason": safe_reason })),
    )
    .await;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let dm_status = if !notify.unwrap_or(false) {
        "Skipped"
    } else if send_tomato_gift_dm_v2(
        ctx.http(),
        member.user.id,
        &guild_name,
        &summary,
        raw_reason,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🍅 Tomato Game Updated", Color::GOLD)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Change", &summary)
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    info!(
        user_id = member.user.id.get(),
        by = ctx.author().id.get(),
        detail = %log_detail,
        "Granted Tomato Game asset via /tomato-admin"
    );

    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Updated **{}**: {summary} · {dm_status}.",
                member.display_name()
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Add, deduct, set, or reset a member's Tomato Coins balance (Admin).
#[poise::command(slash_command, guild_only)]
pub async fn coins(
    ctx: BotContext<'_>,
    #[description = "Member to update"] member: Member,
    #[description = "Add/deduct, set exact balance, or reset to 0"] action: AdminCoinsAction,
    #[description = "Coin amount (required for add/set; negative subtracts for add)"]
    #[min = -1_000_000]
    #[max = 10_000_000]
    amount: Option<i64>,
    #[description = "Optional reason for the audit log"]
    #[max_length = 250]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server administrators can use `/tomato-admin`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let guild_id = serenity::GuildId::new(gid);
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't hold Tomato Coins.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let (mode, val) = match action {
        AdminCoinsAction::Add => {
            let Some(v) = amount.filter(|&n| n != 0) else {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Provide a non-zero coin amount to add or subtract.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            if !(-1_000_000..=1_000_000).contains(&v) {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Coin `add` adjustments must be between **-1,000,000** and **1,000,000** (use `set` for exact balances up to 10,000,000).")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
            (CoinAdjustMode::Add, v)
        }
        AdminCoinsAction::Set => {
            let Some(v) = amount else {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Provide an exact coin balance (0–10,000,000).")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            if !(0..=MAX_TOMATO_COINS).contains(&v) {
                ctx.send(
                    poise::CreateReply::default()
                        .content(format!(
                            "Balance must be between 0 and {}.",
                            format_with_commas(MAX_TOMATO_COINS)
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
            (CoinAdjustMode::Set, v)
        }
        AdminCoinsAction::Reset => (CoinAdjustMode::Reset, 0),
    };

    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    if state
        .is_privacy_restricted(gid, member.user.id.get(), "game_participation")
        .await
    {
        ctx.say(format!(
            "🛡️ Cannot adjust Tomato Coins for **{}** because they have opted out of game participation via privacy settings.",
            member.display_name()
        ))
        .await?;
        return Ok(());
    }
    let pool = &state.pool;
    let gcfg = state.guild_config(gid).await;
    let adj = db::tomato::admin_adjust_coins(
        pool,
        &gcfg.tomato_scope_key,
        member.user.id.get(),
        mode,
        val,
    )
    .await?;
    let safe_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 250))
        .unwrap_or_else(|| "Coin adjustment via /tomato-admin".to_string());

    let detail = format!(
        "coins {} -> {}: {safe_reason}",
        adj.old_coins, adj.new_coins
    );
    let _ = db::moderation::record_action(
        pool,
        guild_id.get(),
        "tomato_adjust",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &detail,
    )
    .await;
    let _ = db::admin_audit::record(
        pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Community,
            "community.tomato_adjusted",
            format!(
                "Adjusted Tomato Coins for {}: {} -> {}",
                member.display_name(),
                adj.old_coins,
                adj.new_coins
            ),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({
            "op": "coins",
            "old_coins": adj.old_coins,
            "new_coins": adj.new_coins,
            "reason": safe_reason,
        })),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🪙 Tomato Coins Adjusted", Color::GOLD)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field(
            "Balance",
            format!(
                "`{}c` → **`{}c`**",
                format_with_commas(adj.old_coins),
                format_with_commas(adj.new_coins)
            ),
        )
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    ctx.say(format!(
        "✅ **{}** now has **{} Tomato Coins** (was {}).",
        member.display_name(),
        format_with_commas(adj.new_coins),
        format_with_commas(adj.old_coins)
    ))
    .await?;
    Ok(())
}

/// Drop 1–25 free rolled Tomato Lootboxes into a member's bag (Admin).
#[poise::command(slash_command, guild_only)]
pub async fn lootbox(
    ctx: BotContext<'_>,
    #[description = "Member to receive the bonus lootboxes"] member: Member,
    #[description = "How many lootboxes to roll (1–25)"]
    #[min = 1]
    #[max = 25]
    count: i64,
    #[description = "Optional reason for the audit log"]
    #[max_length = 250]
    reason: Option<String>,
    #[description = "Send a DM showing what they pulled (default: false)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server administrators can use `/tomato-admin`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let guild_id = serenity::GuildId::new(gid);
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots cannot receive Tomato Lootboxes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    if ctx
        .data()
        .is_privacy_restricted(gid, member.user.id.get(), "game_participation")
        .await
    {
        ctx.say(format!(
            "🛡️ Cannot grant Tomato Lootboxes to **{}** because they have opted out of game participation via privacy settings.",
            member.display_name()
        ))
        .await?;
        return Ok(());
    }
    let gcfg = ctx.data().guild_config(gid).await;
    let rolls: Vec<f64> = (0..count).map(|_| roll_unit()).collect();
    let result = db::tomato::admin_grant_lootboxes_with_pity(
        &ctx.data().pool,
        &gcfg.tomato_scope_key,
        member.user.id.get(),
        &rolls,
    )
    .await?;

    let pulls_text = result
        .items
        .iter()
        .map(|(name, qty)| format!("{} **{}× {}**", item_emoji(name), qty, name))
        .collect::<Vec<_>>()
        .join(", ");

    let raw_reason = reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let safe_reason = raw_reason
        .map(|s| normalize_reason(s, 250))
        .unwrap_or_else(|| format!("Granted {count} free lootbox(es) via /tomato-admin"));

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "tomato_adjust",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("lootboxes x{count} ({pulls_text}): {safe_reason}"),
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Community,
            "community.tomato_adjusted",
            format!(
                "Granted {count} bonus Tomato lootbox(es) to {}",
                member.display_name()
            ),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({
            "op": "lootbox",
            "count": count,
            "reason": safe_reason,
        })),
    )
    .await;

    let summary = format!("🎁 **{count} Bonus Lootbox(es)** pulled: {pulls_text}");
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let dm_status = if !notify.unwrap_or(false) {
        "Skipped"
    } else if send_tomato_gift_dm_v2(
        ctx.http(),
        member.user.id,
        &guild_name,
        &summary,
        raw_reason,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🎁 Bonus Lootboxes Granted", Color::GOLD)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Pulls", &pulls_text)
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    ctx.say(format!(
        "✅ Dropped **{count}** bonus lootbox(es) for **{}**: {pulls_text} · {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Clear or apply a member's temporary `🍅 Splatted` status & role (Admin).
#[poise::command(slash_command, guild_only)]
pub async fn splat(
    ctx: BotContext<'_>,
    #[description = "Member to update"] member: Member,
    #[description = "Clear or apply Splatted status"] action: AdminSplatAction,
    #[description = "Optional reason for the audit log"]
    #[max_length = 250]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server administrators can use `/tomato-admin`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let guild_id = serenity::GuildId::new(gid);
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots cannot be splatted.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let pool = &ctx.data().pool;
    let safe_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 250))
        .unwrap_or_else(|| "Splatted status updated via /tomato-admin".to_string());

    let (reply_msg, detail) = match action {
        AdminSplatAction::Clear => {
            let _ = db::tomato::clear_user_splatted(pool, gid, member.user.id.get()).await?;
            clear_splatted_role_or_queue_retry(
                ctx.http(),
                ctx.cache(),
                &ctx.data(),
                guild_id,
                member.user.id,
            )
            .await;
            (
                format!(
                    "🧽 Wiped `🍅 Splatted` status clean for **{}**.",
                    member.display_name()
                ),
                format!("splatted cleared: {safe_reason}"),
            )
        }
        AdminSplatAction::Apply => {
            if ctx
                .data()
                .is_privacy_restricted(gid, member.user.id.get(), "game_participation")
                .await
            {
                ctx.say(format!(
                    "Could not apply `🍅 Splatted` to **{}** (they are not currently participating in the Tomato Game).",
                    member.display_name()
                ))
                .await?;
                return Ok(());
            }
            match apply_splatted_status(
                ctx.http(),
                ctx.cache(),
                &ctx.data(),
                guild_id,
                member.user.id,
            )
            .await?
            {
                Some(until_unix) => (
                    format!(
                        "🍅 Applied `🍅 Splatted` to **{}** (expires <t:{until_unix}:R>).",
                        member.display_name()
                    ),
                    format!("splatted applied (30m): {safe_reason}"),
                ),
                None => {
                    ctx.say(format!(
                        "Could not apply `🍅 Splatted` to **{}** (they may be in Basil-Only or Opted-Out mode).",
                        member.display_name()
                    ))
                    .await?;
                    return Ok(());
                }
            }
        }
    };

    let _ = db::moderation::record_action(
        pool,
        guild_id.get(),
        "tomato_adjust",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &detail,
    )
    .await;
    let _ = db::admin_audit::record(
        pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Community,
            "community.tomato_adjusted",
            format!(
                "Updated Tomato Splatted status for {}: {detail}",
                member.display_name()
            ),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({ "op": "splat", "reason": safe_reason })),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🍅 Splatted Status Updated", Color::RED)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .block("Details", &detail);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    ctx.say(reply_msg).await?;
    Ok(())
}
