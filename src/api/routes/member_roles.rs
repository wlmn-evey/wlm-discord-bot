use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, GuildId, Permissions, RoleId, UserId,
};
use tracing::{error, info, warn};

use super::flags::format_staff_actor;
use super::member_actions::{
    RequiredMemberPerm, fetch_live_member, verify_member_action_authority,
};
use super::{default_true, parse_optional_snowflake};
use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth};
use crate::bot::moderation::role_guard::evaluate_role_in_guild;
use crate::bot::moderation::{ModLogCard, send_mod_log_v2, send_promotion_dm_v2};
use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

const MAX_ROLE_OPS_PER_REQUEST: usize = 25;

#[derive(Debug, Deserialize)]
pub struct UpdateMemberRolesRequest {
    #[serde(default)]
    pub add_role_ids: Vec<String>,
    #[serde(default)]
    pub remove_role_ids: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UpdateMemberRolesResponse {
    pub user_id: String,
    pub added_role_ids: Vec<String>,
    pub removed_role_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PromoteMemberRequest {
    pub target_role_id: String,
    #[serde(default = "default_promote_direction")]
    pub direction: String,
    #[serde(default)]
    pub remove_role_ids: Vec<String>,
    pub reason: Option<String>,
    #[serde(default = "default_true")]
    pub dm_user: bool,
    #[serde(default)]
    pub announce: bool,
    pub channel_id: Option<String>,
}

fn default_promote_direction() -> String {
    "promote".to_string()
}

#[derive(Debug, Serialize)]
pub struct PromoteMemberResponse {
    pub user_id: String,
    pub direction: String,
    pub role_id: String,
    pub role_name: String,
    pub dm_sent: bool,
    pub announced: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_role_ids: Vec<String>,
}

/// Add and/or remove server roles on a member with strict hierarchy & privilege guardrails.
pub async fn update_member_roles(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<UpdateMemberRolesRequest>,
) -> Result<Json<UpdateMemberRolesResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;

    if payload.add_role_ids.len() + payload.remove_role_ids.len() > MAX_ROLE_OPS_PER_REQUEST {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("You can change at most {MAX_ROLE_OPS_PER_REQUEST} roles at once."),
        ));
    }

    let mut add_ids: Vec<u64> = Vec::new();
    let mut seen_add: HashSet<u64> = HashSet::new();
    for raw in &payload.add_role_ids {
        let nz = parse_snowflake(raw).map_err(|msg| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid add role ID: {msg}"),
            )
        })?;
        if seen_add.insert(nz.get()) {
            add_ids.push(nz.get());
        }
    }

    let mut remove_ids: Vec<u64> = Vec::new();
    let mut seen_remove: HashSet<u64> = HashSet::new();
    for raw in &payload.remove_role_ids {
        let nz = parse_snowflake(raw).map_err(|msg| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid remove role ID: {msg}"),
            )
        })?;
        if seen_add.contains(&nz.get()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "A role cannot be both added and removed in the same request.",
            ));
        }
        if seen_remove.insert(nz.get()) {
            remove_ids.push(nz.get());
        }
    }

    if add_ids.is_empty() && remove_ids.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Choose at least one role to add or remove.",
        ));
    }

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::ManageRoles,
    )?;

    let splatted_role_id = gcfg.tomato_splatted_role_id;
    let bot_id = handle.cache.current_user().id;

    struct PendingRoleOp {
        role_id: u64,
        role_name: String,
        is_add: bool,
    }

    // Validate every requested role against hierarchy, managed, splatted, and admin privilege rules up front.
    let validation: Result<Vec<PendingRoleOp>, (StatusCode, String)> = handle
        .cache
        .guild(guild_id)
        .map(|guild| {
            let mut ops: Vec<PendingRoleOp> = Vec::new();
            for &rid in &add_ids {
                let role_id = RoleId::new(rid);
                let Some(role) = guild.roles.get(&role_id) else {
                    return Err((StatusCode::NOT_FOUND, format!("Role {rid} was not found.")));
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
                        format!("Cannot add @{}: {msg}", role.name),
                    ));
                }
                if !target_member.roles.contains(&role_id) {
                    ops.push(PendingRoleOp {
                        role_id: rid,
                        role_name: role.name.to_string(),
                        is_add: true,
                    });
                }
            }
            for &rid in &remove_ids {
                let role_id = RoleId::new(rid);
                let Some(role) = guild.roles.get(&role_id) else {
                    return Err((StatusCode::NOT_FOUND, format!("Role {rid} was not found.")));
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
                        format!("Cannot remove @{}: {msg}", role.name),
                    ));
                }
                if target_member.roles.contains(&role_id) {
                    ops.push(PendingRoleOp {
                        role_id: rid,
                        role_name: role.name.to_string(),
                        is_add: false,
                    });
                }
            }
            Ok(ops)
        })
        .unwrap_or_else(|| {
            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Server role cache is temporarily unavailable. Please try again in a moment."
                    .to_string(),
            ))
        });

    let ops = validation.map_err(|(st, msg)| ApiError::new(st, msg))?;
    if ops.is_empty() {
        return Ok(Json(UpdateMemberRolesResponse {
            user_id: target_id.get().to_string(),
            added_role_ids: vec![],
            removed_role_ids: vec![],
        }));
    }

    let safe_reason = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| format!("Roles updated via Web Dashboard by {}", staff.display_name));
    let discord_reason = crate::bot::automod::clamp_discord_audit_reason(&safe_reason, 512);

    let mut added_ids = Vec::new();
    let mut removed_ids = Vec::new();
    let mut added_names = Vec::new();
    let mut removed_names = Vec::new();

    for PendingRoleOp {
        role_id: rid,
        role_name: rname,
        is_add,
    } in ops
    {
        let role_id = RoleId::new(rid);
        let res = if is_add {
            handle
                .http
                .add_member_role(guild_id, target_id, role_id, Some(&discord_reason))
                .await
        } else {
            handle
                .http
                .remove_member_role(guild_id, target_id, role_id, Some(&discord_reason))
                .await
        };
        if let Err(err) = res {
            error!(
                user_id = target_id.get(),
                role_id = rid,
                is_add,
                error = %err,
                "Failed to mutate member role via dashboard"
            );
            // Record already-applied partial role mutations before returning 502 so audit trail stays accurate.
            if !added_ids.is_empty() || !removed_ids.is_empty() {
                let mut partial_parts = Vec::new();
                if !added_names.is_empty() {
                    partial_parts.push(format!("Added {}", added_names.join(", ")));
                }
                if !removed_names.is_empty() {
                    partial_parts.push(format!("Removed {}", removed_names.join(", ")));
                }
                let partial_summary = partial_parts.join(" · ");
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    "role_update",
                    Some(target_id.get()),
                    None,
                    staff_uid,
                    &format!(
                        "{partial_summary} (Partial — failed {} @{rname}, Dashboard): {safe_reason}",
                        if is_add { "adding" } else { "removing" }
                    ),
                )
                .await;
                db::admin_audit::record(
                    &state.pool,
                    super::audit_log::staff_audit_entry(
                        &staff,
                        gid,
                        db::admin_audit::AuditCategory::Roles,
                        "roles.member_roles_partially_updated",
                        format!(
                            "{partial_summary} (partial — failed {} @{rname})",
                            if is_add { "adding" } else { "removing" }
                        ),
                    )
                    .target_member(target_id.get(), target_member.display_name())
                    .details(serde_json::json!({
                        "partial": true,
                        "added_role_ids": added_ids,
                        "removed_role_ids": removed_ids,
                        "failed_role_id": rid.to_string(),
                        "failed_role_name": rname,
                        "failed_op": if is_add { "add" } else { "remove" },
                        "reason": safe_reason,
                    })),
                )
                .await;
                let mut partial_card = ModLogCard::new(
                    "⚠️ Member Roles Partially Updated (Dashboard)",
                    Color::ORANGE,
                )
                .field("Member", format!("<@{}>", target_id.get()))
                .field("Staff", format_staff_actor(&staff.display_name, staff_uid))
                .field(
                    "Failed On",
                    format!("{} @{rname}", if is_add { "Adding" } else { "Removing" }),
                );
                if !added_ids.is_empty() {
                    partial_card = partial_card.field(
                        "Added",
                        added_ids
                            .iter()
                            .map(|id| format!("<@&{id}>"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
                if !removed_ids.is_empty() {
                    partial_card = partial_card.field(
                        "Removed",
                        removed_ids
                            .iter()
                            .map(|id| format!("<@&{id}>"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
                partial_card = partial_card.block("Reason", &safe_reason);
                send_mod_log_v2(&handle.http, &state, guild_id, partial_card).await;
            }
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!(
                    "Discord rejected {} @{rname}. Check bot permissions and role hierarchy.",
                    if is_add { "adding" } else { "removing" }
                ),
            ));
        }
        if is_add {
            added_ids.push(rid.to_string());
            added_names.push(format!("@{rname}"));
        } else {
            removed_ids.push(rid.to_string());
            removed_names.push(format!("@{rname}"));
        }
    }

    let mut summary_parts = Vec::new();
    if !added_names.is_empty() {
        summary_parts.push(format!("Added {}", added_names.join(", ")));
    }
    if !removed_names.is_empty() {
        summary_parts.push(format!("Removed {}", removed_names.join(", ")));
    }
    let summary_str = summary_parts.join(" · ");

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "role_update",
        Some(target_id.get()),
        None,
        staff_uid,
        &format!("{summary_str} (Dashboard): {safe_reason}"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Roles,
            "roles.member_roles_updated",
            format!("{summary_str} for member"),
        )
        .target_member(target_id.get(), target_member.display_name())
        .details(serde_json::json!({
            "added_role_ids": added_ids,
            "removed_role_ids": removed_ids,
            "reason": safe_reason,
        })),
    )
    .await;

    let mut card = ModLogCard::new(
        "🏷️ Member Roles Updated (Dashboard)",
        Color::from_rgb(99, 102, 241),
    )
    .field("Member", format!("<@{}>", target_id.get()))
    .field("Staff", format_staff_actor(&staff.display_name, staff_uid));
    if !added_ids.is_empty() {
        card = card.field(
            "Added",
            added_ids
                .iter()
                .map(|id| format!("<@&{id}>"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    if !removed_ids.is_empty() {
        card = card.field(
            "Removed",
            removed_ids
                .iter()
                .map(|id| format!("<@&{id}>"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    card = card.block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, card).await;

    info!(
        user_id = target_id.get(),
        added = ?added_ids,
        removed = ?removed_ids,
        by = %staff.username,
        "Updated member roles via dashboard"
    );

    Ok(Json(UpdateMemberRolesResponse {
        user_id: target_id.get().to_string(),
        added_role_ids: added_ids,
        removed_role_ids: removed_ids,
    }))
}

/// Promote or demote a member into/out of a staff or community role (Admin only).
pub async fn promote_member(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<PromoteMemberRequest>,
) -> Result<Json<PromoteMemberResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let role_nz = parse_snowflake(&payload.target_role_id).map_err(|msg| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid target_role_id: {msg}"),
        )
    })?;
    let direction = payload.direction.trim().to_ascii_lowercase();
    if !matches!(direction.as_str(), "promote" | "demote") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "direction must be 'promote' or 'demote'.",
        ));
    }
    let is_promote = direction == "promote";

    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
    let gcfg = state.guild_config(gid).await;

    const MAX_EXTRA_REMOVE_ROLES: usize = 10;
    if payload.remove_role_ids.len() > MAX_EXTRA_REMOVE_ROLES {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "You can remove at most {MAX_EXTRA_REMOVE_ROLES} additional roles in a single request."
            ),
        ));
    }

    let mut extra_remove_ids: Vec<u64> = Vec::new();
    for raw in &payload.remove_role_ids {
        let nz = parse_snowflake(raw).map_err(|msg| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid remove_role_ids entry: {msg}"),
            )
        })?;
        if nz.get() != role_nz.get() && !extra_remove_ids.contains(&nz.get()) {
            extra_remove_ids.push(nz.get());
        }
    }

    let announce_cid = if payload.announce && is_promote {
        parse_optional_snowflake(payload.channel_id.as_deref(), "channel_id")?
    } else {
        None
    };

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord right now.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let target_id = UserId::new(uid_nz.get());
    let target_role_id = RoleId::new(role_nz.get());
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let target_member = fetch_live_member(&handle, guild_id, target_id).await?;
    verify_member_action_authority(
        &handle,
        &state,
        guild_id,
        &staff,
        staff_uid,
        &target_member,
        RequiredMemberPerm::ManageRoles,
    )?;

    let splatted_role_id = gcfg.tomato_splatted_role_id;
    let bot_id = handle.cache.current_user().id;

    let (role_name, guild_name, validated_channel, validated_extra_removes) = handle
        .cache
        .guild(guild_id)
        .map(|guild| {
            let Some(role) = guild.roles.get(&target_role_id) else {
                return Err((
                    StatusCode::NOT_FOUND,
                    "Target role was not found.".to_string(),
                ));
            };
            if let Err(msg) = evaluate_role_in_guild(
                &guild,
                bot_id,
                staff_uid,
                true,
                role,
                splatted_role_id,
                &state.config,
                &gcfg,
            ) {
                return Err((StatusCode::FORBIDDEN, msg.to_string()));
            }
            let mut extra_removes: Vec<(u64, String)> = Vec::new();
            for &rm_id in &extra_remove_ids {
                // Fail closed if an extra_remove_ids entry is missing from the guild role cache.
                let Some(rm_role) = guild.roles.get(&RoleId::new(rm_id)) else {
                    return Err((
                        StatusCode::NOT_FOUND,
                        format!("Role {rm_id} in remove_role_ids was not found in this server."),
                    ));
                };
                if let Err(msg) = evaluate_role_in_guild(
                    &guild,
                    bot_id,
                    staff_uid,
                    true,
                    rm_role,
                    splatted_role_id,
                    &state.config,
                    &gcfg,
                ) {
                    return Err((
                        StatusCode::FORBIDDEN,
                        format!("Cannot remove @{}: {msg}", rm_role.name),
                    ));
                }
                extra_removes.push((rm_id, rm_role.name.to_string()));
            }
            let validated_ch = if let Some(cid_raw) = announce_cid {
                let cid = ChannelId::new(cid_raw);
                let Some(ch) = guild.viewable_channels.get(&cid) else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "Announcement channel was not found or cannot be viewed by the bot."
                            .to_string(),
                    ));
                };
                if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "Announcements can only be posted in text or announcement channels."
                            .to_string(),
                    ));
                }
                if let Some(bm) = guild.members.get(&bot_id)
                    && !guild
                        .user_permissions_in(ch, bm)
                        .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
                {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "The bot needs View Channel and Send Messages permission in that channel."
                            .to_string(),
                    ));
                }
                Some(cid)
            } else {
                None
            };
            Ok((
                role.name.to_string(),
                guild.name.to_string(),
                validated_ch,
                extra_removes,
            ))
        })
        .unwrap_or_else(|| {
            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Server role cache is temporarily unavailable. Please try again in a moment."
                    .to_string(),
            ))
        })
        .map_err(|(st, msg)| ApiError::new(st, msg))?;

    let has_role = target_member.roles.contains(&target_role_id);
    if is_promote && has_role {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_has_role",
            format!("This member already holds @{role_name}."),
        ));
    }
    if !is_promote && !has_role {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "does_not_have_role",
            format!("This member does not currently hold @{role_name}."),
        ));
    }

    let raw_note = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let safe_reason = raw_note
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| {
            if is_promote {
                format!("Promoted to @{role_name} via Web Dashboard")
            } else {
                format!("Removed from @{role_name} via Web Dashboard")
            }
        });
    let discord_reason = crate::bot::automod::clamp_discord_audit_reason(&safe_reason, 512);

    let mutate_res = if is_promote {
        handle
            .http
            .add_member_role(guild_id, target_id, target_role_id, Some(&discord_reason))
            .await
    } else {
        handle
            .http
            .remove_member_role(guild_id, target_id, target_role_id, Some(&discord_reason))
            .await
    };
    if let Err(err) = mutate_res {
        error!(
            user_id = target_id.get(),
            role_id = target_role_id.get(),
            direction = %direction,
            error = %err,
            "Failed to promote/demote member via dashboard"
        );
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected that role update. Verify bot permissions and role hierarchy.",
        ));
    }

    // Optionally remove superseded tier roles on promotion
    let mut removed_extra_ids: Vec<String> = Vec::new();
    let mut removed_extra_names: Vec<String> = Vec::new();
    if is_promote {
        for (rm_id, rm_name) in validated_extra_removes {
            let rm_role = RoleId::new(rm_id);
            if target_member.roles.contains(&rm_role) {
                match handle
                    .http
                    .remove_member_role(guild_id, target_id, rm_role, Some(&discord_reason))
                    .await
                {
                    Ok(()) => {
                        removed_extra_ids.push(rm_id.to_string());
                        removed_extra_names.push(format!("@{rm_name}"));
                    }
                    Err(err) => {
                        warn!(
                            user_id = target_id.get(),
                            role_id = rm_id,
                            error = %err,
                            "Failed to remove superseded role during promotion"
                        );
                    }
                }
            }
        }
    }

    let dm_sent = if is_promote && payload.dm_user {
        send_promotion_dm_v2(&handle.http, target_id, &guild_name, &role_name, raw_note).await
    } else {
        false
    };
    let dm_status = if !is_promote || !payload.dm_user {
        "Skipped"
    } else if dm_sent {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let mut announced = false;
    if let Some(cid) = validated_channel {
        let mut children = vec![text(format!(
            "## 🎖️ Congratulations, <@{}>!\nPlease congratulate **{}** on being promoted to **@{role_name}**!",
            target_id.get(),
            target_member.display_name()
        ))];
        if let Some(note) = raw_note {
            children.push(divider());
            children.push(text(safe_v2_text(note, 800)));
        }
        let card = vec![container(Color::from_rgb(16, 185, 129), children)];
        match cid
            .widen()
            .send_message(
                &handle.http,
                v2_channel_message(card, CreateAllowedMentions::new().users(vec![target_id])),
            )
            .await
        {
            Ok(_) => announced = true,
            Err(err) => {
                warn!(channel_id = cid.get(), user_id = target_id.get(), error = %err, "Failed to post promotion announcement");
            }
        }
    }

    let action_name = if is_promote { "promote" } else { "demote" };
    let removed_suffix = if removed_extra_names.is_empty() {
        String::new()
    } else {
        format!(" · Removed {}", removed_extra_names.join(", "))
    };
    let db_detail = format!(
        "{} @{} ({}){removed_suffix} (Dashboard): {safe_reason}",
        if is_promote {
            "Promoted to"
        } else {
            "Demoted from"
        },
        role_name,
        target_role_id.get()
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        action_name,
        Some(target_id.get()),
        validated_channel.map(|c| c.get()),
        staff_uid,
        &db_detail,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Roles,
            "roles.member_promoted",
            format!(
                "{} member {} @{role_name}",
                if is_promote { "Promoted" } else { "Demoted" },
                if is_promote { "to" } else { "from" },
            ),
        )
        .target_member(target_id.get(), target_member.display_name())
        .details(serde_json::json!({
            "direction": direction,
            "role_id": target_role_id.get().to_string(),
            "role_name": role_name,
            "removed_role_ids": removed_extra_ids,
            "dm_sent": dm_sent,
            "announced": announced,
        })),
    )
    .await;

    let (title, color) = if is_promote {
        (
            "🎖️ Member Promoted (Dashboard)",
            Color::from_rgb(16, 185, 129),
        )
    } else {
        ("⬇️ Member Role Demoted (Dashboard)", Color::ORANGE)
    };
    let mut log_card = ModLogCard::new(title, color)
        .field("Member", format!("<@{}>", target_id.get()))
        .field("Role", format!("<@&{}>", target_role_id.get()))
        .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
        .field("DM Notice", dm_status);
    if !removed_extra_ids.is_empty() {
        log_card = log_card.field(
            "Removed Roles",
            removed_extra_ids
                .iter()
                .map(|id| format!("<@&{id}>"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(&handle.http, &state, guild_id, log_card).await;

    info!(
        user_id = target_id.get(),
        role_id = target_role_id.get(),
        removed_extra = ?removed_extra_ids,
        direction = %direction,
        by = %staff.username,
        "Promoted/demoted member via dashboard"
    );

    Ok(Json(PromoteMemberResponse {
        user_id: target_id.get().to_string(),
        direction,
        role_id: target_role_id.get().to_string(),
        role_name,
        dm_sent,
        announced,
        removed_role_ids: removed_extra_ids,
    }))
}
