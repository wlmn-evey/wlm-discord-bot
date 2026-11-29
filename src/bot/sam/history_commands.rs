use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, GuildChannel};

use crate::bot::moderation::is_staff_moderator;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

fn format_delta(delta: i64) -> String {
    if delta > 0 {
        format!(" (+{delta})")
    } else if delta < 0 {
        format!(" ({delta})")
    } else {
        String::new()
    }
}

fn format_delta_f64(delta: f64) -> String {
    if delta.abs() < 0.05 {
        String::new()
    } else if delta > 0.0 {
        format!(" (+{delta:.1})")
    } else {
        format!(" ({delta:.1})")
    }
}

fn score_color(score: i64) -> Color {
    if score >= 80 {
        Color::DARK_GREEN
    } else if score >= 50 {
        Color::GOLD
    } else {
        Color::RED
    }
}

/// Inspect one channel's full SAM health rubric checklist and recent score trend (Staff only).
#[poise::command(slash_command, guild_only, rename = "sam-channel")]
pub async fn sam_channel(
    ctx: BotContext<'_>,
    #[description = "Channel to inspect (defaults to the current channel)"] channel: Option<
        GuildChannel,
    >,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need a Moderator role or Administrator permissions to inspect SAM channel reports.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Some(ref ch) = channel
        && ch.base.guild_id != guild_id
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Please select a channel from this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let target_id = channel
        .as_ref()
        .map(|c| c.id.widen())
        .unwrap_or_else(|| ctx.channel_id());
    let parent_id = channel.as_ref().and_then(|c| c.parent_id).or_else(|| {
        ctx.cache().guild(guild_id).and_then(|g| {
            g.viewable_channels
                .iter()
                .find(|c| c.id.get() == target_id.get())
                .and_then(|c| c.parent_id)
        })
    });

    let Some(report) =
        db::sam::get_report_by_channel(&ctx.data().pool, guild_id.get(), target_id.get()).await?
    else {
        let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
            .await
            .ok()
            .flatten();
        let is_excluded = settings.as_ref().is_some_and(|s| {
            s.excluded_sam_channels().contains(&target_id.get())
                || parent_id.is_some_and(|pid| s.excluded_sam_categories().contains(&pid.get()))
        });
        let msg = if is_excluded {
            format!(
                "<#{}> is currently excluded from SAM appraisals. Use `/sam-exclude remove` to re-include it.",
                target_id.get()
            )
        } else {
            format!(
                "No SAM report is stored yet for <#{}>. Make sure it is a bot-readable text/announcement channel and run `/sam-update`.",
                target_id.get()
            )
        };
        ctx.send(
            poise::CreateReply::default()
                .content(msg)
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    };

    let history =
        db::sam::list_channel_history(&ctx.data().pool, guild_id.get(), target_id.get(), 6)
            .await
            .unwrap_or_default();
    let delta = if history.len() >= 2 {
        Some(report.health_score - history[1].health_score)
    } else {
        None
    };

    let msg_label = if report.message_count_14d >= 100 {
        "100+".to_string()
    } else {
        report.message_count_14d.to_string()
    };

    let rubric = [
        if report.has_topic {
            "✅ Channel Topic"
        } else {
            "❌ Missing Channel Topic `(-10)`"
        },
        if report.has_pinned_messages {
            "✅ Pinned Messages"
        } else {
            "❌ No Pinned Messages `(-5)`"
        },
        if report.naming_convention_ok {
            "✅ Naming Convention"
        } else {
            "❌ Naming Convention `(-5)`"
        },
        if report.permissions_ok {
            "✅ Permissions Check"
        } else {
            "❌ Announcement Channel Unlocked `(-20)`"
        },
        if !report.is_underutilized {
            "✅ Activity (`>= 10` human msgs / 14d)"
        } else {
            "⚠️ Underutilized (`< 10` human msgs / 14d, `-15`)"
        },
        if report.moderation_actions_14d == 0 {
            "✅ Clean 14d Mod History"
        } else {
            "⚠️ Recent Mod Actions (`-10` each)"
        },
    ]
    .join("\n");

    let recent_trend = if history.is_empty() {
        "No historical snapshots recorded yet.".to_string()
    } else {
        history
            .iter()
            .take(5)
            .enumerate()
            .map(|(i, pt)| {
                let step_delta = history
                    .get(i + 1)
                    .map(|prev| format_delta(pt.health_score - prev.health_score))
                    .unwrap_or_default();
                let ts = format_discord_timestamp(&pt.recorded_at);
                let msgs = if pt.message_count_14d >= 100 {
                    "100+".to_string()
                } else {
                    pt.message_count_14d.to_string()
                };
                format!(
                    "• {ts} — **{}/100**{step_delta} ({msgs} msgs · {} mod)",
                    pt.health_score, pt.moderation_actions_14d
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let last_msg = report
        .last_message_at
        .as_deref()
        .map(format_discord_timestamp)
        .unwrap_or_else(|| "None".to_string());
    let delta_str = delta.map(format_delta).unwrap_or_default();

    let embed = CreateEmbed::new()
        .title(format!("📊 SAM Breakdown — #{}", report.channel_name))
        .description(format!(
            "Channel: <#{}> · Last message: {last_msg}",
            report.channel_id
        ))
        .color(score_color(report.health_score))
        .field(
            "Health Score",
            format!("**{}/100**{delta_str}", report.health_score),
            true,
        )
        .field("Category", report.category_name, true)
        .field(
            "14-Day Activity",
            format!("{msg_label} msgs · {} mod", report.moderation_actions_14d),
            true,
        )
        .field("Rubric Checklist", rubric, false)
        .field("Recent Snapshots", recent_trend, false)
        .footer(CreateEmbedFooter::new(
            "Use /sam-history channel:#name for a longer trajectory",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// View historical SAM appraisal trends server-wide or for one specific channel (Staff only).
#[poise::command(slash_command, guild_only, rename = "sam-history")]
pub async fn sam_history(
    ctx: BotContext<'_>,
    #[description = "Optional channel to inspect instead of server-wide runs"] channel: Option<
        GuildChannel,
    >,
    #[description = "Number of recent snapshots to display (default 10, max 20)"]
    #[min = 1]
    #[max = 20]
    limit: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You need a Moderator role or Administrator permissions to view SAM history.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Some(ref ch) = channel
        && ch.base.guild_id != guild_id
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Please select a channel from this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let shown_limit = limit.unwrap_or(10).clamp(1, 20);

    if let Some(ch) = channel {
        let points = db::sam::list_channel_history(
            &ctx.data().pool,
            guild_id.get(),
            ch.id.get(),
            shown_limit + 1,
        )
        .await?;
        if points.is_empty() {
            ctx.say(format!(
                "No SAM history snapshots recorded yet for <#{}>.",
                ch.id.get()
            ))
            .await?;
            return Ok(());
        }

        let visible: Vec<_> = points.iter().take(shown_limit as usize).collect();
        let latest = visible[0].health_score;
        let oldest = visible[visible.len() - 1].health_score;
        let net_delta = latest - oldest;

        let lines = visible
            .iter()
            .enumerate()
            .map(|(i, pt)| {
                let delta_str = points
                    .get(i + 1)
                    .map(|prev| format_delta(pt.health_score - prev.health_score))
                    .unwrap_or_default();
                let ts = format_discord_timestamp(&pt.recorded_at);
                let msgs = if pt.message_count_14d >= 100 {
                    "100+".to_string()
                } else {
                    pt.message_count_14d.to_string()
                };
                let quiet = if pt.is_underutilized { " · quiet" } else { "" };
                format!(
                    "• Run #{} ({ts}) — **{}/100**{delta_str} · {msgs} msgs · {} mod{quiet}",
                    pt.run_id, pt.health_score, pt.moderation_actions_14d
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let embed = CreateEmbed::new()
            .title(format!("📈 SAM History — #{}", ch.base.name))
            .color(score_color(latest))
            .field("Latest Score", format!("**{latest}/100**"), true)
            .field("Net Change", format!("{:+}", net_delta), true)
            .field("Snapshots Shown", visible.len().to_string(), true)
            .description(truncate_chars(&lines, 3900))
            .footer(CreateEmbedFooter::new(
                "Retention: 180 days · Run /sam-channel for full rubric checklist",
            ));

        ctx.send(
            poise::CreateReply::default()
                .embed(embed)
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    let runs =
        db::sam::list_appraisal_runs(&ctx.data().pool, guild_id.get(), shown_limit + 1).await?;
    if runs.is_empty() {
        ctx.say("No SAM appraisal runs recorded yet. Run `/sam-update` to capture a snapshot.")
            .await?;
        return Ok(());
    }

    let visible: Vec<_> = runs.iter().take(shown_limit as usize).collect();
    let lines = visible
        .iter()
        .enumerate()
        .map(|(i, run)| {
            let delta_str = runs
                .get(i + 1)
                .map(|prev| format_delta_f64(run.avg_score - prev.avg_score))
                .unwrap_or_default();
            let ts = format_discord_timestamp(&run.created_at);
            format!(
                "• **Run #{}** ({ts}) — avg **{:.1}/100**{delta_str} · {} ch · {} quiet · `{}`",
                run.id,
                run.avg_score,
                run.channel_count,
                run.underutilized_count,
                truncate_chars(&run.triggered_by, 32)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let embed = CreateEmbed::new()
        .title("📈 SAM Server-Wide Appraisal History")
        .description(truncate_chars(&lines, 3900))
        .color(Color::TEAL)
        .footer(CreateEmbedFooter::new(
            "Retention: 180 days · Pass channel:#name to view a single channel's trend",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
