mod commands;
mod enforcement;
mod events;
mod pronouns;

use std::sync::Arc;

use dashmap::DashSet;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, GuildId, RoleId, UserId};
use tracing::{error, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::db;
use crate::state::AppState;

pub use commands::{approve, pronouns, setup_waiting_room};
pub use enforcement::spawn_enforce_pronouns_task;
pub use events::{on_interaction_create, on_member_join, on_member_update};
pub use pronouns::{
    build_pronoun_nickname, post_waiting_room_panel, pronoun_buttons_row, resolve_pronoun_config,
};

pub const BTN_SHE_HER: &str = "pronoun_she_her";
pub const BTN_HE_HIM: &str = "pronoun_he_him";
pub const BTN_THEY_THEM: &str = "pronoun_they_them";
pub const BTN_SHE_THEY: &str = "pronoun_she_they";
pub const BTN_CUSTOM: &str = "pronoun_custom";
pub const MODAL_CUSTOM: &str = "pronoun_custom_modal";
pub const RADIO_PRONOUNS: &str = "pronouns_radio";
pub const RADIO_PRONOUNS_CUSTOM: &str = "custom";
pub const INPUT_PRONOUNS: &str = "pronouns_input";
pub const INPUT_PREFERRED_NAME: &str = "preferred_name_input";

pub(super) struct ApprovalInFlightGuard {
    set: Arc<DashSet<u64>>,
    user_id: u64,
}

impl ApprovalInFlightGuard {
    pub(super) fn try_acquire(set: &Arc<DashSet<u64>>, user_id: u64) -> Option<Self> {
        if set.insert(user_id) {
            Some(Self {
                set: set.clone(),
                user_id,
            })
        } else {
            None
        }
    }
}

impl Drop for ApprovalInFlightGuard {
    fn drop(&mut self) {
        self.set.remove(&self.user_id);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AlreadyApproved,
    Approved { granted_new_in_town: bool },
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
    let Some(_guard) =
        ApprovalInFlightGuard::try_acquire(&state.approvals_in_flight, user_id.get())
    else {
        return Ok(ApprovalOutcome::AlreadyApproved);
    };
    approve_member_locked(ctx, guild_id, user_id, roles, approved_by, state).await
}

pub(super) async fn approve_member_locked(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    let (Some(unapproved_id), Some(member_id), Some(new_in_town_id)) = (
        state.config.approval_unapproved_role_id,
        state.config.approval_member_role_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        error!("Approval or Welcome Wagon role IDs are missing from config.");
        return Err(
            "Your nickname is updated, but the server's approval roles aren't set up yet. Please let staff know!"
                .into(),
        );
    };

    let unapproved_role = RoleId::new(unapproved_id);
    let member_role = RoleId::new(member_id);
    let new_in_town_role = RoleId::new(new_in_town_id);

    // Already approved cleanly (has Member role and does not carry Unapproved).
    if roles.contains(&member_role) && !roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    let result = approve_member_inner(
        ctx,
        guild_id,
        user_id,
        unapproved_role,
        member_role,
        new_in_town_role,
        approved_by,
        state,
    )
    .await;

    match result {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            error!(user_id = user_id.get(), error = %err, "Member approval encountered an error");
            Err(
                "Your nickname is updated, but I couldn't give you the Member role. Please ping a staff member so they can let you in!"
                    .into(),
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn approve_member_inner(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    unapproved_role: RoleId,
    member_role: RoleId,
    new_in_town_role: RoleId,
    approved_by: Option<u64>,
    state: &AppState,
) -> anyhow::Result<ApprovalOutcome> {
    // Re-fetch live member state to avoid racing stale snapshots.
    let member = guild_id.member(&ctx.http, user_id).await?;
    if member.roles.contains(&member_role) && !member.roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    // Check prior onboarding history BEFORE recording this approval so returning veterans
    // (or members reverted by pronoun enforcement) are NOT re-enrolled into `New In Town`,
    // while explicit `ungraduate` or `pronoun_revert [had_new_in_town]` overrides `users.is_approved`.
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
    let already_has_nit = member.roles.contains(&new_in_town_role);

    // Add Member role BEFORE removing Unapproved role so failures never strand a user roleless.
    if !member.roles.contains(&member_role) {
        ctx.http
            .add_member_role(guild_id, user_id, member_role, Some("Pronouns approved."))
            .await?;
    }

    let granted_new_in_town = if !is_returning_veteran && !already_has_nit {
        if let Err(err) = ctx
            .http
            .add_member_role(
                guild_id,
                user_id,
                new_in_town_role,
                Some("Enrolled in Welcome Wagon."),
            )
            .await
        {
            warn!(user_id = user_id.get(), error = %err, "Failed to add New In Town role during approval");
            false
        } else {
            true
        }
    } else {
        false
    };

    if member.roles.contains(&unapproved_role) {
        ctx.http
            .remove_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Pronouns approved."),
            )
            .await?;
    }

    let _ = db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), true).await;
    let (actor_id, reason) = match approved_by {
        Some(staff_id) => (staff_id, "Approved manually by staff (/approve)"),
        None => (
            ctx.cache.current_user().id.get(),
            "Pronouns verified; member approved",
        ),
    };
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "approve",
        Some(user_id.get()),
        None,
        actor_id,
        reason,
    )
    .await;

    if let Some(staff_id) = approved_by {
        let nit_status = if granted_new_in_town {
            "Added to New In Town"
        } else if already_has_nit {
            "Already in New In Town"
        } else if is_returning_veteran {
            "Returning / already graduated"
        } else {
            "Could not add New In Town"
        };
        let log_card = ModLogCard::new("✅ Member Approved", Color::DARK_GREEN)
            .field("Member", format!("<@{}>", user_id.get()))
            .field("Approved By", format!("<@{staff_id}>"))
            .field("Welcome Wagon", nit_status);
        send_mod_log_v2(&ctx.http, state, guild_id, log_card).await;
    }

    let guild_name = ctx
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    if let Ok(dm) = user_id.create_dm_channel(&ctx.http).await {
        let heading_body = if is_returning_veteran {
            format!(
                "## 👋 Welcome Back to {guild_name}!\nYour pronouns are updated and your full access to **{guild_name}** is restored."
            )
        } else {
            format!(
                "## 🎉 Welcome to {guild_name}!\nYou're all set! Your nickname is updated and you now have full access to **{guild_name}**."
            )
        };
        let card = vec![container(
            Color::DARK_GREEN,
            vec![
                text(heading_body),
                divider(),
                text(
                    "-# You can update your pronouns anytime with `/pronouns`, or check `/help` to explore server commands.",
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

    Ok(ApprovalOutcome::Approved {
        granted_new_in_town,
    })
}
