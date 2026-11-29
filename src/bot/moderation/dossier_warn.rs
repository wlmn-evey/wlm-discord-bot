use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateEmbed, CreateMessage, CreateModal, CreateRadioGroupOption, GuildId,
    InputTextStyle, Member, ModalInteraction, User,
};
use tracing::error;

use crate::bot::BotContext;
use crate::bot::ui::{ModalValues, modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;

use super::auth::{
    check_hierarchy_for_actor, resolve_warning_button_row, send_mod_log_with_components,
};
use super::dossier_actions::{ModalActionOutcome, reply_modal};

const FIELD_WARN_SEVERITY: &str = "dossier_warn_severity";
const FIELD_WARN_DM: &str = "dossier_warn_dm";
const FIELD_WARN_REASON: &str = "dossier_warn_reason";

pub(super) fn build_warn_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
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
                    .default_selection(true),
                CreateRadioGroupOption::new("Red (Serious Warning)", "red"),
            ],
            true,
        ),
        modal_checkbox(
            "DM Member",
            "Send them a private message with the warning.",
            FIELD_WARN_DM,
            true,
        ),
        modal_text_input(
            "Reason",
            "Saved to their record, and shown in the DM if checked above.",
            FIELD_WARN_REASON,
            InputTextStyle::Paragraph,
            Some("What happened? Keep it clear and specific...".into()),
            None,
            true,
            450,
        ),
    ])
}

pub(super) async fn process_warn_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> ModalActionOutcome {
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
        reply_modal(ctx.http(), modal_sub, "You can't warn a bot.").await;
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
    let flag_type = match vals.radio(FIELD_WARN_SEVERITY) {
        Some("red") => FlagType::Red,
        _ => FlagType::Yellow,
    };
    let should_dm = vals.checkbox(FIELD_WARN_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_WARN_REASON) else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "Please enter a reason for the warning.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };
    let safe_reason = normalize_reason(raw_reason, 450);

    let warn_id = match db::warnings::add_user_warning(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &safe_reason,
        flag_type,
    )
    .await
    {
        Ok(id) => id,
        Err(err) => {
            error!(user_id = member.user.id.get(), error = %err, "Failed to log dossier warning");
            reply_modal(
                ctx.http(),
                modal_sub,
                "Couldn't save that warning right now. Please try again.",
            )
            .await;
            return ModalActionOutcome::NoRefresh;
        }
    };

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&ctx.data().pool, guild_id.get(), member.user.id.get())
            .await
            .unwrap_or((1, 1));

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &safe_reason,
    )
    .await;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let (dm_color, dm_title, dm_intro) = match flag_type {
        FlagType::Yellow => (
            Color::from_rgb(250, 204, 21),
            format!("Yellow Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a gentle warning."),
        ),
        FlagType::Red => (
            Color::RED,
            format!("Red Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a serious warning."),
        ),
    };
    let dm_status = if !should_dm {
        "Skipped"
    } else {
        let dm_embed = CreateEmbed::new()
            .title(dm_title)
            .description(format!("{dm_intro}\n\n**Reason:** {safe_reason}"))
            .color(dm_color);
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .send_message(ctx.http(), CreateMessage::new().embed(dm_embed))
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        }
    };

    let log_embed = CreateEmbed::new()
        .title(format!("⚠️ Member Warned (#{warn_id})"))
        .color(dm_color)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Severity", flag_type.as_str().to_uppercase(), true)
        .field(
            "Moderator",
            format!("<@{}>", live_actor.user.id.get()),
            true,
        )
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
            true,
        )
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log_with_components(
        ctx.http(),
        &ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_warning_button_row(warn_id)],
    )
    .await;

    reply_modal(
        ctx.http(),
        modal_sub,
        format!(
            "⚠️ Logged **{}** warning **#{warn_id}** for **{}** · {dm_status}. Dossier refreshed.",
            flag_type.as_str(),
            member.display_name()
        ),
    )
    .await;
    ModalActionOutcome::Refreshed(None)
}
