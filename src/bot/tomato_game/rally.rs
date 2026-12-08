use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateButton, UserId,
};
use tracing::warn;

use crate::bot::ui::{send_v2_deferred, unicode_emoji, v2_channel_message};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::state::AppState;

use super::cards::{action_card, edit_v2_message, update_or_edit_v2};
use super::flavor::{
    MysteryOutcome, dodge_line, mystery_outcome_line, perfect_catch_line, roll_mystery_from_unit,
    splat_line, umbrella_block_line, windup_line,
};
use super::splatted::apply_splatted_status;
use super::throw::spawn_ephemeral_notice;
use super::{
    CLUTCH_DODGE_REMAINING_MS, DODGE_COINS, MAX_RALLY_VOLLEYS, PERFECT_CATCH_WINDOW_MS,
    TARGET_HIT_COOLDOWN_SECS, TomatoKind, UserSetGuard, roll_unit,
    tomato_runtime_scope_bucket_from_key,
};

pub(super) struct RoundResult {
    pub final_message: serenity::Message,
    pub final_text: String,
    pub final_color: Color,
    pub caught_kind: Option<TomatoKind>,
    pub was_splat: bool,
    pub offered_caprese: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_single_throw(
    ctx: BotContext<'_>,
    gid: u64,
    scope_key: &str,
    round: usize,
    attacker: &(UserId, String),
    defender: &(UserId, String),
    kind: TomatoKind,
    target_lock: UserSetGuard<(u64, u64)>,
    throw_back_id: Option<&str>,
    wipe_btn_id: Option<&str>,
    caprese_mozz_id: Option<&str>,
) -> Result<Option<RoundResult>, BotError> {
    let state = ctx.data();
    let pool = &state.pool;
    let item_name = kind.as_str();
    let dodge_secs = kind.dodge_window_secs();
    let dodge_id = format!("tomato_dodge_{}_{round}", ctx.id());
    let button = CreateButton::new(&dodge_id)
        .label("Dodge!")
        .emoji(unicode_emoji("🏃"))
        .style(ButtonStyle::Primary);

    // Add +1s visual cushion to Discord's rounded `<t:...:R>` display to offset HTTP round-trip.
    let deadline_unix = (Utc::now() + chrono::Duration::seconds(dodge_secs as i64 + 1)).timestamp();
    let announcement = windup_line(&attacker.1, defender.0.get(), kind, deadline_unix, round);
    let windup_card = action_card(
        kind.embed_color(),
        announcement,
        Some("Tap within 1.75s for a Perfect Catch!"),
        vec![button],
    );

    let dodge_filter = dodge_id.clone();
    let mut collector_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == dodge_filter)
        .timeout(Duration::from_secs(dodge_secs + 7))
        .stream();

    let mut sent_msg = if round == 1 {
        match send_v2_deferred(
            ctx,
            windup_card,
            CreateAllowedMentions::new().users(vec![defender.0]),
        )
        .await
        {
            Ok(m) => m,
            Err(err) => {
                drop(target_lock);
                let _ =
                    db::tomato::add_to_inventory(pool, scope_key, attacker.0.get(), item_name, 1)
                        .await;
                return Err(err);
            }
        }
    } else {
        match ctx
            .channel_id()
            .send_message(
                ctx.http(),
                v2_channel_message(
                    windup_card,
                    CreateAllowedMentions::new().users(vec![defender.0]),
                ),
            )
            .await
        {
            Ok(m) => m,
            Err(err) => {
                drop(target_lock);
                let _ =
                    db::tomato::add_to_inventory(pool, scope_key, attacker.0.get(), item_name, 1)
                        .await;
                warn!(round, error = %err, "Failed to post Throw Back volley card; refunded tomato");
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
                let _ = db::tomato::add_to_inventory(pool, scope_key, attacker.0.get(), item_name, 1).await;
                let restart_card = action_card(
                    Color::DARK_GREY,
                    format!(
                        "⚙️ Bot's restarting, so **{}**'s **{item_name}** went right back in their bag.",
                        attacker.1
                    ),
                    None,
                    vec![],
                );
                let _ = edit_v2_message(
                    ctx.http(),
                    &mut sent_msg,
                    restart_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                return Ok(None);
            }
            res = tokio::time::timeout_at(deadline, collector_stream.next()) => res.ok().flatten(),
        };

        let Some(comp) = next_event else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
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
    let resolved = resolve_throw_outcome(
        ctx,
        &state,
        gid,
        scope_key,
        attacker,
        defender,
        kind,
        dodge_secs,
        dodged_elapsed,
    )
    .await;
    drop(target_lock);

    let (final_text, final_color, caught_kind, was_splat) = match resolved {
        Ok(res) => res,
        Err(err) => {
            // Best-effort refund so a transient DB error never permanently eats the player's tomato.
            let _ =
                db::tomato::add_to_inventory(pool, scope_key, attacker.0.get(), item_name, 1).await;
            let err_card = action_card(
                Color::DARK_GREY,
                "⚠️ Something went wrong with that throw, so your tomato was returned to your bag!",
                None,
                vec![],
            );
            if let Some(comp) = dodge_comp {
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    &mut sent_msg,
                    err_card,
                    CreateAllowedMentions::new(),
                )
                .await;
            } else {
                let _ = edit_v2_message(
                    ctx.http(),
                    &mut sent_msg,
                    err_card,
                    CreateAllowedMentions::new(),
                )
                .await;
            }
            return Err(err);
        }
    };

    let offer_caprese = was_splat && caprese_mozz_id.is_some();
    let (card_text, footer, buttons) = match throw_back_id {
        Some(tb_id) => {
            let next_kind = match caught_kind {
                Some(k) => Some(k),
                None => {
                    super::throw::pick_fallback_tomato(pool, scope_key, defender.0.get(), false)
                        .await
                        .0
                }
            };
            let (label, emoji_str) = match next_kind {
                Some(k) => (format!("Throw Back ({})!", k.short_name()), k.emoji()),
                None => ("Throw Back!".to_string(), "🍅"),
            };
            let mut btns = vec![
                CreateButton::new(tb_id)
                    .label(label)
                    .emoji(unicode_emoji(emoji_str))
                    .style(ButtonStyle::Danger),
            ];
            if was_splat && let Some(wipe_id) = wipe_btn_id {
                btns.push(
                    CreateButton::new(wipe_id)
                        .label("Wipe Clean!")
                        .emoji(unicode_emoji("🌿"))
                        .style(ButtonStyle::Success),
                );
            }
            let foot = if let Some(mozz_id) = caprese_mozz_id.filter(|_| was_splat) {
                btns.push(
                    CreateButton::new(mozz_id)
                        .label("Add Mozzarella!")
                        .emoji(unicode_emoji("🧀"))
                        .style(ButtonStyle::Primary),
                );
                Some(
                    "20s to fire back · Friends can Wipe Clean with Fresh Basil or Add Mozzarella for a Caprese!",
                )
            } else if was_splat && wipe_btn_id.is_some() {
                Some(
                    "20s to fire back · Friends can tap Wipe Clean with Fresh Basil for a +5c hero bonus!",
                )
            } else {
                Some("20s to fire back!")
            };
            (final_text.clone(), foot, btns)
        }
        None => (
            format!(
                "{final_text}\n🏁 *What a {MAX_RALLY_VOLLEYS}-volley food fight! Pausing to catch our breath!*"
            ),
            None,
            vec![],
        ),
    };
    let result_card = action_card(final_color, card_text, footer, buttons);
    if let Some(comp) = dodge_comp {
        update_or_edit_v2(
            ctx.http(),
            &comp,
            &mut sent_msg,
            result_card,
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Err(err) = edit_v2_message(
        ctx.http(),
        &mut sent_msg,
        result_card,
        CreateAllowedMentions::new(),
    )
    .await
    {
        warn!(error = %err, "Could not edit tomato throw result card");
    }

    // Roll spontaneous Goose Chaos Event asynchronously so Throw Back! / Wipe Clean! buttons
    // never miss their 3-second interaction ACK window while Goose spawns.
    if round == 1
        && let Some(gid) = ctx.guild_id()
    {
        let http = ctx.serenity_context().http.clone();
        let st = state.clone();
        let ch_id = ctx.channel_id();
        let actor_uid = attacker.0.get();
        tokio::spawn(async move {
            if let Some(banner) = crate::bot::goose::maybe_trigger_natural_spawn(
                &http,
                &st,
                gid.get(),
                ch_id.get(),
                actor_uid,
                crate::db::goose::GooseSpawnSource::TomatoThrow,
            )
            .await
                && banner.channel_id != ch_id.get()
            {
                let _ = ch_id
                    .send_message(
                        &http,
                        serenity::CreateMessage::new()
                            .content(banner.chat_shoutout(ch_id.get()))
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
            }
        });
    }

    Ok(Some(RoundResult {
        final_message: sent_msg,
        final_text,
        final_color,
        caught_kind,
        was_splat,
        offered_caprese: offer_caprese,
    }))
}

fn format_hit_scoreboard(
    thrower: &str,
    target: &str,
    hit_res: &db::tomato::ThrowHitOutcome,
) -> String {
    let mut extras = Vec::new();
    if hit_res.hit_streak >= 3 {
        extras.push(format!(
            "🔥 {}× Hit Streak +{}",
            hit_res.hit_streak, hit_res.streak_bonus_coins
        ));
    }
    if hit_res.basil_bonus_coins > 0 {
        extras.push(format!(
            "🌿 Fresh Basil Buff +{}",
            hit_res.basil_bonus_coins
        ));
    }
    let extra_note = if extras.is_empty() {
        String::new()
    } else {
        format!(" *({})*", extras.join(" · "))
    };
    let coin_word = if hit_res.total_coins_earned == 1 {
        "coin"
    } else {
        "coins"
    };
    format!(
        "💰 **{thrower}** earned **+{} {coin_word}**{extra_note} · **{target}** got splatted",
        hit_res.total_coins_earned
    )
}

#[allow(clippy::too_many_arguments)]
async fn resolve_throw_outcome(
    ctx: BotContext<'_>,
    state: &AppState,
    gid: u64,
    scope_key: &str,
    attacker: &(UserId, String),
    defender: &(UserId, String),
    kind: TomatoKind,
    dodge_secs: u64,
    dodged_elapsed: Option<Duration>,
) -> Result<(String, Color, Option<TomatoKind>, bool), BotError> {
    let pool = &state.pool;
    let item_name = kind.as_str();
    let guild_id = serenity::GuildId::new(gid);
    let scope_bucket = tomato_runtime_scope_bucket_from_key(scope_key, gid);

    if let Some(elapsed) = dodged_elapsed {
        let elapsed_ms = elapsed.as_millis();
        if elapsed_ms <= PERFECT_CATCH_WINDOW_MS {
            let catch_res = db::tomato::record_perfect_catch(
                pool,
                scope_key,
                attacker.0.get(),
                defender.0.get(),
                item_name,
                elapsed_ms as i64,
            )
            .await?;
            let streak_note = if catch_res.dodge_streak >= 3 {
                format!(" · 🔥 {}× Dodge Streak", catch_res.dodge_streak)
            } else {
                String::new()
            };
            let text = format!(
                "{}\n🧤 **{}** kept **{}**'s **{item_name}** (+1 Perfect Catch, 0 coins){streak_note}",
                perfect_catch_line(
                    &attacker.1,
                    &defender.1,
                    kind,
                    elapsed_ms as i64,
                    catch_res.is_new_pb,
                ),
                defender.1,
                attacker.1,
            );
            return Ok((text, Color::GOLD, Some(kind), false));
        }

        let dodge_res = db::tomato::record_throw_dodge(
            pool,
            scope_key,
            attacker.0.get(),
            defender.0.get(),
            DODGE_COINS,
        )
        .await?;
        let window_ms = (dodge_secs as u128) * 1000;
        let clutch = window_ms.saturating_sub(elapsed_ms) <= CLUTCH_DODGE_REMAINING_MS;
        let mut extras = Vec::new();
        if dodge_res.dodge_streak >= 3 {
            extras.push(format!("🔥 {}× Dodge Streak", dodge_res.dodge_streak));
        }
        if dodge_res.basil_bonus_coins > 0 {
            extras.push(format!(
                "🌿 Fresh Basil Buff +{}",
                dodge_res.basil_bonus_coins
            ));
        }
        let extra_note = if extras.is_empty() {
            String::new()
        } else {
            format!(" *({})*", extras.join(" · "))
        };
        let coin_word = if dodge_res.total_coins_earned == 1 {
            "coin"
        } else {
            "coins"
        };
        let text = format!(
            "{}\n💰 **{}** earned **+{} {coin_word}**{extra_note} · **{}** missed",
            dodge_line(&attacker.1, &defender.1, kind, clutch),
            defender.1,
            dodge_res.total_coins_earned,
            attacker.1,
        );
        return Ok((text, Color::TEAL, None, false));
    }

    if matches!(kind, TomatoKind::Mystery) {
        let outcome = roll_mystery_from_unit(roll_unit());
        // Only consume a Tomato Umbrella against harmful Mystery splats (never on Piñata/Boomerang/Dud!).
        if matches!(
            outcome,
            MysteryOutcome::DoubleSplat | MysteryOutcome::GoldenJackpot
        ) && db::tomato::record_umbrella_block(
            pool,
            scope_key,
            attacker.0.get(),
            defender.0.get(),
        )
        .await?
        {
            return Ok((
                format!(
                    "{}\n☂️ **{}** stayed spotless (1 Umbrella used, 0 coins) · **{}**'s hit streak reset",
                    umbrella_block_line(&attacker.1, &defender.1, kind),
                    defender.1,
                    attacker.1,
                ),
                Color::BLUE,
                None,
                false,
            ));
        }

        let (text, color, splatted) = match outcome {
            MysteryOutcome::DoubleSplat | MysteryOutcome::GoldenJackpot => {
                let (base, accent) = if matches!(outcome, MysteryOutcome::GoldenJackpot) {
                    (60, Color::GOLD)
                } else {
                    (40, Color::PURPLE)
                };
                let hit_res = db::tomato::record_throw_hit(
                    pool,
                    scope_key,
                    attacker.0.get(),
                    defender.0.get(),
                    base,
                    true,
                )
                .await?;
                set_target_grace_cooldown(state, scope_bucket, defender.0.get());
                let splat_until =
                    apply_splatted_status(ctx.http(), ctx.cache(), state, guild_id, defender.0)
                        .await
                        .ok()
                        .flatten();
                let splat_tag = splat_until
                    .map(|until| {
                        format!(
                            "\n🍅 **{}** is now **SPLATTED** *(fades <t:{until}:R> · wipe clean with `/basil`!)*",
                            defender.1
                        )
                    })
                    .unwrap_or_default();
                let line = format!(
                    "{}\n{}{splat_tag}",
                    mystery_outcome_line(
                        &attacker.1,
                        &defender.1,
                        outcome,
                        hit_res.total_coins_earned
                    ),
                    format_hit_scoreboard(&attacker.1, &defender.1, &hit_res),
                );
                (line, accent, splat_until.is_some())
            }
            MysteryOutcome::CoinPinata => {
                db::tomato::record_mystery_pinata(
                    pool,
                    scope_key,
                    attacker.0.get(),
                    defender.0.get(),
                    25,
                )
                .await?;
                set_target_grace_cooldown(state, scope_bucket, defender.0.get());
                (
                    mystery_outcome_line(&attacker.1, &defender.1, outcome, 25),
                    Color::GOLD,
                    false,
                )
            }
            MysteryOutcome::Boomerang => {
                db::tomato::record_boomerang(pool, scope_key, attacker.0.get()).await?;
                let splat_tag = if let Ok(Some(until)) =
                    apply_splatted_status(ctx.http(), ctx.cache(), state, guild_id, attacker.0)
                        .await
                {
                    format!(
                        "\n🍅 **{}** is now **SPLATTED** *(fades <t:{until}:R> · wipe clean with `/basil`!)*",
                        attacker.1
                    )
                } else {
                    String::new()
                };
                (
                    format!(
                        "{}{splat_tag}",
                        mystery_outcome_line(&attacker.1, &defender.1, outcome, 0)
                    ),
                    Color::ORANGE,
                    false,
                )
            }
            MysteryOutcome::ConfettiDud => {
                db::tomato::record_confetti_dud(pool, scope_key, attacker.0.get(), 5).await?;
                (
                    mystery_outcome_line(&attacker.1, &defender.1, outcome, 5),
                    Color::PURPLE,
                    false,
                )
            }
        };
        return Ok((text, color, None, splatted));
    }

    if db::tomato::record_umbrella_block(pool, scope_key, attacker.0.get(), defender.0.get())
        .await?
    {
        return Ok((
            format!(
                "{}\n☂️ **{}** stayed spotless (1 Umbrella used, 0 coins) · **{}**'s hit streak reset",
                umbrella_block_line(&attacker.1, &defender.1, kind),
                defender.1,
                attacker.1,
            ),
            Color::BLUE,
            None,
            false,
        ));
    }

    let base_coins = kind.hit_coins();
    let hit_res = db::tomato::record_throw_hit(
        pool,
        scope_key,
        attacker.0.get(),
        defender.0.get(),
        base_coins,
        true,
    )
    .await?;
    set_target_grace_cooldown(state, scope_bucket, defender.0.get());
    let splat_until = apply_splatted_status(ctx.http(), ctx.cache(), state, guild_id, defender.0)
        .await
        .ok()
        .flatten();
    let splat_tag = splat_until
        .map(|until| {
            format!(
                "\n🍅 **{}** is now **SPLATTED** *(fades <t:{until}:R> · wipe clean with `/basil`!)*",
                defender.1
            )
        })
        .unwrap_or_default();

    let text = format!(
        "{}\n{}{splat_tag}",
        splat_line(&attacker.1, &defender.1, kind),
        format_hit_scoreboard(&attacker.1, &defender.1, &hit_res),
    );
    Ok((text, kind.embed_color(), None, splat_until.is_some()))
}

fn set_target_grace_cooldown(state: &AppState, scope_bucket: u64, target_id: u64) {
    let now = Instant::now();
    if state.tomato_target_cooldowns.len() > 1000 {
        state
            .tomato_target_cooldowns
            .retain(|_, until| *until > now);
    }
    state.tomato_target_cooldowns.insert(
        (scope_bucket, target_id),
        now + Duration::from_secs(TARGET_HIT_COOLDOWN_SECS),
    );
}
