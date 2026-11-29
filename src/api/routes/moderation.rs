use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};

use super::entities::{ModerationLogDto, enrich_mod_log_rows};
use super::{internal_db_error, parse_optional_snowflake};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct ModLogsQuery {
    pub action: Option<String>,
    pub target_user_id: Option<String>,
    pub moderator_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub disciplinary_only: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ModerationLogsResponse {
    pub total_count: i64,
    pub available_actions: Vec<String>,
    pub logs: Vec<ModerationLogDto>,
}

/// Parse an optional date/timestamp boundary (`YYYY-MM-DD`, `YYYY-MM-DD HH:MM:SS`, or RFC 3339)
/// and normalize it into SQLite's canonical UTC `YYYY-MM-DDTHH:MM:SSZ` format.
fn parse_date_bound(
    raw: Option<&str>,
    label: &str,
    is_upper: bool,
) -> Result<Option<(DateTime<Utc>, String)>, ApiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let raw_utc = dt.with_timezone(&Utc);
        let mut bound_utc = raw_utc.with_nanosecond(0).unwrap_or(raw_utc);
        if !is_upper && raw_utc.nanosecond() > 0 {
            bound_utc += Duration::seconds(1);
        }
        let formatted = bound_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((raw_utc, formatted)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        let utc = naive.and_utc();
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
    }

    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        let naive = if is_upper {
            date.and_hms_opt(23, 59, 59)
        } else {
            date.and_hms_opt(0, 0, 0)
        }
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid {label} date boundary."),
            )
        })?;
        let utc = naive.and_utc();
        let formatted = utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        return Ok(Some((utc, formatted)));
    }

    Err(ApiError::new(
        StatusCode::BAD_REQUEST,
        format!("Invalid {label} timestamp (use YYYY-MM-DD or RFC 3339 UTC)."),
    ))
}

pub async fn get_moderation_logs(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(ModerationLogsResponse {
            total_count: 0,
            available_actions: vec![],
            logs: vec![],
        }));
    };

    let target_user_id =
        parse_optional_snowflake(query.target_user_id.as_deref(), "target_user_id")?;
    let moderator_id = parse_optional_snowflake(query.moderator_id.as_deref(), "moderator_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;
    let from_bound = parse_date_bound(query.from.as_deref(), "from", false)?;
    let to_bound = parse_date_bound(query.to.as_deref(), "to", true)?;
    if let (Some((f_dt, _)), Some((t_dt, _))) = (&from_bound, &to_bound)
        && f_dt > t_dt
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "'from' timestamp must be on or before 'to'.",
        ));
    }

    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: query.action.as_deref(),
            target_user_id,
            moderator_id,
            channel_id,
            search: query.q.as_deref(),
            from: from_bound.as_ref().map(|(_, s)| s.as_str()),
            to: to_bound.as_ref().map(|(_, s)| s.as_str()),
            disciplinary_only: query.disciplinary_only.unwrap_or(false),
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_actions_filtered", err))?;

    let available_actions = db::moderation::list_distinct_actions(&state.pool, gid)
        .await
        .unwrap_or_default();
    let logs = enrich_mod_log_rows(&state, rows).await;

    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions,
        logs,
    }))
}
