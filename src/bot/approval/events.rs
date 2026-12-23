use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateCheckboxGroupOption,
    CreateContainerComponent, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateModal, EditInteractionResponse, GuildMemberFlags, InputTextStyle, Interaction, Member,
    ModalInteraction, RoleId,
};
use tracing::{error, info, warn};

use crate::bot::rehearsal::{
    DEFAULT_NOISY_DEBOUNCE_SECS, EVENT_MEMBER_JOIN, EVENT_NICKNAME_UPDATE, SEVERITY_ACTION,
    SEVERITY_INFO, SEVERITY_WARNING, ShadowEventPayload,
};
use crate::bot::ui::{
    ModalValues, container, divider, modal_checkbox_group, modal_note, modal_text_input,
    section_thumb, text, v2_channel_message,
};
use crate::db;
use crate::state::AppState;

const PRONOUN_PRESETS: &[(&str, &str)] = &[
    ("she/her", "she/her"),
    ("he/him", "he/him"),
    ("they/them", "they/them"),
    ("she/they", "she/they"),
    ("he/they", "he/they"),
    ("any/all", "any/all"),
    ("none (no pronouns)", "none"),
];

use super::pronouns::{
    apply_pronouns_and_approve, extract_existing_pronoun_sets, format_pronoun_reply,
    matches_pronoun_policy, pronoun_buttons_row, resolve_pronoun_config, split_pronoun_sets,
    strip_existing_pronouns,
};
use super::{
    ApprovalInFlightGuard, ApprovalPolicy, BTN_CUSTOM, BTN_HE_HIM, BTN_SHE_HER, BTN_SHE_THEY,
    BTN_THEY_THEM, CHECKBOX_PRONOUNS, INPUT_PREFERRED_NAME, INPUT_PRONOUNS, MODAL_CUSTOM,
    RADIO_PRONOUNS, RADIO_PRONOUNS_CUSTOM, approve_member_with_handle_policy,
};

/// Pure decision helper for `on_member_update` auto-approval eligibility.
/// Returns `Some(ApprovalPolicy)` when the member update should proceed to pronoun-policy check
/// and auto-approval, or `None` when auto-approval must be skipped.
pub fn evaluate_member_update_auto_approve_policy(
    completed_screening: bool,
    before_nick_unchanged: bool,
    has_restricted_role: bool,
    has_unapproved_role: bool,
    after_roles_empty: bool,
) -> Option<ApprovalPolicy> {
    if !completed_screening && before_nick_unchanged {
        return None;
    }
    if has_restricted_role {
        return None;
    }
    if has_unapproved_role || after_roles_empty {
        return Some(ApprovalPolicy::Standard);
    }
    if completed_screening {
        return Some(ApprovalPolicy::AllowOnboardingRoles);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardOutcome {
    Applied,
    Skipped,
    Failed,
}

/// Assign the unapproved role and greet the member in the waiting room with persistent buttons.
pub async fn on_member_join(ctx: &serenity::Context, member: &Member, state: &AppState) {
    let _ = onboard_unapproved_member(
        &ctx.http,
        &ctx.cache,
        member,
        state,
        "New member, awaiting pronoun approval.",
    )
    .await;
}

/// Pure guard deciding whether `onboard_unapproved_member` should assign `@Unapproved` and greet
/// a joining member in `#waiting-room`. Returns `false` whenever Rehearsal Mode is active,
/// approval is not fully configured, OR the guild's existing-member policy is `AuditOnly`
/// (preview mode performs zero role mutations or `#waiting-room` pings).
pub fn should_onboard_unapproved_member(gcfg: &crate::db::guilds::ResolvedGuildConfig) -> bool {
    !gcfg.rehearsal_mode
        && gcfg.approval_ready()
        && super::ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy)
            != super::ExistingMemberPolicy::AuditOnly
}

/// Pure Rehearsal Mode classification for a member join or Membership Screening completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RehearsalJoinOutcome {
    AssignWaitingRoom {
        unapproved_role_name: String,
        waiting_room_name: String,
    },
    AutoApprove {
        member_role_name: String,
        unapproved_role_name: Option<String>,
        new_in_town_role_name: Option<String>,
        include_welcome_queue: bool,
    },
    AuditOnly,
    AlreadyCompliant {
        reason: String,
    },
}

/// Build a `member_join` Quiet Observation shadow event from a classified join outcome.
pub fn build_member_join_shadow_event(
    guild_id: u64,
    user_id: u64,
    display_name: &str,
    channel_id: Option<u64>,
    outcome: &RehearsalJoinOutcome,
) -> ShadowEventPayload {
    match outcome {
        RehearsalJoinOutcome::AssignWaitingRoom {
            unapproved_role_name,
            waiting_room_name,
        } => ShadowEventPayload::new(
            guild_id,
            EVENT_MEMBER_JOIN,
            SEVERITY_ACTION,
            format!(
                "Would assign @{unapproved_role_name} + post greeting in #{waiting_room_name} for {display_name}"
            ),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![
            format!("Assign @{unapproved_role_name}"),
            format!("Post welcome pronoun greeting card in #{waiting_room_name}"),
        ])
        .blocked_reason("Rehearsal Mode active: zero Discord role edits or channel posts sent."),
        RehearsalJoinOutcome::AutoApprove {
            member_role_name,
            unapproved_role_name,
            new_in_town_role_name,
            include_welcome_queue,
        } => {
            let mut actions = vec![format!("Assign @{member_role_name}")];
            if let Some(unapp) = unapproved_role_name {
                actions.push(format!("Remove @{unapp}"));
            }
            if let Some(nit) = new_in_town_role_name {
                actions.push(format!("Assign @{nit}"));
            }
            if *include_welcome_queue {
                actions.push(
                    "Enqueue member in Welcome Wagon queue and schedule check-in DMs".to_string(),
                );
            }
            actions.push("Send welcome approval DM".to_string());
            ShadowEventPayload::new(
                guild_id,
                EVENT_MEMBER_JOIN,
                SEVERITY_ACTION,
                format!(
                    "Would auto-approve {display_name} -> @{member_role_name} (compliant pronouns)"
                ),
            )
            .actor(user_id, display_name)
            .channel(channel_id)
            .planned_actions(actions)
            .blocked_reason("Rehearsal Mode active: zero Discord role edits, queue writes, or DMs sent.")
        }
        RehearsalJoinOutcome::AuditOnly => ShadowEventPayload::new(
            guild_id,
            EVENT_MEMBER_JOIN,
            SEVERITY_INFO,
            format!(
                "Observed join for {display_name} (audit_only policy: no role changes or greeting)"
            ),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![
            "Audit-only policy active: would take no action on join.".to_string(),
        ])
        .blocked_reason("Rehearsal Mode active (and audit_only policy): zero Discord writes sent."),
        RehearsalJoinOutcome::AlreadyCompliant { reason } => ShadowEventPayload::new(
            guild_id,
            EVENT_MEMBER_JOIN,
            SEVERITY_INFO,
            format!("Grandfathered / compliant join for {display_name}: {reason}"),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![format!("No action required ({reason})")])
        .blocked_reason("Rehearsal Mode active: observation only."),
    }
}

/// Pure Rehearsal Mode classification for a member nickname update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RehearsalNicknameOutcome {
    AutoApprove {
        member_role_name: String,
        removed_unapproved_role_name: Option<String>,
        new_in_town_role_name: Option<String>,
        include_welcome_queue: bool,
    },
    GraceWindowReminder {
        before_name: String,
        after_name: String,
    },
    GrandfatheredExempt,
    CompliantNoAction,
    StillMissingPronouns {
        unapproved_role_name: String,
    },
}

/// Build a `nickname_update` Quiet Observation shadow event from a classified nickname update.
pub fn build_nickname_update_shadow_event(
    guild_id: u64,
    user_id: u64,
    display_name: &str,
    channel_id: Option<u64>,
    outcome: &RehearsalNicknameOutcome,
) -> ShadowEventPayload {
    match outcome {
        RehearsalNicknameOutcome::AutoApprove {
            member_role_name,
            removed_unapproved_role_name,
            new_in_town_role_name,
            include_welcome_queue,
        } => {
            let mut actions = vec![format!("Assign @{member_role_name}")];
            if let Some(unapp) = removed_unapproved_role_name {
                actions.push(format!("Remove @{unapp}"));
            }
            if let Some(nit) = new_in_town_role_name {
                actions.push(format!("Assign @{nit}"));
            }
            if *include_welcome_queue {
                actions.push(
                    "Enqueue member in Welcome Wagon queue and schedule check-in DMs".to_string(),
                );
            }
            actions.push("Send welcome approval DM".to_string());
            actions.push("Delete waiting-room greeting message (if present)".to_string());
            ShadowEventPayload::new(
                guild_id,
                EVENT_NICKNAME_UPDATE,
                SEVERITY_ACTION,
                format!(
                    "Would auto-approve {display_name} -> @{member_role_name} (nickname now matches pronoun format)"
                ),
            )
            .actor(user_id, display_name)
            .channel(channel_id)
            .planned_actions(actions)
            .blocked_reason("Rehearsal Mode active: zero Discord role edits, queue writes, or DMs sent.")
        }
        RehearsalNicknameOutcome::GraceWindowReminder {
            before_name,
            after_name,
        } => ShadowEventPayload::new(
            guild_id,
            EVENT_NICKNAME_UPDATE,
            SEVERITY_WARNING,
            format!(
                "Would send grace-window pronoun reminder DM to {display_name} (nickname changed `{before_name}` -> `{after_name}`)"
            ),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![
            "Send 6-hour grace-window pronoun reminder DM".to_string(),
            "Eligible for next hourly pronoun enforcement sweep if pronouns are not restored"
                .to_string(),
        ])
        .blocked_reason("Rehearsal Mode active: zero DMs or cooldown mutations performed."),
        RehearsalNicknameOutcome::GrandfatheredExempt => ShadowEventPayload::new(
            guild_id,
            EVENT_NICKNAME_UPDATE,
            SEVERITY_INFO,
            format!(
                "Grandfathered / compliant: {display_name} removed pronouns from nickname but is protected by grandfathering cutoff"
            ),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![
            "Grandfathered before cutoff: skip grace-window DM and hourly enforcement".to_string(),
        ])
        .blocked_reason("Rehearsal Mode active: observation only."),
        RehearsalNicknameOutcome::CompliantNoAction => ShadowEventPayload::new(
            guild_id,
            EVENT_NICKNAME_UPDATE,
            SEVERITY_INFO,
            format!("Grandfathered / compliant: {display_name} updated nickname and remains compliant"),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec!["Nickname matches pronoun format: no action needed".to_string()])
        .blocked_reason("Rehearsal Mode active: observation only."),
        RehearsalNicknameOutcome::StillMissingPronouns {
            unapproved_role_name,
        } => ShadowEventPayload::new(
            guild_id,
            EVENT_NICKNAME_UPDATE,
            SEVERITY_INFO,
            format!(
                "{display_name} updated nickname without matching pronoun format; would remain in @{unapproved_role_name}"
            ),
        )
        .actor(user_id, display_name)
        .channel(channel_id)
        .planned_actions(vec![format!(
            "Keep @{unapproved_role_name} until nickname matches pronoun format"
        )])
        .blocked_reason("Rehearsal Mode active: zero Discord writes performed."),
    }
}

fn channel_display_name(
    cache: &serenity::Cache,
    guild_id: serenity::GuildId,
    channel_id: Option<u64>,
    fallback: &str,
) -> String {
    channel_id
        .and_then(|cid| {
            cache.guild(guild_id).and_then(|g| {
                g.viewable_channels
                    .get(&ChannelId::new(cid))
                    .map(|ch| ch.base.name.to_string())
            })
        })
        .unwrap_or_else(|| fallback.to_string())
}

/// Shared, race-safe onboarding routine used by both live `GUILD_MEMBER_ADD` / screening
/// completion events and offline/downtime join reconciliation sweeps.
pub async fn onboard_unapproved_member(
    http: &serenity::Http,
    cache: &serenity::Cache,
    member: &Member,
    state: &AppState,
    audit_reason: &str,
) -> OnboardOutcome {
    if member.user.bot() || member.pending() || member.flags.contains(GuildMemberFlags::IS_GUEST) {
        return OnboardOutcome::Skipped;
    }
    let gid = member.guild_id.get();
    if !state.is_guild_allowed(gid) {
        return OnboardOutcome::Skipped;
    }

    let gcfg = state.guild_config(gid).await;
    if !gcfg.approval_ready() {
        return OnboardOutcome::Skipped;
    }

    if gcfg.rehearsal_mode {
        let member_role = gcfg.approval_member_role_id.map(RoleId::new);
        let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);
        if unapproved_role.is_some_and(|ur| member.roles.contains(&ur)) {
            return OnboardOutcome::Skipped;
        }
        let policy =
            super::ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
        let display_name = member.display_name().to_string();
        let outcome = if member_role.is_some_and(|mr| member.roles.contains(&mr)) {
            let member_role_name = crate::bot::role_display_name(
                cache,
                member.guild_id,
                gcfg.approval_member_role_id,
                "Member",
            );
            RehearsalJoinOutcome::AlreadyCompliant {
                reason: format!("already holds @{member_role_name}"),
            }
        } else if policy == super::ExistingMemberPolicy::AuditOnly {
            RehearsalJoinOutcome::AuditOnly
        } else {
            let unapproved_role_name = crate::bot::role_display_name(
                cache,
                member.guild_id,
                gcfg.approval_unapproved_role_id,
                "Unapproved",
            );
            let waiting_room_name = channel_display_name(
                cache,
                member.guild_id,
                gcfg.approval_waiting_room_channel_id,
                "waiting-room",
            );
            RehearsalJoinOutcome::AssignWaitingRoom {
                unapproved_role_name,
                waiting_room_name,
            }
        };
        let payload = build_member_join_shadow_event(
            gid,
            member.user.id.get(),
            &display_name,
            gcfg.approval_waiting_room_channel_id,
            &outcome,
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        info!(
            guild_id = gid,
            user_id = member.user.id.get(),
            "Rehearsal Mode recorded member join shadow event (zero Discord writes)"
        );
        return OnboardOutcome::Skipped;
    }

    if !should_onboard_unapproved_member(&gcfg) {
        info!(
            guild_id = gid,
            user_id = member.user.id.get(),
            "Skipping waiting-room onboarding: guild is in audit_only mode"
        );
        return OnboardOutcome::Skipped;
    }

    let Some(unapproved_role_id) = gcfg.approval_unapproved_role_id else {
        error!(
            guild_id = gid,
            "Approval unapproved role ID not configured."
        );
        return OnboardOutcome::Skipped;
    };

    let unapproved_role = RoleId::new(unapproved_role_id);
    let member_role = gcfg.approval_member_role_id.map(RoleId::new);
    if member.roles.contains(&unapproved_role)
        || member_role.is_some_and(|mr| member.roles.contains(&mr))
    {
        return OnboardOutcome::Skipped;
    }

    let uid = member.user.id.get();
    if state.approvals_in_flight.contains(&(gid, uid)) {
        return OnboardOutcome::Skipped;
    }
    let Some(_guard) = ApprovalInFlightGuard::try_acquire(&state.onboarding_in_flight, gid, uid)
    else {
        return OnboardOutcome::Skipped;
    };

    if let Err(reason) =
        super::check_onboarding_grant(cache, member.guild_id, unapproved_role, &gcfg)
    {
        warn!(
            guild_id = gid,
            role_id = unapproved_role_id,
            reason,
            "Skipping unsafe waiting room assignment"
        );
        return OnboardOutcome::Failed;
    }

    if let Err(err) = http
        .add_member_role(
            member.guild_id,
            member.user.id,
            unapproved_role,
            Some(audit_reason),
        )
        .await
    {
        if let serenity::Error::Http(ref http_err) = err
            && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
        {
            info!(
                guild_id = gid,
                user_id = uid,
                "Member left guild before unapproved role could be assigned"
            );
            return OnboardOutcome::Skipped;
        }
        error!(guild_id = gid, user_id = uid, error = %err, "Failed to assign unapproved role");
        return OnboardOutcome::Failed;
    }

    let Some(waiting_room_id) = gcfg.approval_waiting_room_channel_id else {
        warn!(
            guild_id = gid,
            user_id = uid,
            "Assigned unapproved role, but approval waiting room channel ID is not configured."
        );
        return OnboardOutcome::Applied;
    };
    if !crate::bot::channel_belongs_to_guild(cache, gid, waiting_room_id) {
        warn!(
            guild_id = gid,
            channel_id = waiting_room_id,
            user_id = uid,
            "Assigned unapproved role, but configured waiting room channel does not belong to guild"
        );
        return OnboardOutcome::Applied;
    }

    let guild_name = cache
        .guild(member.guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let (_, format_hint) = resolve_pronoun_config(state, member.guild_id).await;
    let hint_line = format_hint
        .as_deref()
        .map(|h| format!("**Server format:** {h}"))
        .unwrap_or_else(|| {
            "**Format:** `Name (pronoun/pronoun)`, `Name (any)` / `Name (none)`, or multiple sets like `Alex (she/her, they/them)`"
                .into()
        });

    let card = container(
        Color::from_rgb(88, 101, 242),
        vec![
            section_thumb(
                vec![
                    format!("## 👋 Welcome to {guild_name}, <@{uid}>!"),
                    format!(
                        "Everyone here puts their pronouns in their server nickname so folks know how to refer to you.\n{hint_line}"
                    ),
                ],
                member.face(),
                Some("Member avatar".into()),
            ),
            divider(),
            text(
                "Pick a quick button below, or hit **✨ Choose / Custom** to select multiple sets, enter custom pronouns, or add a preferred name. Once you're set, the rest of the server unlocks right away!",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
        ],
    );

    let msg = v2_channel_message(
        vec![card],
        CreateAllowedMentions::new().users(vec![member.user.id]),
    );

    match ChannelId::new(waiting_room_id)
        .widen()
        .send_message(http, msg)
        .await
    {
        Ok(sent) => {
            let greeting_key = (gid, uid);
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
                uid,
                waiting_room_id,
                sent.id.get(),
                std::time::Instant::now(),
            );
            info!(guild_id = gid, user = %member.user.name, user_id = uid, "Assigned unapproved role and greeted new member");
        }
        Err(err) => {
            error!(guild_id = gid, channel_id = waiting_room_id, user_id = uid, error = %err, "Failed to send waiting room greeting");
        }
    }

    OnboardOutcome::Applied
}

/// Handle Membership Screening completion and manual pronoun nickname updates.
pub async fn on_member_update(
    ctx: &serenity::Context,
    before: Option<&Member>,
    after: &Member,
    state: &AppState,
) {
    let gid = after.guild_id.get();
    if after.user.bot() || !state.is_guild_allowed(gid) {
        return;
    }

    let gcfg = state.guild_config(gid).await;

    // Clear graduation queue if New In Town role was manually removed in Discord
    // (runs even when Pronoun Approval is disabled on this guild; skipped in Rehearsal Mode).
    if !gcfg.rehearsal_mode
        && let Some(nit_id) = gcfg.welcome_new_in_town_role_id
    {
        let nit_role = RoleId::new(nit_id);
        if let Some(prev) = before
            && prev.roles.contains(&nit_role)
            && !after.roles.contains(&nit_role)
        {
            let _ =
                db::graduations::remove_from_queue(&state.pool, gid, after.user.id.get() as i64)
                    .await;
        }
    }

    if after.pending()
        || after.flags.contains(serenity::GuildMemberFlags::IS_GUEST)
        || !gcfg.approval_ready()
    {
        return;
    }

    // If a member just completed Discord Membership Screening (`pending` true -> false, or
    // cache-miss where `before` is `None` and the member is roleless & no longer pending)
    // and has neither Member nor Unapproved role yet, greet & place them in waiting room —
    // unless they already set a compliant nickname/global name (in which case fall through to
    // auto-approval below). Protect pre-existing grandfathered veterans and `audit_only` guilds!
    let policy = super::ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    if !gcfg.rehearsal_mode && policy == super::ExistingMemberPolicy::AuditOnly {
        return;
    }
    let grandfather_cutoff =
        super::resolve_effective_grandfather_cutoff(&state.pool, gid, &gcfg).await;
    let member_joined_at = after
        .joined_at
        .and_then(|ts| chrono::DateTime::from_timestamp(ts.unix_timestamp(), 0));
    let is_grandfathered =
        super::is_member_grandfathered(member_joined_at, policy, grandfather_cutoff);

    let completed_screening = before.is_some_and(|prev| prev.pending() && !after.pending())
        || (before.is_none() && !after.pending() && after.roles.is_empty() && !is_grandfathered);

    if gcfg.rehearsal_mode {
        let Some(member_role_id) = gcfg.approval_member_role_id else {
            return;
        };
        let member_role = RoleId::new(member_role_id);
        let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);
        let display_name = after.display_name().to_string();
        let uid = after.user.id.get();
        let member_role_name = crate::bot::role_display_name(
            &ctx.cache,
            after.guild_id,
            gcfg.approval_member_role_id,
            "Member",
        );
        let unapproved_role_name = crate::bot::role_display_name(
            &ctx.cache,
            after.guild_id,
            gcfg.approval_unapproved_role_id,
            "Unapproved",
        );
        let new_in_town_role_name = gcfg.welcome_wagon_ready().then(|| {
            crate::bot::role_display_name(
                &ctx.cache,
                after.guild_id,
                gcfg.welcome_new_in_town_role_id,
                "New In Town",
            )
        });
        let waiting_room_name = channel_display_name(
            &ctx.cache,
            after.guild_id,
            gcfg.approval_waiting_room_channel_id,
            "waiting-room",
        );
        let (re, _) = resolve_pronoun_config(state, after.guild_id).await;

        if completed_screening
            && let Some(unapp_role) = unapproved_role
            && !after.roles.contains(&unapp_role)
            && !after.roles.contains(&member_role)
        {
            let effective_name = after.nick.as_deref().or(after.user.global_name.as_deref());
            let already_compliant = effective_name.is_some_and(|n| matches_pronoun_policy(n, &re));
            let outcome = if policy == super::ExistingMemberPolicy::AuditOnly {
                RehearsalJoinOutcome::AuditOnly
            } else if already_compliant {
                let bot_joined_at = db::guilds::get_guild(&state.pool, gid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|row| super::parse_rfc3339_utc(Some(&row.joined_at)));
                let is_preexisting = super::is_preexisting_member_for_welcome_enrollment(
                    member_joined_at,
                    grandfather_cutoff,
                    bot_joined_at,
                    chrono::Utc::now(),
                );
                let grant_welcome = gcfg.welcome_wagon_ready() && !is_preexisting;
                RehearsalJoinOutcome::AutoApprove {
                    member_role_name,
                    unapproved_role_name: None,
                    new_in_town_role_name: grant_welcome.then_some(new_in_town_role_name).flatten(),
                    include_welcome_queue: grant_welcome,
                }
            } else {
                RehearsalJoinOutcome::AssignWaitingRoom {
                    unapproved_role_name,
                    waiting_room_name,
                }
            };
            let payload = build_member_join_shadow_event(
                gid,
                uid,
                &display_name,
                gcfg.approval_waiting_room_channel_id,
                &outcome,
            );
            crate::bot::rehearsal::record_shadow_event_with_debounce(
                state,
                &payload,
                Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
            )
            .await;
            return;
        }

        let needs_approval = !after.roles.contains(&member_role)
            || unapproved_role.is_some_and(|u| after.roles.contains(&u));
        if !needs_approval {
            if let Some(prev) = before
                && prev.nick != after.nick
            {
                let is_exempt = ctx.cache.guild(after.guild_id).is_some_and(|g| {
                    g.owner_id == after.user.id
                        || super::is_staff_member(
                            &state.config,
                            &gcfg,
                            uid,
                            &after.roles,
                            g.member_permissions(after),
                        )
                });
                if !is_exempt {
                    let before_name = prev.nick.as_deref().or(prev.user.global_name.as_deref());
                    let after_name = after.nick.as_deref().or(after.user.global_name.as_deref());
                    let before_matches =
                        before_name.is_some_and(|n| matches_pronoun_policy(n, &re));
                    let after_matches = after_name.is_some_and(|n| matches_pronoun_policy(n, &re));
                    let maybe_outcome = if before_matches && !after_matches {
                        if is_grandfathered {
                            Some(RehearsalNicknameOutcome::GrandfatheredExempt)
                        } else if policy != super::ExistingMemberPolicy::AuditOnly {
                            Some(RehearsalNicknameOutcome::GraceWindowReminder {
                                before_name: before_name.unwrap_or(&prev.user.name).to_string(),
                                after_name: after_name.unwrap_or(&after.user.name).to_string(),
                            })
                        } else {
                            None
                        }
                    } else if after_matches {
                        Some(RehearsalNicknameOutcome::CompliantNoAction)
                    } else {
                        None
                    };
                    if let Some(outcome) = maybe_outcome {
                        let payload = build_nickname_update_shadow_event(
                            gid,
                            uid,
                            &display_name,
                            gcfg.approval_waiting_room_channel_id,
                            &outcome,
                        );
                        crate::bot::rehearsal::record_shadow_event_with_debounce(
                            state,
                            &payload,
                            Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
                        )
                        .await;
                    }
                }
            }
            return;
        }

        let before_nick_unchanged = before.is_some_and(|prev| prev.nick == after.nick);
        if !completed_screening && before_nick_unchanged {
            return;
        }
        let has_restricted =
            super::member_has_restricted_role(&ctx.cache, after.guild_id, &after.roles, &gcfg);
        let has_unapproved = unapproved_role.is_some_and(|u| after.roles.contains(&u));
        if evaluate_member_update_auto_approve_policy(
            completed_screening,
            before_nick_unchanged,
            has_restricted,
            has_unapproved,
            after.roles.is_empty(),
        )
        .is_none()
        {
            return;
        }

        let display = after.nick.as_deref().or(after.user.global_name.as_deref());
        let outcome = if display.is_some_and(|name| matches_pronoun_policy(name, &re)) {
            let bot_joined_at = db::guilds::get_guild(&state.pool, gid)
                .await
                .ok()
                .flatten()
                .and_then(|row| super::parse_rfc3339_utc(Some(&row.joined_at)));
            let is_preexisting = super::is_preexisting_member_for_welcome_enrollment(
                member_joined_at,
                grandfather_cutoff,
                bot_joined_at,
                chrono::Utc::now(),
            );
            let grant_welcome = gcfg.welcome_wagon_ready() && !is_preexisting;
            RehearsalNicknameOutcome::AutoApprove {
                member_role_name,
                removed_unapproved_role_name: has_unapproved.then_some(unapproved_role_name),
                new_in_town_role_name: grant_welcome.then_some(new_in_town_role_name).flatten(),
                include_welcome_queue: grant_welcome,
            }
        } else {
            RehearsalNicknameOutcome::StillMissingPronouns {
                unapproved_role_name,
            }
        };
        let payload = build_nickname_update_shadow_event(
            gid,
            uid,
            &display_name,
            gcfg.approval_waiting_room_channel_id,
            &outcome,
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        return;
    }
    if completed_screening
        && let (Some(unapproved_id), Some(member_id)) = (
            gcfg.approval_unapproved_role_id,
            gcfg.approval_member_role_id,
        )
        && !after.roles.contains(&RoleId::new(unapproved_id))
        && !after.roles.contains(&RoleId::new(member_id))
    {
        let effective_name = after.nick.as_deref().or(after.user.global_name.as_deref());
        let already_set_compliant_nick = if let Some(name) = effective_name {
            let (re, _) = resolve_pronoun_config(state, after.guild_id).await;
            matches_pronoun_policy(name, &re)
        } else {
            false
        };
        if !already_set_compliant_nick {
            on_member_join(ctx, after, state).await;
            return;
        }
    }

    let Some(member_role_id) = gcfg.approval_member_role_id else {
        return;
    };
    let member_role = RoleId::new(member_role_id);
    let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);

    // Only auto-approve members who lack the Member role (or still hold Unapproved).
    let needs_approval = !after.roles.contains(&member_role)
        || unapproved_role.is_some_and(|u| after.roles.contains(&u));
    if !needs_approval {
        // If an already-approved non-staff, non-grandfathered member removes their pronouns from
        // their nickname (and enforcement is active, not `audit_only`), send one friendly
        // grace-window DM reminder so they can fix it before the hourly check reverts them.
        if !is_grandfathered
            && let Some(prev) = before
            && prev.nick != after.nick
        {
            let is_exempt = ctx.cache.guild(after.guild_id).is_some_and(|g| {
                g.owner_id == after.user.id
                    || super::is_staff_member(
                        &state.config,
                        &gcfg,
                        after.user.id.get(),
                        &after.roles,
                        g.member_permissions(after),
                    )
            });
            if !is_exempt {
                let (re, format_hint) = resolve_pronoun_config(state, after.guild_id).await;
                let before_name = prev.nick.as_deref().or(prev.user.global_name.as_deref());
                let after_name = after.nick.as_deref().or(after.user.global_name.as_deref());
                if before_name.is_some_and(|n| matches_pronoun_policy(n, &re))
                    && !after_name.is_some_and(|n| matches_pronoun_policy(n, &re))
                {
                    let now_inst = std::time::Instant::now();
                    let cooldown = std::time::Duration::from_secs(6 * 3600);
                    let warn_key = (gid, after.user.id.get());
                    let on_cooldown = state
                        .pronoun_warning_cooldowns
                        .get(&warn_key)
                        .is_some_and(|ts| now_inst.duration_since(*ts) < cooldown);
                    if !on_cooldown {
                        state.record_pronoun_warning_cooldown(
                            gid,
                            after.user.id.get(),
                            now_inst,
                            cooldown,
                        );
                        let guild_name = ctx
                            .cache
                            .guild(after.guild_id)
                            .map(|g| g.name.to_string())
                            .unwrap_or_else(|| "the server".to_string());
                        let hint_str = format_hint
                            .as_deref()
                            .map(|h| format!("\n**Server format:** {h}"))
                            .unwrap_or_else(|| {
                                "\n**Format:** `Name (pronoun/pronoun)`".to_string()
                            });
                        if let Ok(dm) = after.user.id.create_dm_channel(&ctx.http).await {
                            let card = vec![container(
                                Color::from_rgb(250, 204, 21),
                                vec![
                                    text(format!(
                                        "## 👋 Quick Heads-Up from {guild_name}\n\
                                         It looks like your pronouns were removed from your server nickname.{hint_str}"
                                    )),
                                    divider(),
                                    text(
                                        "Run `/pronouns` in the server (or add them back to your nickname) whenever you get a moment so the hourly check doesn't move you back to the waiting room.",
                                    ),
                                ],
                            )];
                            let _ = dm
                                .id
                                .widen()
                                .send_message(
                                    &ctx.http,
                                    v2_channel_message(card, CreateAllowedMentions::new()),
                                )
                                .await;
                        }
                    }
                }
            }
        }
        return;
    }

    let before_nick_unchanged = before.is_some_and(|prev| prev.nick == after.nick);
    if !completed_screening && before_nick_unchanged {
        return;
    }

    // Skip if a button / modal / `/approve` handler already holds the in-flight lock for this user.
    if state
        .approvals_in_flight
        .contains(&(gid, after.user.id.get()))
    {
        return;
    }

    // Never auto-approve quarantined/restricted accounts or accounts with non-onboarding roles
    // (unless they just completed Membership Screening with Discord Server Onboarding roles).
    let has_restricted =
        super::member_has_restricted_role(&ctx.cache, after.guild_id, &after.roles, &gcfg);
    let has_unapproved = unapproved_role.is_some_and(|u| after.roles.contains(&u));
    let Some(approval_policy) = evaluate_member_update_auto_approve_policy(
        completed_screening,
        before_nick_unchanged,
        has_restricted,
        has_unapproved,
        after.roles.is_empty(),
    ) else {
        return;
    };

    let (re, _) = resolve_pronoun_config(state, after.guild_id).await;
    let display = after.nick.as_deref().or(after.user.global_name.as_deref());
    if let Some(name) = display
        && matches_pronoun_policy(name, &re)
    {
        info!(user = %after.display_name(), "Member nickname matches pronouns; approving");
        if let Err(err) = approve_member_with_handle_policy(
            &ctx.http,
            &ctx.cache,
            after.guild_id,
            after.user.id,
            &after.roles,
            None,
            None,
            approval_policy,
            state,
        )
        .await
        {
            warn!(user_id = after.user.id.get(), error = %err, "Auto-approval on nickname update failed");
        }
    }
}

pub(super) fn build_custom_pronoun_modal<'a>(
    current_display: &str,
    re: &regex::Regex,
    format_hint: Option<&str>,
    preferred_override: Option<&str>,
) -> CreateModal<'a> {
    let existing_sets = extract_existing_pronoun_sets(current_display, re);
    let mut matched_presets: Vec<&'static str> = Vec::new();
    let mut custom_sets: Vec<String> = Vec::new();
    for set in existing_sets {
        let lower = set.to_lowercase();
        if let Some(&(_, preset)) = PRONOUN_PRESETS.iter().find(|&&(_, p)| p == lower) {
            if !matched_presets.contains(&preset) {
                matched_presets.push(preset);
            }
        } else {
            custom_sets.push(set);
        }
    }
    let custom_prefill = (!custom_sets.is_empty())
        .then(|| custom_sets.join(", ").chars().take(28).collect::<String>());

    let prefill_name = preferred_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(24).collect::<String>())
        .or_else(|| {
            let base = strip_existing_pronouns(current_display, re);
            let trimmed = base
                .chars()
                .take(20)
                .collect::<String>()
                .trim_end()
                .to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        });

    let guide_text = format_hint
        .map(|h| {
            format!(
                "**Format:** {h}\nCheck one or more sets below, type custom pronouns, or combine both!"
            )
        })
        .unwrap_or_else(|| {
            "**Example:** `Alex (they/them)`, `Alex (none)`, or `Alex (she/her, they/them)`\nCheck one or more sets below, type custom pronouns, or combine both!"
                .to_string()
        });

    let checkbox_opts: Vec<CreateCheckboxGroupOption<'a>> = PRONOUN_PRESETS
        .iter()
        .map(|&(label, value)| {
            let mut opt = CreateCheckboxGroupOption::new(label, value);
            if matched_presets.contains(&value) {
                opt = opt.default_selection(true);
            }
            opt
        })
        .collect();

    CreateModal::new(MODAL_CUSTOM, "Pronouns & Preferred Name").components(vec![
        modal_note(guide_text),
        modal_checkbox_group(
            "Pronouns (pick one or more)",
            "Check any sets that fit you, or leave unchecked to type custom pronouns below.",
            CHECKBOX_PRONOUNS,
            checkbox_opts,
            None,
            Some(PRONOUN_PRESETS.len() as u8),
            false,
        ),
        modal_text_input(
            "Custom / Additional Pronouns",
            "Optional: enter custom pronouns (e.g. ze/zir, any, none) or extra sets to combine above.",
            INPUT_PRONOUNS,
            InputTextStyle::Short,
            Some("e.g. ze/zir, any, none, or she/her, they/them".into()),
            custom_prefill,
            false,
            28,
        ),
        modal_text_input(
            "Preferred Name (optional)",
            "Pre-filled with your name. Shorten it here if you'd like a shorter nickname.",
            INPUT_PREFERRED_NAME,
            InputTextStyle::Short,
            Some("Leave as is, or type a shorter name".into()),
            prefill_name,
            false,
            24,
        ),
    ])
}

/// Resolve the combined pronoun string from a V2 custom-pronoun modal submission.
/// Supports the multi-select `CheckboxGroup` + optional custom input, as well as a fallback for
/// legacy `RadioGroup` modals that may have been open across a bot restart.
fn resolve_modal_pronouns(vals: &ModalValues) -> Result<String, &'static str> {
    let checked_presets: Vec<&str> = vals
        .checkbox_group(CHECKBOX_PRONOUNS)
        .iter()
        .map(String::as_str)
        .filter(|val| PRONOUN_PRESETS.iter().any(|(_, preset)| preset == val))
        .collect();
    let custom_pronouns = vals.text(INPUT_PRONOUNS);

    if !checked_presets.is_empty() {
        let mut combined: Vec<String> = checked_presets.iter().map(|s| (*s).to_string()).collect();
        if let Some(raw_custom) = custom_pronouns {
            let extra_parts: Vec<&str> =
                split_pronoun_sets(raw_custom).unwrap_or_else(|| vec![raw_custom.trim()]);
            for part in extra_parts {
                let cleaned = part
                    .trim()
                    .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
                    .trim();
                if !cleaned.is_empty()
                    && !combined
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(cleaned))
                {
                    combined.push(cleaned.to_string());
                }
            }
        }
        return Ok(combined.join(", "));
    }

    // Legacy fallback if a user submits an older radio-group modal still open from before restart.
    match vals.radio(RADIO_PRONOUNS) {
        Some(preset) if PRONOUN_PRESETS.iter().any(|(_, p)| *p == preset) => {
            return Ok(preset.to_string());
        }
        Some(RADIO_PRONOUNS_CUSTOM) | None => {}
        Some(_) => {
            return Err("Something went wrong with that selection. Please try again!");
        }
    }

    if let Some(custom) = custom_pronouns {
        Ok(custom.to_string())
    } else {
        Err(
            "Pick at least one pronoun option above, or type your own in the Custom Pronouns box (like `ze/zir`, `any`, `none`, or `she/her, they/them`).",
        )
    }
}

/// Handle persistent pronoun buttons and custom pronoun modal submissions. Returns `false` for
/// anything else.
pub async fn on_interaction_create(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(component) => {
            let Some(gid) = component.guild_id else {
                return false;
            };
            if !state.is_guild_allowed(gid.get()) {
                return false;
            }
            match component.data.custom_id.as_str() {
                BTN_SHE_HER => handle_pronoun_button(ctx, component, "she/her", state).await,
                BTN_HE_HIM => handle_pronoun_button(ctx, component, "he/him", state).await,
                BTN_THEY_THEM => handle_pronoun_button(ctx, component, "they/them", state).await,
                BTN_SHE_THEY => handle_pronoun_button(ctx, component, "she/they", state).await,
                BTN_CUSTOM => {
                    let (re, format_hint) = resolve_pronoun_config(state, gid).await;

                    let current_display = ctx
                        .cache
                        .guild(gid)
                        .and_then(|g| {
                            g.members
                                .get(&component.user.id)
                                .map(|m| m.display_name().to_string())
                        })
                        .or_else(|| {
                            component
                                .member
                                .as_ref()
                                .map(|m| m.display_name().to_string())
                        })
                        .unwrap_or_else(|| component.user.display_name().to_string());
                    let modal = build_custom_pronoun_modal(
                        &current_display,
                        &re,
                        format_hint.as_deref(),
                        None,
                    );
                    if let Err(err) = component
                        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                        .await
                    {
                        warn!(error = %err, "Failed to open V2 pronoun setup modal");
                    }
                }
                _ => return false,
            }
            true
        }
        Interaction::Modal(modal) if modal.data.custom_id == MODAL_CUSTOM => {
            let Some(gid) = modal.guild_id else {
                return false;
            };
            if !state.is_guild_allowed(gid.get()) {
                return false;
            }
            handle_pronoun_modal(ctx, modal, state).await;
            true
        }
        _ => false,
    }
}

async fn handle_pronoun_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    pronouns: &str,
    state: &AppState,
) {
    if let Err(err) = component
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer pronoun button interaction");
        return;
    }

    let Some(guild_id) = component.guild_id else {
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("You can only use this button inside a server."),
            )
            .await;
        return;
    };

    let result =
        apply_pronouns_and_approve(ctx, guild_id, component.user.id, None, pronouns, state).await;
    let reply_text = format_pronoun_reply(result, pronouns);
    if let Err(err) = component
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .content(reply_text)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(error = %err, "Failed to edit deferred pronoun button response");
    }
}

async fn handle_pronoun_modal(ctx: &serenity::Context, modal: &ModalInteraction, state: &AppState) {
    if let Err(err) = modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer pronoun modal interaction");
        return;
    }

    let Some(guild_id) = modal.guild_id else {
        let _ = modal
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("You can only submit this inside a server.")
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
        return;
    };

    let vals = ModalValues::extract(&modal.data.components);
    let preferred_name = vals.text(INPUT_PREFERRED_NAME);

    let pronouns = match resolve_modal_pronouns(&vals) {
        Ok(p) => p,
        Err(msg) => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content(msg)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
            return;
        }
    };

    let result = apply_pronouns_and_approve(
        ctx,
        guild_id,
        modal.user.id,
        preferred_name,
        &pronouns,
        state,
    )
    .await;
    let reply_text = format_pronoun_reply(result, pronouns.trim());
    if let Err(err) = modal
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .content(reply_text)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(error = %err, "Failed to edit deferred pronoun modal response");
    }
}

#[cfg(test)]
mod tests {
    use super::serenity::ModalComponent;
    use super::*;

    fn assert_no_nulls(val: &serde_json::Value) {
        match val {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    assert!(!v.is_null(), "Modal serialized null field `{k}`: {val}");
                    assert_no_nulls(v);
                }
            }
            serde_json::Value::Array(arr) => {
                for v in arr {
                    assert_no_nulls(v);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn custom_pronoun_modal_prefills_multiple_presets_and_custom_sets() {
        let re = regex::Regex::new(r"[(\[][a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+[)\]]").unwrap();
        let modal =
            build_custom_pronoun_modal("Alex (she/her, they/them, fae/faer)", &re, None, None);
        let json = serde_json::to_value(&modal).expect("pronoun modal serializes");
        assert_no_nulls(&json);

        let comps = json["components"].as_array().unwrap();
        assert_eq!(comps.len(), 4);
        assert_eq!(comps[1]["component"]["type"], 22); // CheckboxGroup

        let opts = comps[1]["component"]["options"].as_array().unwrap();
        let defaults: Vec<&str> = opts
            .iter()
            .filter(|o| o.get("default").and_then(|d| d.as_bool()) == Some(true))
            .filter_map(|o| o.get("value").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(defaults, vec!["she/her", "they/them"]);

        assert_eq!(comps[2]["component"]["value"], "fae/faer");
        assert_eq!(comps[3]["component"]["value"], "Alex");
    }

    #[test]
    fn resolve_modal_pronouns_combines_checkboxes_and_custom_inputs() {
        let raw = serde_json::json!([
            {
                "type": 18,
                "label": "Pronouns",
                "component": {
                    "type": 22,
                    "custom_id": CHECKBOX_PRONOUNS,
                    "values": ["she/her", "they/them"]
                }
            },
            {
                "type": 18,
                "label": "Custom",
                "component": {
                    "type": 4,
                    "custom_id": INPUT_PRONOUNS,
                    "value": "she/her, fae/faer"
                }
            }
        ]);
        let parsed: Vec<ModalComponent> = serde_json::from_str(&raw.to_string()).unwrap();
        let vals = ModalValues::extract(&parsed);
        assert_eq!(
            resolve_modal_pronouns(&vals).unwrap(),
            "she/her, they/them, fae/faer"
        );

        // Custom-only preserves the user's separator.
        let custom_only = serde_json::json!([
            {
                "type": 18,
                "label": "Pronouns",
                "component": {
                    "type": 22,
                    "custom_id": CHECKBOX_PRONOUNS,
                    "values": []
                }
            },
            {
                "type": 18,
                "label": "Custom",
                "component": {
                    "type": 4,
                    "custom_id": INPUT_PRONOUNS,
                    "value": "he/him & they/them"
                }
            }
        ]);
        let parsed_custom: Vec<ModalComponent> =
            serde_json::from_str(&custom_only.to_string()).unwrap();
        let vals_custom = ModalValues::extract(&parsed_custom);
        assert_eq!(
            resolve_modal_pronouns(&vals_custom).unwrap(),
            "he/him & they/them"
        );

        // Empty selection returns a clear guidance error.
        let empty = serde_json::json!([
            {
                "type": 18,
                "label": "Pronouns",
                "component": {
                    "type": 22,
                    "custom_id": CHECKBOX_PRONOUNS,
                    "values": []
                }
            },
            {
                "type": 18,
                "label": "Custom",
                "component": {
                    "type": 4,
                    "custom_id": INPUT_PRONOUNS,
                    "value": "   "
                }
            }
        ]);
        let parsed_empty: Vec<ModalComponent> = serde_json::from_str(&empty.to_string()).unwrap();
        let vals_empty = ModalValues::extract(&parsed_empty);
        assert!(resolve_modal_pronouns(&vals_empty).is_err());
    }

    #[test]
    fn custom_pronoun_modal_prefills_none_checkbox_and_resolves_selection() {
        let re = regex::Regex::new(crate::config::DEFAULT_PRONOUN_REGEX).unwrap();
        let modal = build_custom_pronoun_modal("Jo (none)", &re, None, None);
        let json = serde_json::to_value(&modal).expect("pronoun modal serializes");
        assert_no_nulls(&json);

        let comps = json["components"].as_array().unwrap();
        let opts = comps[1]["component"]["options"].as_array().unwrap();
        let none_opt = opts
            .iter()
            .find(|o| o.get("value").and_then(|v| v.as_str()) == Some("none"))
            .expect("none checkbox option should exist");
        assert_eq!(none_opt["label"], "none (no pronouns)");
        assert_eq!(none_opt["default"], true);
        assert!(comps[2]["component"].get("value").is_none());
        assert_eq!(comps[3]["component"]["value"], "Jo");

        let submitted = serde_json::json!([
            {
                "type": 18,
                "label": "Pronouns",
                "component": {
                    "type": 22,
                    "custom_id": CHECKBOX_PRONOUNS,
                    "values": ["none"]
                }
            },
            {
                "type": 18,
                "label": "Custom",
                "component": {
                    "type": 4,
                    "custom_id": INPUT_PRONOUNS,
                    "value": ""
                }
            }
        ]);
        let parsed: Vec<ModalComponent> = serde_json::from_str(&submitted.to_string()).unwrap();
        let vals = ModalValues::extract(&parsed);
        assert_eq!(resolve_modal_pronouns(&vals).unwrap(), "none");
    }

    #[test]
    fn should_onboard_unapproved_member_skips_audit_only_and_unconfigured_guilds() {
        let mut gcfg = crate::db::guilds::ResolvedGuildConfig {
            approval_enabled: true,
            approval_waiting_room_channel_id: Some(500),
            approval_unapproved_role_id: Some(200),
            approval_member_role_id: Some(201),
            approval_existing_member_policy: "audit_only".to_string(),
            ..Default::default()
        };
        assert!(gcfg.approval_ready());
        // `audit_only` must NEVER assign @Unapproved or greet live joins in #waiting-room.
        assert!(!should_onboard_unapproved_member(&gcfg));

        // `new_joins_only` and `enforce_all` proceed when `approval_ready()` is true.
        gcfg.approval_existing_member_policy = "new_joins_only".to_string();
        assert!(should_onboard_unapproved_member(&gcfg));

        gcfg.approval_existing_member_policy = "enforce_all".to_string();
        assert!(should_onboard_unapproved_member(&gcfg));

        // Rehearsal Mode must NEVER mutate live Discord roles or post greetings.
        gcfg.rehearsal_mode = true;
        assert!(!should_onboard_unapproved_member(&gcfg));
        gcfg.rehearsal_mode = false;

        // Disabled / incomplete approval never onboards.
        gcfg.approval_enabled = false;
        assert!(!should_onboard_unapproved_member(&gcfg));
    }

    #[test]
    fn rehearsal_join_and_nickname_shadow_events_build_accurate_payloads() {
        let waiting = build_member_join_shadow_event(
            10,
            42,
            "Sam",
            Some(900),
            &RehearsalJoinOutcome::AssignWaitingRoom {
                unapproved_role_name: "Waiting".to_string(),
                waiting_room_name: "waiting-room".to_string(),
            },
        );
        assert_eq!(waiting.event_type, EVENT_MEMBER_JOIN);
        assert_eq!(waiting.severity, SEVERITY_ACTION);
        assert!(waiting.summary.contains("@Waiting"));
        assert!(
            waiting
                .planned_actions
                .iter()
                .any(|a| a.contains("#waiting-room"))
        );

        let auto = build_member_join_shadow_event(
            10,
            43,
            "Alex (they/them)",
            Some(900),
            &RehearsalJoinOutcome::AutoApprove {
                member_role_name: "Member".to_string(),
                unapproved_role_name: None,
                new_in_town_role_name: Some("Fresh Faces".to_string()),
                include_welcome_queue: true,
            },
        );
        assert_eq!(auto.severity, SEVERITY_ACTION);
        assert!(auto.planned_actions.iter().any(|a| a.contains("@Member")));
        assert!(
            auto.planned_actions
                .iter()
                .any(|a| a.contains("Welcome Wagon"))
        );

        let grace = build_nickname_update_shadow_event(
            10,
            44,
            "Jordan",
            None,
            &RehearsalNicknameOutcome::GraceWindowReminder {
                before_name: "Jordan (he/him)".to_string(),
                after_name: "Jordan".to_string(),
            },
        );
        assert_eq!(grace.event_type, EVENT_NICKNAME_UPDATE);
        assert_eq!(grace.severity, SEVERITY_WARNING);
        assert!(
            grace
                .planned_actions
                .iter()
                .any(|a| a.contains("grace-window"))
        );

        let gf = build_nickname_update_shadow_event(
            10,
            45,
            "Veteran",
            None,
            &RehearsalNicknameOutcome::GrandfatheredExempt,
        );
        assert_eq!(gf.severity, SEVERITY_INFO);
        assert!(gf.summary.contains("Grandfathered"));
    }
}
