use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateComponent, Member, RoleId, UserId};
use tracing::{error, info};

use crate::bot::ui::{container, safe_v2_text, section_thumb, text, v2_channel_message};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::has_welcome_wagon_permission;

/// Build a celebratory Components V2 card for graduating a member from New In Town.
pub fn build_graduation_celebration_v2<'a>(
    user_id: UserId,
    display_name: &str,
    avatar_url: String,
) -> Vec<CreateComponent<'a>> {
    vec![container(
        Color::GOLD,
        vec![section_thumb(
            vec![
                format!("### 🎓 Congrats, <@{}>!", user_id.get()),
                format!(
                    "**{display_name}** just graduated from **New In Town**! So glad you're part of the community!"
                ),
            ],
            avatar_url,
            Some("Member avatar".into()),
        )],
    )]
}

/// Build a single grouped celebratory Components V2 card for graduating multiple members.
pub fn build_batch_graduation_celebration_v2<'a>(
    graduates: &[(UserId, String)],
) -> Vec<CreateComponent<'a>> {
    let mentions = graduates
        .iter()
        .map(|(uid, name)| format!("• **{}** (<@{}>)", name, uid.get()))
        .collect::<Vec<_>>()
        .join("\n");
    let count = graduates.len();
    let heading = if count == 1 {
        "### 🎓 New In Town Graduate!"
    } else {
        "### 🎓 New In Town Graduates!"
    };
    vec![container(
        Color::GOLD,
        vec![
            text(heading),
            text(safe_v2_text(
                &format!(
                    "Please join us in congratulating our newest graduates from **New In Town**!\n\n{mentions}"
                ),
                3_400,
            )),
            text("-# So glad you're all part of the community!"),
        ],
    )]
}

/// Graduate a member from New In Town.
#[poise::command(slash_command, guild_only)]
pub async fn graduate(
    ctx: BotContext<'_>,
    #[description = "Member to graduate from New In Town"] member: Member,
    #[description = "Celebrate in this channel publicly? (off by default)"] announce: Option<bool>,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only Welcome Wagon staff and admins can use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "The New In Town role isn't set up yet. Ask an admin to configure it first.",
                )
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
                    "**{}** doesn't have the **New In Town** role right now.",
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
            "I couldn't remove the New In Town role. Make sure I have Manage Roles and sit above it in the role list.",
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
        let card =
            build_graduation_celebration_v2(member.user.id, member.display_name(), member.face());
        let _ = ctx
            .channel_id()
            .send_message(
                ctx.http(),
                v2_channel_message(
                    card,
                    CreateAllowedMentions::new().users(vec![member.user.id]),
                ),
            )
            .await;
    }

    ctx.say(format!(
        "🎓 Graduated **{}** (<@{}>) from New In Town!",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

/// Give the New In Town role back to someone (undo a graduation).
#[poise::command(slash_command, guild_only)]
pub async fn ungraduate(
    ctx: BotContext<'_>,
    #[description = "Member to put back in New In Town"] member: Member,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only Welcome Wagon staff and admins can use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role isn't set up yet.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots can't be added to New In Town.")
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
                .content("Approve them first before giving them the New In Town role.")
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
                    "**{}** already has the **New In Town** role.",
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
        ctx.say("I couldn't add the New In Town role back. Please check my role permissions.")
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
