use std::time::{Duration, Instant};

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateInteractionResponse, Member, Permissions,
};

use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{send_v2_deferred, unicode_emoji};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::cards::{action_card, edit_v2_message, update_or_edit_v2};
use super::throw::spawn_ephemeral_notice;
use super::{UserSetGuard, ensure_configured_guild, roll_range};

const CHALLENGE_TIMEOUT_SECS: u64 = 30;
const DRAW_TIMEOUT_SECS: u64 = 10;

/// Challenge another member to a High-Noon Tomato Quick-Draw showdown!
#[poise::command(slash_command, guild_only, rename = "tomato-duel", user_cooldown = 10)]
pub async fn tomato_duel(
    ctx: BotContext<'_>,
    #[description = "Who to challenge"] opponent: Member,
    #[description = "Coin wager (0–500, defaults to 50)"]
    #[min = 0]
    #[max = 500]
    wager: Option<i64>,
) -> Result<(), BotError> {
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
    let challenger = ctx.author();
    let wager = wager.unwrap_or(50).clamp(0, 500);

    if opponent.user.id == challenger.id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't duel yourself! Find a worthy rival.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if opponent.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots have unfair reflexes! Challenge a human instead.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if let Some(guild_id) = ctx.guild_id() {
        let can_view = ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| {
                let cid = ctx.channel_id().get();
                let ch = g
                    .viewable_channels
                    .iter()
                    .find(|c| c.id.get() == cid)
                    .or_else(|| {
                        g.threads
                            .iter()
                            .find(|t| t.id.get() == cid)
                            .and_then(|t| g.viewable_channels.get(&t.parent_id))
                    })?;
                Some(
                    g.user_permissions_in(ch, &opponent)
                        .contains(Permissions::VIEW_CHANNEL),
                )
            })
            .unwrap_or(true);
        if !can_view {
            ctx.send(
                poise::CreateReply::default()
                    .content("Your opponent can't see this channel!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let state = ctx.data();
    let pool = &state.pool;
    let c_id = challenger.id.get();
    let o_id = opponent.user.id.get();
    let c_stats = db::tomato::get_stats(pool, c_id).await?;
    let o_stats = db::tomato::get_stats(pool, o_id).await?;

    if c_stats.as_ref().is_some_and(|s| s.opted_out) {
        ctx.send(
            poise::CreateReply::default()
                .content("You're opted out of the Tomato Game. Run `/tomato-optout` first!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if o_stats.as_ref().is_some_and(|s| s.opted_out) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🛡️ **{}** has opted out of the Tomato Game.",
                    opponent.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let c_coins = c_stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let o_coins = o_stats.as_ref().map(|s| s.coins).unwrap_or(0);
    if wager > 0 && c_coins < wager {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "You don't have enough coins to wager **{wager}** (you have **{c_coins}**)."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if wager > 0 && o_coins < wager {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** doesn't have **{wager} coins** to match that wager (try a smaller wager or `0` for a friendly duel!).",
                    opponent.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(_duel_guard) = UserSetGuard::try_acquire_pair(&state.tomato_active_duels, c_id, o_id)
    else {
        ctx.send(
            poise::CreateReply::default()
                .content("One of you is already in a duel. Wait for it to wrap up!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let c_name = invoker_display_name(ctx).await;
    let o_name = opponent.display_name().to_string();
    let wager_coin_word = if wager == 1 { "Coin" } else { "Coins" };
    let wager_label = if wager > 0 {
        format!(" for **{wager} Tomato {wager_coin_word}**")
    } else {
        " *(friendly match, no coins on the line)*".to_string()
    };

    let accept_id = format!("duel_accept_{}", ctx.id());
    let decline_id = format!("duel_decline_{}", ctx.id());
    let challenge_card = action_card(
        Color::GOLD,
        format!(
            "### 🤠 HIGH NOON CHALLENGE!\n**{c_name}** challenges <@{o_id}> to a Tomato Quick-Draw{wager_label}!"
        ),
        Some("30 seconds to accept or decline."),
        vec![
            CreateButton::new(&accept_id)
                .label("Accept Duel")
                .emoji(unicode_emoji("🍅"))
                .style(ButtonStyle::Success),
            CreateButton::new(&decline_id)
                .label("Decline")
                .emoji(unicode_emoji("🏳️"))
                .style(ButtonStyle::Secondary),
        ],
    );

    let accept_filter = accept_id.clone();
    let decline_filter = decline_id.clone();
    let mut challenge_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == accept_filter || cid == decline_filter
        })
        .timeout(Duration::from_secs(CHALLENGE_TIMEOUT_SECS + 2))
        .stream();

    ctx.defer().await?;
    let mut msg = send_v2_deferred(
        ctx,
        challenge_card,
        CreateAllowedMentions::new().users(vec![opponent.user.id]),
    )
    .await?;

    // Phase 1: Wait for opponent to accept or decline
    let c_deadline = tokio::time::Instant::now() + Duration::from_secs(CHALLENGE_TIMEOUT_SECS);
    let mut accepted = false;
    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let card = action_card(Color::DARK_GREY, "⚙️ Bot's restarting, so this duel was cancelled.", None, vec![]);
                let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
                return Ok(());
            }
            res = tokio::time::timeout_at(c_deadline, challenge_stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        if comp.user.id != opponent.user.id {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "This challenge isn't for you!".to_string(),
            );
            continue;
        }
        if comp.data.custom_id == decline_id {
            let card = action_card(
                Color::DARK_GREY,
                format!("🏳️ **{o_name}** declined **{c_name}**'s duel challenge."),
                None,
                vec![],
            );
            update_or_edit_v2(
                ctx.http(),
                &comp,
                &mut msg,
                card,
                CreateAllowedMentions::new(),
            )
            .await;
            return Ok(());
        }
        // Type 6 (DEFERRED_UPDATE_MESSAGE) silently ACKs without posting a stuck "is thinking..." reply.
        let _ = comp
            .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
            .await;
        accepted = true;
        break;
    }

    if !accepted {
        let card = action_card(
            Color::DARK_GREY,
            format!("⌛ **{o_name}** didn't answer **{c_name}**'s duel in time."),
            None,
            vec![],
        );
        let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
        return Ok(());
    }

    // Re-verify opt-out status right after accept before locking funds.
    let c_opted_out = db::tomato::get_stats(pool, c_id)
        .await?
        .is_some_and(|s| s.opted_out);
    let o_opted_out = db::tomato::get_stats(pool, o_id)
        .await?
        .is_some_and(|s| s.opted_out);
    if c_opted_out || o_opted_out {
        let card = action_card(
            Color::DARK_GREY,
            "🛡️ Duel cancelled because one of the duelists opted out of the Tomato Game.",
            None,
            vec![],
        );
        let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
        return Ok(());
    }

    // Atomically escrow wagers from BOTH duelists before Phase 2 starts (eliminates freerolls!).
    if !db::tomato::escrow_duel_wager(pool, c_id, o_id, wager).await? {
        let card = action_card(
            Color::DARK_GREY,
            format!(
                "💸 Duel cancelled because one of the duelists doesn't have **{wager} Tomato {wager_coin_word}** anymore."
            ),
            None,
            vec![],
        );
        let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
        return Ok(());
    }

    // Phase 2: Suspense with a red `[✋ Hold Fire...]` bait button (clicking early = False Start!)
    let hold_id = format!("duel_hold_{}", ctx.id());
    let draw_id = format!("duel_draw_{}", ctx.id());
    let hold_card = action_card(
        Color::DARK_RED,
        format!(
            "### 🤠 {c_name} vs {o_name}{wager_label}\n*Tumbleweeds roll by... wait for the green **DRAW!!** signal (don't flinch!)*"
        ),
        Some("Clicking early is an instant False Start!"),
        vec![
            CreateButton::new(&hold_id)
                .label("Hold Fire...")
                .emoji(unicode_emoji("✋"))
                .style(ButtonStyle::Danger),
        ],
    );

    let hold_filter = hold_id.clone();
    let mut hold_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == hold_filter)
        .timeout(Duration::from_secs(7))
        .stream();

    if let Err(err) = edit_v2_message(
        ctx.http(),
        &mut msg,
        hold_card,
        CreateAllowedMentions::new(),
    )
    .await
    {
        let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
        return Err(err.into());
    }

    let suspense_ms = roll_range(2_000, 5_000) as u64;
    let suspense_end = tokio::time::Instant::now() + Duration::from_millis(suspense_ms);

    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
                let note = if wager > 0 { " Wagers refunded." } else { "" };
                let card = action_card(Color::DARK_GREY, format!("⚙️ Bot's restarting, so the duel was cancelled.{note}"), None, vec![]);
                let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
                return Ok(());
            }
            res = tokio::time::timeout_at(suspense_end, hold_stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        let is_c = comp.user.id == challenger.id;
        let is_o = comp.user.id == opponent.user.id;
        if !is_c && !is_o {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Spectators keep your hands off the tomatoes!".to_string(),
            );
            continue;
        }

        let (winner_id, winner_name, loser_id, loser_name) = if is_c {
            (o_id, &o_name, c_id, &c_name)
        } else {
            (c_id, &c_name, o_id, &o_name)
        };
        let settlement =
            match db::tomato::settle_escrowed_duel(pool, winner_id, loser_id, wager).await {
                Ok(s) => s,
                Err(err) => {
                    let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
                    let err_card = action_card(
                        Color::DARK_GREY,
                        "⚠️ Something went wrong finishing the duel, so all wagers were refunded.",
                        None,
                        vec![],
                    );
                    update_or_edit_v2(
                        ctx.http(),
                        &comp,
                        &mut msg,
                        err_card,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                    return Err(err.into());
                }
            };
        let payout_str = if settlement.paid_amount > 0 {
            let word = if settlement.paid_amount == 1 {
                "Coin"
            } else {
                "Coins"
            };
            format!(" and wins **{} Tomato {word}**!", settlement.paid_amount)
        } else {
            "!".to_string()
        };
        let card = action_card(
            Color::RED,
            format!(
                "### 🚨 FALSE START!\n**{loser_name}** flinched and dropped their tomato! **{winner_name}** wins by default{payout_str}"
            ),
            None,
            vec![],
        );
        update_or_edit_v2(
            ctx.http(),
            &comp,
            &mut msg,
            card,
            CreateAllowedMentions::new(),
        )
        .await;
        return Ok(());
    }

    // Phase 3: DRAW!!
    let draw_card = action_card(
        Color::from_rgb(34, 197, 94),
        format!("### 🍅🔥 DRAW!!\n**{c_name}** vs **{o_name}**! FIRST CLICK WINS!"),
        None,
        vec![
            CreateButton::new(&draw_id)
                .label("THROW!!")
                .emoji(unicode_emoji("🍅"))
                .style(ButtonStyle::Success),
        ],
    );
    let draw_filter = draw_id.clone();
    let mut draw_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == draw_filter)
        .timeout(Duration::from_secs(DRAW_TIMEOUT_SECS + 2))
        .stream();

    if let Err(err) = edit_v2_message(
        ctx.http(),
        &mut msg,
        draw_card,
        CreateAllowedMentions::new(),
    )
    .await
    {
        let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
        return Err(err.into());
    }

    let draw_started = Instant::now();
    let draw_end = tokio::time::Instant::now() + Duration::from_secs(DRAW_TIMEOUT_SECS);
    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
                let note = if wager > 0 { " Wagers refunded." } else { "" };
                let card = action_card(Color::DARK_GREY, format!("⚙️ Bot's restarting, so the duel was cancelled.{note}"), None, vec![]);
                let _ = edit_v2_message(ctx.http(), &mut msg, card, CreateAllowedMentions::new()).await;
                return Ok(());
            }
            res = tokio::time::timeout_at(draw_end, draw_stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        let is_c = comp.user.id == challenger.id;
        let is_o = comp.user.id == opponent.user.id;
        if !is_c && !is_o {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "This duel is between the two duelists!".to_string(),
            );
            continue;
        }

        let reaction_secs = draw_started.elapsed().as_secs_f64();
        let (winner_id, winner_name, loser_id, loser_name) = if is_c {
            (c_id, &c_name, o_id, &o_name)
        } else {
            (o_id, &o_name, c_id, &c_name)
        };
        let settlement =
            match db::tomato::settle_escrowed_duel(pool, winner_id, loser_id, wager).await {
                Ok(s) => s,
                Err(err) => {
                    let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
                    let err_card = action_card(
                        Color::DARK_GREY,
                        "⚠️ Something went wrong finishing the duel, so all wagers were refunded.",
                        None,
                        vec![],
                    );
                    update_or_edit_v2(
                        ctx.http(),
                        &comp,
                        &mut msg,
                        err_card,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                    return Err(err.into());
                }
            };
        let payout_str = if settlement.paid_amount > 0 {
            let word = if settlement.paid_amount == 1 {
                "Coin"
            } else {
                "Coins"
            };
            format!(" and claimed **{} Tomato {word}**!", settlement.paid_amount)
        } else {
            "!".to_string()
        };
        let win_card = action_card(
            Color::GOLD,
            format!(
                "### 🏆 QUICKDRAW!\n**{winner_name}** splatted **{loser_name}** in **`{reaction_secs:.2}s`**{payout_str}"
            ),
            None,
            vec![],
        );
        update_or_edit_v2(
            ctx.http(),
            &comp,
            &mut msg,
            win_card,
            CreateAllowedMentions::new(),
        )
        .await;

        // Cleanly acknowledge a simultaneous loser click if already queued so they don't see an error toast.
        if let Ok(Some(late)) =
            tokio::time::timeout(Duration::from_millis(50), draw_stream.next()).await
        {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                late,
                "Too slow, the duel just finished!".to_string(),
            );
        }
        return Ok(());
    }

    let _ = db::tomato::refund_duel_wager(pool, c_id, o_id, wager).await;
    let refund_note = if wager > 0 {
        " Wagers refunded."
    } else {
        " Nobody loses any coins."
    };
    let draw_timeout_card = action_card(
        Color::DARK_GREY,
        format!("### 🤷 DRAW!\nNeither **{c_name}** nor **{o_name}** threw in time.{refund_note}"),
        None,
        vec![],
    );
    let _ = edit_v2_message(
        ctx.http(),
        &mut msg,
        draw_timeout_card,
        CreateAllowedMentions::new(),
    )
    .await;
    Ok(())
}
