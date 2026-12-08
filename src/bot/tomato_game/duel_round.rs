use std::time::{Duration, Instant};

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateButton, UserId,
};
use tracing::{error, warn};

use crate::bot::ui::unicode_emoji;
use crate::bot::{BotContext, BotError};
use crate::db;

use super::cards::{action_card, edit_v2_message, update_or_edit_v2};
use super::roll_range;
use super::throw::spawn_ephemeral_notice;

const DRAW_TIMEOUT_SECS: u64 = 10;

async fn refund_duel_escrow_with_retry(
    pool: &sqlx::PgPool,
    escrow_id: Option<i64>,
    scope_key: &str,
    c_id: u64,
    o_id: u64,
    wager: i64,
    context: &str,
) -> bool {
    if wager <= 0 {
        return true;
    }
    let Some(eid) = escrow_id else {
        return true;
    };
    match db::tomato::refund_duel_escrow(pool, eid).await {
        Ok(_) => true,
        Err(first_err) => {
            warn!(
                escrow_id = eid,
                scope_key,
                challenger_id = c_id,
                opponent_id = o_id,
                wager,
                context,
                error = %first_err,
                "Failed to refund persisted duel escrow; retrying once"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            match db::tomato::refund_duel_escrow(pool, eid).await {
                Ok(_) => true,
                Err(retry_err) => {
                    error!(
                        escrow_id = eid,
                        scope_key,
                        challenger_id = c_id,
                        opponent_id = o_id,
                        wager,
                        context,
                        error = %retry_err,
                        "CRITICAL: Failed to refund persisted duel escrow after retry (startup/sweeper recovery will retry)"
                    );
                    false
                }
            }
        }
    }
}

pub(super) enum RoundOutcome {
    Finished {
        color: Color,
        text: String,
        click: Option<Box<ComponentInteraction>>,
    },
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_duel_round(
    ctx: BotContext<'_>,
    gid: u64,
    scope_key: &str,
    msg: &mut serenity::Message,
    round: usize,
    c_uid: UserId,
    c_name: &str,
    o_uid: UserId,
    o_name: &str,
    wager: i64,
    wager_label: &str,
    wager_coin_word: &str,
) -> Result<RoundOutcome, BotError> {
    let state = ctx.data();
    let pool = &state.pool;
    let c_id = c_uid.get();
    let o_id = o_uid.get();

    // Re-verify privacy restrictions & play mode right before locking funds (catches mid-accept or mid-rematch changes).
    let c_privacy_blocked = state
        .is_privacy_restricted(gid, c_id, "game_participation")
        .await;
    let o_privacy_blocked = state
        .is_privacy_restricted(gid, o_id, "game_participation")
        .await;
    if c_privacy_blocked || o_privacy_blocked {
        let card = action_card(
            Color::DARK_GREY,
            "🛡️ Duel cancelled because one of the duelists opted out of game participation via privacy settings.",
            None,
            vec![],
        );
        let _ = edit_v2_message(ctx.http(), msg, card, CreateAllowedMentions::new()).await;
        return Ok(RoundOutcome::Cancelled);
    }
    let c_blocked = db::tomato::get_stats(pool, scope_key, c_id)
        .await?
        .is_some_and(|s| s.opted_out || s.basil_only);
    let o_blocked = db::tomato::get_stats(pool, scope_key, o_id)
        .await?
        .is_some_and(|s| s.opted_out || s.basil_only);
    if c_blocked || o_blocked {
        let card = action_card(
            Color::DARK_GREY,
            "🛡️ Duel cancelled because one of the duelists switched to Basil-Only mode or opted out.",
            None,
            vec![],
        );
        let _ = edit_v2_message(ctx.http(), msg, card, CreateAllowedMentions::new()).await;
        return Ok(RoundOutcome::Cancelled);
    }

    // Atomically escrow wagers from BOTH duelists and persist in `tomato_duel_escrows` before
    // Phase 2 starts (eliminates freerolls and survives crashes/restarts; `CHAOS-08 / GAME-09`).
    let escrow_id = match db::tomato::escrow_duel_wager_persisted(
        pool, scope_key, gid, c_id, o_id, wager,
    )
    .await?
    {
        db::tomato::DuelEscrowResult::Escrowed(eid) => eid,
        db::tomato::DuelEscrowResult::InsufficientFunds => {
            let card = action_card(
                Color::DARK_GREY,
                format!(
                    "💸 Duel cancelled because one of the duelists doesn't have **{wager} Tomato {wager_coin_word}** anymore."
                ),
                None,
                vec![],
            );
            let _ = edit_v2_message(ctx.http(), msg, card, CreateAllowedMentions::new()).await;
            return Ok(RoundOutcome::Cancelled);
        }
    };

    // Phase 2: Suspense with a red `[✋ Hold Fire...]` bait button (clicking early = False Start!)
    let hold_id = format!("duel_hold_{}_{round}", ctx.id());
    let draw_id = format!("duel_draw_{}_{round}", ctx.id());
    let round_tag = if round > 1 {
        format!(" · Rematch #{round}")
    } else {
        String::new()
    };
    let hold_card = action_card(
        Color::DARK_RED,
        format!(
            "### 🤠 {c_name} vs {o_name}{wager_label}{round_tag}\n*Tumbleweeds roll by... wait for the green **DRAW!!** signal (don't flinch!)*"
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

    if let Err(err) =
        edit_v2_message(ctx.http(), msg, hold_card, CreateAllowedMentions::new()).await
    {
        refund_duel_escrow_with_retry(
            pool,
            escrow_id,
            scope_key,
            c_id,
            o_id,
            wager,
            "hold_card_edit_failed",
        )
        .await;
        return Err(err.into());
    }

    let suspense_ms = roll_range(2_000, 5_000) as u64;
    let suspense_end = tokio::time::Instant::now() + Duration::from_millis(suspense_ms);

    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let refunded = refund_duel_escrow_with_retry(
                    pool,
                    escrow_id,
                    scope_key,
                    c_id,
                    o_id,
                    wager,
                    "shutdown_during_suspense",
                )
                .await;
                let note = if wager <= 0 {
                    ""
                } else if refunded {
                    " Wagers refunded."
                } else {
                    " ⚠️ Wager refund encountered an error — please contact staff."
                };
                let card = action_card(Color::DARK_GREY, format!("⚙️ Bot's restarting, so the duel was cancelled.{note}"), None, vec![]);
                let _ = edit_v2_message(ctx.http(), msg, card, CreateAllowedMentions::new()).await;
                return Ok(RoundOutcome::Cancelled);
            }
            res = tokio::time::timeout_at(suspense_end, hold_stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        let is_c = comp.user.id == c_uid;
        let is_o = comp.user.id == o_uid;
        if !is_c && !is_o {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Spectators keep your hands off the tomatoes!".to_string(),
            );
            continue;
        }

        let (winner_id, winner_name, loser_id, loser_name) = if is_c {
            (o_id, o_name, c_id, c_name)
        } else {
            (c_id, c_name, o_id, o_name)
        };
        let settlement = match db::tomato::settle_duel_escrow(
            pool, escrow_id, scope_key, winner_id, loser_id, wager,
        )
        .await
        {
            Ok(Some(s)) => s,
            Ok(None) => {
                let cancelled_card = action_card(
                    Color::DARK_GREY,
                    "🛡️ Duel cancelled because the wager escrow was cleared before settlement.",
                    None,
                    vec![],
                );
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    msg,
                    cancelled_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                return Ok(RoundOutcome::Cancelled);
            }
            Err(err) => {
                let refunded = refund_duel_escrow_with_retry(
                    pool,
                    escrow_id,
                    scope_key,
                    c_id,
                    o_id,
                    wager,
                    "false_start_settle_failed",
                )
                .await;
                let msg_text = if refunded {
                    "⚠️ Something went wrong finishing the duel, so all wagers were refunded."
                } else {
                    "⚠️ Something went wrong finishing the duel and automatic wager refund failed — please contact staff."
                };
                let err_card = action_card(Color::DARK_GREY, msg_text, None, vec![]);
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    msg,
                    err_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                return Err(err.into());
            }
        };
        let payout_line = if settlement.paid_amount > 0 {
            let word = if settlement.paid_amount == 1 {
                "Coin"
            } else {
                "Coins"
            };
            format!(
                "\n💰 **{winner_name}** won **+{} Tomato {word}** from **{loser_name}** (+1 Duel Win)",
                settlement.paid_amount
            )
        } else {
            "\n🤝 Friendly duel: **0 coins** exchanged, no W–L record change".to_string()
        };
        if let Ok(Some(late)) =
            tokio::time::timeout(Duration::from_millis(50), hold_stream.next()).await
        {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                late,
                "The duel already ended on a false start!".to_string(),
            );
        }
        return Ok(RoundOutcome::Finished {
            color: Color::RED,
            text: format!(
                "### 🚨 FALSE START!\n**{loser_name}** flinched and dropped their tomato! **{winner_name}** wins by default!{payout_line}"
            ),
            click: Some(Box::new(comp)),
        });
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

    if let Err(err) =
        edit_v2_message(ctx.http(), msg, draw_card, CreateAllowedMentions::new()).await
    {
        refund_duel_escrow_with_retry(
            pool,
            escrow_id,
            scope_key,
            c_id,
            o_id,
            wager,
            "draw_card_edit_failed",
        )
        .await;
        return Err(err.into());
    }

    let draw_started = Instant::now();
    let draw_end = tokio::time::Instant::now() + Duration::from_secs(DRAW_TIMEOUT_SECS);
    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let refunded = refund_duel_escrow_with_retry(
                    pool,
                    escrow_id,
                    scope_key,
                    c_id,
                    o_id,
                    wager,
                    "shutdown_during_draw",
                )
                .await;
                let note = if wager <= 0 {
                    ""
                } else if refunded {
                    " Wagers refunded."
                } else {
                    " ⚠️ Wager refund encountered an error — please contact staff."
                };
                let card = action_card(Color::DARK_GREY, format!("⚙️ Bot's restarting, so the duel was cancelled.{note}"), None, vec![]);
                let _ = edit_v2_message(ctx.http(), msg, card, CreateAllowedMentions::new()).await;
                return Ok(RoundOutcome::Cancelled);
            }
            res = tokio::time::timeout_at(draw_end, draw_stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        let is_c = comp.user.id == c_uid;
        let is_o = comp.user.id == o_uid;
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
            (c_id, c_name, o_id, o_name)
        } else {
            (o_id, o_name, c_id, c_name)
        };
        let settlement = match db::tomato::settle_duel_escrow(
            pool, escrow_id, scope_key, winner_id, loser_id, wager,
        )
        .await
        {
            Ok(Some(s)) => s,
            Ok(None) => {
                let cancelled_card = action_card(
                    Color::DARK_GREY,
                    "🛡️ Duel cancelled because the wager escrow was cleared before settlement.",
                    None,
                    vec![],
                );
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    msg,
                    cancelled_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                return Ok(RoundOutcome::Cancelled);
            }
            Err(err) => {
                let refunded = refund_duel_escrow_with_retry(
                    pool,
                    escrow_id,
                    scope_key,
                    c_id,
                    o_id,
                    wager,
                    "quickdraw_settle_failed",
                )
                .await;
                let msg_text = if refunded {
                    "⚠️ Something went wrong finishing the duel, so all wagers were refunded."
                } else {
                    "⚠️ Something went wrong finishing the duel and automatic wager refund failed — please contact staff."
                };
                let err_card = action_card(Color::DARK_GREY, msg_text, None, vec![]);
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    msg,
                    err_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                return Err(err.into());
            }
        };
        let payout_line = if settlement.paid_amount > 0 {
            let word = if settlement.paid_amount == 1 {
                "Coin"
            } else {
                "Coins"
            };
            format!(
                "\n💰 **{winner_name}** won **+{} Tomato {word}** from **{loser_name}** (+1 Duel Win)",
                settlement.paid_amount
            )
        } else {
            "\n🤝 Friendly duel: **0 coins** exchanged, no W–L record change".to_string()
        };
        if let Ok(Some(late)) =
            tokio::time::timeout(Duration::from_millis(50), draw_stream.next()).await
        {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                late,
                "Too slow, the duel just finished!".to_string(),
            );
        }
        return Ok(RoundOutcome::Finished {
            color: Color::GOLD,
            text: format!(
                "### 🏆 QUICKDRAW!\n**{winner_name}** splatted **{loser_name}** in **`{reaction_secs:.2}s`**!{payout_line}"
            ),
            click: Some(Box::new(comp)),
        });
    }

    let refunded = refund_duel_escrow_with_retry(
        pool,
        escrow_id,
        scope_key,
        c_id,
        o_id,
        wager,
        "draw_timeout",
    )
    .await;
    let refund_note = if wager <= 0 {
        " Nobody loses any coins."
    } else if refunded {
        " Wagers refunded."
    } else {
        " ⚠️ Wager refund encountered an error — please contact staff."
    };
    Ok(RoundOutcome::Finished {
        color: Color::DARK_GREY,
        text: format!(
            "### 🤷 DRAW!\nNeither **{c_name}** nor **{o_name}** threw in time.{refund_note}"
        ),
        click: None,
    })
}
