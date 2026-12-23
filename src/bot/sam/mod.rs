mod appraisal;
mod commands;
mod digest;
mod exclusions;
mod history_commands;

use poise::serenity_prelude::{Color, GuildId, Member};
use tracing::error;

use crate::bot::{BotContext, BotError, audit_entry};
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::state::AppState;

pub use appraisal::{
    ChannelScoreInputs, SamAppraisalOutcome, SamError, compute_health_score, run_sam_appraisal,
    spawn_daily_appraisal_task,
};
pub use commands::sam_report;
pub use digest::{
    SamDigestCadence, maybe_post_scheduled_sam_digest, render_sam_digest_card, sam_digest,
};
pub use exclusions::sam_exclude;
pub(crate) use exclusions::submit_skip_list;
pub use history_commands::{sam_channel, sam_history};

pub(super) fn format_sam_run_result(
    res: Result<SamAppraisalOutcome, SamError>,
    refreshed_card: bool,
) -> String {
    match res {
        Ok(outcome) => {
            let count = outcome.reports.len();
            let avg = if count > 0 {
                outcome.reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / count as f64
            } else {
                0.0
            };
            let under = outcome
                .reports
                .iter()
                .filter(|r| r.is_underutilized)
                .count();
            let ch_word = if count == 1 { "channel" } else { "channels" };
            let tail = if refreshed_card {
                " and refreshed the report above"
            } else {
                ""
            };
            format!(
                "✅ Checked **{count}** {ch_word} (avg **{avg:.1}/100**, {under} quiet), saved check **#{}**{tail}.",
                outcome.run_id
            )
        }
        Err(SamError::AlreadyRunning) => {
            "⏳ A SAM check is already running. Give it a moment.".into()
        }
        Err(err) => {
            error!(error = %err, "Manual SAM update failed");
            "❌ Couldn't finish the SAM check. Check the server logs for details.".into()
        }
    }
}

/// Run a SAM channel health check right now (Admin or Owner).
#[poise::command(
    slash_command,
    guild_only,
    rename = "sam-update",
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn sam_update(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server admins or the bot owner can run SAM checks.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;
    let triggered_by = format!("discord:{}", ctx.author().name);
    let res = run_sam_appraisal(
        ctx.http(),
        ctx.cache(),
        &ctx.data(),
        guild_id,
        &triggered_by,
    )
    .await;
    if let Ok(ref outcome) = res {
        let _ = crate::db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Config,
                "config.sam_appraisal_refreshed",
                format!(
                    "Ran SAM channel health appraisal #{} ({} channels)",
                    outcome.run_id,
                    outcome.reports.len()
                ),
            )
            .target(
                AuditTargetType::Guild,
                guild_id.get().to_string(),
                "SAM Appraisal",
            )
            .details(serde_json::json!({
                "run_id": outcome.run_id,
                "channels_checked": outcome.reports.len(),
            })),
        )
        .await;
    }
    ctx.say(format_sam_run_result(res, false)).await?;
    Ok(())
}

pub(crate) fn member_is_admin_or_owner(
    cache: &poise::serenity_prelude::Cache,
    guild_id: GuildId,
    member: &Member,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }
    cache
        .guild(guild_id)
        .map(|g| g.owner_id == member.user.id || g.member_permissions(member).administrator())
        .unwrap_or(false)
}

pub(super) async fn is_admin_or_owner(ctx: BotContext<'_>) -> bool {
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    member_is_admin_or_owner(ctx.cache(), guild_id, &member, &ctx.data())
}

pub(super) fn format_delta(delta: i64) -> String {
    if delta > 0 {
        format!(" (+{delta})")
    } else if delta < 0 {
        format!(" ({delta})")
    } else {
        String::new()
    }
}

pub(super) fn format_delta_f64(delta: f64) -> String {
    if delta.abs() < 0.05 {
        String::new()
    } else if delta > 0.0 {
        format!(" (+{delta:.1})")
    } else {
        format!(" ({delta:.1})")
    }
}

pub fn score_color(score: i64) -> Color {
    if score >= 80 {
        Color::DARK_GREEN
    } else if score >= 50 {
        Color::GOLD
    } else {
        Color::RED
    }
}

/// Plain-text + non-color glyph status label paired with `score_color(score)`.
pub fn score_status_badge(score: i64) -> &'static str {
    if score >= 80 {
        "✅ Healthy"
    } else if score >= 50 {
        "⚠️ Needs Attention"
    } else {
        "🚨 Critical"
    }
}

pub(super) fn format_msg_count(n: i64) -> String {
    if n >= 100 {
        "100+".to_string()
    } else {
        n.to_string()
    }
}
