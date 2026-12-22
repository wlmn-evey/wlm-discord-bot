use poise::serenity_prelude as serenity;
use serenity::{Color, Member, Permissions, User, UserId};
use tracing::error;

use crate::bot::action::ActionCtx;
use crate::bot::ui::{defer_modal_ephemeral, open_command_modal, reply_modal_ephemeral};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::{normalize_reason, parse_snowflake, truncate_chars};

use super::auth::{check_hierarchy, resolve_live_member};
use super::ban_events::{clear_bot_ban_event, mark_bot_ban_event};
use super::mod_log::{ModLogCard, send_mod_log_v2};
use super::removals_modals::{
    build_ban_modal, build_kick_modal, execute_ban, execute_kick, member_has_guild_perm,
    process_ban_modal, process_kick_modal,
};

const REMOVAL_MODAL_WAIT_SECS: u64 = 120;

/// Autocomplete banned users for `/unban`, searching username, display name, ID, and ban reason.
async fn autocomplete_guild_bans<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let can_ban = ctx.author_member().await.is_some_and(|m| {
        member_has_guild_perm(ctx.cache(), guild_id, &m, Permissions::BAN_MEMBERS)
    });
    if !can_ban {
        return serenity::CreateAutocompleteResponse::new();
    }
    let limit = ::serenity::nonmax::NonMaxU16::new(200);
    let bans = ctx
        .http()
        .get_bans(guild_id, None, limit)
        .await
        .unwrap_or_default();
    let needle = partial.trim().to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = bans
        .into_iter()
        .filter(|b| {
            if needle.is_empty() {
                return true;
            }
            let uid = b.user.id.get().to_string();
            uid.contains(&needle)
                || b.user.name.to_lowercase().contains(&needle)
                || b.user.display_name().to_lowercase().contains(&needle)
                || b.reason
                    .as_deref()
                    .is_some_and(|r| r.to_lowercase().contains(&needle))
        })
        .take(25)
        .map(|b| {
            let reason_part = b
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|r| format!(" · {}", truncate_chars(r, 40)))
                .unwrap_or_default();
            let label = truncate_chars(
                &format!("{} ({}){reason_part}", b.user.name, b.user.id.get()),
                95,
            );
            serenity::AutocompleteChoice::new(label, b.user.id.get().to_string())
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Kick a member from the server (leave reason blank to open a form).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "KICK_MEMBERS",
    required_bot_permissions = "KICK_MEMBERS",
    default_member_permissions = "KICK_MEMBERS"
)]
pub async fn kick(
    ctx: BotContext<'_>,
    #[description = "Member to kick"] member: Member,
    #[description = "Why they're being kicked (leave blank to open a form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "DM them before kicking (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    if let Some(raw_reason) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let Some(actor) = ctx.author_member().await else {
            ctx.say("Couldn't verify your permissions right now.")
                .await?;
            return Ok(());
        };
        let state = ctx.data();
        let reply = match execute_kick(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            &actor,
            &member,
            raw_reason,
            notify.unwrap_or(true),
        )
        .await
        {
            Ok(msg) | Err(msg) => msg,
        };
        ctx.say(reply).await?;
        return Ok(());
    }

    let modal_id = format!("kick_cmd_modal_{}", ctx.id());
    let modal = build_kick_modal(&modal_id, &member, notify.unwrap_or(true));
    let Some(modal_sub) =
        open_command_modal(ctx, &modal_id, modal, REMOVAL_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Couldn't verify your permissions, so nothing was applied.",
        )
        .await;
        return Ok(());
    };
    let state = ctx.data();
    let reply = process_kick_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &actor,
        &member,
        &modal_sub,
    )
    .await;
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

/// Ban someone from the server (leave reason blank for purge options & softban form).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn ban(
    ctx: BotContext<'_>,
    #[description = "Who to ban (works by user ID if they left)"] user: User,
    #[description = "Why they're being banned (leave blank to open the full form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Days of recent messages to delete (0-7)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
    #[description = "Ban & immediately unban to purge spam without a permanent ban"]
    softban: Option<bool>,
    #[description = "Optional temporary ban length in hours (1–8760; auto-unbans on expiry)"]
    #[min = 1]
    #[max = 8760]
    duration_hours: Option<u32>,
    #[description = "DM them first if they're still here (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't ban yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.id == ctx.framework().bot_id() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't ban this bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't moderate a bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Validate cached hierarchy BEFORE opening the modal so invalid targets never waste typed input.
    let cached_target = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned());
    if let Some(ref target_member) = cached_target
        && let Err(msg) = check_hierarchy(ctx, guild_id, target_member).await
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let delete_secs = u32::from(delete_days.unwrap_or(0)) * 86_400;
    let is_softban = softban.unwrap_or(false);
    let should_dm = notify.unwrap_or(true);
    let duration_minutes = duration_hours.map(|h| i64::from(h) * 60);

    if is_softban && duration_minutes.is_some() {
        ctx.send(
            poise::CreateReply::default()
                .content("Softbans unban immediately and can't be combined with `duration_hours`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if let Some(raw_reason) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let Some(actor) = ctx.author_member().await else {
            ctx.say("Couldn't verify your permissions right now.")
                .await?;
            return Ok(());
        };
        let state = ctx.data();
        let reply = match execute_ban(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            &actor,
            &user,
            raw_reason,
            delete_secs,
            is_softban,
            should_dm,
            duration_minutes,
        )
        .await
        {
            Ok(msg) | Err(msg) => msg,
        };
        ctx.say(reply).await?;
        return Ok(());
    }

    let modal_id = format!("ban_cmd_modal_{}", ctx.id());
    let modal = build_ban_modal(
        &modal_id,
        &user,
        delete_secs,
        is_softban,
        should_dm,
        duration_minutes,
    );
    let Some(modal_sub) =
        open_command_modal(ctx, &modal_id, modal, REMOVAL_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Couldn't verify your permissions, so nothing was applied.",
        )
        .await;
        return Ok(());
    };
    let state = ctx.data();
    let reply = process_ban_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &actor,
        &user,
        &modal_sub,
        duration_minutes,
    )
    .await;
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

/// Unban someone by picking from the server's ban list or pasting their user ID.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn unban(
    ctx: BotContext<'_>,
    #[description = "Banned user to unban (search by name, reason, or user ID)"]
    #[autocomplete = "autocomplete_guild_bans"]
    user_id: String,
    #[description = "Why you're unbanning them (optional)"]
    #[max_length = 450]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let uid_nz = match parse_snowflake(&user_id) {
        Ok(id) => id,
        Err(msg) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!("That doesn't look like a valid user ID: {msg}"))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.defer_ephemeral().await?;
    let uid = UserId::new(uid_nz.get());
    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Unbanned by staff".to_string());

    mark_bot_ban_event(&ctx.data(), guild_id.get(), uid.get(), false);
    if let Err(err) = ctx
        .http()
        .remove_ban(guild_id, uid, Some(&safe_reason))
        .await
    {
        clear_bot_ban_event(&ctx.data(), guild_id.get(), uid.get(), false);
        error!(user_id = uid.get(), error = %err, "Failed to unban user");
        ctx.say(format!(
            "Couldn't unban `{}`. Double-check that they're currently banned and I have Ban Members permission.",
            uid.get()
        ))
        .await?;
        return Ok(());
    }

    let _ = db::moderation_cases::mark_temp_ban_lifted(
        &ctx.data().pool,
        guild_id.get(),
        uid.get(),
        &format!("Manually unbanned via /unban: {safe_reason}"),
    )
    .await;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "unban",
        Some(uid.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.member_unbanned",
            format!("Unbanned user {} via /unban", uid.get()),
        )
        .target_member(uid.get(), format!("User {}", uid.get()))
        .details(serde_json::json!({ "reason": safe_reason })),
    )
    .await;

    let log_card = ModLogCard::new("🔓 User Unbanned", Color::DARK_GREEN)
        .field("User ID", format!("`{}` (<@{}>)", uid.get(), uid.get()))
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    ctx.say(format!("🔓 Unbanned user `{}`.", uid.get()))
        .await?;
    Ok(())
}
