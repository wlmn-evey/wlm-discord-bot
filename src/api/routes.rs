use std::path::Path;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::user::OnlineStatus;
use tracing::{error, info};

use crate::api::auth::{ApiError, StaffAuth};
use crate::bot::sam::run_sam_appraisal;
use crate::db;
use crate::db::sam::SamChannelReport;
use crate::db::settings::UpdateGuildSettings;
use crate::db::warnings::WarningRow;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub bot_logged_in: bool,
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
}

struct CachedNewMember {
    user_id: u64,
    username: String,
    display_name: String,
    avatar_url: String,
    joined_at: Option<String>,
}

pub async fn get_overview(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let bot_logged_in = state.runtime.read().await.logged_in;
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
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
        let recent = db::warnings::list_recent_warnings(&state.pool, gid, 10)
            .await
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
        let reports = db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;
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
    _auth: StaffAuth,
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
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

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
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<GraduateResponse>, ApiError> {
    let user_id: u64 = user_id_str
        .parse()
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid Discord user ID."))?;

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

    if let Some(handle) = state.discord.read().await.clone() {
        let reason = format!("Graduated via Web Dashboard by {}", staff.display_name);
        handle
            .http
            .remove_member_role(
                GuildId::new(guild_id_raw),
                UserId::new(user_id),
                RoleId::new(role_id_raw),
                Some(&reason),
            )
            .await
            .map_err(|err| {
                error!(user_id, error = %err, "Failed to remove New In Town role via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    format!("Discord rejected role removal: {err}"),
                )
            })?;

        info!(user_id, by = %staff.username, "Graduated member immediately via dashboard API");
        return Ok(Json(GraduateResponse {
            status: "graduated".to_string(),
            user_id: user_id.to_string(),
        }));
    }

    db::graduations::enqueue_graduation(&state.pool, user_id)
        .await
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    Ok(Json(GraduateResponse {
        status: "queued".to_string(),
        user_id: user_id.to_string(),
    }))
}

pub async fn get_sam_reports(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SamReportsResponse>, ApiError> {
    let reports = if let Some(gid) = state.config.guild_id {
        db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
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
    _auth: StaffAuth,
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
        .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    Ok(Json(SamRefreshResponse {
        reports: outcome.reports,
        sheets_synced: outcome.sheets_synced,
        sheets_error: outcome.sheets_error,
    }))
}

pub async fn get_config(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let db_settings = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?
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
    StaffAuth(staff): StaffAuth,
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

    let report_channel_id = match payload
        .welcome_wagon_report_channel_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(raw.parse::<u64>().map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Welcome Wagon report channel ID must be a valid numeric Discord snowflake.",
            )
        })?),
        None => None,
    };

    let spreadsheet_id = payload
        .gsheet_spreadsheet_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let worksheet_name = payload.gsheet_worksheet_name.trim();
    if worksheet_name.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Google Sheets worksheet name cannot be empty.",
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
        },
    )
    .await
    .map_err(|err| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    get_config(StaffAuth(staff), State(state)).await
}

async fn resolve_graduation_threshold(state: &AppState, guild_id: u64) -> i64 {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold)
}
