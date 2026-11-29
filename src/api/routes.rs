use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::user::OnlineStatus;
use tracing::{error, info};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, WelcomeWagonAuth};
use crate::bot::sam::{SamError, run_sam_appraisal};
use crate::config::is_valid_spreadsheet_id;
use crate::db;
use crate::db::moderation::ModerationLogRow;
use crate::db::sam::SamChannelReport;
use crate::db::settings::UpdateGuildSettings;
use crate::db::tomato::{TomatoEconomySummary, TomatoStatField};
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub bot_logged_in: bool,
    pub bot_error: Option<String>,
    pub guild_name: Option<String>,
    pub total_members: u64,
    pub online_members: usize,
    pub new_in_town_count: usize,
    pub open_flags_count: i64,
    pub sam_channels_count: usize,
    pub avg_sam_health_score: Option<f64>,
    pub recent_flags: Vec<WarningRow>,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonMemberDto {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub message_count: i64,
    pub ready_for_graduation: bool,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonResponse {
    pub graduation_threshold: i64,
    pub members: Vec<WelcomeWagonMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct GraduateResponse {
    pub status: String,
    pub user_id: String,
}

#[derive(Debug, Deserialize)]
pub struct FlagsQuery {
    #[serde(default)]
    pub active_only: bool,
}

#[derive(Debug, Serialize)]
pub struct FlagsResponse {
    pub active_count: i64,
    pub warnings: Vec<WarningRow>,
}

#[derive(Debug, Serialize)]
pub struct FlagMutationResponse {
    pub updated: bool,
    pub active_count: i64,
}

#[derive(Debug, Serialize)]
pub struct ModerationLogsResponse {
    pub logs: Vec<ModerationLogRow>,
}

#[derive(Debug, Serialize)]
pub struct LevelLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub level: i64,
    pub xp: i64,
}

#[derive(Debug, Serialize)]
pub struct TomatoLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub thrown: i64,
    pub landed: i64,
    pub dodged: i64,
    pub times_hit: i64,
    pub coins: i64,
}

#[derive(Debug, Serialize)]
pub struct CommunityStatsResponse {
    pub xp_leaderboard: Vec<LevelLeaderDto>,
    pub tomato_economy: TomatoEconomySummary,
    pub top_throwers: Vec<TomatoLeaderDto>,
    pub top_dodgers: Vec<TomatoLeaderDto>,
}

#[derive(Debug, Serialize)]
pub struct SamReportsResponse {
    pub reports: Vec<SamChannelReport>,
    pub avg_score: Option<f64>,
    pub underutilized_count: usize,
    pub sheets_configured: bool,
}

#[derive(Debug, Serialize)]
pub struct SamRefreshResponse {
    pub reports: Vec<SamChannelReport>,
    pub sheets_synced: bool,
    pub sheets_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub guild_id: Option<String>,
    pub welcome_graduation_threshold: i64,
    pub welcome_wagon_report_channel_id: Option<String>,
    pub pronoun_regex: String,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: String,
    pub mod_log_channel_id: Option<String>,
    pub level_up_channel_id: Option<String>,
    pub level_up_announcements: bool,
    pub sheets_key_present: bool,
    pub oauth_configured: bool,
    pub approval_waiting_room_channel_id: Option<String>,
    pub approval_unapproved_role_id: Option<String>,
    pub approval_member_role_id: Option<String>,
    pub welcome_wagon_role_id: Option<String>,
    pub welcome_new_in_town_role_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ConfigUpdateRequest {
    pub welcome_graduation_threshold: i64,
    pub welcome_wagon_report_channel_id: Option<String>,
    pub pronoun_regex: String,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: String,
    #[serde(default)]
    pub mod_log_channel_id: Option<String>,
    #[serde(default)]
    pub level_up_channel_id: Option<String>,
    #[serde(default = "default_true")]
    pub level_up_announcements: bool,
}

fn default_true() -> bool {
    true
}

struct CachedNewMember {
    user_id: u64,
    username: String,
    display_name: String,
    avatar_url: String,
    joined_at: Option<String>,
}

fn internal_db_error(context: &str, err: impl std::fmt::Display) -> ApiError {
    error!(context, error = %err, "Internal database error");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "An internal database error occurred.",
    )
}

pub async fn get_overview(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let (bot_logged_in, bot_error) = {
        let rt = state.runtime.read().await;
        (rt.logged_in, rt.last_error.clone())
    };
    let guild_id_raw = state.config.guild_id;

    let (guild_name, total_members, online_members, new_in_town_count) =
        if let (Some(gid), Some(handle)) = (guild_id_raw, state.discord.read().await.clone()) {
            let new_role = state.config.welcome_new_in_town_role_id.map(RoleId::new);
            handle
                .cache
                .guild(GuildId::new(gid))
                .map(|g| {
                    let online = g
                        .presences
                        .values()
                        .filter(|p| {
                            matches!(
                                p.status,
                                OnlineStatus::Online
                                    | OnlineStatus::Idle
                                    | OnlineStatus::DoNotDisturb
                            )
                        })
                        .count();
                    let new_count = new_role
                        .map(|rid| {
                            g.members
                                .values()
                                .filter(|m| !m.user.bot && m.roles.contains(&rid))
                                .count()
                        })
                        .unwrap_or(0);
                    (Some(g.name.clone()), g.member_count, online, new_count)
                })
                .unwrap_or((None, 0, 0, 0))
        } else {
            (None, 0, 0, 0)
        };

    let (open_flags_count, recent_flags, sam_reports) = if let Some(gid) = guild_id_raw {
        let open = db::warnings::count_active_flags(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("count_active_flags", err))?;
        // Only expose detailed moderation flag reasons to Moderators/Admins (least privilege).
        let recent = if staff.capabilities.can_moderate() {
            db::warnings::list_recent_warnings(&state.pool, gid, 10)
                .await
                .map_err(|err| internal_db_error("list_recent_warnings", err))?
        } else {
            vec![]
        };
        let reports = db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports", err))?;
        (open, recent, reports)
    } else {
        (0, vec![], vec![])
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
        guild_name,
        total_members,
        online_members,
        new_in_town_count,
        open_flags_count,
        sam_channels_count,
        avg_sam_health_score,
        recent_flags,
    }))
}

pub async fn get_new_members(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<WelcomeWagonResponse>, ApiError> {
    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let threshold = resolve_graduation_threshold(&state, guild_id_raw).await;

    let Some(handle) = state.discord.read().await.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let role_id = RoleId::new(role_id_raw);
    let raw_members: Option<Vec<CachedNewMember>> =
        handle.cache.guild(GuildId::new(guild_id_raw)).map(|guild| {
            guild
                .members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| CachedNewMember {
                    user_id: m.user.id.get(),
                    username: m.user.name.clone(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.and_then(|ts| ts.to_rfc3339()),
                })
                .collect()
        });

    let Some(raw_members) = raw_members else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Guild not found in bot cache.",
        ));
    };

    let counts = db::activity::get_all_message_counts(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_all_message_counts", err))?;

    let mut members: Vec<WelcomeWagonMemberDto> = raw_members
        .into_iter()
        .map(|m| {
            let message_count = counts.get(&m.user_id).copied().unwrap_or(0);
            WelcomeWagonMemberDto {
                id: m.user_id.to_string(),
                name: m.username,
                display_name: m.display_name,
                avatar_url: m.avatar_url,
                joined_at: m.joined_at,
                message_count,
                ready_for_graduation: message_count >= threshold,
            }
        })
        .collect();

    members.sort_by(|a, b| {
        b.message_count.cmp(&a.message_count).then_with(|| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        })
    });

    Ok(Json(WelcomeWagonResponse {
        graduation_threshold: threshold,
        members,
    }))
}

pub async fn graduate_member(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<GraduateResponse>, ApiError> {
    let user_id_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let user_id = user_id_nz.get();

    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);

    if let Some(handle) = state.discord.read().await.clone() {
        let reason = format!("Graduated via Web Dashboard by {}", staff.display_name);
        handle
            .http
            .remove_member_role(
                GuildId::new(guild_id_raw),
                UserId::from(user_id_nz),
                RoleId::new(role_id_raw),
                Some(&reason),
            )
            .await
            .map_err(|err| {
                error!(user_id, error = %err, "Failed to remove New In Town role via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected role removal—verify bot permissions and role hierarchy.",
                )
            })?;

        let _ = db::moderation::record_action(
            &state.pool,
            guild_id_raw,
            "graduate",
            Some(user_id),
            None,
            staff_uid.unwrap_or(0),
            &reason,
        )
        .await;

        info!(user_id, by = %staff.username, "Graduated member immediately via dashboard API");
        return Ok(Json(GraduateResponse {
            status: "graduated".to_string(),
            user_id: user_id.to_string(),
        }));
    }

    db::graduations::enqueue_graduation(&state.pool, user_id, staff_uid)
        .await
        .map_err(|err| internal_db_error("enqueue_graduation", err))?;

    Ok(Json(GraduateResponse {
        status: "queued".to_string(),
        user_id: user_id.to_string(),
    }))
}

pub async fn get_flags(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagsQuery>,
) -> Result<Json<FlagsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(FlagsResponse {
            active_count: 0,
            warnings: vec![],
        }));
    };

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;
    let warnings = db::warnings::list_warnings(&state.pool, gid, query.active_only, 100)
        .await
        .map_err(|err| internal_db_error("list_warnings", err))?;

    Ok(Json(FlagsResponse {
        active_count,
        warnings,
    }))
}

pub async fn resolve_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::resolve_warning(&state.pool, gid, flag_id, staff_uid)
        .await
        .map_err(|err| internal_db_error("resolve_warning", err))?;

    if updated {
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "flag_resolved",
            None,
            None,
            staff_uid,
            &format!("Resolved flag/warning #{flag_id} via dashboard"),
        )
        .await;
    }

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated,
        active_count,
    }))
}

pub async fn reopen_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::reopen_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("reopen_warning", err))?;

    if updated {
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "flag_reopened",
            None,
            None,
            staff_uid,
            &format!("Reopened flag/warning #{flag_id} via dashboard"),
        )
        .await;
    }

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated,
        active_count,
    }))
}

pub async fn get_moderation_logs(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let logs = if let Some(gid) = state.config.guild_id {
        db::moderation::list_recent_actions(&state.pool, gid, 50)
            .await
            .map_err(|err| internal_db_error("list_recent_actions", err))?
    } else {
        vec![]
    };

    Ok(Json(ModerationLogsResponse { logs }))
}

pub async fn get_community_stats(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<CommunityStatsResponse>, ApiError> {
    let xp_rows = if let Some(gid) = state.config.guild_id {
        db::levels::get_xp_leaderboard(&state.pool, gid, 20, 0)
            .await
            .map_err(|err| internal_db_error("get_xp_leaderboard", err))?
    } else {
        vec![]
    };

    let tomato_economy = db::tomato::get_economy_summary(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_economy_summary", err))?;

    let throwers = db::tomato::get_leaderboard(&state.pool, TomatoStatField::TomatoesThrown, 10)
        .await
        .map_err(|err| internal_db_error("get_leaderboard_thrown", err))?;
    let dodgers = db::tomato::get_leaderboard(&state.pool, TomatoStatField::TomatoesDodged, 10)
        .await
        .map_err(|err| internal_db_error("get_leaderboard_dodged", err))?;

    // Targeted cache lookup for only the <= 40 leaderboard user IDs (avoids cloning the entire guild).
    let needed_ids: HashSet<u64> = xp_rows
        .iter()
        .map(|r| r.user_id as u64)
        .chain(throwers.iter().map(|r| r.user_id as u64))
        .chain(dodgers.iter().map(|r| r.user_id as u64))
        .filter(|&id| id > 0)
        .collect();

    let member_lookup: HashMap<u64, (String, String)> = if let (Some(gid), Some(handle)) =
        (state.config.guild_id, state.discord.read().await.clone())
    {
        handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| {
                needed_ids
                    .iter()
                    .filter_map(|&uid| {
                        let nz = std::num::NonZeroU64::new(uid)?;
                        let m = g.members.get(&UserId::from(nz))?;
                        Some((uid, (m.display_name().to_string(), m.face())))
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let xp_leaderboard: Vec<LevelLeaderDto> = xp_rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let uid = row.user_id as u64;
            let (display_name, avatar_url) = member_lookup
                .get(&uid)
                .map(|(n, a)| (n.clone(), Some(a.clone())))
                .unwrap_or_else(|| (format!("User {uid}"), None));
            LevelLeaderDto {
                rank: i + 1,
                user_id: uid.to_string(),
                display_name,
                avatar_url,
                level: row.level,
                xp: row.xp,
            }
        })
        .collect();

    let map_tomato = |rows: Vec<db::tomato::TomatoStats>| -> Vec<TomatoLeaderDto> {
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| {
                let uid = row.user_id as u64;
                let display_name = member_lookup
                    .get(&uid)
                    .map(|(n, _)| n.clone())
                    .unwrap_or_else(|| format!("User {uid}"));
                TomatoLeaderDto {
                    rank: i + 1,
                    user_id: uid.to_string(),
                    display_name,
                    thrown: row.tomatoes_thrown,
                    landed: row.tomatoes_landed,
                    dodged: row.tomatoes_dodged,
                    times_hit: row.times_hit,
                    coins: row.coins,
                }
            })
            .collect()
    };

    Ok(Json(CommunityStatsResponse {
        xp_leaderboard,
        tomato_economy,
        top_throwers: map_tomato(throwers),
        top_dodgers: map_tomato(dodgers),
    }))
}

pub async fn get_sam_reports(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SamReportsResponse>, ApiError> {
    let reports = if let Some(gid) = state.config.guild_id {
        db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports", err))?
    } else {
        vec![]
    };

    let avg_score = if reports.is_empty() {
        None
    } else {
        let sum: i64 = reports.iter().map(|r| r.health_score).sum();
        Some((sum as f64 / reports.len() as f64 * 10.0).round() / 10.0)
    };
    let underutilized_count = reports.iter().filter(|r| r.is_underutilized).count();

    let sheets_key_present = state
        .config
        .gcp_service_account_path
        .as_deref()
        .is_some_and(|p| Path::new(p).is_file());

    let sheet_id = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .ok()
            .flatten()
            .and_then(|s| s.gsheet_spreadsheet_id)
            .or_else(|| state.config.gsheet_spreadsheet_id.clone())
    } else {
        state.config.gsheet_spreadsheet_id.clone()
    };

    Ok(Json(SamReportsResponse {
        reports,
        avg_score,
        underutilized_count,
        sheets_configured: sheets_key_present && sheet_id.is_some(),
    }))
}

pub async fn refresh_sam_reports(
    _auth: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<SamRefreshResponse>, ApiError> {
    let Some(handle) = state.discord.read().await.clone() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let outcome = run_sam_appraisal(&handle.http, &handle.cache, &state)
        .await
        .map_err(|err| match err {
            SamError::AlreadyRunning => ApiError::new(StatusCode::CONFLICT, err.to_string()),
            SamError::Other(inner) => {
                error!(error = %inner, "SAM appraisal failed");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "SAM appraisal failed—check server logs for details.",
                )
            }
        })?;

    Ok(Json(SamRefreshResponse {
        reports: outcome.reports,
        sheets_synced: outcome.sheets_synced,
        sheets_error: outcome.sheets_error,
    }))
}

pub async fn get_config(
    _auth: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let db_settings = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("get_guild_settings", err))?
    } else {
        None
    };

    let welcome_graduation_threshold = db_settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold);
    let welcome_wagon_report_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.welcome_wagon_report_channel_id.map(|id| id.to_string()))
        .or_else(|| {
            state
                .config
                .welcome_wagon_report_channel_id
                .map(|id| id.to_string())
        });
    let pronoun_regex = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_regex.clone())
        .unwrap_or_else(|| state.config.pronoun_regex.clone());
    let gsheet_spreadsheet_id = db_settings
        .as_ref()
        .and_then(|s| s.gsheet_spreadsheet_id.clone())
        .or_else(|| state.config.gsheet_spreadsheet_id.clone());
    let gsheet_worksheet_name = db_settings
        .as_ref()
        .and_then(|s| s.gsheet_worksheet_name.clone())
        .unwrap_or_else(|| state.config.gsheet_worksheet_name.clone());
    let mod_log_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.mod_log_channel_id.map(|id| id.to_string()));
    let level_up_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.level_up_channel_id.map(|id| id.to_string()));
    let level_up_announcements = db_settings
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);

    let sheets_key_present = state
        .config
        .gcp_service_account_path
        .as_deref()
        .is_some_and(|p| Path::new(p).is_file());

    Ok(Json(ConfigResponse {
        guild_id: state.config.guild_id.map(|id| id.to_string()),
        welcome_graduation_threshold,
        welcome_wagon_report_channel_id,
        pronoun_regex,
        gsheet_spreadsheet_id,
        gsheet_worksheet_name,
        mod_log_channel_id,
        level_up_channel_id,
        level_up_announcements,
        sheets_key_present,
        oauth_configured: state.config.oauth_configured(),
        approval_waiting_room_channel_id: state
            .config
            .approval_waiting_room_channel_id
            .map(|id| id.to_string()),
        approval_unapproved_role_id: state
            .config
            .approval_unapproved_role_id
            .map(|id| id.to_string()),
        approval_member_role_id: state
            .config
            .approval_member_role_id
            .map(|id| id.to_string()),
        welcome_wagon_role_id: state.config.welcome_wagon_role_id.map(|id| id.to_string()),
        welcome_new_in_town_role_id: state
            .config
            .welcome_new_in_town_role_id
            .map(|id| id.to_string()),
    }))
}

pub async fn update_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID must be configured in .env before editing guild settings.",
        ));
    };

    if payload.welcome_graduation_threshold <= 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Graduation threshold must be a positive integer.",
        ));
    }

    let trimmed_regex = payload.pronoun_regex.trim();
    if trimmed_regex.is_empty() || Regex::new(trimmed_regex).is_err() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pronoun regex is invalid.",
        ));
    }

    let report_channel_id = parse_optional_snowflake(
        payload.welcome_wagon_report_channel_id.as_deref(),
        "Welcome Wagon report channel ID",
    )?;
    let mod_log_channel_id = parse_optional_snowflake(
        payload.mod_log_channel_id.as_deref(),
        "Moderation log channel ID",
    )?;
    let level_up_channel_id = parse_optional_snowflake(
        payload.level_up_channel_id.as_deref(),
        "Level-up channel ID",
    )?;

    let spreadsheet_id = match payload
        .gsheet_spreadsheet_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if !is_valid_spreadsheet_id(raw) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Google Sheets Spreadsheet ID must contain 10–128 alphanumeric, underscore, or hyphen characters.",
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let worksheet_name = payload.gsheet_worksheet_name.trim();
    if worksheet_name.is_empty() || worksheet_name.chars().count() > 100 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Google Sheets worksheet name must be between 1 and 100 characters.",
        ));
    }

    db::settings::upsert_guild_settings(
        &state.pool,
        gid,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(payload.welcome_graduation_threshold),
            welcome_wagon_report_channel_id: report_channel_id,
            pronoun_regex: Some(trimmed_regex.to_string()),
            gsheet_spreadsheet_id: spreadsheet_id,
            gsheet_worksheet_name: Some(worksheet_name.to_string()),
            mod_log_channel_id,
            level_up_channel_id,
            level_up_announcements: payload.level_up_announcements,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    get_config(AdminAuth(staff), State(state)).await
}

fn parse_optional_snowflake(raw: Option<&str>, label: &str) -> Result<Option<u64>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(val) => parse_snowflake(val)
            .map(|nz| Some(nz.get()))
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}"))),
        None => Ok(None),
    }
}

async fn resolve_graduation_threshold(state: &AppState, guild_id: u64) -> i64 {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold)
}
