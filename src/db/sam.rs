use std::collections::HashMap;

use chrono::{Duration, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::serde_snowflake::{self, truncate_chars};

/// Default retention window (days) for historical SAM appraisal snapshots.
pub const DEFAULT_HISTORY_RETENTION_DAYS: i64 = 180;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SamChannelReport {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub channel_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub channel_name: String,
    pub category_name: String,
    pub has_topic: bool,
    pub has_pinned_messages: bool,
    pub naming_convention_ok: bool,
    pub permissions_ok: bool,
    pub last_message_at: Option<String>,
    pub message_count_14d: i64,
    pub is_underutilized: bool,
    pub moderation_actions_14d: i64,
    pub health_score: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct UpsertSamReport {
    pub channel_id: u64,
    pub guild_id: u64,
    pub channel_name: String,
    pub category_name: String,
    pub has_topic: bool,
    pub has_pinned_messages: bool,
    pub naming_convention_ok: bool,
    pub permissions_ok: bool,
    pub last_message_at: Option<String>,
    pub message_count_14d: i64,
    pub is_underutilized: bool,
    pub moderation_actions_14d: i64,
    pub health_score: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SamAppraisalRun {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub channel_count: i64,
    pub avg_score: f64,
    pub underutilized_count: i64,
    pub triggered_by: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SamHistoryPoint {
    pub id: i64,
    pub run_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub channel_id: i64,
    pub channel_name: String,
    pub category_name: String,
    pub health_score: i64,
    pub message_count_14d: i64,
    pub moderation_actions_14d: i64,
    pub is_underutilized: bool,
    pub recorded_at: String,
}

pub async fn upsert_report(pool: &SqlitePool, report: &UpsertSamReport) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    upsert_report_tx(&mut tx, report).await?;
    tx.commit().await?;
    Ok(())
}

async fn upsert_report_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    report: &UpsertSamReport,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO sam_reports (
            channel_id, guild_id, channel_name, category_name,
            has_topic, has_pinned_messages, naming_convention_ok, permissions_ok,
            last_message_at, message_count_14d, is_underutilized,
            moderation_actions_14d, health_score, updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(channel_id) DO UPDATE SET
            guild_id = excluded.guild_id,
            channel_name = excluded.channel_name,
            category_name = excluded.category_name,
            has_topic = excluded.has_topic,
            has_pinned_messages = excluded.has_pinned_messages,
            naming_convention_ok = excluded.naming_convention_ok,
            permissions_ok = excluded.permissions_ok,
            last_message_at = excluded.last_message_at,
            message_count_14d = excluded.message_count_14d,
            is_underutilized = excluded.is_underutilized,
            moderation_actions_14d = excluded.moderation_actions_14d,
            health_score = excluded.health_score,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(report.channel_id as i64)
    .bind(report.guild_id as i64)
    .bind(&report.channel_name)
    .bind(&report.category_name)
    .bind(report.has_topic)
    .bind(report.has_pinned_messages)
    .bind(report.naming_convention_ok)
    .bind(report.permissions_ok)
    .bind(&report.last_message_at)
    .bind(report.message_count_14d)
    .bind(report.is_underutilized)
    .bind(report.moderation_actions_14d)
    .bind(report.health_score)
    .bind(&report.updated_at)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn list_reports_exec(
    executor: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
    guild_id: u64,
) -> sqlx::Result<Vec<SamChannelReport>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            guild_id,
            channel_name,
            category_name,
            CAST(has_topic AS BOOLEAN) AS has_topic,
            CAST(has_pinned_messages AS BOOLEAN) AS has_pinned_messages,
            CAST(naming_convention_ok AS BOOLEAN) AS naming_convention_ok,
            CAST(permissions_ok AS BOOLEAN) AS permissions_ok,
            last_message_at,
            message_count_14d,
            CAST(is_underutilized AS BOOLEAN) AS is_underutilized,
            moderation_actions_14d,
            health_score,
            updated_at
        FROM sam_reports
        WHERE guild_id = ?
        ORDER BY health_score ASC, channel_name ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(executor)
    .await
}

pub async fn list_reports(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<Vec<SamChannelReport>> {
    list_reports_exec(pool, guild_id).await
}

/// Fetch the latest SAM health report for a single channel in a guild.
pub async fn get_report_by_channel(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<Option<SamChannelReport>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            guild_id,
            channel_name,
            category_name,
            CAST(has_topic AS BOOLEAN) AS has_topic,
            CAST(has_pinned_messages AS BOOLEAN) AS has_pinned_messages,
            CAST(naming_convention_ok AS BOOLEAN) AS naming_convention_ok,
            CAST(permissions_ok AS BOOLEAN) AS permissions_ok,
            last_message_at,
            message_count_14d,
            CAST(is_underutilized AS BOOLEAN) AS is_underutilized,
            moderation_actions_14d,
            health_score,
            updated_at
        FROM sam_reports
        WHERE guild_id = ? AND channel_id = ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_stale_channels(
    pool: &SqlitePool,
    guild_id: u64,
    active_channel_ids: &[u64],
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    delete_stale_channels_tx(&mut tx, guild_id, active_channel_ids).await?;
    tx.commit().await?;
    Ok(())
}

async fn delete_stale_channels_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    guild_id: u64,
    active_channel_ids: &[u64],
) -> sqlx::Result<()> {
    let existing = list_reports_exec(&mut **tx, guild_id).await?;
    for row in existing {
        if !active_channel_ids.contains(&(row.channel_id as u64)) {
            sqlx::query("DELETE FROM sam_reports WHERE guild_id = ? AND channel_id = ?")
                .bind(guild_id as i64)
                .bind(row.channel_id)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

fn sanitize_triggered_by(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        truncate_chars(trimmed, 100)
    }
}

async fn insert_appraisal_run_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    guild_id: u64,
    triggered_by: &str,
    reports: &[SamChannelReport],
    retention_days: i64,
) -> sqlx::Result<SamAppraisalRun> {
    let safe_trigger = sanitize_triggered_by(triggered_by);
    let channel_count = reports.len() as i64;
    let avg_score = if reports.is_empty() {
        0.0
    } else {
        let sum: i64 = reports.iter().map(|r| r.health_score).sum();
        ((sum as f64 / reports.len() as f64) * 10.0).round() / 10.0
    };
    let underutilized_count = reports.iter().filter(|r| r.is_underutilized).count() as i64;
    let now_str = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let run: SamAppraisalRun = sqlx::query_as(
        r#"
        INSERT INTO sam_appraisal_runs (
            guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at
        )
        VALUES (?, ?, ?, ?, ?, ?)
        RETURNING id, guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_count)
    .bind(avg_score)
    .bind(underutilized_count)
    .bind(&safe_trigger)
    .bind(&now_str)
    .fetch_one(&mut **tx)
    .await?;

    for r in reports {
        sqlx::query(
            r#"
            INSERT INTO sam_report_history (
                run_id, guild_id, channel_id, channel_name, category_name,
                health_score, message_count_14d, moderation_actions_14d,
                is_underutilized, recorded_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(run.id)
        .bind(guild_id as i64)
        .bind(r.channel_id)
        .bind(&r.channel_name)
        .bind(&r.category_name)
        .bind(r.health_score)
        .bind(r.message_count_14d)
        .bind(r.moderation_actions_14d)
        .bind(r.is_underutilized)
        .bind(&now_str)
        .execute(&mut **tx)
        .await?;
    }

    let cutoff = (Utc::now() - Duration::days(retention_days.clamp(1, 3650)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("DELETE FROM sam_appraisal_runs WHERE guild_id = ? AND created_at < ?")
        .bind(guild_id as i64)
        .bind(&cutoff)
        .execute(&mut **tx)
        .await?;

    Ok(run)
}

/// Atomically apply freshly fetched channel reports, remove stale/excluded channels,
/// snapshot the complete resulting guild view into `sam_appraisal_runs` + `sam_report_history`,
/// and prune runs older than `retention_days` in a single SQLite transaction.
pub async fn commit_appraisal_run(
    pool: &SqlitePool,
    guild_id: u64,
    triggered_by: &str,
    upserts: &[UpsertSamReport],
    active_channel_ids: &[u64],
    retention_days: i64,
) -> sqlx::Result<(Vec<SamChannelReport>, SamAppraisalRun)> {
    let mut tx = pool.begin().await?;
    for report in upserts {
        upsert_report_tx(&mut tx, report).await?;
    }
    delete_stale_channels_tx(&mut tx, guild_id, active_channel_ids).await?;
    let current_reports = list_reports_exec(&mut *tx, guild_id).await?;
    let run = insert_appraisal_run_tx(
        &mut tx,
        guild_id,
        triggered_by,
        &current_reports,
        retention_days,
    )
    .await?;
    tx.commit().await?;
    Ok((current_reports, run))
}

/// Atomically persist a full SAM appraisal run + per-channel history snapshots and prune
/// snapshots older than `retention_days` (cascading to `sam_report_history`).
pub async fn record_appraisal_run(
    pool: &SqlitePool,
    guild_id: u64,
    triggered_by: &str,
    reports: &[UpsertSamReport],
    retention_days: i64,
) -> sqlx::Result<SamAppraisalRun> {
    let projected: Vec<SamChannelReport> = reports
        .iter()
        .map(|r| SamChannelReport {
            channel_id: r.channel_id as i64,
            guild_id: r.guild_id as i64,
            channel_name: r.channel_name.clone(),
            category_name: r.category_name.clone(),
            has_topic: r.has_topic,
            has_pinned_messages: r.has_pinned_messages,
            naming_convention_ok: r.naming_convention_ok,
            permissions_ok: r.permissions_ok,
            last_message_at: r.last_message_at.clone(),
            message_count_14d: r.message_count_14d,
            is_underutilized: r.is_underutilized,
            moderation_actions_14d: r.moderation_actions_14d,
            health_score: r.health_score,
            updated_at: r.updated_at.clone(),
        })
        .collect();
    let mut tx = pool.begin().await?;
    let run = insert_appraisal_run_tx(&mut tx, guild_id, triggered_by, &projected, retention_days)
        .await?;
    tx.commit().await?;
    Ok(run)
}

/// Count how many historical SAM appraisal runs are currently stored for a guild.
pub async fn count_appraisal_runs(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM sam_appraisal_runs WHERE guild_id = ?")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

/// List recent server-wide SAM appraisal runs (newest first).
pub async fn list_appraisal_runs(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<SamAppraisalRun>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at
        FROM sam_appraisal_runs
        WHERE guild_id = ?
        ORDER BY created_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit.clamp(1, 365))
    .fetch_all(pool)
    .await
}

/// List historical health score points for a single channel (newest first).
pub async fn list_channel_history(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<SamHistoryPoint>> {
    sqlx::query_as(
        r#"
        SELECT
            id, run_id, channel_id, channel_name, category_name,
            health_score, message_count_14d, moderation_actions_14d,
            CAST(is_underutilized AS BOOLEAN) AS is_underutilized,
            recorded_at
        FROM sam_report_history
        WHERE guild_id = ? AND channel_id = ?
        ORDER BY recorded_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(limit.clamp(1, 365))
    .fetch_all(pool)
    .await
}

/// Load each channel's score from the second-most-recent appraisal run so callers can compute
/// `score_delta = current_score - previous_score`.
pub async fn previous_channel_scores(
    pool: &SqlitePool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, i64>> {
    let prev_run: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM sam_appraisal_runs
        WHERE guild_id = ?
        ORDER BY created_at DESC, id DESC
        LIMIT 1 OFFSET 1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    let Some((run_id,)) = prev_run else {
        return Ok(HashMap::new());
    };

    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT channel_id, health_score FROM sam_report_history WHERE run_id = ?")
            .bind(run_id)
            .fetch_all(pool)
            .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(cid, score)| serde_snowflake::from_db_id(cid).map(|nz| (nz.get(), score)))
        .collect())
}

/// Immediately prune a single channel from `sam_reports` (used when an admin excludes a channel
/// inline from `/sam-report` or `/sam-channel`).
pub async fn delete_channel_report(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM sam_reports WHERE guild_id = ? AND channel_id = ?")
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Load each channel's baseline health score from roughly `days` ago (picking the most recent run
/// at or before `now - days`, or falling back to the oldest run older than 24h when the server
/// has fewer than `days` of history).
pub async fn baseline_channel_scores_days_ago(
    pool: &SqlitePool,
    guild_id: u64,
    days: i64,
) -> sqlx::Result<HashMap<u64, i64>> {
    let target_cutoff = (Utc::now() - Duration::days(days.max(1)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let run_id: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM sam_appraisal_runs
        WHERE guild_id = ? AND created_at <= ?
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(&target_cutoff)
    .fetch_optional(pool)
    .await?;

    let chosen_run_id = match run_id {
        Some((id,)) => Some(id),
        None => {
            let min_age = (Utc::now() - Duration::hours(24))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string();
            let fallback: Option<(i64,)> = sqlx::query_as(
                r#"
                SELECT id FROM sam_appraisal_runs
                WHERE guild_id = ? AND created_at <= ?
                ORDER BY created_at ASC, id ASC
                LIMIT 1
                "#,
            )
            .bind(guild_id as i64)
            .bind(&min_age)
            .fetch_optional(pool)
            .await?;
            fallback.map(|(id,)| id)
        }
    };

    let Some(rid) = chosen_run_id else {
        return Ok(HashMap::new());
    };

    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT channel_id, health_score FROM sam_report_history WHERE run_id = ?")
            .bind(rid)
            .fetch_all(pool)
            .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(cid, score)| serde_snowflake::from_db_id(cid).map(|nz| (nz.get(), score)))
        .collect())
}
