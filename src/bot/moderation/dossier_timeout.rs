use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateModal, CreateRadioGroupOption, EditMember, GuildId, InputTextStyle, Member,
    ModalInteraction, Timestamp, User,
};
use tracing::error;

use crate::bot::BotContext;
use crate::bot::ui::{ModalValues, modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy_for_actor, member_can_timeout};
use super::dossier_actions::{ModalActionOutcome, reply_modal};
use super::mod_log::{ModLogCard, resolve_dm_privacy_url, send_mod_log_v2, send_timeout_dm_v2};

const FIELD_TIMEOUT_DUR: &str = "dossier_timeout_dur";
const FIELD_TIMEOUT_DM: &str = "dossier_timeout_dm";
const FIELD_TIMEOUT_REASON: &str = "dossier_timeout_reason";
const FIELD_UNTIMEOUT_REASON: &str = "dossier_untimeout_reason";

pub(super) fn build_dossier_timeout_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
    build_timeout_modal_with_defaults(modal_id, user, "3600", None, true)
}

pub(super) fn build_timeout_modal_with_defaults<'a>(
    modal_id: &'a str,
    user: &User,
    default_dur_secs: &str,
    default_reason: Option<&str>,
    default_dm: bool,
) -> CreateModal<'a> {
    let mut reason_opt = default_reason.map(|s| s.to_string());
    if let Some(ref mut s) = reason_opt
        && s.chars().count() > 450
    {
        *s = crate::serde_snowflake::truncate_chars(s, 450);
    }
    CreateModal::new(modal_id, "Timeout Member").components(vec![
        modal_note(format!(
            "Timing out **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_radio(
            "Duration",
            "How long they'll be muted from chat and voice.",
            FIELD_TIMEOUT_DUR,
            vec![
                CreateRadioGroupOption::new("5 Minutes", "300")
                    .default_selection(default_dur_secs == "300"),
                CreateRadioGroupOption::new("15 Minutes", "900")
                    .default_selection(default_dur_secs == "900"),
                CreateRadioGroupOption::new("1 Hour", "3600")
                    .default_selection(default_dur_secs == "3600"),
                CreateRadioGroupOption::new("6 Hours", "21600")
                    .default_selection(default_dur_secs == "21600"),
                CreateRadioGroupOption::new("24 Hours", "86400")
                    .default_selection(default_dur_secs == "86400"),
                CreateRadioGroupOption::new("7 Days", "604800")
                    .default_selection(default_dur_secs == "604800"),
                CreateRadioGroupOption::new("28 Days (Max)", "2419170")
                    .default_selection(default_dur_secs == "2419170"),
            ],
            true,
        ),
        modal_checkbox(
            "DM Member",
            "Let them know privately about the timeout.",
            FIELD_TIMEOUT_DM,
            default_dm,
        ),
        modal_text_input(
            "Reason",
            "Saved to Discord's audit log and #mod-log.",
            FIELD_TIMEOUT_REASON,
            InputTextStyle::Paragraph,
            Some("Why are you timing them out?".into()),
            reason_opt,
            true,
            450,
        ),
    ])
}

pub(super) async fn process_dossier_timeout_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
    from_dossier: bool,
) -> ModalActionOutcome {
    if !member_can_timeout(ctx.cache(), guild_id, live_actor) {
        reply_modal(
            ctx.http(),
            modal_sub,
            "You no longer have Moderate Members permission.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    }
    if user.bot() || user.id == live_actor.user.id {
        reply_modal(
            ctx.http(),
            modal_sub,
            "You can't time out yourself or a bot.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    }

    let Ok(member) = guild_id.member(ctx.http(), user.id).await else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "That person isn't in the server anymore.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };
    if member.user.bot() {
        reply_modal(ctx.http(), modal_sub, "You can't time out a bot.").await;
        return ModalActionOutcome::NoRefresh;
    }
    if let Err(msg) = check_hierarchy_for_actor(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        live_actor,
        &member,
    ) {
        reply_modal(ctx.http(), modal_sub, msg).await;
        return ModalActionOutcome::NoRefresh;
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let (total_secs, human_dur) = match vals.radio(FIELD_TIMEOUT_DUR) {
        Some("300") => (300i64, "5 minutes"),
        Some("900") => (900, "15 minutes"),
        Some("21600") => (21_600, "6 hours"),
        Some("86400") => (86_400, "24 hours"),
        Some("604800") => (604_800, "7 days"),
        Some("2419170") => (2_419_170, "28 days"),
        _ => (3_600, "1 hour"),
    };
    let should_dm = vals.checkbox(FIELD_TIMEOUT_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_TIMEOUT_REASON) else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "Please enter a reason for the timeout.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };
    let safe_reason = normalize_reason(raw_reason, 450);

    let until_unix = (Utc::now() + ChronoDuration::seconds(total_secs)).timestamp();
    let Ok(until_ts) = Timestamp::from_unix_timestamp(until_unix) else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "Something went wrong calculating that timeout length. Try a different duration.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };

    let updated_member = match guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .disable_communication_until(until_ts)
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(user_id = member.user.id.get(), error = %err, "Failed to apply dossier timeout");
            reply_modal(
                ctx.http(),
                modal_sub,
                "Couldn't time them out. Make sure I have Moderate Members permission and a higher role.",
            )
            .await;
            return ModalActionOutcome::NoRefresh;
        }
    };

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let dm_status = if !should_dm {
        "Skipped"
    } else {
        let privacy_url = resolve_dm_privacy_url(&ctx.data(), guild_id.get()).await;
        if send_timeout_dm_v2(
            ctx.http(),
            member.user.id,
            &guild_name,
            human_dur,
            until_unix,
            &safe_reason,
            privacy_url.as_deref(),
        )
        .await
        {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        }
    };

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &format!("{human_dur}: {safe_reason}"),
    )
    .await;

    let log_card = ModLogCard::new("🔇 Member Timed Out", Color::ORANGE)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Duration", format!("{human_dur} (ends <t:{until_unix}:R>)"))
        .field("Moderator", format!("<@{}>", live_actor.user.id.get()))
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    let tail = if from_dossier {
        " Dossier refreshed."
    } else {
        ""
    };
    reply_modal(
        ctx.http(),
        modal_sub,
        format!(
            "🔇 Timed out **{}** for **{human_dur}** (ends <t:{until_unix}:R>) · {dm_status}.{tail}",
            member.display_name()
        ),
    )
    .await;
    ModalActionOutcome::Refreshed(Some(Box::new(updated_member)))
}

pub(super) fn build_dossier_untimeout_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
    CreateModal::new(modal_id, "Lift Timeout").components(vec![
        modal_note(format!(
            "Ending the active timeout for **{}** (`{}`) early.",
            user.display_name(),
            user.id.get()
        )),
        modal_text_input(
            "Reason (optional)",
            "Saved to Discord's audit log and #mod-log.",
            FIELD_UNTIMEOUT_REASON,
            InputTextStyle::Paragraph,
            Some("Why are you lifting their timeout?".into()),
            None,
            false,
            450,
        ),
    ])
}

pub(super) async fn process_dossier_untimeout_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> ModalActionOutcome {
    if !member_can_timeout(ctx.cache(), guild_id, live_actor) {
        reply_modal(
            ctx.http(),
            modal_sub,
            "You no longer have Moderate Members permission.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    }
    let Ok(member) = guild_id.member(ctx.http(), user.id).await else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "That person isn't in the server anymore.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };
    if let Err(msg) = check_hierarchy_for_actor(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        live_actor,
        &member,
    ) {
        reply_modal(ctx.http(), modal_sub, msg).await;
        return ModalActionOutcome::NoRefresh;
    }
    let is_timed_out = member
        .communication_disabled_until
        .is_some_and(|ts| ts.unix_timestamp() > Utc::now().timestamp());
    if !is_timed_out {
        reply_modal(
            ctx.http(),
            modal_sub,
            format!("ℹ️ **{}** isn't timed out anymore.", member.display_name()),
        )
        .await;
        return ModalActionOutcome::Refreshed(Some(Box::new(member)));
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let safe_reason = vals
        .text(FIELD_UNTIMEOUT_REASON)
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Timeout lifted early".to_string());

    let updated_member = match guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .enable_communication()
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(user_id = member.user.id.get(), error = %err, "Failed to lift dossier timeout");
            reply_modal(
                ctx.http(),
                modal_sub,
                "Couldn't remove their timeout. Make sure I have Moderate Members permission and a higher role.",
            )
            .await;
            return ModalActionOutcome::NoRefresh;
        }
    };

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "untimeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &safe_reason,
    )
    .await;

    let log_card = ModLogCard::new("🔊 Member Timeout Lifted", Color::DARK_GREEN)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Moderator", format!("<@{}>", live_actor.user.id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    reply_modal(
        ctx.http(),
        modal_sub,
        format!(
            "🔊 Removed timeout from **{}**. Dossier refreshed.",
            member.display_name()
        ),
    )
    .await;
    ModalActionOutcome::Refreshed(Some(Box::new(updated_member)))
}
