use axum::Json;
use axum::extract::State;
use chrono::Utc;
use serde::Serialize;
use serenity::model::channel::ChannelType;
use serenity::model::id::{GuildId, RoleId};
use serenity::model::permissions::Permissions;
use serenity::model::user::OnlineStatus;

use super::entities::{WarningDto, enrich_warning_rows};
use super::{internal_db_error, resolve_graduation_threshold};
use crate::api::auth::{ApiError, StaffAuth};
use crate::bot::tomato_game::validate_cosmetic_splatted_role;
use crate::db;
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
}

#[derive(Debug, Serialize)]
pub struct GuildChannelMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub bot_can_view: bool,
    pub bot_can_send: bool,
}

#[derive(Debug, Serialize)]
pub struct GuildRoleMeta {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub managed: bool,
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
    pub cached_members: usize,
    pub total_members: u64,
    pub channels: Vec<GuildChannelMeta>,
    pub roles: Vec<GuildRoleMeta>,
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
    let gcfg = match guild_id_raw {
        Some(gid) => Some(state.guild_config(gid).await),
        None => None,
    };
    let threshold = match guild_id_raw {
        Some(gid) => resolve_graduation_threshold(&state, gid).await,
        None => state.config.welcome_graduation_threshold,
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
        let new_role = cfg.welcome_new_in_town_role_id.map(RoleId::new);
        let unapproved_role = cfg.approval_unapproved_role_id.map(RoleId::new);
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
                let waiting = unapproved_role
                    .map(|rid| {
                        g.members
                            .iter()
                            .filter(|m| !m.user.bot() && m.roles.contains(&rid))
                            .count()
                    })
                    .unwrap_or(0);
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
    let ready_for_graduation_count = if let Some(gid) = guild_id_raw
        && !new_member_ids.is_empty()
    {
        if threshold <= 0 {
            new_in_town_count
        } else {
            let new_ids_i64: Vec<i64> = new_member_ids.iter().map(|&id| id as i64).collect();
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint
                 FROM activity
                 WHERE guild_id = $1
                   AND user_id = ANY($2)
                   AND message_count >= $3",
            )
            .bind(gid as i64)
            .bind(&new_ids_i64)
            .bind(threshold)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(0);
            usize::try_from(count).unwrap_or(0)
        }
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
            let locks = db::channel_locks::count_locked_channels(&state.pool, gid)
                .await
                .unwrap_or(0);
            let pending_sugs = db::suggestions::count_by_status(&state.pool, gid)
                .await
                .map(|c| c.pending)
                .unwrap_or(0);
            let active_modq = db::ask_mod::count_inquiries(&state.pool, gid)
                .await
                .map(|c| c.active)
                .unwrap_or(0);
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
        db::jobs::list_guild_runs(&state.pool, gid)
            .await
            .unwrap_or_default()
    } else {
        db::jobs::list_all_runs(&state.pool)
            .await
            .unwrap_or_default()
    };
    let job_map: std::collections::HashMap<String, String> = job_rows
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
    }))
}

pub async fn get_guild_metadata(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Json<GuildMetadataResponse> {
    let Some(gid) = staff.guild_id_u64 else {
        return Json(GuildMetadataResponse {
            guild_id: None,
            guild_name: None,
            bot_connected: false,
            bot_nickname: None,
            bot_display_name: crate::config::DEFAULT_BOT_NAME.to_string(),
            bot_global_name: crate::config::DEFAULT_BOT_NAME.to_string(),
            bot_avatar_url: None,
            bot_can_change_nickname: false,
            cached_members: 0,
            total_members: 0,
            channels: vec![],
            roles: vec![],
        });
    };

    let bot_identity = state.resolve_bot_guild_identity(gid).await;

    let Some(handle) = state.discord_handle().await else {
        return Json(GuildMetadataResponse {
            guild_id: Some(gid.to_string()),
            guild_name: None,
            bot_connected: false,
            bot_nickname: bot_identity.bot_nickname,
            bot_display_name: bot_identity.bot_display_name,
            bot_global_name: bot_identity.bot_global_name,
            bot_avatar_url: bot_identity.bot_avatar_url,
            bot_can_change_nickname: false,
            cached_members: 0,
            total_members: 0,
            channels: vec![],
            roles: vec![],
        });
    };

    let gcfg = state.guild_config(gid).await;
    let bot_uid = handle.cache.current_user().id;
    let meta = handle.cache.guild(GuildId::new(gid)).map(|g| {
        let bot_member = g.members.get(&bot_uid);
        let mut channels: Vec<GuildChannelMeta> = g
            .viewable_channels
            .iter()
            .map(|c| {
                let kind = match c.base.kind {
                    ChannelType::Text => "text",
                    ChannelType::News => "news",
                    ChannelType::Voice => "voice",
                    ChannelType::Stage => "stage",
                    ChannelType::Category => "category",
                    ChannelType::Forum => "forum",
                    _ => "other",
                }
                .to_string();
                let parent_name = c.parent_id.and_then(|pid| {
                    g.viewable_channels
                        .get(&pid)
                        .map(|p| p.base.name.to_string())
                });
                let (bot_can_view, bot_can_send) = match bot_member {
                    Some(bm) => {
                        let perms = g.user_permissions_in(c, bm);
                        (
                            perms.contains(Permissions::VIEW_CHANNEL),
                            perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
                        )
                    }
                    None => (false, false),
                };
                GuildChannelMeta {
                    id: c.id.get().to_string(),
                    name: c.base.name.to_string(),
                    kind,
                    parent_id: c.parent_id.map(|p| p.get().to_string()),
                    parent_name,
                    bot_can_view,
                    bot_can_send,
                }
            })
            .collect();
        channels.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let mut roles: Vec<GuildRoleMeta> = g
            .roles
            .iter()
            .filter(|r| r.id.get() != gid)
            .map(|r| {
                let eligibility = validate_cosmetic_splatted_role(&g, bot_uid, r, &gcfg);
                GuildRoleMeta {
                    id: r.id.get().to_string(),
                    name: r.name.to_string(),
                    color: r.colour.0,
                    position: r.position,
                    managed: r.managed(),
                    cosmetic_eligible: eligibility.is_ok(),
                    cosmetic_ineligible_reason: eligibility.err().map(str::to_string),
                }
            })
            .collect();
        roles.sort_by_key(|a| std::cmp::Reverse(a.position));

        GuildMetadataResponse {
            guild_id: Some(gid.to_string()),
            guild_name: Some(g.name.to_string()),
            bot_connected: true,
            bot_nickname: bot_identity.bot_nickname.clone(),
            bot_display_name: bot_identity.bot_display_name.clone(),
            bot_global_name: bot_identity.bot_global_name.clone(),
            bot_avatar_url: bot_identity.bot_avatar_url.clone(),
            bot_can_change_nickname: bot_identity.bot_can_change_nickname,
            cached_members: g.members.len(),
            total_members: u64::from(g.member_count.get()),
            channels,
            roles,
        }
    });

    Json(meta.unwrap_or(GuildMetadataResponse {
        guild_id: Some(gid.to_string()),
        guild_name: None,
        bot_connected: false,
        bot_nickname: bot_identity.bot_nickname,
        bot_display_name: bot_identity.bot_display_name,
        bot_global_name: bot_identity.bot_global_name,
        bot_avatar_url: bot_identity.bot_avatar_url,
        bot_can_change_nickname: false,
        cached_members: 0,
        total_members: 0,
        channels: vec![],
        roles: vec![],
    }))
}
