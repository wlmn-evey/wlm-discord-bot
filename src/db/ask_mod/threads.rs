use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::serde_snowflake::truncate_chars;

use super::{
    AskModCounts, AskModError, AskModFilter, AskModMessageRow, AskModResult, AskModSettingsRow,
    AskModThreadRow, INTERNAL_NOTE_MAX_LEN, MESSAGE_MAX_LEN, MESSAGE_MIN_LEN, NewAskModInquiry,
    NewAskModMessage, REPLY_MAX_LEN, SEARCH_QUERY_MAX_LEN, SUBJECT_MAX_LEN, SUBJECT_MIN_LEN,
    SUMMARY_MAX_LEN, is_active_status, is_valid_topic, settings,
};

macro_rules! inquiry_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT id, guild_id, author_id, topic, subject, initial_message, status, ",
            "parent_channel_id, thread_id, starter_message_id, ",
            "staff_alert_channel_id, staff_alert_message_id, ",
            "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
            "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
            "sla_delivery_status, sla_reminded_at, created_at, updated_at ",
            "FROM ask_mod_threads ",
            $suffix
        )
    };
}

pub fn validate_inquiry_fields(
    topic: &str,
    subject: &str,
    initial_message: &str,
) -> AskModResult<(String, String, String)> {
    let clean_topic = topic.trim().to_ascii_lowercase();
    if !is_valid_topic(&clean_topic) {
        return Err(AskModError::Validation(
            "Please select a valid question topic.".to_string(),
        ));
    }

    let clean_subject = subject.trim();
    let subj_len = clean_subject.chars().count();
    if !(SUBJECT_MIN_LEN..=SUBJECT_MAX_LEN).contains(&subj_len) {
        return Err(AskModError::Validation(format!(
            "Subject must be between {SUBJECT_MIN_LEN} and {SUBJECT_MAX_LEN} characters."
        )));
    }

    let clean_msg = initial_message.trim();
    let msg_len = clean_msg.chars().count();
    if !(MESSAGE_MIN_LEN..=MESSAGE_MAX_LEN).contains(&msg_len) {
        return Err(AskModError::Validation(format!(
            "Question details must be between {MESSAGE_MIN_LEN} and {MESSAGE_MAX_LEN} characters."
        )));
    }

    Ok((
        clean_topic,
        clean_subject.to_string(),
        clean_msg.to_string(),
    ))
}

/// Pre-flight guard called BEFORE creating a Discord private thread so we never orphan threads
/// when the feature is disabled, unconfigured, or the member is at their open/cooldown limit.
pub async fn check_can_open_inquiry(
    pool: &PgPool,
    guild_id: u64,
    author_id: u64,
) -> AskModResult<AskModSettingsRow> {
    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(AskModError::Forbidden(
            "Ask a Mod is currently paused by server staff.".to_string(),
        ));
    }
    if cfg.parent_channel_id.is_none() {
        return Err(AskModError::Conflict(
            "Ask a Mod hasn't been configured with a host channel yet. Please let an admin know!"
                .to_string(),
        ));
    }

    let (open_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM ask_mod_threads
        WHERE guild_id = $1
          AND author_id = $2
          AND status IN ('open', 'claimed')
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .fetch_one(pool)
    .await?;

    if open_count >= cfg.max_open_per_user {
        return Err(AskModError::RateLimited(format!(
            "You already have {open_count} open Ask a Mod {} (limit: {}). Please use your existing thread or close it first.",
            if open_count == 1 { "thread" } else { "threads" },
            cfg.max_open_per_user
        )));
    }

    if cfg.cooldown_minutes > 0 {
        let last_created: Option<(String,)> = sqlx::query_as(
            r#"
            SELECT created_at
            FROM ask_mod_threads
            WHERE guild_id = $1 AND author_id = $2
            ORDER BY created_at DESC, id DESC
            LIMIT 1
            "#,
        )
        .bind(guild_id as i64)
        .bind(author_id as i64)
        .fetch_optional(pool)
        .await?;

        if let Some((ts_str,)) = last_created
            && let Ok(parsed) = DateTime::parse_from_rfc3339(&ts_str)
        {
            let elapsed = Utc::now().signed_duration_since(parsed.with_timezone(&Utc));
            let cooldown = Duration::minutes(cfg.cooldown_minutes);
            if elapsed < cooldown {
                let remaining_mins = (cooldown - elapsed).num_minutes().max(1);
                return Err(AskModError::RateLimited(format!(
                    "Please wait about {remaining_mins} more minute{} before opening another Ask a Mod thread.",
                    if remaining_mins == 1 { "" } else { "s" }
                )));
            }
        }
    }

    Ok(cfg)
}

pub async fn get_inquiry(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
) -> AskModResult<Option<AskModThreadRow>> {
    let row: Option<AskModThreadRow> =
        sqlx::query_as(inquiry_select_sql!("WHERE guild_id = $1 AND id = $2"))
            .bind(guild_id as i64)
            .bind(inquiry_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn get_inquiry_by_thread(
    pool: &PgPool,
    guild_id: u64,
    thread_id: u64,
) -> AskModResult<Option<AskModThreadRow>> {
    let row: Option<AskModThreadRow> = sqlx::query_as(inquiry_select_sql!(
        "WHERE guild_id = $1 AND thread_id = $2"
    ))
    .bind(guild_id as i64)
    .bind(thread_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn is_inquiry_thread(pool: &PgPool, guild_id: u64, thread_id: u64) -> AskModResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ask_mod_threads WHERE guild_id = $1 AND thread_id = $2)",
    )
    .bind(guild_id as i64)
    .bind(thread_id as i64)
    .fetch_one(pool)
    .await?)
}

macro_rules! awaiting_staff_sql {
    () => {
        "(last_staff_reply_at IS NULL \
        OR last_message_at > last_staff_reply_at \
        OR (last_message_at = last_staff_reply_at AND EXISTS ( \
            SELECT 1 FROM ask_mod_messages m \
            WHERE m.inquiry_id = ask_mod_threads.id \
              AND m.id = (SELECT MAX(m2.id) FROM ask_mod_messages m2 WHERE m2.inquiry_id = ask_mod_threads.id) \
              AND NOT m.is_staff \
        )))"
    };
}

/// Exact SQL predicate for whether an active Ask a Mod inquiry is awaiting a staff reply,
/// including a deterministic tie-breaker when a member replies within the same UTC second
/// as a staff reply.
const AWAITING_STAFF_SQL: &str = awaiting_staff_sql!();

/// A question that a member is waiting on staff to answer.
#[derive(Debug, sqlx::FromRow)]
pub struct AwaitingInquiry {
    pub id: i64,
    pub author_id: i64,
    pub claimed_by: Option<i64>,
    /// When they wrote the first thing that hasn't been answered yet.
    pub waiting_since: String,
}

/// Every open question where staff didn't have the last word.
pub async fn inquiries_awaiting_staff(
    pool: &PgPool,
    guild_id: u64,
) -> AskModResult<Vec<AwaitingInquiry>> {
    let rows = sqlx::query_as(concat!(
        "SELECT id, author_id, claimed_by, ",
        "  CASE WHEN last_staff_reply_at IS NULL THEN created_at ",
        "  ELSE COALESCE(( ",
        "    SELECT MIN(m.created_at) FROM ask_mod_messages m ",
        "    WHERE m.inquiry_id = ask_mod_threads.id AND NOT m.is_staff AND m.id > ( ",
        "      SELECT COALESCE(MAX(s.id), 0) FROM ask_mod_messages s ",
        "      WHERE s.inquiry_id = ask_mod_threads.id AND s.is_staff ",
        "    ) ",
        "  ), last_message_at) END AS waiting_since ",
        "FROM ask_mod_threads ",
        "WHERE guild_id = $1 AND status IN ('open', 'claimed') AND ",
        awaiting_staff_sql!()
    ))
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Returns `true` if the most recently recorded message in `inquiry_id` was NOT from staff.
pub async fn is_latest_message_non_staff(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
) -> AskModResult<bool> {
    let row: Option<(bool,)> = sqlx::query_as(
        r#"
        SELECT is_staff
        FROM ask_mod_messages
        WHERE guild_id = $1 AND inquiry_id = $2
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_none_or(|(is_staff,)| !is_staff))
}

pub async fn create_inquiry(
    pool: &PgPool,
    new: &NewAskModInquiry<'_>,
) -> AskModResult<AskModThreadRow> {
    let (clean_topic, clean_subject, clean_message) =
        validate_inquiry_fields(new.topic, new.subject, new.initial_message)?;
    let clean_author_name = truncate_chars(new.author_name.trim(), 100);
    let author_name = if clean_author_name.is_empty() {
        format!("User {}", new.author_id)
    } else {
        clean_author_name
    };

    let cfg = settings::get_settings(pool, new.guild_id).await?;
    if !cfg.enabled {
        return Err(AskModError::Forbidden(
            "Ask a Mod is currently paused by server staff.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    crate::db::privacy::erasure::lock_member_privacy(&mut tx, new.author_id).await?;

    // Serialize inquiry creation per (guild, author) so concurrent requests cannot bypass limits.
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind((new.guild_id & 0x7fff_ffff) as i32)
        .bind((new.author_id & 0x7fff_ffff) as i32)
        .execute(&mut *tx)
        .await?;

    let (open_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM ask_mod_threads
        WHERE guild_id = $1
          AND author_id = $2
          AND status IN ('open', 'claimed')
        "#,
    )
    .bind(new.guild_id as i64)
    .bind(new.author_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if open_count >= cfg.max_open_per_user {
        return Err(AskModError::RateLimited(format!(
            "You already have {open_count} open Ask a Mod {} (limit: {}). Please use your existing thread or close it first.",
            if open_count == 1 { "thread" } else { "threads" },
            cfg.max_open_per_user
        )));
    }

    if cfg.cooldown_minutes > 0 {
        let last_created: Option<(String,)> = sqlx::query_as(
            r#"
            SELECT created_at
            FROM ask_mod_threads
            WHERE guild_id = $1 AND author_id = $2
            ORDER BY created_at DESC, id DESC
            LIMIT 1
            "#,
        )
        .bind(new.guild_id as i64)
        .bind(new.author_id as i64)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some((ts_str,)) = last_created
            && let Ok(parsed) = DateTime::parse_from_rfc3339(&ts_str)
        {
            let elapsed = Utc::now().signed_duration_since(parsed.with_timezone(&Utc));
            let cooldown = Duration::minutes(cfg.cooldown_minutes);
            if elapsed < cooldown {
                let remaining_mins = (cooldown - elapsed).num_minutes().max(1);
                return Err(AskModError::RateLimited(format!(
                    "Please wait about {remaining_mins} more minute{} before opening another Ask a Mod thread.",
                    if remaining_mins == 1 { "" } else { "s" }
                )));
            }
        }
    }

    let (id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO ask_mod_threads (
            guild_id, author_id, topic, subject, initial_message, status,
            parent_channel_id, thread_id, starter_message_id,
            message_count, last_message_at, last_message_by
        )
        VALUES ($1, $2, $3, $4, $5, 'open', $6, $7, $8, 1, utc_now_iso(), $2)
        RETURNING id
        "#,
    )
    .bind(new.guild_id as i64)
    .bind(new.author_id as i64)
    .bind(&clean_topic)
    .bind(&clean_subject)
    .bind(&clean_message)
    .bind(new.parent_channel_id as i64)
    .bind(new.thread_id as i64)
    .bind(new.starter_message_id.map(|v| v as i64))
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO ask_mod_messages (
            inquiry_id, guild_id, discord_message_id, author_id, author_name,
            is_staff, via_dashboard, content, attachments_json
        )
        VALUES ($1, $2, NULL, $3, $4, FALSE, FALSE, $5, '[]')
        "#,
    )
    .bind(id)
    .bind(new.guild_id as i64)
    .bind(new.author_id as i64)
    .bind(&author_name)
    .bind(&clean_message)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_inquiry(pool, new.guild_id, id)
        .await?
        .ok_or_else(|| AskModError::Database("Inserted Ask a Mod thread disappeared.".to_string()))
}

fn push_filter_clauses(qb: &mut QueryBuilder<Postgres>, guild_id: u64, filter: &AskModFilter<'_>) {
    qb.push(" WHERE guild_id = ").push_bind(guild_id as i64);

    if let Some(status) = filter.status.map(str::trim).filter(|s| !s.is_empty()) {
        match status {
            "active" => {
                qb.push(" AND status IN ('open', 'claimed')");
            }
            "closed_all" => {
                qb.push(" AND status IN ('resolved', 'closed')");
            }
            "awaiting_staff" => {
                qb.push(" AND status IN ('open', 'claimed') AND ")
                    .push(AWAITING_STAFF_SQL);
            }
            other => {
                qb.push(" AND status = ").push_bind(other.to_string());
            }
        }
    }

    if let Some(topic) = filter.topic.map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND topic = ").push_bind(topic.to_string());
    }

    if let Some(uid) = filter.author_id {
        qb.push(" AND author_id = ").push_bind(uid as i64);
    }

    if let Some(cid) = filter.claimed_by {
        qb.push(" AND claimed_by = ").push_bind(cid as i64);
    }

    if let Some(raw_q) = filter.search.map(str::trim).filter(|s| !s.is_empty()) {
        let bounded = truncate_chars(raw_q, SEARCH_QUERY_MAX_LEN);
        let escaped = crate::db::escape_like_pattern(&bounded);
        let like = format!("%{escaped}%");
        if let Some(id_num) = bounded
            .strip_prefix('#')
            .unwrap_or(&bounded)
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
        {
            qb.push(" AND (id = ")
                .push_bind(id_num)
                .push(" OR subject ILIKE ")
                .push_bind(like.clone())
                .push(" ESCAPE '\\' OR initial_message ILIKE ")
                .push_bind(like)
                .push(" ESCAPE '\\')");
        } else {
            qb.push(" AND (to_tsvector('english', subject || ' ' || initial_message) @@ plainto_tsquery('english', ")
                .push_bind(bounded)
                .push(") OR subject ILIKE ")
                .push_bind(like.clone())
                .push(" ESCAPE '\\' OR initial_message ILIKE ")
                .push_bind(like)
                .push(" ESCAPE '\\')");
        }
    }
}

pub async fn list_inquiries(
    pool: &PgPool,
    guild_id: u64,
    filter: &AskModFilter<'_>,
) -> AskModResult<(Vec<AskModThreadRow>, i64)> {
    let limit = filter.limit.clamp(1, 100);
    let offset = filter.offset.max(0);

    let mut count_qb: QueryBuilder<Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM ask_mod_threads");
    push_filter_clauses(&mut count_qb, guild_id, filter);
    let (total,): (i64,) = count_qb.build_query_as().fetch_one(pool).await?;

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(inquiry_select_sql!(""));
    push_filter_clauses(&mut qb, guild_id, filter);
    qb.push(" ORDER BY CASE WHEN status IN ('open', 'claimed') THEN 0 ELSE 1 END ASC, last_message_at DESC, id DESC")
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);

    let rows: Vec<AskModThreadRow> = qb.build_query_as().fetch_all(pool).await?;
    Ok((rows, total))
}

pub async fn count_inquiries(pool: &PgPool, guild_id: u64) -> AskModResult<AskModCounts> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT status, COUNT(*)
        FROM ask_mod_threads
        WHERE guild_id = $1
        GROUP BY status
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let (awaiting_staff,): (i64,) = sqlx::query_as(concat!(
        "SELECT COUNT(*) ",
        "FROM ask_mod_threads ",
        "WHERE guild_id = $1 ",
        "  AND status IN ('open', 'claimed') ",
        "  AND ",
        awaiting_staff_sql!()
    ))
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let mut counts = AskModCounts {
        awaiting_staff,
        ..Default::default()
    };
    for (status, n) in rows {
        counts.total += n;
        match status.as_str() {
            "open" => counts.open = n,
            "claimed" => counts.claimed = n,
            "resolved" => counts.resolved = n,
            "closed" => counts.closed = n,
            _ => {}
        }
    }
    counts.active = counts.open + counts.claimed;
    Ok(counts)
}

pub async fn claim_inquiry(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    staff_id: Option<u64>,
    expected_owner: Option<u64>,
) -> AskModResult<AskModThreadRow> {
    let mut tx = pool.begin().await?;
    let existing: AskModThreadRow = sqlx::query_as(inquiry_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AskModError::NotFound("Ask a Mod inquiry not found.".to_string()))?;

    if !is_active_status(&existing.status) {
        return Err(AskModError::Conflict(
            "Reopen this inquiry before claiming or unclaiming it.".to_string(),
        ));
    }

    if existing.claimed_by != expected_owner.map(|id| id as i64) {
        return Err(AskModError::Conflict(
            "The assignment changed. Refresh this inquiry before changing its owner.".to_string(),
        ));
    }

    let updated: Option<AskModThreadRow> = match staff_id {
        Some(uid) => {
            sqlx::query_as(concat!(
                "UPDATE ask_mod_threads ",
                "SET status = 'claimed', ",
                "    claimed_by = $1, ",
                "    claimed_at = utc_now_iso(), ",
                "    updated_at = utc_now_iso() ",
                "WHERE guild_id = $2 AND id = $3 AND status IN ('open', 'claimed') ",
                "RETURNING id, guild_id, author_id, topic, subject, initial_message, status, ",
                "parent_channel_id, thread_id, starter_message_id, ",
                "staff_alert_channel_id, staff_alert_message_id, ",
                "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
                "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
                "sla_delivery_status, sla_reminded_at, created_at, updated_at"
            ))
            .bind(uid as i64)
            .bind(guild_id as i64)
            .bind(inquiry_id)
            .fetch_optional(&mut *tx)
            .await?
        }
        None => {
            sqlx::query_as(concat!(
                "UPDATE ask_mod_threads ",
                "SET status = 'open', ",
                "    claimed_by = NULL, ",
                "    claimed_at = NULL, ",
                "    updated_at = utc_now_iso() ",
                "WHERE guild_id = $1 AND id = $2 AND status IN ('open', 'claimed') ",
                "RETURNING id, guild_id, author_id, topic, subject, initial_message, status, ",
                "parent_channel_id, thread_id, starter_message_id, ",
                "staff_alert_channel_id, staff_alert_message_id, ",
                "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
                "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
                "sla_delivery_status, sla_reminded_at, created_at, updated_at"
            ))
            .bind(guild_id as i64)
            .bind(inquiry_id)
            .fetch_optional(&mut *tx)
            .await?
        }
    };

    let updated = updated.ok_or_else(|| {
        AskModError::Conflict("Reopen this inquiry before claiming or unclaiming it.".to_string())
    })?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn close_inquiry(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    actor_id: u64,
    resolved: bool,
    summary: Option<&str>,
) -> AskModResult<AskModThreadRow> {
    let next_status = if resolved { "resolved" } else { "closed" };
    let clean_summary = summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, SUMMARY_MAX_LEN));

    let mut tx = pool.begin().await?;
    let existing: AskModThreadRow = sqlx::query_as(inquiry_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AskModError::NotFound("Ask a Mod inquiry not found.".to_string()))?;

    if !is_active_status(&existing.status) {
        return Err(AskModError::Conflict(
            "This Ask a Mod inquiry is already closed.".to_string(),
        ));
    }

    let updated: Option<AskModThreadRow> = sqlx::query_as(concat!(
        "UPDATE ask_mod_threads ",
        "SET status = $1, ",
        "    closed_by = $2, ",
        "    closed_at = utc_now_iso(), ",
        "    close_summary = $3, ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $4 AND id = $5 AND status IN ('open', 'claimed') ",
        "RETURNING id, guild_id, author_id, topic, subject, initial_message, status, ",
        "parent_channel_id, thread_id, starter_message_id, ",
        "staff_alert_channel_id, staff_alert_message_id, ",
        "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
        "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
        "sla_delivery_status, sla_reminded_at, created_at, updated_at"
    ))
    .bind(next_status)
    .bind(actor_id as i64)
    .bind(clean_summary.as_deref())
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(&mut *tx)
    .await?;

    let updated = updated.ok_or_else(|| {
        AskModError::Conflict("This Ask a Mod inquiry is already closed.".to_string())
    })?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn reopen_inquiry(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
) -> AskModResult<AskModThreadRow> {
    let mut tx = pool.begin().await?;
    let existing: AskModThreadRow = sqlx::query_as(inquiry_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AskModError::NotFound("Ask a Mod inquiry not found.".to_string()))?;

    if is_active_status(&existing.status) {
        return Err(AskModError::Conflict(
            "This Ask a Mod inquiry is already active.".to_string(),
        ));
    }
    if existing.author_id <= 0 {
        return Err(AskModError::Conflict(
            "This Ask a Mod inquiry was closed due to GDPR data erasure and cannot be reopened."
                .to_string(),
        ));
    }

    let next_status = if existing.claimed_by.is_some() {
        "claimed"
    } else {
        "open"
    };

    let updated: Option<AskModThreadRow> = sqlx::query_as(concat!(
        "UPDATE ask_mod_threads ",
        "SET status = $1, ",
        "    closed_by = NULL, ",
        "    closed_at = NULL, ",
        "    close_summary = NULL, ",
        "    sla_reminded_at = NULL, sla_attempted_at = NULL, sla_retry_at = NULL, sla_delivery_status = 'pending', ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $2 AND id = $3 AND status IN ('resolved', 'closed') ",
        "RETURNING id, guild_id, author_id, topic, subject, initial_message, status, ",
        "parent_channel_id, thread_id, starter_message_id, ",
        "staff_alert_channel_id, staff_alert_message_id, ",
        "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
        "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
        "sla_delivery_status, sla_reminded_at, created_at, updated_at"
    ))
    .bind(next_status)
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(&mut *tx)
    .await?;

    let updated = updated.ok_or_else(|| {
        AskModError::Conflict("This Ask a Mod inquiry is already active.".to_string())
    })?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn update_internal_note(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    note: Option<&str>,
) -> AskModResult<AskModThreadRow> {
    let clean_note = note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, INTERNAL_NOTE_MAX_LEN));

    let updated: Option<AskModThreadRow> = sqlx::query_as(concat!(
        "UPDATE ask_mod_threads ",
        "SET internal_note = $1, ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $2 AND id = $3 ",
        "RETURNING id, guild_id, author_id, topic, subject, initial_message, status, ",
        "parent_channel_id, thread_id, starter_message_id, ",
        "staff_alert_channel_id, staff_alert_message_id, ",
        "claimed_by, claimed_at, closed_by, closed_at, close_summary, internal_note, ",
        "message_count, last_message_at, last_message_by, last_staff_reply_at, ",
        "sla_delivery_status, sla_reminded_at, created_at, updated_at"
    ))
    .bind(clean_note.as_deref())
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_optional(pool)
    .await?;

    updated.ok_or_else(|| AskModError::NotFound("Ask a Mod inquiry not found.".to_string()))
}

pub async fn set_starter_message(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    message_id: u64,
) -> AskModResult<()> {
    sqlx::query(
        r#"
        UPDATE ask_mod_threads
        SET starter_message_id = $1,
            updated_at = utc_now_iso()
        WHERE guild_id = $2 AND id = $3
        "#,
    )
    .bind(message_id as i64)
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_staff_alert_message(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    channel_id: u64,
    message_id: u64,
) -> AskModResult<()> {
    sqlx::query(
        r#"
        UPDATE ask_mod_threads
        SET staff_alert_channel_id = $1,
            staff_alert_message_id = $2,
            updated_at = utc_now_iso()
        WHERE guild_id = $3 AND id = $4
        "#,
    )
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_message(
    pool: &PgPool,
    msg: &NewAskModMessage<'_>,
) -> AskModResult<Option<AskModMessageRow>> {
    // Only retry the idempotent DB leg of an already delivered Discord message.
    // The unique Discord ID prevents duplicate transcript rows and count bumps
    // even if a COMMIT acknowledgement was lost.
    if msg.discord_message_id.is_some() {
        for delay_ms in [50, 200] {
            match record_message_once(pool, msg).await {
                Err(AskModError::Database(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                }
                outcome => return outcome,
            }
        }
    }
    record_message_once(pool, msg).await
}

async fn record_message_once(
    pool: &PgPool,
    msg: &NewAskModMessage<'_>,
) -> AskModResult<Option<AskModMessageRow>> {
    let clean_content = truncate_chars(msg.content.trim(), REPLY_MAX_LEN.max(MESSAGE_MAX_LEN));
    if clean_content.is_empty() && msg.attachments.is_empty() {
        return Ok(None);
    }
    let clean_author = truncate_chars(msg.author_name.trim(), 100);
    let author_name = if clean_author.is_empty() {
        format!("User {}", msg.author_id)
    } else {
        clean_author
    };
    let attachments_json =
        serde_json::to_string(&msg.attachments).unwrap_or_else(|_| "[]".to_string());

    let mut tx = pool.begin().await?;

    // Erasing a contributor in another member's thread must also observe the
    // contributor's in-flight transcript writes.
    crate::db::privacy::erasure::lock_member_privacy(&mut tx, msg.author_id).await?;

    // Serialize concurrent writers up front. Two FOR SHARE readers upgrading
    // to a parent UPDATE after inserting different messages could deadlock.
    let parent: Option<(i64, String)> = sqlx::query_as(
        "SELECT author_id, status FROM ask_mod_threads WHERE guild_id = $1 AND id = $2 FOR NO KEY UPDATE",
    )
    .bind(msg.guild_id as i64)
    .bind(msg.inquiry_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((parent_author_id, parent_status)) = parent else {
        return Ok(None);
    };
    if parent_author_id <= 0
        || parent_status == "closed"
        || (msg.via_dashboard && !is_active_status(&parent_status))
    {
        return Ok(None);
    }

    let inserted: Option<AskModMessageRow> = sqlx::query_as(
        r#"
        INSERT INTO ask_mod_messages (
            inquiry_id, guild_id, discord_message_id, author_id, author_name,
            is_staff, via_dashboard, content, attachments_json
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        ON CONFLICT (guild_id, discord_message_id) WHERE discord_message_id IS NOT NULL
        DO NOTHING
        RETURNING id, inquiry_id, guild_id, discord_message_id, author_id, author_name,
                  is_staff, via_dashboard, content, attachments_json,
                  edited_at, deleted_at, created_at
        "#,
    )
    .bind(msg.inquiry_id)
    .bind(msg.guild_id as i64)
    .bind(msg.discord_message_id.map(|v| v as i64))
    .bind(msg.author_id as i64)
    .bind(&author_name)
    .bind(msg.is_staff)
    .bind(msg.via_dashboard)
    .bind(&clean_content)
    .bind(&attachments_json)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(ref row) = inserted {
        sqlx::query(
            r#"
            UPDATE ask_mod_threads
            SET message_count = message_count + 1,
                last_message_at = $1,
                last_message_by = $2,
                last_staff_reply_at = CASE WHEN $3 THEN $1 ELSE last_staff_reply_at END,
                updated_at = utc_now_iso()
            WHERE guild_id = $4 AND id = $5
            "#,
        )
        .bind(&row.created_at)
        .bind(msg.author_id as i64)
        .bind(msg.is_staff)
        .bind(msg.guild_id as i64)
        .bind(msg.inquiry_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(inserted)
}

pub async fn update_recorded_message(
    pool: &PgPool,
    guild_id: u64,
    discord_message_id: u64,
    new_content: &str,
) -> AskModResult<bool> {
    let clean = truncate_chars(new_content.trim(), MESSAGE_MAX_LEN);
    let res = sqlx::query(
        r#"
        UPDATE ask_mod_messages
        SET content = $1,
            edited_at = utc_now_iso()
        WHERE guild_id = $2
          AND discord_message_id = $3
          AND author_id > 0
          AND deleted_at IS NULL
          AND EXISTS (
              SELECT 1 FROM ask_mod_threads t
              WHERE t.id = ask_mod_messages.inquiry_id
                AND t.guild_id = ask_mod_messages.guild_id
                AND t.author_id > 0
                AND t.status <> 'closed'
          )
        "#,
    )
    .bind(&clean)
    .bind(guild_id as i64)
    .bind(discord_message_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn mark_recorded_messages_deleted(
    pool: &PgPool,
    guild_id: u64,
    discord_message_ids: &[u64],
) -> AskModResult<u64> {
    if discord_message_ids.is_empty() {
        return Ok(0);
    }
    let ids: Vec<i64> = discord_message_ids.iter().map(|v| *v as i64).collect();
    let res = sqlx::query(
        r#"
        UPDATE ask_mod_messages
        SET deleted_at = utc_now_iso(),
            content = '[redacted]', attachments_json = '[]',
            author_id = 0, author_name = '[deleted]'
        WHERE guild_id = $1
          AND discord_message_id = ANY($2)
          AND deleted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(&ids)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn list_messages(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    limit: i64,
    offset: i64,
) -> AskModResult<(Vec<AskModMessageRow>, i64)> {
    let (rows, total, _) =
        list_messages_paged(pool, guild_id, inquiry_id, limit, Some(offset), false).await?;
    Ok((rows, total))
}

/// Paginated Ask a Mod message transcript query returning `(messages, total_count, effective_offset)`.
/// When `offset` is `None` and `tail` is `true`, returns the latest `limit` messages in chronological
/// order so long inquiries always show recent replies instead of truncating at message #200.
pub async fn list_messages_paged(
    pool: &PgPool,
    guild_id: u64,
    inquiry_id: i64,
    limit: i64,
    offset: Option<i64>,
    tail: bool,
) -> AskModResult<(Vec<AskModMessageRow>, i64, i64)> {
    let limit = limit.clamp(1, 200);

    let (total,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM ask_mod_messages WHERE guild_id = $1 AND inquiry_id = $2",
    )
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .fetch_one(pool)
    .await?;

    let effective_offset = match offset {
        Some(o) => o.max(0),
        None if tail => total.saturating_sub(limit).max(0),
        None => 0,
    };

    let rows: Vec<AskModMessageRow> = sqlx::query_as(
        r#"
        SELECT id, inquiry_id, guild_id, discord_message_id, author_id, author_name,
               is_staff, via_dashboard, content, attachments_json,
               edited_at, deleted_at, created_at
        FROM ask_mod_messages
        WHERE guild_id = $1 AND inquiry_id = $2
        ORDER BY created_at ASC, id ASC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(inquiry_id)
    .bind(limit)
    .bind(effective_offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total, effective_offset))
}

/// List open, unclaimed, unreminded Ask a Mod threads created at or before `cutoff_iso`
/// (oldest first, bounded to 50 per sweep). Uses the partial index `idx_ask_mod_threads_sla_due`.
pub async fn list_sla_overdue_unclaimed_threads(
    pool: &PgPool,
    guild_id: u64,
    cutoff_iso: &str,
) -> AskModResult<Vec<AskModThreadRow>> {
    let rows: Vec<AskModThreadRow> = sqlx::query_as(inquiry_select_sql!(
        "WHERE guild_id = $1 \
           AND status = 'open' \
           AND claimed_by IS NULL \
           AND sla_delivery_status IN ('pending','failed') AND (sla_retry_at IS NULL OR sla_retry_at <= now()) \
           AND author_id > 0 \
           AND created_at <= $2 \
         ORDER BY created_at ASC, id ASC \
         LIMIT 50"
    ))
    .bind(guild_id as i64)
    .bind(cutoff_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Atomically claim the single-fire SLA reminder slot for an open, unclaimed, unreminded
/// Ask a Mod thread row (`ask_mod_threads.id`). Returns `true` only when this call won
/// exclusive right to attempt delivery. A crash leaves its delivery unconfirmed.
pub async fn claim_sla_reminder(
    pool: &PgPool,
    guild_id: u64,
    thread_id: i64,
    now_iso: &str,
) -> AskModResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE ask_mod_threads
        SET sla_attempted_at = $1, sla_delivery_status = 'unconfirmed', sla_retry_at = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = $2
          AND id = $3
          AND status = 'open'
          AND claimed_by IS NULL
          AND sla_delivery_status IN ('pending', 'failed')
          AND (sla_retry_at IS NULL OR sla_retry_at <= now())
          AND author_id > 0
        "#,
    )
    .bind(now_iso)
    .bind(guild_id as i64)
    .bind(thread_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Finish only this delivery attempt. Confirmed rejections are retried after a short
/// backoff. Ambiguous transport failures retain the unconfirmed reservation.
pub async fn finish_sla_reminder(
    pool: &PgPool,
    guild_id: u64,
    thread_id: i64,
    claimed_at_iso: &str,
    delivered: bool,
) -> AskModResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE ask_mod_threads
        SET sla_delivery_status = CASE WHEN $4 THEN 'sent' ELSE 'failed' END,
            sla_reminded_at = CASE WHEN $4 THEN utc_now_iso() ELSE NULL END,
            sla_retry_at = CASE WHEN $4 THEN NULL ELSE now() + interval '5 minutes' END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
          AND sla_attempted_at = $3 AND sla_delivery_status = 'unconfirmed'
        "#,
    )
    .bind(guild_id as i64)
    .bind(thread_id)
    .bind(claimed_at_iso)
    .bind(delivered)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}
