use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateButton, CreateModal, CreateRadioGroupOption, GenericChannelId, GuildId,
    InputTextStyle, Member, Message, MessageId, Permissions, User, UserId,
};
use tracing::{error, warn};

use crate::bot::action::ActionCtx;
use crate::bot::forms::{Form, FormResult, Submission, open_from_command};
use crate::bot::levels::show_rank_for_member;
use crate::bot::lookup::{NoPlace, Place};
use crate::bot::moderation::{
    ModLogCard, build_note_modal, build_warn_modal, can_actor_manage_staff_notes_for,
    check_hierarchy, check_hierarchy_for_actor, is_staff_moderator, open_dossier_workstation,
    resolve_item_button, send_mod_log_v2, send_warning_dm_v2,
};
use crate::bot::retry::{is_not_found, until_clear_answer};
use crate::bot::tomato_game::execute_tomato_throw;
use crate::bot::ui::{modal_checkbox, modal_radio, modal_text_input};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, truncate_chars,
    truncate_discord_audit_reason,
};

/// Discord's limit for a form's title.
const FORM_TITLE_MAX: usize = 45;
const REASON_MAX_CHARS: u16 = 350;
const QUOTE_MAX_CHARS: u16 = 200;
/// Room for the reason, the quote, and the words around the quote.
const REASON_WITH_QUOTE_MAX_CHARS: usize = 600;
const FIELD_MSG_WARN_SEV: &str = "msg_warn_severity";
const FIELD_MSG_WARN_DM: &str = "msg_warn_dm";
const FIELD_MSG_WARN_DELETE: &str = "msg_warn_delete";
const FIELD_MSG_WARN_REASON: &str = "msg_warn_reason";
const FIELD_MSG_WARN_QUOTE: &str = "msg_warn_quote";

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

    open_from_command(ctx, build_warn_modal(None, &user)).await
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

    open_from_command(ctx, build_note_modal(None, &user)).await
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

    open_from_command(ctx, build_warn_message_modal(&msg)).await
}

fn build_warn_message_modal(msg: &Message) -> CreateModal<'static> {
    let id = Form::WarnMessage {
        author: msg.author.id,
        channel: msg.channel_id,
        message: msg.id,
        attachments: u8::try_from(msg.attachments.len()).unwrap_or(u8::MAX),
    }
    .id(None);
    CreateModal::new(
        id,
        truncate_chars(
            &format!("Warn {}", msg.author.display_name()),
            FORM_TITLE_MAX,
        ),
    )
    .components(vec![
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
        modal_text_input(
            "Reason",
            "Saved to their record and the mod log, and shown in the DM if checked below.",
            FIELD_MSG_WARN_REASON,
            InputTextStyle::Paragraph,
            Some("What rule did this message break?".into()),
            None,
            true,
            REASON_MAX_CHARS,
        ),
        // Text that a form only shows isn't sent back with the answers, and the message can be
        // deleted while the form is open. So the quote is a field.
        modal_text_input(
            "What they said",
            "Saved with the warning and in the mod log, even if the message gets deleted.",
            FIELD_MSG_WARN_QUOTE,
            InputTextStyle::Paragraph,
            Some("Leave blank if the message had no text.".into()),
            Some(excerpt(&msg.content)),
            false,
            QUOTE_MAX_CHARS,
        ),
        modal_checkbox(
            "Delete Offending Message",
            "Remove this message from the channel after logging what it said.",
            FIELD_MSG_WARN_DELETE,
            false,
        ),
        modal_checkbox(
            "DM Member",
            "Send them a private message with the warning.",
            FIELD_MSG_WARN_DM,
            true,
        ),
    ])
}

/// The start of a message, as quoted in a warning.
fn excerpt(content: &str) -> String {
    truncate_chars(content.trim(), usize::from(QUOTE_MAX_CHARS))
}

/// Gives the warning filled in on the Warn & Log Message form.
pub(crate) async fn submit_warn_message(
    form: Submission<'_>,
    author: UserId,
    channel: GenericChannelId,
    message: MessageId,
    attachments: u8,
) -> FormResult {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    let state = ctx.data();
    let member = ctx.live_member(guild_id, author).await?;
    if member.user.bot() {
        return Err("You can't warn a bot.".into());
    }
    check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &member)?;

    let vals = form.values();
    let flag_type = match vals.radio(FIELD_MSG_WARN_SEV) {
        Some("red") => FlagType::Red,
        _ => FlagType::Yellow,
    };
    let should_delete = vals.checkbox(FIELD_MSG_WARN_DELETE).unwrap_or(false);
    let should_dm = vals.checkbox(FIELD_MSG_WARN_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_MSG_WARN_REASON) else {
        return Err("Please enter a reason for the warning.".into());
    };
    let safe_reason = normalize_reason(raw_reason, usize::from(REASON_MAX_CHARS));
    let quote = vals.text(FIELD_MSG_WARN_QUOTE).unwrap_or("");
    let place = ctx.find_place(guild_id, channel).await;
    let original = find_original(ctx, place.as_ref(), channel, message, author).await?;
    let quote_is_confirmed = original.says(quote);
    let stored_reason = if quote.is_empty() {
        safe_reason.clone()
    } else {
        let label = if quote_is_confirmed {
            "Message"
        } else {
            "Unconfirmed quote"
        };
        normalize_reason(
            &format!("{safe_reason} [{label}: \"{quote}\"]"),
            REASON_WITH_QUOTE_MAX_CHARS,
        )
    };

    let warn_id = db::warnings::add_user_warning(
        &state.pool,
        guild_id.get(),
        author.get(),
        Some(channel.get()),
        actor.user.id.get(),
        &stored_reason,
        flag_type,
    )
    .await
    .map_err(|err| {
        error!(user_id = author.get(), error = %err, "Failed to log a message warning");
        "Couldn't save that warning right now. Please try again.".to_string()
    })?;

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&state.pool, guild_id.get(), author.get())
            .await
            .unwrap_or((1, 1));

    let deletion = match (&original, &place) {
        _ if !should_delete => Deletion::NotAsked,
        (Original::Gone, _) => Deletion::NotFound,
        (_, Err(_)) => Deletion::Failed,
        (_, Ok(place)) if !can_delete_messages_in(ctx, guild_id, actor, place) => {
            Deletion::NotAllowed
        }
        _ => {
            let audit_reason = truncate_discord_audit_reason(
                &format!("Warning #{warn_id}: {safe_reason}"),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            );
            delete_original(ctx, channel, message, &audit_reason).await
        }
    };

    let case_id = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(author.get()),
        Some(channel.get()),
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
                member.display_name()
            ),
        )
        .target_member(author.get(), member.display_name())
        .details(serde_json::json!({
            "warning_id": warn_id,
            "case_id": case_id,
            "severity": flag_type.as_str(),
            "channel_id": channel.get().to_string(),
            "message_deleted": deletion == Deletion::Done,
            "quote_confirmed": quote_is_confirmed,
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
        author,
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

    let mut log_card = ModLogCard::new(format!("⚠️ Message Warned (#{warn_id})"), dm_color);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case ID", format!("#{cid}"));
    }
    let mut log_card = log_card
        .field("Member", format!("<@{}>", author.get()))
        .field("Channel", format!("<#{}>", channel.get()))
        .field("Severity", flag_type.as_str().to_uppercase())
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
        )
        .field("Message Action", deletion.status())
        .field("DM Notice", dm_status)
        .block(
            "Reason & Quoted Message",
            format!("{safe_reason}\n\n{}", quoted(quote, attachments, &original)),
        );
    if !matches!(original, Original::Gone) && deletion.leaves_the_message() {
        log_card = log_card.button(
            CreateButton::new_link(message.link(channel, Some(guild_id)).to_string())
                .label("Jump to Message"),
        );
    }
    log_card = log_card.button(resolve_item_button(warn_id, true));

    if let Some((log_ch, log_msg)) = send_mod_log_v2(ctx.http(), state, guild_id, log_card).await {
        let _ = db::warnings::set_warning_log_message(
            &state.pool,
            guild_id.get(),
            warn_id,
            log_ch.get(),
            log_msg.get(),
        )
        .await;
    }

    let mut reply = format!(
        "⚠️ Logged **{}** warning **#{warn_id}** for **{}** · Message: {} · {dm_status}.",
        flag_type.as_str(),
        member.display_name(),
        deletion.status()
    );
    if !quote.is_empty()
        && let Some(why) = original.why_unconfirmed(quote)
    {
        reply.push_str(&format!(" The quote is marked as unconfirmed: {why}"));
    }
    Ok(reply)
}

/// The message someone is warned for, as it is when the form is sent.
enum Original {
    Found(Box<Message>),
    Gone,
    /// Discord didn't say.
    Unknown,
}

impl Original {
    fn says(&self, quote: &str) -> bool {
        matches!(self, Self::Found(message) if excerpt(&message.content) == quote)
    }

    /// Why a quote may not be what the member wrote. They may have edited or deleted the message,
    /// or the moderator may have changed the quote.
    fn why_unconfirmed(&self, quote: &str) -> Option<&'static str> {
        match self {
            _ if self.says(quote) => None,
            Self::Found(_) => Some("The message in the channel reads differently now."),
            Self::Gone => Some("The message isn't in the channel anymore."),
            Self::Unknown => Some("The message couldn't be checked."),
        }
    }
}

/// Looks up the message a form is about. An error means that the form's details don't belong
/// together, so nothing may be saved.
async fn find_original(
    ctx: ActionCtx<'_>,
    place: Result<&Place, &NoPlace>,
    channel: GenericChannelId,
    message: MessageId,
    author: UserId,
) -> Result<Original, String> {
    match place {
        Ok(_) => {}
        Err(NoPlace::Deleted) => return Ok(Original::Gone),
        Err(NoPlace::Unknown) => return Ok(Original::Unknown),
        Err(NoPlace::OtherServer) => {
            return Err("That message isn't in this server, so nothing was saved.".into());
        }
    }
    match until_clear_answer(|| ctx.http().get_message(channel, message)).await {
        Ok(found) if found.author.id == author => Ok(Original::Found(Box::new(found))),
        Ok(_) => Err("Someone else wrote that message, so nothing was saved.".into()),
        Err(err) if is_not_found(&err) => Ok(Original::Gone),
        Err(err) => {
            warn!(message_id = message.get(), error = %err, "Failed to look up a warned message");
            Ok(Original::Unknown)
        }
    }
}

/// What happened to the message someone was warned for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deletion {
    NotAsked,
    NotFound,
    NotAllowed,
    Failed,
    Done,
}

impl Deletion {
    fn leaves_the_message(self) -> bool {
        matches!(self, Self::NotAsked | Self::NotAllowed | Self::Failed)
    }

    fn status(self) -> &'static str {
        match self {
            Self::NotAsked => "Kept",
            Self::NotFound => "Already deleted",
            Self::NotAllowed => "Kept (the moderator needs Manage Messages in that channel)",
            Self::Failed => "Couldn't be deleted (check the bot's permissions)",
            Self::Done => "Deleted",
        }
    }
}

async fn delete_original(
    ctx: ActionCtx<'_>,
    channel: GenericChannelId,
    message: MessageId,
    audit_reason: &str,
) -> Deletion {
    match ctx
        .http()
        .delete_message(channel, message, Some(audit_reason))
        .await
    {
        Ok(()) => Deletion::Done,
        Err(err) if is_not_found(&err) => Deletion::NotFound,
        Err(err) => {
            warn!(message_id = message.get(), error = %err, "Failed to delete warned message");
            Deletion::Failed
        }
    }
}

/// Whether someone may delete other people's messages in a channel or thread.
fn can_delete_messages_in(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    member: &Member,
    place: &Place,
) -> bool {
    ctx.cache().guild(guild_id).is_some_and(|guild| {
        let perms = guild.user_permissions_in(&place.channel, member);
        guild.owner_id == member.user.id
            || perms.administrator()
            || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_MESSAGES)
    })
}

/// The quote for the mod log. It says so when the quote can't be confirmed.
fn quoted(quote: &str, attachments: u8, original: &Original) -> String {
    let said = match (quote, attachments) {
        ("", 0) => "*(no text content)*".to_string(),
        ("", 1) => "*(1 attachment)*".to_string(),
        ("", count) => format!("*({count} attachments)*"),
        (text, _) => format!("\"{text}\""),
    };
    let block = said
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    match original.why_unconfirmed(quote) {
        None => block,
        Some(why) => format!("{block}\n-# {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(content: &str) -> Original {
        let mut message = Message::default();
        message.content = content.parse().unwrap();
        Original::Found(Box::new(message))
    }

    #[test]
    fn a_quote_says_when_it_is_not_what_the_message_says_now() {
        let said = message("  Buy followers\nat my site ");
        assert_eq!(
            quoted("Buy followers\nat my site", 0, &said),
            "> \"Buy followers\n> at my site\""
        );
        assert!(quoted("Buy followers", 0, &said).contains("reads differently now"));
        assert!(quoted("Buy followers", 0, &Original::Gone).contains("isn't in the channel"));
        assert!(quoted("Buy followers", 0, &Original::Unknown).contains("couldn't be checked"));
    }

    #[test]
    fn a_long_message_still_matches_its_own_quote() {
        let content = "All caps. ".repeat(60);
        let quote = excerpt(&content);
        assert!(!quoted(&quote, 0, &message(&content)).contains("-#"));
    }

    #[test]
    fn a_message_without_text_is_described() {
        let said = message("");
        assert_eq!(quoted("", 0, &said), "> *(no text content)*");
        assert_eq!(quoted("", 1, &said), "> *(1 attachment)*");
        assert_eq!(quoted("", 3, &said), "> *(3 attachments)*");
    }
}
