use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serenity::model::id::GuildId;
use tracing::{error, warn};

use crate::api::auth::{AdminAuth, ApiError, StaffAuth};
use crate::bot::sam::{SamError, run_sam_appraisal};
use crate::db;
use crate::db::sam::{SamAppraisalRun, SamChannelReport, SamHistoryPoint};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::internal_db_error;

#[derive(Debug, Serialize)]
pub struct SamChannelReportDto {
    #[serde(flatten)]
    pub report: SamChannelReport,
    pub score_delta: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SamReportsResponse {
    pub reports: Vec<SamChannelReportDto>,
    pub avg_score: Option<f64>,
    pub underutilized_count: usize,
    pub appraisal_in_progress: bool,
    pub last_appraised_at: Option<String>,
    pub history_run_count: i64,
}

#[derive(Debug, Serialize)]
pub struct SamRefreshResponse {
    pub reports: Vec<SamChannelReport>,
    pub run_id: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct SamHistoryQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SamHistoryResponse {
    pub runs: Vec<SamAppraisalRun>,
}

#[derive(Debug, Serialize)]
pub struct SamChannelHistoryResponse {
    pub channel_id: String,
    pub history: Vec<SamHistoryPoint>,
}

pub async fn get_sam_reports(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SamReportsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let raw_reports = db::sam::list_reports(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("list_reports", err))?;
    let prev_scores = match db::sam::previous_channel_scores(&state.pool, gid).await {
        Ok(scores) => scores,
        Err(err) => {
            warn!(error = %err, "Failed to load previous SAM scores for delta computation");
            HashMap::new()
        }
    };
    let history_run_count = match db::sam::count_appraisal_runs(&state.pool, gid).await {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, "Failed to count SAM appraisal history runs");
            0
        }
    };

    let avg_score = if raw_reports.is_empty() {
        None
    } else {
        let sum: i64 = raw_reports.iter().map(|r| r.health_score).sum();
        Some((sum as f64 / raw_reports.len() as f64 * 10.0).round() / 10.0)
    };
    let underutilized_count = raw_reports.iter().filter(|r| r.is_underutilized).count();
    let last_appraised_at = raw_reports.iter().map(|r| r.updated_at.clone()).max();
    let appraisal_in_progress = state
        .sam_locks
        .get(&gid)
        .is_some_and(|lock| lock.try_lock().is_err());

    let reports: Vec<SamChannelReportDto> = raw_reports
        .into_iter()
        .map(|report| {
            let score_delta = from_db_id(report.channel_id)
                .and_then(|cid| prev_scores.get(&cid.get()).copied())
                .map(|prev| report.health_score - prev);
            SamChannelReportDto {
                report,
                score_delta,
            }
        })
        .collect();

    Ok(Json(SamReportsResponse {
        reports,
        avg_score,
        underutilized_count,
        appraisal_in_progress,
        last_appraised_at,
        history_run_count,
    }))
}

pub async fn get_sam_history(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<SamHistoryQuery>,
) -> Result<Json<SamHistoryResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let runs = db::sam::list_appraisal_runs(&state.pool, gid, query.limit.unwrap_or(30))
        .await
        .map_err(|err| internal_db_error("list_appraisal_runs", err))?;

    Ok(Json(SamHistoryResponse { runs }))
}

pub async fn get_sam_channel_history(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(channel_id_str): AxumPath<String>,
    Query(query): Query<SamHistoryQuery>,
) -> Result<Json<SamChannelHistoryResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let cid_nz = parse_snowflake(&channel_id_str).map_err(|msg| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid channel ID: {msg}"),
        )
    })?;
    let history =
        db::sam::list_channel_history(&state.pool, gid, cid_nz.get(), query.limit.unwrap_or(30))
            .await
            .map_err(|err| internal_db_error("list_channel_history", err))?;

    Ok(Json(SamChannelHistoryResponse {
        channel_id: cid_nz.get().to_string(),
        history,
    }))
}

pub async fn export_sam_reports_csv(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let gid = staff.require_guild_id()?;
    let reports = db::sam::list_reports(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("list_reports_csv", err))?;

    // UTF-8 BOM ensures Excel preserves Unicode/emoji channel names cleanly.
    let mut csv = String::from("\u{FEFF}");
    csv.push_str(
        "Channel ID,Channel Name,Category,Has Topic,Has Pinned Messages,Naming Convention OK,Permissions OK,Last Message Timestamp,Messages (14d),Underutilized,Health Score,Updated At\r\n",
    );

    for r in reports {
        let msg_str = if r.message_count_14d >= 100 {
            "100+".to_string()
        } else {
            r.message_count_14d.to_string()
        };
        let row = [
            // Quote-prefix protects 19-digit Discord snowflakes from Excel float rounding.
            escape_csv_cell(&format!("'{}", r.channel_id)),
            escape_csv_cell(&r.channel_name),
            escape_csv_cell(&r.category_name),
            escape_csv_cell(if r.has_topic { "Yes" } else { "No" }),
            escape_csv_cell(if r.has_pinned_messages { "Yes" } else { "No" }),
            escape_csv_cell(if r.naming_convention_ok { "Yes" } else { "No" }),
            escape_csv_cell(if r.permissions_ok { "Yes" } else { "No" }),
            escape_csv_cell(r.last_message_at.as_deref().unwrap_or("")),
            escape_csv_cell(&msg_str),
            escape_csv_cell(if r.is_underutilized { "Yes" } else { "No" }),
            escape_csv_cell(&r.health_score.to_string()),
            escape_csv_cell(&r.updated_at),
        ];
        csv.push_str(&row.join(","));
        csv.push_str("\r\n");
    }

    let mut resp = (StatusCode::OK, csv).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"sam-channel-health.csv\""),
    );
    Ok(resp)
}

pub async fn refresh_sam_reports(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<SamRefreshResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let triggered_by = format!("dashboard:{}", staff.username);
    let outcome = run_sam_appraisal(
        &handle.http,
        &handle.cache,
        &state,
        GuildId::new(gid),
        &triggered_by,
    )
    .await
    .map_err(|err| match err {
        SamError::AlreadyRunning => {
            ApiError::with_code(StatusCode::CONFLICT, "sam_already_running", err.to_string())
        }
        SamError::Other(inner) => {
            error!(error = %inner, "SAM appraisal failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SAM appraisal failed. Check server logs for details.",
            )
        }
    })?;

    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Config,
            "config.sam_appraisal_refreshed",
            format!(
                "Refreshed SAM channel appraisal ({} channels)",
                outcome.reports.len()
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            gid,
            "SAM Appraisal",
        )
        .details(serde_json::json!({
            "run_id": outcome.run_id,
            "channel_count": outcome.reports.len(),
        })),
    )
    .await;

    Ok(Json(SamRefreshResponse {
        reports: outcome.reports,
        run_id: outcome.run_id,
    }))
}

fn escape_csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '\t' | '\r' | '\n'));
    let starts_formula = raw
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '|'));
    let guarded = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = guarded.replace('"', "\"\"");
    format!("\"{escaped}\"")
}
