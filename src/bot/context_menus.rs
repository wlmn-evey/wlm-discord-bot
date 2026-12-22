use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateButton, CreateModal, CreateRadioGroupOption, InputTextStyle, Message, Permissions,
    User,
};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::levels::show_rank_for_member;
use crate::bot::moderation::{
    ModLogCard, build_note_modal, build_warn_modal, can_actor_manage_staff_notes_for,
    check_hierarchy, check_hierarchy_for_actor, execute_warn_modal, is_staff_moderator,
    member_is_staff_moderator, open_dossier_workstation, resolve_item_button, resolve_live_member,
    save_note_from_modal, send_mod_log_v2, send_warning_dm_v2,
};
use crate::bot::tomato_game::execute_tomato_throw;
use crate::bot::ui::{
    ModalValues, defer_modal_ephemeral, modal_checkbox, modal_note, modal_radio, modal_text_input,
    open_command_modal, reply_modal_ephemeral,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, truncate_chars,
    truncate_discord_audit_reason,
};

const CTX_MODAL_WAIT_SECS: u64 = 120;
const FIELD_MSG_WARN_SEV: &str = "msg_warn_severity";
const FIELD_MSG_WARN_DM: &str = "msg_warn_dm";
const FIELD_MSG_WARN_DELETE: &str = "msg_warn_delete";
const FIELD_MSG_WARN_REASON: &str = "msg_warn_reason";

/// Right-click a member -> Apps -> 🍅 Toss Tomato.
#[poise::command(context_menu_command = "🍅 Toss Tomato", guild_only, user_cooldown = 5)]
pub async fn ctx_toss_tomato(ctx: BotContext<'_>, user: User) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let member = match ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned())
    {
        Some(m) => m,
        None => match guild_id.member(ctx.http(), user.id).await {
            Ok(m) => m,
            Err(_) => {
                ctx.send(
                    poise::CreateReply::default()
                        .content("That person isn't in this server anymore!")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
        },
    };
    execute_tomato_throw(ctx, member, None).await
}

/// Right-click a member -> Apps -> ✨ Check Rank.
#[poise::command(context_menu_command = "✨ Check Rank", guild_only)]
pub async fn ctx_check_rank(ctx: BotContext<'_>, user: User) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let member = match ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned())
    {
        Some(m) => Some(m),
        None => guild_id.member(ctx.http(), user.id).await.ok(),
    };
    if member.is_none() {
        ctx.send(
            poise::CreateReply::default()
                .content("Couldn't find that member in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    show_rank_for_member(ctx, guild_id, member, true).await
}

/// Right-click a member -> Apps -> 📋 Staff Dossier.
#[poise::command(context_menu_command = "📋 Staff Dossier", guild_only)]
pub async fn ctx_staff_dossier(ctx: BotContext<'_>, user: User) -> Result<(), BotError> {
    open_dossier_workstation(ctx, user).await
}

/// Right-click a member -> Apps -> ⚠️ Quick Warn.
#[poise::command(context_menu_command = "⚠️ Quick Warn", guild_only)]
pub async fn ctx_quick_warn(ctx: BotContext<'_>, user: User) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can give warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn a bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let cached_target = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned());
    let target_member = match cached_target {
        Some(m) => m,
        None => match guild_id.member(ctx.http(), user.id).await {
            Ok(m) => m,
            Err(_) => {
                ctx.send(
                    poise::CreateReply::default()
                        .content("That person isn't in the server anymore.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
        },
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &target_member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let modal_id = format!("ctx_warn_modal_{}", ctx.id());
    let modal = build_warn_modal(&modal_id, &user);
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, CTX_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was applied.",
        )
        .await;
        return Ok(());
    };
    let reply = match execute_warn_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &user,
        &actor,
        &modal_sub,
    )
    .await
    {
        Ok(msg) | Err(msg) => msg,
    };
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

/// Right-click a member -> Apps -> 📝 Add Staff Note.
#[poise::command(context_menu_command = "📝 Add Staff Note", guild_only)]
pub async fn ctx_add_staff_note(ctx: BotContext<'_>, user: User) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can add staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(invoker) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Couldn't verify your server roles right now.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if let Err(msg) =
        can_actor_manage_staff_notes_for(ctx.cache(), guild_id, &invoker, user.id, &ctx.data())
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let modal_id = format!("ctx_note_modal_{}", ctx.id());
    let modal = build_note_modal(&modal_id, &user);
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, CTX_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was saved.",
        )
        .await;
        return Ok(());
    };
    let reply = match save_note_from_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &user,
        &actor,
        &modal_sub,
    )
    .await
    {
        Ok(note_id) => format!(
            "📝 Added staff note **#{note_id}** to **{}**.",
            user.display_name()
        ),
        Err(msg) => msg,
    };
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

/// Right-click a message -> Apps -> 🚨 Warn & Log Message.
#[poise::command(context_menu_command = "🚨 Warn & Log Message", guild_only)]
pub async fn ctx_warn_message(ctx: BotContext<'_>, msg: Message) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can warn on messages.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if msg.author.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn a bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if msg.author.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let cached_target = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&msg.author.id).cloned());
    let precheck_member = match cached_target {
        Some(m) => m,
        None => match guild_id.member(ctx.http(), msg.author.id).await {
            Ok(m) => m,
            Err(_) => {
                ctx.send(
                    poise::CreateReply::default()
                        .content("That person isn't in the server anymore.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
        },
    };
    if let Err(err_msg) = check_hierarchy(ctx, guild_id, &precheck_member).await {
        ctx.send(
            poise::CreateReply::default()
                .content(err_msg)
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let raw_excerpt = msg.content.trim();
    let quote_preview = if raw_excerpt.is_empty() {
        if msg.attachments.is_empty() {
            "*(no text content)*".to_string()
        } else {
            let n = msg.attachments.len();
            let word = if n == 1 { "attachment" } else { "attachments" };
            format!("*({n} {word})*")
        }
    } else {
        format!("\"{}\"", truncate_chars(raw_excerpt, 200))
    };

    let modal_id = format!("ctx_msg_warn_{}", ctx.id());
    let modal = CreateModal::new(&modal_id, "Warn & Log Message").components(vec![
        modal_note(format!(
            "Warning **{}** for their message in <#{}>:\n{quote_preview}",
            msg.author.display_name(),
            msg.channel_id.get()
        )),
        modal_radio(
            "Severity",
            "Yellow for a gentle nudge, or Red for a serious rule break.",
            FIELD_MSG_WARN_SEV,
            vec![
                CreateRadioGroupOption::new("Yellow (Gentle Warning)", "yellow")
                    .default_selection(true),
                CreateRadioGroupOption::new("Red (Serious Warning)", "red"),
            ],
            true,
        ),
        modal_checkbox(
            "Delete Offending Message",
            "Remove this message from the channel after logging its excerpt.",
            FIELD_MSG_WARN_DELETE,
            false,
        ),
        modal_checkbox(
            "DM Member",
            "Send them a private message with the warning.",
            FIELD_MSG_WARN_DM,
            true,
        ),
        modal_text_input(
            "Reason",
            "Saved to their record and #mod-log along with a quote of the message.",
            FIELD_MSG_WARN_REASON,
            InputTextStyle::Paragraph,
            Some("What rule did this message break?".into()),
            None,
            true,
            350,
        ),
    ]);

    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, CTX_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was applied.",
        )
        .await;
        return Ok(());
    };

    let Ok(target_member) = guild_id.member(ctx.http(), msg.author.id).await else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "That person isn't in the server anymore.",
        )
        .await;
        return Ok(());
    };
    if let Err(err_msg) = check_hierarchy_for_actor(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        &actor,
        &target_member,
    ) {
        reply_modal_ephemeral(ctx.http(), &modal_sub, err_msg).await;
        return Ok(());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let flag_type = match vals.radio(FIELD_MSG_WARN_SEV) {
        Some("red") => FlagType::Red,
        _ => FlagType::Yellow,
    };
    let should_delete = vals.checkbox(FIELD_MSG_WARN_DELETE).unwrap_or(false);
    let should_dm = vals.checkbox(FIELD_MSG_WARN_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_MSG_WARN_REASON) else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Please enter a reason for the warning.",
        )
        .await;
        return Ok(());
    };

    let safe_reason = normalize_reason(raw_reason, 350);
    let stored_reason = if raw_excerpt.is_empty() {
        safe_reason.clone()
    } else {
        truncate_chars(
            &format!(
                "{safe_reason} [Message: \"{}\"]",
                truncate_chars(raw_excerpt, 120)
            ),
            450,
        )
    };

    let warn_id = match db::warnings::add_user_warning(
        &state.pool,
        guild_id.get(),
        target_member.user.id.get(),
        Some(msg.channel_id.get()),
        actor.user.id.get(),
        &stored_reason,
        flag_type,
    )
    .await
    {
        Ok(id) => id,
        Err(_) => {
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "Couldn't save that warning right now. Please try again.",
            )
            .await;
            return Ok(());
        }
    };

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&state.pool, guild_id.get(), target_member.user.id.get())
            .await
            .unwrap_or((1, 1));

    let mut deleted_status = "Kept";
    if should_delete {
        let mut can_del = ctx.cache().guild(guild_id).and_then(|g| {
            if g.owner_id == actor.user.id {
                return Some(true);
            }
            let target_ch = g
                .viewable_channels
                .get(&serenity::ChannelId::new(msg.channel_id.get()))
                .or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id.get() == msg.channel_id.get())
                        .and_then(|t| g.viewable_channels.get(&t.parent_id))
                })?;
            let perms = g.user_permissions_in(target_ch, &actor);
            Some(
                perms.administrator()
                    || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_MESSAGES),
            )
        });
        if can_del.is_none()
            && let Ok(fetched) = ctx.http().get_channel(msg.channel_id).await
        {
            match fetched {
                serenity::Channel::GuildViewable(ch) if ch.base.guild_id == guild_id => {
                    can_del = ctx.cache().guild(guild_id).map(|g| {
                        let perms = g.user_permissions_in(&ch, &actor);
                        g.owner_id == actor.user.id
                            || perms.administrator()
                            || perms
                                .contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_MESSAGES)
                    });
                }
                serenity::Channel::GuildThread(th) if th.base.guild_id == guild_id => {
                    can_del = ctx.cache().guild(guild_id).and_then(|g| {
                        let parent = g.viewable_channels.get(&th.parent_id)?;
                        let perms = g.user_permissions_in(parent, &actor);
                        Some(
                            g.owner_id == actor.user.id
                                || perms.administrator()
                                || perms.contains(
                                    Permissions::VIEW_CHANNEL | Permissions::MANAGE_MESSAGES,
                                ),
                        )
                    });
                }
                _ => {}
            }
        }
        if !can_del.unwrap_or(false) {
            deleted_status = "Skipped (you need Manage Messages in this channel)";
        } else {
            let delete_audit_reason = truncate_discord_audit_reason(
                &format!("Warning #{warn_id}: {safe_reason}"),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            );
            if let Err(err) = msg.delete(ctx.http(), Some(&delete_audit_reason)).await {
                warn!(message_id = msg.id.get(), error = %err, "Failed to delete warned message");
                deleted_status = "Could not delete (check bot permissions)";
            } else {
                deleted_status = "Deleted";
            }
        }
    }

    let case_id = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(target_member.user.id.get()),
        Some(msg.channel_id.get()),
        actor.user.id.get(),
        &stored_reason,
    )
    .await
    .ok();
    let _ = db::admin_audit::record(
        &state.pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.warning_created",
            format!(
                "Issued {} message warning #{warn_id} to {}",
                flag_type.as_str(),
                target_member.display_name()
            ),
        )
        .target_member(target_member.user.id.get(), target_member.display_name())
        .details(serde_json::json!({
            "warning_id": warn_id,
            "case_id": case_id,
            "severity": flag_type.as_str(),
            "channel_id": msg.channel_id.get().to_string(),
            "message_deleted": deleted_status == "Deleted",
            "reason": safe_reason,
        })),
    )
    .await;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let dm_color = match flag_type {
        FlagType::Yellow => Color::from_rgb(250, 204, 21),
        FlagType::Red => Color::RED,
    };
    let dm_status = if !should_dm {
        "Skipped"
    } else if send_warning_dm_v2(
        ctx.http(),
        target_member.user.id,
        &guild_name,
        flag_type,
        &safe_reason,
        case_id,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let quoted_block = quote_preview
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut log_card = ModLogCard::new(format!("⚠️ Message Warned (#{warn_id})"), dm_color);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case ID", format!("#{cid}"));
    }
    let mut log_card = log_card
        .field("Member", format!("<@{}>", target_member.user.id.get()))
        .field("Channel", format!("<#{}>", msg.channel_id.get()))
        .field("Severity", flag_type.as_str().to_uppercase())
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
        )
        .field("Message Action", deleted_status)
        .field("DM Notice", dm_status)
        .block(
            "Reason & Quoted Message",
            format!("{safe_reason}\n\n{quoted_block}"),
        );
    if !should_delete || deleted_status != "Deleted" {
        log_card = log_card.button(
            CreateButton::new_link(msg.id.link(msg.channel_id, Some(guild_id)).to_string())
                .label("Jump to Message"),
        );
    }
    log_card = log_card.button(resolve_item_button(warn_id, true));

    if let Some((log_ch, log_msg)) = send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await {
        let _ = db::warnings::set_warning_log_message(
            &state.pool,
            guild_id.get(),
            warn_id,
            log_ch.get(),
            log_msg.get(),
        )
        .await;
    }

    reply_modal_ephemeral(
        ctx.http(),
        &modal_sub,
        format!(
            "⚠️ Logged **{}** warning **#{warn_id}** for **{}** · Message: {deleted_status} · {dm_status}.",
            flag_type.as_str(),
            target_member.display_name()
        ),
    )
    .await;
    Ok(())
}
