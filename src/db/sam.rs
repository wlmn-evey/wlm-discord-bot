use std::collections::{HashMap, HashSet};

use chrono::{Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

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
    pub is_underutilized: bool,
    pub recorded_at: String,
}

pub async fn upsert_report(pool: &PgPool, report: &UpsertSamReport) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    upsert_report_tx(&mut tx, report).await?;
    tx.commit().await?;
    Ok(())
}

async fn upsert_report_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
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
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 0, $12, $13)
        ON CONFLICT(channel_id) DO UPDATE SET
            guild_id = EXCLUDED.guild_id,
            channel_name = EXCLUDED.channel_name,
            category_name = EXCLUDED.category_name,
            has_topic = EXCLUDED.has_topic,
            has_pinned_messages = EXCLUDED.has_pinned_messages,
            naming_convention_ok = EXCLUDED.naming_convention_ok,
            permissions_ok = EXCLUDED.permissions_ok,
            last_message_at = EXCLUDED.last_message_at,
            message_count_14d = EXCLUDED.message_count_14d,
            is_underutilized = EXCLUDED.is_underutilized,
            moderation_actions_14d = 0,
            health_score = EXCLUDED.health_score,
            updated_at = EXCLUDED.updated_at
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
    .bind(report.health_score)
    .bind(&report.updated_at)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn upsert_reports_batch_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    reports: &[UpsertSamReport],
) -> sqlx::Result<()> {
    if reports.is_empty() {
        return Ok(());
    }

    // Deduplicate by channel_id (last-write-wins, matching sequential upsert semantics) so
    // PostgreSQL `ON CONFLICT (channel_id) DO UPDATE` never receives duplicate conflict keys.
    let mut seen_channels: HashSet<u64> = HashSet::with_capacity(reports.len());
    let mut deduped: Vec<&UpsertSamReport> = Vec::with_capacity(reports.len());
    for report in reports.iter().rev() {
        if seen_channels.insert(report.channel_id) {
            deduped.push(report);
        }
    }
    deduped.reverse();

    let n = deduped.len();
    let mut channel_ids: Vec<i64> = Vec::with_capacity(n);
    let mut guild_ids: Vec<i64> = Vec::with_capacity(n);
    let mut channel_names: Vec<&str> = Vec::with_capacity(n);
    let mut category_names: Vec<&str> = Vec::with_capacity(n);
    let mut has_topics: Vec<bool> = Vec::with_capacity(n);
    let mut has_pinned: Vec<bool> = Vec::with_capacity(n);
    let mut naming_ok: Vec<bool> = Vec::with_capacity(n);
    let mut perms_ok: Vec<bool> = Vec::with_capacity(n);
    let mut last_messages: Vec<Option<&str>> = Vec::with_capacity(n);
    let mut message_counts: Vec<i64> = Vec::with_capacity(n);
    let mut underutilized: Vec<bool> = Vec::with_capacity(n);
    let mut health_scores: Vec<i64> = Vec::with_capacity(n);
    let mut updated_ats: Vec<&str> = Vec::with_capacity(n);

    for r in deduped {
        channel_ids.push(r.channel_id as i64);
        guild_ids.push(r.guild_id as i64);
        channel_names.push(r.channel_name.as_str());
        category_names.push(r.category_name.as_str());
        has_topics.push(r.has_topic);
        has_pinned.push(r.has_pinned_messages);
        naming_ok.push(r.naming_convention_ok);
        perms_ok.push(r.permissions_ok);
        last_messages.push(r.last_message_at.as_deref());
        message_counts.push(r.message_count_14d);
        underutilized.push(r.is_underutilized);
        health_scores.push(r.health_score);
        updated_ats.push(r.updated_at.as_str());
    }

    sqlx::query(
        r#"
        INSERT INTO sam_reports (
            channel_id, guild_id, channel_name, category_name,
            has_topic, has_pinned_messages, naming_convention_ok, permissions_ok,
            last_message_at, message_count_14d, is_underutilized,
            moderation_actions_14d, health_score, updated_at
        )
        SELECT
            u.channel_id, u.guild_id, u.channel_name, u.category_name,
            u.has_topic, u.has_pinned_messages, u.naming_convention_ok, u.permissions_ok,
            u.last_message_at, u.message_count_14d, u.is_underutilized,
            0, u.health_score, u.updated_at
        FROM UNNEST(
            $1::bigint[], $2::bigint[], $3::text[], $4::text[],
            $5::boolean[], $6::boolean[], $7::boolean[], $8::boolean[],
            $9::text[], $10::bigint[], $11::boolean[], $12::bigint[], $13::text[]
        ) AS u(
            channel_id, guild_id, channel_name, category_name,
            has_topic, has_pinned_messages, naming_convention_ok, permissions_ok,
            last_message_at, message_count_14d, is_underutilized, health_score, updated_at
        )
        ON CONFLICT(channel_id) DO UPDATE SET
            guild_id = EXCLUDED.guild_id,
            channel_name = EXCLUDED.channel_name,
            category_name = EXCLUDED.category_name,
            has_topic = EXCLUDED.has_topic,
            has_pinned_messages = EXCLUDED.has_pinned_messages,
            naming_convention_ok = EXCLUDED.naming_convention_ok,
            permissions_ok = EXCLUDED.permissions_ok,
            last_message_at = EXCLUDED.last_message_at,
            message_count_14d = EXCLUDED.message_count_14d,
            is_underutilized = EXCLUDED.is_underutilized,
            moderation_actions_14d = 0,
            health_score = EXCLUDED.health_score,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(&channel_ids)
    .bind(&guild_ids)
    .bind(&channel_names)
    .bind(&category_names)
    .bind(&has_topics)
    .bind(&has_pinned)
    .bind(&naming_ok)
    .bind(&perms_ok)
    .bind(&last_messages)
    .bind(&message_counts)
    .bind(&underutilized)
    .bind(&health_scores)
    .bind(&updated_ats)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn list_reports_exec(
    executor: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
    guild_id: u64,
) -> sqlx::Result<Vec<SamChannelReport>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            guild_id,
            channel_name,
            category_name,
            has_topic,
            has_pinned_messages,
            naming_convention_ok,
            permissions_ok,
            last_message_at,
            message_count_14d,
            is_underutilized,
            health_score,
            updated_at
        FROM sam_reports
        WHERE guild_id = $1
        ORDER BY health_score ASC, channel_name ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(executor)
    .await
}

pub async fn list_reports(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<SamChannelReport>> {
    list_reports_exec(pool, guild_id).await
}

/// Fetch the latest SAM health report for a single channel in a guild.
pub async fn get_report_by_channel(
    pool: &PgPool,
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
            has_topic,
            has_pinned_messages,
            naming_convention_ok,
            permissions_ok,
            last_message_at,
            message_count_14d,
            is_underutilized,
            health_score,
            updated_at
        FROM sam_reports
        WHERE guild_id = $1 AND channel_id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_stale_channels(
    pool: &PgPool,
    guild_id: u64,
    active_channel_ids: &[u64],
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    delete_stale_channels_tx(&mut tx, guild_id, active_channel_ids).await?;
    tx.commit().await?;
    Ok(())
}

async fn delete_stale_channels_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: u64,
    active_channel_ids: &[u64],
) -> sqlx::Result<()> {
    let active_unique: Vec<i64> = active_channel_ids
        .iter()
        .copied()
        .collect::<HashSet<u64>>()
        .into_iter()
        .map(|id| id as i64)
        .collect();

    if active_unique.is_empty() {
        sqlx::query("DELETE FROM sam_reports WHERE guild_id = $1")
            .bind(guild_id as i64)
            .execute(&mut **tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM sam_reports WHERE guild_id = $1 AND NOT (channel_id = ANY($2))")
            .bind(guild_id as i64)
            .bind(&active_unique)
            .execute(&mut **tx)
            .await?;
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
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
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
        VALUES ($1, $2, $3, $4, $5, $6)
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

    if !reports.is_empty() {
        let n = reports.len();
        let mut channel_ids: Vec<i64> = Vec::with_capacity(n);
        let mut channel_names: Vec<&str> = Vec::with_capacity(n);
        let mut category_names: Vec<&str> = Vec::with_capacity(n);
        let mut health_scores: Vec<i64> = Vec::with_capacity(n);
        let mut message_counts: Vec<i64> = Vec::with_capacity(n);
        let mut underutilized: Vec<bool> = Vec::with_capacity(n);

        for r in reports {
            channel_ids.push(r.channel_id);
            channel_names.push(r.channel_name.as_str());
            category_names.push(r.category_name.as_str());
            health_scores.push(r.health_score);
            message_counts.push(r.message_count_14d);
            underutilized.push(r.is_underutilized);
        }

        sqlx::query(
            r#"
            INSERT INTO sam_report_history (
                run_id, guild_id, channel_id, channel_name, category_name,
                health_score, message_count_14d, moderation_actions_14d,
                is_underutilized, recorded_at
            )
            SELECT
                $1, $2, u.channel_id, u.channel_name, u.category_name,
                u.health_score, u.message_count_14d, 0,
                u.is_underutilized, $3
            FROM UNNEST(
                $4::bigint[], $5::text[], $6::text[], $7::bigint[], $8::bigint[], $9::boolean[]
            ) AS u(
                channel_id, channel_name, category_name,
                health_score, message_count_14d, is_underutilized
            )
            "#,
        )
        .bind(run.id)
        .bind(guild_id as i64)
        .bind(&now_str)
        .bind(&channel_ids)
        .bind(&channel_names)
        .bind(&category_names)
        .bind(&health_scores)
        .bind(&message_counts)
        .bind(&underutilized)
        .execute(&mut **tx)
        .await?;
    }

    let cutoff = (Utc::now() - Duration::days(retention_days.clamp(1, 3650)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("DELETE FROM sam_appraisal_runs WHERE guild_id = $1 AND created_at < $2")
        .bind(guild_id as i64)
        .bind(&cutoff)
        .execute(&mut **tx)
        .await?;

    Ok(run)
}

/// Atomically apply freshly fetched channel reports, remove stale/excluded channels,
/// snapshot the complete resulting guild view into `sam_appraisal_runs` + `sam_report_history`,
/// and prune runs older than `retention_days` in a single PostgreSQL transaction.
pub async fn commit_appraisal_run(
    pool: &PgPool,
    guild_id: u64,
    triggered_by: &str,
    upserts: &[UpsertSamReport],
    active_channel_ids: &[u64],
    retention_days: i64,
) -> sqlx::Result<(Vec<SamChannelReport>, SamAppraisalRun)> {
    let mut tx = pool.begin().await?;
    upsert_reports_batch_tx(&mut tx, upserts).await?;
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
    pool: &PgPool,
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
pub async fn count_appraisal_runs(pool: &PgPool, guild_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM sam_appraisal_runs WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

/// List recent server-wide SAM appraisal runs (newest first).
pub async fn list_appraisal_runs(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<SamAppraisalRun>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at
        FROM sam_appraisal_runs
        WHERE guild_id = $1
        ORDER BY created_at DESC, id DESC
        LIMIT $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit.clamp(1, 365))
    .fetch_all(pool)
    .await
}

/// List historical health score points for a single channel (newest first).
pub async fn list_channel_history(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<SamHistoryPoint>> {
    sqlx::query_as(
        r#"
        SELECT
            id, run_id, channel_id, channel_name, category_name,
            health_score, message_count_14d,
            is_underutilized,
            recorded_at
        FROM sam_report_history
        WHERE guild_id = $1 AND channel_id = $2
        ORDER BY recorded_at DESC, id DESC
        LIMIT $3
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
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, i64>> {
    let prev_run: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM sam_appraisal_runs
        WHERE guild_id = $1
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
        sqlx::query_as("SELECT channel_id, health_score FROM sam_report_history WHERE run_id = $1")
            .bind(run_id)
            .fetch_all(pool)
            .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(cid, score)| serde_snowflake::from_db_id(cid).map(|nz| (nz.get(), score)))
        .collect())
}

/// Immediately prune a single channel from `sam_reports`.
pub async fn delete_channel_report(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM sam_reports WHERE guild_id = $1 AND channel_id = $2")
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Load each channel's baseline health score from roughly `days` ago.
pub async fn baseline_channel_scores_days_ago(
    pool: &PgPool,
    guild_id: u64,
    days: i64,
) -> sqlx::Result<HashMap<u64, i64>> {
    let target_cutoff = (Utc::now() - Duration::days(days.max(1)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let run_id: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id FROM sam_appraisal_runs
        WHERE guild_id = $1 AND created_at <= $2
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
                WHERE guild_id = $1 AND created_at <= $2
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
        sqlx::query_as("SELECT channel_id, health_score FROM sam_report_history WHERE run_id = $1")
            .bind(rid)
            .fetch_all(pool)
            .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(cid, score)| serde_snowflake::from_db_id(cid).map(|nz| (nz.get(), score)))
        .collect())
}
