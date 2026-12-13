//! Database persistence for Rehearsal Mode:
//! - Staged setup actions (`rehearsal_staged_actions`)
//! - Quiet Observation Shadow Log (`rehearsal_shadow_events`) with bounded 14-day / 2,000-row retention.

use std::collections::{BTreeMap, HashMap};

use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection, PgPool, QueryBuilder};

use crate::db::escape_like_pattern;
use crate::serde_snowflake::{from_db_id, truncate_chars};

pub const SHADOW_EVENT_RETENTION_DAYS: i64 = 14;
pub const SHADOW_EVENT_MAX_PER_GUILD: i64 = 2_000;
const MAX_PLANNED_ACTIONS_BYTES: usize = 8_192;

pub const STAGED_PREFIX: &str = "staged:";

/// Read the current persisted mode before a live member action or a worker role grant.
pub async fn guild_is_rehearsing(pool: &PgPool, guild_id: u64) -> sqlx::Result<bool> {
    let mode: Option<bool> =
        sqlx::query_scalar("SELECT rehearsal_mode FROM guild_settings WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_optional(pool)
            .await?;
    Ok(mode.unwrap_or(false))
}

/// Strip an optional `"staged:"` prefix from a staged action ID.
pub fn strip_staged_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix(STAGED_PREFIX).unwrap_or(trimmed)
}

/// Format a synthetic picker ID (`"staged:<id>"`).
pub fn synthetic_staged_id(id: &str) -> String {
    format!("{STAGED_PREFIX}{}", strip_staged_prefix(id))
}

/// Returns `true` when `raw` is a synthetic staged entity placeholder (`"staged:<id>"`).
pub fn is_staged_id(raw: &str) -> bool {
    raw.trim().starts_with(STAGED_PREFIX)
}

/// Normalize a shadow event severity value to the DB check-constrained enum.
pub fn normalize_shadow_severity(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "action" => "action",
        "warning" => "warning",
        "circuit_breaker" | "blocked" => "circuit_breaker",
        _ => "info",
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StagedActionRow {
    pub id: String,
    pub guild_id: i64,
    pub action_type: String,
    pub purpose: String,
    pub setting_key: Option<String>,
    pub display_name: String,
    pub payload_json: String,
    pub preview_summary: String,
    pub permission_summary_json: String,
    pub status: String,
    pub created_by: Option<String>,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub applied_resource_id: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedActionDto {
    pub id: String,
    pub synthetic_id: String,
    pub action_type: String,
    pub purpose: String,
    pub setting_key: Option<String>,
    pub display_name: String,
    pub kind: Option<String>,
    pub color: Option<u32>,
    pub payload: serde_json::Value,
    pub preview_summary: String,
    pub permission_summary: Vec<String>,
    pub status: String,
    pub created_by: Option<String>,
    pub created_at: String,
    pub applied_at: Option<String>,
    pub applied_resource_id: Option<String>,
    pub error_message: Option<String>,
}

impl From<StagedActionRow> for StagedActionDto {
    fn from(row: StagedActionRow) -> Self {
        let payload: serde_json::Value =
            serde_json::from_str(&row.payload_json).unwrap_or_else(|_| serde_json::json!({}));
        let permission_summary: Vec<String> =
            serde_json::from_str(&row.permission_summary_json).unwrap_or_default();
        let kind = match row.action_type.as_str() {
            "create_category" => Some("category".to_string()),
            "create_channel" => Some(
                payload
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("text")
                    .to_ascii_lowercase(),
            ),
            _ => None,
        };
        let color = if row.action_type == "create_role" {
            payload
                .get("color")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
        } else {
            None
        };
        let synthetic_id = synthetic_staged_id(&row.id);
        Self {
            id: row.id,
            synthetic_id,
            action_type: row.action_type,
            purpose: row.purpose,
            setting_key: row.setting_key,
            display_name: row.display_name,
            kind,
            color,
            payload,
            preview_summary: row.preview_summary,
            permission_summary,
            status: row.status,
            created_by: row.created_by,
            created_at: row.created_at,
            applied_at: row.applied_at,
            applied_resource_id: row.applied_resource_id,
            error_message: row.error_message,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewStagedAction<'a> {
    pub id: &'a str,
    pub guild_id: u64,
    pub action_type: &'a str,
    pub purpose: &'a str,
    pub setting_key: Option<&'a str>,
    pub display_name: &'a str,
    pub payload: &'a serde_json::Value,
    pub preview_summary: &'a str,
    pub permission_summary: &'a [String],
    pub created_by: Option<&'a str>,
}

/// Insert a new staged action for `guild_id`. When `replace_same_setting` is true and
/// `input.setting_key` is `Some`, any existing `status = 'staged'` action for that same
/// `(guild_id, setting_key)` is cleanly replaced inside the same transaction.
pub async fn create_staged_action(
    pool: &PgPool,
    input: &NewStagedAction<'_>,
    replace_same_setting: bool,
) -> sqlx::Result<StagedActionRow> {
    let payload_json = serde_json::to_string(input.payload).unwrap_or_else(|_| "{}".to_string());
    let perm_json =
        serde_json::to_string(input.permission_summary).unwrap_or_else(|_| "[]".to_string());
    let clean_display = truncate_chars(input.display_name.trim(), 120);
    let clean_preview = truncate_chars(input.preview_summary.trim(), 500);
    let clean_purpose = truncate_chars(input.purpose.trim(), 80);
    let clean_setting = input
        .setting_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 80));
    let clean_created_by = input
        .created_by
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 64));

    let mut tx = pool.begin().await?;

    if replace_same_setting && let Some(ref sk) = clean_setting {
        sqlx::query(
            r#"
            UPDATE rehearsal_staged_actions
            SET status = 'discarded'
            WHERE guild_id = $1
              AND setting_key = $2
              AND status = 'staged'
            "#,
        )
        .bind(input.guild_id as i64)
        .bind(sk)
        .execute(&mut *tx)
        .await?;
    }

    let row: StagedActionRow = sqlx::query_as(
        r#"
        INSERT INTO rehearsal_staged_actions (
            id, guild_id, action_type, purpose, setting_key, display_name,
            payload_json, preview_summary, permission_summary_json,
            status, created_by, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'staged', $10, utc_now_iso())
        RETURNING
            id, guild_id, action_type, purpose, setting_key, display_name,
            payload_json, preview_summary, permission_summary_json,
            status, created_by, created_at, applied_at, applied_resource_id, error_message
        "#,
    )
    .bind(input.id)
    .bind(input.guild_id as i64)
    .bind(input.action_type)
    .bind(&clean_purpose)
    .bind(&clean_setting)
    .bind(&clean_display)
    .bind(&payload_json)
    .bind(&clean_preview)
    .bind(&perm_json)
    .bind(&clean_created_by)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

/// Pin a transaction for the handoff, including when PostgreSQL is behind a transaction
/// pooler. This separate connection leaves the app pool available for checkpoints.
/// Closing the connection (also on cancellation or restart) ends the transaction and lock.
pub async fn try_lock_plan(pool: &PgPool, guild_id: u64) -> sqlx::Result<Option<PgConnection>> {
    let mut connection = PgConnection::connect_with(&pool.connect_options()).await?;
    sqlx::query("BEGIN").execute(&mut connection).await?;
    let acquired: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('wlm:go-live:' || $1::text, 0))",
    )
    .bind(guild_id.to_string())
    .fetch_one(&mut connection)
    .await?;
    Ok(acquired.then_some(connection))
}

/// Commit the claim before the first Discord write. An interrupted attempt with an
/// uncertain external outcome must be reconciled before it can be submitted again.
pub async fn claim_staged_action(pool: &PgPool, guild_id: u64, id: &str) -> sqlx::Result<bool> {
    let changed = sqlx::query(
        "UPDATE rehearsal_staged_actions SET status = 'applying', error_message = NULL
         WHERE guild_id = $1 AND id = $2 AND status IN ('staged', 'failed', 'binding')",
    )
    .bind(guild_id as i64)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() == 1)
}

pub async fn list_staged_actions(
    pool: &PgPool,
    guild_id: u64,
    status_filter: Option<&str>,
) -> sqlx::Result<Vec<StagedActionRow>> {
    match status_filter {
        Some(status) => {
            sqlx::query_as(
                r#"
                SELECT
                    id, guild_id, action_type, purpose, setting_key, display_name,
                    payload_json, preview_summary, permission_summary_json,
                    status, created_by, created_at, applied_at, applied_resource_id, error_message
                FROM rehearsal_staged_actions
                WHERE guild_id = $1 AND (status = $2 OR
                    ($2 = 'pending' AND status IN ('staged', 'failed', 'applying', 'binding', 'needs_review')))
                ORDER BY created_at ASC, id ASC
                "#,
            )
            .bind(guild_id as i64)
            .bind(status)
            .fetch_all(pool)
            .await
        }
        None => {
            sqlx::query_as(
                r#"
                SELECT
                    id, guild_id, action_type, purpose, setting_key, display_name,
                    payload_json, preview_summary, permission_summary_json,
                    status, created_by, created_at, applied_at, applied_resource_id, error_message
                FROM rehearsal_staged_actions
                WHERE guild_id = $1 AND status <> 'discarded'
                ORDER BY created_at ASC, id ASC
                "#,
            )
            .bind(guild_id as i64)
            .fetch_all(pool)
            .await
        }
    }
}

pub async fn has_unresolved_go_live(pool: &PgPool, guild_id: u64) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM rehearsal_staged_actions WHERE guild_id = $1
        AND status IN ('applying', 'binding', 'needs_review', 'failed'))",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await
}

pub async fn count_pending_staged_actions(pool: &PgPool, guild_id: u64) -> sqlx::Result<i64> {
    let (cnt,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM rehearsal_staged_actions WHERE guild_id = $1 AND status IN ('staged', 'failed', 'binding', 'applying', 'needs_review')",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(cnt)
}

pub async fn get_staged_action(
    pool: &PgPool,
    guild_id: u64,
    id: &str,
) -> sqlx::Result<Option<StagedActionRow>> {
    let clean_id = strip_staged_prefix(id);
    sqlx::query_as(
        r#"
        SELECT
            id, guild_id, action_type, purpose, setting_key, display_name,
            payload_json, preview_summary, permission_summary_json,
            status, created_by, created_at, applied_at, applied_resource_id, error_message
        FROM rehearsal_staged_actions
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_id)
    .fetch_optional(pool)
    .await
}

pub async fn delete_staged_action(pool: &PgPool, guild_id: u64, id: &str) -> sqlx::Result<u64> {
    let clean_id = strip_staged_prefix(id);
    let res = sqlx::query(
        "DELETE FROM rehearsal_staged_actions WHERE guild_id = $1 AND id = $2
         AND status IN ('staged', 'failed', 'binding', 'applying', 'needs_review')",
    )
    .bind(guild_id as i64)
    .bind(clean_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn clear_staged_actions(pool: &PgPool, guild_id: u64) -> sqlx::Result<u64> {
    let res = sqlx::query(
        "DELETE FROM rehearsal_staged_actions WHERE guild_id = $1 AND status IN ('staged', 'failed', 'binding')",
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn mark_staged_action_outcome(
    pool: &PgPool,
    guild_id: u64,
    id: &str,
    status: &str,
    applied_resource_id: Option<&str>,
    panel_message_id: Option<&str>,
    error_message: Option<&str>,
) -> sqlx::Result<()> {
    let clean_id = strip_staged_prefix(id);
    let clean_err = error_message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));
    let is_applied = matches!(status, "applied" | "reused_existing");
    let result = sqlx::query(
        r#"
        UPDATE rehearsal_staged_actions
        SET status = $3,
            applied_at = CASE WHEN $4 THEN utc_now_iso() ELSE applied_at END,
            applied_resource_id = COALESCE($5, applied_resource_id),
            error_message = $6,
            panel_message_id = COALESCE($7, panel_message_id)
        WHERE guild_id = $1 AND id = $2 AND status IN ('applying', 'binding')
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_id)
    .bind(status)
    .bind(is_applied)
    .bind(applied_resource_id)
    .bind(&clean_err)
    .bind(panel_message_id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

/// Load any previously materialized `staged:<id> -> real_snowflake` mappings for `guild_id`
/// so multi-step Go-Live executions can still resolve references to earlier applied items.
pub async fn list_applied_resource_map(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<String, u64>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        r#"
        SELECT id, applied_resource_id
        FROM rehearsal_staged_actions
        WHERE guild_id = $1
          AND status IN ('applied', 'reused_existing')
          AND applied_resource_id IS NOT NULL
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let mut out = HashMap::with_capacity(rows.len());
    for (id, raw_res) in rows {
        if let Ok(parsed) = raw_res.trim().parse::<u64>()
            && parsed > 0
        {
            out.insert(synthetic_staged_id(&id), parsed);
            out.insert(id, parsed);
        }
    }
    Ok(out)
}

// ── Quiet Observation Shadow Log ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct NewShadowEvent<'a> {
    pub guild_id: u64,
    pub event_type: &'a str,
    pub severity: &'a str,
    pub actor_user_id: Option<u64>,
    pub actor_username: Option<&'a str>,
    pub channel_id: Option<u64>,
    pub summary: &'a str,
    pub planned_actions: serde_json::Value,
    pub blocked_reason: Option<&'a str>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ShadowEventRow {
    pub id: i64,
    pub guild_id: i64,
    pub event_type: String,
    pub severity: String,
    pub actor_user_id: Option<i64>,
    pub actor_username: Option<String>,
    pub channel_id: Option<i64>,
    pub summary: String,
    pub planned_actions_json: String,
    pub blocked_reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShadowEventDto {
    pub id: i64,
    pub guild_id: String,
    pub event_type: String,
    pub severity: String,
    pub actor_user_id: Option<String>,
    pub actor_username: Option<String>,
    pub channel_id: Option<String>,
    pub summary: String,
    pub planned_actions: serde_json::Value,
    pub blocked_reason: Option<String>,
    pub created_at: String,
}

impl From<ShadowEventRow> for ShadowEventDto {
    fn from(row: ShadowEventRow) -> Self {
        let planned_actions: serde_json::Value = serde_json::from_str(&row.planned_actions_json)
            .unwrap_or_else(|_| serde_json::json!([]));
        Self {
            id: row.id,
            guild_id: from_db_id(row.guild_id)
                .map(|n| n.get().to_string())
                .unwrap_or_else(|| row.guild_id.to_string()),
            event_type: row.event_type,
            severity: row.severity,
            actor_user_id: row
                .actor_user_id
                .and_then(from_db_id)
                .map(|n| n.get().to_string()),
            actor_username: row.actor_username,
            channel_id: row
                .channel_id
                .and_then(from_db_id)
                .map(|n| n.get().to_string()),
            summary: row.summary,
            planned_actions,
            blocked_reason: row.blocked_reason,
            created_at: row.created_at,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShadowEventFilter {
    pub event_type: Option<String>,
    pub severity: Option<String>,
    pub q: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ShadowEventSummary {
    pub total_events: i64,
    pub last_24h: i64,
    pub last_72h: i64,
    pub by_type: BTreeMap<String, i64>,
    pub by_severity: BTreeMap<String, i64>,
    pub latest_event_at: Option<String>,
}

/// Record a Quiet Observation shadow event. The scheduled retention sweep prunes idle guilds too.
pub async fn record_shadow_event(pool: &PgPool, event: &NewShadowEvent<'_>) -> sqlx::Result<i64> {
    let event_type = truncate_chars(event.event_type.trim(), 64);
    let severity = normalize_shadow_severity(event.severity);
    let actor_username = event
        .actor_username
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 128));
    let summary = truncate_chars(event.summary.trim(), 500);
    let blocked_reason = event
        .blocked_reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));
    let raw_planned =
        serde_json::to_string(&event.planned_actions).unwrap_or_else(|_| "[]".to_string());
    let planned_json = if raw_planned.len() > MAX_PLANNED_ACTIONS_BYTES {
        serde_json::to_string(&serde_json::json!([{
            "truncated": true,
            "note": "Planned actions payload exceeded 8 KiB limit"
        }]))
        .unwrap_or_else(|_| "[]".to_string())
    } else {
        raw_planned
    };

    let (id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO rehearsal_shadow_events (
            guild_id, event_type, severity, actor_user_id, actor_username,
            channel_id, summary, planned_actions_json, blocked_reason, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, utc_now_iso())
        RETURNING id
        "#,
    )
    .bind(event.guild_id as i64)
    .bind(&event_type)
    .bind(severity)
    .bind(event.actor_user_id.map(|id| id as i64))
    .bind(&actor_username)
    .bind(event.channel_id.map(|id| id as i64))
    .bind(&summary)
    .bind(&planned_json)
    .bind(&blocked_reason)
    .fetch_one(pool)
    .await?;

    Ok(id)
}

/// Prune shadow events older than [`SHADOW_EVENT_RETENTION_DAYS`] or beyond
/// [`SHADOW_EVENT_MAX_PER_GUILD`] rows for `guild_id`.
pub async fn prune_shadow_events_for_guild(pool: &PgPool, guild_id: u64) -> sqlx::Result<u64> {
    let cutoff = (Utc::now() - Duration::days(SHADOW_EVENT_RETENTION_DAYS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let age_deleted =
        sqlx::query("DELETE FROM rehearsal_shadow_events WHERE guild_id = $1 AND created_at < $2")
            .bind(guild_id as i64)
            .bind(&cutoff)
            .execute(pool)
            .await?
            .rows_affected();

    let cap_deleted = sqlx::query(
        r#"
        DELETE FROM rehearsal_shadow_events
        WHERE guild_id = $1
          AND (created_at, id) <= (
              SELECT created_at, id FROM rehearsal_shadow_events
              WHERE guild_id = $1
              ORDER BY created_at DESC, id DESC
              OFFSET $2 LIMIT 1
          )
        "#,
    )
    .bind(guild_id as i64)
    .bind(SHADOW_EVENT_MAX_PER_GUILD)
    .execute(pool)
    .await?
    .rows_affected();

    Ok(age_deleted + cap_deleted)
}

pub async fn list_shadow_events(
    pool: &PgPool,
    guild_id: u64,
    filter: &ShadowEventFilter,
) -> sqlx::Result<(Vec<ShadowEventRow>, i64)> {
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);
    let clean_types: Vec<String> = filter
        .event_type
        .as_deref()
        .map(|raw| {
            raw.split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|part| !part.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let clean_sev = filter
        .severity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "blocked" => "circuit_breaker".to_string(),
            other => other.to_string(),
        });
    let clean_q = filter
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", escape_like_pattern(s)));

    let mut count_qb: QueryBuilder<sqlx::Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM rehearsal_shadow_events WHERE guild_id = ");
    count_qb.push_bind(guild_id as i64);
    if !clean_types.is_empty() {
        count_qb.push(" AND event_type = ANY(");
        count_qb.push_bind(clean_types.clone());
        count_qb.push(")");
    }
    if let Some(ref sev) = clean_sev {
        count_qb.push(" AND severity = ");
        count_qb.push_bind(sev.clone());
    }
    if let Some(ref pat) = clean_q {
        count_qb.push(" AND (summary ILIKE ");
        count_qb.push_bind(pat.clone());
        count_qb.push(r" ESCAPE '\' OR COALESCE(actor_username, '') ILIKE ");
        count_qb.push_bind(pat.clone());
        count_qb.push(r" ESCAPE '\' OR COALESCE(blocked_reason, '') ILIKE ");
        count_qb.push_bind(pat.clone());
        count_qb.push(r" ESCAPE '\')");
    }
    let (total,): (i64,) = count_qb.build_query_as().fetch_one(pool).await?;

    let mut rows_qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new(
        r#"
        SELECT
            id, guild_id, event_type, severity, actor_user_id, actor_username,
            channel_id, summary, planned_actions_json, blocked_reason, created_at
        FROM rehearsal_shadow_events
        WHERE guild_id = 
        "#,
    );
    rows_qb.push_bind(guild_id as i64);
    if !clean_types.is_empty() {
        rows_qb.push(" AND event_type = ANY(");
        rows_qb.push_bind(clean_types);
        rows_qb.push(")");
    }
    if let Some(ref sev) = clean_sev {
        rows_qb.push(" AND severity = ");
        rows_qb.push_bind(sev.clone());
    }
    if let Some(ref pat) = clean_q {
        rows_qb.push(" AND (summary ILIKE ");
        rows_qb.push_bind(pat.clone());
        rows_qb.push(r" ESCAPE '\' OR COALESCE(actor_username, '') ILIKE ");
        rows_qb.push_bind(pat.clone());
        rows_qb.push(r" ESCAPE '\' OR COALESCE(blocked_reason, '') ILIKE ");
        rows_qb.push_bind(pat.clone());
        rows_qb.push(r" ESCAPE '\')");
    }
    rows_qb.push(" ORDER BY created_at DESC, id DESC LIMIT ");
    rows_qb.push_bind(limit);
    rows_qb.push(" OFFSET ");
    rows_qb.push_bind(offset);

    let rows: Vec<ShadowEventRow> = rows_qb.build_query_as().fetch_all(pool).await?;
    Ok((rows, total))
}

pub async fn summarize_shadow_events(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<ShadowEventSummary> {
    let now = Utc::now();
    let cutoff_24h = (now - Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let cutoff_72h = (now - Duration::hours(72))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let (total_events, last_24h, last_72h, latest_event_at): (i64, i64, i64, Option<String>) =
        sqlx::query_as(
            r#"
            SELECT
                COUNT(*)::bigint AS total_events,
                COUNT(*) FILTER (WHERE created_at >= $2)::bigint AS last_24h,
                COUNT(*) FILTER (WHERE created_at >= $3)::bigint AS last_72h,
                MAX(created_at) AS latest_event_at
            FROM rehearsal_shadow_events
            WHERE guild_id = $1
            "#,
        )
        .bind(guild_id as i64)
        .bind(&cutoff_24h)
        .bind(&cutoff_72h)
        .fetch_one(pool)
        .await?;

    let type_rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT event_type, COUNT(*)::bigint
        FROM rehearsal_shadow_events
        WHERE guild_id = $1
        GROUP BY event_type
        ORDER BY event_type ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let sev_rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT severity, COUNT(*)::bigint
        FROM rehearsal_shadow_events
        WHERE guild_id = $1
        GROUP BY severity
        ORDER BY severity ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let by_type: BTreeMap<String, i64> = type_rows.into_iter().collect();
    let mut by_severity: BTreeMap<String, i64> = BTreeMap::new();
    for key in ["info", "action", "warning", "circuit_breaker"] {
        by_severity.insert(key.to_string(), 0);
    }
    for (sev, cnt) in sev_rows {
        by_severity.insert(sev, cnt);
    }

    Ok(ShadowEventSummary {
        total_events,
        last_24h,
        last_72h,
        by_type,
        by_severity,
        latest_event_at,
    })
}

pub async fn clear_shadow_events(pool: &PgPool, guild_id: u64) -> sqlx::Result<u64> {
    let res = sqlx::query("DELETE FROM rehearsal_shadow_events WHERE guild_id = $1")
        .bind(guild_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}
