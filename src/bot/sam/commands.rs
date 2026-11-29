use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, GuildId, Member,
};
use tracing::{error, warn};

use crate::bot::moderation::{
    cached_user_is_staff_moderator, is_staff_moderator, member_is_staff_moderator,
    resolve_live_member,
};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, pagination_row,
    revoked_access_card, safe_v2_text, select_row, send_v2_deferred, spawn_ephemeral_click_notice,
    text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::appraisal::{SamError, run_sam_appraisal};
use super::format_delta;
use super::history_commands::build_sam_channel_sections;

const SAM_REPORT_PER_PAGE: usize = 10;
const SAM_REPORT_IDLE_SECS: u64 = 120;

pub(super) fn member_is_admin_or_owner(
    cache: &serenity::Cache,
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

fn format_sam_run_result(
    res: Result<super::appraisal::SamAppraisalOutcome, SamError>,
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

    ctx.defer_ephemeral().await?;
    let triggered_by = format!("discord:{}", ctx.author().name);
    let res = run_sam_appraisal(ctx.http(), ctx.cache(), &ctx.data(), &triggered_by).await;
    ctx.say(format_sam_run_result(res, false)).await?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SamReportView {
    Lowest,
    Quiet,
    MissingTopic,
    All,
}

impl SamReportView {
    fn key(self) -> &'static str {
        match self {
            Self::Lowest => "lowest",
            Self::Quiet => "quiet",
            Self::MissingTopic => "no_topic",
            Self::All => "all",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "quiet" => Self::Quiet,
            "no_topic" => Self::MissingTopic,
            "all" => Self::All,
            _ => Self::Lowest,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Lowest => "Lowest-Scoring Channels",
            Self::Quiet => "Quiet Channels (<10 msgs)",
            Self::MissingTopic => "Channels Missing a Topic",
            Self::All => "All Checked Channels",
        }
    }
}

#[derive(Clone, Copy)]
struct SamReportControls<'a> {
    filter_id: &'a str,
    inspect_id: &'a str,
    back_id: &'a str,
    refresh_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
    is_admin: bool,
}

async fn render_sam_report_card<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    view: SamReportView,
    page: usize,
    inspect_channel_id: Option<u64>,
    controls: Option<SamReportControls<'_>>,
) -> Result<(Vec<CreateComponent<'a>>, usize, usize), BotError> {
    if let Some(cid) = inspect_channel_id
        && let Some((color, mut children, _)) =
            build_sam_channel_sections(pool, guild_id, cid).await?
    {
        if let Some(ctrl) = controls {
            children.push(divider());
            children.push(button_row(vec![
                CreateButton::new(ctrl.back_id.to_string())
                    .label("◀ Back to Summary")
                    .style(ButtonStyle::Secondary),
            ]));
            children.push(text("-# Controls expire after 2m."));
        }
        return Ok((vec![container(color, children)], page, 1));
    }

    let mut reports = db::sam::list_reports(pool, guild_id.get()).await?;
    let prev_scores = db::sam::previous_channel_scores(pool, guild_id.get())
        .await
        .unwrap_or_default();
    let history_runs = db::sam::count_appraisal_runs(pool, guild_id.get())
        .await
        .unwrap_or(0);

    let total = reports.len();
    let avg = if total > 0 {
        reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / total as f64
    } else {
        0.0
    };
    let underutilized = reports.iter().filter(|r| r.is_underutilized).count();
    let missing_topics = reports.iter().filter(|r| !r.has_topic).count();

    match view {
        SamReportView::Lowest | SamReportView::All => {
            reports.sort_by_key(|r| (r.health_score, r.message_count_14d));
        }
        SamReportView::Quiet => {
            reports.retain(|r| r.is_underutilized);
            reports.sort_by_key(|r| (r.message_count_14d, r.health_score));
        }
        SamReportView::MissingTopic => {
            reports.retain(|r| !r.has_topic);
            reports.sort_by_key(|r| (r.health_score, r.channel_name.to_lowercase()));
        }
    }

    let total_pages = reports.len().div_ceil(SAM_REPORT_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * SAM_REPORT_PER_PAGE;
    let slice: Vec<_> = reports
        .iter()
        .skip(start)
        .take(SAM_REPORT_PER_PAGE)
        .collect();

    let body = if slice.is_empty() {
        "✅ No channels match this filter!".to_string()
    } else {
        let joined = slice
            .iter()
            .map(|r| {
                let mut flags: Vec<String> = Vec::new();
                if !r.has_topic {
                    flags.push("no topic".into());
                }
                if !r.has_pinned_messages {
                    flags.push("no pins".into());
                }
                if !r.naming_convention_ok {
                    flags.push("naming".into());
                }
                if !r.permissions_ok {
                    flags.push("permissions".into());
                }
                if r.is_underutilized {
                    flags.push("quiet".into());
                }
                if r.moderation_actions_14d > 0 {
                    flags.push(format!("{} mod", r.moderation_actions_14d));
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
                    .map(|prev| format_delta(r.health_score - prev))
                    .unwrap_or_default();
                format!(
                    "• <#{}>: **{}/100**{delta_str} ({msg_label} msgs/14d · {issues})",
                    r.channel_id, r.health_score
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 2_800)
    };

    let check_label = if history_runs == 1 {
        "1 saved check".to_string()
    } else {
        format!("{history_runs} saved checks")
    };
    let total_word = if total == 1 { "channel" } else { "channels" };

    let mut children = vec![
        text(format!(
            "## 📊 SAM Channel Health Summary\n**{total}** {total_word} checked · Avg **{avg:.1}/100** · **{underutilized}** quiet · **{missing_topics}** missing topic"
        )),
        divider(),
        text(format!("**{}**\n{body}", view.label())),
    ];

    if let Some(ctrl) = controls {
        let cur_key = view.key();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.filter_id.to_string(),
                CreateSelectMenuKind::String {
                    options: vec![
                        CreateSelectMenuOption::new("📉 Lowest Scoring", "lowest")
                            .default_selection(cur_key == "lowest"),
                        CreateSelectMenuOption::new("🤫 Quiet (<10 msgs)", "quiet")
                            .default_selection(cur_key == "quiet"),
                        CreateSelectMenuOption::new("📝 Missing Topic", "no_topic")
                            .default_selection(cur_key == "no_topic"),
                        CreateSelectMenuOption::new("📋 All Channels", "all")
                            .default_selection(cur_key == "all"),
                    ]
                    .into(),
                },
            )
            .placeholder("Filter channels..."),
        ));

        if !slice.is_empty() {
            let inspect_opts: Vec<CreateSelectMenuOption<'a>> = slice
                .iter()
                .map(|r| {
                    CreateSelectMenuOption::new(
                        truncate_chars(
                            &format!("#{} ({}/100)", r.channel_name, r.health_score),
                            95,
                        ),
                        r.channel_id.to_string(),
                    )
                    .description("See full checklist & recent trend")
                })
                .collect();
            children.push(select_row(
                CreateSelectMenu::new(
                    ctrl.inspect_id.to_string(),
                    CreateSelectMenuKind::String {
                        options: inspect_opts.into(),
                    },
                )
                .placeholder("Inspect a channel's full checklist..."),
            ));
        }

        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page as i64,
                total_pages as i64,
            ));
        }
        if ctrl.is_admin {
            children.push(button_row(vec![
                CreateButton::new(ctrl.refresh_id.to_string())
                    .label("Run SAM Check")
                    .emoji(unicode_emoji("🔄"))
                    .style(ButtonStyle::Primary),
            ]));
        }
        children.push(text(format!(
            "-# {check_label} · Controls expire after 2m."
        )));
    } else {
        children.push(text(format!(
            "-# {check_label} · Run `/sam-report` again to filter or inspect channels."
        )));
    }

    Ok((
        vec![container(Color::TEAL, children)],
        current_page,
        total_pages,
    ))
}

/// See the latest SAM channel health summary and lowest scores.
#[poise::command(slash_command, guild_only, rename = "sam-report")]
pub async fn sam_report(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators or admins can view SAM reports.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let existing = db::sam::list_reports(&ctx.data().pool, guild_id.get()).await?;
    if existing.is_empty() {
        ctx.say("No SAM reports yet. Run `/sam-update` or refresh from the Staff Dashboard.")
            .await?;
        return Ok(());
    }

    let inv_id = ctx.id();
    let filter_id = format!("sam_rep_filter_{inv_id}");
    let inspect_id = format!("sam_rep_inspect_{inv_id}");
    let back_id = format!("sam_rep_back_{inv_id}");
    let refresh_id = format!("sam_rep_refresh_{inv_id}");
    let prev_id = format!("sam_rep_prev_{inv_id}");
    let ind_id = format!("sam_rep_ind_{inv_id}");
    let next_id = format!("sam_rep_next_{inv_id}");

    let mut is_admin = is_admin_or_owner(ctx).await;
    let make_ctrl = |admin: bool| SamReportControls {
        filter_id: &filter_id,
        inspect_id: &inspect_id,
        back_id: &back_id,
        refresh_id: &refresh_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
        is_admin: admin,
    };

    let state = ctx.data();
    let mut view = SamReportView::Lowest;
    let mut current_page = 1usize;
    let mut inspect_cid: Option<u64> = None;

    let (card, p, mut total_pages) = render_sam_report_card(
        &state.pool,
        guild_id,
        view,
        current_page,
        inspect_cid,
        Some(make_ctrl(is_admin)),
    )
    .await?;
    current_page = p;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let ids = [
        filter_id.clone(),
        inspect_id.clone(),
        back_id.clone(),
        refresh_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut revoked = false;
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(SAM_REPORT_IDLE_SECS);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the moderator who opened `/sam-report` can use these controls.",
            );
            continue;
        }
        let live_actor =
            resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
        let Some(actor) = live_actor
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
            .filter(|_| comp.guild_id == Some(guild_id))
        else {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Your moderator permissions changed, so please run `/sam-report` again.",
            );
            revoked = true;
            break;
        };
        is_admin = member_is_admin_or_owner(ctx.cache(), guild_id, &actor, &state);

        let cid = comp.data.custom_id.as_str();
        if cid == refresh_id {
            if !is_admin {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Only server admins or the bot owner can run SAM checks.",
                );
                continue;
            }
            if comp.defer_ephemeral(ctx.http()).await.is_err() {
                continue;
            }
            let triggered_by = format!("discord:{}", actor.user.name);
            let res = run_sam_appraisal(ctx.http(), ctx.cache(), &state, &triggered_by).await;
            let notice = format_sam_run_result(res, true);
            let _ = comp
                .edit_response(
                    ctx.http(),
                    serenity::EditInteractionResponse::new().content(notice),
                )
                .await;
            if let Ok((updated, p, tp)) = render_sam_report_card(
                &state.pool,
                guild_id,
                view,
                current_page,
                inspect_cid,
                Some(make_ctrl(is_admin)),
            )
            .await
            {
                current_page = p;
                total_pages = tp;
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
            continue;
        }

        if cid == filter_id {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
            {
                view = SamReportView::from_key(val);
                current_page = 1;
                inspect_cid = None;
            }
        } else if cid == inspect_id {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
                && let Ok(parsed) = val.parse::<u64>()
            {
                inspect_cid = Some(parsed);
            }
        } else if cid == back_id {
            inspect_cid = None;
        } else if cid == prev_id {
            current_page = current_page.saturating_sub(1).max(1);
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
        }

        match render_sam_report_card(
            &state.pool,
            guild_id,
            view,
            current_page,
            inspect_cid,
            Some(make_ctrl(is_admin)),
        )
        .await
        {
            Ok((updated, p, tp)) => {
                current_page = p;
                total_pages = tp;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            Err(err) => {
                warn!(error = %err, "Failed to refresh /sam-report card");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't refresh the report right now. Try again in a moment.",
                );
            }
        }
    }

    let still_mod_on_exit =
        !revoked && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state);

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _)) =
        render_sam_report_card(&state.pool, guild_id, view, current_page, inspect_cid, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
