use chrono::{Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

use crate::db::moderation::{self, ModerationLogRow};
use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const APPEAL_WINDOW_HOURS: i64 = 72;
pub const APPEAL_COOLDOWN_SECS: i64 = 60;
pub const MAX_TEMP_BAN_MINUTES: i64 = 525_600; // 365 days
pub const MAX_TEMPLATES_PER_GUILD: i64 = 100;

pub const APPEALABLE_ACTIONS: &[&str] = &[
    "warn_yellow",
    "warn_red",
    "timeout",
    "kick",
    "ban",
    "tempban",
];

pub const TEMPLATE_ACTIONS: &[&str] = &[
    "warn_yellow",
    "warn_red",
    "timeout",
    "kick",
    "ban",
    "tempban",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModCaseError {
    Validation(String),
    NotFound(String),
    Forbidden(String),
    Conflict(String),
    RateLimited(String),
    Database(String),
}

impl std::fmt::Display for ModCaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::RateLimited(m)
            | Self::Database(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ModCaseError {}

impl From<sqlx::Error> for ModCaseError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type ModCaseResult<T> = Result<T, ModCaseError>;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct CaseCommentRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub case_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AppealRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub case_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub appellant_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub original_moderator_id: i64,
    pub action: String,
    pub reason: String,
    pub status: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub reviewer_id: Option<i64>,
    pub reviewer_reason: Option<String>,
    pub timeout_at: String,
    pub resolved_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TempBanRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub case_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub moderator_id: i64,
    pub reason: String,
    pub expires_at: String,
    pub lifted_at: Option<String>,
    pub lifted_reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ModerationTemplateRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub action: String,
    pub track: String,
    pub reason: String,
    pub default_duration_minutes: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub created_by: i64,
    pub created_at: String,
    pub updated_at: String,
}

pub fn is_appealable_action(action: &str) -> bool {
    APPEALABLE_ACTIONS.contains(&action)
}

// ── Moderation Cases: Fetch, Comments & Voiding ─────────────────────────────

pub async fn get_case(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
) -> ModCaseResult<Option<ModerationLogRow>> {
    let row: Option<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_case_comments(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
) -> ModCaseResult<Vec<CaseCommentRow>> {
    let rows: Vec<CaseCommentRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, author_id, content, created_at
        FROM moderation_case_comments
        WHERE guild_id = $1 AND case_id = $2
        ORDER BY id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn add_case_comment(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    author_id: u64,
    raw_content: &str,
) -> ModCaseResult<CaseCommentRow> {
    let clean = sanitize_control_chars(raw_content);
    let len = clean.chars().count();
    if len == 0 || len > 1_500 {
        return Err(ModCaseError::Validation(
            "Case comment must be between 1 and 1,500 characters.".to_string(),
        ));
    }

    if get_case(pool, guild_id, case_id).await?.is_none() {
        return Err(ModCaseError::NotFound(format!(
            "Moderation case #{case_id} was not found."
        )));
    }

    let row: CaseCommentRow = sqlx::query_as(
        r#"
        INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
        VALUES ($1, $2, $3, $4)
        RETURNING id, guild_id, case_id, author_id, content, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(author_id as i64)
    .bind(&clean)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Void a moderation case while preserving its immutable audit record.
/// Automatically records an internal `[VOIDED]` comment and a `case_voided` audit log.
pub async fn void_case(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    actor_id: u64,
    raw_reason: &str,
) -> ModCaseResult<ModerationLogRow> {
    let clean_reason = sanitize_control_chars(raw_reason);
    if clean_reason.is_empty() || clean_reason.chars().count() > 500 {
        return Err(ModCaseError::Validation(
            "Please provide a void reason between 1 and 500 characters.".to_string(),
        ));
    }

    let existing = get_case(pool, guild_id, case_id).await?.ok_or_else(|| {
        ModCaseError::NotFound(format!("Moderation case #{case_id} was not found."))
    })?;
    if existing.voided_at.is_some() {
        return Err(ModCaseError::Conflict(format!(
            "Case #{case_id} has already been voided."
        )));
    }

    let mut tx = pool.begin().await?;
    let updated: Option<ModerationLogRow> = sqlx::query_as(
        r#"
        UPDATE moderation_logs
        SET voided_at = utc_now_iso(),
            voided_by = $3,
            void_reason = $4
        WHERE guild_id = $1 AND id = $2 AND voided_at IS NULL
        RETURNING id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
                  voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(actor_id as i64)
    .bind(&clean_reason)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(voided) = updated else {
        return Err(ModCaseError::Conflict(format!(
            "Case #{case_id} has already been voided."
        )));
    };

    sqlx::query(
        r#"
        INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
        VALUES ($1, $2, $3, $4)
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(actor_id as i64)
    .bind(format!("[VOIDED] {clean_reason}"))
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let _ = moderation::record_action(
        pool,
        guild_id,
        "case_voided",
        voided.target_user_id.and_then(|id| u64::try_from(id).ok()),
        voided.channel_id.and_then(|id| u64::try_from(id).ok()),
        actor_id,
        &format!("Voided case #{case_id} ({}): {clean_reason}", voided.action),
    )
    .await;

    Ok(voided)
}

// ── Moderation Appeals ──────────────────────────────────────────────────────

pub async fn get_appeal(
    pool: &PgPool,
    guild_id: u64,
    appeal_id: i64,
) -> ModCaseResult<Option<AppealRow>> {
    let row: Option<AppealRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
               status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        FROM moderation_appeals
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(appeal_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn get_appeal_by_case(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
) -> ModCaseResult<Option<AppealRow>> {
    let row: Option<AppealRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
               status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        FROM moderation_appeals
        WHERE guild_id = $1 AND case_id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn submit_appeal(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    appellant_id: u64,
    raw_reason: &str,
) -> ModCaseResult<AppealRow> {
    let clean_reason = sanitize_control_chars(raw_reason);
    let len = clean_reason.chars().count();
    if !(10..=1_500).contains(&len) {
        return Err(ModCaseError::Validation(
            "Please explain your appeal in 10 to 1,500 characters.".to_string(),
        ));
    }

    // 60-second per-user submission cooldown
    let cooldown_since = (Utc::now() - Duration::seconds(APPEAL_COOLDOWN_SECS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (recent_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM moderation_appeals
        WHERE guild_id = $1 AND appellant_id = $2 AND created_at >= $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(appellant_id as i64)
    .bind(&cooldown_since)
    .fetch_one(pool)
    .await?;
    if recent_count > 0 {
        return Err(ModCaseError::RateLimited(
            "Please wait a minute before submitting another appeal.".to_string(),
        ));
    }

    let case = get_case(pool, guild_id, case_id)
        .await?
        .ok_or_else(|| ModCaseError::NotFound(format!("Case #{case_id} was not found.")))?;

    if case.target_user_id != Some(appellant_id as i64) {
        return Err(ModCaseError::Forbidden(
            "You can only appeal moderation cases that were issued against your own account."
                .to_string(),
        ));
    }
    if !is_appealable_action(&case.action) {
        return Err(ModCaseError::Validation(format!(
            "Action `{}` cannot be appealed.",
            case.action
        )));
    }
    if case.voided_at.is_some() {
        return Err(ModCaseError::Conflict(
            "This moderation case has already been voided and does not need an appeal.".to_string(),
        ));
    }

    let timeout_at = (Utc::now() + Duration::hours(APPEAL_WINDOW_HOURS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let inserted: Option<AppealRow> = sqlx::query_as(
        r#"
        INSERT INTO moderation_appeals (
            guild_id, case_id, appellant_id, original_moderator_id, action, reason, timeout_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        ON CONFLICT (case_id) DO NOTHING
        RETURNING id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
                  status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(appellant_id as i64)
    .bind(case.moderator_id)
    .bind(&case.action)
    .bind(&clean_reason)
    .bind(&timeout_at)
    .fetch_optional(pool)
    .await?;

    inserted.ok_or_else(|| {
        ModCaseError::Conflict(format!("Case #{case_id} has already been appealed."))
    })
}

pub async fn list_appeals(
    pool: &PgPool,
    guild_id: u64,
    status: Option<&str>,
    limit: i64,
    offset: i64,
) -> ModCaseResult<(Vec<AppealRow>, i64)> {
    let status_clean = status.map(str::trim).filter(|s| !s.is_empty());
    if let Some(st) = status_clean
        && !matches!(st, "pending" | "upheld" | "reduced" | "overturned")
    {
        return Err(ModCaseError::Validation(
            "Status filter must be pending, upheld, reduced, or overturned.".to_string(),
        ));
    }
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM moderation_appeals
        WHERE guild_id = $1 AND ($2::text IS NULL OR status = $2)
        "#,
    )
    .bind(guild_id as i64)
    .bind(status_clean)
    .fetch_one(pool)
    .await?;

    let rows: Vec<AppealRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
               status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        FROM moderation_appeals
        WHERE guild_id = $1 AND ($2::text IS NULL OR status = $2)
        ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END, created_at DESC, id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(status_clean)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

pub async fn list_user_appeals(
    pool: &PgPool,
    guild_id: u64,
    appellant_id: u64,
) -> ModCaseResult<Vec<AppealRow>> {
    let rows: Vec<AppealRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
               status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        FROM moderation_appeals
        WHERE guild_id = $1 AND appellant_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT 50
        "#,
    )
    .bind(guild_id as i64)
    .bind(appellant_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_user_appealable_cases(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> ModCaseResult<Vec<ModerationLogRow>> {
    let rows: Vec<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1
          AND target_user_id = $2
          AND voided_at IS NULL
          AND action = ANY($3)
        ORDER BY created_at DESC, id DESC
        LIMIT 50
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(APPEALABLE_ACTIONS)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Resolve a pending appeal with conflict-of-interest lock (`reviewer_id != original_moderator_id`)
/// and race-safe conditional update (`WHERE status = 'pending'`).
pub async fn resolve_appeal(
    pool: &PgPool,
    guild_id: u64,
    appeal_id: i64,
    reviewer_id: u64,
    status: &str,
    raw_reason: &str,
) -> ModCaseResult<AppealRow> {
    let clean_status = status.trim().to_ascii_lowercase();
    if !matches!(clean_status.as_str(), "upheld" | "reduced" | "overturned") {
        return Err(ModCaseError::Validation(
            "Resolution status must be upheld, reduced, or overturned.".to_string(),
        ));
    }
    let clean_reason = sanitize_control_chars(raw_reason);
    if clean_reason.is_empty() || clean_reason.chars().count() > 1_000 {
        return Err(ModCaseError::Validation(
            "Please provide a resolution explanation between 1 and 1,000 characters.".to_string(),
        ));
    }

    let existing = get_appeal(pool, guild_id, appeal_id)
        .await?
        .ok_or_else(|| ModCaseError::NotFound(format!("Appeal #{appeal_id} was not found.")))?;

    if existing.status != "pending" {
        return Err(ModCaseError::Conflict(format!(
            "Appeal #{appeal_id} has already been resolved ({}).",
            existing.status
        )));
    }

    // Conflict-of-interest lock: the issuing moderator cannot resolve an appeal of their own action.
    if reviewer_id > 0 && existing.original_moderator_id == reviewer_id as i64 {
        return Err(ModCaseError::Forbidden(
            "Conflict of interest: you cannot review an appeal for a moderation action you issued."
                .to_string(),
        ));
    }

    let mut tx = pool.begin().await?;
    let updated: Option<AppealRow> = sqlx::query_as(
        r#"
        UPDATE moderation_appeals
        SET status = $3,
            reviewer_id = $4,
            reviewer_reason = $5,
            resolved_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2 AND status = 'pending'
        RETURNING id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
                  status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(appeal_id)
    .bind(&clean_status)
    .bind(reviewer_id as i64)
    .bind(&clean_reason)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(resolved) = updated else {
        return Err(ModCaseError::Conflict(format!(
            "Appeal #{appeal_id} has already been resolved by another moderator."
        )));
    };

    sqlx::query(
        r#"
        INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
        VALUES ($1, $2, $3, $4)
        "#,
    )
    .bind(guild_id as i64)
    .bind(resolved.case_id)
    .bind(reviewer_id as i64)
    .bind(format!(
        "[APPEAL {}] {clean_reason}",
        clean_status.to_ascii_uppercase()
    ))
    .execute(&mut *tx)
    .await?;

    // If overturned, also mark the original case voided so it does not count against escalation.
    if clean_status == "overturned" {
        sqlx::query(
            r#"
            UPDATE moderation_logs
            SET voided_at = COALESCE(voided_at, utc_now_iso()),
                voided_by = COALESCE(voided_by, $3),
                void_reason = COALESCE(void_reason, $4)
            WHERE guild_id = $1 AND id = $2
            "#,
        )
        .bind(guild_id as i64)
        .bind(resolved.case_id)
        .bind(reviewer_id as i64)
        .bind(format!("Appeal #{appeal_id} overturned: {clean_reason}"))
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    let _ = moderation::record_action(
        pool,
        guild_id,
        "appeal_resolved",
        u64::try_from(resolved.appellant_id).ok(),
        None,
        reviewer_id,
        &format!(
            "Appeal #{appeal_id} on case #{} marked {clean_status}: {clean_reason}",
            resolved.case_id
        ),
    )
    .await;

    Ok(resolved)
}

/// Auto-uphold all pending appeals past their 72-hour `timeout_at` deadline.
pub async fn expire_overdue_appeals(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<AppealRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let auto_reason = format!(
        "Automatically upheld after the {APPEAL_WINDOW_HOURS}-hour review window elapsed without a staff decision."
    );
    let rows: Vec<AppealRow> = sqlx::query_as(
        r#"
        UPDATE moderation_appeals
        SET status = 'upheld',
            reviewer_id = 0,
            reviewer_reason = $3,
            resolved_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND status = 'pending'
          AND timeout_at <= $2
        RETURNING id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
                  status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .bind(&auto_reason)
    .fetch_all(pool)
    .await?;

    for row in &rows {
        let _ = sqlx::query(
            r#"
            INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
            VALUES ($1, $2, 0, $3)
            "#,
        )
        .bind(guild_id as i64)
        .bind(row.case_id)
        .bind(format!("[APPEAL AUTO-UPHELD] {auto_reason}"))
        .execute(pool)
        .await;
    }

    Ok(rows)
}

// ── Temporary Bans ──────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub async fn create_temp_ban(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    case_id: Option<i64>,
    moderator_id: u64,
    reason: &str,
    duration_minutes: i64,
) -> ModCaseResult<TempBanRow> {
    if !(1..=MAX_TEMP_BAN_MINUTES).contains(&duration_minutes) {
        return Err(ModCaseError::Validation(format!(
            "Temporary ban duration must be between 1 minute and {MAX_TEMP_BAN_MINUTES} minutes (365 days)."
        )));
    }
    let expires_at = (Utc::now() + Duration::minutes(duration_minutes))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE temp_bans
        SET lifted_at = utc_now_iso(),
            lifted_reason = 'Superseded by a newer temporary ban'
        WHERE guild_id = $1 AND user_id = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let row: TempBanRow = sqlx::query_as(
        r#"
        INSERT INTO temp_bans (guild_id, user_id, case_id, moderator_id, reason, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
                  lifted_at, lifted_reason, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(case_id)
    .bind(moderator_id as i64)
    .bind(reason)
    .bind(&expires_at)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn list_active_temp_bans(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<TempBanRow>> {
    let rows: Vec<TempBanRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
               lifted_at, lifted_reason, created_at
        FROM temp_bans
        WHERE guild_id = $1 AND lifted_at IS NULL
        ORDER BY expires_at ASC
        LIMIT 200
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn mark_temp_ban_lifted(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    lifted_reason: &str,
) -> ModCaseResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE temp_bans
        SET lifted_at = utc_now_iso(),
            lifted_reason = $3
        WHERE guild_id = $1 AND user_id = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(lifted_reason)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// DB-first atomic claim of expired temporary bans so the auto-unban worker can unban each once.
pub async fn claim_due_temp_bans(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<TempBanRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<TempBanRow> = sqlx::query_as(
        r#"
        UPDATE temp_bans
        SET lifted_at = utc_now_iso(),
            lifted_reason = 'Temporary ban expired automatically'
        WHERE guild_id = $1 AND lifted_at IS NULL AND expires_at <= $2
        RETURNING id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
                  lifted_at, lifted_reason, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

// ── Moderation Reason Templates ─────────────────────────────────────────────

pub struct TemplateInput<'a> {
    pub name: &'a str,
    pub action: &'a str,
    pub track: &'a str,
    pub reason: &'a str,
    pub default_duration_minutes: Option<i64>,
}

fn validate_template_input(
    input: &TemplateInput<'_>,
) -> ModCaseResult<(String, String, String, String, Option<i64>)> {
    let name = sanitize_control_chars(input.name);
    let name_len = name.chars().count();
    if !(2..=80).contains(&name_len) {
        return Err(ModCaseError::Validation(
            "Template name must be between 2 and 80 characters.".to_string(),
        ));
    }

    let action = input.action.trim().to_ascii_lowercase();
    if !TEMPLATE_ACTIONS.contains(&action.as_str()) {
        return Err(ModCaseError::Validation(
            "Template action must be warn_yellow, warn_red, timeout, kick, ban, or tempban."
                .to_string(),
        ));
    }

    let track = input.track.trim().to_ascii_lowercase();
    if !matches!(track.as_str(), "content" | "conduct") {
        return Err(ModCaseError::Validation(
            "Template track must be `content` or `conduct`.".to_string(),
        ));
    }

    let reason = sanitize_control_chars(input.reason);
    let reason_len = reason.chars().count();
    if !(3..=450).contains(&reason_len) {
        return Err(ModCaseError::Validation(
            "Template reason must be between 3 and 450 characters.".to_string(),
        ));
    }

    let dur = match input.default_duration_minutes {
        Some(m) if !(1..=MAX_TEMP_BAN_MINUTES).contains(&m) => {
            return Err(ModCaseError::Validation(format!(
                "Default duration must be between 1 and {MAX_TEMP_BAN_MINUTES} minutes."
            )));
        }
        other => other,
    };

    Ok((name, action, track, reason, dur))
}

pub async fn list_templates(
    pool: &PgPool,
    guild_id: u64,
) -> ModCaseResult<Vec<ModerationTemplateRow>> {
    let rows: Vec<ModerationTemplateRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, name, action, track, reason, default_duration_minutes,
               created_by, created_at, updated_at
        FROM moderation_templates
        WHERE guild_id = $1
        ORDER BY LOWER(name) ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn create_template(
    pool: &PgPool,
    guild_id: u64,
    created_by: u64,
    input: &TemplateInput<'_>,
) -> ModCaseResult<ModerationTemplateRow> {
    let (name, action, track, reason, dur) = validate_template_input(input)?;
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM moderation_templates WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    if count >= MAX_TEMPLATES_PER_GUILD {
        return Err(ModCaseError::Conflict(format!(
            "A server can have at most {MAX_TEMPLATES_PER_GUILD} moderation templates."
        )));
    }

    let res: Result<ModerationTemplateRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO moderation_templates (
            guild_id, name, action, track, reason, default_duration_minutes, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, guild_id, name, action, track, reason, default_duration_minutes,
                  created_by, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&name)
    .bind(&action)
    .bind(&track)
    .bind(&reason)
    .bind(dur)
    .bind(created_by as i64)
    .fetch_one(pool)
    .await;

    match res {
        Ok(row) => Ok(row),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            Err(ModCaseError::Conflict(format!(
                "A moderation template named `{name}` already exists."
            )))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn update_template(
    pool: &PgPool,
    guild_id: u64,
    template_id: i64,
    input: &TemplateInput<'_>,
) -> ModCaseResult<ModerationTemplateRow> {
    let (name, action, track, reason, dur) = validate_template_input(input)?;
    let res: Result<Option<ModerationTemplateRow>, sqlx::Error> = sqlx::query_as(
        r#"
        UPDATE moderation_templates
        SET name = $3,
            action = $4,
            track = $5,
            reason = $6,
            default_duration_minutes = $7,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING id, guild_id, name, action, track, reason, default_duration_minutes,
                  created_by, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(template_id)
    .bind(&name)
    .bind(&action)
    .bind(&track)
    .bind(&reason)
    .bind(dur)
    .fetch_optional(pool)
    .await;

    match res {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(ModCaseError::NotFound(format!(
            "Moderation template #{template_id} was not found."
        ))),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            Err(ModCaseError::Conflict(format!(
                "Another moderation template named `{name}` already exists."
            )))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn delete_template(
    pool: &PgPool,
    guild_id: u64,
    template_id: i64,
) -> ModCaseResult<bool> {
    let res = sqlx::query("DELETE FROM moderation_templates WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(template_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
