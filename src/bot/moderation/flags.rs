use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, GuildId, ModalInteraction,
};
use tracing::warn;

use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, container, defer_modal_ephemeral, divider,
    edit_v2_deferred, pagination_row, reply_modal_ephemeral, revoked_access_card, safe_v2_text,
    select_row, send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::{FlagType, WarningFilter, WarningRow};
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

use super::auth::{
    cached_user_is_staff_moderator, is_staff_moderator, member_is_staff_moderator,
    resolve_live_member,
};
use super::flag_resolve_modal::{
    ResolveSubmitOutcome, build_resolve_flag_modal, can_actor_resolve_warning,
    execute_resolve_flag_modal,
};
use super::warnings::WarningSeverity;

const FLAGS_PER_PAGE: i64 = 10;
const FLAGS_COLLECTOR_IDLE_SECS: u64 = 120;
const FLAGS_MODAL_WAIT_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagStatusFilter {
    #[name = "Active Only"]
    Active,
    #[name = "Resolved Only"]
    Resolved,
    #[name = "All"]
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlagsViewFilter {
    active_only: Option<bool>,
    severity: Option<&'static str>,
}

impl FlagsViewFilter {
    fn key(self) -> &'static str {
        match (self.active_only, self.severity) {
            (Some(true), Some("red")) => "active_red",
            (Some(true), Some("yellow")) => "active_yellow",
            (Some(true), _) => "active_all",
            (Some(false), _) => "resolved_all",
            (None, Some("red")) => "all_red",
            (None, Some("yellow")) => "all_yellow",
            (None, _) => "all_all",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "active_red" => Self {
                active_only: Some(true),
                severity: Some("red"),
            },
            "active_yellow" => Self {
                active_only: Some(true),
                severity: Some("yellow"),
            },
            "resolved_all" => Self {
                active_only: Some(false),
                severity: None,
            },
            "all_red" => Self {
                active_only: None,
                severity: Some("red"),
            },
            "all_yellow" => Self {
                active_only: None,
                severity: Some("yellow"),
            },
            "all_all" => Self {
                active_only: None,
                severity: None,
            },
            _ => Self {
                active_only: Some(true),
                severity: None,
            },
        }
    }

    fn accent(self) -> Color {
        match (self.active_only, self.severity) {
            (Some(false), _) => Color::DARK_GREEN,
            (_, Some("yellow")) => Color::from_rgb(250, 204, 21),
            (Some(true), _) => Color::RED,
            _ => Color::from_rgb(59, 130, 246),
        }
    }

    fn heading(self) -> &'static str {
        match self.key() {
            "active_red" => "Active Red Flags",
            "active_yellow" => "Active Yellow Flags",
            "resolved_all" => "Resolved Flags & Warnings",
            "all_red" => "All Red Flags & Warnings",
            "all_yellow" => "All Yellow Flags & Warnings",
            "all_all" => "All Flags & Warnings",
            _ => "Active Flags & Warnings",
        }
    }
}

#[derive(Clone, Copy)]
struct FlagsControls<'a> {
    filter_id: &'a str,
    resolve_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
}

enum FlagsLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

async fn render_flags_card<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    filter: FlagsViewFilter,
    page: i64,
    controls: Option<FlagsControls<'_>>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64, Vec<WarningRow>), BotError> {
    let (_, total) = db::warnings::list_warnings_filtered(
        pool,
        guild_id.get(),
        &WarningFilter {
            active_only: filter.active_only,
            severity: filter.severity,
            limit: 1,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + FLAGS_PER_PAGE - 1) / FLAGS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * FLAGS_PER_PAGE;

    let (rows, _) = db::warnings::list_warnings_filtered(
        pool,
        guild_id.get(),
        &WarningFilter {
            active_only: filter.active_only,
            severity: filter.severity,
            limit: FLAGS_PER_PAGE,
            offset,
            ..Default::default()
        },
    )
    .await?;

    let body = if rows.is_empty() {
        "✅ No matching flags or warnings found!".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let scope = match (w.user_id, w.channel_id) {
                    (Some(uid), Some(cid)) => format!("User <@{uid}> in <#{cid}>"),
                    (Some(uid), None) => format!("User <@{uid}>"),
                    (None, Some(cid)) => format!("Channel <#{cid}>"),
                    _ => "Server".to_string(),
                };
                let badge = if w.warning_type.eq_ignore_ascii_case("red") {
                    "🚨"
                } else {
                    "🟨"
                };
                let state_tag = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                format!(
                    "{badge} **#{}** `[{state_tag}]` {scope} · by <@{}> ({ts})\n↳ {}",
                    w.id,
                    w.moderator_id,
                    truncate_chars(&w.reason, 130),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_200)
    };

    let mut children = vec![
        text(format!("## 🚩 {} ({total} matching)", filter.heading())),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        let cur_key = filter.key();
        let options = vec![
            CreateSelectMenuOption::new("🚩 Active Flags & Warnings", "active_all")
                .default_selection(cur_key == "active_all"),
            CreateSelectMenuOption::new("🚨 Active Red Only", "active_red")
                .default_selection(cur_key == "active_red"),
            CreateSelectMenuOption::new("🟨 Active Yellow Only", "active_yellow")
                .default_selection(cur_key == "active_yellow"),
            CreateSelectMenuOption::new("✅ Resolved Only", "resolved_all")
                .default_selection(cur_key == "resolved_all"),
            CreateSelectMenuOption::new("📋 All Flags & Warnings", "all_all")
                .default_selection(cur_key == "all_all"),
        ];
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.filter_id.to_string(),
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Filter flags & warnings..."),
        ));

        let active_opts: Vec<CreateSelectMenuOption<'a>> = rows
            .iter()
            .filter(|w| w.is_active)
            .take(10)
            .map(|w| {
                let kind = if w.user_id.is_some() { "Warn" } else { "Flag" };
                let sev = w.warning_type.to_uppercase();
                CreateSelectMenuOption::new(
                    truncate_chars(&format!("#{} [{kind} · {sev}] {}", w.id, w.reason), 95),
                    w.id.to_string(),
                )
                .description("Open resolution form")
            })
            .collect();
        if !active_opts.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    ctrl.resolve_id.to_string(),
                    CreateSelectMenuKind::String {
                        options: active_opts.into(),
                    },
                )
                .placeholder("Resolve an active flag or warning..."),
            ));
        }

        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(
            "-# Pick an item above to resolve it right here, or use `/reopen-flag` · Controls expire after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/flags` again for live filters."
        )));
    }

    Ok((
        vec![container(filter.accent(), children)],
        current_page,
        total_pages,
        rows,
    ))
}

/// Browse channel flags and member warnings with live filters and pages.
#[poise::command(slash_command, guild_only)]
pub async fn flags(
    ctx: BotContext<'_>,
    #[description = "Filter by status (default: Active Only)"] status: Option<FlagStatusFilter>,
    #[description = "Filter by severity"] severity: Option<WarningSeverity>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can view flags and warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let mut filter = FlagsViewFilter {
        active_only: match status.unwrap_or(FlagStatusFilter::Active) {
            FlagStatusFilter::Active => Some(true),
            FlagStatusFilter::Resolved => Some(false),
            FlagStatusFilter::All => None,
        },
        severity: severity.map(|s| FlagType::from(s).as_str()),
    };
    let mut current_page = page.unwrap_or(1).clamp(1, 100);

    let inv_id = ctx.id();
    let filter_id = format!("flags_filter_{inv_id}");
    let resolve_id = format!("flags_resolve_{inv_id}");
    let prev_id = format!("flags_prev_{inv_id}");
    let ind_id = format!("flags_ind_{inv_id}");
    let next_id = format!("flags_next_{inv_id}");
    let ctrl = FlagsControls {
        filter_id: &filter_id,
        resolve_id: &resolve_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let state = ctx.data();
    let (components, resolved_page, mut total_pages, mut visible_rows) =
        render_flags_card(&state.pool, guild_id, filter, current_page, Some(ctrl)).await?;
    current_page = resolved_page;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let ids = (
        filter_id.clone(),
        resolve_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    );
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == ids.0 || cid == ids.1 || cid == ids.2 || cid == ids.3
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_, i64>> = None;
    let mut idle_deadline =
        tokio::time::Instant::now() + Duration::from_secs(FLAGS_COLLECTOR_IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => FlagsLoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => FlagsLoopEvent::Stop,
                c = stream.next() => c.map_or(FlagsLoopEvent::Stop, FlagsLoopEvent::Component),
                m = pm.next() => m.map_or(FlagsLoopEvent::ModalExpired, FlagsLoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => FlagsLoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, stream.next()) => {
                    res.ok().flatten().map_or(FlagsLoopEvent::Stop, FlagsLoopEvent::Component)
                }
            },
        };

        match event {
            FlagsLoopEvent::Stop => break,
            FlagsLoopEvent::ModalExpired => pending_modal = None,
            FlagsLoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the moderator who ran `/flags` can use these controls.",
                    );
                    continue;
                }
                let still_mod = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_is_staff_moderator(ctx.cache(), guild_id, &m, &state)
                        });
                if !still_mod {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your moderator permissions changed, so please run `/flags` again.",
                    );
                    revoked = true;
                    break;
                }

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(FLAGS_COLLECTOR_IDLE_SECS);
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();

                if cid == resolve_id {
                    let selected_id = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => {
                            values.first().and_then(|v| v.parse::<i64>().ok())
                        }
                        _ => None,
                    };
                    let Some(fid) = selected_id else {
                        continue;
                    };
                    let Some(row) = visible_rows.iter().find(|r| r.id == fid && r.is_active) else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That item is already resolved.",
                        );
                        continue;
                    };
                    if !can_actor_resolve_warning(ctx.cache(), &state, guild_id, caller_id, row) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You can't resolve your own warning. Ask another moderator to review it.",
                        );
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("flags_res_modal_{inv_id}_{seq}");
                    let modal = build_resolve_flag_modal(modal_id.clone(), row);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        fid,
                        FLAGS_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == filter_id {
                    if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                        && let Some(val) = values.first()
                    {
                        filter = FlagsViewFilter::from_key(val);
                        current_page = 1;
                    }
                } else if cid == prev_id {
                    current_page = (current_page - 1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }

                match render_flags_card(&state.pool, guild_id, filter, current_page, Some(ctrl))
                    .await
                {
                    Ok((updated, p, tp, rows)) => {
                        current_page = p;
                        total_pages = tp;
                        visible_rows = rows;
                        let _ = update_v2_component(
                            ctx.http(),
                            &comp,
                            updated,
                            CreateAllowedMentions::new(),
                        )
                        .await;
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed to render /flags page");
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "Couldn't refresh the list right now. Try again in a moment.",
                        );
                    }
                }
            }
            FlagsLoopEvent::Modal(modal_sub) => {
                let Some(fid) = pending_modal.take().map(|pm| pm.tag) else {
                    continue;
                };
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
                    .filter(|_| modal_sub.guild_id == Some(guild_id))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your moderator permissions changed, so nothing was applied.",
                    )
                    .await;
                    revoked = true;
                    break;
                };
                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(FLAGS_COLLECTOR_IDLE_SECS);
                let (reply, should_refresh) = match execute_resolve_flag_modal(
                    ctx.serenity_context(),
                    &state,
                    guild_id,
                    fid,
                    &actor,
                    &modal_sub,
                    false,
                )
                .await
                {
                    ResolveSubmitOutcome::Resolved { message } => {
                        (format!("{message} List refreshed."), true)
                    }
                    ResolveSubmitOutcome::AlreadyResolved { message } => (message, true),
                    ResolveSubmitOutcome::Failed { message } => (message, false),
                };
                reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
                if should_refresh
                    && let Ok((updated, p, tp, rows)) =
                        render_flags_card(&state.pool, guild_id, filter, current_page, Some(ctrl))
                            .await
                {
                    current_page = p;
                    total_pages = tp;
                    visible_rows = rows;
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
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
    } else if let Ok((final_card, _, _, _)) =
        render_flags_card(&state.pool, guild_id, filter, current_page, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
