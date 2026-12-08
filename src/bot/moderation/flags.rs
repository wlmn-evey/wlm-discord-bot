use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, GenericChannelId, ModalInteraction, User,
};
use tracing::warn;

use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, defer_modal_ephemeral, edit_v2_deferred,
    reply_modal_ephemeral, revoked_access_card, send_v2_deferred, spawn_ephemeral_click_notice,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::{from_db_id, normalize_reason};

use super::auth::{
    cached_user_is_staff_moderator, is_staff_moderator, member_is_staff_moderator,
    resolve_live_member,
};
use super::flag_resolve_modal::{
    ResolveSubmitOutcome, WarningAction, build_resolve_flag_modal, execute_resolve_flag_modal,
    verify_actor_warning_action,
};
use super::flags_render::{FlagsControls, FlagsQueryContext, FlagsViewFilter, render_flags_card};
use super::mod_log::{ModLogCard, resolve_item_button, send_mod_log_v2};
use super::warnings::WarningSeverity;

pub use super::flags_render::{FlagScopeFilter, FlagStatusFilter};

const FLAGS_COLLECTOR_IDLE_SECS: u64 = 120;
const FLAGS_MODAL_WAIT_SECS: u64 = 120;

enum FlagsLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// Browse channel flags and member warnings with live filters, search, and inline actions.
#[poise::command(slash_command, guild_only)]
#[allow(clippy::too_many_arguments)]
pub async fn flags(
    ctx: BotContext<'_>,
    #[description = "Filter by status (default: Active Only)"] status: Option<FlagStatusFilter>,
    #[description = "Filter by severity"] severity: Option<WarningSeverity>,
    #[description = "Filter by channel flags or member warnings"] scope: Option<FlagScopeFilter>,
    #[description = "Only show items for this member"] user: Option<User>,
    #[description = "Only show items in this channel"] channel: Option<GenericChannelId>,
    #[description = "Search reason text"]
    #[max_length = 80]
    search: Option<String>,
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
        scope: match scope {
            Some(FlagScopeFilter::Channel) => Some("channel"),
            Some(FlagScopeFilter::User) => Some("user"),
            _ => None,
        },
    };
    let query = FlagsQueryContext {
        user_id: user.as_ref().map(|u| u.id.get()),
        channel_id: channel.map(|c| c.get()),
        search: search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };
    let mut current_page = page.unwrap_or(1).clamp(1, 100);

    let inv_id = ctx.id();
    let filter_id = format!("flags_filter_{inv_id}");
    let resolve_id = format!("flags_resolve_{inv_id}");
    let reopen_id = format!("flags_reopen_{inv_id}");
    let prev_id = format!("flags_prev_{inv_id}");
    let ind_id = format!("flags_ind_{inv_id}");
    let next_id = format!("flags_next_{inv_id}");
    let ctrl = FlagsControls {
        filter_id: &filter_id,
        resolve_id: &resolve_id,
        reopen_id: &reopen_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let state = ctx.data();
    let (components, resolved_page, mut total_pages, mut visible_rows) = render_flags_card(
        &state.pool,
        guild_id,
        filter,
        &query,
        current_page,
        Some(ctrl),
    )
    .await?;
    current_page = resolved_page;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let ids = [
        filter_id.clone(),
        resolve_id.clone(),
        reopen_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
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
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
                let Some(actor) = live_actor
                    .filter(|_| comp.guild_id == Some(guild_id))
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                else {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your moderator permissions changed, so please run `/flags` again.",
                    );
                    revoked = true;
                    break;
                };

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
                    if let Err(msg) = verify_actor_warning_action(
                        ctx.http(),
                        ctx.cache(),
                        &state,
                        guild_id,
                        &actor,
                        row,
                        WarningAction::Resolve,
                    )
                    .await
                    {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            msg,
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

                let mut acked = false;
                let mut reopened_log: Option<(i64, ModLogCard)> = None;
                if cid == reopen_id {
                    let selected_id = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => {
                            values.first().and_then(|v| v.parse::<i64>().ok())
                        }
                        _ => None,
                    };
                    let Some(fid) = selected_id else {
                        continue;
                    };
                    let Some(row) = visible_rows
                        .iter()
                        .find(|r| r.id == fid && !r.is_active)
                        .cloned()
                    else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That item is already open.",
                        );
                        continue;
                    };
                    if let Err(msg) = verify_actor_warning_action(
                        ctx.http(),
                        ctx.cache(),
                        &state,
                        guild_id,
                        &actor,
                        &row,
                        WarningAction::Reopen,
                    )
                    .await
                    {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            msg,
                        );
                        continue;
                    }
                    let _ = comp
                        .create_response(
                            ctx.http(),
                            serenity::CreateInteractionResponse::Acknowledge,
                        )
                        .await;
                    acked = true;
                    if db::warnings::reopen_warning(&state.pool, guild_id.get(), fid)
                        .await
                        .unwrap_or(false)
                    {
                        let (kind, kind_lower) = if row.user_id.is_some() {
                            ("Warning", "warning")
                        } else {
                            ("Flag", "flag")
                        };
                        let target_uid = row.user_id.and_then(from_db_id).map(|n| n.get());
                        let target_cid = row.channel_id.and_then(from_db_id).map(|n| n.get());
                        let _ = db::moderation::record_action(
                            &state.pool,
                            guild_id.get(),
                            "flag_reopened",
                            target_uid,
                            target_cid,
                            actor.user.id.get(),
                            &format!("Reopened {kind_lower} #{fid} from /flags"),
                        )
                        .await;
                        let mut audit = crate::bot::audit_entry_for_user(
                            &actor.user,
                            guild_id.get(),
                            db::admin_audit::AuditCategory::Moderation,
                            "moderation.flag_reopened",
                            format!("Reopened {kind_lower} #{fid} from /flags"),
                        )
                        .target(
                            db::admin_audit::AuditTargetType::Flag,
                            fid.to_string(),
                            format!("{kind} #{fid}"),
                        )
                        .details(serde_json::json!({
                            "flag_id": fid,
                            "kind": kind_lower,
                            "source": "flags_interactive",
                        }));
                        if let Some(uid) = target_uid {
                            audit = audit.target_user_ref(uid);
                        }
                        db::admin_audit::record(&state.pool, audit).await;
                        let mut log_card =
                            ModLogCard::new(format!("🔁 {kind} #{fid} Reopened"), Color::ORANGE)
                                .field("Reopened By", format!("<@{}>", actor.user.id.get()));
                        if let Some(uid) = target_uid {
                            log_card = log_card.field("Member", format!("<@{uid}>"));
                        }
                        if let Some(ch_id) = target_cid {
                            log_card = log_card.field("Channel", format!("<#{ch_id}>"));
                        }
                        log_card = log_card
                            .field("Original Reason", normalize_reason(&row.reason, 400))
                            .button(resolve_item_button(fid, row.user_id.is_some()));
                        reopened_log = Some((fid, log_card));
                    }
                } else if cid == filter_id {
                    if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                        && let Some(val) = values.first()
                    {
                        filter.apply_status_key(val);
                        current_page = 1;
                    }
                } else if cid == prev_id {
                    current_page = (current_page - 1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }

                match render_flags_card(
                    &state.pool,
                    guild_id,
                    filter,
                    &query,
                    current_page,
                    Some(ctrl),
                )
                .await
                {
                    Ok((updated, p, tp, rows)) => {
                        current_page = p;
                        total_pages = tp;
                        visible_rows = rows;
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
                        warn!(error = %err, "Failed to render /flags page");
                        if !acked {
                            spawn_ephemeral_click_notice(
                                ctx.serenity_context().http.clone(),
                                comp,
                                "Couldn't refresh the list right now. Try again in a moment.",
                            );
                        }
                    }
                }

                if let Some((fid, log_card)) = reopened_log
                    && let Some((log_ch, log_msg)) =
                        send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await
                {
                    let _ = db::warnings::set_warning_log_message(
                        &state.pool,
                        guild_id.get(),
                        fid,
                        log_ch.get(),
                        log_msg.get(),
                    )
                    .await;
                }
            }
            FlagsLoopEvent::Modal(modal_sub) => {
                let Some(fid) = pending_modal.take().map(|pm| pm.tag) else {
                    continue;
                };
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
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
                    && let Ok((updated, p, tp, rows)) = render_flags_card(
                        &state.pool,
                        guild_id,
                        filter,
                        &query,
                        current_page,
                        Some(ctrl),
                    )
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

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_mod_on_exit = !revoked
        && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state, &exit_gcfg);

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _, _)) =
        render_flags_card(&state.pool, guild_id, filter, &query, current_page, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
