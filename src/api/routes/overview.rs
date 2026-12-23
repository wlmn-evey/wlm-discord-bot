use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serenity::model::channel::{ChannelType, GuildChannel, PermissionOverwriteType};
use serenity::model::guild::Role;
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::OnlineStatus;

use super::entities::{WarningDto, enrich_warning_rows};
use super::internal_db_error;
use crate::api::auth::{ApiError, StaffAuth};
use crate::bot::approval::WaitingRule;
use crate::bot::moderation::role_guard::role_staff_tag;
use crate::bot::tomato_game::validate_cosmetic_splatted_role_attrs;
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct ScheduledJobStatusDto {
    pub name: String,
    pub label: String,
    pub last_run_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub bot_logged_in: bool,
    pub bot_error: Option<String>,
    pub uptime_seconds: i64,
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub total_members: u64,
    pub cached_members: usize,
    pub online_members: usize,
    pub new_in_town_count: usize,
    pub ready_for_graduation_count: usize,
    pub waiting_room_count: usize,
    pub active_locks_count: i64,
    pub open_flags_count: i64,
    pub pending_suggestions_count: i64,
    pub active_ask_mod_count: i64,
    pub sam_channels_count: usize,
    pub avg_sam_health_score: Option<f64>,
    pub scheduled_jobs: Vec<ScheduledJobStatusDto>,
    pub recent_flags: Vec<WarningDto>,
    /// Failed optional reads. Keep legacy numeric fields for older dashboards,
    /// but never present their fallbacks as verified counts in the staff UI.
    pub unavailable_sections: Vec<&'static str>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BotPermissionsMeta {
    pub manage_roles: bool,
    pub manage_channels: bool,
    pub manage_nicknames: bool,
    pub create_private_threads: bool,
    pub create_public_threads: bool,
    pub manage_threads: bool,
    pub send_messages_in_threads: bool,
    pub moderate_members: bool,
    pub view_audit_log: bool,
    pub embed_links: bool,
    pub attach_files: bool,
    pub add_reactions: bool,
    pub manage_messages: bool,
    pub manage_webhooks: bool,
}

impl BotPermissionsMeta {
    pub fn from_permissions(perms: Permissions) -> Self {
        let is_admin = perms.administrator();
        let has = |p: Permissions| is_admin || perms.contains(p);
        Self {
            manage_roles: has(Permissions::MANAGE_ROLES),
            manage_channels: has(Permissions::MANAGE_CHANNELS),
            manage_nicknames: has(Permissions::MANAGE_NICKNAMES),
            create_private_threads: has(Permissions::CREATE_PRIVATE_THREADS),
            create_public_threads: has(Permissions::CREATE_PUBLIC_THREADS),
            manage_threads: has(Permissions::MANAGE_THREADS),
            send_messages_in_threads: has(Permissions::SEND_MESSAGES_IN_THREADS),
            moderate_members: has(Permissions::MODERATE_MEMBERS),
            view_audit_log: has(Permissions::VIEW_AUDIT_LOG),
            embed_links: has(Permissions::EMBED_LINKS),
            attach_files: has(Permissions::ATTACH_FILES),
            add_reactions: has(Permissions::ADD_REACTIONS),
            manage_messages: has(Permissions::MANAGE_MESSAGES),
            manage_webhooks: has(Permissions::MANAGE_WEBHOOKS),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GuildMetadataQuery {
    #[serde(default)]
    pub fresh: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildChannelMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub position: i64,
    pub topic: Option<String>,
    pub is_private: bool,
    pub bot_can_view: bool,
    pub bot_can_send: bool,
    pub bot_can_manage: bool,
    pub bot_can_embed_links: bool,
    pub bot_can_create_private_threads: bool,
    pub bot_can_manage_threads: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildRoleMeta {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub managed: bool,
    pub bot_can_manage: bool,
    pub member_count: u64,
    pub hoist: bool,
    pub mentionable: bool,
    pub is_staff: bool,
    pub staff_tag: Option<String>,
    pub cosmetic_eligible: bool,
    pub cosmetic_ineligible_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GuildMetadataResponse {
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub bot_connected: bool,
    pub bot_nickname: Option<String>,
    pub bot_display_name: String,
    pub bot_global_name: String,
    pub bot_avatar_url: Option<String>,
    pub bot_can_change_nickname: bool,
    pub bot_top_role_position: i64,
    pub bot_top_role_id: Option<String>,
    pub bot_ceiling_compressed: bool,
    pub bot_permissions: BotPermissionsMeta,
    pub has_community: bool,
    pub has_news_feature: bool,
    pub member_count: u64,
    pub cached_members: usize,
    pub total_members: u64,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub staged_actions: Vec<db::rehearsal::StagedActionDto>,
    pub channels: Vec<GuildChannelMeta>,
    pub roles: Vec<GuildRoleMeta>,
}

/// Compute effective guild-level permissions for a member given guild roles and member role IDs.
pub(crate) fn compute_guild_permissions_for_roles(
    guild_id: u64,
    owner_id: UserId,
    member_id: UserId,
    member_roles: &[RoleId],
    roles: &HashMap<RoleId, Role>,
) -> Permissions {
    if member_id == owner_id {
        return Permissions::all();
    }
    let mut perms = roles
        .get(&RoleId::new(guild_id))
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);
    for rid in member_roles {
        if let Some(role) = roles.get(rid) {
            perms |= role.permissions;
        }
    }
    if perms.administrator() {
        return Permissions::all();
    }
    perms
}

/// Compute effective channel permissions for a member (supporting both cached and REST-fetched
/// `GuildChannel` values identically to Discord's permission overwrite precedence).
pub(crate) fn compute_channel_permissions_for_member(
    guild_id: u64,
    owner_id: UserId,
    member_id: UserId,
    member_roles: &[RoleId],
    roles: &HashMap<RoleId, Role>,
    channel: &GuildChannel,
) -> Permissions {
    let base =
        compute_guild_permissions_for_roles(guild_id, owner_id, member_id, member_roles, roles);
    if base.administrator() {
        return Permissions::all();
    }

    let mut perms = base;
    let everyone_rid = RoleId::new(guild_id);

    // 1. @everyone overwrite
    if let Some(ow) = channel
        .permission_overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_rid))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }

    // 2. Role overwrites (combined OR across all member roles)
    let mut role_allow = Permissions::empty();
    let mut role_deny = Permissions::empty();
    for ow in &channel.permission_overwrites {
        if let PermissionOverwriteType::Role(rid) = ow.kind
            && rid != everyone_rid
            && member_roles.contains(&rid)
        {
            role_allow |= ow.allow;
            role_deny |= ow.deny;
        }
    }
    perms.remove(role_deny);
    perms.insert(role_allow);

    // 3. Member-specific overwrite
    if let Some(ow) = channel
        .permission_overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Member(member_id))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }

    perms
}

pub(crate) fn channel_kind_str(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Text => "text",
        ChannelType::News => "news",
        ChannelType::Voice => "voice",
        ChannelType::Stage => "stage",
        ChannelType::Category => "category",
        ChannelType::Forum => "forum",
        _ => "other",
    }
}

pub(crate) fn is_channel_private_to_everyone(
    guild_id: u64,
    channel: &GuildChannel,
    channels_by_id: &HashMap<ChannelId, GuildChannel>,
) -> bool {
    let everyone_rid = RoleId::new(guild_id);
    if let Some(ow) = channel
        .permission_overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_rid))
    {
        if ow.deny.contains(Permissions::VIEW_CHANNEL) {
            return true;
        }
        if ow.allow.contains(Permissions::VIEW_CHANNEL) {
            return false;
        }
    }
    if let Some(pid) = channel.parent_id
        && let Some(parent) = channels_by_id.get(&pid)
        && let Some(ow) = parent
            .permission_overwrites
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_rid))
        && ow.deny.contains(Permissions::VIEW_CHANNEL)
    {
        return true;
    }
    false
}

pub(crate) fn is_role_staff(role: &Role, gcfg: &ResolvedGuildConfig) -> bool {
    let rid = role.id.get();
    gcfg.flag_moderator_role_ids.contains(&rid)
        || role.permissions.intersects(
            Permissions::ADMINISTRATOR
                | Permissions::MANAGE_GUILD
                | Permissions::MODERATE_MEMBERS
                | Permissions::BAN_MEMBERS
                | Permissions::KICK_MEMBERS
                | Permissions::MANAGE_MESSAGES,
        )
}

pub(crate) type RoleHierarchyRank = (i16, Reverse<u64>);

pub(crate) fn compute_bot_top_role(
    guild_id: u64,
    bot_roles: &[RoleId],
    roles: &HashMap<RoleId, Role>,
) -> (Option<RoleHierarchyRank>, i64, Option<String>) {
    let mut best: Option<(i16, Reverse<u64>, u64)> = None;
    for rid in bot_roles {
        if rid.get() == guild_id {
            continue;
        }
        if let Some(role) = roles.get(rid) {
            let candidate = (role.position, Reverse(role.id.get()), role.id.get());
            if best.is_none_or(|b| (candidate.0, candidate.1) > (b.0, b.1)) {
                best = Some(candidate);
            }
        }
    }
    match best {
        Some((pos, rev, id)) => (Some((pos, rev)), i64::from(pos), Some(id.to_string())),
        None => (None, 0, None),
    }
}

pub(crate) fn compute_bot_ceiling_compressed(
    guild_id: u64,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    roles: &HashMap<RoleId, Role>,
) -> bool {
    let non_everyone_count = roles.values().filter(|r| r.id.get() != guild_id).count();
    let Some((bot_pos, bot_rev)) = bot_top_rank else {
        return non_everyone_count > 0;
    };
    if bot_pos <= 1 {
        return non_everyone_count > 1;
    }
    let manageable_count = roles
        .values()
        .filter(|r| {
            r.id.get() != guild_id && (r.position, Reverse(r.id.get())) < (bot_pos, bot_rev)
        })
        .count();
    let available_slots = usize::try_from((bot_pos - 1).max(0)).unwrap_or(0);
    manageable_count > 0 && available_slots < manageable_count
}

pub(crate) fn build_channel_meta(
    guild_id: u64,
    owner_id: UserId,
    bot_uid: UserId,
    bot_roles: Option<&[RoleId]>,
    roles: &HashMap<RoleId, Role>,
    channel: &GuildChannel,
    channels_by_id: &HashMap<ChannelId, GuildChannel>,
) -> GuildChannelMeta {
    let parent_name = channel
        .parent_id
        .and_then(|pid| channels_by_id.get(&pid).map(|p| p.base.name.to_string()));
    let perms = bot_roles
        .map(|br| {
            compute_channel_permissions_for_member(guild_id, owner_id, bot_uid, br, roles, channel)
        })
        .unwrap_or_else(Permissions::empty);
    let can_view = perms.contains(Permissions::VIEW_CHANNEL);
    let can_send = can_view && perms.contains(Permissions::SEND_MESSAGES);
    let can_manage = can_view && perms.contains(Permissions::MANAGE_CHANNELS);
    let can_embed = can_send && perms.contains(Permissions::EMBED_LINKS);
    let can_create_private_threads = can_view
        && perms
            .contains(Permissions::CREATE_PRIVATE_THREADS | Permissions::SEND_MESSAGES_IN_THREADS);
    let can_manage_threads = can_view && perms.contains(Permissions::MANAGE_THREADS);
    let topic = channel
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    GuildChannelMeta {
        id: channel.id.get().to_string(),
        name: channel.base.name.to_string(),
        kind: channel_kind_str(channel.base.kind).to_string(),
        parent_id: channel.parent_id.map(|p| p.get().to_string()),
        parent_name,
        position: i64::from(channel.position),
        topic,
        is_private: is_channel_private_to_everyone(guild_id, channel, channels_by_id),
        bot_can_view: can_view,
        bot_can_send: can_send,
        bot_can_manage: can_manage,
        bot_can_embed_links: can_embed,
        bot_can_create_private_threads: can_create_private_threads,
        bot_can_manage_threads: can_manage_threads,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_role_meta(
    guild_id: u64,
    role: &Role,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    bot_can_manage_roles: bool,
    member_count: u64,
    gcfg: &ResolvedGuildConfig,
) -> GuildRoleMeta {
    let role_rank = (role.position, Reverse(role.id.get()));
    let bot_can_manage = !role.managed()
        && role.id.get() != guild_id
        && bot_can_manage_roles
        && bot_top_rank.is_some_and(|top| role_rank < top);
    let eligibility = validate_cosmetic_splatted_role_attrs(
        guild_id,
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        bot_top_rank,
        gcfg,
    );

    let staff_tag =
        role_staff_tag(role.id.get(), gcfg.tomato_splatted_role_id, gcfg).map(str::to_string);

    GuildRoleMeta {
        id: role.id.get().to_string(),
        name: role.name.to_string(),
        color: role.colour.0,
        position: role.position,
        managed: role.managed(),
        bot_can_manage,
        member_count,
        hoist: role.hoist(),
        mentionable: role.mentionable(),
        is_staff: is_role_staff(role, gcfg),
        staff_tag,
        cosmetic_eligible: eligibility.is_ok(),
        cosmetic_ineligible_reason: eligibility.err().map(str::to_string),
    }
}

/// Sanitize internal Discord/Serenity runtime error text for non-admin staff tiers (`SEC-07`).
/// Admins and Bot Owners retain the diagnostic detail; non-admin staff (Moderators and Welcome
/// Wagon volunteers) receive only an opaque status enum code so internal error details never leak.
pub fn sanitize_bot_error_for_staff(
    raw_error: Option<&str>,
    is_admin_or_owner: bool,
) -> Option<String> {
    let raw = raw_error.map(str::trim).filter(|s| !s.is_empty())?;
    if is_admin_or_owner {
        return Some(raw.to_string());
    }
    let lower = raw.to_ascii_lowercase();
    let opaque_status = if lower.contains("not configured") {
        "bot_unconfigured"
    } else if lower.contains("initialization failed") || lower.contains("token") {
        "bot_init_failed"
    } else {
        "bot_disconnected"
    };
    Some(opaque_status.to_string())
}

fn overview_section<T: Default, E>(
    result: Result<T, E>,
    section: &'static str,
    unavailable: &mut Vec<&'static str>,
) -> T {
    result.unwrap_or_else(|_| {
        tracing::warn!(section, "Could not load staff overview section");
        unavailable.push(section);
        T::default()
    })
}

pub async fn get_overview(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let (bot_logged_in, raw_bot_error, uptime_seconds) = {
        let rt = state.runtime.read().await;
        (
            rt.logged_in,
            rt.last_error.clone(),
            Utc::now()
                .signed_duration_since(rt.started_at)
                .num_seconds()
                .max(0),
        )
    };
    let is_admin_or_owner = staff.is_bot_owner || staff.capabilities.is_admin;
    let bot_error = sanitize_bot_error_for_staff(raw_bot_error.as_deref(), is_admin_or_owner);
    let guild_id_raw = staff.guild_id_u64;
    let mut unavailable_sections = Vec::new();
    // The settings decide who counts as waiting or as new. If they can't be read, nobody can be
    // counted, but everything else on the page is still useful.
    let waiting_rule = match guild_id_raw {
        Some(gid) => overview_section(
            WaitingRule::load(&state, GuildId::new(gid)).await.map(Some),
            "onboarding",
            &mut unavailable_sections,
        ),
        None => None,
    };
    let gcfg = match (&waiting_rule, guild_id_raw) {
        (Some(rule), _) => Some(Arc::clone(rule.settings())),
        (None, Some(gid)) => Some(state.guild_config(gid).await),
        (None, None) => None,
    };

    let (
        guild_name,
        total_members,
        cached_members,
        online_members,
        new_member_ids,
        waiting_room_count,
    ) = if let (Some(gid), Some(cfg), Some(handle)) =
        (guild_id_raw, gcfg.as_deref(), state.discord_handle().await)
    {
        let new_role = waiting_rule
            .as_ref()
            .and_then(|rule| rule.settings().newcomer_role_id())
            .map(RoleId::new);
        handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| {
                let online = g
                    .presences
                    .iter()
                    .filter(|p| {
                        matches!(
                            p.status,
                            OnlineStatus::Online | OnlineStatus::Idle | OnlineStatus::DoNotDisturb
                        )
                    })
                    .count();
                let new_ids: Vec<u64> = new_role
                    .map(|rid| {
                        g.members
                            .iter()
                            .filter(|m| !m.user.bot() && m.roles.contains(&rid))
                            .map(|m| m.user.id.get())
                            .collect()
                    })
                    .unwrap_or_default();
                let waiting = waiting_rule.as_ref().map_or(0, |rule| {
                    let members = g.members.iter();
                    members.filter(|m| rule.check(&g, m).is_ok()).count()
                });
                (
                    Some(g.name.to_string()),
                    u64::from(g.member_count.get()),
                    g.members.len(),
                    online,
                    new_ids,
                    waiting,
                )
            })
            .unwrap_or((cfg.guild_name.clone(), 0, 0, 0, vec![], 0))
    } else {
        (
            gcfg.as_deref().and_then(|c| c.guild_name.clone()),
            0,
            0,
            0,
            vec![],
            0,
        )
    };

    let new_in_town_count = new_member_ids.len();
    let ready_for_graduation_count = if let (Some(gid), Some(cfg)) = (guild_id_raw, gcfg.as_deref())
        && !new_member_ids.is_empty()
    {
        // Someone whose graduation is already on its way isn't waiting for anyone.
        let new_ids_i64: Vec<i64> = new_member_ids.iter().map(|&id| id as i64).collect();
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)
             FROM UNNEST($2::bigint[]) AS newcomer (user_id)
             LEFT JOIN activity a ON a.guild_id = $1 AND a.user_id = newcomer.user_id
             WHERE COALESCE(a.message_count, 0) >= $3
               AND NOT EXISTS (
                   SELECT 1 FROM graduation_queue q
                   WHERE q.guild_id = $1 AND q.user_id = newcomer.user_id
               )",
        )
        .bind(gid as i64)
        .bind(&new_ids_i64)
        .bind(cfg.welcome_graduation_threshold)
        .fetch_one(&state.pool)
        .await;
        overview_section(
            count.map(|value| usize::try_from(value).unwrap_or(0)),
            "graduations",
            &mut unavailable_sections,
        )
    } else {
        0
    };

    let (
        open_flags_count,
        active_locks_count,
        pending_suggestions_count,
        active_ask_mod_count,
        recent_rows,
        sam_reports,
    ) = if let Some(gid) = guild_id_raw {
        let can_mod = staff.capabilities.can_moderate();
        let (open, locks, pending_sugs, active_modq, recent) = if can_mod {
            let open = db::warnings::count_active_flags(&state.pool, gid)
                .await
                .map_err(|err| internal_db_error("count_active_flags", err))?;
            let locks = overview_section(
                db::channel_locks::count_locked_channels(&state.pool, gid).await,
                "locks",
                &mut unavailable_sections,
            );
            let pending_sugs = overview_section(
                db::suggestions::count_by_status(&state.pool, gid)
                    .await
                    .map(|c| c.pending),
                "suggestions",
                &mut unavailable_sections,
            );
            let active_modq = overview_section(
                db::ask_mod::count_inquiries(&state.pool, gid)
                    .await
                    .map(|c| c.active),
                "ask_mod",
                &mut unavailable_sections,
            );
            let recent = db::warnings::list_recent_warnings(&state.pool, gid, 10)
                .await
                .map_err(|err| internal_db_error("list_recent_warnings", err))?;
            (open, locks, pending_sugs, active_modq, recent)
        } else {
            // Gate moderation queue counts strictly on `can_moderate()` (`SEC-07`).
            (0, 0, 0, 0, vec![])
        };
        let reports = db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports", err))?;
        (open, locks, pending_sugs, active_modq, recent, reports)
    } else {
        (0, 0, 0, 0, vec![], vec![])
    };

    let job_rows = if let Some(gid) = guild_id_raw {
        db::jobs::list_guild_runs(&state.pool, gid).await
    } else {
        db::jobs::list_all_runs(&state.pool).await
    };
    let job_map: std::collections::HashMap<String, String> =
        overview_section(job_rows, "jobs", &mut unavailable_sections)
            .into_iter()
            .map(|r| (r.job_name, r.last_run_at))
            .collect();
    let known_jobs = [
        ("enforce_pronouns", "Hourly Pronoun Check"),
        ("suggest_graduates", "Daily Graduation Suggestions"),
        ("onboarding_checkin_dms", "Onboarding Check-In DMs (5m)"),
        ("falling_off_detection", "Daily Falling-Off Newcomer Sweep"),
        ("daily_sam_appraisal", "Daily Channel Health Check"),
        ("privacy_retention_cleanup", "Daily Privacy Retention Sweep"),
        ("goose_rampage", "Goose Rampage Tick (1m)"),
        ("goose_arsenal_cleanup", "Goose Ammo Cleanup (30m)"),
        ("donation_reconciliation", "Hourly Givebutter Sync"),
        ("scheduled_messages", "Scheduled Announcements (1m)"),
        ("birthday_announcements", "Daily Birthday Announcements"),
        (
            crate::bot::flag_abuse::JOB_FLAG_RESTRICTION_EXPIRY,
            "Flag Restriction Auto-Restore (1m)",
        ),
    ];
    let scheduled_jobs: Vec<ScheduledJobStatusDto> = known_jobs
        .into_iter()
        .map(|(name, label)| ScheduledJobStatusDto {
            name: name.to_string(),
            label: label.to_string(),
            last_run_at: job_map.get(name).cloned(),
        })
        .collect();

    let recent_flags = if let Some(gid) = guild_id_raw {
        enrich_warning_rows(&state, gid, recent_rows).await
    } else {
        vec![]
    };
    let sam_channels_count = sam_reports.len();
    let avg_sam_health_score = if sam_reports.is_empty() {
        None
    } else {
        let sum: i64 = sam_reports.iter().map(|r| r.health_score).sum();
        Some((sum as f64 / sam_reports.len() as f64 * 10.0).round() / 10.0)
    };

    Ok(Json(OverviewResponse {
        bot_logged_in,
        bot_error,
        uptime_seconds,
        guild_id: guild_id_raw.map(|id| id.to_string()),
        guild_name,
        network_name: gcfg.as_deref().and_then(|c| c.network_name.clone()),
        share_tomato_economy: gcfg.as_deref().is_some_and(|c| c.share_tomato_economy),
        share_privacy_preferences: gcfg.as_deref().is_some_and(|c| c.share_privacy_preferences),
        share_givebutter_supporters: gcfg
            .as_deref()
            .is_some_and(|c| c.share_givebutter_supporters),
        total_members,
        cached_members,
        online_members,
        new_in_town_count,
        ready_for_graduation_count,
        waiting_room_count,
        active_locks_count,
        open_flags_count,
        pending_suggestions_count,
        active_ask_mod_count,
        sam_channels_count,
        avg_sam_health_score,
        scheduled_jobs,
        recent_flags,
        unavailable_sections,
    }))
}

#[allow(clippy::too_many_arguments)]
fn empty_guild_metadata(
    guild_id: Option<String>,
    bot_nickname: Option<String>,
    bot_display_name: String,
    bot_global_name: String,
    bot_avatar_url: Option<String>,
    rehearsal_mode: bool,
    rehearsal_started_at: Option<String>,
    staged_actions: Vec<db::rehearsal::StagedActionDto>,
) -> GuildMetadataResponse {
    GuildMetadataResponse {
        guild_id,
        guild_name: None,
        bot_connected: false,
        bot_nickname,
        bot_display_name,
        bot_global_name,
        bot_avatar_url,
        bot_can_change_nickname: false,
        bot_top_role_position: 0,
        bot_top_role_id: None,
        bot_ceiling_compressed: false,
        bot_permissions: BotPermissionsMeta::default(),
        has_community: false,
        has_news_feature: false,
        member_count: 0,
        cached_members: 0,
        total_members: 0,
        rehearsal_mode,
        rehearsal_started_at,
        staged_actions,
        channels: vec![],
        roles: vec![],
    }
}

pub async fn get_guild_metadata(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<GuildMetadataQuery>,
) -> Json<GuildMetadataResponse> {
    let Some(gid) = staff.guild_id_u64 else {
        return Json(empty_guild_metadata(
            None,
            None,
            crate::config::DEFAULT_BOT_NAME.to_string(),
            crate::config::DEFAULT_BOT_NAME.to_string(),
            None,
            false,
            None,
            vec![],
        ));
    };

    let bot_identity = state.resolve_bot_guild_identity(gid).await;
    let gcfg = state.guild_config(gid).await;
    let staged_actions: Vec<db::rehearsal::StagedActionDto> =
        db::rehearsal::list_staged_actions(&state.pool, gid, Some("staged"))
            .await
            .unwrap_or_default()
            .into_iter()
            .map(db::rehearsal::StagedActionDto::from)
            .collect();

    let Some(handle) = state.discord_handle().await else {
        return Json(empty_guild_metadata(
            Some(gid.to_string()),
            bot_identity.bot_nickname,
            bot_identity.bot_display_name,
            bot_identity.bot_global_name,
            bot_identity.bot_avatar_url,
            gcfg.rehearsal_mode,
            gcfg.rehearsal_started_at.clone(),
            staged_actions,
        ));
    };

    let bot_uid = handle.cache.current_user().id;
    let guild_id = GuildId::new(gid);

    // Snapshot cached guild state first (and drop the cache guard before any optional REST fetch).
    struct CachedGuildSnapshot {
        guild_name: String,
        owner_id: UserId,
        total_members: u64,
        cached_members: usize,
        has_community: bool,
        has_news_feature: bool,
        bot_roles: Option<Vec<RoleId>>,
        channels: HashMap<ChannelId, GuildChannel>,
        roles: HashMap<RoleId, Role>,
        role_member_counts: HashMap<u64, u64>,
    }

    let cached = handle.cache.guild(guild_id).map(|g| {
        let mut role_member_counts: HashMap<u64, u64> = HashMap::new();
        for m in g.members.iter() {
            for rid in &m.roles {
                *role_member_counts.entry(rid.get()).or_insert(0) += 1;
            }
        }
        let channels: HashMap<ChannelId, GuildChannel> = g
            .viewable_channels
            .iter()
            .map(|c| (c.id, c.clone()))
            .collect();
        let roles: HashMap<RoleId, Role> = g.roles.iter().map(|r| (r.id, r.clone())).collect();
        let has_community = g.features.iter().any(|f| f.as_str() == "COMMUNITY");
        let has_news_feature = g.features.iter().any(|f| f.as_str() == "NEWS");
        CachedGuildSnapshot {
            guild_name: g.name.to_string(),
            owner_id: g.owner_id,
            total_members: u64::from(g.member_count.get()),
            cached_members: g.members.len(),
            has_community,
            has_news_feature,
            bot_roles: g.members.get(&bot_uid).map(|bm| bm.roles.to_vec()),
            channels,
            roles,
            role_member_counts,
        }
    });

    let Some(mut snap) = cached else {
        return Json(empty_guild_metadata(
            Some(gid.to_string()),
            bot_identity.bot_nickname,
            bot_identity.bot_display_name,
            bot_identity.bot_global_name,
            bot_identity.bot_avatar_url,
            gcfg.rehearsal_mode,
            gcfg.rehearsal_started_at.clone(),
            staged_actions,
        ));
    };

    if query.fresh {
        if let Ok(live_channels) = guild_id.channels(&handle.http).await {
            snap.channels = live_channels.into_iter().map(|ch| (ch.id, ch)).collect();
        }
        if let Ok(live_roles) = guild_id.roles(&handle.http).await {
            snap.roles = live_roles.into_iter().map(|r| (r.id, r)).collect();
        }
        if let Ok(live_bot_member) = guild_id.member(&handle.http, bot_uid).await {
            snap.bot_roles = Some(live_bot_member.roles.to_vec());
        }
    }

    let bot_roles_slice = snap.bot_roles.as_deref();
    let bot_guild_perms = bot_roles_slice
        .map(|br| compute_guild_permissions_for_roles(gid, snap.owner_id, bot_uid, br, &snap.roles))
        .unwrap_or_else(Permissions::empty);
    let bot_permissions = BotPermissionsMeta::from_permissions(bot_guild_perms);
    let (bot_top_rank, bot_top_role_position, bot_top_role_id) = bot_roles_slice
        .map(|br| compute_bot_top_role(gid, br, &snap.roles))
        .unwrap_or((None, 0, None));
    let bot_ceiling_compressed = compute_bot_ceiling_compressed(gid, bot_top_rank, &snap.roles);

    let mut channels: Vec<GuildChannelMeta> = snap
        .channels
        .values()
        .map(|c| {
            build_channel_meta(
                gid,
                snap.owner_id,
                bot_uid,
                bot_roles_slice,
                &snap.roles,
                c,
                &snap.channels,
            )
        })
        .collect();
    channels.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.position.cmp(&b.position))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let mut roles: Vec<GuildRoleMeta> = snap
        .roles
        .values()
        .filter(|r| r.id.get() != gid)
        .map(|r| {
            let member_count = snap
                .role_member_counts
                .get(&r.id.get())
                .copied()
                .unwrap_or(0);
            build_role_meta(
                gid,
                r,
                bot_top_rank,
                bot_permissions.manage_roles,
                member_count,
                &gcfg,
            )
        })
        .collect();
    roles.sort_by_key(|a| Reverse(a.position));

    Json(GuildMetadataResponse {
        guild_id: Some(gid.to_string()),
        guild_name: Some(snap.guild_name),
        bot_connected: true,
        bot_nickname: bot_identity.bot_nickname,
        bot_display_name: bot_identity.bot_display_name,
        bot_global_name: bot_identity.bot_global_name,
        bot_avatar_url: bot_identity.bot_avatar_url,
        bot_can_change_nickname: bot_identity.bot_can_change_nickname,
        bot_top_role_position,
        bot_top_role_id,
        bot_ceiling_compressed,
        bot_permissions,
        has_community: snap.has_community,
        has_news_feature: snap.has_news_feature,
        member_count: snap.total_members,
        cached_members: snap.cached_members,
        total_members: snap.total_members,
        rehearsal_mode: gcfg.rehearsal_mode,
        rehearsal_started_at: gcfg.rehearsal_started_at.clone(),
        staged_actions,
        channels,
        roles,
    })
}

#[cfg(test)]
mod overview_tests {
    use super::overview_section;

    #[test]
    fn empty_queue_and_unavailable_queue_are_distinguishable() {
        let mut unavailable = Vec::new();
        assert_eq!(
            overview_section(Ok::<_, ()>(0), "locks", &mut unavailable),
            0
        );
        assert!(unavailable.is_empty());
        assert_eq!(
            overview_section(Err::<i64, _>("DB error"), "ask_mod", &mut unavailable),
            0
        );
        assert!(overview_section(Err::<Vec<String>, _>(()), "jobs", &mut unavailable).is_empty());
        assert_eq!(unavailable, ["ask_mod", "jobs"]);
    }
}
