use std::collections::{BTreeMap, HashMap};

use chrono::Duration as ChronoDuration;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateComponent, GuildChannel, GuildId,
    Http, Permissions,
};
use tracing::{info, warn};

use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::sam::SamChannelReport;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::is_admin_or_owner;

const JOB_WEEKLY_SAM_DIGEST: &str = "weekly_sam_digest";
/// 7 days (168h) minus 6h slack so daily SAM runs triggered slightly earlier never cause 8-day drift.
pub const WEEKLY_SAM_DIGEST_INTERVAL_HOURS: i64 = 162;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum SamDigestCadence {
    #[name = "Off (No Auto-Digest)"]
    Off,
    #[name = "Daily (After Every Scheduled Check)"]
    Daily,
    #[name = "Weekly (Once Every 7 Days)"]
    Weekly,
    #[name = "Alerts Only (Score < 50 or Drop >= 15 pts)"]
    AlertsOnly,
}

impl SamDigestCadence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::AlertsOnly => "alerts_only",
        }
    }

    pub fn label_from_str(raw: &str) -> &'static str {
        match raw {
            "daily" => "Daily",
            "weekly" => "Weekly",
            "alerts_only" => "Alerts Only (score < 50 or 7d drop >= 15)",
            _ => "Off",
        }
    }
}

/// Group SAM channel reports by category, returning formatted summary lines sorted by lowest
/// category average score first.
pub(super) fn format_category_summary(reports: &[SamChannelReport]) -> String {
    if reports.is_empty() {
        return "No channels checked yet.".to_string();
    }
    let mut grouped: BTreeMap<&str, (i64, usize, usize, usize)> = BTreeMap::new();
    for r in reports {
        let entry = grouped.entry(&r.category_name).or_insert((0, 0, 0, 0));
        entry.0 += r.health_score;
        entry.1 += 1;
        if r.is_underutilized {
            entry.2 += 1;
        }
        if !r.has_topic {
            entry.3 += 1;
        }
    }
    let mut rows: Vec<(&str, f64, usize, usize, usize)> = grouped
        .into_iter()
        .map(|(cat, (sum, cnt, quiet, no_topic))| {
            (cat, sum as f64 / cnt as f64, cnt, quiet, no_topic)
        })
        .collect();
    rows.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(b.0))
    });

    let lines = rows
        .into_iter()
        .map(|(cat, avg, cnt, quiet, no_topic)| {
            let ch_word = if cnt == 1 { "channel" } else { "channels" };
            let badge = if avg >= 80.0 {
                "🟢"
            } else if avg >= 50.0 {
                "🟡"
            } else {
                "🔴"
            };
            let mut notes = Vec::new();
            if quiet > 0 {
                notes.push(format!("{quiet} quiet"));
            }
            if no_topic > 0 {
                notes.push(format!("{no_topic} missing topic"));
            }
            let tail = if notes.is_empty() {
                "all healthy".to_string()
            } else {
                notes.join(" · ")
            };
            format!("{badge} **{cat}** ({cnt} {ch_word}): avg **{avg:.1}/100** · {tail}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    safe_v2_text(&lines, 2_800)
}

/// Build the Components V2 SAM Digest card posted to the configured staff report channel.
pub(super) async fn build_sam_digest_card<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    reports: &[SamChannelReport],
    cadence_label: &str,
) -> (Vec<CreateComponent<'a>>, bool) {
    let baseline_7d = db::sam::baseline_channel_scores_days_ago(pool, guild_id.get(), 7)
        .await
        .unwrap_or_default();
    render_sam_digest_card(reports, &baseline_7d, cadence_label)
}

/// Pure Components V2 renderer for the SAM Channel Health Digest card.
pub fn render_sam_digest_card<'a>(
    reports: &[SamChannelReport],
    baseline_7d: &HashMap<u64, i64>,
    cadence_label: &str,
) -> (Vec<CreateComponent<'a>>, bool) {
    let total = reports.len();
    let avg = if total > 0 {
        reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / total as f64
    } else {
        0.0
    };
    let quiet_count = reports.iter().filter(|r| r.is_underutilized).count();
    let missing_topics = reports.iter().filter(|r| !r.has_topic).count();

    let mut drops: Vec<(&SamChannelReport, i64)> = reports
        .iter()
        .filter_map(|r| {
            let cid = from_db_id(r.channel_id)?.get();
            let base = baseline_7d.get(&cid).copied()?;
            let delta = r.health_score - base;
            (delta <= -15).then_some((r, delta))
        })
        .collect();
    drops.sort_by_key(|(_, d)| *d);

    let mut lowest: Vec<&SamChannelReport> = reports.iter().collect();
    lowest.sort_by_key(|r| (r.health_score, r.message_count_14d));
    let has_alert = !drops.is_empty() || reports.iter().any(|r| r.health_score < 50);

    let lowest_lines = lowest
        .iter()
        .take(5)
        .map(|r| {
            let base_str = from_db_id(r.channel_id)
                .and_then(|cid| baseline_7d.get(&cid.get()).copied())
                .map(|b| r.health_score - b)
                .filter(|&d| d != 0)
                .map(|d| format!(" · 7d `{d:+}`"))
                .unwrap_or_default();
            format!(
                "• <#{}>: **{}/100**{base_str} ({} msgs/14d)",
                r.channel_id,
                r.health_score,
                super::format_msg_count(r.message_count_14d)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let ch_word = if total == 1 { "channel" } else { "channels" };
    let status_badge = if has_alert {
        "⚠️ Attention Needed"
    } else {
        "✅ All Steady"
    };
    let mut children = vec![
        text(format!(
            "## 📊 SAM Channel Health Digest\n{status_badge} · **{total}** {ch_word} checked · Avg **{avg:.1}/100** · **{quiet_count}** quiet · **{missing_topics}** missing topic"
        )),
        divider(),
    ];

    if !drops.is_empty() {
        let drop_lines = drops
            .iter()
            .take(5)
            .map(|(r, delta)| {
                format!(
                    "• 🔻 <#{}>: **{}/100** (`{delta:+}` vs 7d ago)",
                    r.channel_id, r.health_score
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        children.push(text(format!(
            "**Biggest 7-Day Drops**\n{}",
            safe_v2_text(&drop_lines, 900)
        )));
    }

    if !lowest_lines.is_empty() {
        children.push(text(format!(
            "**Channels Needing Attention (Lowest 5)**\n{}",
            safe_v2_text(&lowest_lines, 1_100)
        )));
    }

    children.push(divider());
    children.push(text(format!(
        "-# Schedule: {cadence_label} · Run `/sam-report` to filter, inspect, or exclude channels."
    )));

    let color = if has_alert {
        Color::ORANGE
    } else {
        Color::TEAL
    };
    (vec![container(color, children)], has_alert)
}

/// Called automatically after scheduled SAM appraisals to post the configured digest if due.
/// In Rehearsal Mode, skips Discord posting and leaves `JOB_WEEKLY_SAM_DIGEST` untouched while
/// recording a concise shadow event when a digest would have been sent.
pub async fn maybe_post_scheduled_sam_digest(
    http: &Http,
    state: &AppState,
    guild_id: GuildId,
    reports: &[SamChannelReport],
) {
    if reports.is_empty() {
        return;
    }
    let settings = match db::settings::get_guild_settings(&state.pool, guild_id.get()).await {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(err) => {
            warn!(
                guild_id = guild_id.get(),
                error = %err,
                "Failed to load guild settings for scheduled SAM digest; skipping"
            );
            return;
        }
    };
    let cadence = settings.sam_digest_cadence_str();
    if cadence == "off" {
        return;
    }
    let Some(ch_id) = settings
        .sam_report_channel_id
        .and_then(from_db_id)
        .map(|nz| ChannelId::new(nz.get()))
    else {
        return;
    };
    let cache = state.discord_handle().await.map(|h| h.cache);

    if settings.rehearsal_mode {
        if let Some(ref c) = cache
            && !crate::bot::channel_belongs_to_guild(c, guild_id.get(), ch_id.get())
        {
            return;
        }
        if cadence == "weekly"
            && !db::jobs::is_due(
                &state.pool,
                guild_id.get(),
                JOB_WEEKLY_SAM_DIGEST,
                ChronoDuration::hours(WEEKLY_SAM_DIGEST_INTERVAL_HOURS),
            )
            .await
            .unwrap_or(false)
        {
            return;
        }
        let cadence_label = SamDigestCadence::label_from_str(cadence);
        let (_card, has_alert) =
            build_sam_digest_card(&state.pool, guild_id, reports, cadence_label).await;
        if cadence == "alerts_only" && !has_alert {
            return;
        }
        let channel_label = cache
            .as_deref()
            .and_then(|c| {
                c.guild(guild_id).and_then(|g| {
                    g.viewable_channels
                        .get(&ch_id)
                        .map(|ch| format!("#{}", ch.base.name))
                })
            })
            .unwrap_or_else(|| format!("#{}", ch_id.get()));
        let total = reports.len();
        let ch_word = if total == 1 { "channel" } else { "channels" };
        let severity = if has_alert {
            crate::bot::rehearsal::SEVERITY_WARNING
        } else {
            crate::bot::rehearsal::SEVERITY_INFO
        };
        let payload = crate::bot::rehearsal::ShadowEventPayload::new(
            guild_id.get(),
            "sam_digest",
            severity,
            format!(
                "Would post {cadence_label} SAM Health Digest ({total} {ch_word}) to {channel_label}"
            ),
        )
        .channel(Some(ch_id.get()))
        .planned_actions(vec![format!(
            "Post SAM Health Digest card to {channel_label} (cadence: {cadence})"
        )])
        .blocked_reason(
            "Rehearsal Mode active: zero Discord messages posted; weekly digest schedule not burned.",
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            std::time::Duration::from_secs(crate::bot::rehearsal::DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        info!(
            guild_id = guild_id.get(),
            channel_id = ch_id.get(),
            cadence,
            channels = total,
            "Rehearsal Mode: suppressed automated SAM health digest"
        );
        return;
    }

    if !crate::bot::verify_channel_belongs_to_guild(
        http,
        cache.as_deref(),
        guild_id.get(),
        ch_id.get(),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            channel_id = ch_id.get(),
            "Skipping automated SAM digest: configured report channel does not belong to guild"
        );
        return;
    }

    if cadence == "weekly"
        && !db::jobs::is_due(
            &state.pool,
            guild_id.get(),
            JOB_WEEKLY_SAM_DIGEST,
            ChronoDuration::hours(WEEKLY_SAM_DIGEST_INTERVAL_HOURS),
        )
        .await
        .unwrap_or(false)
    {
        return;
    }

    let cadence_label = SamDigestCadence::label_from_str(cadence);
    let (card, has_alert) =
        build_sam_digest_card(&state.pool, guild_id, reports, cadence_label).await;
    if cadence == "alerts_only" && !has_alert {
        return;
    }

    match ch_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
    {
        Ok(_) => {
            if cadence == "weekly" {
                let _ =
                    db::jobs::record_run(&state.pool, guild_id.get(), JOB_WEEKLY_SAM_DIGEST).await;
            }
            info!(
                channel_id = ch_id.get(),
                cadence, "Posted automated SAM health digest"
            );
        }
        Err(err) => {
            warn!(
                channel_id = ch_id.get(),
                error = %err,
                "Failed to post automated SAM digest to configured channel"
            );
        }
    }
}

/// Configure or preview automated SAM channel health digests (Admin or Owner).
#[poise::command(
    slash_command,
    guild_only,
    rename = "sam-digest",
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn sam_digest(
    ctx: BotContext<'_>,
    #[description = "Staff channel where digests should be posted"]
    #[channel_types("Text", "News")]
    channel: Option<GuildChannel>,
    #[description = "How often to post automated digests"] cadence: Option<SamDigestCadence>,
    #[description = "Post a digest right now to test it (default: false)"] send_now: Option<bool>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server admins or the bot owner can configure SAM digests.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Some(ref ch) = channel
        && (ch.base.guild_id != guild_id
            || !matches!(ch.base.kind, ChannelType::Text | ChannelType::News))
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick a text or announcement channel in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let pool = &ctx.data().pool;
    let existing = db::settings::get_guild_settings(pool, guild_id.get())
        .await?
        .unwrap_or_default();

    let mut target_ch = existing
        .sam_report_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());
    let mut target_cadence = existing.sam_digest_cadence_str().to_string();

    if channel.is_some() || cadence.is_some() {
        if let Some(ref ch) = channel {
            target_ch = Some(ch.id.get());
        }
        if let Some(cad) = cadence {
            target_cadence = cad.as_str().to_string();
        }
        if target_cadence != "off" && target_ch.is_none() {
            ctx.say("Pick a `channel` too so I know where to post the SAM digest.")
                .await?;
            return Ok(());
        }
        db::settings::update_sam_digest_settings(pool, guild_id.get(), target_ch, &target_cadence)
            .await?;
        ctx.data().invalidate_guild_config(guild_id.get());
        let _ = db::moderation::record_action(
            pool,
            guild_id.get(),
            "config_updated",
            None,
            target_ch,
            ctx.author().id.get(),
            &format!("Updated SAM digest schedule to {target_cadence}"),
        )
        .await;
        let _ = db::admin_audit::record(
            pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Config,
                "config.sam_digest_updated",
                format!("Updated SAM digest schedule to {target_cadence}"),
            )
            .target(
                AuditTargetType::Settings,
                "sam_digest",
                "SAM Digest Settings",
            )
            .details(serde_json::json!({
                "cadence": target_cadence,
                "channel_id": target_ch.map(|c| c.to_string()),
            })),
        )
        .await;
    }

    if send_now.unwrap_or(false) {
        let Some(cid) = target_ch else {
            ctx.say("Set a digest `channel` first before sending a test digest.")
                .await?;
            return Ok(());
        };
        if !crate::bot::verify_channel_belongs_to_guild(
            ctx.http(),
            Some(ctx.cache()),
            guild_id.get(),
            cid,
        )
        .await
        {
            warn!(
                guild_id = guild_id.get(),
                channel_id = cid,
                "Refusing to post test SAM digest to channel outside guild"
            );
            ctx.say(
                "The configured SAM digest channel does not belong to this server. Please pick a text channel in this server.",
            )
            .await?;
            return Ok(());
        }
        let reports = db::sam::list_reports(pool, guild_id.get()).await?;
        if reports.is_empty() {
            ctx.say("No SAM reports exist yet. Run `/sam-update` first, then send a digest.")
                .await?;
            return Ok(());
        }
        let label = SamDigestCadence::label_from_str(&target_cadence);
        let (card, _) = build_sam_digest_card(pool, guild_id, &reports, label).await;
        if let Err(err) = ChannelId::new(cid)
            .widen()
            .send_message(
                ctx.http(),
                v2_channel_message(card, CreateAllowedMentions::new()),
            )
            .await
        {
            warn!(channel_id = cid, error = %err, "Failed to post test SAM digest");
            ctx.say(format!(
                "Couldn't post to <#{cid}>. Make sure I have View Channel and Send Messages there."
            ))
            .await?;
            return Ok(());
        }
        ctx.say(format!(
            "✅ Posted a live SAM health digest in <#{cid}> (schedule: **{}**).",
            SamDigestCadence::label_from_str(&target_cadence)
        ))
        .await?;
        return Ok(());
    }

    let ch_display = target_ch
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "Not set".to_string());
    let perm_warning = target_ch.and_then(|cid| {
        let bot_id = ctx.framework().bot_id();
        ctx.cache().guild(guild_id).and_then(|g| {
            let bot_member = g.members.get(&bot_id)?;
            let ch = g.viewable_channels.get(&ChannelId::new(cid))?;
            let perms = g.user_permissions_in(ch, bot_member);
            let can_post = perms.administrator()
                || perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES);
            (!can_post).then(|| {
                format!(
                    "⚠️ **Permission warning:** I appear to be missing **View Channel** or **Send Messages** in <#{cid}>, so automated digests will fail until you grant those permissions."
                )
            })
        })
    });
    let mut children = vec![
        text("## 📊 Automated SAM Digest Settings"),
        divider(),
        text(format!(
            "**Channel:** {ch_display}\n**Schedule:** {}",
            SamDigestCadence::label_from_str(&target_cadence)
        )),
    ];
    if let Some(warning) = perm_warning {
        children.push(divider());
        children.push(text(warning));
    }
    children.push(text(
        "-# Pass `channel`, `cadence`, or `send_now:true` to update or test right away.",
    ));
    let card = vec![container(Color::TEAL, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_digest_interval_uses_162h_slack_to_prevent_8_day_drift() {
        assert_eq!(WEEKLY_SAM_DIGEST_INTERVAL_HOURS, 162);
    }
}
