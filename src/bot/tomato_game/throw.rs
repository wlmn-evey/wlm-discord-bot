use std::time::{Duration, Instant};

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateInteractionResponse, CreateInteractionResponseMessage, Member, Permissions, UserId,
};

use crate::bot::busy::{
    ChannelBusyLevel, channel_busy_level, try_claim_very_busy_tomato_slot,
    very_busy_tomato_remaining,
};
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{send_v2_deferred, v2_channel_message};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::caprese_combo::{
    CapreseClickOutcome, handle_caprese_combo_click, is_target_on_caprese_cooldown,
};
use super::cards::{action_card, edit_v2_message, settled_throw_card, update_or_edit_v2};
use super::flavor::backfire_line;
use super::rally::execute_single_throw;
use super::{
    MAX_RALLY_VOLLEYS, THROW_BACK_WINDOW_SECS, TomatoKind, UserSetGuard, ensure_configured_guild,
    ensure_game_channel_allowed, reject_with_cooldown_refund, roll_chance,
    tomato_runtime_scope_bucket, tomato_runtime_scope_bucket_from_key,
};

async fn autocomplete_tomato_items<'a>(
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
    let scope_key = state.tomato_scope_key(gid).await;
    let inv = db::tomato::get_inventory(&state.pool, &scope_key, ctx.author().id.get())
        .await
        .unwrap_or_default();
    let needle = partial.trim().to_lowercase();
    let mut choices: Vec<(u8, serenity::AutocompleteChoice<'a>)> = inv
        .into_iter()
        .filter_map(|item| {
            let kind = TomatoKind::from_item_name(&item.item_name)?;
            if !needle.is_empty() && !item.item_name.to_lowercase().contains(&needle) {
                return None;
            }
            let label = format!(
                "{} {} (×{} · {}s dodge)",
                kind.emoji(),
                kind.as_str(),
                item.quantity,
                kind.dodge_window_secs()
            );
            Some((
                kind.rarity_rank(),
                serenity::AutocompleteChoice::new(label, kind.as_str().to_string()),
            ))
        })
        .collect();
    choices.sort_by_key(|a| std::cmp::Reverse(a.0));
    let choices_vec: Vec<_> = choices.into_iter().map(|(_, c)| c).collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices_vec)
}

pub(super) async fn pick_fallback_tomato(
    pool: &sqlx::PgPool,
    scope_key: &str,
    user_id: u64,
    allow_golden: bool,
) -> (Option<TomatoKind>, bool) {
    let Ok(inv) = db::tomato::get_inventory(pool, scope_key, user_id).await else {
        return (None, false);
    };
    let has_golden = inv
        .iter()
        .any(|i| i.item_name == TomatoKind::Golden.as_str() && i.quantity > 0);
    for kind in TomatoKind::FALLBACK_ORDER {
        if !allow_golden && matches!(kind, TomatoKind::Golden) {
            continue;
        }
        if inv
            .iter()
            .any(|i| i.item_name == kind.as_str() && i.quantity > 0)
        {
            return (Some(kind), has_golden);
        }
    }
    (None, has_golden)
}

pub(super) fn spawn_ephemeral_notice(
    http: std::sync::Arc<serenity::Http>,
    comp: ComponentInteraction,
    msg: String,
) {
    tokio::spawn(async move {
        let _ = comp
            .create_response(
                &http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content(msg)
                        .ephemeral(true),
                ),
            )
            .await;
    });
}

/// Toss a tomato at someone (watch for Perfect Catches and Throw Back rallies!)
#[poise::command(slash_command, guild_only, user_cooldown = 5)]
pub async fn tomato(
    ctx: BotContext<'_>,
    #[description = "Who do you want to throw a tomato at?"] target: Member,
    #[description = "Which tomato to throw (picks one from your bag if left blank)"]
    #[autocomplete = "autocomplete_tomato_items"]
    item: Option<String>,
) -> Result<(), BotError> {
    execute_tomato_throw(ctx, target, item).await
}

/// Shared tomato throw execution used by `/tomato` and the `🍅 Toss Tomato` user context menu.
pub(crate) async fn execute_tomato_throw(
    ctx: BotContext<'_>,
    target: Member,
    item: Option<String>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    let thrower = ctx.author();
    if target.user.id == thrower.id {
        return reject_with_cooldown_refund(ctx, "You can't throw a tomato at yourself!").await;
    }
    if target.user.bot() {
        return reject_with_cooldown_refund(
            ctx,
            "You can't throw tomatoes at bots. They can't dodge!",
        )
        .await;
    }

    let guild_id = serenity::GuildId::new(gid);
    // Prevent farming unreachable targets in private channels or threads they cannot view.
    {
        let target_can_view = ctx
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
                    g.user_permissions_in(ch, &target)
                        .contains(Permissions::VIEW_CHANNEL),
                )
            })
            .unwrap_or(false);
        if !target_can_view {
            return reject_with_cooldown_refund(
                ctx,
                "They can't see this channel, so that wouldn't be fair!",
            )
            .await;
        }
    }

    let state = ctx.data();
    let pool = &state.pool;
    if state
        .is_privacy_restricted(gid, thrower.id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to play again.",
        )
        .await;
    }
    if state
        .is_privacy_restricted(gid, target.user.id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of game participation via privacy settings.",
                target.display_name()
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
    let thrower_stats = db::tomato::get_stats(pool, scope_key, thrower.id.get()).await?;
    if thrower_stats.as_ref().is_some_and(|s| s.opted_out) {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` to jump back in!",
        )
        .await;
    }
    if thrower_stats.as_ref().is_some_and(|s| s.basil_only) {
        return reject_with_cooldown_refund(
            ctx,
            "🌿 You're in **Basil-Only** cozy mode! Send `/basil` garnishes, join `/caprese`, or switch to Full Game in `/tomato-optout` to toss tomatoes.",
        )
        .await;
    }
    let target_stats = db::tomato::get_stats(pool, scope_key, target.user.id.get()).await?;
    if target_stats.as_ref().is_some_and(|s| s.opted_out) {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of the Tomato Game.",
                target.display_name()
            ),
        )
        .await;
    }
    if target_stats.as_ref().is_some_and(|s| s.basil_only) {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🌿 **{}** is in **Basil-Only** cozy mode (no tomato splats)! Send them a `/basil` garnish or team up in `/caprese` instead.",
                target.display_name()
            ),
        )
        .await;
    }

    // Drop the DashMap shard guard BEFORE awaiting Discord HTTP!
    let now_inst = Instant::now();
    let remaining_cooldown_secs = state
        .tomato_target_cooldowns
        .get(&(scope_bucket, target.user.id.get()))
        .and_then(|until| {
            (*until > now_inst).then(|| until.duration_since(now_inst).as_secs().max(1))
        });
    if let Some(rem) = remaining_cooldown_secs {
        let ready_unix = (chrono::Utc::now() + chrono::Duration::seconds(rem as i64)).timestamp();
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** is still wiping off tomato sauce! Try again <t:{ready_unix}:R>.",
                target.display_name()
            ),
        )
        .await;
    }

    let chosen_kind = match item.as_deref() {
        Some(raw) => match TomatoKind::from_item_name(raw) {
            Some(k) => k,
            None => {
                return reject_with_cooldown_refund(
                    ctx,
                    "I don't recognize that tomato! Pick one from the list (Regular, Rotten, Spicy, Mystery, or Golden).",
                )
                .await;
            }
        },
        None => match pick_fallback_tomato(pool, scope_key, thrower.id.get(), true)
            .await
            .0
        {
            Some(k) => k,
            None => {
                return reject_with_cooldown_refund(
                    ctx,
                    "Your tomato bag is empty! Run `/claim`, `/daily`, or `/lootbox` to restock.",
                )
                .await;
            }
        },
    };

    let thrower_name = invoker_display_name(ctx).await;
    let target_name = target.display_name().to_string();

    let is_very_busy = channel_busy_level(&state, ctx.cache(), guild_id, ctx.channel_id()).await
        == ChannelBusyLevel::VeryBusy;
    if is_very_busy && let Some(rem) = very_busy_tomato_remaining(&state, ctx.channel_id().get()) {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🍅 This channel is super lively right now—give chat a quick {rem}s breather, or toss tomatoes in a quieter channel!"
            ),
        )
        .await;
    }

    let Some(first_lock) = UserSetGuard::try_acquire_one(
        &state.tomato_targets_in_flight,
        (scope_bucket, target.user.id.get()),
    ) else {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "⏳ **{target_name}** already has a tomato headed their way. Give them a second!"
            ),
        )
        .await;
    };

    let item_name = chosen_kind.as_str();
    let owned_qty =
        db::tomato::get_item_quantity(pool, scope_key, thrower.id.get(), item_name).await?;
    if owned_qty <= 0 {
        drop(first_lock);
        let inv = db::tomato::get_inventory(pool, scope_key, thrower.id.get()).await?;
        let owned: Vec<String> = inv
            .iter()
            .filter_map(|i| {
                TomatoKind::from_item_name(&i.item_name)
                    .map(|k| format!("{} {} (×{})", k.emoji(), i.item_name, i.quantity))
            })
            .collect();
        let hint = if owned.is_empty() {
            "Your bag is empty! Grab more with `/claim`, `/lootbox`, or `/tomato-shop`.".to_string()
        } else {
            format!("In your bag right now: {}.", owned.join(", "))
        };
        return reject_with_cooldown_refund(
            ctx,
            format!("You don't have any **{item_name}**! {hint}"),
        )
        .await;
    }

    // Defer BEFORE mutating inventory so a slow DB or Discord response never consumes a tomato
    // behind a 3-second interaction timeout.
    ctx.defer().await?;

    let removed =
        db::tomato::remove_from_inventory(pool, scope_key, thrower.id.get(), item_name, 1).await?;
    if !removed {
        drop(first_lock);
        super::refund_user_cooldown(ctx);
        let card = action_card(
            Color::DARK_GREY,
            format!("⚠️ You don't have any **{item_name}** left!"),
            None,
            vec![],
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    // Claim the VeryBusy channel breather ONLY after target lock & inventory deduction succeed,
    // preventing empty-bag DoS while still closing any 1ms race via immediate refund.
    if is_very_busy
        && let Some(rem) = try_claim_very_busy_tomato_slot(&state, ctx.channel_id().get())
    {
        drop(first_lock);
        let _ = db::tomato::add_to_inventory(pool, scope_key, thrower.id.get(), item_name, 1).await;
        super::refund_user_cooldown(ctx);
        let card = action_card(
            Color::DARK_GREY,
            format!(
                "🍅 This channel is super lively right now—give chat a quick {rem}s breather, or toss tomatoes in a quieter channel!"
            ),
            None,
            vec![],
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    run_throw_rally(
        ctx,
        gid,
        scope_key,
        (thrower.id, thrower_name),
        (target.user.id, target_name),
        chosen_kind,
        first_lock,
    )
    .await
}

async fn run_throw_rally(
    ctx: BotContext<'_>,
    gid: u64,
    scope_key: &str,
    mut attacker: (UserId, String),
    mut defender: (UserId, String),
    mut kind: TomatoKind,
    mut target_lock: UserSetGuard<(u64, u64)>,
) -> Result<(), BotError> {
    let state = ctx.data();
    let pool = &state.pool;
    let scope_bucket = tomato_runtime_scope_bucket_from_key(scope_key, gid);

    for round in 1..=MAX_RALLY_VOLLEYS {
        // Rotten Tomato 10% backfire
        if matches!(kind, TomatoKind::Rotten) && roll_chance(0.10) {
            drop(target_lock);
            if let Err(err) = db::tomato::record_backfire(pool, scope_key, attacker.0.get()).await {
                let _ = db::tomato::add_to_inventory(
                    pool,
                    scope_key,
                    attacker.0.get(),
                    kind.as_str(),
                    1,
                )
                .await;
                return Err(err.into());
            }
            let card = action_card(
                Color::DARK_GREEN,
                format!(
                    "{}\n💥 **{}** lost the Rotten Tomato (0 coins, hit streak reset)",
                    backfire_line(&attacker.1),
                    attacker.1
                ),
                None,
                vec![],
            );
            if round == 1 {
                send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
            } else {
                let _ = ctx
                    .channel_id()
                    .send_message(
                        ctx.http(),
                        v2_channel_message(card, CreateAllowedMentions::new()),
                    )
                    .await;
            }
            return Ok(());
        }

        // Subscribe to Throw Back!, Wipe Clean!, & Caprese combo buttons BEFORE rendering the result card.
        let tb_id = (round < MAX_RALLY_VOLLEYS).then(|| format!("tomato_tb_{}_{round}", ctx.id()));
        let wipe_id = tb_id
            .is_some()
            .then(|| format!("tomato_wipe_{}_{round}", ctx.id()));
        let caprese_ok = tb_id.is_some()
            && !is_target_on_caprese_cooldown(&state, scope_bucket, defender.0.get());
        let mozz_id = caprese_ok.then(|| format!("cap_mozz_{}_{round}", ctx.id()));
        let basil_id = caprese_ok.then(|| format!("cap_basil_{}_{round}", ctx.id()));
        let mut tb_stream = tb_id.as_ref().map(|id| {
            let mut ids = vec![id.clone()];
            if let Some(ref w) = wipe_id {
                ids.push(w.clone());
            }
            if let Some(ref m) = mozz_id {
                ids.push(m.clone());
            }
            if let Some(ref b) = basil_id {
                ids.push(b.clone());
            }
            ComponentInteractionCollector::new(ctx.serenity_context())
                .filter(move |i| ids.iter().any(|x| x == i.data.custom_id.as_str()))
                .timeout(Duration::from_secs(
                    kind.dodge_window_secs() + THROW_BACK_WINDOW_SECS * 2 + 12,
                ))
                .stream()
        });

        let Some(outcome) = execute_single_throw(
            ctx,
            gid,
            scope_key,
            round,
            &attacker,
            &defender,
            kind,
            target_lock,
            tb_id.as_deref(),
            wipe_id.as_deref(),
            mozz_id.as_deref(),
        )
        .await?
        else {
            return Ok(());
        };

        let Some(mut tb_stream) = tb_stream.take() else {
            return Ok(());
        };
        let mut msg = outcome.final_message;
        let mut mozz_chef: Option<(UserId, String)> = None;
        let mut tb_deadline =
            tokio::time::Instant::now() + Duration::from_secs(THROW_BACK_WINDOW_SECS);
        let mut next_volley: Option<(TomatoKind, UserSetGuard<(u64, u64)>)> = None;

        loop {
            let next_click = tokio::select! {
                _ = state.shutdown.cancelled() => None,
                res = tokio::time::timeout_at(tb_deadline, tb_stream.next()) => res.ok().flatten(),
            };
            let Some(comp) = next_click else {
                break;
            };
            if comp.guild_id != ctx.guild_id() {
                continue;
            }
            let comp = if outcome.was_splat {
                let caprese_pair = outcome
                    .offered_caprese
                    .then(|| mozz_id.as_deref().zip(basil_id.as_deref()))
                    .flatten();
                match handle_caprese_combo_click(
                    ctx,
                    gid,
                    scope_key,
                    comp,
                    &mut msg,
                    &attacker,
                    &defender,
                    &outcome.final_text,
                    tb_id.as_deref(),
                    wipe_id.as_deref(),
                    caprese_pair,
                    &mut mozz_chef,
                )
                .await
                {
                    Ok(CapreseClickOutcome::Plated) => return Ok(()),
                    Ok(CapreseClickOutcome::Handled { extend_deadline }) => {
                        if extend_deadline {
                            tb_deadline = tokio::time::Instant::now()
                                + Duration::from_secs(THROW_BACK_WINDOW_SECS);
                        }
                        continue;
                    }
                    Err(other_comp) => *other_comp,
                }
            } else {
                comp
            };

            if comp.user.id != defender.0 {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Only the target can throw back! Start your own with `/tomato`.".to_string(),
                );
                continue;
            }
            if state
                .is_privacy_restricted(gid, defender.0.get(), "game_participation")
                .await
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to play again."
                        .to_string(),
                );
                continue;
            }
            if state
                .is_privacy_restricted(gid, attacker.0.get(), "game_participation")
                .await
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    format!(
                        "🛡️ **{}** has opted out of game participation via privacy settings.",
                        attacker.1
                    ),
                );
                break;
            }
            let def_stats = db::tomato::get_stats(pool, scope_key, defender.0.get())
                .await
                .ok()
                .flatten();
            if def_stats
                .as_ref()
                .is_some_and(|s| s.opted_out || s.basil_only)
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Your play mode doesn't allow tomato throws right now. Check `/tomato-optout`!"
                        .to_string(),
                );
                continue;
            }
            let att_stats = db::tomato::get_stats(pool, scope_key, attacker.0.get())
                .await
                .ok()
                .flatten();
            if att_stats
                .as_ref()
                .is_some_and(|s| s.opted_out || s.basil_only)
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    format!(
                        "🛡️ **{}** isn't taking tomato throws right now.",
                        attacker.1
                    ),
                );
                break;
            }

            let Some(next_lock) = UserSetGuard::try_acquire_one(
                &state.tomato_targets_in_flight,
                (scope_bucket, attacker.0.get()),
            ) else {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "They already have a tomato flying at them. Hang tight!".to_string(),
                );
                continue;
            };

            let (chosen, only_golden_left) = match outcome.caught_kind {
                Some(caught)
                    if db::tomato::get_item_quantity(
                        pool,
                        scope_key,
                        defender.0.get(),
                        caught.as_str(),
                    )
                    .await
                    .unwrap_or(0)
                        > 0 =>
                {
                    (Some(caught), false)
                }
                _ => pick_fallback_tomato(pool, scope_key, defender.0.get(), false).await,
            };

            let Some(retaliation_kind) = chosen else {
                drop(next_lock);
                let hint = if only_golden_left {
                    "You only have **✨ Golden Tomatoes** left! Use `/tomato item:Golden Tomato` if you want to throw one.".to_string()
                } else {
                    "Your tomato bag is empty! Run `/claim`, `/daily`, or `/lootbox` to restock."
                        .to_string()
                };
                spawn_ephemeral_notice(ctx.serenity_context().http.clone(), comp, hint);
                continue;
            };

            let removed = db::tomato::remove_from_inventory(
                pool,
                scope_key,
                defender.0.get(),
                retaliation_kind.as_str(),
                1,
            )
            .await
            .unwrap_or(false);
            if !removed {
                drop(next_lock);
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Looks like you just used that tomato. Try clicking again or grab more!"
                        .to_string(),
                );
                continue;
            }

            let cleared = settled_throw_card(ctx, outcome.final_color, &outcome.final_text).await;
            update_or_edit_v2(
                ctx.http(),
                &comp,
                &mut msg,
                cleared,
                CreateAllowedMentions::new(),
            )
            .await;

            next_volley = Some((retaliation_kind, next_lock));
            break;
        }

        if let Some((retal_kind, next_lock)) = next_volley {
            std::mem::swap(&mut attacker, &mut defender);
            kind = retal_kind;
            target_lock = next_lock;
        } else {
            let cleared = settled_throw_card(ctx, outcome.final_color, &outcome.final_text).await;
            let _ =
                edit_v2_message(ctx.http(), &mut msg, cleared, CreateAllowedMentions::new()).await;
            return Ok(());
        }
    }

    Ok(())
}
