use chrono::{Duration, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::serde_snowflake::truncate_chars;

use super::{
    BODY_MAX_LEN, BODY_MIN_LEN, INTERNAL_NOTE_MAX_LEN, SEARCH_QUERY_MAX_LEN,
    STAFF_RESPONSE_MAX_LEN, SuggestionCounts, SuggestionError, SuggestionFilter, SuggestionResult,
    SuggestionRow, SuggestionSort, SuggestionVoteOutcome, TITLE_MAX_LEN, TITLE_MIN_LEN, VoteAction,
    is_public_status, is_valid_category, is_votable_status, settings,
};

macro_rules! suggestion_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT id, guild_id, author_id, show_author_name, category, title, body, status, ",
            "upvotes, downvotes, vote_score, staff_response, internal_note, ",
            "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
            "board_channel_id, board_message_id, board_thread_id, ",
            "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at ",
            "FROM suggestions ",
            $suffix
        )
    };
}

pub async fn get_suggestion(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
) -> SuggestionResult<Option<SuggestionRow>> {
    let row: Option<SuggestionRow> =
        sqlx::query_as(suggestion_select_sql!("WHERE guild_id = $1 AND id = $2"))
            .bind(guild_id as i64)
            .bind(suggestion_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn submit_suggestion(
    pool: &PgPool,
    guild_id: u64,
    author_id: u64,
    category: &str,
    title: &str,
    body: &str,
    requested_show_name: bool,
) -> SuggestionResult<SuggestionRow> {
    submit_suggestion_checked(
        pool,
        guild_id,
        author_id,
        category,
        title,
        body,
        requested_show_name,
        false,
    )
    .await
}

/// Submit a suggestion with an optional anonymity-availability guard (`QA-06`) and per-user
/// transaction-scoped advisory locking (`QA-08`) to serialize daily quota enforcement.
///
/// When `expect_anonymous_allowed` is `true` and `requested_show_name` is `false`, if staff
/// disabled `allow_anonymous` before submission completed, this returns `SuggestionError::Conflict`
/// instead of silently flipping the suggestion to show the member's real name.
#[allow(clippy::too_many_arguments)]
pub async fn submit_suggestion_checked(
    pool: &PgPool,
    guild_id: u64,
    author_id: u64,
    category: &str,
    title: &str,
    body: &str,
    requested_show_name: bool,
    expect_anonymous_allowed: bool,
) -> SuggestionResult<SuggestionRow> {
    let clean_category = category.trim().to_ascii_lowercase();
    if !is_valid_category(&clean_category) {
        return Err(SuggestionError::Validation(
            "Please select a valid suggestion category.".to_string(),
        ));
    }

    let clean_title = title.trim();
    let title_len = clean_title.chars().count();
    if !(TITLE_MIN_LEN..=TITLE_MAX_LEN).contains(&title_len) {
        return Err(SuggestionError::Validation(format!(
            "Title must be between {TITLE_MIN_LEN} and {TITLE_MAX_LEN} characters."
        )));
    }

    let clean_body = body.trim();
    let body_len = clean_body.chars().count();
    if !(BODY_MIN_LEN..=BODY_MAX_LEN).contains(&body_len) {
        return Err(SuggestionError::Validation(format!(
            "Suggestion details must be between {BODY_MIN_LEN} and {BODY_MAX_LEN} characters."
        )));
    }

    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(SuggestionError::Forbidden(
            "The Suggestion Box is currently paused by server staff.".to_string(),
        ));
    }
    if expect_anonymous_allowed && !requested_show_name && !cfg.allow_anonymous {
        return Err(SuggestionError::Conflict(
            "Anonymous suggestions were just disabled by staff; your suggestion was NOT posted so your name would not be exposed. Please re-open the form if you'd like to submit with your name shown."
                .to_string(),
        ));
    }

    let effective_show_name = if cfg.allow_anonymous {
        requested_show_name
    } else {
        true
    };
    let initial_status = if cfg.require_approval {
        "pending"
    } else {
        "open"
    };

    let mut tx = pool.begin().await?;

    // Serialize daily quota checks per (feature, guild, author) (`QA-08`).
    let lock_key = format!("sug:{guild_id}:{author_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0::bigint))")
        .bind(&lock_key)
        .execute(&mut *tx)
        .await?;

    let since_24h = (Utc::now() - Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (submitted_today,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM suggestions
        WHERE guild_id = $1
          AND author_id = $2
          AND created_at >= $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(&since_24h)
    .fetch_one(&mut *tx)
    .await?;

    if submitted_today >= cfg.suggestions_per_day {
        return Err(SuggestionError::RateLimited(format!(
            "You've reached the limit of {} suggestions in 24 hours. Please try again later.",
            cfg.suggestions_per_day
        )));
    }

    let (id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO suggestions (
            guild_id, author_id, show_author_name, category, title, body, status
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(effective_show_name)
    .bind(&clean_category)
    .bind(clean_title)
    .bind(clean_body)
    .bind(initial_status)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    get_suggestion(pool, guild_id, id)
        .await?
        .ok_or_else(|| SuggestionError::Database("Inserted suggestion disappeared.".to_string()))
}

fn push_filter_clauses(
    qb: &mut QueryBuilder<Postgres>,
    guild_id: u64,
    filter: &SuggestionFilter<'_>,
) {
    qb.push(" WHERE guild_id = ").push_bind(guild_id as i64);

    if filter.public_only {
        qb.push(" AND status IN ('open', 'under_review', 'planned', 'implemented', 'declined')");
    }

    if let Some(status) = filter.status.map(str::trim).filter(|s| !s.is_empty()) {
        if filter.public_only && !is_public_status(status) {
            qb.push(" AND FALSE");
        } else {
            qb.push(" AND status = ").push_bind(status.to_string());
        }
    }

    if let Some(cat) = filter.category.map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND category = ").push_bind(cat.to_string());
    }

    if let Some(uid) = filter.author_id {
        qb.push(" AND author_id = ").push_bind(uid as i64);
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
                .push(" OR title ILIKE ")
                .push_bind(like.clone())
                .push(" ESCAPE '\\' OR body ILIKE ")
                .push_bind(like)
                .push(" ESCAPE '\\')");
        } else {
            qb.push(
                " AND (to_tsvector('english', title || ' ' || body) @@ plainto_tsquery('english', ",
            )
            .push_bind(bounded)
            .push(") OR title ILIKE ")
            .push_bind(like.clone())
            .push(" ESCAPE '\\' OR body ILIKE ")
            .push_bind(like)
            .push(" ESCAPE '\\')");
        }
    }
}

pub async fn list_suggestions(
    pool: &PgPool,
    guild_id: u64,
    filter: &SuggestionFilter<'_>,
) -> SuggestionResult<(Vec<SuggestionRow>, i64)> {
    let limit = filter.limit.clamp(1, 100);
    let offset = filter.offset.max(0);

    let mut count_qb: QueryBuilder<Postgres> =
        QueryBuilder::new("SELECT COUNT(*) FROM suggestions");
    push_filter_clauses(&mut count_qb, guild_id, filter);
    let (total,): (i64,) = count_qb.build_query_as().fetch_one(pool).await?;

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(suggestion_select_sql!(""));
    push_filter_clauses(&mut qb, guild_id, filter);

    match filter.sort.unwrap_or(SuggestionSort::Newest) {
        SuggestionSort::TopVoted => {
            qb.push(" ORDER BY vote_score DESC, upvotes DESC, created_at DESC, id DESC");
        }
        SuggestionSort::Oldest => {
            qb.push(" ORDER BY created_at ASC, id ASC");
        }
        SuggestionSort::Newest => {
            qb.push(" ORDER BY created_at DESC, id DESC");
        }
    }

    qb.push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);

    let rows: Vec<SuggestionRow> = qb.build_query_as().fetch_all(pool).await?;
    Ok((rows, total))
}

pub async fn count_by_status(pool: &PgPool, guild_id: u64) -> SuggestionResult<SuggestionCounts> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT status, COUNT(*)
        FROM suggestions
        WHERE guild_id = $1
        GROUP BY status
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let mut counts = SuggestionCounts::default();
    for (status, n) in rows {
        counts.total += n;
        match status.as_str() {
            "pending" => counts.pending = n,
            "open" => counts.open = n,
            "under_review" => counts.under_review = n,
            "planned" => counts.planned = n,
            "implemented" => counts.implemented = n,
            "declined" => counts.declined = n,
            "rejected" => counts.rejected = n,
            _ => {}
        }
    }
    Ok(counts)
}

pub async fn moderate_suggestion(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    moderator_id: u64,
    approve: bool,
    reason: Option<&str>,
) -> SuggestionResult<SuggestionRow> {
    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, STAFF_RESPONSE_MAX_LEN));
    let new_status = if approve { "open" } else { "rejected" };

    let mut tx = pool.begin().await?;
    let existing: SuggestionRow = sqlx::query_as(suggestion_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))?;

    if existing.status != "pending" {
        return Err(SuggestionError::Conflict(format!(
            "Suggestion #{} has already been reviewed (status: {}).",
            existing.id, existing.status
        )));
    }
    if moderator_id != 0 && existing.author_id == moderator_id as i64 {
        return Err(SuggestionError::Forbidden(
            "You cannot approve or reject your own suggestion.".to_string(),
        ));
    }

    let updated: Option<SuggestionRow> = sqlx::query_as(concat!(
        "UPDATE suggestions ",
        "SET status = $1, ",
        "    staff_response = COALESCE($2, staff_response), ",
        "    moderated_by = $3, ",
        "    moderated_at = utc_now_iso(), ",
        "    status_updated_by = $3, ",
        "    status_updated_at = utc_now_iso(), ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $4 AND id = $5 AND status = 'pending' ",
        "RETURNING id, guild_id, author_id, show_author_name, category, title, body, status, ",
        "upvotes, downvotes, vote_score, staff_response, internal_note, ",
        "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
        "board_channel_id, board_message_id, board_thread_id, ",
        "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at"
    ))
    .bind(new_status)
    .bind(clean_reason.as_deref())
    .bind(moderator_id as i64)
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?;

    let updated = updated.ok_or_else(|| {
        SuggestionError::Conflict(
            "This suggestion was already reviewed by another staff member.".to_string(),
        )
    })?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn update_suggestion_status(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    staff_id: u64,
    new_status: &str,
    staff_response: Option<Option<&str>>,
    internal_note: Option<Option<&str>>,
) -> SuggestionResult<SuggestionRow> {
    let clean_status = new_status.trim().to_ascii_lowercase();
    if !is_public_status(&clean_status) {
        return Err(SuggestionError::Validation(
            "Status must be one of: open, under_review, planned, implemented, declined."
                .to_string(),
        ));
    }

    let mut tx = pool.begin().await?;
    let existing: SuggestionRow = sqlx::query_as(suggestion_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))?;

    if existing.status == "pending" || existing.status == "rejected" {
        return Err(SuggestionError::Conflict(
            "Pending or rejected suggestions must be approved before changing public status."
                .to_string(),
        ));
    }

    let next_response: Option<String> = match staff_response {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, STAFF_RESPONSE_MAX_LEN))
            }
        }
        Some(None) => None,
        None => existing.staff_response.clone(),
    };

    let next_internal: Option<String> = match internal_note {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, INTERNAL_NOTE_MAX_LEN))
            }
        }
        Some(None) => None,
        None => existing.internal_note.clone(),
    };

    let updated: Option<SuggestionRow> = sqlx::query_as(concat!(
        "UPDATE suggestions ",
        "SET status = $1, ",
        "    staff_response = $2, ",
        "    internal_note = $3, ",
        "    status_updated_by = $4, ",
        "    status_updated_at = utc_now_iso(), ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $5 AND id = $6 AND status NOT IN ('pending', 'rejected') ",
        "RETURNING id, guild_id, author_id, show_author_name, category, title, body, status, ",
        "upvotes, downvotes, vote_score, staff_response, internal_note, ",
        "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
        "board_channel_id, board_message_id, board_thread_id, ",
        "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at"
    ))
    .bind(&clean_status)
    .bind(next_response.as_deref())
    .bind(next_internal.as_deref())
    .bind(staff_id as i64)
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?;

    let updated = updated.ok_or_else(|| {
        SuggestionError::Conflict(
            "Pending or rejected suggestions must be approved before changing public status."
                .to_string(),
        )
    })?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn update_internal_note(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    note: Option<&str>,
) -> SuggestionResult<SuggestionRow> {
    let clean_note = note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, INTERNAL_NOTE_MAX_LEN));

    let updated: Option<SuggestionRow> = sqlx::query_as(concat!(
        "UPDATE suggestions ",
        "SET internal_note = $1, ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $2 AND id = $3 ",
        "RETURNING id, guild_id, author_id, show_author_name, category, title, body, status, ",
        "upvotes, downvotes, vote_score, staff_response, internal_note, ",
        "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
        "board_channel_id, board_message_id, board_thread_id, ",
        "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at"
    ))
    .bind(clean_note.as_deref())
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(pool)
    .await?;

    updated.ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))
}

pub async fn set_author_visibility(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    author_id: u64,
    show_author_name: bool,
) -> SuggestionResult<SuggestionRow> {
    let cfg = settings::get_settings(pool, guild_id).await?;
    if !show_author_name && !cfg.allow_anonymous {
        return Err(SuggestionError::Forbidden(
            "Anonymous suggestions are currently disabled on this server.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;
    let existing: SuggestionRow = sqlx::query_as(suggestion_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))?;

    if existing.author_id != author_id as i64 {
        return Err(SuggestionError::Forbidden(
            "Only the author can change name visibility on this suggestion.".to_string(),
        ));
    }

    let updated: SuggestionRow = sqlx::query_as(concat!(
        "UPDATE suggestions ",
        "SET show_author_name = $1, ",
        "    updated_at = utc_now_iso() ",
        "WHERE guild_id = $2 AND id = $3 ",
        "RETURNING id, guild_id, author_id, show_author_name, category, title, body, status, ",
        "upvotes, downvotes, vote_score, staff_response, internal_note, ",
        "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
        "board_channel_id, board_message_id, board_thread_id, ",
        "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at"
    ))
    .bind(show_author_name)
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn delete_suggestion(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
) -> SuggestionResult<SuggestionRow> {
    let deleted: Option<SuggestionRow> = sqlx::query_as(concat!(
        "DELETE FROM suggestions WHERE guild_id = $1 AND id = $2 ",
        "RETURNING id, guild_id, author_id, show_author_name, category, title, body, status, ",
        "upvotes, downvotes, vote_score, staff_response, internal_note, ",
        "moderated_by, moderated_at, status_updated_by, status_updated_at, ",
        "board_channel_id, board_message_id, board_thread_id, ",
        "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at"
    ))
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(pool)
    .await?;

    deleted.ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))
}

pub async fn get_user_vote(
    pool: &PgPool,
    suggestion_id: i64,
    voter_id: u64,
) -> SuggestionResult<Option<i16>> {
    let row: Option<(i16,)> = sqlx::query_as(
        "SELECT value FROM suggestion_votes WHERE suggestion_id = $1 AND voter_id = $2",
    )
    .bind(suggestion_id)
    .bind(voter_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(v,)| v))
}

pub async fn cast_vote(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    voter_id: u64,
    value: i16,
) -> SuggestionResult<SuggestionVoteOutcome> {
    if value != 1 && value != -1 {
        return Err(SuggestionError::Validation(
            "Vote value must be +1 or -1.".to_string(),
        ));
    }

    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(SuggestionError::Forbidden(
            "The Suggestion Box is currently paused by server staff.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    let row: Option<(i64, String)> = sqlx::query_as(
        "SELECT author_id, status FROM suggestions WHERE guild_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((author_id, status)) = row else {
        return Err(SuggestionError::NotFound(
            "Suggestion not found.".to_string(),
        ));
    };

    if !is_votable_status(&status) {
        return Err(SuggestionError::Conflict(format!(
            "Voting is closed for suggestions marked {}.",
            super::status_label(&status)
        )));
    }

    if author_id == voter_id as i64 {
        return Err(SuggestionError::Forbidden(
            "You can't vote on your own suggestion.".to_string(),
        ));
    }

    let existing: Option<(i16,)> = sqlx::query_as(
        "SELECT value FROM suggestion_votes WHERE suggestion_id = $1 AND voter_id = $2",
    )
    .bind(suggestion_id)
    .bind(voter_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    let (action, viewer_vote) = match existing {
        Some((prev,)) if prev == value => {
            sqlx::query("DELETE FROM suggestion_votes WHERE suggestion_id = $1 AND voter_id = $2")
                .bind(suggestion_id)
                .bind(voter_id as i64)
                .execute(&mut *tx)
                .await?;
            (VoteAction::Removed, None)
        }
        Some(_) => {
            sqlx::query(
                r#"
                UPDATE suggestion_votes
                SET value = $1, updated_at = utc_now_iso()
                WHERE suggestion_id = $2 AND voter_id = $3
                "#,
            )
            .bind(value)
            .bind(suggestion_id)
            .bind(voter_id as i64)
            .execute(&mut *tx)
            .await?;
            (VoteAction::Switched, Some(value))
        }
        None => {
            sqlx::query(
                r#"
                INSERT INTO suggestion_votes (suggestion_id, guild_id, voter_id, value)
                VALUES ($1, $2, $3, $4)
                "#,
            )
            .bind(suggestion_id)
            .bind(guild_id as i64)
            .bind(voter_id as i64)
            .bind(value)
            .execute(&mut *tx)
            .await?;
            (VoteAction::Added, Some(value))
        }
    };

    let (upvotes, downvotes): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COALESCE(SUM(CASE WHEN value = 1 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN value = -1 THEN 1 ELSE 0 END), 0)
        FROM suggestion_votes
        WHERE suggestion_id = $1
        "#,
    )
    .bind(suggestion_id)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE suggestions
        SET upvotes = $1,
            downvotes = $2,
            vote_score = $3,
            updated_at = utc_now_iso()
        WHERE guild_id = $4 AND id = $5
        "#,
    )
    .bind(upvotes)
    .bind(downvotes)
    .bind(upvotes - downvotes)
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let suggestion = get_suggestion(pool, guild_id, suggestion_id)
        .await?
        .ok_or_else(|| SuggestionError::NotFound("Suggestion not found.".to_string()))?;

    Ok(SuggestionVoteOutcome {
        suggestion,
        viewer_vote,
        action,
    })
}

pub async fn set_board_post(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    channel_id: u64,
    message_id: u64,
    thread_id: Option<u64>,
) -> SuggestionResult<()> {
    sqlx::query(
        r#"
        UPDATE suggestions
        SET board_channel_id = $1,
            board_message_id = $2,
            board_thread_id = COALESCE($3, board_thread_id),
            updated_at = utc_now_iso()
        WHERE guild_id = $4 AND id = $5
        "#,
    )
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .bind(thread_id.map(|v| v as i64))
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_board_post(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
) -> SuggestionResult<()> {
    sqlx::query(
        r#"
        UPDATE suggestions
        SET board_channel_id = NULL,
            board_message_id = NULL,
            board_thread_id = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_board_thread(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
) -> SuggestionResult<()> {
    sqlx::query(
        r#"
        UPDATE suggestions
        SET board_thread_id = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_mod_alert_message(
    pool: &PgPool,
    guild_id: u64,
    suggestion_id: i64,
    channel_id: u64,
    message_id: u64,
) -> SuggestionResult<()> {
    sqlx::query(
        r#"
        UPDATE suggestions
        SET mod_alert_channel_id = $1,
            mod_alert_message_id = $2,
            updated_at = utc_now_iso()
        WHERE guild_id = $3 AND id = $4
        "#,
    )
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .bind(guild_id as i64)
    .bind(suggestion_id)
    .execute(pool)
    .await?;
    Ok(())
}
