use std::time::{Duration, Instant};

use ::serenity::small_fixed_array::FixedString;
use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteraction, ComponentInteractionCollector, CreateActionRow,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditMessage, ReactionType, UserId,
};
use tracing::warn;

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::state::AppState;

use super::flavor::{
    MysteryOutcome, dodge_line, mystery_outcome_line, perfect_catch_line, roll_mystery_from_unit,
    splat_line, umbrella_block_line, windup_line,
};
use super::throw::spawn_ephemeral_notice;
use super::{
    CLUTCH_DODGE_REMAINING_MS, DODGE_COINS, PERFECT_CATCH_WINDOW_MS, TARGET_HIT_COOLDOWN_SECS,
    TomatoKind, UserSetGuard, roll_unit,
};

pub(super) struct RoundResult {
    pub final_message: serenity::Message,
    pub final_text: String,
    pub caught_kind: Option<TomatoKind>,
}

pub(super) async fn execute_single_throw(
    ctx: BotContext<'_>,
    state: &AppState,
    round: usize,
    attacker: &(UserId, String),
    defender: &(UserId, String),
    kind: TomatoKind,
    target_lock: UserSetGuard,
) -> Result<Option<RoundResult>, BotError> {
    let pool = &state.pool;
    let item_name = kind.as_str();
    let dodge_secs = kind.dodge_window_secs();
    let dodge_id = format!("tomato_dodge_{}_{round}", ctx.id());
    let button = CreateButton::new(&dodge_id)
        .label("Dodge!")
        .emoji(ReactionType::Unicode(FixedString::from_static_trunc("🏃")))
        .style(ButtonStyle::Primary);

    // Add +1s visual cushion to Discord's rounded `<t:...:R>` display to offset HTTP round-trip.
    let deadline_unix = (Utc::now() + chrono::Duration::seconds(dodge_secs as i64 + 1)).timestamp();
    let announcement = windup_line(&attacker.1, defender.0.get(), kind, deadline_unix, round);

    let dodge_filter = dodge_id.clone();
    let mut collector_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == dodge_filter)
        .timeout(Duration::from_secs(dodge_secs + 7))
        .stream();

    let mut sent_msg = if round == 1 {
        match ctx
            .send(
                poise::CreateReply::default()
                    .content(announcement)
                    .components(vec![CreateComponent::ActionRow(CreateActionRow::Buttons(
                        vec![button].into(),
                    ))])
                    .allowed_mentions(CreateAllowedMentions::new().users(vec![defender.0])),
            )
            .await
        {
            Ok(h) => match h.into_message().await {
                Ok(m) => m,
                Err(err) => {
                    drop(target_lock);
                    let _ =
                        db::tomato::add_to_inventory(pool, attacker.0.get(), item_name, 1).await;
                    return Err(err.into());
                }
            },
            Err(err) => {
                drop(target_lock);
                let _ = db::tomato::add_to_inventory(pool, attacker.0.get(), item_name, 1).await;
                return Err(err.into());
            }
        }
    } else {
        match ctx
            .channel_id()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(announcement)
                    .components(vec![CreateComponent::ActionRow(CreateActionRow::Buttons(
                        vec![button].into(),
                    ))])
                    .allowed_mentions(CreateAllowedMentions::new().users(vec![defender.0])),
            )
            .await
        {
            Ok(m) => m,
            Err(err) => {
                drop(target_lock);
                let _ = db::tomato::add_to_inventory(pool, attacker.0.get(), item_name, 1).await;
                warn!(round, error = %err, "Failed to post Throw Back volley message; refunded tomato");
                return Ok(None);
            }
        }
    };

    // Start the reaction timer AFTER Discord delivers the message (zero DB writes before waiting).
    let throw_started = Instant::now();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(dodge_secs);

    let mut dodged_elapsed: Option<Duration> = None;
    let mut dodge_comp: Option<ComponentInteraction> = None;

    loop {
        let next_event = tokio::select! {
            _ = state.shutdown.cancelled() => {
                // Graceful shutdown mid-throw: refund tomato cleanly without altering thrown stats.
                drop(target_lock);
                let _ = db::tomato::add_to_inventory(pool, attacker.0.get(), item_name, 1).await;
                let _ = sent_msg
                    .edit(
                        ctx.http(),
                        EditMessage::new()
                            .content(format!(
                                "⚙️ Bot's restarting, so **{}**'s **{item_name}** went right back in their bag.",
                                attacker.1
                            ))
                            .components(vec![])
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                return Ok(None);
            }
            res = tokio::time::timeout_at(deadline, collector_stream.next()) => res.ok().flatten(),
        };

        let Some(comp) = next_event else {
            break;
        };
        if comp.user.id != defender.0 {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "This isn't for you to dodge!".to_string(),
            );
            continue;
        }
        dodged_elapsed = Some(throw_started.elapsed());
        dodge_comp = Some(comp);
        break;
    }

    // Keep `target_lock` held across outcome resolution so anti-dogpile cooldown is active before
    // releasing `tomato_targets_in_flight`.
    let resolved =
        resolve_throw_outcome(state, attacker, defender, kind, dodge_secs, dodged_elapsed).await;
    drop(target_lock);

    let (final_text, caught_kind) = match resolved {
        Ok(res) => res,
        Err(err) => {
            let err_text = "⚠️ Something went wrong with that throw. Sorry about that!";
            if let Some(comp) = dodge_comp {
                if comp
                    .create_response(
                        ctx.http(),
                        CreateInteractionResponse::UpdateMessage(
                            CreateInteractionResponseMessage::new()
                                .content(err_text)
                                .components(vec![])
                                .allowed_mentions(CreateAllowedMentions::new()),
                        ),
                    )
                    .await
                    .is_err()
                {
                    let _ = sent_msg
                        .edit(
                            ctx.http(),
                            EditMessage::new()
                                .content(err_text)
                                .components(vec![])
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                }
            } else {
                let _ = sent_msg
                    .edit(
                        ctx.http(),
                        EditMessage::new()
                            .content(err_text)
                            .components(vec![])
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
            }
            return Err(err);
        }
    };

    // Acknowledge the interaction cleanly (or edit directly on timeout / transient ACK error).
    if let Some(comp) = dodge_comp {
        if let Err(err) = comp
            .create_response(
                ctx.http(),
                CreateInteractionResponse::UpdateMessage(
                    CreateInteractionResponseMessage::new()
                        .content(&final_text)
                        .components(vec![])
                        .allowed_mentions(CreateAllowedMentions::new()),
                ),
            )
            .await
        {
            warn!(error = %err, "Failed to update message on dodge click; falling back to edit");
            let _ = sent_msg
                .edit(
                    ctx.http(),
                    EditMessage::new()
                        .content(&final_text)
                        .components(vec![])
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
        }
    } else if let Err(err) = sent_msg
        .edit(
            ctx.http(),
            EditMessage::new()
                .content(&final_text)
                .components(vec![])
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(error = %err, "Could not edit tomato throw result message");
    }

    Ok(Some(RoundResult {
        final_message: sent_msg,
        final_text,
        caught_kind,
    }))
}

async fn resolve_throw_outcome(
    state: &AppState,
    attacker: &(UserId, String),
    defender: &(UserId, String),
    kind: TomatoKind,
    dodge_secs: u64,
    dodged_elapsed: Option<Duration>,
) -> Result<(String, Option<TomatoKind>), BotError> {
    let pool = &state.pool;
    let item_name = kind.as_str();

    if let Some(elapsed) = dodged_elapsed {
        let elapsed_ms = elapsed.as_millis();
        if elapsed_ms <= PERFECT_CATCH_WINDOW_MS {
            let catch_res = db::tomato::record_perfect_catch(
                pool,
                attacker.0.get(),
                defender.0.get(),
                item_name,
                elapsed_ms as i64,
            )
            .await?;
            let mut text = perfect_catch_line(
                &attacker.1,
                &defender.1,
                kind,
                elapsed_ms as i64,
                catch_res.is_new_pb,
            );
            if catch_res.dodge_streak >= 3 {
                text.push_str(&format!(
                    "\n🔥 **{}× Dodge Streak!**",
                    catch_res.dodge_streak
                ));
            }
            return Ok((text, Some(kind)));
        }

        let dodge_res =
            db::tomato::record_throw_dodge(pool, attacker.0.get(), defender.0.get(), DODGE_COINS)
                .await?;
        let window_ms = (dodge_secs as u128) * 1000;
        let clutch = window_ms.saturating_sub(elapsed_ms) <= CLUTCH_DODGE_REMAINING_MS;
        let mut text = format!(
            "{} *(+{DODGE_COINS} coins)*",
            dodge_line(&attacker.1, &defender.1, kind, clutch)
        );
        if dodge_res.dodge_streak >= 3 {
            text.push_str(&format!(
                "\n🔥 **{}× Dodge Streak!**",
                dodge_res.dodge_streak
            ));
        }
        return Ok((text, None));
    }

    if matches!(kind, TomatoKind::Mystery) {
        let outcome = roll_mystery_from_unit(roll_unit());
        // Only consume a Tomato Umbrella against harmful Mystery splats (never on Piñata/Boomerang/Dud!).
        if matches!(
            outcome,
            MysteryOutcome::DoubleSplat | MysteryOutcome::GoldenJackpot
        ) && db::tomato::record_umbrella_block(pool, attacker.0.get(), defender.0.get()).await?
        {
            return Ok((umbrella_block_line(&attacker.1, &defender.1, kind), None));
        }

        let text = match outcome {
            MysteryOutcome::DoubleSplat | MysteryOutcome::GoldenJackpot => {
                let base = if matches!(outcome, MysteryOutcome::GoldenJackpot) {
                    60
                } else {
                    40
                };
                let hit_res = db::tomato::record_throw_hit(
                    pool,
                    attacker.0.get(),
                    defender.0.get(),
                    base,
                    true,
                )
                .await?;
                set_target_grace_cooldown(state, defender.0.get());
                let mut line = mystery_outcome_line(
                    &attacker.1,
                    &defender.1,
                    outcome,
                    hit_res.total_coins_earned,
                );
                if hit_res.hit_streak >= 3 {
                    line.push_str(&format!(
                        "\n🔥 **{}× Hit Streak!** *(+{} hot-hand bonus included)*",
                        hit_res.hit_streak, hit_res.streak_bonus_coins
                    ));
                }
                line
            }
            MysteryOutcome::CoinPinata => {
                db::tomato::record_mystery_pinata(pool, attacker.0.get(), defender.0.get(), 25)
                    .await?;
                set_target_grace_cooldown(state, defender.0.get());
                mystery_outcome_line(&attacker.1, &defender.1, outcome, 25)
            }
            MysteryOutcome::Boomerang => {
                db::tomato::record_boomerang(pool, attacker.0.get()).await?;
                mystery_outcome_line(&attacker.1, &defender.1, outcome, 0)
            }
            MysteryOutcome::ConfettiDud => {
                db::tomato::record_confetti_dud(pool, attacker.0.get(), 5).await?;
                mystery_outcome_line(&attacker.1, &defender.1, outcome, 5)
            }
        };
        return Ok((text, None));
    }

    if db::tomato::record_umbrella_block(pool, attacker.0.get(), defender.0.get()).await? {
        return Ok((umbrella_block_line(&attacker.1, &defender.1, kind), None));
    }

    let base_coins = kind.hit_coins();
    let hit_res =
        db::tomato::record_throw_hit(pool, attacker.0.get(), defender.0.get(), base_coins, true)
            .await?;
    set_target_grace_cooldown(state, defender.0.get());

    let mut text = format!(
        "{} *(+{} coins)*",
        splat_line(&attacker.1, &defender.1, kind),
        hit_res.total_coins_earned
    );
    if hit_res.hit_streak >= 3 {
        text.push_str(&format!(
            "\n🔥 **{}× Hit Streak!** *(+{} hot-hand bonus included)*",
            hit_res.hit_streak, hit_res.streak_bonus_coins
        ));
    }
    Ok((text, None))
}

fn set_target_grace_cooldown(state: &AppState, target_id: u64) {
    let now = Instant::now();
    if state.tomato_target_cooldowns.len() > 1000 {
        state
            .tomato_target_cooldowns
            .retain(|_, until| *until > now);
    }
    state.tomato_target_cooldowns.insert(
        target_id,
        now + Duration::from_secs(TARGET_HIT_COOLDOWN_SECS),
    );
}
