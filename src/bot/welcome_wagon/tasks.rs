use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, Color, CreateAllowedMentions, GuildId, RoleId, UserId};
use tracing::{error, info, warn};

use crate::bot::moderation::check_member_hierarchy_in_guild;
use crate::bot::rehearsal::{
    EVENT_WELCOME_GRADUATION, SEVERITY_ACTION, SEVERITY_INFO, ShadowEventPayload,
};
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, text, unicode_emoji, v2_channel_message,
};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditEntry};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::newmembers_actions::BTN_WW_SUGGEST_QUICK_GRAD;
use super::{GraduationInFlightGuard, chunk_lines};

const JOB_SUGGEST_GRADUATES: &str = "suggest_graduates";

#[derive(Debug)]
pub enum SuggestReportError {
    Misconfigured(String),
    DatabaseFailed(String),
    DiscordFailed(String),
    PartialDiscordFailed {
        sent_chunks: usize,
        total_chunks: usize,
        detail: String,
    },
}

/// Build the `welcome_graduation` Quiet Observation shadow event for a Rehearsal Mode
/// graduation suggestions sweep (pure, zero side effects).
pub fn build_welcome_graduation_shadow_event(
    guild_id: u64,
    threshold: i64,
    new_in_town_role_name: &str,
    report_channel_id: Option<u64>,
    report_channel_name: &str,
    candidates: &[(u64, String, i64)],
) -> ShadowEventPayload {
    let total = candidates.len();
    if total == 0 {
        return ShadowEventPayload::new(
            guild_id,
            EVENT_WELCOME_GRADUATION,
            SEVERITY_INFO,
            format!(
                "Daily graduation check scanned @{new_in_town_role_name}; 0 members at or above {threshold} messages."
            ),
        )
        .channel(report_channel_id)
        .planned_actions(vec![
            "No graduation suggestions report would be posted today.".to_string(),
        ])
        .blocked_reason("Rehearsal Mode active: zero graduation reports posted to Discord.");
    }

    let mut actions = vec![format!(
        "Post graduation suggestions card for {total} @{new_in_town_role_name} member(s) in #{report_channel_name}"
    )];
    for (_, name, count) in candidates.iter().take(5) {
        actions.push(format!("Suggest graduating {name} ({count} messages)"));
    }
    if total > 5 {
        actions.push(format!("...and {} more eligible member(s)", total - 5));
    }

    ShadowEventPayload::new(
        guild_id,
        EVENT_WELCOME_GRADUATION,
        SEVERITY_ACTION,
        format!(
            "Daily graduation check found {total} @{new_in_town_role_name} member(s) ready to graduate ({threshold}+ messages)."
        ),
    )
    .channel(report_channel_id)
    .planned_actions(actions)
    .blocked_reason("Rehearsal Mode active: zero graduation reports posted to Discord.")
}

/// Daily task suggesting active New In Town members ready for graduation.
/// Uses `scheduled_job_runs` persistence so daily suggestions are never starved by restarts,
/// and reads the live `DiscordHandle` on each tick so reconnects never use a stale cache.
pub fn spawn_suggest_graduates_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    let gcfg = state.guild_config(gid).await;
                    if !gcfg.welcome_wagon_ready() {
                        continue;
                    }
                    if db::jobs::is_due(
                        &state.pool,
                        gid,
                        JOB_SUGGEST_GRADUATES,
                        chrono::Duration::hours(24),
                    )
                    .await
                    .unwrap_or(false)
                    {
                        match run_suggest_graduates_once(&handle.http, &handle.cache, &state, gid)
                            .await
                        {
                            Ok(_) => {
                                let _ =
                                    db::jobs::record_run(&state.pool, gid, JOB_SUGGEST_GRADUATES)
                                        .await;
                            }
                            Err(SuggestReportError::PartialDiscordFailed {
                                sent_chunks,
                                total_chunks,
                                detail,
                            }) => {
                                warn!(
                                    guild_id = gid,
                                    sent_chunks,
                                    total_chunks,
                                    error = %detail,
                                    "Scheduled graduation suggestion report partially posted; recording run to prevent duplicate chunk 0 reposts"
                                );
                                let _ =
                                    db::jobs::record_run(&state.pool, gid, JOB_SUGGEST_GRADUATES)
                                        .await;
                            }
                            Err(SuggestReportError::Misconfigured(msg)) => {
                                info!(guild_id = gid, reason = %msg, "Skipping scheduled graduation suggestions");
                            }
                            Err(err) => {
                                warn!(guild_id = gid, error = ?err, "Scheduled graduation suggestion report failed; will retry on next tick");
                            }
                        }
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily graduation suggestions task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Post graduation suggestions to the configured Welcome Wagon report channel for `guild_id`.
/// Returns `Ok(count_suggested)` or a typed error if unconfigured/delivery failed.
pub async fn run_suggest_graduates_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: u64,
) -> Result<usize, SuggestReportError> {
    let gcfg = state.guild_config(guild_id).await;
    let Some(new_in_town_raw) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        return Err(SuggestReportError::Misconfigured(
            "Welcome Wagon is not enabled or its required roles are not configured for this server."
                .into(),
        ));
    };

    let threshold = gcfg.welcome_graduation_threshold;

    if gcfg.rehearsal_mode {
        let role_id = RoleId::new(new_in_town_raw);
        let Some((nit_role_name, report_channel_id, report_channel_name, new_members)) =
            cache.guild(GuildId::new(guild_id)).map(|g| {
                let nit_name = g
                    .roles
                    .get(&role_id)
                    .map(|r| r.name.to_string())
                    .unwrap_or_else(|| "New In Town".to_string());
                let rep_cid = gcfg
                    .welcome_wagon_report_channel_id
                    .filter(|&cid| crate::bot::channel_belongs_to_guild(cache, guild_id, cid));
                let rep_name = rep_cid
                    .and_then(|cid| g.viewable_channels.get(&ChannelId::new(cid)))
                    .map(|ch| ch.base.name.to_string())
                    .unwrap_or_else(|| "welcome-wagon".to_string());
                let members: Vec<(u64, String)> = g
                    .members
                    .iter()
                    .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                    .map(|m| (m.user.id.get(), m.display_name().to_string()))
                    .collect();
                (nit_name, rep_cid, rep_name, members)
            })
        else {
            return Err(SuggestReportError::DiscordFailed(
                "Guild is not cached yet.".into(),
            ));
        };

        let counts = db::activity::get_all_message_counts(&state.pool, guild_id)
            .await
            .map_err(|err| SuggestReportError::DatabaseFailed(err.to_string()))?;

        let mut suggestions: Vec<(u64, String, i64)> = new_members
            .into_iter()
            .filter_map(|(uid, name)| {
                let count = counts.get(&uid).copied().unwrap_or(0);
                (count >= threshold).then_some((uid, name, count))
            })
            .collect();
        suggestions.sort_by_key(|a| std::cmp::Reverse(a.2));

        let payload = build_welcome_graduation_shadow_event(
            guild_id,
            threshold,
            &nit_role_name,
            report_channel_id,
            &report_channel_name,
            &suggestions,
        );
        crate::bot::rehearsal::record_shadow_event(state, &payload).await;
        info!(
            guild_id,
            suggested = suggestions.len(),
            "Rehearsal Mode graduation suggestion dry-run recorded (zero Discord posts)"
        );
        return Ok(suggestions.len());
    }

    let report_channel = gcfg
        .welcome_wagon_report_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()));

    let Some(report_channel) = report_channel else {
        info!(
            guild_id,
            "Skipping daily graduation suggestions: report channel is not configured."
        );
        return Err(SuggestReportError::Misconfigured(
            "Welcome Wagon report channel is not configured.".into(),
        ));
    };
    if !crate::bot::channel_belongs_to_guild(cache, guild_id, report_channel.get()) {
        warn!(
            guild_id,
            channel_id = report_channel.get(),
            "Skipping daily graduation suggestions: report channel does not belong to guild"
        );
        return Err(SuggestReportError::Misconfigured(
            "Welcome Wagon report channel does not belong to this server.".into(),
        ));
    }

    let role_id = RoleId::new(new_in_town_raw);
    let Some(new_members): Option<Vec<(u64, String, Option<i64>)>> =
        cache.guild(GuildId::new(guild_id)).map(|g| {
            g.members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| {
                    (
                        m.user.id.get(),
                        m.display_name().to_string(),
                        m.joined_at.map(|ts| ts.unix_timestamp()),
                    )
                })
                .collect()
        })
    else {
        return Err(SuggestReportError::DiscordFailed(
            "Guild is not cached yet.".into(),
        ));
    };

    let counts = db::activity::get_all_message_counts(&state.pool, guild_id)
        .await
        .map_err(|err| SuggestReportError::DatabaseFailed(err.to_string()))?;

    let mut suggestions: Vec<(u64, String, i64, Option<i64>)> = new_members
        .into_iter()
        .filter_map(|(uid, name, joined)| {
            let count = counts.get(&uid).copied().unwrap_or(0);
            (count >= threshold).then_some((uid, name, count, joined))
        })
        .collect();
    suggestions.sort_by_key(|a| std::cmp::Reverse(a.2));

    let total_suggested = suggestions.len();
    if suggestions.is_empty() {
        return Ok(0);
    }

    let lines: Vec<String> = suggestions
        .into_iter()
        .map(|(uid, name, count, joined)| {
            let joined_str = joined
                .map(|ts| format!(" · joined <t:{ts}:R>"))
                .unwrap_or_default();
            format!("• **{name}** (<@{uid}>) · **{count} msgs**{joined_str}")
        })
        .collect();

    let chunks = chunk_lines(&lines, 3400);
    let total_chunks = chunks.len();
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let title = if idx == 0 {
            format!("## 🎓 Ready to Graduate ({total_suggested})")
        } else {
            format!("## 🎓 Ready to Graduate (part {})", idx + 1)
        };
        let nit_mention =
            crate::bot::role_mention_or_label(gcfg.welcome_new_in_town_role_id, "Newcomer");
        let intro_subject = if total_suggested == 1 {
            format!("This {nit_mention} member has")
        } else {
            format!("These {nit_mention} members have")
        };
        let mut children = vec![
            text(format!(
                "{title}\n{intro_subject} hit **{threshold}+ messages**! Tap **Quick Graduate** below, run `/newmembers`, or use the dashboard:"
            )),
            divider(),
            text(safe_v2_text(&chunk, 3_400)),
        ];
        if idx == 0 {
            children.push(divider());
            children.push(button_row(vec![
                serenity::CreateButton::new(BTN_WW_SUGGEST_QUICK_GRAD)
                    .label("Quick Graduate")
                    .emoji(unicode_emoji("🎓"))
                    .style(serenity::ButtonStyle::Success),
            ]));
        }
        let card = vec![container(Color::GOLD, children)];

        report_channel
            .widen()
            .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
            .await
            .map_err(|err| {
                error!(
                    channel_id = report_channel.get(),
                    sent_chunks = idx,
                    total_chunks,
                    error = %err,
                    "Failed to post graduation suggestions"
                );
                if idx > 0 {
                    SuggestReportError::PartialDiscordFailed {
                        sent_chunks: idx,
                        total_chunks,
                        detail: err.to_string(),
                    }
                } else {
                    SuggestReportError::DiscordFailed(err.to_string())
                }
            })?;
    }

    Ok(total_suggested)
}

/// Fallback queue poller (handles graduations queued while the bot was temporarily offline).
/// Rows are deleted after Discord confirms removal or returns permanent 400/403/404.
pub fn spawn_graduation_queue_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping graduation queue poller");
                    break;
                }
                _ = interval.tick() => {
                    if let Some(handle) = state.discord_handle().await {
                        for gid in state.active_guild_ids().await {
                            if state.shutdown.is_cancelled() {
                                break;
                            }
                            let gcfg = state.guild_config(gid).await;
                            if !gcfg.welcome_wagon_ready() {
                                continue;
                            }
                            process_graduation_queue_once(
                                &handle.http,
                                &handle.cache,
                                &state,
                                gid,
                                &gcfg,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    });
}

async fn process_graduation_queue_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id_raw: u64,
    gcfg: &ResolvedGuildConfig,
) {
    let Some(new_in_town_raw) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        return;
    };

    let pending = match db::graduations::list_pending_graduations(&state.pool, guild_id_raw).await {
        Ok(rows) if !rows.is_empty() => rows,
        Ok(_) => return,
        Err(err) => {
            error!(guild_id = guild_id_raw, error = %err, "Failed to read graduation queue");
            return;
        }
    };

    if gcfg.rehearsal_mode {
        let nit_role_name = crate::bot::role_display_name(
            cache,
            GuildId::new(guild_id_raw),
            gcfg.welcome_new_in_town_role_id,
            "New In Town",
        );
        let payload = ShadowEventPayload::new(
            guild_id_raw,
            EVENT_WELCOME_GRADUATION,
            SEVERITY_ACTION,
            format!(
                "Graduation queue has {} pending member(s); suppressed @{nit_role_name} removal in Rehearsal Mode.",
                pending.len()
            ),
        )
        .channel(gcfg.welcome_wagon_report_channel_id)
        .planned_actions(vec![format!(
            "Remove @{nit_role_name} and mark {} queued member(s) as graduated",
            pending.len()
        )])
        .blocked_reason(
            "Rehearsal Mode active: zero role removals, queue mutations, or audit logs performed.",
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(900),
        )
        .await;
        return;
    }

    let guild_id = GuildId::new(guild_id_raw);
    let role_id = RoleId::new(new_in_town_raw);

    for item in pending {
        let Some(uid_nz) = from_db_id(item.user_id) else {
            warn!(
                guild_id = guild_id_raw,
                raw_user_id = item.user_id,
                "Removing invalid user_id from graduation queue"
            );
            let _ =
                db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id).await;
            continue;
        };
        let uid = uid_nz.get();
        let req_uid = item.requested_by.and_then(from_db_id).map(|n| n.get());

        // Check live guild member roles first so members graduated manually while offline
        // don't produce duplicate "graduate" audit logs, and validate bot/staff/hierarchy safety.
        let member = match guild_id.member(http, UserId::new(uid)).await {
            Ok(member) => member,
            Err(serenity::Error::Http(http_err))
                if matches!(
                    http_err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                            | serenity::http::StatusCode::BAD_REQUEST
                    )
                ) =>
            {
                warn!(
                    guild_id = guild_id_raw,
                    user_id = uid,
                    status = ?http_err.status_code(),
                    "Queued user no longer in guild or inaccessible; removing from queue"
                );
                let _ = db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id)
                    .await;
                continue;
            }
            Err(err) => {
                warn!(guild_id = guild_id_raw, user_id = uid, error = %err, "Transient error checking queued user; will retry next tick");
                continue;
            }
        };

        if member.user.bot() || !member.roles.contains(&role_id) {
            info!(
                guild_id = guild_id_raw,
                user_id = uid,
                is_bot = member.user.bot(),
                "Queued user is a bot or no longer holds New In Town role; clearing queue without duplicate log"
            );
            let _ =
                db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id).await;
            continue;
        }

        if req_uid == Some(uid) {
            warn!(
                guild_id = guild_id_raw,
                user_id = uid,
                "Rejecting self-queued graduation; removing from queue"
            );
            let _ =
                db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id).await;
            continue;
        }

        let safety_check: Option<(bool, bool, bool, Option<&'static str>)> =
            cache.guild(guild_id).map(|guild| {
                let target_is_owner = member.user.id == guild.owner_id;
                let target_perms = guild.member_permissions(&member);
                let target_is_staff = state.config.bot_owner_ids.contains(&member.user.id.get())
                    || target_is_owner
                    || target_perms.administrator()
                    || target_perms.contains(serenity::Permissions::MODERATE_MEMBERS)
                    || member
                        .roles
                        .iter()
                        .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
                    || gcfg
                        .welcome_wagon_role_id
                        .is_some_and(|role_id| member.roles.contains(&RoleId::new(role_id)));
                let requester_is_admin = req_uid.is_some_and(|actor_raw| {
                    state.config.bot_owner_ids.contains(&actor_raw)
                        || actor_raw == guild.owner_id.get()
                        || guild
                            .members
                            .get(&UserId::new(actor_raw))
                            .is_some_and(|m| guild.member_permissions(m).administrator())
                });
                let hierarchy_err = req_uid.and_then(|actor_raw| {
                    check_member_hierarchy_in_guild(
                        &guild,
                        UserId::new(actor_raw),
                        &member,
                        &state.config.bot_owner_ids,
                    )
                    .err()
                });
                (
                    target_is_owner,
                    target_is_staff,
                    requester_is_admin,
                    hierarchy_err,
                )
            });

        let Some((target_is_owner, target_is_staff, requester_is_admin, hierarchy_err)) =
            safety_check
        else {
            warn!(
                guild_id = guild_id_raw,
                user_id = uid,
                "Guild cache unavailable while draining graduation queue; deferring to next tick"
            );
            continue;
        };

        if target_is_owner || (target_is_staff && !requester_is_admin) || hierarchy_err.is_some() {
            warn!(
                guild_id = guild_id_raw,
                user_id = uid,
                requested_by = ?req_uid,
                target_is_owner,
                target_is_staff,
                hierarchy_err = ?hierarchy_err,
                "Queued graduation failed live safety/hierarchy check; removing from queue"
            );
            let _ =
                db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id).await;
            continue;
        }

        let Some(_in_flight_guard) = GraduationInFlightGuard::try_acquire(guild_id_raw, uid) else {
            continue;
        };

        // A queued run may outlive the configuration snapshot that started it.
        // Leave the queue intact so graduation can resume after rehearsal ends.
        match db::rehearsal::guild_is_rehearsing(&state.pool, guild_id_raw).await {
            Ok(false) => {}
            Ok(true) => return,
            Err(err) => {
                warn!(guild_id = guild_id_raw, error = %err, "Cannot verify rehearsal mode for queued graduation");
                return;
            }
        }

        match http
            .remove_member_role(
                guild_id,
                UserId::new(uid),
                role_id,
                Some("Graduated via Web Dashboard queue."),
            )
            .await
        {
            Ok(()) => {
                let _ = db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id)
                    .await;
                let _ = db::onboarding::welcome_queue::mark_welcome_graduated(
                    &state.pool,
                    guild_id_raw,
                    uid,
                )
                .await;
                let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
                    &state.pool,
                    guild_id_raw,
                    uid,
                    "cancelled",
                )
                .await;
                let mod_id = item
                    .requested_by
                    .and_then(from_db_id)
                    .map(|n| n.get())
                    .unwrap_or(0);
                let _ = db::moderation::record_action(
                    &state.pool,
                    guild_id_raw,
                    "graduate",
                    Some(uid),
                    None,
                    mod_id,
                    "Graduated via Web Dashboard queue",
                )
                .await;
                let _ = db::admin_audit::record(
                    &state.pool,
                    AuditEntry::new(
                        guild_id_raw,
                        AuditCategory::Onboarding,
                        "onboarding.member_graduated",
                        "Graduated queued member from New In Town",
                    )
                    .system_actor()
                    .target_member(uid, member.display_name())
                    .details(serde_json::json!({
                        "queued": true,
                        "requested_by": req_uid.map(|id| id.to_string()),
                    })),
                )
                .await;
                info!(
                    guild_id = guild_id_raw,
                    user_id = uid,
                    "Graduated queued user via dashboard"
                );
            }
            Err(serenity::Error::Http(http_err))
                if matches!(
                    http_err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                            | serenity::http::StatusCode::BAD_REQUEST
                    )
                ) =>
            {
                warn!(
                    guild_id = guild_id_raw,
                    user_id = uid,
                    status = ?http_err.status_code(),
                    "Permanent Discord error graduating queued user; removing from queue to avoid infinite retries"
                );
                let _ = db::graduations::remove_from_queue(&state.pool, guild_id_raw, item.user_id)
                    .await;
            }
            Err(err) => {
                warn!(guild_id = guild_id_raw, user_id = uid, error = %err, "Transient error graduating queued user; will retry next tick");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehearsal_graduation_shadow_event_formats_empty_and_candidates() {
        let empty = build_welcome_graduation_shadow_event(
            10,
            50,
            "Fresh Faces",
            Some(400),
            "welcome-chat",
            &[],
        );
        assert_eq!(empty.event_type, EVENT_WELCOME_GRADUATION);
        assert_eq!(empty.severity, SEVERITY_INFO);
        assert!(empty.summary.contains("0 members"));

        let cands = vec![
            (1, "Harper (she/they)".to_string(), 62),
            (2, "Sam (he/him)".to_string(), 51),
        ];
        let ready = build_welcome_graduation_shadow_event(
            10,
            50,
            "Fresh Faces",
            Some(400),
            "welcome-chat",
            &cands,
        );
        assert_eq!(ready.severity, SEVERITY_ACTION);
        assert!(ready.summary.contains("2 @Fresh Faces"));
        assert!(ready.planned_actions.iter().any(|a| a.contains("Harper")));
        assert!(
            ready
                .blocked_reason
                .as_deref()
                .is_some_and(|r| r.contains("Rehearsal Mode"))
        );
    }
}
