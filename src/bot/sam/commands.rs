use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter};
use tracing::error;

use crate::bot::moderation::is_staff_moderator;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::appraisal::{SamError, run_sam_appraisal};

pub(super) async fn is_admin_or_owner(ctx: BotContext<'_>) -> bool {
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    is_owner
        || ctx
            .guild_id()
            .zip(ctx.author_member().await)
            .and_then(|(gid, m)| {
                ctx.cache()
                    .guild(gid)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false)
}

/// Manually trigger a SAM channel health appraisal (Server Administrator or Bot Owner).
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
                .content(
                    "Administrator or Bot Owner permissions are required to run SAM appraisals.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let triggered_by = format!("discord:{}", ctx.author().name);
    match run_sam_appraisal(ctx.http(), ctx.cache(), &ctx.data(), &triggered_by).await {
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

            ctx.say(format!(
                "✅ Appraised **{count}** channels (avg **{avg:.1}/100**, {under} underutilized) and recorded snapshot **#{}** in SQLite.",
                outcome.run_id
            ))
            .await?;
        }
        Err(SamError::AlreadyRunning) => {
            ctx.say("⏳ A SAM appraisal is already running—please wait a moment.")
                .await?;
        }
        Err(err) => {
            error!(error = %err, "Manual SAM update failed");
            ctx.say("❌ SAM update failed—check server logs for details.")
                .await?;
        }
    }
    Ok(())
}

/// View the latest SAM channel health summary and lowest-scoring channels in Discord (Staff only).
#[poise::command(slash_command, guild_only, rename = "sam-report")]
pub async fn sam_report(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You need a Moderator role or Administrator permissions to view SAM reports.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let mut reports = db::sam::list_reports(&ctx.data().pool, guild_id.get()).await?;
    if reports.is_empty() {
        ctx.say(
            "No SAM reports stored yet. Run `/sam-update` or refresh from the Staff Dashboard.",
        )
        .await?;
        return Ok(());
    }

    let prev_scores = db::sam::previous_channel_scores(&ctx.data().pool, guild_id.get())
        .await
        .unwrap_or_default();
    let history_runs = db::sam::count_appraisal_runs(&ctx.data().pool, guild_id.get())
        .await
        .unwrap_or(0);

    let total = reports.len();
    let avg = reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / total as f64;
    let underutilized = reports.iter().filter(|r| r.is_underutilized).count();
    let missing_topics = reports.iter().filter(|r| !r.has_topic).count();

    reports.sort_by_key(|r| (r.health_score, r.message_count_14d));
    let lowest = reports
        .iter()
        .take(10)
        .map(|r| {
            let mut flags = Vec::new();
            if !r.has_topic {
                flags.push("no topic");
            }
            if !r.has_pinned_messages {
                flags.push("no pins");
            }
            if !r.permissions_ok {
                flags.push("perms");
            }
            if r.is_underutilized {
                flags.push("quiet");
            }
            let issues = if flags.is_empty() {
                "healthy".to_string()
            } else {
                flags.join(", ")
            };
            let msg_label = if r.message_count_14d >= 100 {
                "100+".to_string()
            } else {
                r.message_count_14d.to_string()
            };
            let delta_str = from_db_id(r.channel_id)
                .and_then(|cid| prev_scores.get(&cid.get()).copied())
                .map(|prev| r.health_score - prev)
                .filter(|&delta| delta != 0)
                .map(|delta| {
                    if delta > 0 {
                        format!(" (+{delta})")
                    } else {
                        format!(" ({delta})")
                    }
                })
                .unwrap_or_default();
            format!(
                "• <#{}> — **{}/100**{delta_str} ({msg_label} msgs/14d · {issues})",
                r.channel_id, r.health_score
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let snapshot_label = if history_runs == 1 {
        "1 SQLite snapshot".to_string()
    } else {
        format!("{history_runs} SQLite snapshots")
    };
    let embed = CreateEmbed::new()
        .title("📊 SAM Channel Health Summary")
        .color(Color::TEAL)
        .field("Channels Appraised", total.to_string(), true)
        .field("Average Score", format!("{avg:.1} / 100"), true)
        .field("Underutilized (<10 msgs)", underutilized.to_string(), true)
        .field("Missing Topics", missing_topics.to_string(), true)
        .field(
            "Lowest-Scoring Channels",
            truncate_chars(&lowest, 1024),
            false,
        )
        .footer(CreateEmbedFooter::new(format!(
            "{snapshot_label} retained · Run /sam-update or open the Staff Dashboard for CSV export"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
