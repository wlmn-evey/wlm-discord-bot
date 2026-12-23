pub mod census;
mod commands;
mod enforcement;
mod events;
mod pronouns;
mod reconcile;
mod role_safety;
pub mod self_roles;
mod waiting;
mod waiting_room;

use std::sync::Arc;

use dashmap::DashSet;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, GuildId, RoleId, UserId};
use tracing::{error, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{button_row, container, divider, text, v2_channel_message};
use crate::db;
use crate::state::AppState;

pub use census::{
    build_census_panel_v2, build_welcome_dm_census_button, census_cmd, handle_census_interaction,
    post_census_panel, setup_census_panel,
};
pub use commands::{approve, pronouns, setup_waiting_room};
pub use enforcement::{
    ENFORCEMENT_CIRCUIT_BREAKER_MAX_COUNT, ENFORCEMENT_CIRCUIT_BREAKER_MAX_PERCENT,
    ENFORCEMENT_CIRCUIT_BREAKER_MIN_HOLDERS, ENFORCEMENT_DIGEST_THRESHOLD, EnforcementMemberInput,
    EnforcementRehearsalLabels, EnforcementRehearsalTarget, EnforcementSweepDecision,
    build_pronoun_enforcement_shadow_events, evaluate_enforcement_sweep_decision,
    run_pronoun_enforcement_once, should_revert_member_for_pronouns, spawn_enforce_pronouns_task,
};
pub use events::{
    OnboardOutcome, RehearsalJoinOutcome, RehearsalNicknameOutcome, build_member_join_shadow_event,
    build_nickname_update_shadow_event, evaluate_member_update_auto_approve_policy,
    on_interaction_create, on_member_join, on_member_update, onboard_unapproved_member,
    should_onboard_unapproved_member,
};
pub use pronouns::{
    build_pronoun_nickname, build_waiting_room_card, matches_pronoun_policy,
    post_waiting_room_panel, pronoun_buttons_row, resolve_pronoun_config,
};
pub(crate) use pronouns::{extract_existing_pronouns, strip_existing_pronouns};
pub use reconcile::{
    ExistingMemberPolicy, JOB_ONBOARDING_RECONCILE, MemberOnboardingInput, MissedJoinAction,
    RECONCILE_CIRCUIT_BREAKER_THRESHOLD, RECONCILE_MAX_BATCH_PER_PASS, ReconcileRehearsalCandidate,
    ReconcileRehearsalLabels, ReconcileSweepPlan, build_reconcile_shadow_events,
    classify_member_for_reconciliation, classify_member_for_reconciliation_with_policy,
    evaluate_reconcile_sweep_plan, is_member_at_or_above_bot, is_member_grandfathered,
    is_member_grandfathered_for_access, is_member_stranded_roleless,
    is_preexisting_member_for_welcome_enrollment, is_restricted_role, is_restricted_role_name,
    is_staff_member, load_effective_grandfather_cutoff, member_joined_at_utc, member_top_role_rank,
    parse_rfc3339_utc, reconcile_missed_joins_once, resolve_effective_grandfather_cutoff,
    spawn_onboarding_reconcile_task, trigger_missed_join_reconciliation,
};
pub(crate) use role_safety::{check_onboarding_grant, validate_onboarding_role_attrs};
pub use self_roles::{
    SelfAssignableRoleCheckInput, build_roles_panel_v2, check_member_self_service_eligible_attrs,
    check_member_self_service_eligible_attrs_with_join, dangerous_self_role_permissions,
    handle_self_roles_interaction, post_roles_panel, resolve_reserved_extra_roles, roles,
    setup_roles_panel, validate_self_assignable_role_attrs, validate_self_assignable_role_in_guild,
    validate_self_assignable_role_name,
};
pub(crate) use waiting::WaitingRule;
pub(crate) use waiting_room::submit_quick_approve;
pub use waiting_room::waitingroom;

pub const BTN_SHE_HER: &str = "pronoun_she_her";
pub const BTN_HE_HIM: &str = "pronoun_he_him";
pub const BTN_THEY_THEM: &str = "pronoun_they_them";
pub const BTN_SHE_THEY: &str = "pronoun_she_they";
pub const BTN_CUSTOM: &str = "pronoun_custom";
pub const MODAL_CUSTOM: &str = "pronoun_custom_modal";
pub const CHECKBOX_PRONOUNS: &str = "pronouns_checkboxes";
pub const RADIO_PRONOUNS: &str = "pronouns_radio";
pub const RADIO_PRONOUNS_CUSTOM: &str = "custom";
pub const INPUT_PRONOUNS: &str = "pronouns_input";
pub const INPUT_PREFERRED_NAME: &str = "preferred_name_input";

pub struct ApprovalInFlightGuard {
    set: Arc<DashSet<(u64, u64)>>,
    key: (u64, u64),
}

impl ApprovalInFlightGuard {
    pub fn try_acquire(
        set: &Arc<DashSet<(u64, u64)>>,
        guild_id: u64,
        user_id: u64,
    ) -> Option<Self> {
        let key = (guild_id, user_id);
        if set.insert(key) {
            Some(Self {
                set: set.clone(),
                key,
            })
        } else {
            None
        }
    }
}

impl Drop for ApprovalInFlightGuard {
    fn drop(&mut self) {
        self.set.remove(&self.key);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AlreadyApproved,
    Approved { granted_new_in_town: bool },
}

/// Controls whether non-staff auto-approval may approve newcomers holding non-waiting-room roles
/// (such as Discord Server Onboarding self-assignable roles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicy {
    /// Standard self-service / interactive approval: requires either `Unapproved` or roleless
    /// unless `approved_by.is_some()` (explicit staff `/approve`).
    Standard,
    /// Trusted onboarding auto-approval (downtime reconciliation or Membership Screening completion):
    /// allows approving non-pending, non-guest, non-restricted newcomers who already hold
    /// Discord Server Onboarding roles without weakening manual `/approve` or self-service guards.
    AllowOnboardingRoles,
}

/// Pure eligibility guard verifying live member status and role-policy requirements before
/// granting the `Member` role.
pub fn validate_approval_eligibility(
    pending: bool,
    is_guest: bool,
    has_restricted_role: bool,
    has_unapproved_role: bool,
    roles_empty: bool,
    is_staff_approval: bool,
    policy: ApprovalPolicy,
) -> Result<(), String> {
    if pending {
        return Err(if is_staff_approval {
            "This user hasn't completed Discord's Membership Screening rules yet and cannot be approved until they accept them."
                .to_string()
        } else {
            "Please accept the server's welcome screening rules first before completing approval!"
                .to_string()
        });
    }
    if is_guest {
        return Err(if is_staff_approval {
            "Temporary guest accounts cannot be assigned the full Member role.".to_string()
        } else {
            "Temporary guest accounts cannot be self-approved for the Member role.".to_string()
        });
    }
    if !is_staff_approval {
        if has_restricted_role {
            return Err(
                "Your account currently has a moderation restriction role and cannot be self-approved. Please contact staff."
                    .to_string(),
            );
        }
        // Only allow self-service/auto-approval to grant `Member` if the account holds
        // `Unapproved` (in waiting room), is cleanly roleless (stranded join), or the caller
        // explicitly opted into `ApprovalPolicy::AllowOnboardingRoles` (reconciliation or
        // Membership Screening completion for newcomers with Discord Server Onboarding roles).
        let allow_onboarding_roles = matches!(policy, ApprovalPolicy::AllowOnboardingRoles);
        if !has_unapproved_role && !roles_empty && !allow_onboarding_roles {
            return Err(
                "Your account isn't in the waiting room right now. Please ask a staff member to review your access."
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Delete any tracked waiting-room join greeting for `(guild_id, user_id)` (on approval, leave, or ban).
pub async fn cleanup_waiting_room_greeting(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    user_id: u64,
) {
    if let Some((_, (wr_ch, wr_msg, _))) = state.waiting_room_greetings.remove(&(guild_id, user_id))
    {
        let _ = serenity::ChannelId::new(wr_ch)
            .widen()
            .delete_message(
                http,
                serenity::MessageId::new(wr_msg),
                Some("Tidying waiting room greeting."),
            )
            .await;
    }
}

/// Approve a member who is either Unapproved or roleless (missing Member role after bot downtime/screening).
/// Returns an explicit error if Discord role assignment fails so users are never falsely told they succeeded.
pub async fn approve_member(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    approve_member_with_handle(
        &ctx.http,
        &ctx.cache,
        guild_id,
        user_id,
        roles,
        approved_by,
        None,
        state,
    )
    .await
}

/// Shared approval entry point callable from both Discord commands and the Staff Web Dashboard.
#[allow(clippy::too_many_arguments)]
pub async fn approve_member_with_handle(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    approved_by_label: Option<&str>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    approve_member_with_handle_policy(
        http,
        cache,
        guild_id,
        user_id,
        roles,
        approved_by,
        approved_by_label,
        ApprovalPolicy::Standard,
        state,
    )
    .await
}

/// Shared approval entry point accepting an explicit `ApprovalPolicy` (used by downtime
/// reconciliation and Membership Screening auto-approval for newcomers with Discord Onboarding roles).
#[allow(clippy::too_many_arguments)]
pub async fn approve_member_with_handle_policy(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    approved_by_label: Option<&str>,
    policy: ApprovalPolicy,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    let Some(_guard) = ApprovalInFlightGuard::try_acquire(
        &state.approvals_in_flight,
        guild_id.get(),
        user_id.get(),
    ) else {
        return Ok(ApprovalOutcome::AlreadyApproved);
    };
    approve_member_locked_handle_policy(
        http,
        cache,
        guild_id,
        user_id,
        roles,
        approved_by,
        approved_by_label,
        policy,
        state,
    )
    .await
}

pub(super) async fn approve_member_locked(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    approve_member_locked_handle(
        &ctx.http,
        &ctx.cache,
        guild_id,
        user_id,
        roles,
        approved_by,
        None,
        state,
    )
    .await
}

/// Check whether any of `roles` is a moderation restriction role for this guild.
/// Uses explicit `gcfg.restricted_role_ids` FIRST (zero substring/name guessing when non-empty);
/// falls back to the tightened `is_restricted_role_name` heuristic ONLY when `restricted_role_ids`
/// is empty. Fails closed (`true`) in fallback mode if guild cache is temporarily unavailable.
pub(crate) fn member_has_restricted_role(
    cache: &serenity::Cache,
    guild_id: GuildId,
    roles: &[RoleId],
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
) -> bool {
    if roles.is_empty() {
        return false;
    }
    if !gcfg.restricted_role_ids.is_empty() {
        return roles
            .iter()
            .any(|rid| gcfg.restricted_role_ids.contains(&rid.get()));
    }
    cache
        .guild(guild_id)
        .map(|g| {
            roles.iter().any(|rid| {
                g.roles
                    .get(rid)
                    .is_some_and(|role| is_restricted_role_name(&role.name))
            })
        })
        .unwrap_or(true)
}

/// Pure, unit-testable check verifying whether a member has cleared Waiting Room approval
/// before participating in community features (`/profile`, `/qa ask`, `/suggest submit`,
/// `/tomato`, `/caprese`, `/goose`, etc.).
///
/// Legacy wrapper passing `member_joined_at = None` (fails closed under `new_joins_only`).
pub fn is_member_approved_for_community_attrs(
    is_bot: bool,
    is_pending: bool,
    is_guest: bool,
    is_staff_or_owner: bool,
    member_roles: &[RoleId],
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
) -> Result<(), &'static str> {
    is_member_approved_for_community_attrs_with_join(
        is_bot,
        is_pending,
        is_guest,
        is_staff_or_owner,
        member_roles,
        None,
        gcfg,
    )
}

/// Pure, unit-testable check verifying whether a member has cleared Waiting Room approval
/// (or is grandfathered under `new_joins_only` with an explicit cutoff, or under `audit_only`)
/// before participating in community features (`/profile`, `/qa ask`, `/suggest submit`,
/// `/tomato`, `/caprese`, `/goose`, etc.).
pub fn is_member_approved_for_community_attrs_with_join(
    is_bot: bool,
    is_pending: bool,
    is_guest: bool,
    is_staff_or_owner: bool,
    member_roles: &[RoleId],
    member_joined_at: Option<chrono::DateTime<chrono::Utc>>,
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if is_bot {
        return Err("Bots cannot use community member commands.");
    }
    if is_staff_or_owner {
        return Ok(());
    }
    if is_pending || is_guest {
        return Err("Please complete server onboarding before using community features.");
    }
    if gcfg.approval_enabled {
        let has_unapproved = gcfg
            .approval_unapproved_role_id
            .is_some_and(|rid| member_roles.contains(&RoleId::new(rid)));
        if has_unapproved {
            return Err("Please finish waiting-room approval before using community features.");
        }
        if !is_member_grandfathered_for_access(member_joined_at, has_unapproved, gcfg)
            && gcfg
                .approval_member_role_id
                .is_some_and(|rid| !member_roles.contains(&RoleId::new(rid)))
        {
            return Err("Please finish waiting-room approval before using community features.");
        }
    }
    Ok(())
}

/// Verify whether a live guild `Member` has completed Waiting Room approval and is allowed to use
/// community commands (`/profile`, `/qa ask`, `/suggest submit`, `/tomato`, `/caprese`, `/goose`).
/// Fails closed for unapproved or post-cutoff/untracked stranded roleless joiners when
/// `approval_enabled` is active, while honoring `audit_only` and explicit grandfathering cutoffs.
pub fn is_member_approved_for_community(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &serenity::Member,
    config: &crate::config::AppConfig,
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let is_staff_or_owner = config.bot_owner_ids.contains(&member.user.id.get())
        || cache.guild(guild_id).is_some_and(|g| {
            g.owner_id == member.user.id
                || is_staff_member(
                    config,
                    gcfg,
                    member.user.id.get(),
                    &member.roles,
                    g.member_permissions(member),
                )
        });
    let joined_at = member_joined_at_utc(member).or_else(|| {
        cache.guild(guild_id).and_then(|g| {
            g.members
                .get(&member.user.id)
                .and_then(member_joined_at_utc)
        })
    });
    is_member_approved_for_community_attrs_with_join(
        member.user.bot(),
        member.pending(),
        member.flags.contains(serenity::GuildMemberFlags::IS_GUEST),
        is_staff_or_owner,
        &member.roles,
        joined_at,
        gcfg,
    )
}

enum ApprovalInnerError {
    Blocked(String),
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for ApprovalInnerError {
    fn from(err: anyhow::Error) -> Self {
        Self::Failed(err)
    }
}

impl From<serenity::Error> for ApprovalInnerError {
    fn from(err: serenity::Error) -> Self {
        Self::Failed(err.into())
    }
}

/// Inner approval routine for callers that already hold `ApprovalInFlightGuard` (e.g., before
/// updating a member's nickname so `GUILD_MEMBER_UPDATE` cannot race ahead of approval).
#[allow(clippy::too_many_arguments)]
pub async fn approve_member_locked_handle(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    approved_by_label: Option<&str>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    approve_member_locked_handle_policy(
        http,
        cache,
        guild_id,
        user_id,
        roles,
        approved_by,
        approved_by_label,
        ApprovalPolicy::Standard,
        state,
    )
    .await
}

/// Inner approval routine accepting an explicit `ApprovalPolicy` for callers already holding
/// `ApprovalInFlightGuard`.
#[allow(clippy::too_many_arguments)]
pub async fn approve_member_locked_handle_policy(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    approved_by_label: Option<&str>,
    policy: ApprovalPolicy,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    let is_staff_approval = approved_by.is_some();
    let gcfg = state.guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        return Err(if is_staff_approval {
            "Pronoun approval is not enabled or fully configured for this server yet. Configure the Waiting Room, Unapproved, and Member roles in the Staff Dashboard first."
                .into()
        } else {
            "Your nickname is updated, but pronoun approval isn't enabled on this server yet. Please let staff know if you need help!"
                .into()
        });
    }
    let (Some(unapproved_id), Some(member_id)) = (
        gcfg.approval_unapproved_role_id,
        gcfg.approval_member_role_id,
    ) else {
        error!(
            guild_id = guild_id.get(),
            "Approval role IDs are missing from guild config."
        );
        return Err(if is_staff_approval {
            "Approval role IDs are not configured for this server yet. Configure them in the Staff Dashboard first."
                .into()
        } else {
            "Your nickname is updated, but the server's approval roles aren't set up yet. Please let staff know!"
                .into()
        });
    };

    let unapproved_role = RoleId::new(unapproved_id);
    let member_role = RoleId::new(member_id);
    let new_in_town_role = if gcfg.welcome_wagon_ready() {
        gcfg.welcome_new_in_town_role_id.map(RoleId::new)
    } else {
        None
    };

    // Already approved cleanly (has Member role and does not carry Unapproved).
    if roles.contains(&member_role) && !roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    let result = approve_member_inner(
        http,
        cache,
        guild_id,
        user_id,
        unapproved_role,
        member_role,
        new_in_town_role,
        approved_by,
        approved_by_label,
        policy,
        state,
    )
    .await;

    match result {
        Ok(outcome) => Ok(outcome),
        Err(ApprovalInnerError::Blocked(msg)) => Err(msg),
        Err(ApprovalInnerError::Failed(err)) => {
            error!(guild_id = guild_id.get(), user_id = user_id.get(), error = %err, "Member approval encountered an error");
            Err(if is_staff_approval {
                "Couldn't assign the Member role to this account. Verify the bot's Manage Roles permission and role hierarchy."
                    .into()
            } else {
                "Your nickname is updated, but I couldn't give you the Member role. Please ping a staff member so they can let you in!"
                    .into()
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn approve_member_inner(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    unapproved_role: RoleId,
    member_role: RoleId,
    new_in_town_role: Option<RoleId>,
    approved_by: Option<u64>,
    approved_by_label: Option<&str>,
    policy: ApprovalPolicy,
    state: &AppState,
) -> Result<ApprovalOutcome, ApprovalInnerError> {
    let bypass_quarantine_guard = approved_by.is_some();

    // Re-fetch live member state to avoid racing stale snapshots.
    let member = guild_id.member(http, user_id).await?;
    if member.roles.contains(&member_role) && !member.roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    // Security guards: never let self-service / auto-approval bypass Membership Screening,
    // temporary Guest accounts, or moderation quarantine/restricted roles.
    let gcfg = state.guild_config(guild_id.get()).await;
    let has_restricted = !bypass_quarantine_guard
        && member_has_restricted_role(cache, guild_id, &member.roles, &gcfg);
    validate_approval_eligibility(
        member.pending(),
        member.flags.contains(serenity::GuildMemberFlags::IS_GUEST),
        has_restricted,
        member.roles.contains(&unapproved_role),
        member.roles.is_empty(),
        bypass_quarantine_guard,
        policy,
    )
    .map_err(ApprovalInnerError::Blocked)?;

    // Check prior onboarding history AND pre-existing join timestamp BEFORE recording this
    // approval so returning veterans AND pre-existing server members (joining before the
    // grandfather cutoff / bot onboarding / >24h on first boot) are NEVER enrolled into
    // `@New In Town`, `welcome_queue`, Check-In DMs, or `"🎉 Welcome!"` DMs.
    let prior_history =
        db::moderation::has_prior_onboarding_history(&state.pool, guild_id.get(), user_id.get())
            .await
            .ok()
            .flatten();
    let is_returning_veteran = match prior_history {
        Some(v) => v,
        None => db::levels::get_user(&state.pool, user_id.get(), guild_id.get())
            .await
            .ok()
            .flatten()
            .is_some_and(|u| u.is_approved),
    };
    let member_joined_at = member
        .joined_at
        .and_then(|ts| chrono::DateTime::from_timestamp(ts.unix_timestamp(), 0));
    let explicit_grandfather_cutoff =
        parse_rfc3339_utc(gcfg.approval_grandfathered_before.as_deref());
    let bot_joined_guild_at = db::guilds::get_guild(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten()
        .and_then(|g| parse_rfc3339_utc(Some(&g.joined_at)));
    let is_preexisting_veteran = is_preexisting_member_for_welcome_enrollment(
        member_joined_at,
        explicit_grandfather_cutoff,
        bot_joined_guild_at,
        chrono::Utc::now(),
    );
    let skip_newcomer_enrollment = is_returning_veteran || is_preexisting_veteran;
    let already_has_nit = new_in_town_role.is_some_and(|r| member.roles.contains(&r));

    if !member.roles.contains(&member_role) {
        check_onboarding_grant(cache, guild_id, member_role, &gcfg)
            .map_err(|reason| ApprovalInnerError::Blocked(reason.to_string()))?;
    }
    if let Some(role) = new_in_town_role
        && !skip_newcomer_enrollment
        && !already_has_nit
    {
        check_onboarding_grant(cache, guild_id, role, &gcfg)
            .map_err(|reason| ApprovalInnerError::Blocked(reason.to_string()))?;
    }

    // Add Member role BEFORE removing Unapproved role so failures never strand a user roleless.
    if !member.roles.contains(&member_role) {
        http.add_member_role(guild_id, user_id, member_role, Some("Pronouns approved."))
            .await?;
    }

    let granted_new_in_town = if let Some(nit_role) = new_in_town_role {
        if !skip_newcomer_enrollment && !already_has_nit {
            if let Err(err) = http
                .add_member_role(
                    guild_id,
                    user_id,
                    nit_role,
                    Some("Enrolled in Welcome Wagon."),
                )
                .await
            {
                warn!(guild_id = guild_id.get(), user_id = user_id.get(), error = %err, "Failed to add newcomer role during approval");
                false
            } else {
                true
            }
        } else {
            false
        }
    } else {
        false
    };

    if member.roles.contains(&unapproved_role) {
        http.remove_member_role(
            guild_id,
            user_id,
            unapproved_role,
            Some("Pronouns approved."),
        )
        .await?;
    }

    // Tidy up their old waiting-room join greeting card if we posted one during this uptime.
    cleanup_waiting_room_greeting(http, state, guild_id.get(), user_id.get()).await;

    // Best-effort donor Supporter role sync now that Waiting Room approval has completed
    // (donors whose role was deferred while unapproved receive `@Supporter` automatically).
    if !member.user.bot() {
        let mut post_approval_roles: Vec<RoleId> = member
            .roles
            .iter()
            .copied()
            .filter(|r| *r != unapproved_role)
            .collect();
        if !post_approval_roles.contains(&member_role) {
            post_approval_roles.push(member_role);
        }
        let _ = crate::bot::donations::roles::resync_supporter_role_for_approved_member(
            http,
            cache,
            guild_id,
            user_id,
            &post_approval_roles,
            state,
        )
        .await;
    }

    let _ = db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), true).await;
    let (actor_id, reason) = match (approved_by, approved_by_label) {
        (Some(staff_id), Some(label)) => {
            (staff_id, format!("Approved via Web Dashboard by {label}"))
        }
        (Some(staff_id), None) => (
            staff_id,
            "Approved manually by staff (/approve)".to_string(),
        ),
        (None, _) => (
            cache.current_user().id.get(),
            "Pronouns verified; member approved".to_string(),
        ),
    };
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "approve",
        Some(user_id.get()),
        None,
        actor_id,
        &reason,
    )
    .await;

    if let Some(staff_id) = approved_by {
        let nit_mention =
            crate::bot::role_mention_or_label(new_in_town_role.map(|r| r.get()), "Newcomer");
        let nit_status = if new_in_town_role.is_none() {
            "Welcome Wagon disabled".to_string()
        } else if granted_new_in_town {
            format!("Added to {nit_mention}")
        } else if already_has_nit {
            format!("Already in {nit_mention}")
        } else if is_preexisting_veteran {
            "Existing server veteran (skipped)".to_string()
        } else if is_returning_veteran {
            "Returning / already graduated".to_string()
        } else {
            format!("Could not add {nit_mention}")
        };
        let approved_by_field = match (staff_id > 0, approved_by_label) {
            (true, Some(label)) => format!("{label} (<@{staff_id}>)"),
            (true, None) => format!("<@{staff_id}>"),
            (false, Some(label)) => label.to_string(),
            (false, None) => "Staff".to_string(),
        };
        let heading = if approved_by_label.is_some() {
            "✅ Member Approved (Dashboard)"
        } else {
            "✅ Member Approved"
        };
        let log_card = ModLogCard::new(heading, Color::DARK_GREEN)
            .field("Member", format!("<@{}>", user_id.get()))
            .field("Approved By", approved_by_field)
            .field("Welcome Wagon", nit_status);
        send_mod_log_v2(http, state, guild_id, log_card).await;
    }

    let guild_name = cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    // Post-approval onboarding hooks for brand-new arrivals (never re-queue, schedule check-ins,
    // or send `"🎉 Welcome!"` DMs to returning or pre-existing server veterans).
    let mut show_census_button = false;
    if !skip_newcomer_enrollment {
        if (gcfg.welcome_wagon_ready() || granted_new_in_town)
            && let Err(err) = db::onboarding::welcome_queue::enqueue_welcome_item(
                &state.pool,
                guild_id.get(),
                user_id.get(),
                None,
            )
            .await
        {
            warn!(guild_id = guild_id.get(), user_id = user_id.get(), error = %err, "Failed to enqueue member into Welcome Queue");
        }

        if let Ok(checkin_cfg) =
            db::onboarding::checkins::get_settings(&state.pool, guild_id.get()).await
            && checkin_cfg.checkin_dms_enabled
            && !state
                .is_privacy_restricted(guild_id.get(), user_id.get(), "checkin_dms")
                .await
            && let Err(err) = db::onboarding::checkins::schedule_member_checkins(
                &state.pool,
                guild_id.get(),
                user_id.get(),
                chrono::Utc::now(),
                &checkin_cfg.checkin_delays_hours,
            )
            .await
        {
            warn!(guild_id = guild_id.get(), user_id = user_id.get(), error = %err, "Failed to schedule onboarding check-in DMs");
        }

        if let Ok(census_cfg) =
            db::onboarding::census::get_settings(&state.pool, guild_id.get()).await
            && census_cfg.enabled
            && census_cfg.prompt_in_welcome_dm
            && let Ok(cats) = db::onboarding::census::list_categories_with_options(
                &state.pool,
                guild_id.get(),
                true,
            )
            .await
            && cats.iter().any(|c| !c.options.is_empty())
        {
            show_census_button = true;
        }
    }

    // Never send unsolicited "🎉 Welcome!" DMs to pre-existing server veterans.
    if !is_preexisting_veteran && let Ok(dm) = user_id.create_dm_channel(http).await {
        let heading_body = if is_returning_veteran {
            format!(
                "## 👋 Welcome Back to {guild_name}!\nYour pronouns are updated and your full access to **{guild_name}** is restored."
            )
        } else {
            format!(
                "## 🎉 Welcome to {guild_name}!\nYou're all set! Your nickname is updated and you now have full access to **{guild_name}**."
            )
        };
        let mut children = vec![text(heading_body)];
        if show_census_button {
            children.push(divider());
            children.push(text(
                "**Optional quick step:** Tell us a little about your interests with the Onboarding Census below — it only takes a few seconds and can set up matching roles for you.",
            ));
            children.push(button_row(vec![build_welcome_dm_census_button(
                guild_id.get(),
            )]));
        }
        children.push(divider());
        children.push(text(
            "-# You can update your pronouns anytime with `/pronouns`, pick roles with `/roles`, or check `/help` to explore server commands.",
        ));
        let card = vec![container(Color::DARK_GREEN, children)];
        let _ = dm
            .id
            .widen()
            .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
            .await;
    }

    Ok(ApprovalOutcome::Approved {
        granted_new_in_town,
    })
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};

    use super::*;
    use crate::db::guilds::ResolvedGuildConfig;

    fn approval_guild_config(
        policy: &str,
        grandfathered_before: Option<String>,
        setup_completed_at: Option<String>,
    ) -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id: 100,
            approval_enabled: true,
            approval_waiting_room_channel_id: Some(500),
            approval_unapproved_role_id: Some(200),
            approval_member_role_id: Some(201),
            approval_existing_member_policy: policy.to_string(),
            approval_grandfathered_before: grandfathered_before,
            setup_completed_at,
            ..Default::default()
        }
    }

    #[test]
    fn community_gate_allows_grandfathered_and_audit_only_while_blocking_unapproved_and_post_cutoff()
     {
        let cutoff = Utc::now() - Duration::days(1);
        let cutoff_iso = cutoff.to_rfc3339();
        let veteran_joined = Some(cutoff - Duration::days(30));
        let newcomer_joined = Some(cutoff + Duration::minutes(5));
        let unapproved = RoleId::new(200);
        let vip_role = RoleId::new(999);

        // Instant Cutoff (`new_joins_only` + `approval_grandfathered_before`):
        let gcfg = approval_guild_config("new_joins_only", Some(cutoff_iso.clone()), None);
        // Pre-cutoff veteran without @Member (roleless or holding VIP role) -> allowed!
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_ok()
        );
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[vip_role],
                veteran_joined,
                &gcfg,
            )
            .is_ok()
        );
        // Pre-cutoff veteran holding @Unapproved -> still blocked unconditionally!
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[unapproved],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        // Pending, guest, and bot -> still blocked unconditionally!
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                true,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                true,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            is_member_approved_for_community_attrs_with_join(
                true,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        // Post-cutoff newcomer without @Member -> blocked!
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                newcomer_joined,
                &gcfg,
            )
            .is_err()
        );
        // Unknown joined_at without @Member -> fails closed!
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                None,
                &gcfg,
            )
            .is_err()
        );

        // `setup_completed_at` fallback when explicit cutoff is unset:
        let gcfg_setup = approval_guild_config("new_joins_only", None, Some(cutoff_iso.clone()));
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[vip_role],
                veteran_joined,
                &gcfg_setup,
            )
            .is_ok()
        );
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                newcomer_joined,
                &gcfg_setup,
            )
            .is_err()
        );

        // No cutoff (`None`) -> fails closed even for old members!
        let gcfg_no_cutoff = approval_guild_config("new_joins_only", None, None);
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg_no_cutoff,
            )
            .is_err()
        );

        // `audit_only`: allows missing @Member, still blocks @Unapproved / pending / guest!
        let gcfg_audit = approval_guild_config("audit_only", None, None);
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                newcomer_joined,
                &gcfg_audit,
            )
            .is_ok()
        );
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[unapproved],
                veteran_joined,
                &gcfg_audit,
            )
            .is_err()
        );

        // `enforce_all`: blocks pre-cutoff veterans without @Member!
        let gcfg_enforce = approval_guild_config("enforce_all", Some(cutoff_iso), None);
        assert!(
            is_member_approved_for_community_attrs_with_join(
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg_enforce,
            )
            .is_err()
        );
    }
}
