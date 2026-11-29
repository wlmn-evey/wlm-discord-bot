use std::time::{Duration, Instant};

use ::serenity::small_fixed_array::FixedString;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteraction, ComponentInteractionCollector, CreateActionRow,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditMessage, Member, Permissions,
    ReactionType, UserId,
};
use tracing::warn;

use crate::bot::moderation::invoker_display_name;
use crate::bot::{BotContext, BotError};
use crate::db;

use super::flavor::backfire_line;
use super::rally::execute_single_throw;
use super::{
    MAX_RALLY_VOLLEYS, THROW_BACK_WINDOW_SECS, TomatoKind, UserSetGuard, ensure_configured_guild,
    roll_chance,
};

async fn autocomplete_tomato_items<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let inv = db::tomato::get_inventory(&ctx.data().pool, ctx.author().id.get())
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

async fn pick_fallback_tomato(
    pool: &sqlx::SqlitePool,
    user_id: u64,
    allow_golden: bool,
) -> (Option<TomatoKind>, bool) {
    let Ok(inv) = db::tomato::get_inventory(pool, user_id).await else {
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
    if !ensure_configured_guild(ctx).await? {
        return Ok(());
    }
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
    if target.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't throw tomatoes at bots. They can't dodge!")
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
            .unwrap_or(true);
        if !target_can_view {
            ctx.send(
                poise::CreateReply::default()
                    .content("They can't see this channel, so that wouldn't be fair!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let pool = &ctx.data().pool;
    if db::tomato::get_stats(pool, thrower.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You're opted out of the Tomato Game. Run `/tomato-optout` to jump back in!",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if db::tomato::get_stats(pool, target.user.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🛡️ **{}** has opted out of the Tomato Game.",
                    target.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Drop the DashMap shard guard BEFORE awaiting Discord HTTP!
    let now_inst = Instant::now();
    let remaining_cooldown_secs = ctx
        .data()
        .tomato_target_cooldowns
        .get(&target.user.id.get())
        .and_then(|until| {
            (*until > now_inst).then(|| until.duration_since(now_inst).as_secs().max(1))
        });
    if let Some(rem) = remaining_cooldown_secs {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🛡️ **{}** is still wiping off tomato sauce! Give them **{rem}s** to recover.",
                    target.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let chosen_kind = match item.as_deref() {
        Some(raw) => match TomatoKind::from_item_name(raw) {
            Some(k) => k,
            None => {
                ctx.send(
                    poise::CreateReply::default()
                        .content("I don't recognize that tomato! Pick one from the list (Regular, Rotten, Spicy, Mystery, or Golden).")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
        },
        None => match pick_fallback_tomato(pool, thrower.id.get(), true).await.0 {
            Some(k) => k,
            None => {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Your tomato bag is empty! Run `/claim`, `/daily`, or `/lootbox` to restock.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
        },
    };

    let thrower_name = invoker_display_name(ctx).await;
    let target_name = target.display_name().to_string();

    let Some(first_lock) =
        UserSetGuard::try_acquire_one(&ctx.data().tomato_targets_in_flight, target.user.id.get())
    else {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "⏳ **{target_name}** already has a tomato headed their way. Give them a second!"
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let item_name = chosen_kind.as_str();
    let removed = db::tomato::remove_from_inventory(pool, thrower.id.get(), item_name, 1).await?;
    if !removed {
        drop(first_lock);
        let inv = db::tomato::get_inventory(pool, thrower.id.get()).await?;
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
        ctx.send(
            poise::CreateReply::default()
                .content(format!("You don't have any **{item_name}**! {hint}"))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    run_throw_rally(
        ctx,
        (thrower.id, thrower_name),
        (target.user.id, target_name),
        chosen_kind,
        first_lock,
    )
    .await
}

async fn run_throw_rally(
    ctx: BotContext<'_>,
    mut attacker: (UserId, String),
    mut defender: (UserId, String),
    mut kind: TomatoKind,
    mut target_lock: UserSetGuard,
) -> Result<(), BotError> {
    let state = ctx.data();
    let pool = &state.pool;

    for round in 1..=MAX_RALLY_VOLLEYS {
        // Rotten Tomato 10% backfire
        if matches!(kind, TomatoKind::Rotten) && roll_chance(0.10) {
            drop(target_lock);
            db::tomato::record_backfire(pool, attacker.0.get()).await?;
            let text = backfire_line(&attacker.1);
            if round == 1 {
                ctx.send(
                    poise::CreateReply::default()
                        .content(text)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await?;
            } else {
                let _ = ctx
                    .channel_id()
                    .send_message(
                        ctx.http(),
                        CreateMessage::new()
                            .content(text)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
            }
            return Ok(());
        }

        let Some(outcome) =
            execute_single_throw(ctx, &state, round, &attacker, &defender, kind, target_lock)
                .await?
        else {
            return Ok(());
        };

        if round >= MAX_RALLY_VOLLEYS {
            let mut msg = outcome.final_message;
            let _ = msg
                .edit(
                    ctx.http(),
                    EditMessage::new()
                        .content(format!(
                            "{}\n🏁 *What a {MAX_RALLY_VOLLEYS}-volley food fight! Pausing to catch our breath!*",
                            outcome.final_text
                        ))
                        .components(vec![])
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
            return Ok(());
        }

        // Attach a 20-second `[🍅 Throw Back!]` button for the defender to start/continue a rally!
        let tb_id = format!("tomato_tb_{}_{round}", ctx.id());
        let tb_label = if outcome.caught_kind.is_some() {
            "Throw It Back!"
        } else {
            "Throw Back!"
        };
        let tb_row = CreateComponent::ActionRow(CreateActionRow::Buttons(
            vec![
                CreateButton::new(&tb_id)
                    .label(tb_label)
                    .emoji(ReactionType::Unicode(FixedString::from_static_trunc("🍅")))
                    .style(ButtonStyle::Danger),
            ]
            .into(),
        ));

        let tb_filter = tb_id.clone();
        let mut tb_stream = ComponentInteractionCollector::new(ctx.serenity_context())
            .filter(move |i| i.data.custom_id.as_str() == tb_filter)
            .timeout(Duration::from_secs(THROW_BACK_WINDOW_SECS + 2))
            .stream();

        let mut msg = outcome.final_message;
        if msg
            .edit(
                ctx.http(),
                EditMessage::new()
                    .content(&outcome.final_text)
                    .components(vec![tb_row])
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
            .is_err()
        {
            return Ok(());
        }

        let tb_deadline = tokio::time::Instant::now() + Duration::from_secs(THROW_BACK_WINDOW_SECS);
        let mut next_volley: Option<(TomatoKind, UserSetGuard)> = None;

        loop {
            let next_click = tokio::select! {
                _ = state.shutdown.cancelled() => None,
                res = tokio::time::timeout_at(tb_deadline, tb_stream.next()) => res.ok().flatten(),
            };
            let Some(comp) = next_click else {
                break;
            };
            if comp.user.id != defender.0 {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Only the target can throw back! Start your own with `/tomato`.".to_string(),
                );
                continue;
            }
            if db::tomato::get_stats(pool, defender.0.get())
                .await
                .ok()
                .flatten()
                .is_some_and(|s| s.opted_out)
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You're opted out of the Tomato Game. Run `/tomato-optout` to jump back in!"
                        .to_string(),
                );
                continue;
            }
            if db::tomato::get_stats(pool, attacker.0.get())
                .await
                .ok()
                .flatten()
                .is_some_and(|s| s.opted_out)
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    format!("🛡️ **{}** has opted out of the Tomato Game.", attacker.1),
                );
                break;
            }

            let Some(next_lock) =
                UserSetGuard::try_acquire_one(&state.tomato_targets_in_flight, attacker.0.get())
            else {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "They already have a tomato flying at them. Hang tight!".to_string(),
                );
                continue;
            };

            let (chosen, only_golden_left) = match outcome.caught_kind {
                Some(caught)
                    if db::tomato::get_item_quantity(pool, defender.0.get(), caught.as_str())
                        .await
                        .unwrap_or(0)
                        > 0 =>
                {
                    (Some(caught), false)
                }
                _ => pick_fallback_tomato(pool, defender.0.get(), false).await,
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

            if let Err(err) = comp
                .create_response(
                    ctx.http(),
                    CreateInteractionResponse::UpdateMessage(
                        CreateInteractionResponseMessage::new()
                            .content(&outcome.final_text)
                            .components(vec![])
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await
            {
                warn!(error = %err, "Failed to update message on Throw Back click; falling back to edit");
                let _ = msg
                    .edit(
                        ctx.http(),
                        EditMessage::new()
                            .content(&outcome.final_text)
                            .components(vec![])
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
            }

            next_volley = Some((retaliation_kind, next_lock));
            break;
        }

        if let Some((retal_kind, next_lock)) = next_volley {
            std::mem::swap(&mut attacker, &mut defender);
            kind = retal_kind;
            target_lock = next_lock;
        } else {
            let _ = msg
                .edit(
                    ctx.http(),
                    EditMessage::new()
                        .content(&outcome.final_text)
                        .components(vec![])
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
            return Ok(());
        }
    }

    Ok(())
}
