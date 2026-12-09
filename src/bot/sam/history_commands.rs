use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, CreateContainerComponent, GuildChannel, GuildId,
};

use crate::bot::moderation::{is_staff_moderator, member_is_staff_moderator, resolve_live_member};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, revoked_access_card,
    safe_v2_text, send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

use super::{format_delta, format_delta_f64, format_msg_count, score_color, score_status_badge};

const SAM_VIEW_IDLE_SECS: u64 = 120;

async fn require_sam_staff_and_channel(
    ctx: BotContext<'_>,
    channel: Option<&GuildChannel>,
    denied_msg: &str,
) -> Result<Option<GuildId>, BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(denied_msg)
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(None);
    };
    if channel.is_some_and(|ch| ch.base.guild_id != guild_id) {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick a channel in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    Ok(Some(guild_id))
}

/// Build the Components V2 body children and accent color for a single channel's SAM breakdown
/// (reused by `/sam-channel` and `/sam-report`'s inline channel drill-down).
pub(super) async fn build_sam_channel_sections<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    channel_id: u64,
) -> Result<Option<(Color, Vec<CreateContainerComponent<'a>>, String)>, BotError> {
    let Some(report) = db::sam::get_report_by_channel(pool, guild_id.get(), channel_id).await?
    else {
        return Ok(None);
    };

    let history = db::sam::list_channel_history(pool, guild_id.get(), channel_id, 6)
        .await
        .unwrap_or_default();
    let baseline_7d = db::sam::baseline_channel_scores_days_ago(pool, guild_id.get(), 7)
        .await
        .unwrap_or_default();
    let delta = (history.len() >= 2).then(|| report.health_score - history[1].health_score);
    let delta_7d = baseline_7d
        .get(&channel_id)
        .copied()
        .map(|b| report.health_score - b);
    let msg_label = format_msg_count(report.message_count_14d);

    let rubric = [
        (
            report.has_topic,
            "✅ Channel Topic",
            "❌ Missing Channel Topic `(-10)` *(Tip: add a short topic in Channel Settings)*",
        ),
        (
            report.has_pinned_messages,
            "✅ Pinned Messages",
            "❌ No Pinned Messages `(-5)` *(Tip: pin a welcome or rules note)*",
        ),
        (
            report.naming_convention_ok,
            "✅ Naming Convention",
            "❌ Naming Convention `(-5)` *(Tip: use lowercase letters, digits, and hyphens)*",
        ),
        (
            report.permissions_ok,
            "✅ Permissions Check",
            "❌ Announcement Channel Unlocked `(-20)` *(Tip: deny Send Messages for @everyone and Member)*",
        ),
        (
            !report.is_underutilized,
            "✅ Active (`>= 10` human msgs in 14d)",
            "⚠️ Quiet (`< 10` human msgs in 14d, `-15`) *(Tip: host a prompt, archive, or exclude it)*",
        ),
    ]
    .into_iter()
    .map(|(ok, pass, fail)| if ok { pass } else { fail })
    .collect::<Vec<_>>()
    .join("\n");

    let recent_trend = if history.is_empty() {
        "No past checks yet.".to_string()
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
                let msgs = format_msg_count(pt.message_count_14d);
                format!(
                    "• {ts}: **{}/100**{step_delta} ({msgs} msgs)",
                    pt.health_score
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
    let base7_str = delta_7d
        .map(|d| format!(" · **7d:** `{d:+}`"))
        .unwrap_or_default();

    let status_badge = score_status_badge(report.health_score);
    let children = vec![
        text(format!(
            "## 📊 SAM Breakdown: #{}\n<#{}> · Category: **{}** · Last message: {last_msg}",
            report.channel_name, report.channel_id, report.category_name
        )),
        text(format!(
            "**Score:** **{}/100** ({status_badge}){delta_str}{base7_str} · **14-Day Activity:** {msg_label} msgs",
            report.health_score
        )),
        divider(),
        text(format!("**Checklist**\n{rubric}")),
        divider(),
        text(format!(
            "**Recent Checks**\n{}",
            safe_v2_text(&recent_trend, 1_200)
        )),
    ];

    Ok(Some((
        score_color(report.health_score),
        children,
        report.channel_name,
    )))
}

async fn build_channel_history_sections<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    channel_id: u64,
    channel_name: &str,
    shown_limit: i64,
) -> Result<Option<(Color, Vec<CreateContainerComponent<'a>>)>, BotError> {
    let points =
        db::sam::list_channel_history(pool, guild_id.get(), channel_id, shown_limit + 1).await?;
    if points.is_empty() {
        return Ok(None);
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
            let msgs = format_msg_count(pt.message_count_14d);
            let quiet = if pt.is_underutilized { " · quiet" } else { "" };
            format!(
                "• Run #{} ({ts}): **{}/100**{delta_str} · {msgs} msgs{quiet}",
                pt.run_id, pt.health_score
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let status_badge = score_status_badge(latest);
    let children = vec![
        text(format!(
            "## 📈 SAM History: #{channel_name}\n**Latest:** **{latest}/100** ({status_badge}) · **Net Change:** `{net_delta:+}` · **Checks:** {}",
            visible.len()
        )),
        divider(),
        text(safe_v2_text(&lines, 3_200)),
    ];
    Ok(Some((score_color(latest), children)))
}

async fn render_channel_toggle_card<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    channel_id: u64,
    fallback_name: &str,
    show_history: bool,
    history_limit: i64,
    toggle_id: Option<&str>,
) -> Result<Option<Vec<CreateComponent<'a>>>, BotError> {
    let (color, mut children) = if show_history {
        let Some(parts) = build_channel_history_sections(
            pool,
            guild_id,
            channel_id,
            fallback_name,
            history_limit,
        )
        .await?
        else {
            return Ok(None);
        };
        parts
    } else {
        let Some((c, ch, _)) = build_sam_channel_sections(pool, guild_id, channel_id).await? else {
            return Ok(None);
        };
        (c, ch)
    };
    if let Some(tid) = toggle_id {
        let (label, emoji, foot) = if show_history {
            (
                "View Checklist",
                "📋",
                "-# Kept for 180 days · Controls expire after 2m.",
            )
        } else {
            ("Longer History", "📈", "-# Controls expire after 2m.")
        };
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new(tid.to_string())
                .label(label)
                .emoji(unicode_emoji(emoji))
                .style(ButtonStyle::Secondary),
        ]));
        children.push(text(foot));
    } else {
        let foot = if show_history {
            "-# Kept for 180 days · Run `/sam-channel` for the full checklist."
        } else {
            "-# Run `/sam-history channel:#name` to see a longer trend."
        };
        children.push(text(foot));
    }
    Ok(Some(vec![container(color, children)]))
}

async fn run_channel_toggle_loop(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    channel_id: u64,
    channel_name: String,
    mut show_history: bool,
    history_limit: i64,
    toggle_id: String,
) {
    let caller_id = ctx.author().id;
    let state = ctx.data();
    let t_f = toggle_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == t_f)
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut revoked = false;
    let http = ctx.serenity_context().http.clone();
    let notice = |comp, msg: &'static str| spawn_ephemeral_click_notice(http.clone(), comp, msg);
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(SAM_VIEW_IDLE_SECS);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            notice(
                comp,
                "Only the moderator who opened this view can use its buttons.",
            );
            continue;
        }
        let gcfg = state.guild_config(guild_id.get()).await;
        let still_mod = comp.guild_id == Some(guild_id)
            && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                .await
                .is_some_and(|m| {
                    member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &gcfg)
                });
        if !still_mod {
            notice(
                comp,
                "Your moderator permissions changed, so this view was closed.",
            );
            revoked = true;
            break;
        }

        let next_mode = !show_history;
        match render_channel_toggle_card(
            &state.pool,
            guild_id,
            channel_id,
            &channel_name,
            next_mode,
            history_limit,
            Some(&toggle_id),
        )
        .await
        {
            Ok(Some(updated)) => {
                show_history = next_mode;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            Ok(None) => notice(
                comp,
                if next_mode {
                    "No check history saved for that channel yet."
                } else {
                    "No active SAM checklist for this channel (it may be excluded or hasn't been checked yet)."
                },
            ),
            Err(_) => notice(
                comp,
                "Couldn't load that view right now. Try again in a moment.",
            ),
        }
    }

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_mod_on_exit = !revoked
        && (state.config.bot_owner_ids.contains(&caller_id.get())
            || resolve_live_member(ctx, guild_id, caller_id, None)
                .await
                .is_some_and(|m| {
                    member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &exit_gcfg)
                }));

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok(Some(final_card)) = render_channel_toggle_card(
        &state.pool,
        guild_id,
        channel_id,
        &channel_name,
        show_history,
        history_limit,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
}

/// See one channel's full SAM checklist and recent score trend.
#[poise::command(slash_command, guild_only, rename = "sam-channel")]
pub async fn sam_channel(
    ctx: BotContext<'_>,
    #[description = "Channel to check (defaults to here)"] channel: Option<GuildChannel>,
) -> Result<(), BotError> {
    let Some(guild_id) = require_sam_staff_and_channel(
        ctx,
        channel.as_ref(),
        "Only moderators or admins can view SAM channel reports.",
    )
    .await?
    else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let (target_id, parent_id, fallback_name) = match &channel {
        Some(c) => (c.id.widen(), c.parent_id, c.base.name.to_string()),
        None => {
            let cur = ctx.channel_id();
            let cached = ctx.cache().guild(guild_id).and_then(|g| {
                if let Some(ch) = g.viewable_channels.iter().find(|c| c.id.get() == cur.get()) {
                    Some((cur, ch.parent_id, ch.base.name.to_string()))
                } else {
                    let pid = g
                        .threads
                        .iter()
                        .find(|t| t.id.get() == cur.get())?
                        .parent_id;
                    let p = g.viewable_channels.get(&pid);
                    let name = p
                        .map(|c| c.base.name.to_string())
                        .unwrap_or_else(|| pid.get().to_string());
                    Some((pid.widen(), p.and_then(|c| c.parent_id), name))
                }
            });
            match cached {
                Some(v) => v,
                None => match ctx.http().get_channel(cur).await.ok() {
                    Some(serenity::Channel::GuildViewable(ch)) if ch.base.guild_id == guild_id => {
                        (cur, ch.parent_id, ch.base.name.to_string())
                    }
                    Some(serenity::Channel::GuildThread(th)) if th.base.guild_id == guild_id => {
                        let pid = th.parent_id;
                        ctx.cache()
                            .guild(guild_id)
                            .and_then(|g| {
                                g.viewable_channels
                                    .get(&pid)
                                    .map(|c| (pid.widen(), c.parent_id, c.base.name.to_string()))
                            })
                            .unwrap_or_else(|| (pid.widen(), None, pid.get().to_string()))
                    }
                    _ => (cur, None, cur.get().to_string()),
                },
            }
        }
    };

    let toggle_id = format!("sam_ch_toggle_{}", ctx.id());
    let Some(card) = render_channel_toggle_card(
        &ctx.data().pool,
        guild_id,
        target_id.get(),
        &fallback_name,
        false,
        12,
        Some(&toggle_id),
    )
    .await?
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
                "<#{}> is on the SAM skip list right now. Run `/sam-exclude remove` to include it again.",
                target_id.get()
            )
        } else {
            format!(
                "No SAM report for <#{}> yet. Make sure it's a text or announcement channel I can read, then run `/sam-update`.",
                target_id.get()
            )
        };
        ctx.say(msg).await?;
        return Ok(());
    };

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    run_channel_toggle_loop(
        ctx,
        guild_id,
        target_id.get(),
        fallback_name,
        false,
        12,
        toggle_id,
    )
    .await;
    Ok(())
}

/// See past SAM scores server-wide or for one specific channel.
#[poise::command(slash_command, guild_only, rename = "sam-history")]
pub async fn sam_history(
    ctx: BotContext<'_>,
    #[description = "Pick a channel to focus on (optional)"] channel: Option<GuildChannel>,
    #[description = "How many past checks to show (default 10, max 20)"]
    #[min = 1]
    #[max = 20]
    limit: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = require_sam_staff_and_channel(
        ctx,
        channel.as_ref(),
        "Only moderators or admins can view SAM history.",
    )
    .await?
    else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;
    let shown_limit = limit.unwrap_or(10).clamp(1, 20);

    if let Some(ch) = channel {
        let (cid, ch_name) = (ch.id.get(), ch.base.name.to_string());
        let toggle_id = format!("sam_hist_toggle_{}", ctx.id());
        let Some(card) = render_channel_toggle_card(
            &ctx.data().pool,
            guild_id,
            cid,
            &ch_name,
            true,
            shown_limit,
            Some(&toggle_id),
        )
        .await?
        else {
            ctx.say(format!("No SAM history saved for <#{cid}> yet."))
                .await?;
            return Ok(());
        };
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        run_channel_toggle_loop(ctx, guild_id, cid, ch_name, true, shown_limit, toggle_id).await;
        return Ok(());
    }

    let runs =
        db::sam::list_appraisal_runs(&ctx.data().pool, guild_id.get(), shown_limit + 1).await?;
    if runs.is_empty() {
        ctx.say("No SAM checks saved yet. Run `/sam-update` to record the first one.")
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
                "• **Run #{}** ({ts}): avg **{:.1}/100**{delta_str} · {} ch · {} quiet · `{}`",
                run.id,
                run.avg_score,
                run.channel_count,
                run.underutilized_count,
                truncate_chars(&run.triggered_by, 32)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let count_line = if visible.len() == 1 {
        "Showing the latest check.".to_string()
    } else {
        format!("Showing the last **{}** checks.", visible.len())
    };
    let card = vec![container(
        Color::TEAL,
        vec![
            text(format!("## 📈 SAM Server History\n{count_line}")),
            divider(),
            text(safe_v2_text(&lines, 3_400)),
            text("-# Kept for 180 days · Add `channel:#name` to look at one channel."),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}
