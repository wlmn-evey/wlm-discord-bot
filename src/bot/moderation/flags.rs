use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    GenericChannelId, User,
};
use tracing::warn;

use crate::bot::forms::{Form, ListEvent, OpenList, open_from_list};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, edit_v2_deferred, revoked_access_card, send_v2_deferred,
    spawn_ephemeral_click_notice, update_v2_component,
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
    WarningAction, build_resolve_flag_modal, verify_actor_warning_action,
};
use super::flags_render::{FlagsControls, FlagsQueryContext, FlagsViewFilter, render_flags_card};
use super::mod_log::{ModLogCard, resolve_item_button, send_mod_log_v2};
use super::warnings::WarningSeverity;

pub use super::flags_render::{FlagScopeFilter, FlagStatusFilter};

const FLAGS_IDLE: Duration = Duration::from_secs(120);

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

    let mut open_list = OpenList::new(ctx, FLAGS_IDLE);
    let mut revoked = false;

    loop {
        match open_list.next(&mut stream).await {
            ListEvent::Stop => break,
            ListEvent::Click(comp) => {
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

                open_list.keep_open();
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
                    let id = Form::Resolve { flag_id: fid }.id(Some(&open_list));
                    let form = build_resolve_flag_modal(id, row);
                    open_from_list(ctx.http(), &comp, form).await;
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
            ListEvent::FormDone { .. } => {
                let gcfg = state.guild_config(guild_id.get()).await;
                let still_mod = resolve_live_member(ctx, guild_id, caller_id, None)
                    .await
                    .is_some_and(|m| {
                        member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &gcfg)
                    });
                if !still_mod {
                    revoked = true;
                    break;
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
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
                    Err(err) => warn!(error = %err, "Failed to refresh /flags after a form"),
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
