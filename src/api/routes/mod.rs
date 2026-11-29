mod admin;
mod community;
mod config;
mod entities;
mod flags;
mod members;
mod moderation;
mod overview;
mod sam;
mod warnings;
mod welcome_wagon;

use axum::http::StatusCode;
use tracing::error;

use crate::api::auth::ApiError;
use crate::db;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

pub use admin::{
    ActionResultResponse, SetupWaitingRoomRequest, action_setup_waiting_room, action_sync_commands,
    download_sqlite_backup,
};
pub use community::{
    CommunityQuery, CommunityStatsResponse, LevelLeaderDto, TomatoLeaderDto, get_community_stats,
};
pub use config::{
    ConfigResponse, ConfigUpdateRequest, PatchField, SampleRegexCheck, TestPronounRegexRequest,
    TestPronounRegexResponse, get_config, test_pronoun_regex, update_config,
};
pub use entities::{ModerationLogDto, WarningDto};
pub use flags::{
    FlagMutationResponse, FlagsQuery, FlagsResponse, ResolveFlagRequest, delete_flag, get_flags,
    reopen_flag, resolve_flag,
};
pub use members::{
    CreateNoteRequest, MemberDossierResponse, MemberSearchQuery, MemberSearchResponse,
    MemberSummaryDto, add_member_note, delete_member_note, get_member_dossier, search_members,
};
pub use moderation::{ModLogsQuery, ModerationLogsResponse, get_moderation_logs};
pub use overview::{
    GuildChannelMeta, GuildMetadataResponse, GuildRoleMeta, OverviewResponse, get_guild_metadata,
    get_overview,
};
pub use sam::{
    SamChannelHistoryResponse, SamChannelReportDto, SamHistoryQuery, SamHistoryResponse,
    SamRefreshResponse, SamReportsResponse, export_sam_reports_csv, get_sam_channel_history,
    get_sam_history, get_sam_reports, refresh_sam_reports,
};
pub use warnings::{CreateWarningRequest, CreateWarningResponse, create_warning};
pub use welcome_wagon::{
    BatchGraduateRequest, BatchGraduateResponse, GraduateResponse, QueuedGraduationDto,
    SendReportResponse, WaitingRoomMemberDto, WaitingRoomResponse, WelcomeWagonMemberDto,
    WelcomeWagonResponse, cancel_queued_graduation, get_graduation_history, get_new_members,
    get_waiting_room_members, graduate_member, graduate_members_batch, send_graduation_report,
};

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn internal_db_error(context: &str, err: impl std::fmt::Display) -> ApiError {
    error!(context, error = %err, "Internal database error");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "An internal database error occurred.",
    )
}

pub(super) fn parse_optional_snowflake(
    raw: Option<&str>,
    label: &str,
) -> Result<Option<u64>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(val) => parse_snowflake(val)
            .map(|nz| Some(nz.get()))
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}"))),
        None => Ok(None),
    }
}

pub(super) fn validate_snowflake_vec(
    list: &[String],
    label: &str,
) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::with_capacity(list.len().min(200));
    for raw in list.iter().take(200) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let nz = parse_snowflake(trimmed)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}")))?;
        out.push(nz.get().to_string());
    }
    Ok(out)
}

pub(super) async fn resolve_graduation_threshold(state: &AppState, guild_id: u64) -> i64 {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold)
}
