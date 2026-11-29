use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateMessage, Member, RoleId};
use tracing::{error, info};

use crate::bot::{BotContext, BotError};
use crate::db;

use super::{chunk_lines, has_welcome_wagon_permission};

/// List all members currently carrying the "New In Town" role, sorted by activity & readiness.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(
    ctx: BotContext<'_>,
    #[description = "Show only members who have reached the graduation threshold"]
    ready_only: Option<bool>,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(ctx.data().config.welcome_graduation_threshold);

    let role_id = RoleId::new(new_in_town_id);
    let members: Vec<(u64, String, Option<i64>)> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            guild
                .members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| {
                    (
                        m.user.id.get(),
                        m.display_name().to_string(),
                        m.joined_at.map(|ts| ts.unix_timestamp()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    if members.is_empty() {
        ctx.say("No members are currently \"New In Town\".").await?;
        return Ok(());
    }

    let counts = db::activity::get_all_message_counts(&ctx.data().pool).await?;
    let mut enriched: Vec<(u64, String, i64, Option<i64>)> = members
        .into_iter()
        .map(|(uid, name, joined)| {
            let msg_count = counts.get(&uid).copied().unwrap_or(0);
            (uid, name, msg_count, joined)
        })
        .collect();
    enriched.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });

    let total_count = enriched.len();
    let ready_count = enriched.iter().filter(|m| m.2 >= threshold).count();

    if ready_only.unwrap_or(false) {
        enriched.retain(|m| m.2 >= threshold);
        if enriched.is_empty() {
            ctx.say(format!(
                "None of the {total_count} New In Town members have reached the **{threshold}-message** threshold yet."
            ))
            .await?;
            return Ok(());
        }
    }

    let lines: Vec<String> = enriched
        .into_iter()
        .map(|(uid, name, msg_count, joined)| {
            let badge = if msg_count >= threshold { "✅ " } else { "" };
            let joined_str = joined
                .map(|ts| format!(" · joined <t:{ts}:R>"))
                .unwrap_or_default();
            format!("{badge}**{name}** (<@{uid}>) — **{msg_count}/{threshold}** msgs{joined_str}")
        })
        .collect();

    for (idx, chunk) in chunk_lines(&lines, 3800).into_iter().enumerate() {
        let title = if idx == 0 {
            format!(
                "New Members Activity ({ready_count}/{total_count} ready · threshold: {threshold})"
            )
        } else {
            format!("New Members Activity (cont. {})", idx + 1)
        };
        let embed = CreateEmbed::new()
            .title(title)
            .description(chunk)
            .color(Color::DARK_GREEN);
        ctx.send(
            poise::CreateReply::default()
                .embed(embed)
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
    }

    Ok(())
}

/// Graduate a member by removing their "New In Town" role.
#[poise::command(slash_command, guild_only)]
pub async fn graduate(
    ctx: BotContext<'_>,
    #[description = "Member to graduate from New In Town"] member: Member,
    #[description = "Post a public celebration in this channel (default: false)"] announce: Option<
        bool,
    >,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let role_id = RoleId::new(new_in_town_id);
    if !member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "{} is not currently in the \"New In Town\" program.",
                    member.display_name()
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    // Always defer ephemerally so permission errors never leak publicly into chat.
    ctx.defer_ephemeral().await?;

    if let Err(err) = ctx
        .http()
        .remove_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Graduated by Welcome Wagon."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to graduate member");
        ctx.say(
            "Could not remove the New In Town role—please verify the bot's Manage Roles permission and role hierarchy.",
        )
        .await?;
        return Ok(());
    }

    let _ = db::graduations::remove_from_queue(&ctx.data().pool, member.user.id.get() as i64).await;
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "graduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Graduated via /graduate command",
    )
    .await;

    info!(
        graduated = %member.display_name(),
        by = %ctx.author().name,
        "Member graduated via slash command"
    );

    if announce.unwrap_or(false) {
        let _ = ctx
            .channel_id()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(format!(
                        "🎓 Congratulations <@{}> (**{}**) on graduating from New In Town!",
                        member.user.id.get(),
                        member.display_name()
                    ))
                    .allowed_mentions(CreateAllowedMentions::new().users([member.user.id])),
            )
            .await;
    }

    ctx.say(format!(
        "🎓 **{}** (<@{}>) has been successfully graduated!",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

/// Restore the "New In Town" role to a member (undo an accidental graduation).
#[poise::command(slash_command, guild_only)]
pub async fn ungraduate(
    ctx: BotContext<'_>,
    #[description = "Member to restore to the New In Town program"] member: Member,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    if member.user.bot {
        ctx.send(
            poise::CreateReply::default()
                .content("Bot accounts cannot be enrolled in the New In Town program.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if ctx
        .data()
        .config
        .approval_unapproved_role_id
        .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Cannot assign New In Town to an unapproved member—approve them first.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let role_id = RoleId::new(new_in_town_id);
    if member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** already has the \"New In Town\" role.",
                    member.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    if let Err(err) = ctx
        .http()
        .add_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Restored to New In Town via /ungraduate."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to ungraduate member");
        ctx.say("Could not restore the New In Town role—please verify bot permissions.")
            .await?;
        return Ok(());
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "ungraduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Restored New In Town role via /ungraduate",
    )
    .await;

    ctx.say(format!(
        "↩️ Restored **{}** (<@{}>) to **New In Town**.",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}
