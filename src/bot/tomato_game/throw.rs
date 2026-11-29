use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ComponentInteractionCollector, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateInteractionResponse, CreateInteractionResponseMessage, Member, Permissions,
    ReactionType,
};
use tracing::warn;

use crate::bot::moderation::invoker_display_name;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::TomatoStatField;

use super::{GOLDEN_BONUS_COINS, ROTTEN_BONUS_COINS, TomatoChoice, roll_chance};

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
