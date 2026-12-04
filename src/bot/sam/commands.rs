use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateInteractionResponse,
    CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption, GuildId,
};
use tracing::warn;

use crate::bot::moderation::{is_staff_moderator, member_is_staff_moderator, resolve_live_member};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, pagination_row,
    revoked_access_card, safe_v2_text, select_row, send_text_followup, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::settings::SamExclusionTarget;
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::appraisal::run_sam_appraisal;
use super::digest::format_category_summary;
use super::history_commands::build_sam_channel_sections;
use super::{format_delta, format_sam_run_result, is_admin_or_owner, member_is_admin_or_owner};

const SAM_REPORT_PER_PAGE: usize = 10;
const SAM_REPORT_IDLE_SECS: u64 = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SamReportView {
    Lowest,
    Quiet,
    MissingTopic,
    Categories,
    All,
}

impl SamReportView {
    fn key(self) -> &'static str {
        match self {
            Self::Lowest => "lowest",
            Self::Quiet => "quiet",
            Self::MissingTopic => "no_topic",
            Self::Categories => "categories",
            Self::All => "all",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "quiet" => Self::Quiet,
            "no_topic" => Self::MissingTopic,
            "categories" => Self::Categories,
            "all" => Self::All,
            _ => Self::Lowest,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Lowest => "Lowest-Scoring Channels",
            Self::Quiet => "Quiet Channels (<10 msgs)",
            Self::MissingTopic => "Channels Missing a Topic",
            Self::Categories => "Category Averages",
            Self::All => "All Checked Channels (A–Z)",
        }
    }
}

#[derive(Clone, Copy)]
struct SamReportControls<'a> {
    filter_id: &'a str,
    inspect_id: &'a str,
    back_id: &'a str,
    exclude_id: &'a str,
    refresh_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
    is_admin: bool,
}

async fn render_sam_report_card<'a>(
    pool: &sqlx::PgPool,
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
            let mut btns = vec![
                CreateButton::new(ctrl.back_id.to_string())
                    .label("◀ Back to Summary")
                    .style(ButtonStyle::Secondary),
            ];
            if ctrl.is_admin {
                btns.push(
                    CreateButton::new(ctrl.exclude_id.to_string())
                        .label("Exclude Channel")
                        .emoji(unicode_emoji("🚫"))
                        .style(ButtonStyle::Danger),
                );
            }
            children.push(divider());
            children.push(button_row(btns));
            children.push(text("-# Controls expire after 2m."));
        }
        return Ok((vec![container(color, children)], page, 1));
    }

    let mut reports = db::sam::list_reports(pool, guild_id.get()).await?;
    let prev_scores = db::sam::previous_channel_scores(pool, guild_id.get())
        .await
        .unwrap_or_default();
    let baseline_7d = db::sam::baseline_channel_scores_days_ago(pool, guild_id.get(), 7)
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

    let (body, current_page, total_pages, slice) = if view == SamReportView::Categories {
        (
            format_category_summary(&reports),
            1usize,
            1usize,
            Vec::new(),
        )
    } else {
        match view {
            SamReportView::Lowest | SamReportView::Categories => {
                reports.sort_by_key(|r| (r.health_score, r.message_count_14d));
            }
            SamReportView::All => {
                reports.sort_by(|a, b| {
                    a.channel_name
                        .to_lowercase()
                        .cmp(&b.channel_name.to_lowercase())
                        .then_with(|| a.channel_id.cmp(&b.channel_id))
                });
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
        let tp = reports.len().div_ceil(SAM_REPORT_PER_PAGE).max(1);
        let cp = page.clamp(1, tp);
        let start = (cp - 1) * SAM_REPORT_PER_PAGE;
        let sl: Vec<_> = reports
            .iter()
            .skip(start)
            .take(SAM_REPORT_PER_PAGE)
            .cloned()
            .collect();

        let text_body = if sl.is_empty() {
            "✅ No channels match this filter!".to_string()
        } else {
            let joined = sl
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
                    let d7_str = from_db_id(r.channel_id)
                        .and_then(|cid| baseline_7d.get(&cid.get()).copied())
                        .map(|b| r.health_score - b)
                        .filter(|&d| d != 0)
                        .map(|d| format!(" · 7d `{d:+}`"))
                        .unwrap_or_default();
                    format!(
                        "• <#{}>: **{}/100**{delta_str}{d7_str} ({msg_label} msgs/14d · {issues})",
                        r.channel_id, r.health_score
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            safe_v2_text(&joined, 2_800)
        };
        (text_body, cp, tp, sl)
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
                        CreateSelectMenuOption::new("📂 Category Summary", "categories")
                            .default_selection(cur_key == "categories"),
                        CreateSelectMenuOption::new("📋 All Channels (A–Z)", "all")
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
                    .description("See full checklist, tips & 7d trend")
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

/// See the latest SAM channel health summary, category averages, and 7d deltas.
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
    let exclude_id = format!("sam_rep_excl_{inv_id}");
    let refresh_id = format!("sam_rep_refresh_{inv_id}");
    let prev_id = format!("sam_rep_prev_{inv_id}");
    let ind_id = format!("sam_rep_ind_{inv_id}");
    let next_id = format!("sam_rep_next_{inv_id}");

    let mut is_admin = is_admin_or_owner(ctx).await;
    let make_ctrl = |admin: bool| SamReportControls {
        filter_id: &filter_id,
        inspect_id: &inspect_id,
        back_id: &back_id,
        exclude_id: &exclude_id,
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
        exclude_id.clone(),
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
        let gcfg = state.guild_config(guild_id.get()).await;
        let Some(actor) = live_actor
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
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
            let res =
                run_sam_appraisal(ctx.http(), ctx.cache(), &state, guild_id, &triggered_by).await;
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

        let mut acked = false;
        let mut exclude_feedback: Option<String> = None;
        if cid == exclude_id {
            if !is_admin {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Only server admins or the bot owner can exclude channels from SAM.",
                );
                continue;
            }
            let _ = comp
                .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
                .await;
            acked = true;
            if let Some(target_cid) = inspect_cid {
                match db::settings::mutate_sam_exclusion(
                    &state.pool,
                    guild_id.get(),
                    SamExclusionTarget::Channel,
                    target_cid,
                    true,
                )
                .await
                {
                    Ok(res) => {
                        let _ =
                            db::sam::delete_channel_report(&state.pool, guild_id.get(), target_cid)
                                .await;
                        if res.changed {
                            state.invalidate_guild_config(guild_id.get());
                            let _ = db::moderation::record_action(
                                &state.pool,
                                guild_id.get(),
                                "config_updated",
                                None,
                                Some(target_cid),
                                actor.user.id.get(),
                                &format!("Excluded channel {target_cid} inline from /sam-report"),
                            )
                            .await;
                            exclude_feedback = Some(format!(
                                "🚫 Excluded <#{target_cid}> from SAM checks and removed it from the current report."
                            ));
                        } else {
                            exclude_feedback = Some(format!(
                                "ℹ️ <#{target_cid}> was already on the SAM skip list."
                            ));
                        }
                        inspect_cid = None;
                    }
                    Err(err) => {
                        warn!(channel_id = target_cid, error = %err, "Failed to exclude channel from /sam-report");
                        exclude_feedback = Some(
                            "❌ Couldn't exclude that channel right now. Please try again in a moment."
                                .to_string(),
                        );
                    }
                }
            }
        } else if cid == filter_id {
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
                if acked {
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                } else {
                    let _ = update_v2_component(
                        ctx.http(),
                        &comp,
                        updated,
                        CreateAllowedMentions::new(),
                    )
                    .await;
                }
            }
            Err(err) => {
                warn!(error = %err, "Failed to refresh /sam-report card");
                if !acked {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Couldn't refresh the report right now. Try again in a moment.",
                    );
                    continue;
                }
            }
        }

        if let Some(msg) = exclude_feedback {
            let _ = send_text_followup(
                ctx.http(),
                &comp.token,
                &msg,
                CreateAllowedMentions::new(),
                true,
            )
            .await;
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
    } else if let Ok((final_card, _, _)) =
        render_sam_report_card(&state.pool, guild_id, view, current_page, inspect_cid, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
