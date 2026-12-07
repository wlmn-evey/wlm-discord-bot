use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateModal, CreateRadioGroupOption, GuildId, InputTextStyle, Member, ModalInteraction,
    User,
};
use tracing::error;

use crate::bot::ui::{ModalValues, modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::bot::{BotContext, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;

use super::auth::check_hierarchy_for_actor;
use super::dossier_actions::{ModalActionOutcome, reply_modal};
use super::mod_log::{ModLogCard, resolve_item_button, send_mod_log_v2, send_warning_dm_v2};

const FIELD_WARN_SEVERITY: &str = "dossier_warn_severity";
const FIELD_WARN_DM: &str = "dossier_warn_dm";
const FIELD_WARN_REASON: &str = "dossier_warn_reason";

pub(crate) fn build_warn_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
    build_warn_modal_with_defaults(modal_id, user, FlagType::Yellow, None, true)
}

pub(super) fn build_warn_modal_with_defaults<'a>(
    modal_id: &'a str,
    user: &User,
    default_severity: FlagType,
    default_reason: Option<&str>,
    default_notify: bool,
) -> CreateModal<'a> {
    let mut reason_opt = default_reason.map(|s| s.to_string());
    if let Some(ref mut s) = reason_opt
        && s.chars().count() > 450
    {
        *s = crate::serde_snowflake::truncate_chars(s, 450);
    }
    CreateModal::new(modal_id, "Warn Member").components(vec![
        modal_note(format!(
            "Logging a warning for **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_radio(
            "Severity",
            "Yellow for a gentle nudge, or Red for a serious rule break.",
            FIELD_WARN_SEVERITY,
            vec![
                CreateRadioGroupOption::new("Yellow (Gentle Warning)", "yellow")
                    .default_selection(default_severity == FlagType::Yellow),
                CreateRadioGroupOption::new("Red (Serious Warning)", "red")
                    .default_selection(default_severity == FlagType::Red),
            ],
            true,
        ),
        modal_checkbox(
            "DM Member",
            "Send them a private message with the warning.",
            FIELD_WARN_DM,
            default_notify,
        ),
        modal_text_input(
            "Reason",
            "Saved to their record, and shown in the DM if checked above.",
            FIELD_WARN_REASON,
            InputTextStyle::Paragraph,
            Some("What happened? Keep it clear and specific...".into()),
            reason_opt,
            true,
            450,
        ),
    ])
}

/// Validate and execute a submitted Modals V2 member warning (shared by `/dossier`, `/warn`, `/warnings`, and Context Menu).
pub(crate) async fn execute_warn_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> Result<String, String> {
    let Ok(member) = guild_id.member(ctx.http(), user.id).await else {
        return Err("That person isn't in the server anymore.".into());
    };
    if member.user.bot() {
        return Err("You can't warn a bot.".into());
    }
    if let Err(msg) = check_hierarchy_for_actor(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        live_actor,
        &member,
    ) {
        return Err(msg.to_string());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let flag_type = match vals.radio(FIELD_WARN_SEVERITY) {
        Some("red") => FlagType::Red,
        _ => FlagType::Yellow,
    };
    let should_dm = vals.checkbox(FIELD_WARN_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_WARN_REASON) else {
        return Err("Please enter a reason for the warning.".into());
    };
    let safe_reason = normalize_reason(raw_reason, 450);

    let warn_id = db::warnings::add_user_warning(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &safe_reason,
        flag_type,
    )
    .await
    .map_err(|err| {
        error!(user_id = member.user.id.get(), error = %err, "Failed to log modal warning");
        "Couldn't save that warning right now. Please try again.".to_string()
    })?;

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&ctx.data().pool, guild_id.get(), member.user.id.get())
            .await
            .unwrap_or((1, 1));

    let case_id = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &safe_reason,
    )
    .await
    .ok();
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &live_actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.warning_created",
            format!(
                "Issued {} warning #{warn_id} to {}",
                flag_type.as_str(),
                member.display_name()
            ),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({
            "warning_id": warn_id,
            "case_id": case_id,
            "severity": flag_type.as_str(),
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
        member.user.id,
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

    let mut log_card = ModLogCard::new(format!("⚠️ Member Warned (#{warn_id})"), dm_color);
    if let Some(cid) = case_id {
        log_card = log_card.field("Case ID", format!("#{cid}"));
    }
    let log_card = log_card
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Severity", flag_type.as_str().to_uppercase())
        .field("Moderator", format!("<@{}>", live_actor.user.id.get()))
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
        )
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason)
        .button(resolve_item_button(warn_id, true));
    if let Some((ch_id, msg_id)) =
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await
    {
        let _ = db::warnings::set_warning_log_message(
            &ctx.data().pool,
            guild_id.get(),
            warn_id,
            ch_id.get(),
            msg_id.get(),
        )
        .await;
    }

    let summary = if active_warns >= 3 {
        format!(
            "⚠️ Logged **{}** warning **#{warn_id}** for **{}** · {dm_status}. Heads up: they now have **{active_warns} active** ({total_warns} total) warnings.",
            flag_type.as_str(),
            member.display_name()
        )
    } else {
        format!(
            "⚠️ Logged **{}** warning **#{warn_id}** for **{}** · {dm_status}.",
            flag_type.as_str(),
            member.display_name()
        )
    };
    Ok(summary)
}

pub(super) async fn process_warn_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> ModalActionOutcome {
    match execute_warn_modal(ctx, guild_id, user, live_actor, modal_sub).await {
        Ok(summary) => {
            reply_modal(
                ctx.http(),
                modal_sub,
                format!("{summary} Dossier refreshed."),
            )
            .await;
            ModalActionOutcome::Refreshed(None)
        }
        Err(msg) => {
            reply_modal(ctx.http(), modal_sub, msg).await;
            ModalActionOutcome::NoRefresh
        }
    }
}
