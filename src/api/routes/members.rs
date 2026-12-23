use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;

use crate::api::auth::{ApiError, ModeratorAuth, StaffSession};
use crate::bot::moderation::check_member_hierarchy_in_guild;
use crate::bot::moderation::role_guard::{
    evaluate_role_in_guild, is_privileged_or_staff_role, role_staff_tag, top_role_rank,
};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::moderation::ModerationLogFilter;
use crate::db::notes::MemberNoteRow;
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

use super::entities::{ModerationLogDto, WarningDto, enrich_mod_log_rows, enrich_warning_rows};
use super::member_tomato::{MemberTomatoDossierDto, build_member_tomato_dossier};
use super::{internal_db_error, parse_optional_snowflake};

#[derive(Debug, Deserialize, Default)]
pub struct MemberSearchQuery {
    pub q: Option<String>,
    pub role_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct MemberSummaryDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub communication_disabled_until: Option<String>,
    pub role_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberSearchResponse {
    pub members: Vec<MemberSummaryDto>,
}

#[derive(Debug, Serialize)]
pub struct MemberBanInfoDto {
    pub banned: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ManageableRoleDto {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub assigned: bool,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
    pub is_privileged: bool,
    pub staff_tag: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PromotionTargetDto {
    pub role_id: String,
    pub role_name: String,
    pub color: u32,
    pub staff_tag: String,
    pub has_role: bool,
    pub allowed: bool,
    pub disabled_reason: Option<String>,
}

#[derive(Debug, Serialize, Default)]
pub struct DossierActorPermissionsDto {
    pub can_timeout: bool,
    pub can_kick: bool,
    pub can_ban: bool,
    pub can_manage_roles: bool,
    pub can_promote_staff: bool,
    pub can_graduate: bool,
    pub can_manage_tomato: bool,
    pub can_manage_xp: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberDossierResponse {
    pub user_id: String,
    pub in_guild: bool,
    pub member: Option<MemberSummaryDto>,
    pub ban_info: Option<MemberBanInfoDto>,
    pub xp: i64,
    pub level: i64,
    pub rank: Option<i64>,
    pub is_approved: bool,
    pub is_new_in_town: bool,
    pub message_count: i64,
    pub tomato: MemberTomatoDossierDto,
    pub manageable_roles: Vec<ManageableRoleDto>,
    pub promotion_targets: Vec<PromotionTargetDto>,
    pub actor_permissions: DossierActorPermissionsDto,
    pub warnings: Vec<WarningDto>,
    pub notes: Vec<MemberNoteRow>,
    pub legacy_notes: Option<String>,
    pub recent_mod_logs: Vec<ModerationLogDto>,
    pub escalation: Option<db::automod::MemberEscalationSummary>,
    pub has_community_profile: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateNoteRequest {
    pub content: String,
}

pub async fn search_members(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<MemberSearchQuery>,
) -> Result<Json<MemberSearchResponse>, ApiError> {
    let (Some(gid), Some(handle)) = (staff.guild_id_u64, state.discord_handle().await) else {
        return Ok(Json(MemberSearchResponse { members: vec![] }));
    };

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let role_filter =
        parse_optional_snowflake(query.role_id.as_deref(), "role_id")?.map(RoleId::new);
    let limit = query.limit.unwrap_or(25).clamp(1, 100);

    let now_unix = chrono::Utc::now().timestamp();
    let members: Vec<MemberSummaryDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            let mut list: Vec<MemberSummaryDto> = g
                .members
                .iter()
                .filter(|m| !m.user.bot())
                .filter(|m| role_filter.is_none_or(|rf| m.roles.contains(&rf)))
                .filter(|m| match &needle {
                    None => true,
                    Some(q) => {
                        m.display_name().to_lowercase().contains(q)
                            || m.user.name.to_lowercase().contains(q)
                            || m.user.id.get().to_string().contains(q)
                    }
                })
                .map(|m| MemberSummaryDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.to_string(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                    communication_disabled_until: m
                        .communication_disabled_until
                        .filter(|ts| ts.unix_timestamp() > now_unix)
                        .map(|ts| ts.to_rfc3339()),
                    role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
                })
                .collect();
            list.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            });
            list.truncate(limit);
            list
        })
        .unwrap_or_default();

    Ok(Json(MemberSearchResponse { members }))
}

/// Graduating is always refused while the welcome team's part of the bot is switched off or isn't
/// set up, so there is no button for it then.
fn can_graduate(staff: &StaffSession, gcfg: &ResolvedGuildConfig) -> bool {
    staff.capabilities.can_manage_welcome_wagon() && gcfg.welcome_wagon_ready()
}

#[allow(clippy::too_many_arguments)]
fn compute_dossier_permissions_and_roles(
    handle: &crate::state::DiscordHandle,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
    guild_id: GuildId,
    staff: &StaffSession,
    target_uid: u64,
    splatted_role_id: Option<u64>,
) -> (
    Vec<ManageableRoleDto>,
    Vec<PromotionTargetDto>,
    DossierActorPermissionsDto,
) {
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let is_local_bypass = staff_uid == 0;
    let is_admin_session = staff.capabilities.is_admin;
    let bot_id = handle.cache.current_user().id;

    let Some(guild) = handle.cache.guild(guild_id) else {
        return (
            vec![],
            vec![],
            DossierActorPermissionsDto {
                can_graduate: can_graduate(staff, gcfg),
                can_manage_tomato: is_admin_session,
                can_manage_xp: is_admin_session,
                ..Default::default()
            },
        );
    };

    let target_member = guild.members.get(&UserId::new(target_uid));
    let target_is_bot = target_member.is_some_and(|m| m.user.bot());
    let target_is_owner = target_uid == guild.owner_id.get();
    let target_is_self = staff_uid > 0 && staff_uid == target_uid;

    let bot_top = guild
        .members
        .get(&bot_id)
        .and_then(|bm| top_role_rank(&guild, &bm.roles));
    let target_top = target_member.and_then(|m| top_role_rank(&guild, &m.roles));
    let bot_outranks_target = match (bot_top, target_top) {
        (Some(b), Some(t)) => b > t,
        (Some(_), None) => true,
        _ => false,
    };

    let (actor_is_admin, actor_is_owner, actor_perms, actor_outranks_target) = if is_local_bypass {
        (
            is_admin_session,
            is_admin_session,
            Permissions::all(),
            !target_is_owner,
        )
    } else {
        let actor_id = UserId::new(staff_uid);
        let is_bot_owner = state.config.bot_owner_ids.contains(&staff_uid);
        let is_guild_owner = guild.owner_id == actor_id;
        let actor_member = guild.members.get(&actor_id);
        let perms = actor_member
            .map(|m| guild.member_permissions(m))
            .unwrap_or_else(Permissions::empty);
        let outranks = match target_member {
            Some(tm) => {
                check_member_hierarchy_in_guild(&guild, actor_id, tm, &state.config.bot_owner_ids)
                    .is_ok()
            }
            None => true,
        };
        (
            is_bot_owner || is_guild_owner || perms.administrator(),
            is_bot_owner || is_guild_owner,
            perms,
            outranks,
        )
    };

    let target_is_admin =
        target_member.is_some_and(|m| guild.member_permissions(m).administrator());
    let can_act_on_target = !target_is_bot
        && !target_is_owner
        && !target_is_self
        && bot_outranks_target
        && actor_outranks_target;

    let has_perm = |p: Permissions| actor_is_owner || actor_is_admin || actor_perms.contains(p);

    let can_timeout = target_member.is_some()
        && can_act_on_target
        && !target_is_admin
        && has_perm(Permissions::MODERATE_MEMBERS);
    let can_kick =
        target_member.is_some() && can_act_on_target && has_perm(Permissions::KICK_MEMBERS);
    let can_ban = !target_is_bot
        && !target_is_owner
        && !target_is_self
        && target_uid != bot_id.get()
        && (target_member.is_none() || (bot_outranks_target && actor_outranks_target))
        && has_perm(Permissions::BAN_MEMBERS);
    let can_manage_roles =
        target_member.is_some() && can_act_on_target && has_perm(Permissions::MANAGE_ROLES);
    let can_promote_staff = target_member.is_some()
        && can_act_on_target
        && is_admin_session
        && has_perm(Permissions::MANAGE_ROLES);

    let mut manageable_roles: Vec<ManageableRoleDto> = Vec::new();
    let mut promotion_targets: Vec<PromotionTargetDto> = Vec::new();

    if let Some(tm) = target_member {
        let mut sorted_roles: Vec<&serenity::model::guild::Role> = guild
            .roles
            .iter()
            .filter(|r| r.id.get() != guild_id.get())
            .collect();
        sorted_roles.sort_by(|a, b| {
            b.position
                .cmp(&a.position)
                .then_with(|| a.id.get().cmp(&b.id.get()))
        });

        for r in sorted_roles {
            let assigned = tm.roles.contains(&r.id);
            let is_privileged = is_privileged_or_staff_role(r.id.get(), r.permissions, gcfg);
            let staff_tag = role_staff_tag(r.id.get(), splatted_role_id, gcfg);

            let eval = if !can_act_on_target {
                Err(if target_is_bot {
                    "Cannot modify roles on a bot."
                } else if target_is_owner {
                    "Cannot modify roles on the server owner."
                } else if target_is_self {
                    "Cannot modify your own roles here."
                } else if !bot_outranks_target {
                    "The bot's highest role must sit above this member."
                } else {
                    "Your highest role must sit above this member."
                })
            } else {
                evaluate_role_in_guild(
                    &guild,
                    bot_id,
                    staff_uid,
                    is_admin_session,
                    r,
                    splatted_role_id,
                    &state.config,
                    gcfg,
                )
            };

            let (can_toggle, disabled_reason) = match eval {
                Ok(()) => (true, None),
                Err(msg) => (false, Some(msg.to_string())),
            };

            if matches!(staff_tag, Some("moderator") | Some("welcome_wagon")) {
                let promo_allowed = can_promote_staff && can_toggle;
                let promo_reason = if !is_admin_session {
                    Some("Server Admin access is required for staff promotions.".to_string())
                } else {
                    disabled_reason.clone()
                };
                promotion_targets.push(PromotionTargetDto {
                    role_id: r.id.get().to_string(),
                    role_name: r.name.to_string(),
                    color: r.colour.0,
                    staff_tag: staff_tag.unwrap_or("staff").to_string(),
                    has_role: assigned,
                    allowed: promo_allowed,
                    disabled_reason: promo_reason,
                });
            }

            manageable_roles.push(ManageableRoleDto {
                id: r.id.get().to_string(),
                name: r.name.to_string(),
                color: r.colour.0,
                position: r.position,
                assigned,
                can_toggle,
                disabled_reason,
                is_privileged,
                staff_tag: staff_tag.map(str::to_string),
            });
        }
    }

    let actor_permissions = DossierActorPermissionsDto {
        can_timeout,
        can_kick,
        can_ban,
        can_manage_roles,
        can_promote_staff,
        can_graduate: can_graduate(staff, gcfg) && !target_is_bot,
        can_manage_tomato: is_admin_session && !target_is_bot,
        can_manage_xp: is_admin_session && !target_is_bot,
    };

    (manageable_roles, promotion_targets, actor_permissions)
}

pub async fn get_member_dossier(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<MemberDossierResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let uid = uid_nz.get();
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;

    let now_unix = chrono::Utc::now().timestamp();
    let handle = state.discord_handle().await;
    let member: Option<MemberSummaryDto> = if let Some(ref h) = handle {
        h.cache.guild(GuildId::new(gid)).and_then(|g| {
            let m = g.members.get(&UserId::new(uid_nz.get()))?;
            Some(MemberSummaryDto {
                id: uid.to_string(),
                username: m.user.name.to_string(),
                display_name: m.display_name().to_string(),
                avatar_url: m.face(),
                joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
                communication_disabled_until: m
                    .communication_disabled_until
                    .filter(|ts| ts.unix_timestamp() > now_unix)
                    .map(|ts| ts.to_rfc3339()),
                role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
            })
        })
    } else {
        None
    };

    let ban_info: Option<MemberBanInfoDto> = if member.is_none()
        && let Some(ref h) = handle
    {
        h.http
            .get_ban(GuildId::new(gid), UserId::new(uid))
            .await
            .ok()
            .flatten()
            .map(|b| MemberBanInfoDto {
                banned: true,
                reason: b.reason.map(|r| r.to_string()),
            })
    } else {
        None
    };

    let splatted_role_id = gcfg.tomato_splatted_role_id;

    let (manageable_roles, promotion_targets, actor_permissions) = if let Some(ref h) = handle {
        compute_dossier_permissions_and_roles(
            h,
            &state,
            &gcfg,
            GuildId::new(gid),
            &staff,
            uid,
            splatted_role_id,
        )
    } else {
        (
            vec![],
            vec![],
            DossierActorPermissionsDto {
                can_graduate: can_graduate(&staff, &gcfg),
                can_manage_tomato: staff.capabilities.is_admin,
                can_manage_xp: staff.capabilities.is_admin,
                ..Default::default()
            },
        )
    };

    let profile = db::levels::get_user(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user", err))?;
    let rank = db::levels::get_user_rank(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user_rank", err))?;
    let message_count = db::activity::get_message_count(&state.pool, gid, uid)
        .await
        .map_err(|err| internal_db_error("get_message_count", err))?;
    let tomato = build_member_tomato_dossier(&state, gid, uid).await?;

    let warning_rows = db::warnings::list_user_warnings(&state.pool, gid, uid, 50)
        .await
        .map_err(|err| internal_db_error("list_user_warnings", err))?;
    let warnings = enrich_warning_rows(&state, gid, warning_rows).await;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let hide_private_notes =
        should_hide_dossier_notes(&state, handle.as_ref(), gid, &staff, staff_uid, uid);

    let notes = if hide_private_notes {
        vec![]
    } else {
        db::notes::list_notes(&state.pool, gid, uid, 50, 0)
            .await
            .map_err(|err| internal_db_error("list_notes", err))?
    };
    let (log_rows, _) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            target_user_id: Some(uid),
            limit: 30,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| internal_db_error("list_user_mod_logs", err))?;
    let mut recent_mod_logs = enrich_mod_log_rows(&state, gid, log_rows).await;
    redact_private_note_mod_logs(
        &state,
        handle.as_ref(),
        gid,
        &staff,
        staff_uid,
        &mut recent_mod_logs,
    );

    let (xp, level, db_approved, legacy_notes) = match profile {
        Some(p) => (
            p.xp,
            p.level,
            p.is_approved,
            if hide_private_notes {
                None
            } else {
                (!p.notes.trim().is_empty()).then_some(p.notes)
            },
        ),
        None => (0, 1, false, None),
    };
    // Prefer live Discord approval roles when the member is in the guild and roles are configured,
    // so veterans without a DB flag aren't shown a spurious Approve button and reverted members are.
    let is_approved = match (
        &member,
        gcfg.approval_member_role_id,
        gcfg.approval_unapproved_role_id,
    ) {
        (Some(m), Some(mr_id), Some(ur_id)) => {
            let mr_s = mr_id.to_string();
            let ur_s = ur_id.to_string();
            m.role_ids.contains(&mr_s) && !m.role_ids.contains(&ur_s)
        }
        _ => db_approved,
    };
    let is_new_in_town = match (&member, gcfg.welcome_new_in_town_role_id) {
        (Some(m), Some(nit_id)) => m.role_ids.contains(&nit_id.to_string()),
        _ => false,
    };

    let escalation = db::automod::compute_member_escalation_summary(&state.pool, gid, uid)
        .await
        .ok();
    // Staff can inspect the profile through the separately authorized detail
    // route. Keep personal fields out of routine moderation requests, and
    // never disclose whether a hidden profile exists.
    let has_community_profile = !db::privacy::is_restricted_for_guild_fail_closed(
        &state.pool,
        gid,
        uid,
        "profile_data",
    )
    .await
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM member_profiles WHERE guild_id = $1 AND user_id = $2)",
        )
        .bind(gid as i64)
        .bind(uid as i64)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);

    Ok(Json(MemberDossierResponse {
        user_id: uid.to_string(),
        in_guild: member.is_some(),
        member,
        ban_info,
        xp,
        level,
        rank,
        is_approved,
        is_new_in_town,
        message_count,
        tomato,
        manageable_roles,
        promotion_targets,
        actor_permissions,
        warnings,
        notes,
        legacy_notes,
        recent_mod_logs,
        escalation,
        has_community_profile,
    }))
}

pub(super) const REDACTED_PRIVATE_NOTE_REASON: &str =
    "[Private staff note hidden for your role level]";

pub(super) fn is_private_note_log_action(action: &str) -> bool {
    matches!(action, "note" | "note_deleted")
}

/// Determine whether private staff notes on `target_uid` should be hidden from `staff`:
/// non-admin moderators may not view private staff notes written about themselves or
/// equal/higher-ranked staff members. Fails closed (`true`) when the bot is offline (in any
/// configured bot deployment), guild cache misses, or the target member is uncached.
/// Admins and Guild/Bot Owners remain allowed.
pub(super) fn should_hide_dossier_notes(
    state: &AppState,
    handle: Option<&crate::state::DiscordHandle>,
    gid: u64,
    staff: &StaffSession,
    staff_uid: u64,
    target_uid: u64,
) -> bool {
    if staff_uid == 0
        || staff.capabilities.is_admin
        || state.config.bot_owner_ids.contains(&staff_uid)
    {
        return false;
    }
    if staff_uid == target_uid {
        return true;
    }
    let Some(h) = handle else {
        // Fail closed in any real deployment (DISCORD_BOT_TOKEN configured) when the bot is offline.
        // Only headless API-only test harnesses without a bot token skip cache lookup.
        return state.config.discord_bot_token.is_some();
    };
    let Some(guild) = h.cache.guild(GuildId::new(gid)) else {
        return true;
    };
    if guild.owner_id.get() == staff_uid {
        return false;
    }
    if target_uid == guild.owner_id.get() {
        return true;
    }
    let Some(target_member) = guild.members.get(&UserId::new(target_uid)) else {
        return true;
    };
    if target_member.user.bot() {
        return false;
    }
    check_member_hierarchy_in_guild(
        &guild,
        UserId::new(staff_uid),
        target_member,
        &state.config.bot_owner_ids,
    )
    .is_err()
}

pub(super) fn should_hide_private_note_for_opt_target(
    state: &AppState,
    handle: Option<&crate::state::DiscordHandle>,
    gid: u64,
    staff: &StaffSession,
    staff_uid: u64,
    target_uid: Option<u64>,
) -> bool {
    match target_uid {
        Some(tid) => should_hide_dossier_notes(state, handle, gid, staff, staff_uid, tid),
        None => {
            if staff_uid == 0
                || staff.capabilities.is_admin
                || state.config.bot_owner_ids.contains(&staff_uid)
            {
                return false;
            }
            let is_guild_owner = handle.is_some_and(|h| {
                h.cache
                    .guild(GuildId::new(gid))
                    .is_some_and(|g| g.owner_id.get() == staff_uid)
            });
            !is_guild_owner
        }
    }
}

pub(super) fn redact_private_note_mod_logs(
    state: &AppState,
    handle: Option<&crate::state::DiscordHandle>,
    gid: u64,
    staff: &StaffSession,
    staff_uid: u64,
    logs: &mut [ModerationLogDto],
) {
    for entry in logs.iter_mut() {
        if !is_private_note_log_action(&entry.action) {
            continue;
        }
        let target_uid = entry
            .target_user_id
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&id| id > 0);
        if should_hide_private_note_for_opt_target(state, handle, gid, staff, staff_uid, target_uid)
        {
            entry.reason = REDACTED_PRIVATE_NOTE_REASON.to_string();
        }
    }
}

/// Block self-note and equal/higher-hierarchy staff note mutations (except guild/bot owners).
async fn verify_note_mutation_authority(
    state: &AppState,
    gid: u64,
    staff: &StaffSession,
    staff_uid: u64,
    target_uid: u64,
    action_verb: &str,
) -> Result<(), ApiError> {
    if staff_uid == 0 || state.config.bot_owner_ids.contains(&staff_uid) {
        return Ok(());
    }
    let handle = state.discord_handle().await;
    if let Some(ref h) = handle
        && let Some(guild) = h.cache.guild(GuildId::new(gid))
        && guild.owner_id.get() == staff_uid
    {
        return Ok(());
    }
    if staff_uid == target_uid {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "self_note_forbidden",
            format!("You cannot {action_verb} staff notes on your own account."),
        ));
    }
    let Some(handle) = handle else {
        if state.config.discord_bot_token.is_some() && !staff.capabilities.is_admin {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Discord bot is temporarily disconnected; staff role hierarchy cannot be verified right now.",
            ));
        }
        return Ok(());
    };
    let guild_id = GuildId::new(gid);
    let target_member = match guild_id.member(&handle.http, UserId::new(target_uid)).await {
        Ok(m) => Some(m),
        Err(serenity::Error::Http(ref e))
            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            None
        }
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not verify target member role hierarchy with Discord; please try again.",
            ));
        }
    };
    if let Some(tm) = target_member {
        let check = handle.cache.guild(guild_id).map(|guild| {
            check_member_hierarchy_in_guild(
                &guild,
                UserId::new(staff_uid),
                &tm,
                &state.config.bot_owner_ids,
            )
        });
        match check {
            Some(Ok(())) => {}
            Some(Err(msg)) => return Err(ApiError::new(StatusCode::FORBIDDEN, msg)),
            None => {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Server role hierarchy cache is temporarily unavailable.",
                ));
            }
        }
    }
    Ok(())
}

pub async fn add_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<CreateNoteRequest>,
) -> Result<(StatusCode, Json<MemberNoteRow>), ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = staff.guild_id_u64 else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No Discord server is selected for this request.",
        ));
    };

    let trimmed = payload.content.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Note content cannot be blank.",
        ));
    }
    let safe_text = truncate_chars(trimmed, 450);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    verify_note_mutation_authority(&state, gid, &staff, staff_uid, uid_nz.get(), "add").await?;

    let row = db::notes::add_note(
        &state.pool,
        gid,
        uid_nz.get(),
        staff_uid,
        &staff.display_name,
        &safe_text,
    )
    .await
    .map_err(|err| internal_db_error("add_note", err))?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &format!("Staff note #{} added", row.id),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.note_added",
            format!("Added staff note #{}", row.id),
        )
        .target_member(uid_nz.get(), format!("User {}", uid_nz.get()))
        .details(serde_json::json!({ "note_id": row.id })),
    )
    .await;

    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn delete_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath((user_id_str, note_id)): AxumPath<(String, i64)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = staff.guild_id_u64 else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No Discord server is selected for this request.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    verify_note_mutation_authority(&state, gid, &staff, staff_uid, uid_nz.get(), "delete").await?;

    let deleted = db::notes::delete_note_for_user(&state.pool, gid, uid_nz.get(), note_id)
        .await
        .map_err(|err| internal_db_error("delete_note_for_user", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Member note not found."))?;
    let preserved = crate::serde_snowflake::truncate_chars(&deleted.content, 300);
    let author_label = crate::serde_snowflake::from_db_id(deleted.author_id)
        .map(|id| format!("<@{}>", id.get()))
        .unwrap_or_else(|| deleted.author_name.clone());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note_deleted",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &format!("Staff note #{note_id} deleted"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.note_deleted",
            format!("Deleted staff note #{note_id}"),
        )
        .target_member(uid_nz.get(), format!("User {}", uid_nz.get()))
        .details(serde_json::json!({ "note_id": note_id })),
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        let actor_str = if staff_uid > 0 {
            format!("<@{staff_uid}>")
        } else {
            staff.display_name.clone()
        };
        let log_card = crate::bot::moderation::ModLogCard::new(
            format!("🗑️ Staff Note #{note_id} Deleted (Dashboard)"),
            poise::serenity_prelude::Color::DARK_GREY,
        )
        .field("Deleted By", actor_str)
        .field("Member", format!("<@{}>", uid_nz.get()))
        .field("Original Author", author_label)
        .block("Original Note", &preserved);
        crate::bot::moderation::send_mod_log_v2(
            &handle.http,
            &state,
            poise::serenity_prelude::GuildId::new(gid),
            log_card,
        )
        .await;
    }

    Ok(Json(serde_json::json!({ "deleted": true, "id": note_id })))
}
