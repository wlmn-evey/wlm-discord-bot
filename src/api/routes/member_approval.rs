use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{EditMember, GuildId, RoleId, UserId};
use tracing::{info, warn};

use super::member_actions::{
    RequiredMemberPerm, fetch_live_member, verify_member_action_authority,
};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::approval::{
    ApprovalInFlightGuard, ApprovalOutcome, approve_member_locked_handle, build_pronoun_nickname,
    matches_pronoun_policy, resolve_pronoun_config,
};
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct ApproveMemberRequest {
    pub pronouns: Option<String>,
    pub preferred_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApproveMemberResponse {
    pub status: String,
    pub user_id: String,
    pub granted_new_in_town: bool,
    pub display_name: String,
    pub pronoun_warning: Option<String>,
}

/// Manually approve a waiting-room member (with optional pronouns/preferred name) via the Dashboard.
pub async fn approve_member_api(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    body: Bytes,
) -> Result<Json<ApproveMemberResponse>, ApiError> {
    let payload: ApproveMemberRequest = if body.is_empty() {
        ApproveMemberRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;
    if !gcfg.approval_ready() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pronoun approval is not enabled or fully configured for this server yet. Enable it and configure the Waiting Room, Unapproved, and Member roles in Server Configuration first.",
        ));
    }
    let (Some(unapproved_id), Some(member_id)) = (
        gcfg.approval_unapproved_role_id,
        gcfg.approval_member_role_id,
    ) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Approval roles must be configured in Server Configuration before approving members.",
        ));
    };
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    // Enforce staff-vs-target & bot-vs-target hierarchy before mutating nicknames or roles.
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::None,
    )?;

    let member_role = RoleId::new(member_id);
    let unapproved_role = RoleId::new(unapproved_id);
    if target_member.roles.contains(&member_role) && !target_member.roles.contains(&unapproved_role)
    {
        return Ok(Json(ApproveMemberResponse {
            status: "already_approved".to_string(),
            user_id: uid_nz.get().to_string(),
            granted_new_in_town: false,
            display_name: target_member.display_name().to_string(),
            pronoun_warning: None,
        }));
    }

    // Acquire ApprovalInFlightGuard BEFORE mutating nickname so GUILD_MEMBER_UPDATE cannot race
    // and steal staff attribution or suppress the #mod-log card.
    let Some(_guard) =
        ApprovalInFlightGuard::try_acquire(&state.approvals_in_flight, gid, uid_nz.get())
    else {
        return Ok(Json(ApproveMemberResponse {
            status: "already_approved".to_string(),
            user_id: uid_nz.get().to_string(),
            granted_new_in_town: false,
            display_name: target_member.display_name().to_string(),
            pronoun_warning: None,
        }));
    };

    let (re, format_hint) = resolve_pronoun_config(&state, guild_id).await;
    let mut final_display = target_member.display_name().to_string();
    let mut enforceable_name: Option<String> = target_member
        .nick
        .as_deref()
        .or(target_member.user.global_name.as_deref())
        .map(str::to_string);

    if let Some(raw_pronouns) = payload
        .pronouns
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pref = payload
            .preferred_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let new_nick = build_pronoun_nickname(
            target_member.user.display_name(),
            target_member.nick.as_deref(),
            pref,
            raw_pronouns,
            &re,
            format_hint.as_deref(),
        )
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

        match guild_id
            .edit_member(
                &handle.http,
                target_id,
                EditMember::new()
                    .nickname(&new_nick)
                    .audit_log_reason("Pronouns added during dashboard approval"),
            )
            .await
        {
            Ok(_) => {
                final_display = new_nick.clone();
                enforceable_name = Some(new_nick);
            }
            Err(err) => {
                warn!(
                    user_id = uid_nz.get(),
                    error = %err,
                    "Failed to update nickname before dashboard approval"
                );
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not update this member's nickname. Check that the bot has Manage Nicknames and sits above their highest role.",
                ));
            }
        }
    }

    let outcome = approve_member_locked_handle(
        &handle.http,
        &handle.cache,
        guild_id,
        target_id,
        &target_member.roles,
        Some(staff_uid),
        Some(&staff.display_name),
        &state,
    )
    .await
    .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;

    let (status, granted_new_in_town) = match outcome {
        ApprovalOutcome::AlreadyApproved => ("already_approved", false),
        ApprovalOutcome::Approved {
            granted_new_in_town,
        } => ("approved", granted_new_in_town),
    };

    let pronoun_warning = if status == "approved"
        && !enforceable_name
            .as_deref()
            .is_some_and(|name| matches_pronoun_policy(name, &re))
    {
        Some(format!(
            "{final_display} does not match the server's pronoun format yet. Hourly pronoun checks may return them to Unapproved unless they add pronouns with /pronouns or a staff member updates their nickname."
        ))
    } else {
        None
    };

    if status == "approved" {
        crate::db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &staff,
                gid,
                crate::db::admin_audit::AuditCategory::Onboarding,
                "onboarding.member_approved",
                "Approved member",
            )
            .target_member(uid_nz.get(), &final_display)
            .details(serde_json::json!({ "granted_new_in_town": granted_new_in_town })),
        )
        .await;
    }

    info!(
        user_id = uid_nz.get(),
        status,
        by = %staff.username,
        "Processed member approval via dashboard"
    );

    Ok(Json(ApproveMemberResponse {
        status: status.to_string(),
        user_id: uid_nz.get().to_string(),
        granted_new_in_town,
        display_name: final_display,
        pronoun_warning,
    }))
}
