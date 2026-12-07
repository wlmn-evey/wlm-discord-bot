//! Unified Admin Audit Log REST endpoints (`AdminAuth` + `BotOwnerAuth`) and staff audit helpers.

use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::entities::{ResolvedEntities, resolve_guild_entities};
use super::{internal_db_error, parse_date_bound, parse_optional_snowflake};
use crate::api::auth::{AdminAuth, ApiError, BotOwnerAuth, StaffSession};
use crate::db;
use crate::db::admin_audit::{
    AUDIT_CSV_MAX_ROWS, AdminAuditExportRow, AdminAuditFilter, AdminAuditRow, AuditCategory,
    AuditEntry, AuditSource, AuditTargetType, render_audit_csv,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

const MAX_SEARCH_QUERY_CHARS: usize = 200;
const MAX_ACTION_FILTER_CHARS: usize = 80;
const MAX_TARGET_ID_FILTER_CHARS: usize = 128;

/// Construct an [`AuditEntry`] pre-populated with a dashboard staff actor and `AuditSource::Dashboard`.
pub fn staff_audit_entry(
    staff: &StaffSession,
    guild_id: u64,
    category: AuditCategory,
    action: impl Into<String>,
    summary: impl Into<String>,
) -> AuditEntry {
    let actor_id = staff.user_id.parse::<u64>().ok();
    let actor_name = if !staff.display_name.trim().is_empty() {
        staff.display_name.clone()
    } else {
        staff.username.clone()
    };
    AuditEntry::new(guild_id, category, action, summary)
        .actor(actor_id, actor_name)
        .source(AuditSource::Dashboard)
}

/// Record a simple best-effort dashboard staff audit entry in one call.
pub async fn record_staff(
    pool: &sqlx::PgPool,
    staff: &StaffSession,
    guild_id: u64,
    category: AuditCategory,
    action: impl Into<String>,
    summary: impl Into<String>,
) -> Option<i64> {
    db::admin_audit::record(
        pool,
        staff_audit_entry(staff, guild_id, category, action, summary),
    )
    .await
}

#[derive(Debug, Deserialize, Default)]
pub struct AdminAuditLogQuery {
    pub category: Option<String>,
    pub action: Option<String>,
    pub actor_id: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<String>,
    pub source: Option<String>,
    pub q: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub include_global: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub before_id: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct OwnerAuditLogQuery {
    pub guild_id: Option<String>,
    pub category: Option<String>,
    pub action: Option<String>,
    pub actor_id: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<String>,
    pub source: Option<String>,
    pub q: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub include_global: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub before_id: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub struct AdminAuditExportQuery {
    pub category: Option<String>,
    pub action: Option<String>,
    pub actor_id: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<String>,
    pub source: Option<String>,
    pub q: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub include_global: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct AuditCategoryMetaDto {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Serialize)]
pub struct AdminAuditSummaryDto {
    pub total_all: i64,
    pub last_24h: i64,
    pub distinct_actors_24h: i64,
    pub by_category: BTreeMap<String, i64>,
    pub by_source: BTreeMap<String, i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminAuditEntryDto {
    pub id: i64,
    pub guild_id: String,
    pub actor_id: Option<String>,
    pub actor_name: String,
    pub actor_avatar_url: Option<String>,
    pub category: String,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<String>,
    pub target_label: String,
    pub target_avatar_url: Option<String>,
    pub summary: String,
    pub details: serde_json::Value,
    pub source: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct AdminAuditLogListResponse {
    pub total_count: i64,
    pub limit: i64,
    pub offset: i64,
    pub next_before_id: Option<i64>,
    pub summary: AdminAuditSummaryDto,
    pub available_actions: Vec<String>,
    pub categories: Vec<AuditCategoryMetaDto>,
    pub entries: Vec<AdminAuditEntryDto>,
}

#[derive(Debug, Serialize)]
pub struct AdminAuditDetailResponse {
    pub entry: AdminAuditEntryDto,
}

struct ValidatedAuditFilter {
    category: Option<&'static str>,
    action: Option<String>,
    actor_id: Option<u64>,
    target_type: Option<&'static str>,
    target_id: Option<String>,
    target_user_id: Option<u64>,
    source: Option<&'static str>,
    search: Option<String>,
    from: Option<String>,
    to: Option<String>,
    include_global: bool,
    limit: i64,
    offset: i64,
    before_id: Option<i64>,
}

impl ValidatedAuditFilter {
    fn as_db_filter(&self) -> AdminAuditFilter<'_> {
        AdminAuditFilter {
            category: self.category,
            action: self.action.as_deref(),
            actor_id: self.actor_id,
            target_type: self.target_type,
            target_id: self.target_id.as_deref(),
            target_user_id: self.target_user_id,
            source: self.source,
            search: self.search.as_deref(),
            from: self.from.as_deref(),
            to: self.to.as_deref(),
            include_global: self.include_global,
            before_id: self.before_id,
            limit: self.limit,
            offset: self.offset,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_filter_params(
    category_raw: Option<&str>,
    action_raw: Option<&str>,
    actor_id_raw: Option<&str>,
    target_type_raw: Option<&str>,
    target_id_raw: Option<&str>,
    target_user_id_raw: Option<&str>,
    source_raw: Option<&str>,
    q_raw: Option<&str>,
    from_raw: Option<&str>,
    to_raw: Option<&str>,
    include_global_raw: Option<bool>,
    limit_raw: Option<i64>,
    offset_raw: Option<i64>,
    before_id_raw: Option<i64>,
    is_bot_owner: bool,
) -> Result<ValidatedAuditFilter, ApiError> {
    let include_global = include_global_raw.unwrap_or(false);
    if include_global && !is_bot_owner {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "bot_owner_required",
            "Only Bot Owners may view platform-global audit events.",
        ));
    }

    let category = match category_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            AuditCategory::from_str(raw)
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Invalid audit category: '{raw}'."),
                    )
                })?
                .as_str(),
        ),
        None => None,
    };

    let action = match action_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if raw.chars().count() > MAX_ACTION_FILTER_CHARS {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "'action' filter must be at most {MAX_ACTION_FILTER_CHARS} characters."
                    ),
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let actor_id = parse_optional_snowflake(actor_id_raw, "actor_id")?;

    let target_type = match target_type_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            AuditTargetType::from_str(raw)
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Invalid target_type: '{raw}'."),
                    )
                })?
                .as_str(),
        ),
        None => None,
    };

    let target_id = match target_id_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if raw.chars().count() > MAX_TARGET_ID_FILTER_CHARS {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "'target_id' filter must be at most {MAX_TARGET_ID_FILTER_CHARS} characters."
                    ),
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let target_user_id = parse_optional_snowflake(target_user_id_raw, "target_user_id")?;

    let source = match source_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            AuditSource::from_str(raw)
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("Invalid audit source: '{raw}'."),
                    )
                })?
                .as_str(),
        ),
        None => None,
    };

    let search = match q_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if raw.chars().count() > MAX_SEARCH_QUERY_CHARS {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Search query 'q' must be at most {MAX_SEARCH_QUERY_CHARS} characters."
                    ),
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let from_bound = parse_date_bound(from_raw, "from", false)?;
    let to_bound = parse_date_bound(to_raw, "to", true)?;
    if let (Some((f_dt, _)), Some((t_dt, _))) = (&from_bound, &to_bound)
        && f_dt > t_dt
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "'from' timestamp must be on or before 'to'.",
        ));
    }

    let limit = limit_raw.unwrap_or(50).clamp(1, 200);
    let offset = offset_raw.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "'offset' must be greater than or equal to 0.",
        ));
    }
    if let Some(bid) = before_id_raw {
        if bid <= 0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "'before_id' must be a positive integer.",
            ));
        }
        if offset > 0 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "'before_id' cannot be combined with 'offset > 0'.",
            ));
        }
    }

    Ok(ValidatedAuditFilter {
        category,
        action,
        actor_id,
        target_type,
        target_id,
        target_user_id,
        source,
        search,
        from: from_bound.map(|(_, s)| s),
        to: to_bound.map(|(_, s)| s),
        include_global,
        limit,
        offset,
        before_id: before_id_raw,
    })
}

fn category_metadata() -> Vec<AuditCategoryMetaDto> {
    AuditCategory::ALL
        .iter()
        .map(|cat| AuditCategoryMetaDto {
            id: cat.as_str(),
            label: cat.label(),
        })
        .collect()
}

fn resolve_actor_display(
    actor_id: Option<i64>,
    stored_name: &str,
    entities: &ResolvedEntities,
) -> (String, Option<String>) {
    match actor_id {
        None => {
            let name = if stored_name.trim().is_empty() {
                "System".to_string()
            } else {
                stored_name.to_string()
            };
            (name, None)
        }
        Some(0) => {
            let name = if stored_name.trim().is_empty() {
                "System / Local Dev".to_string()
            } else {
                stored_name.to_string()
            };
            (name, None)
        }
        Some(raw_uid) => {
            let live = from_db_id(raw_uid).and_then(|nz| entities.users.get(&nz.get()));
            match live {
                Some((live_name, avatar)) => (live_name.clone(), avatar.clone()),
                None => {
                    let name = if !stored_name.trim().is_empty() {
                        stored_name.to_string()
                    } else {
                        entities.user_name(raw_uid)
                    };
                    (name, None)
                }
            }
        }
    }
}

fn resolve_target_display(
    target_type: Option<&str>,
    target_id: Option<&str>,
    target_user_id: Option<i64>,
    stored_label: &str,
    entities: &ResolvedEntities,
) -> (String, Option<String>) {
    let target_avatar_url = target_user_id.and_then(|uid| entities.user_avatar(uid));

    if stored_label == "[erased]" {
        return (stored_label.to_string(), None);
    }

    if target_type == Some("member")
        && let Some(raw_uid) = target_user_id
    {
        if let Some((live_name, _)) =
            from_db_id(raw_uid).and_then(|nz| entities.users.get(&nz.get()))
        {
            return (live_name.clone(), target_avatar_url);
        }
        if !stored_label.trim().is_empty() {
            return (stored_label.to_string(), target_avatar_url);
        }
        return (entities.user_name(raw_uid), target_avatar_url);
    }

    if target_type == Some("channel")
        && let Some(raw_cid) = target_id.and_then(|s| parse_snowflake(s).ok())
        && let Some(ch_name) = entities.channels.get(&raw_cid.get())
    {
        return (format!("#{ch_name}"), target_avatar_url);
    }

    (stored_label.to_string(), target_avatar_url)
}

async fn resolve_entities_for_rows(
    state: &AppState,
    guild_id: u64,
    rows: &[AdminAuditRow],
) -> ResolvedEntities {
    if guild_id == 0 || rows.is_empty() {
        return ResolvedEntities::default();
    }
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for r in rows {
        if let Some(uid) = r.actor_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if let Some(uid) = r.target_user_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if r.target_type.as_deref() == Some("channel")
            && let Some(cid) = r.target_id.as_deref().and_then(|s| parse_snowflake(s).ok())
        {
            channel_ids.insert(cid.get());
        }
    }
    resolve_guild_entities(state, guild_id, &user_ids, &channel_ids).await
}

fn map_row_to_dto(row: AdminAuditRow, entities: &ResolvedEntities) -> AdminAuditEntryDto {
    let details = row.parsed_details();
    let (actor_name, actor_avatar_url) =
        resolve_actor_display(row.actor_id, &row.actor_name, entities);
    let (target_label, target_avatar_url) = resolve_target_display(
        row.target_type.as_deref(),
        row.target_id.as_deref(),
        row.target_user_id,
        &row.target_label,
        entities,
    );

    AdminAuditEntryDto {
        id: row.id,
        guild_id: row.guild_id.to_string(),
        actor_id: row.actor_id.map(|id| id.to_string()),
        actor_name,
        actor_avatar_url,
        category: row.category,
        action: row.action,
        target_type: row.target_type,
        target_id: row.target_id,
        target_user_id: row.target_user_id.map(|id| id.to_string()),
        target_label,
        target_avatar_url,
        summary: row.summary,
        details,
        source: row.source,
        created_at: row.created_at,
    }
}

async fn build_list_response(
    state: &AppState,
    target_gid: u64,
    validated: &ValidatedAuditFilter,
) -> Result<AdminAuditLogListResponse, ApiError> {
    let db_filter = validated.as_db_filter();
    let (rows, total_count, has_more) =
        db::admin_audit::list_filtered(&state.pool, target_gid, &db_filter)
            .await
            .map_err(|err| internal_db_error("admin_audit::list_filtered", err))?;

    let facets =
        db::admin_audit::get_facets_and_summary(&state.pool, target_gid, validated.include_global)
            .await
            .map_err(|err| internal_db_error("admin_audit::get_facets_and_summary", err))?;

    let next_before_id = if has_more {
        rows.last().map(|r| r.id)
    } else {
        None
    };

    let entities = resolve_entities_for_rows(state, target_gid, &rows).await;
    let entries = rows
        .into_iter()
        .map(|row| map_row_to_dto(row, &entities))
        .collect();

    Ok(AdminAuditLogListResponse {
        total_count,
        limit: validated.limit,
        offset: if validated.before_id.is_some() {
            0
        } else {
            validated.offset
        },
        next_before_id,
        summary: AdminAuditSummaryDto {
            total_all: facets.total_all,
            last_24h: facets.last_24h,
            distinct_actors_24h: facets.distinct_actors_24h,
            by_category: facets.by_category,
            by_source: facets.by_source,
        },
        available_actions: facets.available_actions,
        categories: category_metadata(),
        entries,
    })
}

/// `GET /api/audit-log` — guild-scoped unified admin audit log feed (`AdminAuth`).
pub async fn list_audit_log(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminAuditLogQuery>,
) -> Result<Json<AdminAuditLogListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let validated = validate_filter_params(
        query.category.as_deref(),
        query.action.as_deref(),
        query.actor_id.as_deref(),
        query.target_type.as_deref(),
        query.target_id.as_deref(),
        query.target_user_id.as_deref(),
        query.source.as_deref(),
        query.q.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
        query.include_global,
        query.limit,
        query.offset,
        query.before_id,
        staff.is_bot_owner,
    )?;

    let resp = build_list_response(&state, gid, &validated).await?;
    Ok(Json(resp))
}

/// `GET /api/audit-log/{id}` — single enriched audit log entry strictly scoped to the active guild (`AdminAuth`).
pub async fn get_audit_log_entry(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(id_raw): AxumPath<String>,
) -> Result<Json<AdminAuditDetailResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let id = id_raw
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Audit log ID must be a positive integer.",
            )
        })?;

    let row = db::admin_audit::get_by_id(&state.pool, gid, id, staff.is_bot_owner)
        .await
        .map_err(|err| internal_db_error("admin_audit::get_by_id", err))?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                "Audit log entry not found.",
            )
        })?;

    let lookup_gid = from_db_id(row.guild_id).map(|nz| nz.get()).unwrap_or(gid);
    let entities = resolve_entities_for_rows(&state, lookup_gid, std::slice::from_ref(&row)).await;
    let entry = map_row_to_dto(row, &entities);
    Ok(Json(AdminAuditDetailResponse { entry }))
}

/// `GET /api/audit-log/export.csv` — spreadsheet-safe CSV export of filtered audit entries (`AdminAuth`).
/// Queries matching rows first so the export does not include its own `security.audit_log_exported` record.
pub async fn export_audit_log_csv(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminAuditExportQuery>,
) -> Result<Response, ApiError> {
    let gid = staff.require_guild_id()?;
    let validated = validate_filter_params(
        query.category.as_deref(),
        query.action.as_deref(),
        query.actor_id.as_deref(),
        query.target_type.as_deref(),
        query.target_id.as_deref(),
        query.target_user_id.as_deref(),
        query.source.as_deref(),
        query.q.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
        query.include_global,
        None,
        None,
        None,
        staff.is_bot_owner,
    )?;

    let db_filter = validated.as_db_filter();
    let (rows, truncated) =
        db::admin_audit::list_for_export(&state.pool, gid, &db_filter, AUDIT_CSV_MAX_ROWS)
            .await
            .map_err(|err| internal_db_error("admin_audit::list_for_export", err))?;

    let entities = resolve_entities_for_rows(&state, gid, &rows).await;
    let exported_count = rows.len();
    let export_rows: Vec<AdminAuditExportRow> = rows
        .into_iter()
        .map(|row| {
            let (actor_name, _) = resolve_actor_display(row.actor_id, &row.actor_name, &entities);
            let (target_label, _) = resolve_target_display(
                row.target_type.as_deref(),
                row.target_id.as_deref(),
                row.target_user_id,
                &row.target_label,
                &entities,
            );
            AdminAuditExportRow {
                id: row.id,
                created_at: row.created_at,
                guild_id: row.guild_id.to_string(),
                source: row.source,
                category: row.category,
                action: row.action,
                actor_id: row.actor_id.map(|id| id.to_string()),
                actor_name,
                target_type: row.target_type,
                target_id: row.target_id,
                target_user_id: row.target_user_id.map(|id| id.to_string()),
                target_label,
                summary: row.summary,
                details_json: row.details_json,
            }
        })
        .collect();

    let csv_body = render_audit_csv(&export_rows);

    // Record best-effort accountability trail AFTER querying so the export excludes itself.
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Security,
            "security.audit_log_exported",
            format!("Exported {exported_count} admin audit log entries to CSV"),
        )
        .target(AuditTargetType::Guild, gid, format!("Guild {gid}"))
        .details(serde_json::json!({
            "exported_rows": exported_count,
            "truncated": truncated,
            "category": validated.category,
            "action": validated.action,
            "source": validated.source,
            "include_global": validated.include_global,
            "has_search": validated.search.is_some(),
            "from": validated.from,
            "to": validated.to,
        })),
    )
    .await;

    let date_stamp = Utc::now().format("%Y%m%d");
    let filename = format!("wlm-audit-log-{gid}-{date_stamp}.csv");

    let mut resp = (StatusCode::OK, csv_body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        HeaderName::from_static("x-wlm-truncated"),
        HeaderValue::from_static(if truncated { "true" } else { "false" }),
    );
    if let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }

    Ok(resp)
}

/// `GET /api/owner/audit-log` — platform-global (`guild_id = 0`) or cross-guild audit log viewer (`BotOwnerAuth`).
pub async fn list_owner_audit_log(
    BotOwnerAuth(_owner): BotOwnerAuth,
    State(state): State<AppState>,
    Query(query): Query<OwnerAuditLogQuery>,
) -> Result<Json<AdminAuditLogListResponse>, ApiError> {
    let target_gid = match parse_optional_snowflake(query.guild_id.as_deref(), "guild_id")? {
        Some(gid) => {
            if !state.is_guild_allowed(gid) {
                return Err(ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "guild_not_allowed",
                    "This Discord server is not in ALLOWED_GUILD_IDS.",
                ));
            }
            gid
        }
        None => 0,
    };

    let include_global = if target_gid == 0 {
        Some(false)
    } else {
        query.include_global
    };

    let validated = validate_filter_params(
        query.category.as_deref(),
        query.action.as_deref(),
        query.actor_id.as_deref(),
        query.target_type.as_deref(),
        query.target_id.as_deref(),
        query.target_user_id.as_deref(),
        query.source.as_deref(),
        query.q.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
        include_global,
        query.limit,
        query.offset,
        query.before_id,
        true,
    )?;

    let resp = build_list_response(&state, target_gid, &validated).await?;
    Ok(Json(resp))
}
