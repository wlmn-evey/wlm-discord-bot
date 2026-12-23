use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateModal, CreateRadioGroupOption, GuildId, InputTextStyle, Member, Permissions, User,
    UserId,
};
use tracing::{error, warn};

use crate::bot::action::ActionCtx;
use crate::bot::audit_entry_for_user;
use crate::bot::forms::{Form, FormResult, Submission};
use crate::bot::lookup::NoMember;
use crate::bot::ui::{modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, normalize_reason, truncate_discord_audit_reason,
};

use super::auth::check_hierarchy_for_actor;
use super::ban_events::{clear_bot_ban_event, mark_bot_ban_event};
use super::mod_log::{
    ModLogCard, resolve_dm_privacy_url, send_ban_dm_v2, send_kick_dm_v2, send_mod_log_v2,
};

const FIELD_KICK_DM: &str = "kick_modal_dm";
const FIELD_KICK_REASON: &str = "kick_modal_reason";
const FIELD_BAN_PURGE: &str = "ban_modal_purge";
const FIELD_BAN_SOFTBAN: &str = "ban_modal_softban";
const FIELD_BAN_DM: &str = "ban_modal_dm";
const FIELD_BAN_REASON: &str = "ban_modal_reason";

pub(super) fn build_kick_modal(member: &Member, default_dm: bool) -> CreateModal<'static> {
    let id = Form::Kick {
        user: member.user.id,
    }
    .id(None);
    CreateModal::new(id, "Kick Member").components(vec![
        modal_note(format!(
            "Removing **{}** (`{}`) from the server.",
            member.display_name(),
            member.user.id.get()
        )),
        modal_checkbox(
            "DM Member First",
            "Let them know why they're being removed before kicking them.",
            FIELD_KICK_DM,
            default_dm,
        ),
        modal_text_input(
            "Reason",
            "Saved to Discord's audit log and #mod-log.",
            FIELD_KICK_REASON,
            InputTextStyle::Paragraph,
            Some("Why are they being kicked?".into()),
            None,
            true,
            450,
        ),
    ])
}

pub(super) fn build_ban_modal(
    user: &User,
    default_delete_secs: u32,
    default_softban: bool,
    default_dm: bool,
    duration_minutes: Option<i64>,
) -> CreateModal<'static> {
    let clamped_secs = default_delete_secs.min(604_800);
    let preset_vals: &[(&str, &str)] = &[
        ("Keep Messages", "0"),
        ("Last 1 Hour", "3600"),
        ("Last 6 Hours", "21600"),
        ("Last 24 Hours", "86400"),
        ("Last 3 Days", "259200"),
        ("Last 7 Days", "604800"),
    ];
    let exact_str = clamped_secs.to_string();
    let is_preset = preset_vals.iter().any(|(_, v)| *v == exact_str);

    // Preserve exact user-provided `delete_days` (e.g. 2, 4, 5, 6 days) instead of silently rounding up.
    let mut purge_options: Vec<CreateRadioGroupOption<'static>> = Vec::with_capacity(7);
    if !is_preset {
        let custom_label = format_purge_window(clamped_secs)
            .map(|lbl| format!("Last {lbl} (selected)"))
            .unwrap_or_else(|| format!("{clamped_secs}s (selected)"));
        purge_options.push(
            CreateRadioGroupOption::new(custom_label, exact_str.clone()).default_selection(true),
        );
    }
    for &(label, val) in preset_vals {
        purge_options.push(
            CreateRadioGroupOption::new(label, val)
                .default_selection(is_preset && val == exact_str),
        );
    }

    let note_text = match duration_minutes {
        Some(mins) => {
            let hours = mins / 60;
            format!(
                "Temporarily banning **{}** (`{}`) for **{hours} hour(s)** (auto-unbans on expiry).",
                user.display_name(),
                user.id.get()
            )
        }
        None => format!("Banning **{}** (`{}`).", user.display_name(), user.id.get()),
    };

    let mut components = vec![
        modal_note(note_text),
        modal_radio(
            "Delete Recent Messages",
            "How far back to wipe their recent messages.",
            FIELD_BAN_PURGE,
            purge_options,
            true,
        ),
    ];
    // Omit incompatible Softban toggle when a temporary ban duration is set.
    if duration_minutes.is_none() {
        components.push(modal_checkbox(
            "Softban (Ban & Immediately Unban)",
            "Purges their recent messages and kicks them out without keeping a permanent ban.",
            FIELD_BAN_SOFTBAN,
            default_softban,
        ));
    }
    components.push(modal_checkbox(
        "DM User First",
        "Send them a private message before banning (if they're still in the server).",
        FIELD_BAN_DM,
        default_dm,
    ));
    components.push(modal_text_input(
        "Reason",
        "Saved to Discord's audit log and #mod-log.",
        FIELD_BAN_REASON,
        InputTextStyle::Paragraph,
        Some("Why are they being banned?".into()),
        None,
        true,
        450,
    ));

    let id = Form::Ban {
        user: user.id,
        minutes: duration_minutes,
    }
    .id(None);
    CreateModal::new(id, "Ban User").components(components)
}

pub(crate) fn member_has_guild_perm(
    cache: &serenity::Cache,
    guild_id: GuildId,
    actor: &Member,
    perm: Permissions,
) -> bool {
    cache
        .guild(guild_id)
        .map(|g| {
            let p = g.member_permissions(actor);
            g.owner_id == actor.user.id || p.administrator() || p.contains(perm)
        })
        .unwrap_or(false)
}

/// Whether the bot itself may do something in a server. Checked before anyone is told that they
/// were kicked or banned. If the bot can't tell, Discord decides when the bot tries.
fn bot_has_guild_perm(ctx: ActionCtx<'_>, guild_id: GuildId, perm: Permissions) -> bool {
    let bot_id = ctx.bot_id();
    let bot = ctx
        .cache()
        .guild(guild_id)
        .and_then(|guild| guild.members.get(&bot_id).cloned());
    bot.is_none_or(|bot| member_has_guild_perm(ctx.cache(), guild_id, &bot, perm))
}

pub(super) fn format_purge_window(secs: u32) -> Option<String> {
    match secs {
        0 => None,
        3600 => Some("1 hour".into()),
        21600 => Some("6 hours".into()),
        86400 => Some("24 hours".into()),
        259200 => Some("3 days".into()),
        604800 => Some("7 days".into()),
        s if s % 86400 == 0 => {
            let d = s / 86400;
            Some(if d == 1 {
                "1 day".into()
            } else {
                format!("{d} days")
            })
        }
        s if s % 3600 == 0 => {
            let h = s / 3600;
            Some(if h == 1 {
                "1 hour".into()
            } else {
                format!("{h} hours")
            })
        }
        s => Some(format!("{s}s")),
    }
}

pub(super) async fn execute_kick(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    actor: &Member,
    user_id: UserId,
    raw_reason: &str,
    should_dm: bool,
) -> Result<String, String> {
    if !member_has_guild_perm(ctx.cache(), guild_id, actor, Permissions::KICK_MEMBERS) {
        return Err("You no longer have Kick Members permission.".into());
    }
    if !bot_has_guild_perm(ctx, guild_id, Permissions::KICK_MEMBERS) {
        return Err("Couldn't kick them. I don't have the Kick Members permission.".into());
    }
    let live_target = ctx.live_member(guild_id, user_id).await?;
    if let Err(msg) =
        check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &live_target)
    {
        return Err(msg.to_string());
    }

    let safe_reason = normalize_reason(raw_reason, 450);
    let target_name = live_target.display_name().to_string();
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let reserved_case_id = db::moderation::reserve_case_id(&ctx.data().pool).await.ok();
    let privacy_url = if should_dm {
        resolve_dm_privacy_url(ctx.data(), guild_id.get()).await
    } else {
        None
    };
    let dm_status = if !should_dm {
        "Skipped"
    } else if send_kick_dm_v2(
        ctx.http(),
        live_target.user.id,
        &guild_name,
        &safe_reason,
        privacy_url.as_deref(),
        reserved_case_id,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let discord_audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    if let Err(err) = guild_id
        .kick(ctx.http(), live_target.user.id, Some(&discord_audit_reason))
        .await
    {
        error!(user_id = live_target.user.id.get(), error = %err, "Failed to kick member");
        return Err(
            "Couldn't kick them. Make sure I have Kick Members permission and a higher role."
                .into(),
        );
    }

    // Revoke active web sessions for this guild synchronously so kicked members lose access immediately (`HYG-11`).
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if let Err(err) = db::sessions::revoke_guild_user_sessions(
        &ctx.data().pool,
        guild_id.get(),
        gcfg.is_primary,
        live_target.user.id.get(),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            user_id = live_target.user.id.get(),
            error = %err,
            "Failed to revoke web sessions after /kick"
        );
    }

    let case_id = match reserved_case_id {
        Some(cid) => db::moderation::record_case_with_id(
            &ctx.data().pool,
            cid,
            guild_id.get(),
            "kick",
            Some(live_target.user.id.get()),
            Some(ctx.channel_id().get()),
            actor.user.id.get(),
            &safe_reason,
            "conduct",
            db::moderation::default_severity_weight("kick"),
            None,
        )
        .await
        .ok(),
        None => db::moderation::record_action(
            &ctx.data().pool,
            guild_id.get(),
            "kick",
            Some(live_target.user.id.get()),
            Some(ctx.channel_id().get()),
            actor.user.id.get(),
            &safe_reason,
        )
        .await
        .ok(),
    };

    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.member_kicked",
            format!("Kicked {target_name} via /kick"),
        )
        .target_member(live_target.user.id.get(), &target_name)
        .details(serde_json::json!({
            "case_id": case_id,
            "reason": safe_reason,
            "dm_status": dm_status,
        })),
    )
    .await;

    let mut log_card = ModLogCard::new("👢 Member Kicked", Color::DARK_ORANGE)
        .field(
            "Member",
            format!("{target_name} (`{}`)", live_target.user.id.get()),
        )
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .field("DM Notice", dm_status);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case", format!("#{cid}"));
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), ctx.data(), guild_id, log_card).await;

    Ok(format!("👢 Kicked **{target_name}** · {dm_status}."))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_ban(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    actor: &Member,
    user: &User,
    raw_reason: &str,
    delete_secs: u32,
    softban: bool,
    should_dm: bool,
    duration_minutes: Option<i64>,
) -> Result<String, String> {
    if !member_has_guild_perm(ctx.cache(), guild_id, actor, Permissions::BAN_MEMBERS) {
        return Err("You no longer have Ban Members permission.".into());
    }
    if user.id == actor.user.id {
        return Err("You can't ban yourself.".into());
    }
    if user.id == ctx.bot_id() {
        return Err("You can't ban this bot.".into());
    }
    if user.bot() {
        return Err("You can't moderate a bot.".into());
    }

    if !bot_has_guild_perm(ctx, guild_id, Permissions::BAN_MEMBERS) {
        return Err("Couldn't ban them. I don't have the Ban Members permission.".into());
    }

    let current_member = match ctx.live_member(guild_id, user.id).await {
        Ok(member) => Some(member),
        Err(NoMember::NotInServer) => None,
        Err(why) => return Err(why.into()),
    };
    if let Some(ref m) = current_member
        && let Err(msg) = check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, m)
    {
        return Err(msg.to_string());
    }
    if (softban || duration_minutes.is_some()) && current_member.is_none() {
        match ctx.http().get_ban(guild_id, user.id).await {
            Ok(Some(_)) => {
                return Err(
                    "They're already banned from this server. Use `/unban` if you meant to unban them."
                        .into(),
                );
            }
            Ok(None) => {}
            Err(err) => {
                warn!(user_id = user.id.get(), error = %err, "Failed to verify existing ban before removal");
                return Err(
                    "Couldn't check whether they're already banned right now. Try again in a moment."
                        .into(),
                );
            }
        }
    }

    let safe_reason = normalize_reason(raw_reason, 450);
    let delete_secs = delete_secs.min(604_800);
    if softban && duration_minutes.is_some() {
        return Err(
            "Softbans unban immediately and cannot be combined with a temporary ban duration."
                .into(),
        );
    }
    if let Some(mins) = duration_minutes
        && !(1..=db::moderation_cases::MAX_TEMP_BAN_MINUTES).contains(&mins)
    {
        return Err("Temporary ban duration must be between 1 minute and 365 days.".into());
    }
    let purge_label = format_purge_window(delete_secs);
    let audit_reason = match &purge_label {
        Some(lbl) => format!("{safe_reason} (deleted {lbl} of messages)"),
        None => safe_reason.clone(),
    };
    let prepared = if let Some(mins) = duration_minutes {
        let pending = db::moderation_cases::prepare_temp_ban(
            &ctx.data().pool,
            guild_id.get(),
            user.id.get(),
            Some(ctx.channel_id().get()),
            actor.user.id.get(),
            &safe_reason,
            &audit_reason,
            mins,
        )
        .await
        .map_err(|err| match err {
            db::moderation_cases::ModCaseError::Conflict(msg) => msg,
            _ => {
                error!(user_id=user.id.get(), error=%err, "Could not prepare temporary ban");
                "Could not save the case and expiry. No ban was sent.".to_owned()
            }
        })?;
        Some(pending)
    } else {
        None
    };
    let temp_ban_until_unix = prepared.as_ref().map(|p| p.expires_at.timestamp());
    let dm_reason = match temp_ban_until_unix {
        Some(ts) => format!("{safe_reason}\n\n**Temporary Ban Expires:** <t:{ts}:F> (<t:{ts}:R>)"),
        None => safe_reason.clone(),
    };
    let display_name = current_member
        .as_ref()
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| user.display_name().to_string());
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let reserved_case_id = match &prepared {
        Some(p) => Some(p.case_id),
        None => db::moderation::reserve_case_id(&ctx.data().pool).await.ok(),
    };
    let privacy_url = if should_dm && current_member.is_some() {
        resolve_dm_privacy_url(ctx.data(), guild_id.get()).await
    } else {
        None
    };
    let dm_status = if !should_dm || current_member.is_none() {
        if current_member.is_none() {
            "Not in server (banned by ID)"
        } else {
            "Skipped"
        }
    } else if softban {
        if send_kick_dm_v2(
            ctx.http(),
            user.id,
            &guild_name,
            &safe_reason,
            privacy_url.as_deref(),
            reserved_case_id,
        )
        .await
        {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        }
    } else if send_ban_dm_v2(
        ctx.http(),
        user.id,
        &guild_name,
        &dm_reason,
        privacy_url.as_deref(),
        reserved_case_id,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let temp_ban_warning = if let Some(pending) = &prepared {
        super::ban_events::apply_temporary_ban(
            ctx.data(),
            ctx.http(),
            guild_id,
            user.id,
            delete_secs,
            pending,
        )
        .await?
    } else {
        let discord_audit_reason = crate::bot::moderation::ban_audit_reason(&safe_reason, None);
        mark_bot_ban_event(ctx.data(), guild_id.get(), user.id.get(), true);
        if let Err(err) = guild_id
            .ban(
                ctx.http(),
                user.id,
                delete_secs,
                Some(&discord_audit_reason),
            )
            .await
        {
            clear_bot_ban_event(ctx.data(), guild_id.get(), user.id.get(), true);
            error!(user_id = user.id.get(), error = %err, "Failed to ban user");
            return Err(
                "Couldn't ban them. Make sure I have Ban Members permission and a higher role."
                    .into(),
            );
        }

        None
    };
    let mut unban_failed = false;
    if softban {
        mark_bot_ban_event(ctx.data(), guild_id.get(), user.id.get(), false);
        if let Err(err) = ctx
            .http()
            .remove_ban(
                guild_id,
                user.id,
                Some("Softban: automatic immediate unban"),
            )
            .await
        {
            clear_bot_ban_event(ctx.data(), guild_id.get(), user.id.get(), false);
            warn!(user_id = user.id.get(), error = %err, "Softban unban step failed");
            unban_failed = true;
        }
    }
    // Revoke active web sessions for this guild synchronously across ban, tempban, and softban (`HYG-11`).
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if let Err(err) = db::sessions::revoke_guild_user_sessions(
        &ctx.data().pool,
        guild_id.get(),
        gcfg.is_primary,
        user.id.get(),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            user_id = user.id.get(),
            error = %err,
            "Failed to revoke web sessions after /ban"
        );
    }

    let action_name = if softban && !unban_failed {
        "softban"
    } else if duration_minutes.is_some() {
        "tempban"
    } else {
        "ban"
    };

    let case_id = match reserved_case_id {
        Some(cid) if prepared.is_some() => Some(cid),
        Some(cid) => db::moderation::record_case_with_id(
            &ctx.data().pool,
            cid,
            guild_id.get(),
            action_name,
            Some(user.id.get()),
            Some(ctx.channel_id().get()),
            actor.user.id.get(),
            &audit_reason,
            "conduct",
            db::moderation::default_severity_weight(action_name),
            duration_minutes,
        )
        .await
        .ok(),
        None => db::moderation::record_case(
            &ctx.data().pool,
            guild_id.get(),
            action_name,
            Some(user.id.get()),
            Some(ctx.channel_id().get()),
            actor.user.id.get(),
            &audit_reason,
            "conduct",
            db::moderation::default_severity_weight(action_name),
            duration_minutes,
        )
        .await
        .ok(),
    };

    let mut temp_ban_supersede_failed = false;
    if prepared.is_none() && (!softban || unban_failed) {
        // Supersede any stale active temp ban so auto-unban never lifts this permanent ban later (`HYG-08`).
        if let Err(first_err) = db::moderation_cases::mark_temp_ban_lifted(
            &ctx.data().pool,
            guild_id.get(),
            user.id.get(),
            "Superseded by permanent /ban",
        )
        .await
        {
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Err(retry_err) = db::moderation_cases::mark_temp_ban_lifted(
                &ctx.data().pool,
                guild_id.get(),
                user.id.get(),
                "Superseded by permanent /ban",
            )
            .await
            {
                error!(
                    guild_id = guild_id.get(),
                    user_id = user.id.get(),
                    first_error = %first_err,
                    retry_error = %retry_err,
                    "Discord permanent /ban succeeded but superseding stale temp_bans row failed"
                );
                temp_ban_supersede_failed = true;
            }
        }
    }

    let audit_action = if softban && !unban_failed {
        "moderation.member_softbanned"
    } else if duration_minutes.is_some() {
        "moderation.member_tempbanned"
    } else {
        "moderation.member_banned"
    };
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            audit_action,
            format!("{} {display_name} via /ban", action_name),
        )
        .target_member(user.id.get(), &display_name)
        .details(serde_json::json!({
            "case_id": case_id,
            "action_type": action_name,
            "duration_minutes": duration_minutes,
            "delete_secs": delete_secs,
            "reason": safe_reason,
        })),
    )
    .await;

    let (title, color) = if temp_ban_warning.is_some() {
        ("⚠️ Temporary ban needs verification", Color::RED)
    } else if softban && !unban_failed {
        ("🧹 User Softbanned", Color::DARK_ORANGE)
    } else if duration_minutes.is_some() {
        ("⏳ User Temporarily Banned", Color::DARK_RED)
    } else {
        ("🔨 User Banned", Color::DARK_RED)
    };
    let mut log_card = ModLogCard::new(title, color)
        .field("User", format!("{display_name} (`{}`)", user.id.get()))
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .field("DM Notice", dm_status);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case", format!("#{cid}"));
    }
    if let Some(ts) = temp_ban_until_unix {
        log_card = log_card.field("Expires", format!("<t:{ts}:F> (<t:{ts}:R>)"));
    }
    if let Some(ref msg) = temp_ban_warning {
        log_card = log_card.field("Temporary ban warning", msg);
    } else if temp_ban_supersede_failed {
        log_card = log_card.field(
            "Temp-Ban Warning",
            "Failed to clear an earlier temporary ban record in the database. Verify in the dashboard that no stale temp-ban remains active.",
        );
    }
    if let Some(ref lbl) = purge_label {
        log_card = log_card.field("Message Purge", lbl);
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), ctx.data(), guild_id, log_card).await;

    let purge_note = purge_label
        .map(|lbl| format!(", deleted {lbl} of messages"))
        .unwrap_or_default();
    if let Some(msg) = temp_ban_warning {
        Ok(format!("⚠️ Temporary ban for **{display_name}**. {msg}"))
    } else if temp_ban_supersede_failed {
        Ok(format!(
            "⚠️ Permanently banned **{display_name}** (`{}`){purge_note} · {dm_status}, **but clearing an earlier temporary ban record failed!** Check the dashboard to confirm no stale temp-ban remains.",
            user.id.get()
        ))
    } else if softban && unban_failed {
        Ok(format!(
            "⚠️ Banned **{display_name}** (`{}`){purge_note}, but the automatic unban step failed. Run `/unban` to finish the softban.",
            user.id.get()
        ))
    } else if softban {
        Ok(format!(
            "🧹 Softbanned **{display_name}** (`{}`){purge_note} · {dm_status}.",
            user.id.get()
        ))
    } else if let Some(ts) = temp_ban_until_unix {
        Ok(format!(
            "⏳ Temporarily banned **{display_name}** (`{}`){purge_note} until <t:{ts}:F> · {dm_status}.",
            user.id.get()
        ))
    } else {
        Ok(format!(
            "🔨 Banned **{display_name}** (`{}`){purge_note} · {dm_status}.",
            user.id.get()
        ))
    }
}

/// Kicks someone as filled in on the Kick Member form.
pub(crate) async fn submit_kick(form: Submission<'_>, user_id: UserId) -> FormResult {
    let values = form.values();
    let Some(raw_reason) = values.text(FIELD_KICK_REASON) else {
        return Err("Please enter a reason for the kick.".into());
    };
    execute_kick(
        form.ctx,
        form.guild_id,
        form.actor,
        user_id,
        raw_reason,
        values.checkbox(FIELD_KICK_DM).unwrap_or(true),
    )
    .await
}

/// Bans someone as filled in on the Ban User form. `minutes` is how long a temporary ban lasts.
pub(crate) async fn submit_ban(
    form: Submission<'_>,
    user_id: UserId,
    minutes: Option<i64>,
) -> FormResult {
    let values = form.values();
    let Some(raw_reason) = values.text(FIELD_BAN_REASON) else {
        return Err("Please enter a reason for the ban.".into());
    };
    let Some(user) = form.ctx.find_user(form.guild_id, user_id).await else {
        return Err("Couldn't look that person up right now. Please try again.".into());
    };
    let delete_secs = values
        .radio(FIELD_BAN_PURGE)
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    execute_ban(
        form.ctx,
        form.guild_id,
        form.actor,
        &user,
        raw_reason,
        delete_secs,
        values.checkbox(FIELD_BAN_SOFTBAN).unwrap_or(false),
        values.checkbox(FIELD_BAN_DM).unwrap_or(true),
        minutes,
    )
    .await
}
