use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateContainerComponent, GuildId, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::rehearsal::{
    EVENT_PRONOUN_ENFORCEMENT, MAX_SWEEP_SAMPLE_EVENTS, SEVERITY_ACTION, SEVERITY_CIRCUIT_BREAKER,
    SEVERITY_INFO, SEVERITY_WARNING, ShadowEventPayload,
};
use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

use super::pronouns::{matches_pronoun_policy, pronoun_buttons_row, resolve_pronoun_config};
use super::reconcile::{
    ExistingMemberPolicy, is_member_at_or_above_bot, is_member_grandfathered, is_staff_member,
    member_top_role_rank, reconcile_missed_joins_once, resolve_effective_grandfather_cutoff,
};

const JOB_ENFORCE_PRONOUNS: &str = "enforce_pronouns";

/// Absolute upper bound on how many members a single pronoun-enforcement sweep may revert before
/// tripping the safety circuit breaker.
pub const ENFORCEMENT_CIRCUIT_BREAKER_MAX_COUNT: usize = 25;
/// Minimum `@Member` role holder count before the percentage-based circuit breaker applies.
pub const ENFORCEMENT_CIRCUIT_BREAKER_MIN_HOLDERS: usize = 50;
/// Maximum percentage of `@Member` holders a single sweep may revert when `holders >= 50`.
pub const ENFORCEMENT_CIRCUIT_BREAKER_MAX_PERCENT: usize = 5;
/// Collapse individual `#mod-log` cards into one digest embed when strictly more than this many
/// members are reverted in a single sweep.
pub const ENFORCEMENT_DIGEST_THRESHOLD: usize = 5;
/// Gentle pacing delay between Discord REST mutations/DMs during sweeps (skipped in unit tests).
const ENFORCEMENT_REST_PACING_MS: u64 = 350;

#[derive(Debug, Clone, Copy)]
pub struct EnforcementMemberInput<'a> {
    pub is_bot: bool,
    pub is_owner: bool,
    pub is_pending: bool,
    pub is_staff: bool,
    pub above_or_equal_bot: bool,
    pub has_member_role: bool,
    pub joined_at: Option<DateTime<Utc>>,
    pub effective_name: Option<&'a str>,
}

/// Pure, unit-testable check determining whether a single member is a candidate for pronoun
/// enforcement revert (missing pronouns while holding `@Member`), respecting staff exemption
/// and grandfathering cutoff protection.
pub fn should_revert_member_for_pronouns(
    input: &EnforcementMemberInput<'_>,
    pronoun_re: &Regex,
    policy: ExistingMemberPolicy,
    grandfather_cutoff: Option<DateTime<Utc>>,
) -> bool {
    if input.is_bot
        || input.is_owner
        || input.is_pending
        || input.is_staff
        || input.above_or_equal_bot
        || !input.has_member_role
    {
        return false;
    }
    if is_member_grandfathered(input.joined_at, policy, grandfather_cutoff) {
        return false;
    }
    !input
        .effective_name
        .is_some_and(|n| matches_pronoun_policy(n, pronoun_re))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnforcementSweepDecision {
    NoCandidates,
    AuditOnly {
        would_affect: usize,
        total_member_holders: usize,
    },
    CircuitBreakerTripped {
        would_affect: usize,
        total_member_holders: usize,
        reason: String,
    },
    Proceed {
        count: usize,
    },
}

/// Evaluate whether an enforcement sweep should proceed, log-only (`audit_only`), or abort via
/// the safety circuit breaker (`> 25` members OR `> 5%` of `@Member` holders when `>= 50` holders).
pub fn evaluate_enforcement_sweep_decision(
    policy: ExistingMemberPolicy,
    candidate_count: usize,
    total_member_holders: usize,
) -> EnforcementSweepDecision {
    if candidate_count == 0 {
        return EnforcementSweepDecision::NoCandidates;
    }
    if policy == ExistingMemberPolicy::AuditOnly {
        return EnforcementSweepDecision::AuditOnly {
            would_affect: candidate_count,
            total_member_holders,
        };
    }
    if candidate_count > ENFORCEMENT_CIRCUIT_BREAKER_MAX_COUNT {
        return EnforcementSweepDecision::CircuitBreakerTripped {
            would_affect: candidate_count,
            total_member_holders,
            reason: format!(
                "Sweep would revert {candidate_count} members (exceeds max {ENFORCEMENT_CIRCUIT_BREAKER_MAX_COUNT} per sweep)."
            ),
        };
    }
    if total_member_holders >= ENFORCEMENT_CIRCUIT_BREAKER_MIN_HOLDERS
        && candidate_count.saturating_mul(100)
            > total_member_holders.saturating_mul(ENFORCEMENT_CIRCUIT_BREAKER_MAX_PERCENT)
    {
        let pct = (candidate_count as f64 * 100.0) / (total_member_holders as f64);
        return EnforcementSweepDecision::CircuitBreakerTripped {
            would_affect: candidate_count,
            total_member_holders,
            reason: format!(
                "Sweep would revert {candidate_count} of {total_member_holders} holders ({pct:.1}%, exceeding {ENFORCEMENT_CIRCUIT_BREAKER_MAX_PERCENT}% safety threshold)."
            ),
        };
    }
    EnforcementSweepDecision::Proceed {
        count: candidate_count,
    }
}

/// Candidate metadata passed into [`build_pronoun_enforcement_shadow_events`] during Rehearsal Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementRehearsalTarget {
    pub user_id: u64,
    pub display_name: String,
    pub has_new_in_town: bool,
}

/// Resolved role and channel display labels used to render plain-English Rehearsal Mode shadow logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementRehearsalLabels {
    pub member_role_name: String,
    pub unapproved_role_name: String,
    pub new_in_town_role_name: Option<String>,
    pub waiting_room_name: String,
    pub waiting_room_channel_id: Option<u64>,
    pub mod_log_name: Option<String>,
    pub mod_log_channel_id: Option<u64>,
}

/// Build the summary `pronoun_enforcement` shadow event plus up to [`MAX_SWEEP_SAMPLE_EVENTS`]
/// per-member sample events for a Rehearsal Mode sweep (pure, zero side effects).
pub fn build_pronoun_enforcement_shadow_events(
    guild_id: u64,
    policy: ExistingMemberPolicy,
    total_member_holders: usize,
    targets: &[EnforcementRehearsalTarget],
    labels: &EnforcementRehearsalLabels,
) -> Vec<ShadowEventPayload> {
    let decision = evaluate_enforcement_sweep_decision(policy, targets.len(), total_member_holders);
    let summary_channel = labels.mod_log_channel_id.or(labels.waiting_room_channel_id);
    let member_role = &labels.member_role_name;
    let unapproved_role = &labels.unapproved_role_name;
    let waiting_room = &labels.waiting_room_name;

    let (summary_event, sample_severity, sample_blocked) = match decision {
        EnforcementSweepDecision::NoCandidates => (
            ShadowEventPayload::new(
                guild_id,
                EVENT_PRONOUN_ENFORCEMENT,
                SEVERITY_INFO,
                format!(
                    "Pronoun enforcement dry-run scanned {total_member_holders} @{member_role} holder(s); 0 candidates require action (policy: {}).",
                    policy.as_str()
                ),
            )
            .channel(summary_channel)
            .planned_actions(vec![
                "No members missing pronouns under current policy and grandfathering cutoff."
                    .to_string(),
            ])
            .blocked_reason(
                "Rehearsal Mode active: zero role changes, DMs, or channel posts sent.",
            ),
            SEVERITY_INFO,
            "Rehearsal Mode active: zero role changes, DMs, or waiting-room pings sent.",
        ),
        EnforcementSweepDecision::AuditOnly {
            would_affect,
            total_member_holders,
        } => (
            ShadowEventPayload::new(
                guild_id,
                EVENT_PRONOUN_ENFORCEMENT,
                SEVERITY_INFO,
                format!(
                    "Pronoun enforcement dry-run found {would_affect} of {total_member_holders} @{member_role} holder(s) missing pronouns (audit_only policy)."
                ),
            )
            .channel(summary_channel)
            .planned_actions(vec![
                format!(
                    "Audit-only policy active: would log {would_affect} candidate(s) without removing @{member_role} or sending DMs"
                ),
                "Switch policy or run Instant Grandfathering Cutoff before Go Live.".to_string(),
            ])
            .blocked_reason(
                "Rehearsal Mode active (and audit_only policy): zero role changes, DMs, or channel posts sent.",
            ),
            SEVERITY_INFO,
            "Rehearsal Mode active (audit_only policy): zero role changes, DMs, or waiting-room pings sent.",
        ),
        EnforcementSweepDecision::CircuitBreakerTripped {
            would_affect,
            total_member_holders,
            reason,
        } => {
            let alert_dest = labels
                .mod_log_name
                .as_deref()
                .map(|n| format!("#{n}"))
                .unwrap_or_else(|| "#mod-log".to_string());
            (
                ShadowEventPayload::new(
                    guild_id,
                    EVENT_PRONOUN_ENFORCEMENT,
                    SEVERITY_CIRCUIT_BREAKER,
                    format!("Pronoun enforcement circuit breaker tripped: {reason}"),
                )
                .channel(summary_channel)
                .planned_actions(vec![
                    format!(
                        "Detected {would_affect} of {total_member_holders} @{member_role} holder(s) missing pronouns"
                    ),
                    format!("Circuit breaker paused sweep; would post safety alert to {alert_dest}"),
                    "Run Instant Grandfathering Cutoff before Go Live to protect existing members."
                        .to_string(),
                ])
                .blocked_reason(
                    "Safety circuit breaker tripped and Rehearsal Mode active: zero role mutations, DMs, waiting-room pings, or mod-log alerts sent.",
                ),
                SEVERITY_WARNING,
                "Safety circuit breaker tripped and Rehearsal Mode active: zero changes performed.",
            )
        }
        EnforcementSweepDecision::Proceed { count } => {
            let mut actions = vec![
                format!(
                    "Remove @{member_role} and assign @{unapproved_role} for {count} member(s)"
                ),
                format!(
                    "Send pronoun reminder DM to each member (fallback: ping in #{waiting_room})"
                ),
            ];
            if let Some(ref ml) = labels.mod_log_name {
                if count > ENFORCEMENT_DIGEST_THRESHOLD {
                    actions.push(format!("Post 1 digest summary card in #{ml}"));
                } else {
                    actions.push(format!("Post {count} individual revert card(s) in #{ml}"));
                }
            }
            (
                ShadowEventPayload::new(
                    guild_id,
                    EVENT_PRONOUN_ENFORCEMENT,
                    SEVERITY_ACTION,
                    format!(
                        "Pronoun enforcement dry-run would revert {count} of {total_member_holders} @{member_role} holder(s) to @{unapproved_role} (policy: {}).",
                        policy.as_str()
                    ),
                )
                .channel(summary_channel)
                .planned_actions(actions)
                .blocked_reason(
                    "Rehearsal Mode active: zero role mutations, DMs, waiting-room pings, or mod-log posts sent.",
                ),
                SEVERITY_ACTION,
                "Rehearsal Mode active: zero role changes, DMs, or waiting-room pings sent.",
            )
        }
    };

    let mut events = Vec::with_capacity(1 + targets.len().min(MAX_SWEEP_SAMPLE_EVENTS));
    events.push(summary_event);

    for target in targets.iter().take(MAX_SWEEP_SAMPLE_EVENTS) {
        let mut planned = vec![
            format!("Assign @{unapproved_role}"),
            format!("Remove @{member_role}"),
        ];
        if target.has_new_in_town
            && let Some(ref nit) = labels.new_in_town_role_name
        {
            planned.push(format!("Remove @{nit}"));
        }
        planned.push(format!(
            "Send pronoun reminder DM (fallback: ping in #{waiting_room})"
        ));
        if let Some(ref ml) = labels.mod_log_name {
            planned.push(format!("Post revert entry in #{ml}"));
        }
        events.push(
            ShadowEventPayload::new(
                guild_id,
                EVENT_PRONOUN_ENFORCEMENT,
                sample_severity,
                format!(
                    "Would revert {} for missing pronouns (remove @{member_role}, assign @{unapproved_role})",
                    target.display_name
                ),
            )
            .actor(target.user_id, &target.display_name)
            .channel(labels.waiting_room_channel_id.or(labels.mod_log_channel_id))
            .planned_actions(planned)
            .blocked_reason(sample_blocked),
        );
    }

    events
}

/// Periodically verify approved members still display pronouns and catch any missed downtime joins.
/// Uses persistent `scheduled_job_runs` so restarts do not starve the hourly cadence, and reads the
/// live `DiscordHandle` on each tick so gateway reconnects never use a stale cache.
pub fn spawn_enforce_pronouns_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        // Brief initial delay so guild member chunking completes first.
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }

        // Check every 10 minutes whether the hourly run is due (created AFTER startup sleep so
        // the immediate t=0 tick never causes a startup double-sweep).
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    let gcfg = state.guild_config(gid).await;
                    if !gcfg.approval_ready() {
                        continue;
                    }
                    if db::jobs::is_due(
                        &state.pool,
                        gid,
                        JOB_ENFORCE_PRONOUNS,
                        chrono::Duration::hours(1),
                    )
                    .await
                    .unwrap_or(false)
                        && run_pronoun_enforcement_once(
                            &handle.http,
                            &handle.cache,
                            &state,
                            GuildId::new(gid),
                            &gcfg,
                        )
                        .await
                    {
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_ENFORCE_PRONOUNS).await;
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping hourly pronoun enforcement task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Returns `true` when the guild was cached and the enforcement sweep executed.
pub async fn run_pronoun_enforcement_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if !gcfg.approval_ready() {
        return false;
    }
    let (Some(member_role_raw), Some(unapproved_role_raw)) = (
        gcfg.approval_member_role_id,
        gcfg.approval_unapproved_role_id,
    ) else {
        return false;
    };

    let gid = guild_id.get();
    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let new_in_town_role = gcfg.welcome_new_in_town_role_id.map(RoleId::new);
    let bot_user_id = cache.current_user().id;
    let (re, _) = resolve_pronoun_config(state, guild_id).await;
    let policy = ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, gcfg).await;

    // Reconcile any missed downtime joins before checking approved members for missing pronouns.
    let _ = reconcile_missed_joins_once(http, cache, state, guild_id, "hourly_enforcement", false)
        .await;

    struct EnforcementSweep {
        guild_name: String,
        total_member_holders: usize,
        revert_targets: Vec<(UserId, String, bool)>, // (uid, display_name, has_new_in_town)
        rehearsal_labels: EnforcementRehearsalLabels,
    }

    let sweep: Option<EnforcementSweep> = cache.guild(guild_id).and_then(|guild| {
        let role_positions: HashMap<RoleId, i16> =
            guild.roles.iter().map(|r| (r.id, r.position)).collect();
        let bot_is_owner = bot_user_id == guild.owner_id;
        let bot_top_rank = guild
            .members
            .get(&bot_user_id)
            .and_then(|bot_m| member_top_role_rank(&bot_m.roles, &role_positions));

        // Do not mark the hourly enforcement run complete before the bot's own member/roles load.
        if !bot_is_owner && bot_top_rank.is_none() {
            return None;
        }

        let member_role_name = guild
            .roles
            .get(&member_role)
            .map(|r| r.name.to_string())
            .unwrap_or_else(|| "Member".to_string());
        let unapproved_role_name = guild
            .roles
            .get(&unapproved_role)
            .map(|r| r.name.to_string())
            .unwrap_or_else(|| "Unapproved".to_string());
        let new_in_town_role_name = new_in_town_role.map(|rid| {
            guild
                .roles
                .get(&rid)
                .map(|r| r.name.to_string())
                .unwrap_or_else(|| "New In Town".to_string())
        });
        let waiting_room_name = gcfg
            .approval_waiting_room_channel_id
            .and_then(|cid| guild.viewable_channels.get(&ChannelId::new(cid)))
            .map(|ch| ch.base.name.to_string())
            .unwrap_or_else(|| "waiting-room".to_string());
        let mod_log_name = gcfg.mod_log_channel_id.map(|cid| {
            guild
                .viewable_channels
                .get(&ChannelId::new(cid))
                .map(|ch| ch.base.name.to_string())
                .unwrap_or_else(|| "mod-log".to_string())
        });

        let mut total_member_holders = 0usize;
        let mut revert_targets = Vec::new();

        for member in guild.members.iter() {
            if !member.user.bot() && member.roles.contains(&member_role) {
                total_member_holders += 1;
            }
            let member_rank = member_top_role_rank(&member.roles, &role_positions);
            let is_staff = is_staff_member(
                &state.config,
                gcfg,
                member.user.id.get(),
                &member.roles,
                guild.member_permissions(member),
            );
            let joined_at = member
                .joined_at
                .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0));
            let effective_name = member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref());

            let input = EnforcementMemberInput {
                is_bot: member.user.bot(),
                is_owner: member.user.id == guild.owner_id,
                is_pending: member.pending(),
                is_staff,
                above_or_equal_bot: is_member_at_or_above_bot(
                    member_rank,
                    bot_top_rank,
                    bot_is_owner,
                ),
                has_member_role: member.roles.contains(&member_role),
                joined_at,
                effective_name,
            };
            if should_revert_member_for_pronouns(&input, &re, policy, grandfather_cutoff) {
                let has_nit = new_in_town_role.is_some_and(|nit| member.roles.contains(&nit));
                revert_targets.push((member.user.id, member.display_name().to_string(), has_nit));
            }
        }

        Some(EnforcementSweep {
            guild_name: guild.name.to_string(),
            total_member_holders,
            revert_targets,
            rehearsal_labels: EnforcementRehearsalLabels {
                member_role_name,
                unapproved_role_name,
                new_in_town_role_name,
                waiting_room_name,
                waiting_room_channel_id: gcfg.approval_waiting_room_channel_id,
                mod_log_name,
                mod_log_channel_id: gcfg.mod_log_channel_id,
            },
        })
    });

    let Some(sweep) = sweep else {
        return false;
    };

    if gcfg.rehearsal_mode {
        let rehearsal_targets: Vec<EnforcementRehearsalTarget> = sweep
            .revert_targets
            .iter()
            .map(|(uid, name, has_nit)| EnforcementRehearsalTarget {
                user_id: uid.get(),
                display_name: name.clone(),
                has_new_in_town: *has_nit,
            })
            .collect();
        let events = build_pronoun_enforcement_shadow_events(
            gid,
            policy,
            sweep.total_member_holders,
            &rehearsal_targets,
            &sweep.rehearsal_labels,
        );
        for ev in &events {
            crate::bot::rehearsal::record_shadow_event(state, ev).await;
        }
        info!(
            guild_id = gid,
            candidates = sweep.revert_targets.len(),
            total_member_holders = sweep.total_member_holders,
            policy = policy.as_str(),
            "Rehearsal Mode pronoun enforcement dry-run recorded (zero role mutations, DMs, or posts)"
        );
        return true;
    }

    match evaluate_enforcement_sweep_decision(
        policy,
        sweep.revert_targets.len(),
        sweep.total_member_holders,
    ) {
        EnforcementSweepDecision::NoCandidates => return true,
        EnforcementSweepDecision::AuditOnly {
            would_affect,
            total_member_holders,
        } => {
            info!(
                guild_id = gid,
                would_affect,
                total_member_holders,
                "Audit-only pronoun enforcement sweep complete (zero role changes, DMs, or pings)"
            );
            return true;
        }
        EnforcementSweepDecision::CircuitBreakerTripped {
            would_affect,
            total_member_holders,
            reason,
        } => {
            warn!(
                guild_id = gid,
                policy = policy.as_str(),
                would_affect,
                total_member_holders,
                reason = %reason,
                "Pronoun enforcement circuit breaker tripped; aborting sweep without mutating members"
            );
            let dashboard_note = crate::bot::dashboard_guild_url(state, gid, "configuration")
                .map(|u| format!("[Open Setup & Settings]({u})"))
                .unwrap_or_else(|| "**Staff Dashboard → Setup & Settings**".to_string());
            let summary = format!(
                "{reason}\nNo roles were removed, no DMs were sent, and no waiting-room pings were posted.\n\
                 Review your **Existing-Member Policy** (`{}`) and **Grandfathering Cutoff** in {dashboard_note} (or run `/setup`).",
                policy.as_str()
            );
            let card = ModLogCard::new("🛑 Pronoun Enforcement Paused (Safety Limit)", Color::RED)
                .summary(summary)
                .field(
                    "Would Affect",
                    format!(
                        "**{would_affect}** of **{total_member_holders}** <@&{member_role_raw}> holders"
                    ),
                )
                .field("Current Policy", format!("`{}`", policy.as_str()));
            if gcfg.mod_log_channel_id.is_some() {
                send_mod_log_v2(http, state, guild_id, card).await;
            } else if let Some(alert_cid) = gcfg.flag_alert_channel_id
                && crate::bot::channel_belongs_to_guild(cache, gid, alert_cid)
            {
                let fallback_card = vec![container(
                    Color::RED,
                    vec![
                        text("## 🛑 Pronoun Enforcement Paused (Safety Limit)"),
                        divider(),
                        text(format!(
                            "{reason}\n\nNo roles were changed. Would affect **{would_affect}** of **{total_member_holders}** <@&{member_role_raw}> holders.\nAdjust **Existing-Member Policy** (`{}`) and **Grandfathering** in {dashboard_note}.",
                            policy.as_str()
                        )),
                    ],
                )];
                let _ = ChannelId::new(alert_cid)
                    .widen()
                    .send_message(
                        http,
                        v2_channel_message(fallback_card, CreateAllowedMentions::new()),
                    )
                    .await;
            }
            return true;
        }
        EnforcementSweepDecision::Proceed { count } => {
            info!(
                guild_id = gid,
                count,
                policy = policy.as_str(),
                "Enforcing pronoun policy on members missing pronouns"
            );
        }
    }

    let waiting_room_mention = gcfg
        .approval_waiting_room_channel_id
        .map(|cid| format!("<#{cid}>"))
        .unwrap_or_else(|| "the waiting room".to_string());
    let unapproved_role_mention = format!("<@&{unapproved_role_raw}>");

    struct RevertedRecord {
        user_id: UserId,
        display_name: String,
        dm_sent: bool,
    }
    let mut reverted_records: Vec<RevertedRecord> = Vec::new();

    // Sweep 2: Revert approved members whose nickname no longer includes pronouns.
    for (idx, (user_id, cached_display_name, _cached_has_nit)) in
        sweep.revert_targets.into_iter().enumerate()
    {
        if state.shutdown.is_cancelled() {
            return false;
        }
        if idx > 0 && !cfg!(test) {
            tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => return false,
                _ = tokio::time::sleep(Duration::from_millis(ENFORCEMENT_REST_PACING_MS)) => {}
            }
        }
        if state.approvals_in_flight.contains(&(gid, user_id.get()))
            || state.onboarding_in_flight.contains(&(gid, user_id.get()))
        {
            continue;
        }

        // REST-verify live member state before reverting so stale cache snapshots never revert
        // someone who just added pronouns, was promoted, or already left the server.
        let live_member = match guild_id.member(http, user_id).await {
            Ok(m) => m,
            Err(serenity::Error::Http(http_err))
                if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                continue;
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    user = %cached_display_name,
                    error = %err,
                    "Skipping pronoun revert: failed to REST-verify live member state"
                );
                continue;
            }
        };

        let live_joined_at = live_member
            .joined_at
            .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0));
        let live_effective_name = live_member
            .nick
            .as_deref()
            .or(live_member.user.global_name.as_deref());

        let live_should_revert = cache.guild(guild_id).is_some_and(|guild| {
            let role_positions: HashMap<RoleId, i16> =
                guild.roles.iter().map(|r| (r.id, r.position)).collect();
            let bot_is_owner = bot_user_id == guild.owner_id;
            let bot_top_rank = guild
                .members
                .get(&bot_user_id)
                .and_then(|bot_m| member_top_role_rank(&bot_m.roles, &role_positions));
            let live_rank = member_top_role_rank(&live_member.roles, &role_positions);
            let is_staff = is_staff_member(
                &state.config,
                gcfg,
                live_member.user.id.get(),
                &live_member.roles,
                guild.member_permissions(&live_member),
            );
            let live_input = EnforcementMemberInput {
                is_bot: live_member.user.bot(),
                is_owner: live_member.user.id == guild.owner_id,
                is_pending: live_member.pending(),
                is_staff,
                above_or_equal_bot: is_member_at_or_above_bot(
                    live_rank,
                    bot_top_rank,
                    bot_is_owner,
                ),
                has_member_role: live_member.roles.contains(&member_role),
                joined_at: live_joined_at,
                effective_name: live_effective_name,
            };
            should_revert_member_for_pronouns(&live_input, &re, policy, grandfather_cutoff)
        });
        if !live_should_revert {
            continue;
        }

        if state.approvals_in_flight.contains(&(gid, user_id.get()))
            || state.onboarding_in_flight.contains(&(gid, user_id.get()))
        {
            continue;
        }

        let display_name = live_member.display_name().to_string();
        let has_nit = new_in_town_role.is_some_and(|nit| live_member.roles.contains(&nit));
        let already_had_unapproved = live_member.roles.contains(&unapproved_role);

        if !already_had_unapproved
            && let Err(reason) =
                super::check_onboarding_grant(cache, guild_id, unapproved_role, gcfg)
        {
            warn!(
                guild_id = gid,
                reason, "Skipping unsafe onboarding role in pronoun enforcement"
            );
            continue;
        }
        if !already_had_unapproved
            && let Err(err) = http
                .add_member_role(
                    guild_id,
                    user_id,
                    unapproved_role,
                    Some("Pronoun policy enforcement."),
                )
                .await
        {
            warn!(user = %display_name, error = %err, "Skipping pronoun revert (could not assign unapproved role)");
            continue;
        }

        if let Err(err) = http
            .remove_member_role(
                guild_id,
                user_id,
                member_role,
                Some("Pronoun policy enforcement."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Failed to remove member role during pronoun revert; rolling back unapproved role");
            if !already_had_unapproved
                && let Err(rb_err) = http
                    .remove_member_role(
                        guild_id,
                        user_id,
                        unapproved_role,
                        Some("Rollback pronoun revert after member role removal failed."),
                    )
                    .await
            {
                warn!(
                    guild_id = gid,
                    user = %display_name,
                    error = %rb_err,
                    "Failed to roll back unapproved role after member role removal failure"
                );
            }
            continue;
        }

        if has_nit && let Some(nit_role) = new_in_town_role {
            let _ = http
                .remove_member_role(
                    guild_id,
                    user_id,
                    nit_role,
                    Some("Pronoun policy enforcement."),
                )
                .await;
        }

        let _ =
            db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), false).await;
        let revert_reason = if has_nit {
            "Reverted to Unapproved: nickname missing pronouns [had_new_in_town]"
        } else {
            "Reverted to Unapproved: nickname missing pronouns"
        };
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            "pronoun_revert",
            Some(user_id.get()),
            None,
            bot_user_id.get(),
            revert_reason,
        )
        .await;
        let _ = db::admin_audit::record(
            &state.pool,
            db::admin_audit::AuditEntry::new(
                guild_id.get(),
                db::admin_audit::AuditCategory::Onboarding,
                "onboarding.pronoun_reverted",
                "Automatically reverted member to Unapproved (missing pronouns)",
            )
            .system_actor()
            .target_member(user_id.get(), &display_name)
            .details(serde_json::json!({
                "had_new_in_town": has_nit,
                "automatic": true,
            })),
        )
        .await;

        let dm_card = vec![container(
            Color::ORANGE,
            vec![
                text(format!(
                    "## 👋 Quick Pronoun Check\nHey there! Looks like your nickname on **{}** doesn't have pronouns anymore, so your access is paused for now.",
                    sweep.guild_name
                )),
                divider(),
                text(format!(
                    "Head over to {waiting_room_mention} and tap a pronoun button (or run `/pronouns`) to hop right back in!"
                )),
            ],
        )];
        let dm_sent = match user_id.create_dm_channel(http).await {
            Ok(dm) => dm
                .id
                .widen()
                .send_message(
                    http,
                    v2_channel_message(dm_card, CreateAllowedMentions::new()),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };

        // Fallback to waiting-room ping if member has DMs disabled so they aren't silently locked out.
        if !dm_sent
            && let Some(wr_id) = gcfg.approval_waiting_room_channel_id
            && crate::bot::channel_belongs_to_guild(cache, gid, wr_id)
        {
            let card = container(
                Color::ORANGE,
                vec![
                    text(format!(
                        "### 👋 Quick Pronoun Check, <@{}>\nLooks like your nickname is missing pronouns, so your server access is paused for now. Pick a button below (or run `/pronouns`) to hop right back in!",
                        user_id.get()
                    )),
                    divider(),
                    CreateContainerComponent::ActionRow(pronoun_buttons_row()),
                ],
            );
            if let Ok(sent) = ChannelId::new(wr_id)
                .widen()
                .send_message(
                    http,
                    v2_channel_message(
                        vec![card],
                        CreateAllowedMentions::new().users(vec![user_id]),
                    ),
                )
                .await
            {
                let greeting_key = (gid, user_id.get());
                if let Some((_, (old_ch, old_msg, _))) =
                    state.waiting_room_greetings.remove(&greeting_key)
                {
                    let _ = ChannelId::new(old_ch)
                        .widen()
                        .delete_message(
                            http,
                            serenity::MessageId::new(old_msg),
                            Some("Replacing older waiting room greeting."),
                        )
                        .await;
                }
                state.record_waiting_room_greeting(
                    gid,
                    user_id.get(),
                    wr_id,
                    sent.id.get(),
                    std::time::Instant::now(),
                );
            }
        }

        reverted_records.push(RevertedRecord {
            user_id,
            display_name,
            dm_sent,
        });
    }

    // Collapse mod-log output into one digest card when > 5 members were reverted in a sweep.
    if reverted_records.len() > ENFORCEMENT_DIGEST_THRESHOLD {
        let dm_ok_count = reverted_records.iter().filter(|r| r.dm_sent).count();
        let wr_ping_count = reverted_records.len() - dm_ok_count;
        let lines: Vec<String> = reverted_records
            .iter()
            .map(|r| {
                let notify = if r.dm_sent {
                    "DM sent"
                } else {
                    "waiting-room ping"
                };
                format!(
                    "• **{}** (<@{}>) — {notify}",
                    r.display_name,
                    r.user_id.get()
                )
            })
            .collect();
        let digest_card = ModLogCard::new(
            format!(
                "🔄 Missing Pronouns Digest ({} Reverted)",
                reverted_records.len()
            ),
            Color::ORANGE,
        )
        .summary(format!(
            "Moved **{}** members missing pronouns back to {unapproved_role_mention}.",
            reverted_records.len()
        ))
        .field(
            "Notifications",
            format!("{dm_ok_count} DM sent · {wr_ping_count} waiting-room ping"),
        )
        .field("Members", safe_v2_text(&lines.join("\n"), 1_500));
        send_mod_log_v2(http, state, guild_id, digest_card).await;
    } else {
        for rec in reverted_records {
            let mod_card = ModLogCard::new("🔄 Missing Pronouns (Reverted)", Color::ORANGE)
                .summary(format!(
                    "Nickname was missing pronouns, so they were moved back to {unapproved_role_mention}."
                ))
                .field(
                    "Member",
                    format!("{} (<@{}>)", rec.display_name, rec.user_id.get()),
                )
                .field(
                    "Notification",
                    if rec.dm_sent {
                        "DM sent"
                    } else {
                        "DMs closed (pinged in waiting room)"
                    },
                );
            send_mod_log_v2(http, state, guild_id, mod_card).await;
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_PRONOUN_REGEX;

    fn default_re() -> Regex {
        Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    }

    fn base_enforcement_input<'a>() -> EnforcementMemberInput<'a> {
        EnforcementMemberInput {
            is_bot: false,
            is_owner: false,
            is_pending: false,
            is_staff: false,
            above_or_equal_bot: false,
            has_member_role: true,
            joined_at: Some(Utc::now()),
            effective_name: Some("Alex"),
        }
    }

    #[test]
    fn staff_members_are_always_exempt_from_pronoun_enforcement() {
        let re = default_re();
        let staff = EnforcementMemberInput {
            is_staff: true,
            effective_name: Some("ModWithoutPronouns"),
            ..base_enforcement_input()
        };
        assert!(!should_revert_member_for_pronouns(
            &staff,
            &re,
            ExistingMemberPolicy::EnforceAll,
            None
        ));
        assert!(!should_revert_member_for_pronouns(
            &staff,
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            Some(Utc::now() - chrono::Duration::days(30))
        ));
    }

    #[test]
    fn new_joins_only_protects_grandfathered_existing_members_and_catches_new_joins() {
        let re = default_re();
        let now = Utc::now();
        let cutoff = now - chrono::Duration::days(1);

        let veteran = EnforcementMemberInput {
            joined_at: Some(now - chrono::Duration::days(180)),
            effective_name: Some("VeteranNoPronouns"),
            ..base_enforcement_input()
        };
        assert!(!should_revert_member_for_pronouns(
            &veteran,
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));

        // Unknown join time or missing cutoff under new_joins_only fails safe (never demotes).
        let unknown_join = EnforcementMemberInput {
            joined_at: None,
            ..veteran
        };
        assert!(!should_revert_member_for_pronouns(
            &unknown_join,
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));
        assert!(!should_revert_member_for_pronouns(
            &base_enforcement_input(),
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            None,
        ));

        // Member joining AFTER cutoff without pronouns IS reverted.
        let newcomer = EnforcementMemberInput {
            joined_at: Some(now - chrono::Duration::hours(2)),
            effective_name: Some("NewcomerNoPronouns"),
            ..base_enforcement_input()
        };
        assert!(should_revert_member_for_pronouns(
            &newcomer,
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));

        // Member joining AFTER cutoff WITH pronouns is NOT reverted.
        let compliant_newcomer = EnforcementMemberInput {
            effective_name: Some("Newcomer (they/them)"),
            ..newcomer
        };
        assert!(!should_revert_member_for_pronouns(
            &compliant_newcomer,
            &re,
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));
    }

    #[test]
    fn sweep_decision_handles_audit_only_and_circuit_breakers() {
        // Audit-only never mutates even for huge candidate counts.
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::AuditOnly, 2_500, 2_500),
            EnforcementSweepDecision::AuditOnly {
                would_affect: 2_500,
                total_member_holders: 2_500,
            }
        );

        // Zero candidates is a no-op.
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::EnforceAll, 0, 2_500),
            EnforcementSweepDecision::NoCandidates
        );

        // > 25 absolute limit trips circuit breaker even on a large server (< 5% of 2,500).
        assert!(matches!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::EnforceAll, 26, 2_500),
            EnforcementSweepDecision::CircuitBreakerTripped {
                would_affect: 26,
                ..
            }
        ));
        // Exactly 25 on 2,500 holders (1% <= 5%) proceeds.
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::EnforceAll, 25, 2_500),
            EnforcementSweepDecision::Proceed { count: 25 }
        );

        // > 5% of >= 50 holders trips circuit breaker (e.g., 6 of 100 = 6%, or 3 of 50 = 6%).
        assert!(matches!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::NewJoinsOnly, 6, 100),
            EnforcementSweepDecision::CircuitBreakerTripped {
                would_affect: 6,
                ..
            }
        ));
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::NewJoinsOnly, 5, 100),
            EnforcementSweepDecision::Proceed { count: 5 }
        );
        assert!(matches!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::NewJoinsOnly, 3, 50),
            EnforcementSweepDecision::CircuitBreakerTripped {
                would_affect: 3,
                ..
            }
        ));
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::NewJoinsOnly, 2, 50),
            EnforcementSweepDecision::Proceed { count: 2 }
        );

        // Below 50 holders, percentage threshold does not apply (up to 25).
        assert_eq!(
            evaluate_enforcement_sweep_decision(ExistingMemberPolicy::EnforceAll, 10, 40),
            EnforcementSweepDecision::Proceed { count: 10 }
        );
    }

    #[test]
    fn rehearsal_enforcement_shadow_events_cover_all_decisions_and_cap_samples() {
        let labels = EnforcementRehearsalLabels {
            member_role_name: "Member".to_string(),
            unapproved_role_name: "Waiting".to_string(),
            new_in_town_role_name: Some("Fresh Faces".to_string()),
            waiting_room_name: "waiting-room".to_string(),
            waiting_room_channel_id: Some(501),
            mod_log_name: Some("mod-log".to_string()),
            mod_log_channel_id: Some(502),
        };

        // 0 candidates -> single info summary, 0 samples
        let empty = build_pronoun_enforcement_shadow_events(
            100,
            ExistingMemberPolicy::NewJoinsOnly,
            200,
            &[],
            &labels,
        );
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].severity, SEVERITY_INFO);
        assert_eq!(empty[0].event_type, EVENT_PRONOUN_ENFORCEMENT);

        // 15 candidates out of 500 -> Proceed (3% <= 5%, <= 25): 1 summary ("action") + 10 capped samples
        let fifteen: Vec<EnforcementRehearsalTarget> = (1..=15u64)
            .map(|i| EnforcementRehearsalTarget {
                user_id: i,
                display_name: format!("Member {i}"),
                has_new_in_town: i % 2 == 0,
            })
            .collect();
        let proceed = build_pronoun_enforcement_shadow_events(
            100,
            ExistingMemberPolicy::NewJoinsOnly,
            500,
            &fifteen,
            &labels,
        );
        assert_eq!(proceed.len(), 1 + MAX_SWEEP_SAMPLE_EVENTS);
        assert_eq!(proceed[0].severity, SEVERITY_ACTION);
        assert!(
            proceed[0]
                .planned_actions
                .iter()
                .any(|a| a.contains("digest summary card"))
        );
        // Even member sample includes removing New In Town role
        assert_eq!(proceed[2].actor_user_id, Some(2));
        assert!(
            proceed[2]
                .planned_actions
                .iter()
                .any(|a| a.contains("@Fresh Faces"))
        );
        assert!(
            proceed[2]
                .planned_actions
                .iter()
                .any(|a| a.contains("@Waiting"))
        );

        // Circuit breaker (> 25) -> summary uses "circuit_breaker", samples use "warning"
        let thirty: Vec<EnforcementRehearsalTarget> = (1..=30u64)
            .map(|i| EnforcementRehearsalTarget {
                user_id: i,
                display_name: format!("Veteran {i}"),
                has_new_in_town: false,
            })
            .collect();
        let tripped = build_pronoun_enforcement_shadow_events(
            100,
            ExistingMemberPolicy::EnforceAll,
            2_000,
            &thirty,
            &labels,
        );
        assert_eq!(tripped.len(), 1 + MAX_SWEEP_SAMPLE_EVENTS);
        assert_eq!(tripped[0].severity, SEVERITY_CIRCUIT_BREAKER);
        assert_eq!(tripped[1].severity, SEVERITY_WARNING);
        assert!(
            tripped[0]
                .blocked_reason
                .as_deref()
                .is_some_and(|r| r.contains("circuit breaker"))
        );

        // AuditOnly -> info severity with audit_only context
        let audit = build_pronoun_enforcement_shadow_events(
            100,
            ExistingMemberPolicy::AuditOnly,
            500,
            &fifteen[..2],
            &labels,
        );
        assert_eq!(audit.len(), 3);
        assert_eq!(audit[0].severity, SEVERITY_INFO);
    }
}
