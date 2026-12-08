use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, CreateContainerComponent, CreateInteractionResponse, EditMember,
    Member, RoleId,
};
use tracing::warn;

use crate::bot::moderation::{check_hierarchy, is_staff_moderator};
use crate::bot::ui::{container, divider, send_v2_deferred, text};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db::admin_audit::{AuditCategory, AuditTargetType};

use super::events::build_custom_pronoun_modal;
use super::pronouns::{
    apply_pronouns_and_approve, autocomplete_pronoun_presets, build_pronoun_nickname,
    extract_existing_pronouns, format_pronoun_reply, matches_pronoun_policy,
    post_waiting_room_panel, pronoun_buttons_row, resolve_pronoun_config,
};
use super::{ApprovalInFlightGuard, ApprovalOutcome, approve_member_locked};

/// Set or update your server pronouns.
#[poise::command(slash_command, guild_only)]
pub async fn pronouns(
    ctx: BotContext<'_>,
    #[description = "Pronouns to set (e.g. she/her, they/them, any, none, or multiple sets)"]
    #[autocomplete = "autocomplete_pronoun_presets"]
    #[max_length = 28]
    pronouns: Option<String>,
    #[description = "Shorter preferred name to use in your nickname"]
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

    let cleaned_pref = preferred_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let (Some(pref), Some(guild_id)) = (cleaned_pref, ctx.guild_id()) {
        let current_display = ctx
            .author_member()
            .await
            .map(|m| m.display_name().to_string())
            .unwrap_or_else(|| ctx.author().display_name().to_string());
        let (re, hint) = resolve_pronoun_config(&ctx.data(), guild_id).await;
        if let Some(existing_p) = extract_existing_pronouns(&current_display, &re) {
            ctx.defer_ephemeral().await?;
            let result = apply_pronouns_and_approve(
                ctx.serenity_context(),
                guild_id,
                ctx.author().id,
                Some(pref),
                &existing_p,
                &ctx.data(),
            )
            .await;
            ctx.say(format_pronoun_reply(result, &existing_p)).await?;
            return Ok(());
        }
        if let poise::Context::Application(app_ctx) = ctx {
            let modal =
                build_custom_pronoun_modal(&current_display, &re, hint.as_deref(), Some(pref));
            app_ctx
                .interaction
                .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
                .await?;
            return Ok(());
        }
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
        .unwrap_or_else(|| {
            "**Format:** `Name (pronoun/pronoun)`, `Name (any)` / `Name (none)`, or multiple sets like `Alex (she/her, they/them)`"
                .into()
        });

    let card = container(
        Color::from_rgb(88, 101, 242),
        vec![
            text(format!(
                "## 🏷️ Your Pronouns\n\
                 Current nickname: **{current_name}**\n\
                 {hint_line}"
            )),
            divider(),
            text(
                "Pick a quick preset below, or hit **✨ Choose / Custom** to select multiple sets, enter custom pronouns, or add a preferred name:",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
        ],
    );

    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Manually approve a member and optionally set their pronouns (Staff)
#[poise::command(slash_command, guild_only)]
pub async fn approve(
    ctx: BotContext<'_>,
    #[description = "Member to approve"] member: Member,
    #[description = "Pronouns to add to their nickname (e.g. she/her, any, none, or multiple sets)"]
    #[autocomplete = "autocomplete_pronoun_presets"]
    #[max_length = 28]
    pronouns: Option<String>,
    #[description = "Shorter preferred name if their nickname is too long"]
    #[max_length = 24]
    preferred_name: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators and admins can approve members.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't need approval!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let guild_id = member.guild_id;
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Pronoun approval isn't configured for this server yet. Enable it and set the Waiting Room, Unapproved, and Member roles in the Staff Dashboard first.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let member_role = gcfg.approval_member_role_id.map(RoleId::new);
    let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);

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

    let (re, hint) = resolve_pronoun_config(&ctx.data(), guild_id).await;
    let already_matches_pronouns = member
        .nick
        .as_deref()
        .or(member.user.global_name.as_deref())
        .is_some_and(|n| matches_pronoun_policy(n, &re));

    // Enforce role hierarchy before modifying another member's nickname.
    // If they already have valid pronouns in their display name, skip the nickname edit and
    // still allow role approval to go through cleanly.
    let mut skip_nick_edit = false;
    let mut nick_warning: Option<String> = None;
    if pronouns.is_some()
        && let Err(msg) = check_hierarchy(ctx, guild_id, &member).await
    {
        if already_matches_pronouns {
            skip_nick_edit = true;
            nick_warning = Some(
                "ℹ️ Kept their existing nickname (it already includes pronouns), and approved their roles.\n"
                    .to_string(),
            );
        } else {
            ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await?;
            return Ok(());
        }
    }

    ctx.defer_ephemeral().await?;

    // Acquire the in-flight guard BEFORE calling `edit_member` so `GUILD_MEMBER_UPDATE`
    // does not race `/approve` or steal moderator attribution in `moderation_logs`.
    let Some(_guard) = ApprovalInFlightGuard::try_acquire(
        &ctx.data().approvals_in_flight,
        guild_id.get(),
        member.user.id.get(),
    ) else {
        ctx.say("⏳ I'm already approving this member. Give it a second!")
            .await?;
        return Ok(());
    };

    let mut updated_nick: Option<String> = None;
    if !skip_nick_edit && let Some(ref p) = pronouns {
        let fallback_name = member
            .user
            .global_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&member.user.name);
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
                        "⚠️ Couldn't update their nickname (check my Manage Nicknames permission and role order), so I'm going ahead with role approval.\n"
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

    let effective_after = updated_nick
        .as_deref()
        .or(member.nick.as_deref())
        .or(member.user.global_name.as_deref());
    let missing_pronouns_after = !effective_after.is_some_and(|n| matches_pronoun_policy(n, &re));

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
            let _ = crate::db::admin_audit::record(
                &ctx.data().pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Onboarding,
                    "onboarding.member_approved",
                    format!("Approved member {} via /approve", member.display_name()),
                )
                .target_member(member.user.id.get(), member.display_name())
                .details(serde_json::json!({
                    "granted_new_in_town": granted_new_in_town,
                    "nickname_updated": updated_nick.is_some(),
                })),
            )
            .await;
            let nick_note = updated_nick
                .map(|n| format!(" (nickname set to `{n}`)"))
                .unwrap_or_default();
            let nit_mention =
                crate::bot::role_mention_or_label(gcfg.welcome_new_in_town_role_id, "Newcomer");
            let unapproved_mention =
                crate::bot::role_mention_or_label(gcfg.approval_unapproved_role_id, "Unapproved");
            let nit_note = if granted_new_in_town {
                format!(" and added to {nit_mention}")
            } else {
                String::new()
            };
            let enforcement_warn = if missing_pronouns_after {
                format!(
                    "\n⚠️ **Heads up:** their current display name doesn't match the server's pronoun format yet, so the hourly check may move them back to {unapproved_mention} unless they run `/pronouns` (or you update their server nickname with pronouns directly)."
                )
            } else {
                String::new()
            };
            format!(
                "{warn_prefix}✅ Approved **{}** (<@{}>){nick_note}{nit_note}.{enforcement_warn}",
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

/// Post the waiting room pronoun panel (Staff)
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
    #[description = "Channel to post in (defaults to the waiting room)"]
    #[channel_types("Text", "News")]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        let setup_link =
            crate::bot::dashboard_guild_url(&ctx.data(), guild_id.get(), "configuration")
                .map(|u| format!(" ([Open Setup & Settings]({u}))"))
                .unwrap_or_default();
        ctx.say(format!(
            "⚠️ Pronoun approval isn't fully configured yet. Enable **Pronoun Approval** and select the Waiting Room channel, Unapproved role, and Member role in **Setup & Settings**{setup_link} first."
        ))
        .await?;
        return Ok(());
    }

    let (target_cid, fell_back) = match crate::bot::resolve_panel_target_channel(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        channel.as_ref(),
        gcfg.approval_waiting_room_channel_id,
        ctx.channel_id(),
    ) {
        Ok(res) => res,
        Err(msg) => {
            ctx.say(format!("⚠️ {msg}")).await?;
            return Ok(());
        }
    };
    let target_channel = target_cid.widen();

    // Enforce target-channel authorization: caller must be guild/bot owner, Administrator,
    // or hold VIEW_CHANNEL + SEND_MESSAGES in the destination channel.
    if let Some(guild_id) = ctx.guild_id() {
        let invoker_id = ctx.author().id;
        let is_bot_owner = ctx.data().config.bot_owner_ids.contains(&invoker_id.get());
        if !is_bot_owner {
            let allowed = ctx.cache().guild(guild_id).map(|g| {
                if g.owner_id == invoker_id {
                    return Ok(());
                }
                let Some(member) = g.members.get(&invoker_id) else {
                    return Err("Couldn't verify your server permissions right now.");
                };
                if g.member_permissions(member).administrator() {
                    return Ok(());
                }
                let Some(ch) = g
                    .viewable_channels
                    .get(&serenity::ChannelId::new(target_channel.get()))
                else {
                    return Err(
                        "I couldn't verify access to that channel. Choose a text channel you can send messages in.",
                    );
                };
                let ch_perms = g.user_permissions_in(ch, member);
                if ch_perms.contains(
                    serenity::Permissions::VIEW_CHANNEL | serenity::Permissions::SEND_MESSAGES,
                ) {
                    Ok(())
                } else {
                    Err(
                        "You need Administrator or View Channel + Send Messages permission in the target channel to post the waiting-room panel there.",
                    )
                }
            });
            match allowed {
                Some(Ok(())) => {}
                Some(Err(msg)) => {
                    ctx.say(format!("🚫 {msg}")).await?;
                    return Ok(());
                }
                None => {
                    ctx.say("⚠️ Server cache is temporarily unavailable. Try again in a moment.")
                        .await?;
                    return Ok(());
                }
            }
        }
    }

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

    if let Some(guild_id) = ctx.guild_id() {
        let _ = crate::db::moderation::record_action(
            &ctx.data().pool,
            guild_id.get(),
            "config_updated",
            None,
            Some(target_channel.get()),
            ctx.author().id.get(),
            "Posted waiting room pronoun panel via /setup-waiting-room",
        )
        .await;
        let _ = crate::db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Config,
                "config.panel_posted",
                format!(
                    "Posted waiting room pronoun panel in channel {}",
                    target_channel.get()
                ),
            )
            .target(
                AuditTargetType::Channel,
                target_channel.get().to_string(),
                format!("#{}", target_channel.get()),
            )
            .details(serde_json::json!({
                "panel_type": "waiting_room",
                "channel_id": target_channel.get().to_string(),
            })),
        )
        .await;
        let log_card = crate::bot::moderation::ModLogCard::new(
            "🪧 Waiting Room Panel Posted",
            Color::from_rgb(88, 101, 242),
        )
        .field("Channel", format!("<#{}>", target_channel.get()))
        .field("Staff", format!("<@{}>", ctx.author().id.get()));
        crate::bot::moderation::send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    }

    let note = if fell_back {
        " *(no waiting room channel is set, so I posted it here)*"
    } else {
        ""
    };
    ctx.say(format!(
        "✅ Posted the pronoun panel in <#{}>.{note}",
        target_channel.get()
    ))
    .await?;
    Ok(())
}
