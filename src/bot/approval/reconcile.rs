use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{GuildId, GuildMemberFlags, Member, Permissions, RoleId, UserId};
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

use super::events::{OnboardOutcome, onboard_unapproved_member};
use super::pronouns::{matches_pronoun_policy, resolve_pronoun_config};
use super::{ApprovalOutcome, ApprovalPolicy, approve_member_with_handle_policy};

/// Persistent watermark key in `scheduled_job_runs` tracking the last clean onboarding sweep.
pub const JOB_ONBOARDING_RECONCILE: &str = "onboarding_reconcile";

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

/// Returns `true` when a role name indicates an intentional moderation restriction (such as
/// `Muted`, `Quarantine`, or `Jailed`) that must never be overridden with `Unapproved`.
pub fn is_restricted_role_name(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(
                tok.to_ascii_lowercase().as_str(),
                "muted" | "mute" | "quarantine" | "quarantined" | "jail" | "jailed" | "restricted"
            )
        })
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

/// Classify a guild member during missed-join / downtime reconciliation.
///
/// Pure and deterministic so every edge case (offline roleless joins, Discord Onboarding roles,
/// offline nickname edits, half-finished approvals, Membership Screening, staff/VIP/muted guards,
/// and first-boot lookback windows) can be unit-tested thoroughly.
pub fn classify_member_for_reconciliation(
    input: &MemberOnboardingInput<'_>,
    pronoun_re: &Regex,
    last_reconciled_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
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

    // Member holds NEITHER Member NOR Unapproved. Never move staff into the waiting room.
    if input.is_staff {
        return MissedJoinAction::Skip;
    }

    let is_missed_join = if input.roles_empty {
        // Truly roleless members are always stranded and need onboarding regardless of join age.
        true
    } else if input.has_restricted_role_name {
        // Protect intentionally muted/quarantined/jailed members.
        false
    } else if let Some(joined) = input.joined_at {
        // Non-roleless newcomer (e.g. selected Discord Server Onboarding self-assignable roles or
        // received a role from another bot while this bot was offline): only include if they
        // joined during the downtime window (or recent first-boot lookback) so long-standing VIP /
        // special-role members are never disturbed.
        let cutoff = match last_reconciled_at {
            Some(watermark) => watermark - chrono::Duration::seconds(WATERMARK_OVERLAP_SECS),
            None => now - chrono::Duration::hours(FIRST_BOOT_RECENT_JOIN_HOURS),
        };
        joined >= cutoff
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
            self.role_names
                .get(rid)
                .is_some_and(|name| is_restricted_role_name(name))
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
            || (allow_rest_fallback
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

        // Only project cached members when we will actually scan them locally (no full `Member` cloning).
        let cached_members = if !(cache_incomplete && allow_rest_fallback) && bot_cached {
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
            cached_members,
            bot_cached,
            cache_incomplete,
        }
    }) else {
        return false;
    };

    let members: Vec<ReconcileMemberProjection> = if snapshot.cache_incomplete
        && allow_rest_fallback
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

    let mut candidates: Vec<(UserId, Option<DateTime<Utc>>, MissedJoinAction)> = members
        .iter()
        .filter_map(|m| {
            let input = reconcile_ctx.build_input_from_projection(m);
            let action =
                classify_member_for_reconciliation(&input, &pronoun_re, last_reconciled_at, now);
            (action != MissedJoinAction::Skip).then_some((m.user_id, input.joined_at, action))
        })
        .collect();

    // Oldest joiners first so waiting-room greetings appear in chronological join order.
    candidates.sort_by_key(|(uid, joined, _)| {
        (
            joined.map(|dt| dt.timestamp()).unwrap_or(i64::MAX),
            uid.get(),
        )
    });

    let mut assigned_unapproved = 0usize;
    let mut auto_approved = 0usize;
    let mut had_failures = false;

    for (user_id, _, _) in candidates {
        if state.shutdown.is_cancelled() {
            return false;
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
        let live_action = classify_member_for_reconciliation(
            &live_input,
            &pronoun_re,
            last_reconciled_at,
            Utc::now(),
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
            "Completed missed-join onboarding reconciliation sweep"
        );
    }

    if !had_failures && !state.shutdown.is_cancelled() {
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
}
