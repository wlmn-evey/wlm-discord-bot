use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, GuildId, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::levels::grant_level_rewards_with_handles;
use crate::bot::ui::{button_row, container, divider, text, unicode_emoji, v2_channel_message};
use crate::db::qa::{self, QaQuestionRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::cards::{ANSWER_BTN_PREFIX, HUB_BTN_BROWSE};

const XP_SWEEP_INTERVAL: Duration = Duration::from_secs(5 * 60);
const ESCALATION_SWEEP_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RECONCILE_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Escalation tiers processed highest-first so a 72h question escalates directly without spamming L1+L2.
const ESCALATION_TIERS: &[(i64, i64, &str, &str)] = &[
    (3, 72, "assign_helper", "72h+ unanswered — needs a helper"),
    (2, 48, "pin_question", "48h+ unanswered — priority boost"),
    (1, 24, "notify_helpers", "24h+ unanswered — gentle nudge"),
];

/// Background worker: periodically awards XP for accepted answers and highly-voted Q&A when
/// `qa_settings.xp_awards_enabled` is turned ON.
pub fn spawn_qa_xp_award_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(XP_SWEEP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Let startup settle before first sweep.
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    run_qa_xp_sweep(&state).await;
                }
            }
        }
    });
}

pub async fn run_qa_xp_sweep(state: &AppState) -> usize {
    let mut total_awarded = 0usize;
    for guild_id in state.active_guild_ids().await {
        if state.shutdown.is_cancelled() {
            break;
        }
        total_awarded += run_qa_xp_sweep_for_guild(state, guild_id).await;
    }
    total_awarded
}

async fn run_qa_xp_sweep_for_guild(state: &AppState, guild_id: u64) -> usize {
    let cfg = match qa::get_settings(&state.pool, guild_id).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load Q&A settings for XP sweep");
            return 0;
        }
    };
    if !cfg.enabled || !cfg.xp_awards_enabled {
        return 0;
    }

    let candidates = match qa::list_xp_candidates(&state.pool, guild_id, &cfg).await {
        Ok(c) => c,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to list Q&A XP candidates");
            return 0;
        }
    };

    let discord = state.discord_handle().await;
    let mut awarded_count = 0usize;
    for cand in candidates {
        // GDPR Art. 21 fail-closed enforcement: never grant or create XP rows for opted-out members.
        if state
            .is_privacy_restricted(guild_id, cand.user_id, "xp_tracking")
            .await
        {
            continue;
        }
        match qa::record_xp_award_and_grant(&state.pool, guild_id, &cand).await {
            Ok(Some(adj)) => {
                awarded_count += 1;
                if adj.new_level > adj.old_level
                    && let Some(ref handle) = discord
                {
                    let _ = grant_level_rewards_with_handles(
                        &handle.http,
                        &handle.cache,
                        GuildId::new(guild_id),
                        UserId::new(cand.user_id),
                        adj.old_level,
                        adj.new_level,
                        state,
                    )
                    .await;
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn!(
                    guild_id,
                    kind = cand.kind.as_str(),
                    target_id = cand.target_id,
                    error = %err,
                    "Failed to award Q&A XP"
                );
            }
        }
    }

    if awarded_count > 0 {
        info!(guild_id, awarded_count, "Completed Q&A XP award sweep");
    }
    awarded_count
}

/// Background worker: every 30 minutes, checks for stale unanswered approved questions (24h/48h/72h)
/// and alerts the configured helper channel/role across all active guilds.
pub fn spawn_qa_stale_escalation_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(ESCALATION_SWEEP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    run_qa_escalation_sweep(&state).await;
                }
            }
        }
    });
}

pub async fn run_qa_escalation_sweep(state: &AppState) -> usize {
    let mut total_escalated = 0usize;
    for guild_id in state.active_guild_ids().await {
        if state.shutdown.is_cancelled() {
            break;
        }
        total_escalated += run_qa_escalation_sweep_for_guild(state, guild_id).await;
    }
    total_escalated
}

pub async fn run_qa_escalation_sweep_for_guild(state: &AppState, guild_id: u64) -> usize {
    let cfg = match qa::get_settings(&state.pool, guild_id).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load Q&A settings for escalation sweep");
            return 0;
        }
    };
    if !cfg.enabled || !cfg.escalation_enabled {
        return 0;
    }

    // Do not burn escalation tiers unless the bot is connected AND a helper channel is configured
    // so staff actually receive the escalation alert.
    let Some(handle) = state.discord_handle().await else {
        return 0;
    };
    let Some(helper_ch) = cfg.helper_channel_id.and_then(from_db_id) else {
        return 0;
    };

    let gcfg = state.guild_config(guild_id).await;
    if gcfg.rehearsal_mode {
        if !crate::bot::channel_belongs_to_guild(&handle.cache, guild_id, helper_ch.get()) {
            return 0;
        }
        let ch_label = handle
            .cache
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.viewable_channels
                    .get(&ChannelId::new(helper_ch.get()))
                    .map(|ch| format!("#{}", ch.base.name))
            })
            .unwrap_or_else(|| format!("#{}", helper_ch.get()));
        let mut seen_ids = std::collections::HashSet::new();
        let mut planned: Vec<String> = Vec::new();
        for &(level, hours, _action, label) in ESCALATION_TIERS {
            let Ok(stale) =
                qa::find_stale_unanswered_questions(&state.pool, guild_id, hours, level, 15).await
            else {
                continue;
            };
            for q in stale {
                if !seen_ids.insert(q.id) {
                    continue;
                }
                if planned.len() < crate::bot::rehearsal::MAX_SWEEP_SAMPLE_EVENTS {
                    planned.push(format!(
                        "Post Level {level} Q&A escalation for #{} ({label}) in {ch_label}",
                        q.id
                    ));
                }
            }
        }
        if !seen_ids.is_empty() {
            let count = seen_ids.len();
            let q_word = if count == 1 { "question" } else { "questions" };
            let payload = crate::bot::rehearsal::ShadowEventPayload::new(
                guild_id,
                "qa_escalation",
                crate::bot::rehearsal::SEVERITY_ACTION,
                format!("Would escalate {count} unanswered Q&A {q_word} to {ch_label}"),
            )
            .channel(Some(helper_ch.get()))
            .planned_actions(planned)
            .blocked_reason(
                "Rehearsal Mode active: zero Discord pings posted; escalation tiers not marked in DB.",
            );
            crate::bot::rehearsal::record_shadow_event_with_debounce(
                state,
                &payload,
                Duration::from_secs(1_800),
            )
            .await;
            info!(
                guild_id,
                stale_count = count,
                "Rehearsal Mode: suppressed Q&A stale escalation sweep (zero DB escalations recorded)"
            );
        }
        return 0;
    }

    if !crate::bot::verify_channel_belongs_to_guild(
        &handle.http,
        Some(&handle.cache),
        guild_id,
        helper_ch.get(),
    )
    .await
    {
        warn!(
            guild_id,
            channel_id = helper_ch.get(),
            "Skipping Q&A stale escalation sweep: configured helper channel does not belong to guild"
        );
        return 0;
    }
    let helper_role = cfg.helper_role_id.and_then(from_db_id);

    let mut escalated = 0usize;
    for &(level, hours, action, label) in ESCALATION_TIERS {
        let stale = match qa::find_stale_unanswered_questions(
            &state.pool,
            guild_id,
            hours,
            level,
            15,
        )
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                warn!(guild_id, level, error = %err, "Failed to query stale Q&A questions");
                continue;
            }
        };

        for q in stale {
            let detail = serde_json::json!({
                "tier_hours": hours,
                "helper_channel_id": helper_ch.get().to_string(),
                "helper_role_id": helper_role.map(|r| r.get().to_string()),
            })
            .to_string();

            // Send the Discord alert BEFORE recording the escalation tier so transient send
            // failures do not permanently burn the tier without notifying staff.
            let delivered = post_stale_escalation_alert(
                &handle.http,
                ChannelId::new(helper_ch.get()),
                helper_role.map(|r| RoleId::new(r.get())),
                &q,
                level,
                label,
            )
            .await;
            if !delivered {
                continue;
            }

            match qa::record_escalation(&state.pool, guild_id, q.id, level, action, &detail).await {
                Ok(true) => {
                    escalated += 1;
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(guild_id, question_id = q.id, level, error = %err, "Failed to record Q&A escalation after alert delivery");
                }
            }
        }
    }

    if escalated > 0 {
        info!(guild_id, escalated, "Completed Q&A stale escalation sweep");
    }
    escalated
}

async fn post_stale_escalation_alert(
    http: &serenity::Http,
    channel_id: ChannelId,
    helper_role_id: Option<RoleId>,
    q: &QaQuestionRow,
    level: i64,
    tier_label: &str,
) -> bool {
    let accent = match level {
        3 => Color::RED,
        2 => Color::ORANGE,
        _ => Color::GOLD,
    };
    let ping_line = match (level, helper_role_id) {
        (3, Some(role)) => format!("<@&{}> — ", role.get()),
        (1, Some(role)) => format!("<@&{}> — ", role.get()),
        _ => String::new(),
    };

    let allowed_mentions = if let Some(role) = helper_role_id
        && (level == 1 || level == 3)
    {
        CreateAllowedMentions::new().roles(vec![role])
    } else {
        CreateAllowedMentions::new()
    };

    let mut buttons = vec![
        CreateButton::new(format!("{ANSWER_BTN_PREFIX}{}", q.id))
            .label("Answer Question")
            .emoji(unicode_emoji("💬"))
            .style(ButtonStyle::Primary),
    ];
    if let Some(tid) = q.forum_thread_id.and_then(from_db_id) {
        buttons.push(
            CreateButton::new_link(super::forum::forum_thread_url(q.guild_id as u64, tid.get()))
                .label("Jump to Forum Post")
                .emoji(unicode_emoji("📌")),
        );
    }
    buttons.push(
        CreateButton::new(HUB_BTN_BROWSE)
            .label("Browse Q&A")
            .emoji(unicode_emoji("📚"))
            .style(ButtonStyle::Secondary),
    );

    let card = vec![container(
        accent,
        vec![
            text(format!("### ⏰ Unanswered Q&A Question · Level {level}")),
            text(format!(
                "{ping_line}**#{id} — {title}**\n-# Category: {cat} · {tier_label}",
                id = q.id,
                title = truncate_chars(&q.title, 180),
                cat = truncate_chars(&q.category_name, 50),
            )),
            divider(),
            text(truncate_chars(&q.body, 500)),
            divider(),
            button_row(buttons),
        ],
    )];

    match channel_id
        .widen()
        .send_message(http, v2_channel_message(card, allowed_mentions))
        .await
    {
        Ok(_) => true,
        Err(err) => {
            warn!(
                question_id = q.id,
                channel_id = channel_id.get(),
                error = %err,
                "Failed to post Q&A stale escalation alert"
            );
            false
        }
    }
}

/// Background worker: hourly reconciliation ensuring cached `vote_score` & `answer_count` stay exact
/// across all active guilds.
pub fn spawn_qa_counter_reconciliation_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(RECONCILE_SWEEP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    for guild_id in state.active_guild_ids().await {
                        if state.shutdown.is_cancelled() {
                            break;
                        }
                        match qa::reconcile_counters(&state.pool, guild_id).await {
                            Ok((qf, af)) if qf > 0 || af > 0 => {
                                info!(
                                    guild_id,
                                    questions_fixed = qf,
                                    answers_fixed = af,
                                    "Reconciled Q&A counters"
                                );
                            }
                            Ok(_) => {}
                            Err(err) => {
                                warn!(
                                    guild_id,
                                    error = %err,
                                    "Failed to reconcile Q&A counters for guild"
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}
