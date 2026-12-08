use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateInteractionResponse, Member, Permissions, UserId,
};

use crate::bot::busy::{ChannelBusyLevel, channel_busy_level};
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{send_v2_deferred, unicode_emoji};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::cards::{action_card, edit_v2_message, update_or_edit_v2};
use super::duel_round::{RoundOutcome, run_duel_round};
use super::throw::spawn_ephemeral_notice;
use super::{
    UserSetGuard, ensure_configured_guild, ensure_game_channel_allowed,
    reject_with_cooldown_refund, tomato_runtime_scope_bucket,
};

const CHALLENGE_TIMEOUT_SECS: u64 = 30;
const REMATCH_WINDOW_SECS: u64 = 20;
const MAX_DUEL_ROUNDS: usize = 5;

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
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    let challenger = ctx.author();
    let wager = wager.unwrap_or(50).clamp(0, 500);

    if opponent.user.id == challenger.id {
        return reject_with_cooldown_refund(ctx, "You can't duel yourself! Find a worthy rival.")
            .await;
    }
    if opponent.user.bot() {
        return reject_with_cooldown_refund(
            ctx,
            "Bots have unfair reflexes! Challenge a human instead.",
        )
        .await;
    }

    let guild_id = serenity::GuildId::new(gid);
    {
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
            .unwrap_or(false);
        if !can_view {
            return reject_with_cooldown_refund(ctx, "Your opponent can't see this channel!").await;
        }
    }

    let state = ctx.data();
    if channel_busy_level(&state, ctx.cache(), guild_id, ctx.channel_id()).await
        == ChannelBusyLevel::VeryBusy
    {
        return reject_with_cooldown_refund(
            ctx,
            "🤠 This channel is moving super fast right now! Challenge them to a duel once chat settles down, or hop into a quieter channel.",
        )
        .await;
    }
    let pool = &state.pool;
    let c_id = challenger.id.get();
    let o_id = opponent.user.id.get();
    if state
        .is_privacy_restricted(gid, c_id, "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to duel again.",
        )
        .await;
    }
    if state
        .is_privacy_restricted(gid, o_id, "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of game participation via privacy settings.",
                opponent.display_name()
            ),
        )
        .await;
    }
    let gcfg = state.guild_config(gid).await;
    if !ensure_game_channel_allowed(ctx, gid, &gcfg).await? {
        return Ok(());
    }
    let scope_key = gcfg.tomato_scope_key.as_str();
    let scope_bucket = tomato_runtime_scope_bucket(&gcfg);
    let c_stats = db::tomato::get_stats(pool, scope_key, c_id).await?;
    let o_stats = db::tomato::get_stats(pool, scope_key, o_id).await?;

    if c_stats.as_ref().is_some_and(|s| s.opted_out) {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` first!",
        )
        .await;
    }
    if c_stats.as_ref().is_some_and(|s| s.basil_only) {
        return reject_with_cooldown_refund(
            ctx,
            "🌿 You're in **Basil-Only** cozy mode! Switch to Full Game in `/tomato-optout` to duel, or start a cozy `/caprese` Kitchen Rush.",
        )
        .await;
    }
    if o_stats.as_ref().is_some_and(|s| s.opted_out) {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of the Tomato Game.",
                opponent.display_name()
            ),
        )
        .await;
    }
    if o_stats.as_ref().is_some_and(|s| s.basil_only) {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🌿 **{}** is in **Basil-Only** cozy mode (no duels)! Team up with them in `/caprese` or send `/basil` instead.",
                opponent.display_name()
            ),
        )
        .await;
    }

    let c_coins = c_stats.as_ref().map(|s| s.coins).unwrap_or(0);
    let o_coins = o_stats.as_ref().map(|s| s.coins).unwrap_or(0);
    if wager > 0 && c_coins < wager {
        return reject_with_cooldown_refund(
            ctx,
            format!("You don't have enough coins to wager **{wager}** (you have **{c_coins}**)."),
        )
        .await;
    }
    if wager > 0 && o_coins < wager {
        let coin_word = if wager == 1 { "coin" } else { "coins" };
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "**{}** doesn't have **{wager} {coin_word}** to match that wager (try a smaller wager or `0` for a friendly duel!).",
                opponent.display_name()
            ),
        )
        .await;
    }

    let Some(_duel_guard) = UserSetGuard::try_acquire_pair(
        &state.tomato_active_duels,
        (scope_bucket, c_id),
        (scope_bucket, o_id),
    ) else {
        return reject_with_cooldown_refund(
            ctx,
            "One of you is already in a duel. Wait for it to wrap up!",
        )
        .await;
    };

    let c_name = invoker_display_name(ctx).await;
    let o_name = opponent.display_name().to_string();
    let wager_coin_word = if wager == 1 { "Coin" } else { "Coins" };
    let wager_label = if wager > 0 {
        format!(" for **{wager} Tomato {wager_coin_word}**")
    } else {
        " *(friendly match, no coins or W-L record on the line)*".to_string()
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

    for round in 1..=MAX_DUEL_ROUNDS {
        let outcome = run_duel_round(
            ctx,
            gid,
            scope_key,
            &mut msg,
            round,
            challenger.id,
            &c_name,
            opponent.user.id,
            &o_name,
            wager,
            &wager_label,
            wager_coin_word,
        )
        .await?;

        let RoundOutcome::Finished { color, text, click } = outcome else {
            return Ok(());
        };

        let can_rematch = if round < MAX_DUEL_ROUNDS {
            let c_ok = !state
                .is_privacy_restricted(gid, c_id, "game_participation")
                .await
                && db::tomato::get_stats(pool, scope_key, c_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|s| !s.opted_out && !s.basil_only && s.coins >= wager);
            let o_ok = !state
                .is_privacy_restricted(gid, o_id, "game_participation")
                .await
                && db::tomato::get_stats(pool, scope_key, o_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|s| !s.opted_out && !s.basil_only && s.coins >= wager);
            c_ok && o_ok
        } else {
            false
        };

        if !can_rematch {
            let final_card = action_card(color, text, None, vec![]);
            if let Some(comp) = click {
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    &mut msg,
                    final_card,
                    CreateAllowedMentions::new(),
                )
                .await;
            } else {
                let _ = edit_v2_message(
                    ctx.http(),
                    &mut msg,
                    final_card,
                    CreateAllowedMentions::new(),
                )
                .await;
            }
            return Ok(());
        }

        // Offer a 20-second Rematch button (requires BOTH duelists to click Rematch -> Accept).
        let rematch_id = format!("duel_rematch_{}_{round}", ctx.id());
        let rm_acc_id = format!("duel_rmacc_{}_{round}", ctx.id());
        let rm_dec_id = format!("duel_rmdec_{}_{round}", ctx.id());
        let rm_ids = [rematch_id.clone(), rm_acc_id.clone(), rm_dec_id.clone()];
        let mut rm_stream = ComponentInteractionCollector::new(ctx.serenity_context())
            .filter(move |i| rm_ids.iter().any(|id| id == i.data.custom_id.as_str()))
            .timeout(Duration::from_secs(REMATCH_WINDOW_SECS * 2 + 5))
            .stream();

        let finish_card = action_card(
            color,
            &text,
            Some("20s to call for a rematch!"),
            vec![
                CreateButton::new(&rematch_id)
                    .label("Rematch")
                    .emoji(unicode_emoji("🔄"))
                    .style(ButtonStyle::Primary),
            ],
        );
        if let Some(comp) = click {
            update_or_edit_v2(
                ctx.http(),
                &comp,
                &mut msg,
                finish_card,
                CreateAllowedMentions::new(),
            )
            .await;
        } else {
            let _ = edit_v2_message(
                ctx.http(),
                &mut msg,
                finish_card,
                CreateAllowedMentions::new(),
            )
            .await;
        }

        let mut proposer: Option<UserId> = None;
        let mut rm_deadline =
            tokio::time::Instant::now() + Duration::from_secs(REMATCH_WINDOW_SECS);
        let mut rematch_accepted = false;

        loop {
            let click = tokio::select! {
                _ = state.shutdown.cancelled() => None,
                res = tokio::time::timeout_at(rm_deadline, rm_stream.next()) => res.ok().flatten(),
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
                    "Only the two duelists can call a rematch!".to_string(),
                );
                continue;
            }
            let cid = comp.data.custom_id.as_str();
            if cid == rematch_id && proposer.is_none() {
                proposer = Some(comp.user.id);
                let (p_name, other_id) = if is_c {
                    (&c_name, opponent.user.id)
                } else {
                    (&o_name, challenger.id)
                };
                let prompt = action_card(
                    Color::GOLD,
                    format!(
                        "{text}\n\n🔄 **{p_name}** wants a rematch{wager_label}! <@{}>, you in?",
                        other_id.get()
                    ),
                    Some("20s to accept or decline rematch."),
                    vec![
                        CreateButton::new(&rm_acc_id)
                            .label("Accept Rematch")
                            .emoji(unicode_emoji("🍅"))
                            .style(ButtonStyle::Success),
                        CreateButton::new(&rm_dec_id)
                            .label("Decline")
                            .emoji(unicode_emoji("🏳️"))
                            .style(ButtonStyle::Secondary),
                    ],
                );
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    &mut msg,
                    prompt,
                    CreateAllowedMentions::new().users(vec![other_id]),
                )
                .await;
                rm_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(REMATCH_WINDOW_SECS);
            } else if let Some(prop_id) = proposer {
                if comp.user.id == prop_id {
                    spawn_ephemeral_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Waiting for the other duelist to respond!".to_string(),
                    );
                    continue;
                }
                if cid == rm_dec_id {
                    let final_card = action_card(color, &text, None, vec![]);
                    update_or_edit_v2(
                        ctx.http(),
                        &comp,
                        &mut msg,
                        final_card,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                    return Ok(());
                }
                if cid == rm_acc_id || cid == rematch_id {
                    let _ = comp
                        .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
                        .await;
                    rematch_accepted = true;
                    break;
                }
            }
        }

        if !rematch_accepted {
            let final_card = action_card(color, &text, None, vec![]);
            let _ = edit_v2_message(
                ctx.http(),
                &mut msg,
                final_card,
                CreateAllowedMentions::new(),
            )
            .await;
            return Ok(());
        }
    }

    Ok(())
}
