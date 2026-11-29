use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateContainerComponent, EditMember, Member, RoleId,
};
use tracing::warn;

use crate::bot::moderation::{check_hierarchy, is_staff_moderator};
use crate::bot::ui::{container, divider, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};

use super::pronouns::{
    apply_pronouns_and_approve, build_pronoun_nickname, format_pronoun_reply,
    post_waiting_room_panel, pronoun_buttons_row, resolve_pronoun_config,
};
use super::{ApprovalInFlightGuard, ApprovalOutcome, approve_member_locked};

/// Set or update your server pronouns using interactive buttons or directly via parameter.
#[poise::command(slash_command, guild_only)]
pub async fn pronouns(
    ctx: BotContext<'_>,
    #[description = "Optional pronouns to set immediately (e.g., she/her, they/them)"]
    #[max_length = 20]
    pronouns: Option<String>,
    #[description = "Optional preferred name if your nickname would exceed 32 characters"]
    #[max_length = 24]
    preferred_name: Option<String>,
) -> Result<(), BotError> {
    if let Some(direct) = pronouns {
        ctx.defer_ephemeral().await?;
        let Some(guild_id) = ctx.guild_id() else {
            return Ok(());
        };
        let result = apply_pronouns_and_approve(
            ctx.serenity_context(),
            guild_id,
            ctx.author().id,
            preferred_name.as_deref(),
            &direct,
            &ctx.data(),
        )
        .await;
        ctx.say(format_pronoun_reply(result, direct.trim())).await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let current_name = ctx
        .author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string());
    let format_hint = match ctx.guild_id() {
        Some(gid) => resolve_pronoun_config(&ctx.data(), gid).await.1,
        None => None,
    };
    let hint_line = format_hint
        .as_deref()
        .map(|h| format!("**Server format:** {h}"))
        .unwrap_or_else(|| "**Format:** `Name (pronoun/pronoun)`".into());

    let card = container(
        Color::from_rgb(88, 101, 242),
        vec![
            text(format!(
                "## 🏷️ Set Your Pronouns\n\
                 Current server display name: **{current_name}**\n\
                 {hint_line}"
            )),
            divider(),
            text(
                "Pick a quick preset below or open **✨ Choose / Custom** for additional pronouns and a preferred name:",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
        ],
    );

    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Manually approve a member (optionally updating their pronouns/nickname) — Staff only.
#[poise::command(slash_command, guild_only)]
pub async fn approve(
    ctx: BotContext<'_>,
    #[description = "Member to approve"] member: Member,
    #[description = "Optional pronouns to apply to their nickname before approving"]
    #[max_length = 20]
    pronouns: Option<String>,
    #[description = "Optional shorter preferred name if nickname exceeds 32 chars"]
    #[max_length = 24]
    preferred_name: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need a configured Moderator role or Administrator permissions to approve members.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots do not need member approval.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let guild_id = member.guild_id;
    let member_role = ctx.data().config.approval_member_role_id.map(RoleId::new);
    let unapproved_role = ctx
        .data()
        .config
        .approval_unapproved_role_id
        .map(RoleId::new);

    // Check AlreadyApproved BEFORE mutating the target member's nickname.
    if let (Some(mr), Some(ur)) = (member_role, unapproved_role)
        && member.roles.contains(&mr)
        && !member.roles.contains(&ur)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "ℹ️ **{}** is already approved.",
                    member.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Enforce role hierarchy before modifying another member's nickname.
    if pronouns.is_some()
        && let Err(msg) = check_hierarchy(ctx, guild_id, &member).await
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    // Acquire the in-flight guard BEFORE calling `edit_member` so `GUILD_MEMBER_UPDATE`
    // does not race `/approve` or steal moderator attribution in `moderation_logs`.
    let Some(_guard) =
        ApprovalInFlightGuard::try_acquire(&ctx.data().approvals_in_flight, member.user.id.get())
    else {
        ctx.say("⏳ An approval for this member is already in progress—please wait a moment.")
            .await?;
        return Ok(());
    };

    let mut updated_nick: Option<String> = None;
    let mut nick_warning: Option<String> = None;
    if let Some(ref p) = pronouns {
        let fallback_name = member
            .user
            .global_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&member.user.name);
        let (re, hint) = resolve_pronoun_config(&ctx.data(), guild_id).await;
        match build_pronoun_nickname(
            fallback_name,
            member.nick.as_deref(),
            preferred_name.as_deref(),
            p,
            &re,
            hint.as_deref(),
        ) {
            Ok(nick) => {
                if let Err(err) = guild_id
                    .edit_member(
                        ctx.http(),
                        member.user.id,
                        EditMember::new().nickname(&nick),
                    )
                    .await
                {
                    warn!(user_id = member.user.id.get(), error = %err, "Failed to update nickname during /approve");
                    nick_warning = Some(
                        "⚠️ Could not update nickname (check bot Manage Nicknames / role hierarchy), proceeding with role approval.\n"
                            .to_string(),
                    );
                } else {
                    updated_nick = Some(nick);
                }
            }
            Err(err) => {
                ctx.say(err).await?;
                return Ok(());
            }
        }
    }

    let warn_prefix = nick_warning.unwrap_or_default();
    let reply_text = match approve_member_locked(
        ctx.serenity_context(),
        guild_id,
        member.user.id,
        &member.roles,
        Some(ctx.author().id.get()),
        &ctx.data(),
    )
    .await
    {
        Ok(ApprovalOutcome::AlreadyApproved) => {
            format!(
                "{warn_prefix}ℹ️ **{}** is already approved.",
                member.display_name()
            )
        }
        Ok(ApprovalOutcome::Approved {
            granted_new_in_town,
        }) => {
            let nick_note = updated_nick
                .map(|n| format!(" (nickname set to `{n}`)"))
                .unwrap_or_default();
            let nit_note = if granted_new_in_town {
                " and enrolled in **New In Town**"
            } else {
                ""
            };
            format!(
                "{warn_prefix}✅ Approved **{}** (<@{}>){nick_note}{nit_note}.",
                member.display_name(),
                member.user.id.get()
            )
        }
        Err(msg) => format!("{warn_prefix}❌ {msg}"),
    };

    ctx.send(
        poise::CreateReply::default()
            .content(reply_text)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Post a permanent pronoun-selection panel in the waiting room (Staff only).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_ROLES",
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS",
    default_member_permissions = "MANAGE_ROLES",
    rename = "setup-waiting-room"
)]
pub async fn setup_waiting_room(
    ctx: BotContext<'_>,
    #[description = "Optional channel override (defaults to configured waiting room)"]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let (target_channel, fell_back) = if let Some(ch) = channel {
        (ch.id.widen(), false)
    } else if let Some(configured) = ctx.data().config.approval_waiting_room_channel_id {
        (ChannelId::new(configured).widen(), false)
    } else {
        (ctx.channel_id(), true)
    };

    let guild_name = ctx
        .guild_id()
        .and_then(|gid| ctx.cache().guild(gid).map(|g| g.name.to_string()))
        .unwrap_or_else(|| "the server".to_string());
    let format_hint = match ctx.guild_id() {
        Some(gid) => resolve_pronoun_config(&ctx.data(), gid).await.1,
        None => None,
    };

    post_waiting_room_panel(
        ctx.http(),
        target_channel,
        &guild_name,
        format_hint.as_deref(),
    )
    .await?;

    let note = if fell_back {
        " *(waiting room channel was not configured, so posted in this channel)*"
    } else {
        ""
    };
    ctx.say(format!(
        "✅ Posted permanent pronoun selection panel in <#{}>.{note}",
        target_channel.get()
    ))
    .await?;
    Ok(())
}
