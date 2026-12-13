use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, RoleId, UserId};
use tracing::{info, warn};

use super::flags::format_staff_actor;
use super::member_actions::{
    RequiredMemberPerm, fetch_live_member, verify_member_action_authority,
};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::role_guard::evaluate_role_in_guild;
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

const MAX_BULK_ROLE_MEMBERS: usize = 25;

#[derive(Debug, Deserialize)]
pub struct BulkMemberRoleRequest {
    pub user_ids: Vec<String>,
    pub role_id: String,
    /// `"add"` or `"remove"`
    pub mode: String,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BulkMemberRoleFailureDto {
    pub user_id: String,
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct BulkMemberRoleResponse {
    pub role_id: String,
    pub role_name: String,
    pub mode: String,
    pub updated: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<BulkMemberRoleFailureDto>,
}

/// Add or remove a single Discord role across up to 25 selected members with full role-guard and hierarchy checks.
pub async fn bulk_update_member_roles(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<BulkMemberRoleRequest>,
) -> Result<Json<BulkMemberRoleResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;

    let mode = payload.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "add" | "remove") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "mode must be 'add' or 'remove'.",
        ));
    }
    let is_add = mode == "add";

    let role_nz = parse_snowflake(&payload.role_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid role_id: {msg}")))?;

    if payload.user_ids.len() > MAX_BULK_ROLE_MEMBERS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("You can update at most {MAX_BULK_ROLE_MEMBERS} members in a single batch."),
        ));
    }

    let mut target_ids: Vec<u64> = Vec::new();
    let mut seen: HashSet<u64> = HashSet::new();
    for raw in &payload.user_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let nz = parse_snowflake(trimmed).map_err(|msg| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid user_ids entry '{trimmed}': {msg}"),
            )
        })?;
        if seen.insert(nz.get()) {
            target_ids.push(nz.get());
        }
    }

    if target_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Select at least one member first.",
        ));
    }

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let role_id = RoleId::new(role_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let bot_id = handle.cache.current_user().id;
    let splatted_role_id = gcfg.tomato_splatted_role_id;

    // Validate the target role up front before touching any member.
    let role_name: String = handle
        .cache
        .guild(guild_id)
        .map(|guild| {
            let Some(role) = guild.roles.get(&role_id) else {
                return Err((StatusCode::NOT_FOUND, "Role was not found.".to_string()));
            };
            if let Err(msg) = evaluate_role_in_guild(
                &guild,
                bot_id,
                staff_uid,
                staff.capabilities.is_admin,
                role,
                splatted_role_id,
                &state.config,
                &gcfg,
            ) {
                return Err((
                    StatusCode::FORBIDDEN,
                    format!(
                        "Cannot {} @{}: {msg}",
                        if is_add { "add" } else { "remove" },
                        role.name
                    ),
                ));
            }
            Ok(role.name.to_string())
        })
        .unwrap_or_else(|| {
            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Server role cache is temporarily unavailable. Please try again in a moment."
                    .to_string(),
            ))
        })
        .map_err(|(st, msg)| ApiError::new(st, msg))?;

    let safe_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| {
            format!(
                "Bulk role {} via Web Dashboard by {}",
                if is_add { "assignment" } else { "removal" },
                staff.display_name
            )
        });

    let mut updated = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();

    for uid in target_ids {
        let uid_str = uid.to_string();
        let target_id = UserId::new(uid);
        let target_member = match fetch_live_member(&handle, guild_id, target_id).await {
            Ok(m) => m,
            Err(err) => {
                failed.push(BulkMemberRoleFailureDto {
                    user_id: uid_str,
                    error: err.message,
                });
                continue;
            }
        };

        if let Err(err) = verify_member_action_authority(
            &handle,
            &state,
            guild_id,
            &staff,
            staff_uid,
            &target_member,
            RequiredMemberPerm::ManageRoles,
        ) {
            failed.push(BulkMemberRoleFailureDto {
                user_id: uid_str,
                error: err.message,
            });
            continue;
        }

        let already_has = target_member.roles.contains(&role_id);
        if (is_add && already_has) || (!is_add && !already_has) {
            skipped.push(uid_str);
            continue;
        }

        let res = if is_add {
            handle
                .http
                .add_member_role(guild_id, target_id, role_id, Some(&safe_reason))
                .await
        } else {
            handle
                .http
                .remove_member_role(guild_id, target_id, role_id, Some(&safe_reason))
                .await
        };

        match res {
            Ok(()) => {
                updated.push(uid_str);
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    "role_update",
                    Some(uid),
                    None,
                    staff_uid,
                    &format!(
                        "{} @{role_name} (Bulk Dashboard): {safe_reason}",
                        if is_add { "Added" } else { "Removed" }
                    ),
                )
                .await;
            }
            Err(err) => {
                warn!(
                    user_id = uid,
                    role_id = role_id.get(),
                    is_add,
                    error = %err,
                    "Failed to update role during bulk member action"
                );
                failed.push(BulkMemberRoleFailureDto {
                    user_id: uid_str,
                    error: "Discord rejected this role change.".to_string(),
                });
            }
        }
    }

    if !updated.is_empty() {
        let mentions = updated
            .iter()
            .take(15)
            .map(|id| format!("<@{id}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if updated.len() > 15 {
            format!(" (+{} more)", updated.len() - 15)
        } else {
            String::new()
        };
        let card = ModLogCard::new(
            format!(
                "🏷️ Bulk Role {} (Dashboard)",
                if is_add { "Assignment" } else { "Removal" }
            ),
            Color::from_rgb(99, 102, 241),
        )
        .field("Role", format!("<@&{}>", role_id.get()))
        .field("Staff", format_staff_actor(&staff.display_name, staff_uid))
        .field(
            "Updated Members",
            format!("{} member(s): {mentions}{suffix}", updated.len()),
        )
        .block("Reason", &safe_reason);
        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
    }

    if !updated.is_empty() {
        db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &staff,
                gid,
                db::admin_audit::AuditCategory::Roles,
                "roles.bulk_roles_updated",
                format!(
                    "Bulk {} @{role_name} on {} member(s) (skipped={}, failed={})",
                    if is_add { "added" } else { "removed" },
                    updated.len(),
                    skipped.len(),
                    failed.len()
                ),
            )
            .target(
                db::admin_audit::AuditTargetType::Role,
                role_id.get(),
                format!("@{role_name}"),
            )
            .details(serde_json::json!({
                "mode": mode,
                "role_id": role_id.get().to_string(),
                "role_name": role_name,
                "updated_count": updated.len(),
                "skipped_count": skipped.len(),
                "failed_count": failed.len(),
            })),
        )
        .await;
    }

    info!(
        role_id = role_id.get(),
        mode = %mode,
        updated = updated.len(),
        skipped = skipped.len(),
        failed = failed.len(),
        by = %staff.username,
        "Completed bulk member role update via dashboard"
    );

    Ok(Json(BulkMemberRoleResponse {
        role_id: role_id.get().to_string(),
        role_name,
        mode,
        updated,
        skipped,
        failed,
    }))
}
