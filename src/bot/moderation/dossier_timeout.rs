use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateModal, CreateRadioGroupOption, EditMember, InputTextStyle, Timestamp, User, UserId,
};
use tracing::error;

use crate::bot::audit_entry_for_user;
use crate::bot::forms::{Form, FormResult, OpenList, Submission};
use crate::bot::ui::{modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy_for_actor, member_can_timeout};
use super::mod_log::{ModLogCard, resolve_dm_privacy_url, send_mod_log_v2, send_timeout_dm_v2};

const FIELD_TIMEOUT_DUR: &str = "dossier_timeout_dur";
const FIELD_TIMEOUT_DM: &str = "dossier_timeout_dm";
const FIELD_TIMEOUT_REASON: &str = "dossier_timeout_reason";
const FIELD_UNTIMEOUT_REASON: &str = "dossier_untimeout_reason";

const PRESET_DURATIONS: &[(i64, &str, &str)] = &[
    (300, "5 Minutes", "300"),
    (900, "15 Minutes", "900"),
    (3_600, "1 Hour", "3600"),
    (21_600, "6 Hours", "21600"),
    (86_400, "24 Hours", "86400"),
    (604_800, "7 Days", "604800"),
    (2_419_170, "28 Days (Max)", "2419170"),
];

fn format_timeout_seconds_human(total_secs: i64) -> String {
    match total_secs {
        300 => "5 minutes".to_string(),
        900 => "15 minutes".to_string(),
        3_600 => "1 hour".to_string(),
        21_600 => "6 hours".to_string(),
        86_400 => "24 hours".to_string(),
        604_800 => "7 days".to_string(),
        2_419_170 => "28 days".to_string(),
        s if s % 86_400 == 0 => {
            let d = s / 86_400;
            if d == 1 {
                "1 day".to_string()
            } else {
                format!("{d} days")
            }
        }
        s if s % 3_600 == 0 => {
            let h = s / 3_600;
            if h == 1 {
                "1 hour".to_string()
            } else {
                format!("{h} hours")
            }
        }
        s if s % 60 == 0 => {
            let m = s / 60;
            if m == 1 {
                "1 minute".to_string()
            } else {
                format!("{m} minutes")
            }
        }
        s => format!("{s} seconds"),
    }
}

pub(super) fn build_timeout_modal(list: Option<&OpenList>, user: &User) -> CreateModal<'static> {
    build_timeout_modal_with_defaults(list, user, None, None, true)
}

pub(super) fn build_timeout_modal_with_defaults(
    list: Option<&OpenList>,
    user: &User,
    custom_duration: Option<(i64, String)>,
    default_reason: Option<&str>,
    default_dm: bool,
) -> CreateModal<'static> {
    let mut reason_opt = default_reason.map(|s| s.to_string());
    if let Some(ref mut s) = reason_opt
        && s.chars().count() > 450
    {
        *s = crate::serde_snowflake::truncate_chars(s, 450);
    }

    let mut radio_options = Vec::with_capacity(PRESET_DURATIONS.len() + 1);
    let selected_secs = custom_duration
        .as_ref()
        .map(|(secs, _)| *secs)
        .unwrap_or(3_600);
    if let Some((secs, label)) = custom_duration
        && !PRESET_DURATIONS.iter().any(|(p, _, _)| *p == secs)
    {
        radio_options.push(
            CreateRadioGroupOption::new(format!("{label} (your duration)"), secs.to_string())
                .default_selection(true),
        );
    }
    for &(secs, label, val) in PRESET_DURATIONS {
        radio_options
            .push(CreateRadioGroupOption::new(label, val).default_selection(selected_secs == secs));
    }

    CreateModal::new(Form::Timeout { user: user.id }.id(list), "Timeout Member").components(vec![
        modal_note(format!(
            "Timing out **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_radio(
            "Duration",
            "How long they'll be muted from chat and voice.",
            FIELD_TIMEOUT_DUR,
            radio_options,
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

/// Times someone out as filled in on the Timeout Member form.
pub(crate) async fn submit_timeout(form: Submission<'_>, user_id: UserId) -> FormResult {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    if !member_can_timeout(ctx.cache(), guild_id, actor) {
        return Err("You no longer have Moderate Members permission.".into());
    }
    let member = ctx.live_member(guild_id, user_id).await?;
    if member.user.bot() || member.user.id == actor.user.id {
        return Err("You can't time out yourself or a bot.".into());
    }
    check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &member)?;

    let vals = form.values();
    const MAX_TIMEOUT_SECS: i64 = 28 * 86_400 - 30;
    let total_secs = vals
        .radio(FIELD_TIMEOUT_DUR)
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&s| (60..=MAX_TIMEOUT_SECS).contains(&s))
        .unwrap_or(3_600);
    let human_dur = format_timeout_seconds_human(total_secs);
    let should_dm = vals.checkbox(FIELD_TIMEOUT_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_TIMEOUT_REASON) else {
        return Err("Please enter a reason for the timeout.".into());
    };
    let safe_reason = normalize_reason(raw_reason, 450);

    let until_unix = (Utc::now() + ChronoDuration::seconds(total_secs)).timestamp();
    let Ok(until_ts) = Timestamp::from_unix_timestamp(until_unix) else {
        return Err(
            "Something went wrong calculating that timeout length. Try a different duration."
                .into(),
        );
    };

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .disable_communication_until(until_ts)
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to time out member");
        return Err(
            "Couldn't time them out. Make sure I have Moderate Members permission and a higher role."
                .into(),
        );
    }

    let duration_minutes = ((total_secs + 59) / 60).max(1);
    let case_id = match db::moderation::record_case(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        actor.user.id.get(),
        &format!("{human_dur}: {safe_reason}"),
        "conduct",
        db::moderation::default_severity_weight("timeout"),
        Some(duration_minutes),
    )
    .await
    {
        Ok(id) => Some(id),
        Err(err) => {
            error!(
                guild_id = guild_id.get(),
                user_id = member.user.id.get(),
                error = %err,
                "Failed to record timeout case in moderation_logs"
            );
            None
        }
    };
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.member_timed_out",
            format!("Timed out {} for {human_dur}", member.display_name()),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({
            "case_id": case_id,
            "duration_minutes": duration_minutes,
            "reason": safe_reason,
        })),
    )
    .await;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let dm_status = if !should_dm {
        "Skipped"
    } else {
        let privacy_url = resolve_dm_privacy_url(ctx.data(), guild_id.get()).await;
        if send_timeout_dm_v2(
            ctx.http(),
            member.user.id,
            &guild_name,
            &human_dur,
            until_unix,
            &safe_reason,
            privacy_url.as_deref(),
            case_id,
        )
        .await
        {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        }
    };

    let mut log_card = ModLogCard::new("🔇 Member Timed Out", Color::ORANGE);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case ID", format!("#{cid}"));
    }
    let log_card = log_card
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Duration", format!("{human_dur} (ends <t:{until_unix}:R>)"))
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), ctx.data(), guild_id, log_card).await;

    Ok(format!(
        "🔇 Timed out **{}** for **{human_dur}** (ends <t:{until_unix}:R>) · {dm_status}.",
        member.display_name()
    ))
}

pub(super) fn build_untimeout_modal(list: Option<&OpenList>, user: &User) -> CreateModal<'static> {
    CreateModal::new(Form::Untimeout { user: user.id }.id(list), "Lift Timeout").components(vec![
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

/// Ends someone's timeout early, with the reason from the Lift Timeout form if there is one.
pub(crate) async fn submit_untimeout(form: Submission<'_>, user_id: UserId) -> FormResult {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    if !member_can_timeout(ctx.cache(), guild_id, actor) {
        return Err("You no longer have Moderate Members permission.".into());
    }
    let member = ctx.live_member(guild_id, user_id).await?;
    check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &member)?;
    let is_timed_out = member
        .communication_disabled_until
        .is_some_and(|ts| ts.unix_timestamp() > Utc::now().timestamp());
    if !is_timed_out {
        return Err(format!(
            "ℹ️ **{}** isn't timed out anymore.",
            member.display_name()
        ));
    }

    let safe_reason = form
        .values()
        .text(FIELD_UNTIMEOUT_REASON)
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Timeout lifted early".to_string());

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .enable_communication()
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to lift timeout");
        return Err(
            "Couldn't remove their timeout. Make sure I have Moderate Members permission and a higher role."
                .into(),
        );
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "untimeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        actor.user.id.get(),
        &safe_reason,
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.member_untimed_out",
            format!("Lifted timeout for {}", member.display_name()),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({ "reason": safe_reason })),
    )
    .await;

    let log_card = ModLogCard::new("🔊 Member Timeout Lifted", Color::DARK_GREEN)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Moderator", format!("<@{}>", actor.user.id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), ctx.data(), guild_id, log_card).await;

    Ok(format!(
        "🔊 Removed timeout from **{}**.",
        member.display_name()
    ))
}
