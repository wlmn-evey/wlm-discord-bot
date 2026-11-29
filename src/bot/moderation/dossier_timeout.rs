use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateEmbed, CreateModal, CreateRadioGroupOption, EditMember, GuildId, InputTextStyle,
    Member, ModalInteraction, Timestamp, User,
};
use tracing::error;

use crate::bot::BotContext;
use crate::bot::ui::{ModalValues, modal_checkbox, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy_for_actor, member_can_timeout, send_mod_log};
use super::dossier_actions::{ModalActionOutcome, reply_modal};

const FIELD_TIMEOUT_DUR: &str = "dossier_timeout_dur";
const FIELD_TIMEOUT_DM: &str = "dossier_timeout_dm";
const FIELD_TIMEOUT_REASON: &str = "dossier_timeout_reason";

pub(super) fn build_dossier_timeout_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
    CreateModal::new(modal_id, "Timeout Member").components(vec![
        modal_note(format!(
            "Temporarily timing out **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_radio(
            "Timeout Duration",
            "Choose how long the member will be unable to send messages or join voice.",
            FIELD_TIMEOUT_DUR,
            vec![
                CreateRadioGroupOption::new("5 Minutes", "300"),
                CreateRadioGroupOption::new("15 Minutes", "900"),
                CreateRadioGroupOption::new("1 Hour", "3600").default_selection(true),
                CreateRadioGroupOption::new("6 Hours", "21600"),
                CreateRadioGroupOption::new("24 Hours", "86400"),
                CreateRadioGroupOption::new("7 Days", "604800"),
            ],
            true,
        ),
        modal_checkbox(
            "Send DM Notice",
            "Privately notify the member of this timeout.",
            FIELD_TIMEOUT_DM,
            true,
        ),
        modal_text_input(
            "Reason",
            "Recorded in Discord's audit log and the server moderation log.",
            FIELD_TIMEOUT_REASON,
            InputTextStyle::Paragraph,
            Some("Reason for applying this timeout...".into()),
            None,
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
) -> ModalActionOutcome {
    if !member_can_timeout(ctx.cache(), guild_id, live_actor) {
        reply_modal(
            ctx.http(),
            modal_sub,
            "You no longer have `MODERATE_MEMBERS` permission.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    }
    if user.bot() || user.id == live_actor.user.id {
        reply_modal(
            ctx.http(),
            modal_sub,
            "You cannot timeout yourself or a bot account.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    }

    let Ok(member) = guild_id.member(ctx.http(), user.id).await else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "That user is no longer in the server.",
        )
        .await;
        return ModalActionOutcome::NoRefresh;
    };
    if member.user.bot() {
        reply_modal(ctx.http(), modal_sub, "You cannot timeout bot accounts.").await;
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
        _ => (3_600, "1 hour"),
    };
    let should_dm = vals.checkbox(FIELD_TIMEOUT_DM).unwrap_or(true);
    let Some(raw_reason) = vals.text(FIELD_TIMEOUT_REASON) else {
        reply_modal(ctx.http(), modal_sub, "Timeout reason cannot be blank.").await;
        return ModalActionOutcome::NoRefresh;
    };
    let safe_reason = normalize_reason(raw_reason, 450);

    let until_unix = (Utc::now() + ChronoDuration::seconds(total_secs)).timestamp();
    let Ok(until_ts) = Timestamp::from_unix_timestamp(until_unix) else {
        reply_modal(
            ctx.http(),
            modal_sub,
            "Could not calculate timeout expiration timestamp.",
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
                "Could not apply timeout—verify the bot has Moderate Members permission.",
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
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .say(
                    ctx.http(),
                    format!(
                        "You have been timed out in **{guild_name}** for **{human_dur}** (expires <t:{until_unix}:R>).\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        live_actor.user.id.get(),
        &format!("{human_dur} — {safe_reason}"),
    )
    .await;

    let log_embed = CreateEmbed::new()
        .title("🔇 Member Timed Out")
        .color(Color::ORANGE)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field(
            "Duration",
            format!("{human_dur} (ends <t:{until_unix}:R>)"),
            true,
        )
        .field(
            "Moderator",
            format!("<@{}>", live_actor.user.id.get()),
            true,
        )
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    reply_modal(
        ctx.http(),
        modal_sub,
        format!(
            "🔇 Timed out **{}** for **{human_dur}** (expires <t:{until_unix}:R>, {dm_status}) and refreshed the dossier.",
            member.display_name()
        ),
    )
    .await;
    ModalActionOutcome::Refreshed(Some(Box::new(updated_member)))
}
