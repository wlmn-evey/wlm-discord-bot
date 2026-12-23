use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, GuildId, GuildMemberFlags, Member, Permissions,
    RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::rehearsal::{
    EVENT_MISSED_JOIN_RECONCILE, MAX_SWEEP_SAMPLE_EVENTS, SEVERITY_ACTION,
    SEVERITY_CIRCUIT_BREAKER, SEVERITY_INFO, SEVERITY_WARNING, ShadowEventPayload,
};
use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::config::AppConfig;
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

use super::events::{OnboardOutcome, onboard_unapproved_member};
use super::pronouns::{matches_pronoun_policy, resolve_pronoun_config};
use super::{ApprovalOutcome, ApprovalPolicy, approve_member_with_handle_policy};

/// Persistent watermark key in `scheduled_job_runs` tracking the last clean onboarding sweep.
pub const JOB_ONBOARDING_RECONCILE: &str = "onboarding_reconcile";

/// Maximum members mutated in a single reconciliation pass (drains larger backlogs gradually).
pub const RECONCILE_MAX_BATCH_PER_PASS: usize = 25;
/// Backlog size above which reconciliation trips its circuit breaker and alerts staff instead of
/// mutating a large pre-existing server population.
pub const RECONCILE_CIRCUIT_BREAKER_THRESHOLD: usize = 100;
/// Gentle delay between Discord REST calls during reconciliation sweeps (skipped in unit tests).
const RECONCILE_REST_PACING_MS: u64 = 250;
/// Cooldown between repeated reconciliation circuit-breaker staff alerts for the same guild.
const RECONCILE_BREAKER_ALERT_COOLDOWN_SECS: u64 = 6 * 3600;

static RECONCILE_BREAKER_ALERTED: LazyLock<DashMap<u64, Instant>> = LazyLock::new(DashMap::new);

/// Per-guild policy governing how existing members are treated by pronoun approval & reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingMemberPolicy {
    /// Only enforce on newcomers joining after `approval_grandfathered_before` (or bot onboarding).
    NewJoinsOnly,
    /// Log summaries only — perform ZERO role removals, waiting-room pings, or DMs.
    AuditOnly,
    /// Explicitly enforce across all non-staff members regardless of join date.
    EnforceAll,
}

impl ExistingMemberPolicy {
    pub fn from_config(raw: &str) -> Self {
        match raw.trim() {
            "audit_only" => Self::AuditOnly,
            "enforce_all" => Self::EnforceAll,
            // Default safely to `NewJoinsOnly` on unknown/unset values so existing servers are protected.
            _ => Self::NewJoinsOnly,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewJoinsOnly => "new_joins_only",
            Self::AuditOnly => "audit_only",
            Self::EnforceAll => "enforce_all",
        }
    }
}

/// Parse an optional RFC3339 timestamp string into `DateTime<Utc>`.
pub fn parse_rfc3339_utc(raw: Option<&str>) -> Option<DateTime<Utc>> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

/// Resolve the effective grandfathering cutoff for a guild under `NewJoinsOnly`:
/// 1. Explicit `gcfg.approval_grandfathered_before`
/// 2. `gcfg.setup_completed_at`
/// 3. `guilds.joined_at` (when the bot first joined/registered the guild)
///
/// Returns `None` for `EnforceAll` or `AuditOnly`, and when it can't be read, so that nobody is
/// swept up by mistake. Anything that only shows who is waiting should say so instead, with
/// [`load_effective_grandfather_cutoff`].
pub async fn resolve_effective_grandfather_cutoff(
    pool: &sqlx::PgPool,
    guild_id: u64,
    gcfg: &ResolvedGuildConfig,
) -> Option<DateTime<Utc>> {
    load_effective_grandfather_cutoff(pool, guild_id, gcfg)
        .await
        .ok()
        .flatten()
}

/// See [`resolve_effective_grandfather_cutoff`].
pub async fn load_effective_grandfather_cutoff(
    pool: &sqlx::PgPool,
    guild_id: u64,
    gcfg: &ResolvedGuildConfig,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    if ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy)
        != ExistingMemberPolicy::NewJoinsOnly
    {
        return Ok(None);
    }
    if let Some(explicit) = parse_rfc3339_utc(gcfg.approval_grandfathered_before.as_deref()) {
        return Ok(Some(explicit));
    }
    if let Some(setup_at) = parse_rfc3339_utc(gcfg.setup_completed_at.as_deref()) {
        return Ok(Some(setup_at));
    }
    let guild = db::guilds::get_guild(pool, guild_id).await?;
    Ok(guild.and_then(|row| parse_rfc3339_utc(Some(&row.joined_at))))
}

/// Convert a Serenity `Member`'s optional `joined_at` timestamp into a UTC `DateTime<Utc>`.
pub fn member_joined_at_utc(member: &Member) -> Option<DateTime<Utc>> {
    member
        .joined_at
        .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0))
}

/// Returns `true` when a member is grandfathered (exempt from retroactive enforcement/reconciliation)
/// under the guild's `ExistingMemberPolicy` and grandfather cutoff.
/// Fails SAFE (`true`) under `NewJoinsOnly` when either the member's `joined_at` or the guild's
/// cutoff timestamp is unavailable so pre-existing servers are never mass-swept.
pub fn is_member_grandfathered(
    member_joined_at: Option<DateTime<Utc>>,
    policy: ExistingMemberPolicy,
    grandfather_cutoff: Option<DateTime<Utc>>,
) -> bool {
    match policy {
        ExistingMemberPolicy::EnforceAll | ExistingMemberPolicy::AuditOnly => false,
        ExistingMemberPolicy::NewJoinsOnly => match (grandfather_cutoff, member_joined_at) {
            (Some(cutoff), Some(joined)) => joined <= cutoff,
            _ => true,
        },
    }
}

/// Returns `true` when a non-bot, non-pending, non-guest, non-restricted member missing
/// `approval_member_role_id` is exempt from access gates (community commands, `/roles`, `/census`,
/// `/pronouns`, and `@Supporter` grants) due to `audit_only` preview mode or an explicit
/// `new_joins_only` grandfathering cutoff (`approval_grandfathered_before` or `setup_completed_at`).
///
/// Security invariants:
/// - NEVER bypasses `@Unapproved` (returns `false` unconditionally when `has_unapproved_role` is true).
/// - Fails CLOSED (`false`) under `NewJoinsOnly` whenever either the explicit cutoff or
///   `member_joined_at` is `None`, preserving stranded-joiner invariants on guilds without a cutoff.
/// - Returns `false` under `EnforceAll`.
pub fn is_member_grandfathered_for_access(
    member_joined_at: Option<DateTime<Utc>>,
    has_unapproved_role: bool,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if has_unapproved_role {
        return false;
    }
    match ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy) {
        ExistingMemberPolicy::AuditOnly => true,
        ExistingMemberPolicy::NewJoinsOnly => {
            let cutoff = parse_rfc3339_utc(gcfg.approval_grandfathered_before.as_deref())
                .or_else(|| parse_rfc3339_utc(gcfg.setup_completed_at.as_deref()));
            match (cutoff, member_joined_at) {
                (Some(cutoff), Some(joined)) => joined <= cutoff,
                _ => false,
            }
        }
        ExistingMemberPolicy::EnforceAll => false,
    }
}

/// Returns `true` when a member is a pre-existing server veteran who must NEVER be enrolled into
/// `@New In Town`, `welcome_queue`, Check-In DMs, or `"🎉 Welcome!"` DMs.
pub fn is_preexisting_member_for_welcome_enrollment(
    member_joined_at: Option<DateTime<Utc>>,
    grandfather_cutoff: Option<DateTime<Utc>>,
    bot_joined_guild_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let Some(joined) = member_joined_at else {
        return false;
    };
    if let Some(cutoff) = grandfather_cutoff
        && joined <= cutoff
    {
        return true;
    }
    if let Some(bot_joined) = bot_joined_guild_at
        && joined <= bot_joined
    {
        return true;
    }
    // On first boot without an explicit cutoff, never treat members who joined >24h ago as fresh arrivals.
    grandfather_cutoff.is_none()
        && bot_joined_guild_at.is_none()
        && now.signed_duration_since(joined) > chrono::Duration::hours(FIRST_BOOT_RECENT_JOIN_HOURS)
}

/// Returns `true` ONLY when a non-bot, non-owner, non-pending, non-guest member genuinely has
/// zero roles (`roles_empty`) AND is not staff, not restricted, and not grandfathered.
/// Prevents `/waitingroom` and `/status` from falsely flagging thousands of existing server members
/// who hold other roles (VIP, Booster, Level, Custom) as "Roleless / Stranded".
#[allow(clippy::too_many_arguments)]
pub fn is_member_stranded_roleless(
    has_unapproved_role: bool,
    has_member_role: bool,
    roles_empty: bool,
    is_staff: bool,
    has_restricted_role: bool,
    joined_at: Option<DateTime<Utc>>,
    policy: ExistingMemberPolicy,
    grandfather_cutoff: Option<DateTime<Utc>>,
) -> bool {
    if has_unapproved_role || has_member_role || is_staff || has_restricted_role {
        return false;
    }
    if !roles_empty {
        return false;
    }
    !is_member_grandfathered(joined_at, policy, grandfather_cutoff)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileSweepPlan {
    NoCandidates,
    AuditOnly { would_affect: usize },
    CircuitBreakerTripped { would_affect: usize, reason: String },
    Proceed { batch_limit: usize, truncated: bool },
}

/// Decide how a missed-join reconciliation pass should execute given policy, candidate backlog,
/// and whether this is the guild's first reconciliation run.
pub fn evaluate_reconcile_sweep_plan(
    policy: ExistingMemberPolicy,
    total_candidates: usize,
    is_first_boot: bool,
) -> ReconcileSweepPlan {
    if total_candidates == 0 {
        return ReconcileSweepPlan::NoCandidates;
    }
    if policy == ExistingMemberPolicy::AuditOnly {
        return ReconcileSweepPlan::AuditOnly {
            would_affect: total_candidates,
        };
    }
    if is_first_boot && total_candidates > RECONCILE_MAX_BATCH_PER_PASS {
        return ReconcileSweepPlan::CircuitBreakerTripped {
            would_affect: total_candidates,
            reason: format!(
                "First-boot reconciliation detected {total_candidates} unapproved/roleless candidates (exceeds safe first-boot limit of {RECONCILE_MAX_BATCH_PER_PASS})."
            ),
        };
    }
    if total_candidates > RECONCILE_CIRCUIT_BREAKER_THRESHOLD {
        return ReconcileSweepPlan::CircuitBreakerTripped {
            would_affect: total_candidates,
            reason: format!(
                "Reconciliation detected {total_candidates} candidates (exceeds safety circuit-breaker limit of {RECONCILE_CIRCUIT_BREAKER_THRESHOLD})."
            ),
        };
    }
    let truncated = total_candidates > RECONCILE_MAX_BATCH_PER_PASS;
    ReconcileSweepPlan::Proceed {
        batch_limit: total_candidates.min(RECONCILE_MAX_BATCH_PER_PASS),
        truncated,
    }
}

/// Candidate metadata passed into [`build_reconcile_shadow_events`] during Rehearsal Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileRehearsalCandidate {
    pub user_id: u64,
    pub display_name: String,
    pub action: MissedJoinAction,
}

/// Resolved role and channel display labels for missed-join reconciliation shadow logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileRehearsalLabels {
    pub member_role_name: String,
    pub unapproved_role_name: String,
    pub new_in_town_role_name: Option<String>,
    pub waiting_room_name: String,
    pub waiting_room_channel_id: Option<u64>,
    pub mod_log_channel_id: Option<u64>,
}

/// Build the summary `missed_join_reconcile` shadow event plus up to [`MAX_SWEEP_SAMPLE_EVENTS`]
/// per-member sample events for a Rehearsal Mode sweep (pure, zero side effects).
pub fn build_reconcile_shadow_events(
    guild_id: u64,
    trigger: &str,
    policy: ExistingMemberPolicy,
    is_first_boot: bool,
    candidates: &[ReconcileRehearsalCandidate],
    labels: &ReconcileRehearsalLabels,
) -> Vec<ShadowEventPayload> {
    let plan = evaluate_reconcile_sweep_plan(policy, candidates.len(), is_first_boot);
    let would_unapprove = candidates
        .iter()
        .filter(|c| c.action == MissedJoinAction::AssignUnapproved)
        .count();
    let would_approve = candidates
        .iter()
        .filter(|c| c.action == MissedJoinAction::AutoApprove)
        .count();
    let member_role = &labels.member_role_name;
    let unapproved_role = &labels.unapproved_role_name;
    let waiting_room = &labels.waiting_room_name;
    let summary_channel = labels.waiting_room_channel_id.or(labels.mod_log_channel_id);

    let (summary_event, sample_severity, sample_blocked) = match plan {
        ReconcileSweepPlan::NoCandidates => (
            ShadowEventPayload::new(
                guild_id,
                EVENT_MISSED_JOIN_RECONCILE,
                SEVERITY_INFO,
                format!(
                    "Missed-join reconciliation dry-run ({trigger}) found 0 candidates requiring onboarding (policy: {}).",
                    policy.as_str()
                ),
            )
            .channel(summary_channel)
            .planned_actions(vec![
                "All evaluated members are already approved, in waiting room, or grandfathered."
                    .to_string(),
            ])
            .blocked_reason(
                "Rehearsal Mode active: zero role mutations, welcome queue inserts, or DMs sent.",
            ),
            SEVERITY_INFO,
            "Rehearsal Mode active: zero role mutations, welcome queue inserts, or DMs sent.",
        ),
        ReconcileSweepPlan::AuditOnly { would_affect } => (
            ShadowEventPayload::new(
                guild_id,
                EVENT_MISSED_JOIN_RECONCILE,
                SEVERITY_INFO,
                format!(
                    "Missed-join reconciliation dry-run ({trigger}) found {would_affect} candidate(s) ({would_unapprove} waiting-room, {would_approve} auto-approve) under audit_only policy."
                ),
            )
            .channel(summary_channel)
            .planned_actions(vec![
                format!("Audit-only policy active: would log {would_affect} candidate(s) with zero role changes"),
                format!("Would assign @{unapproved_role} to {would_unapprove} and auto-approve {would_approve} if enforced"),
            ])
            .blocked_reason(
                "Rehearsal Mode active (and audit_only policy): zero role mutations, welcome queue inserts, or DMs sent.",
            ),
            SEVERITY_INFO,
            "Rehearsal Mode active (audit_only policy): zero role mutations, welcome queue inserts, or DMs sent.",
        ),
        ReconcileSweepPlan::CircuitBreakerTripped {
            would_affect,
            reason,
        } => (
            ShadowEventPayload::new(
                guild_id,
                EVENT_MISSED_JOIN_RECONCILE,
                SEVERITY_CIRCUIT_BREAKER,
                format!("Missed-join reconciliation circuit breaker tripped ({trigger}): {reason}"),
            )
            .channel(labels.mod_log_channel_id.or(labels.waiting_room_channel_id))
            .planned_actions(vec![
                format!(
                    "Detected {would_affect} candidate(s): {would_unapprove} waiting-room, {would_approve} auto-approve"
                ),
                "Circuit breaker paused sweep; would alert staff in #mod-log".to_string(),
                "Run Instant Grandfathering Cutoff before Go Live to protect pre-existing members."
                    .to_string(),
            ])
            .blocked_reason(
                "Safety circuit breaker tripped and Rehearsal Mode active: zero role mutations, welcome queue inserts, DMs, or alerts sent.",
            ),
            SEVERITY_WARNING,
            "Safety circuit breaker tripped and Rehearsal Mode active: zero changes performed.",
        ),
        ReconcileSweepPlan::Proceed {
            batch_limit,
            truncated,
        } => {
            let mut actions = Vec::new();
            if would_unapprove > 0 {
                actions.push(format!(
                    "Assign @{unapproved_role} and post waiting-room greeting in #{waiting_room} for {would_unapprove} member(s)"
                ));
            }
            if would_approve > 0 {
                actions.push(format!(
                    "Auto-approve {would_approve} compliant member(s) -> @{member_role}"
                ));
            }
            if truncated {
                actions.push(format!(
                    "Pass would cap execution at {batch_limit} of {} candidates and drain remainder on subsequent ticks",
                    candidates.len()
                ));
            }
            (
                ShadowEventPayload::new(
                    guild_id,
                    EVENT_MISSED_JOIN_RECONCILE,
                    SEVERITY_ACTION,
                    format!(
                        "Missed-join reconciliation dry-run ({trigger}) classified {} candidate(s): {would_unapprove} -> @{unapproved_role}, {would_approve} -> auto-approve @{member_role}.",
                        candidates.len()
                    ),
                )
                .channel(summary_channel)
                .planned_actions(actions)
                .blocked_reason(
                    "Rehearsal Mode active: zero role mutations, welcome queue inserts, or DMs sent.",
                ),
                SEVERITY_ACTION,
                "Rehearsal Mode active: zero role mutations, welcome queue inserts, or DMs sent.",
            )
        }
    };

    let mut events = Vec::with_capacity(1 + candidates.len().min(MAX_SWEEP_SAMPLE_EVENTS));
    events.push(summary_event);

    for cand in candidates.iter().take(MAX_SWEEP_SAMPLE_EVENTS) {
        let (summary, planned) = match cand.action {
            MissedJoinAction::AssignUnapproved => (
                format!(
                    "Would assign @{unapproved_role} and post greeting in #{waiting_room} for {} (missed join)",
                    cand.display_name
                ),
                vec![
                    format!("Assign @{unapproved_role}"),
                    format!("Post waiting-room pronoun greeting in #{waiting_room}"),
                ],
            ),
            MissedJoinAction::AutoApprove => {
                let mut steps = vec![
                    format!("Assign @{member_role}"),
                    format!("Remove @{unapproved_role} (if held)"),
                ];
                if let Some(ref nit) = labels.new_in_town_role_name {
                    steps.push(format!(
                        "Assign @{nit} and enqueue in Welcome Wagon (if newcomer)"
                    ));
                }
                steps.push("Send welcome approval DM".to_string());
                (
                    format!(
                        "Would auto-approve {} -> @{member_role} (compliant nickname during missed-join sweep)",
                        cand.display_name
                    ),
                    steps,
                )
            }
            MissedJoinAction::Skip => continue,
        };
        events.push(
            ShadowEventPayload::new(
                guild_id,
                EVENT_MISSED_JOIN_RECONCILE,
                sample_severity,
                summary,
            )
            .actor(cand.user_id, &cand.display_name)
            .channel(labels.waiting_room_channel_id)
            .planned_actions(planned)
            .blocked_reason(sample_blocked),
        );
    }

    events
}

/// Safety overlap before `last_reconciled_at` so joins occurring right around a crash/disconnect
/// are always included in the downtime reconciliation window.
const WATERMARK_OVERLAP_SECS: i64 = 300;
/// Lookback window used on the very first boot before any `onboarding_reconcile` watermark exists,
/// allowing non-roleless newcomers (e.g. Discord Onboarding roles) to be caught safely without
/// touching long-standing VIP or custom-role members.
const FIRST_BOOT_RECENT_JOIN_HOURS: i64 = 24;
/// Fallback delay after startup before running a sweep in case `GuildMembersChunk` is delayed.
const STARTUP_FALLBACK_DELAY_SECS: u64 = 15;
/// Lightweight periodic safety-net cadence (independent of the hourly pronoun-revert job).
const PERIODIC_RECONCILE_INTERVAL_SECS: u64 = 120;
/// Trigger a REST `get_guild_members` fallback if cache is missing more than this many members.
const REST_FALLBACK_MISSING_THRESHOLD: u64 = 5;
/// Defensive upper bound on REST pagination pages (50 * 1,000 = 50,000 members).
const MAX_REST_MEMBER_PAGES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissedJoinAction {
    /// Member requires no onboarding action right now.
    Skip,
    /// Member missed join onboarding and should receive the `Unapproved` role + waiting-room card.
    AssignUnapproved,
    /// Member lacks `Member` (or still carries `Unapproved`) and already set a compliant server
    /// nickname, so they should be approved (`Member` + `New In Town`, removing `Unapproved`).
    AutoApprove,
}

#[derive(Debug, Clone, Copy)]
pub struct MemberOnboardingInput<'a> {
    pub is_bot: bool,
    pub is_owner: bool,
    pub is_pending: bool,
    pub is_guest: bool,
    pub is_staff: bool,
    pub above_or_equal_bot: bool,
    pub has_member_role: bool,
    pub has_unapproved_role: bool,
    pub roles_empty: bool,
    pub has_restricted_role_name: bool,
    pub joined_at: Option<DateTime<Utc>>,
    pub server_nick: Option<&'a str>,
}

/// Returns `true` when a role name clearly indicates an intentional moderation restriction
/// (used ONLY as a fallback heuristic when a guild has not configured explicit
/// `restricted_role_ids`). Tightened to standalone words and explicit moderation phrases so
/// benign roles like `"Mute Pings"`, `"No Mute"`, `"Restricted Access"`, or `"Jailbreak"` are
/// never false positives.
pub fn is_restricted_role_name(name: &str) -> bool {
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_ascii_lowercase())
        .collect();
    match words.as_slice() {
        [single] => matches!(
            single.as_str(),
            "muted" | "quarantine" | "quarantined" | "jail" | "jailed" | "restricted"
        ),
        [a, b] => matches!(
            (a.as_str(), b.as_str()),
            (
                "text" | "voice" | "chat" | "server" | "temp" | "temporary" | "auto" | "shadow",
                "muted"
            ) | ("muted", "member" | "members" | "user" | "users")
                | ("in", "jail" | "quarantine")
                | ("mod" | "staff" | "server", "quarantine" | "jail")
        ),
        _ => false,
    }
}

/// Authoritative per-guild moderation restriction role check:
/// - When `gcfg.restricted_role_ids` is non-empty, checks ONLY those explicitly configured IDs
///   (zero name-based substring/heuristic guessing).
/// - When `gcfg.restricted_role_ids` is empty, falls back to the tightened `is_restricted_role_name`
///   heuristic on `role_name`.
pub fn is_restricted_role(
    role_id: u64,
    role_name: Option<&str>,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if !gcfg.restricted_role_ids.is_empty() {
        return gcfg.restricted_role_ids.contains(&role_id);
    }
    role_name.is_some_and(is_restricted_role_name)
}

/// Compute a member's highest role rank `(position, Reverse(role_id))`, or `None` if they have
/// no roles in the guild. Using `Option` ensures roleless members are never falsely treated as
/// higher than or equal to the bot.
pub fn member_top_role_rank(
    roles: &[RoleId],
    role_positions: &HashMap<RoleId, i16>,
) -> Option<(i16, Reverse<u64>)> {
    roles
        .iter()
        .filter_map(|r| role_positions.get(r).map(|&pos| (pos, Reverse(r.get()))))
        .max()
}

/// Returns `true` when `member_rank` is at or above `bot_rank` in the Discord role hierarchy.
/// Roleless members (`member_rank == None`) are always manageable as long as the bot has a role
/// (or owns the guild).
pub fn is_member_at_or_above_bot(
    member_rank: Option<(i16, Reverse<u64>)>,
    bot_rank: Option<(i16, Reverse<u64>)>,
    bot_is_owner: bool,
) -> bool {
    if bot_is_owner {
        return false;
    }
    let Some(bot_top) = bot_rank else {
        return true;
    };
    member_rank.is_some_and(|m_top| m_top >= bot_top)
}

/// Returns `true` if a member holds configured staff roles for this guild or core moderation/admin permissions.
pub fn is_staff_member(
    config: &AppConfig,
    gcfg: &ResolvedGuildConfig,
    user_id: u64,
    roles: &[RoleId],
    perms: Permissions,
) -> bool {
    config.bot_owner_ids.contains(&user_id)
        || roles
            .iter()
            .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
        || gcfg
            .welcome_wagon_role_id
            .is_some_and(|w| roles.contains(&RoleId::new(w)))
        || perms.intersects(
            Permissions::ADMINISTRATOR
                | Permissions::MANAGE_GUILD
                | Permissions::MANAGE_ROLES
                | Permissions::MODERATE_MEMBERS
                | Permissions::KICK_MEMBERS
                | Permissions::BAN_MEMBERS,
        )
}

/// Classify a guild member during missed-join / downtime reconciliation using explicit policy
/// (`NewJoinsOnly` / `AuditOnly` / `EnforceAll`) and grandfathering cutoff protection.
///
/// Pure and deterministic so every edge case (offline roleless joins, pre-existing roleless
/// veterans, Discord Onboarding roles, offline nickname edits, half-finished approvals,
/// Membership Screening, staff/VIP/muted guards, and grandfather cutoffs) can be unit-tested.
pub fn classify_member_for_reconciliation_with_policy(
    input: &MemberOnboardingInput<'_>,
    pronoun_re: &Regex,
    last_reconciled_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    policy: ExistingMemberPolicy,
    grandfather_cutoff: Option<DateTime<Utc>>,
) -> MissedJoinAction {
    if input.is_bot
        || input.is_owner
        || input.is_pending
        || input.is_guest
        || input.above_or_equal_bot
    {
        return MissedJoinAction::Skip;
    }

    let nick_matches = input
        .server_nick
        .is_some_and(|n| matches_pronoun_policy(n, pronoun_re));

    // Cleanly approved member (holds Member and not Unapproved).
    if input.has_member_role && !input.has_unapproved_role {
        return MissedJoinAction::Skip;
    }

    // Holds both Member and Unapproved (e.g. crash mid-approval before Unapproved removal).
    if input.has_member_role && input.has_unapproved_role {
        return if nick_matches {
            MissedJoinAction::AutoApprove
        } else {
            MissedJoinAction::Skip
        };
    }

    // Already in the waiting room with Unapproved: if they edited their server nickname while the
    // bot was offline and now satisfy the pronoun policy, finish approving them.
    if input.has_unapproved_role {
        return if nick_matches {
            MissedJoinAction::AutoApprove
        } else {
            MissedJoinAction::Skip
        };
    }

    // Member holds NEITHER Member NOR Unapproved. Never move staff or restricted accounts into
    // the waiting room.
    if input.is_staff || input.has_restricted_role_name {
        return MissedJoinAction::Skip;
    }

    // Protect pre-existing server members (including roleless veterans on `@everyone`-based
    // servers!) when `new_joins_only` is active.
    if is_member_grandfathered(input.joined_at, policy, grandfather_cutoff) {
        return MissedJoinAction::Skip;
    }

    let is_missed_join = if input.roles_empty {
        // Post-cutoff roleless newcomer (or explicit `enforce_all` opt-in).
        true
    } else if let Some(joined) = input.joined_at {
        // Non-roleless newcomer (e.g. selected Discord Server Onboarding self-assignable roles or
        // received a role from another bot while this bot was offline): only include if they
        // joined during the downtime window (or recent first-boot lookback), bounded by any
        // grandfathering cutoff so pre-existing members are never swept.
        let window_cutoff = match last_reconciled_at {
            Some(watermark) => watermark - chrono::Duration::seconds(WATERMARK_OVERLAP_SECS),
            None => now - chrono::Duration::hours(FIRST_BOOT_RECENT_JOIN_HOURS),
        };
        let effective_cutoff = match grandfather_cutoff {
            Some(gf) => window_cutoff.max(gf),
            None => window_cutoff,
        };
        joined >= effective_cutoff
    } else {
        false
    };

    if !is_missed_join {
        return MissedJoinAction::Skip;
    }

    if nick_matches {
        MissedJoinAction::AutoApprove
    } else {
        MissedJoinAction::AssignUnapproved
    }
}

/// Legacy 4-argument reconciliation classifier wrapper (equivalent to `EnforceAll` with no
/// grandfather cutoff). Production callers should always use
/// [`classify_member_for_reconciliation_with_policy`].
pub fn classify_member_for_reconciliation(
    input: &MemberOnboardingInput<'_>,
    pronoun_re: &Regex,
    last_reconciled_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> MissedJoinAction {
    classify_member_for_reconciliation_with_policy(
        input,
        pronoun_re,
        last_reconciled_at,
        now,
        ExistingMemberPolicy::EnforceAll,
        None,
    )
}

/// Lightweight background task that runs missed-join onboarding reconciliation shortly after boot
/// (as a safety net if `GuildMembersChunk` was delayed) and every 2 minutes thereafter, completely
/// independent of the hourly `enforce_pronouns` schedule.
pub fn spawn_onboarding_reconcile_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval =
            tokio::time::interval(Duration::from_secs(PERIODIC_RECONCILE_INTERVAL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(STARTUP_FALLBACK_DELAY_SECS)) => {}
        }

        // First tick acts as the startup fallback in case `GuildMembersChunk` was delayed or dropped.
        let mut trigger = "startup_fallback";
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
                    let _ = reconcile_missed_joins_once(
                        &handle.http,
                        &handle.cache,
                        &state,
                        GuildId::new(gid),
                        trigger,
                        true,
                    )
                    .await;
                }
                trigger = "periodic";
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping missed-join onboarding reconciliation task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Spawn a non-blocking reconciliation sweep (used from `GuildMembersChunk` completion so the
/// Discord gateway dispatch loop is never blocked on HTTP calls).
pub fn trigger_missed_join_reconciliation(
    http: Arc<serenity::Http>,
    cache: Arc<serenity::Cache>,
    state: AppState,
    guild_id: GuildId,
    trigger: &'static str,
) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        if state.shutdown.is_cancelled() || !state.is_guild_allowed(guild_id.get()) {
            return;
        }
        let gcfg = state.guild_config(guild_id.get()).await;
        if !gcfg.approval_ready() {
            return;
        }
        let _ = reconcile_missed_joins_once(&http, &cache, &state, guild_id, trigger, true).await;
    });
}

/// Lightweight member projection extracted under `cache.guild()` so reconciliation never
/// deep-clones full `serenity::Member` structs or re-locks Serenity's guild cache per member.
struct ReconcileMemberProjection {
    user_id: UserId,
    display_name: String,
    roles: Vec<RoleId>,
    server_nick: Option<String>,
    is_pending: bool,
    is_bot: bool,
    is_guest: bool,
    joined_at: Option<DateTime<Utc>>,
}

impl ReconcileMemberProjection {
    fn from_member(member: &Member) -> Self {
        Self {
            user_id: member.user.id,
            display_name: member.display_name().to_string(),
            roles: member.roles.to_vec(),
            server_nick: member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref())
                .map(str::to_string),
            is_pending: member.pending(),
            is_bot: member.user.bot(),
            is_guest: member.flags.contains(GuildMemberFlags::IS_GUEST),
            joined_at: member
                .joined_at
                .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0)),
        }
    }
}

struct GuildMetaSnapshot {
    owner_id: UserId,
    total_member_count: u64,
    cached_member_count: usize,
    role_positions: HashMap<RoleId, i16>,
    role_names: HashMap<RoleId, String>,
    role_permissions: HashMap<RoleId, Permissions>,
    waiting_room_name: String,
    cached_members: Vec<ReconcileMemberProjection>,
    bot_cached: bool,
    cache_incomplete: bool,
}

fn compute_member_guild_permissions(
    guild_id: GuildId,
    owner_id: UserId,
    user_id: UserId,
    roles: &[RoleId],
    role_permissions: &HashMap<RoleId, Permissions>,
) -> Permissions {
    if user_id == owner_id {
        return Permissions::all();
    }
    let mut perms = role_permissions
        .get(&RoleId::new(guild_id.get()))
        .copied()
        .unwrap_or_else(Permissions::empty);
    for rid in roles {
        if let Some(&rp) = role_permissions.get(rid) {
            perms |= rp;
        }
    }
    if perms.contains(Permissions::ADMINISTRATOR) {
        return Permissions::all();
    }
    perms
}

async fn fetch_all_guild_members_rest(
    http: &serenity::Http,
    guild_id: GuildId,
) -> Result<Vec<ReconcileMemberProjection>, serenity::Error> {
    let mut all = Vec::new();
    let mut after: Option<UserId> = None;

    for _ in 0..MAX_REST_MEMBER_PAGES {
        let page = guild_id.members(http, None, after).await?;
        let page_len = page.len();
        if let Some(last) = page.last() {
            after = Some(last.user.id);
        }
        all.extend(page.iter().map(ReconcileMemberProjection::from_member));
        if page_len < 1000 {
            break;
        }
    }

    Ok(all)
}

struct ReconcileContext<'a> {
    owner_id: UserId,
    guild_id: GuildId,
    role_positions: &'a HashMap<RoleId, i16>,
    role_names: &'a HashMap<RoleId, String>,
    role_permissions: &'a HashMap<RoleId, Permissions>,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    bot_is_owner: bool,
    member_role: RoleId,
    unapproved_role: RoleId,
    config: &'a AppConfig,
    gcfg: &'a ResolvedGuildConfig,
}

impl<'a> ReconcileContext<'a> {
    #[allow(clippy::too_many_arguments)]
    fn build_input_fields<'m>(
        &self,
        user_id: UserId,
        roles: &[RoleId],
        server_nick: Option<&'m str>,
        is_pending: bool,
        is_bot: bool,
        is_guest: bool,
        joined_at: Option<DateTime<Utc>>,
    ) -> MemberOnboardingInput<'m> {
        let perms = compute_member_guild_permissions(
            self.guild_id,
            self.owner_id,
            user_id,
            roles,
            self.role_permissions,
        );
        let member_rank = member_top_role_rank(roles, self.role_positions);
        let has_restricted_role_name = roles.iter().any(|rid| {
            is_restricted_role(
                rid.get(),
                self.role_names.get(rid).map(String::as_str),
                self.gcfg,
            )
        });

        MemberOnboardingInput {
            is_bot,
            is_owner: user_id == self.owner_id,
            is_pending,
            is_guest,
            is_staff: is_staff_member(self.config, self.gcfg, user_id.get(), roles, perms),
            above_or_equal_bot: is_member_at_or_above_bot(
                member_rank,
                self.bot_top_rank,
                self.bot_is_owner,
            ),
            has_member_role: roles.contains(&self.member_role),
            has_unapproved_role: roles.contains(&self.unapproved_role),
            roles_empty: roles.is_empty(),
            has_restricted_role_name,
            joined_at,
            server_nick,
        }
    }

    fn build_input_from_projection<'m>(
        &self,
        proj: &'m ReconcileMemberProjection,
    ) -> MemberOnboardingInput<'m> {
        self.build_input_fields(
            proj.user_id,
            &proj.roles,
            proj.server_nick.as_deref(),
            proj.is_pending,
            proj.is_bot,
            proj.is_guest,
            proj.joined_at,
        )
    }

    fn build_input<'m>(&self, member: &'m Member) -> MemberOnboardingInput<'m> {
        let joined_at = member
            .joined_at
            .and_then(|ts| DateTime::from_timestamp(ts.unix_timestamp(), 0));
        self.build_input_fields(
            member.user.id,
            &member.roles,
            member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref()),
            member.pending(),
            member.user.bot(),
            member.flags.contains(GuildMemberFlags::IS_GUEST),
            joined_at,
        )
    }
}

/// Reconcile any members who joined or updated their nickname while the bot was offline.
/// Returns `true` when the sweep completed cleanly without transient failures.
pub async fn reconcile_missed_joins_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    trigger: &'static str,
    allow_rest_fallback: bool,
) -> bool {
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return false;
    }

    let reconcile_lock = state.onboarding_reconcile_lock_for(gid);
    let _reconcile_guard = reconcile_lock.lock().await;
    if state.shutdown.is_cancelled() {
        return false;
    }

    let gcfg = state.guild_config(gid).await;
    if !gcfg.approval_ready() {
        return false;
    }
    let (Some(member_role_raw), Some(unapproved_role_raw)) = (
        gcfg.approval_member_role_id,
        gcfg.approval_unapproved_role_id,
    ) else {
        return false;
    };

    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let bot_user_id = cache.current_user().id;

    let effective_allow_rest = allow_rest_fallback && !gcfg.rehearsal_mode;
    let missing_tolerance = if trigger == "startup_fallback" {
        0
    } else {
        REST_FALLBACK_MISSING_THRESHOLD
    };

    let Some(snapshot) = cache.guild(guild_id).map(|guild| {
        let total_member_count = u64::from(guild.member_count.get());
        let cached_member_count = guild.members.len();
        let bot_cached = guild.members.contains_key(&bot_user_id);
        let cache_incomplete = !bot_cached
            || (cached_member_count == 0 && total_member_count > 0)
            || (effective_allow_rest
                && (cached_member_count as u64).saturating_add(missing_tolerance)
                    < total_member_count);

        let mut role_positions: HashMap<RoleId, i16> = HashMap::with_capacity(guild.roles.len());
        let mut role_names: HashMap<RoleId, String> = HashMap::with_capacity(guild.roles.len());
        let mut role_permissions: HashMap<RoleId, Permissions> =
            HashMap::with_capacity(guild.roles.len());
        for r in guild.roles.iter() {
            role_positions.insert(r.id, r.position);
            role_names.insert(r.id, r.name.to_string());
            role_permissions.insert(r.id, r.permissions);
        }
        let waiting_room_name = gcfg
            .approval_waiting_room_channel_id
            .and_then(|cid| guild.viewable_channels.get(&ChannelId::new(cid)))
            .map(|ch| ch.base.name.to_string())
            .unwrap_or_else(|| "waiting-room".to_string());

        // Only project cached members when we will actually scan them locally (no full `Member` cloning).
        let cached_members = if !(cache_incomplete && effective_allow_rest) && bot_cached {
            guild
                .members
                .iter()
                .map(ReconcileMemberProjection::from_member)
                .collect()
        } else {
            Vec::new()
        };

        GuildMetaSnapshot {
            owner_id: guild.owner_id,
            total_member_count,
            cached_member_count,
            role_positions,
            role_names,
            role_permissions,
            waiting_room_name,
            cached_members,
            bot_cached,
            cache_incomplete,
        }
    }) else {
        return false;
    };

    let members: Vec<ReconcileMemberProjection> = if snapshot.cache_incomplete
        && effective_allow_rest
    {
        info!(
            guild_id = gid,
            trigger,
            cached = snapshot.cached_member_count,
            total = snapshot.total_member_count,
            bot_cached = snapshot.bot_cached,
            "Guild member cache incomplete during onboarding reconciliation; fetching full member list via REST"
        );
        match fetch_all_guild_members_rest(http, guild_id).await {
            Ok(live_members) => live_members,
            Err(err) => {
                warn!(
                    guild_id = gid,
                    trigger,
                    error = %err,
                    "Failed to fetch guild members via REST for onboarding reconciliation; will retry"
                );
                return false;
            }
        }
    } else if !snapshot.bot_cached {
        return false;
    } else {
        snapshot.cached_members
    };

    let bot_is_owner = bot_user_id == snapshot.owner_id;
    let bot_top_rank = members
        .iter()
        .find(|m| m.user_id == bot_user_id)
        .and_then(|bm| member_top_role_rank(&bm.roles, &snapshot.role_positions));

    if !bot_is_owner && bot_top_rank.is_none() {
        warn!(
            guild_id = gid,
            trigger,
            "Skipping onboarding reconciliation: bot member or role hierarchy is not available yet"
        );
        return false;
    }

    let (pronoun_re, _) = resolve_pronoun_config(state, guild_id).await;
    let last_reconciled_at = db::jobs::get_last_run(&state.pool, gid, JOB_ONBOARDING_RECONCILE)
        .await
        .ok()
        .flatten();
    let policy = ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, &gcfg).await;
    let now = Utc::now();

    let reconcile_ctx = ReconcileContext {
        owner_id: snapshot.owner_id,
        guild_id,
        role_positions: &snapshot.role_positions,
        role_names: &snapshot.role_names,
        role_permissions: &snapshot.role_permissions,
        bot_top_rank,
        bot_is_owner,
        member_role,
        unapproved_role,
        config: &state.config,
        gcfg: &gcfg,
    };

    let mut candidates: Vec<(UserId, String, Option<DateTime<Utc>>, MissedJoinAction)> = members
        .iter()
        .filter_map(|m| {
            let input = reconcile_ctx.build_input_from_projection(m);
            let action = classify_member_for_reconciliation_with_policy(
                &input,
                &pronoun_re,
                last_reconciled_at,
                now,
                policy,
                grandfather_cutoff,
            );
            (action != MissedJoinAction::Skip).then_some((
                m.user_id,
                m.display_name.clone(),
                input.joined_at,
                action,
            ))
        })
        .collect();

    // Oldest joiners first so waiting-room greetings appear in chronological join order.
    candidates.sort_by_key(|(uid, _, joined, _)| {
        (
            joined.map(|dt| dt.timestamp()).unwrap_or(i64::MAX),
            uid.get(),
        )
    });

    if gcfg.rehearsal_mode {
        // Avoid flooding the Shadow Log on 2-minute periodic ticks while always logging
        // startup/chunk/hourly sweeps and debounced candidate snapshots.
        let should_log = if candidates.is_empty() {
            trigger != "periodic"
                && crate::bot::rehearsal::try_claim_shadow_debounce(
                    gid,
                    EVENT_MISSED_JOIN_RECONCILE,
                    None,
                    Duration::from_secs(600),
                )
        } else {
            let window = if trigger == "periodic" {
                Duration::from_secs(300)
            } else {
                Duration::from_secs(30)
            };
            crate::bot::rehearsal::try_claim_shadow_debounce(
                gid,
                EVENT_MISSED_JOIN_RECONCILE,
                None,
                window,
            )
        };
        if should_log {
            let labels = ReconcileRehearsalLabels {
                member_role_name: snapshot
                    .role_names
                    .get(&member_role)
                    .cloned()
                    .unwrap_or_else(|| "Member".to_string()),
                unapproved_role_name: snapshot
                    .role_names
                    .get(&unapproved_role)
                    .cloned()
                    .unwrap_or_else(|| "Unapproved".to_string()),
                new_in_town_role_name: gcfg.welcome_new_in_town_role_id.map(|rid| {
                    snapshot
                        .role_names
                        .get(&RoleId::new(rid))
                        .cloned()
                        .unwrap_or_else(|| "New In Town".to_string())
                }),
                waiting_room_name: snapshot.waiting_room_name.clone(),
                waiting_room_channel_id: gcfg.approval_waiting_room_channel_id,
                mod_log_channel_id: gcfg.mod_log_channel_id,
            };
            let rehearsal_candidates: Vec<ReconcileRehearsalCandidate> = candidates
                .iter()
                .map(|(uid, name, _, action)| ReconcileRehearsalCandidate {
                    user_id: uid.get(),
                    display_name: name.clone(),
                    action: *action,
                })
                .collect();
            let events = build_reconcile_shadow_events(
                gid,
                trigger,
                policy,
                last_reconciled_at.is_none(),
                &rehearsal_candidates,
                &labels,
            );
            for ev in &events {
                crate::bot::rehearsal::record_shadow_event(state, ev).await;
            }
        }
        info!(
            guild_id = gid,
            trigger,
            candidates = candidates.len(),
            policy = policy.as_str(),
            "Rehearsal Mode missed-join reconciliation dry-run complete (zero mutations)"
        );
        return true;
    }

    let plan =
        evaluate_reconcile_sweep_plan(policy, candidates.len(), last_reconciled_at.is_none());
    let (batch_limit, truncated) = match plan {
        ReconcileSweepPlan::NoCandidates => {
            if !state.shutdown.is_cancelled() {
                let _ = db::jobs::record_run(&state.pool, gid, JOB_ONBOARDING_RECONCILE).await;
                return true;
            }
            return false;
        }
        ReconcileSweepPlan::AuditOnly { would_affect } => {
            let would_unapprove = candidates
                .iter()
                .filter(|(_, _, _, a)| *a == MissedJoinAction::AssignUnapproved)
                .count();
            let would_approve = candidates
                .iter()
                .filter(|(_, _, _, a)| *a == MissedJoinAction::AutoApprove)
                .count();
            info!(
                guild_id = gid,
                trigger,
                would_affect,
                would_unapprove,
                would_approve,
                "Audit-only onboarding reconciliation sweep complete (zero mutations performed)"
            );
            if !state.shutdown.is_cancelled() {
                let _ = db::jobs::record_run(&state.pool, gid, JOB_ONBOARDING_RECONCILE).await;
                return true;
            }
            return false;
        }
        ReconcileSweepPlan::CircuitBreakerTripped {
            would_affect,
            reason,
        } => {
            warn!(
                guild_id = gid,
                trigger,
                policy = policy.as_str(),
                would_affect,
                reason = %reason,
                "Onboarding reconciliation circuit breaker tripped; aborting sweep without mutating members"
            );
            let now_inst = Instant::now();
            let cooldown = Duration::from_secs(RECONCILE_BREAKER_ALERT_COOLDOWN_SECS);
            let should_alert = RECONCILE_BREAKER_ALERTED
                .get(&gid)
                .is_none_or(|prev| now_inst.duration_since(*prev) >= cooldown);
            if should_alert {
                RECONCILE_BREAKER_ALERTED.insert(gid, now_inst);
                let dashboard_note = crate::bot::dashboard_guild_url(state, gid, "configuration")
                    .map(|u| format!("[Open Setup & Settings]({u})"))
                    .unwrap_or_else(|| "**Staff Dashboard → Setup & Settings**".to_string());
                let alert_summary = format!(
                    "{reason}\nNo member roles were changed and no waiting-room messages were sent. Review your **Existing-Member Policy** (`{}`) and **Grandfathering Cutoff** in {dashboard_note} (or run `/setup`).",
                    policy.as_str()
                );
                let card = ModLogCard::new(
                    "🛑 Onboarding Reconciliation Paused (Safety Limit)",
                    Color::RED,
                )
                .summary(alert_summary)
                .field("Affected Candidates", format!("**{would_affect}** members"))
                .field("Current Policy", format!("`{}`", policy.as_str()));
                if gcfg.mod_log_channel_id.is_some() {
                    send_mod_log_v2(http, state, guild_id, card).await;
                } else if let Some(alert_cid) = gcfg.flag_alert_channel_id
                    && crate::bot::channel_belongs_to_guild(cache, gid, alert_cid)
                {
                    let fallback_card = vec![container(
                        Color::RED,
                        vec![
                            text("## 🛑 Onboarding Reconciliation Paused (Safety Limit)"),
                            divider(),
                            text(format!(
                                "{reason}\n\nNo member roles were changed. Review **Existing-Member Policy** (`{}`) and **Grandfathering** in {dashboard_note}.",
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
            }
            return false;
        }
        ReconcileSweepPlan::Proceed {
            batch_limit,
            truncated,
        } => (batch_limit, truncated),
    };

    if truncated {
        info!(
            guild_id = gid,
            trigger,
            total_candidates = candidates.len(),
            batch_limit,
            "Capping onboarding reconciliation pass to batch limit; remaining candidates will drain on the next tick"
        );
    }

    let mut assigned_unapproved = 0usize;
    let mut auto_approved = 0usize;
    let mut had_failures = false;

    for (idx, (user_id, _, _, _)) in candidates.into_iter().take(batch_limit).enumerate() {
        if state.shutdown.is_cancelled() {
            return false;
        }
        if idx > 0 && !cfg!(test) {
            tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => return false,
                _ = tokio::time::sleep(Duration::from_millis(RECONCILE_REST_PACING_MS)) => {}
            }
        }
        if state.approvals_in_flight.contains(&(gid, user_id.get()))
            || state.onboarding_in_flight.contains(&(gid, user_id.get()))
        {
            continue;
        }

        // Re-fetch live member state so stale cache snapshots never double-greet or misclassify
        // someone who already left, received a role, or changed their nickname moments ago.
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
                    trigger,
                    user_id = user_id.get(),
                    error = %err,
                    "Transient error fetching live member during onboarding reconciliation"
                );
                had_failures = true;
                continue;
            }
        };

        let live_input = reconcile_ctx.build_input(&live_member);
        let live_action = classify_member_for_reconciliation_with_policy(
            &live_input,
            &pronoun_re,
            last_reconciled_at,
            Utc::now(),
            policy,
            grandfather_cutoff,
        );

        match live_action {
            MissedJoinAction::Skip => {}
            MissedJoinAction::AssignUnapproved => {
                match onboard_unapproved_member(
                    http,
                    cache,
                    &live_member,
                    state,
                    "Assigned unapproved role during downtime join reconciliation.",
                )
                .await
                {
                    OnboardOutcome::Applied => {
                        assigned_unapproved += 1;
                    }
                    OnboardOutcome::Skipped => {}
                    OnboardOutcome::Failed => {
                        had_failures = true;
                    }
                }
            }
            MissedJoinAction::AutoApprove => {
                match approve_member_with_handle_policy(
                    http,
                    cache,
                    guild_id,
                    user_id,
                    &live_member.roles,
                    None,
                    None,
                    ApprovalPolicy::AllowOnboardingRoles,
                    state,
                )
                .await
                {
                    Ok(ApprovalOutcome::Approved { .. }) => {
                        auto_approved += 1;
                        info!(
                            guild_id = gid,
                            trigger,
                            user = %live_member.display_name(),
                            user_id = user_id.get(),
                            "Auto-approved member during downtime join reconciliation"
                        );
                    }
                    Ok(ApprovalOutcome::AlreadyApproved) => {}
                    Err(err) => {
                        warn!(
                            guild_id = gid,
                            trigger,
                            user_id = user_id.get(),
                            error = %err,
                            "Failed to auto-approve member during downtime join reconciliation"
                        );
                        had_failures = true;
                    }
                }
            }
        }
    }

    if assigned_unapproved > 0 || auto_approved > 0 || had_failures {
        info!(
            guild_id = gid,
            trigger,
            assigned_unapproved,
            auto_approved,
            had_failures,
            truncated,
            "Completed missed-join onboarding reconciliation sweep"
        );
    }

    if !had_failures && !truncated && !state.shutdown.is_cancelled() {
        let _ = db::jobs::record_run(&state.pool, gid, JOB_ONBOARDING_RECONCILE).await;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_PRONOUN_REGEX;

    fn default_re() -> Regex {
        Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    }

    fn base_input<'a>() -> MemberOnboardingInput<'a> {
        MemberOnboardingInput {
            is_bot: false,
            is_owner: false,
            is_pending: false,
            is_guest: false,
            is_staff: false,
            above_or_equal_bot: false,
            has_member_role: false,
            has_unapproved_role: false,
            roles_empty: true,
            has_restricted_role_name: false,
            joined_at: Some(Utc::now()),
            server_nick: None,
        }
    }

    #[test]
    fn offline_roleless_join_without_pronouns_gets_unapproved() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(10));
        let input = MemberOnboardingInput {
            joined_at: Some(now - chrono::Duration::minutes(3)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AssignUnapproved
        );
    }

    #[test]
    fn offline_roleless_join_is_caught_even_if_older_than_watermark() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(10));
        let input = MemberOnboardingInput {
            roles_empty: true,
            joined_at: Some(now - chrono::Duration::days(10)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AssignUnapproved
        );
    }

    #[test]
    fn offline_join_with_discord_onboarding_roles_in_downtime_window_gets_unapproved() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(15));
        let input = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::minutes(5)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AssignUnapproved
        );
    }

    #[test]
    fn offline_join_just_before_watermark_within_overlap_grace_is_caught() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(10));
        let input = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::minutes(12)), // 2m before watermark (< 5m overlap)
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AssignUnapproved
        );
    }

    #[test]
    fn longstanding_vip_with_custom_roles_before_watermark_is_skipped() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(15));
        let input = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::days(90)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::Skip
        );
    }

    #[test]
    fn first_boot_catches_recent_onboarding_joiner_without_touching_old_custom_role_member() {
        let now = Utc::now();
        let recent = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::hours(2)),
            ..base_input()
        };
        let old_vip = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::days(30)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&recent, &default_re(), None, now),
            MissedJoinAction::AssignUnapproved
        );
        assert_eq!(
            classify_member_for_reconciliation(&old_vip, &default_re(), None, now),
            MissedJoinAction::Skip
        );
    }

    #[test]
    fn offline_join_who_already_set_pronoun_server_nick_is_auto_approved() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(15));
        let input = MemberOnboardingInput {
            roles_empty: true,
            joined_at: Some(now - chrono::Duration::minutes(4)),
            server_nick: Some("Alex (she/her, they/them)"),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AutoApprove
        );
    }

    #[test]
    fn unapproved_member_who_added_pronouns_while_bot_offline_is_auto_approved() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(15));
        let input = MemberOnboardingInput {
            has_unapproved_role: true,
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::days(2)),
            server_nick: Some("Sam (he/him)"),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), watermark, now),
            MissedJoinAction::AutoApprove
        );
    }

    #[test]
    fn unapproved_member_without_pronoun_nick_is_not_double_greeted() {
        let now = Utc::now();
        let input = MemberOnboardingInput {
            has_unapproved_role: true,
            roles_empty: false,
            server_nick: None,
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), Some(now), now),
            MissedJoinAction::Skip
        );
    }

    #[test]
    fn partial_approval_with_both_roles_and_pronouns_completes_approval() {
        let now = Utc::now();
        let input = MemberOnboardingInput {
            has_member_role: true,
            has_unapproved_role: true,
            roles_empty: false,
            server_nick: Some("Jordan (they/them)"),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&input, &default_re(), Some(now), now),
            MissedJoinAction::AutoApprove
        );
    }

    #[test]
    fn skips_bots_owners_pending_guests_staff_higher_roles_and_muted() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(10));
        let re = default_re();

        let cases = [
            MemberOnboardingInput {
                is_bot: true,
                ..base_input()
            },
            MemberOnboardingInput {
                is_owner: true,
                ..base_input()
            },
            MemberOnboardingInput {
                is_pending: true,
                ..base_input()
            },
            MemberOnboardingInput {
                is_guest: true,
                ..base_input()
            },
            MemberOnboardingInput {
                is_staff: true,
                ..base_input()
            },
            MemberOnboardingInput {
                above_or_equal_bot: true,
                ..base_input()
            },
            MemberOnboardingInput {
                has_member_role: true,
                roles_empty: false,
                ..base_input()
            },
            MemberOnboardingInput {
                roles_empty: false,
                has_restricted_role_name: true,
                joined_at: Some(now - chrono::Duration::minutes(2)),
                ..base_input()
            },
        ];

        for case in cases {
            assert_eq!(
                classify_member_for_reconciliation(&case, &re, watermark, now),
                MissedJoinAction::Skip
            );
        }
    }

    #[test]
    fn restricted_role_name_matcher_avoids_substring_false_positives() {
        assert!(is_restricted_role_name("Muted"));
        assert!(is_restricted_role_name("🔇 Text-Muted"));
        assert!(is_restricted_role_name("Quarantine"));
        assert!(is_restricted_role_name("Jailed"));
        assert!(is_restricted_role_name("Restricted"));
        assert!(!is_restricted_role_name("Commuter"));
        assert!(!is_restricted_role_name("Community Helper"));
        assert!(!is_restricted_role_name("Announcements"));
    }

    #[test]
    fn roleless_member_is_never_at_or_above_bot_when_bot_has_role() {
        let bot_rank = Some((10, Reverse(500)));
        assert!(!is_member_at_or_above_bot(None, bot_rank, false));
        assert!(!is_member_at_or_above_bot(
            Some((5, Reverse(600))),
            bot_rank,
            false
        ));
        assert!(is_member_at_or_above_bot(
            Some((10, Reverse(500))),
            bot_rank,
            false
        ));
        assert!(is_member_at_or_above_bot(
            Some((15, Reverse(400))),
            bot_rank,
            false
        ));
        // If bot rank is missing and bot isn't owner, conservatively treat as unmanageable.
        assert!(is_member_at_or_above_bot(None, None, false));
        assert!(!is_member_at_or_above_bot(None, None, true));
    }

    #[test]
    fn non_roleless_offline_join_with_pronouns_is_auto_approved_and_unknown_join_time_is_skipped() {
        let now = Utc::now();
        let watermark = Some(now - chrono::Duration::minutes(20));
        let with_pronouns = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::minutes(5)),
            server_nick: Some("Taylor [they/them]"),
            ..base_input()
        };
        let custom_re = Regex::new(r"\[[^\[\]]+/[^\[\]]+\]").unwrap();
        assert_eq!(
            classify_member_for_reconciliation(&with_pronouns, &custom_re, watermark, now),
            MissedJoinAction::AutoApprove
        );

        let unknown_join_time = MemberOnboardingInput {
            roles_empty: false,
            joined_at: None,
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation(&unknown_join_time, &default_re(), watermark, now),
            MissedJoinAction::Skip
        );
    }

    #[test]
    fn staff_detection_covers_owners_configured_roles_and_moderation_permissions() {
        let mut env = HashMap::new();
        env.insert("BOT_OWNER_IDS".into(), "100".into());
        let cfg = AppConfig::from_map(&env);
        let gcfg = ResolvedGuildConfig {
            guild_id: 1,
            guild_name: None,
            icon_hash: None,
            is_active: true,
            is_primary: true,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: "guild:1".into(),
            privacy_scope_key: "guild:1".into(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: true,
            bot_nickname: None,
            approval_enabled: true,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: None,
            approval_member_role_id: None,
            pronoun_regex: DEFAULT_PRONOUN_REGEX.into(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: true,
            welcome_wagon_role_id: Some(300),
            welcome_new_in_town_role_id: None,
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 50,
            flag_moderator_role_ids: [200, 201].into_iter().collect(),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: true,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: std::collections::HashSet::new(),
            sam_excluded_category_ids: std::collections::HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "off".into(),
            xp_excluded_channel_ids: std::collections::HashSet::new(),
            xp_excluded_category_ids: std::collections::HashSet::new(),
            tomato_splatted_role_id: None,
            tomato_splatted_role_disabled: false,
            tomato_splatted_role_enabled: true,
            tomato_chat_drops_enabled: true,
            busy_mode: "balanced".into(),
            busy_exempt_channel_ids: std::collections::HashSet::new(),
            busy_exempt_category_ids: std::collections::HashSet::new(),
            ..Default::default()
        };

        assert!(is_staff_member(&cfg, &gcfg, 100, &[], Permissions::empty()));
        assert!(is_staff_member(
            &cfg,
            &gcfg,
            999,
            &[RoleId::new(201)],
            Permissions::empty()
        ));
        assert!(is_staff_member(
            &cfg,
            &gcfg,
            999,
            &[RoleId::new(300)],
            Permissions::empty()
        ));
        assert!(is_staff_member(
            &cfg,
            &gcfg,
            999,
            &[],
            Permissions::MODERATE_MEMBERS
        ));
        assert!(!is_staff_member(
            &cfg,
            &gcfg,
            999,
            &[RoleId::new(400)],
            Permissions::SEND_MESSAGES | Permissions::VIEW_CHANNEL
        ));
    }

    #[test]
    fn top_role_rank_handles_empty_roles_and_position_tiebreakers() {
        let mut positions = HashMap::new();
        positions.insert(RoleId::new(10), 5);
        positions.insert(RoleId::new(20), 5);
        positions.insert(RoleId::new(30), 8);

        assert_eq!(member_top_role_rank(&[], &positions), None);
        // Same position: lower role ID wins Discord tiebreak (Reverse(10) > Reverse(20)).
        assert_eq!(
            member_top_role_rank(&[RoleId::new(10), RoleId::new(20)], &positions),
            Some((5, Reverse(10)))
        );
        assert_eq!(
            member_top_role_rank(&[RoleId::new(10), RoleId::new(30)], &positions),
            Some((8, Reverse(30)))
        );
    }

    #[test]
    fn compute_member_guild_permissions_matches_owner_everyone_and_admin_semantics() {
        let guild_id = GuildId::new(1000);
        let owner_id = UserId::new(1);
        let regular_id = UserId::new(2);
        let admin_id = UserId::new(3);

        let mut role_perms = HashMap::new();
        role_perms.insert(RoleId::new(1000), Permissions::VIEW_CHANNEL);
        role_perms.insert(RoleId::new(10), Permissions::MODERATE_MEMBERS);
        role_perms.insert(RoleId::new(20), Permissions::ADMINISTRATOR);

        // Guild owner always receives full permissions without querying cache.
        assert_eq!(
            compute_member_guild_permissions(guild_id, owner_id, owner_id, &[], &role_perms),
            Permissions::all()
        );
        // Regular member inherits @everyone OR'd with assigned roles.
        let reg_perms = compute_member_guild_permissions(
            guild_id,
            owner_id,
            regular_id,
            &[RoleId::new(10)],
            &role_perms,
        );
        assert!(reg_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MODERATE_MEMBERS));
        assert!(!reg_perms.contains(Permissions::ADMINISTRATOR));
        // Administrator role expands to Permissions::all().
        assert_eq!(
            compute_member_guild_permissions(
                guild_id,
                owner_id,
                admin_id,
                &[RoleId::new(20)],
                &role_perms,
            ),
            Permissions::all()
        );
    }

    #[test]
    fn new_joins_only_protects_preexisting_roleless_veterans_and_only_sweeps_post_cutoff_joiners() {
        let now = Utc::now();
        let cutoff = now - chrono::Duration::days(1);
        let re = default_re();

        // Pre-existing roleless veteran on an @everyone-based 2,500-member server MUST be skipped!
        let roleless_veteran = MemberOnboardingInput {
            roles_empty: true,
            joined_at: Some(now - chrono::Duration::days(365)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation_with_policy(
                &roleless_veteran,
                &re,
                None,
                now,
                ExistingMemberPolicy::NewJoinsOnly,
                Some(cutoff),
            ),
            MissedJoinAction::Skip
        );

        // Roleless member with unknown join_at or unset cutoff under new_joins_only fails safe -> Skip.
        let unknown_join_veteran = MemberOnboardingInput {
            roles_empty: true,
            joined_at: None,
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation_with_policy(
                &unknown_join_veteran,
                &re,
                None,
                now,
                ExistingMemberPolicy::NewJoinsOnly,
                Some(cutoff),
            ),
            MissedJoinAction::Skip
        );
        assert_eq!(
            classify_member_for_reconciliation_with_policy(
                &MemberOnboardingInput {
                    roles_empty: true,
                    joined_at: Some(now - chrono::Duration::minutes(5)),
                    ..base_input()
                },
                &re,
                None,
                now,
                ExistingMemberPolicy::NewJoinsOnly,
                None,
            ),
            MissedJoinAction::Skip
        );

        // Post-cutoff roleless newcomer IS caught and placed in waiting room.
        let post_cutoff_newcomer = MemberOnboardingInput {
            roles_empty: true,
            joined_at: Some(now - chrono::Duration::minutes(15)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation_with_policy(
                &post_cutoff_newcomer,
                &re,
                None,
                now,
                ExistingMemberPolicy::NewJoinsOnly,
                Some(cutoff),
            ),
            MissedJoinAction::AssignUnapproved
        );

        // Pre-existing member holding Discord Onboarding role who joined 2h ago (BEFORE cutoff) is skipped!
        let cutoff_recent = now - chrono::Duration::minutes(30);
        let pre_bot_onboarding_member = MemberOnboardingInput {
            roles_empty: false,
            joined_at: Some(now - chrono::Duration::hours(2)),
            ..base_input()
        };
        assert_eq!(
            classify_member_for_reconciliation_with_policy(
                &pre_bot_onboarding_member,
                &re,
                None,
                now,
                ExistingMemberPolicy::NewJoinsOnly,
                Some(cutoff_recent),
            ),
            MissedJoinAction::Skip
        );
    }

    #[test]
    fn preexisting_veterans_are_never_enrolled_into_welcome_queue_or_new_in_town() {
        let now = Utc::now();
        let cutoff = now - chrono::Duration::days(1);
        let bot_joined = now - chrono::Duration::hours(6);

        // Joined before explicit grandfather cutoff -> preexisting veteran.
        assert!(is_preexisting_member_for_welcome_enrollment(
            Some(now - chrono::Duration::days(10)),
            Some(cutoff),
            Some(bot_joined),
            now,
        ));
        // Joined before bot joined guild -> preexisting veteran.
        assert!(is_preexisting_member_for_welcome_enrollment(
            Some(now - chrono::Duration::hours(12)),
            None,
            Some(bot_joined),
            now,
        ));
        // No cutoff & no bot join timestamp, joined >24h ago -> preexisting veteran.
        assert!(is_preexisting_member_for_welcome_enrollment(
            Some(now - chrono::Duration::hours(30)),
            None,
            None,
            now,
        ));
        // Brand-new arrival after cutoff & after bot joined -> NOT preexisting veteran!
        assert!(!is_preexisting_member_for_welcome_enrollment(
            Some(now - chrono::Duration::minutes(5)),
            Some(cutoff),
            Some(bot_joined),
            now,
        ));
    }

    #[test]
    fn stranded_roleless_check_ignores_existing_members_with_other_roles_and_grandfathered_veterans()
     {
        let now = Utc::now();
        let cutoff = now - chrono::Duration::days(1);

        // Existing member holding VIP/Custom roles (roles_empty == false) is NEVER stranded.
        assert!(!is_member_stranded_roleless(
            false,
            false,
            false,
            false,
            false,
            Some(now - chrono::Duration::minutes(5)),
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));
        // Grandfathered roleless veteran (joined before cutoff) is NEVER stranded.
        assert!(!is_member_stranded_roleless(
            false,
            false,
            true,
            false,
            false,
            Some(now - chrono::Duration::days(30)),
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));
        // Genuinely roleless post-cutoff newcomer IS stranded.
        assert!(is_member_stranded_roleless(
            false,
            false,
            true,
            false,
            false,
            Some(now - chrono::Duration::minutes(5)),
            ExistingMemberPolicy::NewJoinsOnly,
            Some(cutoff),
        ));
    }

    #[test]
    fn reconcile_sweep_plan_enforces_audit_only_batch_cap_and_circuit_breaker() {
        assert_eq!(
            evaluate_reconcile_sweep_plan(ExistingMemberPolicy::AuditOnly, 500, true),
            ReconcileSweepPlan::AuditOnly { would_affect: 500 }
        );
        // First boot with >25 candidates trips circuit breaker.
        assert!(matches!(
            evaluate_reconcile_sweep_plan(ExistingMemberPolicy::EnforceAll, 26, true),
            ReconcileSweepPlan::CircuitBreakerTripped {
                would_affect: 26,
                ..
            }
        ));
        // Steady state with 40 candidates caps cleanly to 25 per pass.
        assert_eq!(
            evaluate_reconcile_sweep_plan(ExistingMemberPolicy::NewJoinsOnly, 40, false),
            ReconcileSweepPlan::Proceed {
                batch_limit: RECONCILE_MAX_BATCH_PER_PASS,
                truncated: true,
            }
        );
        // Steady state with >100 candidates trips circuit breaker.
        assert!(matches!(
            evaluate_reconcile_sweep_plan(ExistingMemberPolicy::NewJoinsOnly, 101, false),
            ReconcileSweepPlan::CircuitBreakerTripped {
                would_affect: 101,
                ..
            }
        ));
    }

    #[test]
    fn restricted_role_ids_explicit_first_and_tightened_fallback_prevent_false_positives() {
        // Tightened fallback avoids benign role names while keeping real moderation roles.
        assert!(!is_restricted_role_name("Mute Pings"));
        assert!(!is_restricted_role_name("No Mute"));
        assert!(!is_restricted_role_name("Restricted Access"));
        assert!(!is_restricted_role_name("Age Restricted"));
        assert!(!is_restricted_role_name("Jailbreak"));
        assert!(is_restricted_role_name("Muted"));
        assert!(is_restricted_role_name("🔇 Muted"));
        assert!(is_restricted_role_name("Quarantined"));
        assert!(is_restricted_role_name("Jailed"));
        assert!(is_restricted_role_name("Jail"));
        assert!(is_restricted_role_name("Server Quarantine"));

        // When explicit `restricted_role_ids` is configured, ONLY those IDs match (zero name guessing!).
        let gcfg_explicit = ResolvedGuildConfig {
            restricted_role_ids: [777].into_iter().collect(),
            ..Default::default()
        };
        assert!(is_restricted_role(777, Some("Timeout Box"), &gcfg_explicit));
        assert!(!is_restricted_role(888, Some("Muted"), &gcfg_explicit));

        // When `restricted_role_ids` is empty, falls back to tightened name check.
        let gcfg_empty = ResolvedGuildConfig::default();
        assert!(is_restricted_role(888, Some("Muted"), &gcfg_empty));
        assert!(!is_restricted_role(889, Some("Mute Pings"), &gcfg_empty));
        assert!(!is_restricted_role(
            890,
            Some("Restricted Access"),
            &gcfg_empty
        ));
    }

    #[test]
    fn grandfathered_for_access_honors_audit_only_explicit_cutoff_and_fails_closed() {
        let cutoff = Utc::now() - chrono::Duration::days(1);
        let cutoff_iso = cutoff.to_rfc3339();
        let before_cutoff = Some(cutoff - chrono::Duration::hours(2));
        let at_cutoff = Some(cutoff);
        let after_cutoff = Some(cutoff + chrono::Duration::seconds(1));

        // 1. `new_joins_only` with explicit `approval_grandfathered_before`:
        let mut gcfg = ResolvedGuildConfig {
            approval_enabled: true,
            approval_existing_member_policy: "new_joins_only".to_string(),
            approval_grandfathered_before: Some(cutoff_iso.clone()),
            ..Default::default()
        };
        assert!(is_member_grandfathered_for_access(
            before_cutoff,
            false,
            &gcfg
        ));
        assert!(is_member_grandfathered_for_access(at_cutoff, false, &gcfg));
        assert!(!is_member_grandfathered_for_access(
            after_cutoff,
            false,
            &gcfg
        ));
        // Unknown joined_at fails closed.
        assert!(!is_member_grandfathered_for_access(None, false, &gcfg));
        // Holding `@Unapproved` NEVER bypasses access gates, even pre-cutoff.
        assert!(!is_member_grandfathered_for_access(
            before_cutoff,
            true,
            &gcfg
        ));

        // Explicit `approval_grandfathered_before` takes precedence over a later `setup_completed_at`.
        gcfg.setup_completed_at = Some((cutoff + chrono::Duration::days(1)).to_rfc3339());
        assert!(!is_member_grandfathered_for_access(
            after_cutoff,
            false,
            &gcfg
        ));

        // 2. `new_joins_only` falls back to `setup_completed_at` when explicit cutoff is unset.
        gcfg.approval_grandfathered_before = None;
        gcfg.setup_completed_at = Some(cutoff_iso.clone());
        assert!(is_member_grandfathered_for_access(
            before_cutoff,
            false,
            &gcfg
        ));
        assert!(is_member_grandfathered_for_access(at_cutoff, false, &gcfg));
        assert!(!is_member_grandfathered_for_access(
            after_cutoff,
            false,
            &gcfg
        ));
        assert!(!is_member_grandfathered_for_access(None, false, &gcfg));

        // 3. `new_joins_only` with NO explicit cutoff fails CLOSED (preserves stranded-joiner invariants).
        gcfg.setup_completed_at = None;
        assert!(!is_member_grandfathered_for_access(
            before_cutoff,
            false,
            &gcfg
        ));
        assert!(!is_member_grandfathered_for_access(None, false, &gcfg));

        // 4. `audit_only` exempts missing `@Member` (even without cutoff / joined_at),
        //    but NEVER bypasses `@Unapproved`.
        gcfg.approval_existing_member_policy = "audit_only".to_string();
        assert!(is_member_grandfathered_for_access(
            after_cutoff,
            false,
            &gcfg
        ));
        assert!(is_member_grandfathered_for_access(None, false, &gcfg));
        assert!(!is_member_grandfathered_for_access(
            before_cutoff,
            true,
            &gcfg
        ));

        // 5. `enforce_all` NEVER exempts missing `@Member`, even with an explicit cutoff.
        gcfg.approval_existing_member_policy = "enforce_all".to_string();
        gcfg.approval_grandfathered_before = Some(cutoff_iso);
        assert!(!is_member_grandfathered_for_access(
            before_cutoff,
            false,
            &gcfg
        ));
    }

    #[test]
    fn rehearsal_reconcile_shadow_events_cover_assign_auto_approve_and_circuit_breaker() {
        let labels = ReconcileRehearsalLabels {
            member_role_name: "Member".to_string(),
            unapproved_role_name: "Waiting".to_string(),
            new_in_town_role_name: Some("Fresh Faces".to_string()),
            waiting_room_name: "waiting-room".to_string(),
            waiting_room_channel_id: Some(701),
            mod_log_channel_id: Some(702),
        };

        let empty = build_reconcile_shadow_events(
            99,
            "startup_fallback",
            ExistingMemberPolicy::NewJoinsOnly,
            true,
            &[],
            &labels,
        );
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].severity, SEVERITY_INFO);
        assert_eq!(empty[0].event_type, EVENT_MISSED_JOIN_RECONCILE);

        let mixed: Vec<ReconcileRehearsalCandidate> = (1..=12u64)
            .map(|i| ReconcileRehearsalCandidate {
                user_id: i,
                display_name: format!("Joiner {i}"),
                action: if i % 2 == 0 {
                    MissedJoinAction::AutoApprove
                } else {
                    MissedJoinAction::AssignUnapproved
                },
            })
            .collect();
        let proceed = build_reconcile_shadow_events(
            99,
            "guild_members_chunk",
            ExistingMemberPolicy::NewJoinsOnly,
            false,
            &mixed,
            &labels,
        );
        assert_eq!(proceed.len(), 1 + MAX_SWEEP_SAMPLE_EVENTS);
        assert_eq!(proceed[0].severity, SEVERITY_ACTION);
        assert!(
            proceed[1]
                .planned_actions
                .iter()
                .any(|a| a.contains("Assign @Waiting"))
        );
        assert!(
            proceed[2]
                .planned_actions
                .iter()
                .any(|a| a.contains("Assign @Member"))
        );

        // First-boot > 25 trips safety circuit breaker
        let huge: Vec<ReconcileRehearsalCandidate> = (1..=30u64)
            .map(|i| ReconcileRehearsalCandidate {
                user_id: i,
                display_name: format!("Backlog {i}"),
                action: MissedJoinAction::AssignUnapproved,
            })
            .collect();
        let tripped = build_reconcile_shadow_events(
            99,
            "startup_fallback",
            ExistingMemberPolicy::EnforceAll,
            true,
            &huge,
            &labels,
        );
        assert_eq!(tripped.len(), 1 + MAX_SWEEP_SAMPLE_EVENTS);
        assert_eq!(tripped[0].severity, SEVERITY_CIRCUIT_BREAKER);
        assert_eq!(tripped[1].severity, SEVERITY_WARNING);
    }
}
