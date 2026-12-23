use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

use crate::db::moderation::{self, ModerationLogRow};
use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake::{self, parse_stored_time};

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
    "softban",
];

pub const VOIDABLE_ACTIONS: &[&str] = &[
    "warn_yellow",
    "warn_red",
    "timeout",
    "kick",
    "ban",
    "tempban",
    "softban",
];

pub const TEMPLATE_ACTIONS: &[&str] = &[
    "warn_yellow",
    "warn_red",
    "timeout",
    "kick",
    "ban",
    "tempban",
];

fn temp_ban_advisory_key(guild_id: u64, user_id: u64) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in b"temp_bans:" {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in guild_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in user_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash as i64
}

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

/// How an appeal stands, in words that members and the team read the same way. The stored status
/// is about the penalty instead: `upheld` means that the appeal was turned down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppealResult {
    Waiting,
    TurnedDown,
    /// Nobody decided in time, so the penalty stands.
    RanOut,
    /// The penalty gets lighter, but it stays on record.
    PartlyAccepted,
    Accepted,
    /// It was closed because the member's data was erased.
    Withdrawn,
}

impl AppealResult {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting for a decision",
            Self::TurnedDown => "Turned down",
            Self::RanOut => "Not decided in time",
            Self::PartlyAccepted => "Partly accepted",
            Self::Accepted => "Accepted",
            Self::Withdrawn => "Withdrawn",
        }
    }
}

impl AppealRow {
    /// Whatever shows or tells someone how an appeal stands, asks this.
    pub fn result(&self) -> AppealResult {
        match self.status.as_str() {
            "pending" => AppealResult::Waiting,
            "overturned" => AppealResult::Accepted,
            "reduced" => AppealResult::PartlyAccepted,
            "withdrawn" => AppealResult::Withdrawn,
            _ if self.ran_out() => AppealResult::RanOut,
            _ => AppealResult::TurnedDown,
        }
    }

    /// What the moderator wrote about the decision. If nobody decided in time, nobody gave a reason.
    pub fn why(&self) -> Option<&str> {
        self.reviewer_reason
            .as_deref()
            .filter(|_| self.result() != AppealResult::RanOut)
    }

    /// What to answer whoever decides about it too late.
    pub fn already_closed(&self) -> ModCaseError {
        ModCaseError::Conflict(format!(
            "Appeal #{} is already closed: {}.",
            self.id,
            self.result().label()
        ))
    }

    /// Whether it was closed by nobody (`0`), once its time was up.
    fn ran_out(&self) -> bool {
        let closed_at = self.resolved_at.as_deref().and_then(parse_stored_time);
        self.reviewer_id == Some(0) && closed_at >= parse_stored_time(&self.timeout_at)
    }
}

/// What became of a penalty that was taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PenaltyNow {
    Lifted,
    /// It was over before anyone took it back.
    HadEnded,
    /// A warning or a kick. Discord has nothing to lift there.
    NotOnDiscord,
    /// They got another one after it. That one applies now, and it stays.
    NewerPenalty,
    /// It still applies, because nobody wanted to lift it or because Discord didn't let the bot.
    NotLifted,
    /// The bot couldn't find out whether it still applies.
    Unknown,
}

/// What became of a penalty on Discord, with a sentence about it for the team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reversal {
    pub now: PenaltyNow,
    pub for_staff: String,
}

impl Reversal {
    pub fn new(now: PenaltyNow, for_staff: impl Into<String>) -> Self {
        Self {
            now,
            for_staff: for_staff.into(),
        }
    }

    /// For a warning or a kick.
    pub fn nothing_to_lift() -> Self {
        Self::new(
            PenaltyNow::NotOnDiscord,
            "There is nothing to lift for a warning or a kick.",
        )
    }

    /// What to tell the team, if there is anything to tell.
    pub fn note(&self) -> Option<&str> {
        (self.now != PenaltyNow::NotOnDiscord).then_some(self.for_staff.as_str())
    }
}

/// Whether Discord keeps up a penalty, so that it can be lifted. A warning or a kick is over at
/// once.
pub fn can_be_lifted(action: &str) -> bool {
    matches!(action, "ban" | "tempban" | "timeout")
}

/// What a penalty is called in a sentence. A temporary ban is a ban, and someone who was banned and
/// let back in right away was kicked.
pub fn penalty_name(action: &str) -> &'static str {
    match action {
        "timeout" => "timeout",
        "ban" | "tempban" => "ban",
        "kick" | "softban" => "kick",
        _ => "warning",
    }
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
    #[sqlx(default)]
    pub confirmation_pending: bool,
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

pub fn is_voidable_action(action: &str) -> bool {
    VOIDABLE_ACTIONS.contains(&action)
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
        LIMIT 500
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

/// Whose ban or timeout someone has, if they have one. The records can't tell whether they do: only
/// Discord knows what applies right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReversalEligibility {
    /// This case's, so it may be lifted. When the case corresponds to an active temporary ban row,
    /// carries that exact `temp_bans.id` so only it is marked lifted.
    Allowed { active_temp_ban_id: Option<i64> },
    /// Another one's, which stays. `newer` is its case, if there is one.
    Replaced { newer: Option<i64> },
    /// Nothing may be lifted on Discord, for this reason.
    Skip(Reversal),
}

/// Verify whether `case_id` is still the target user's latest non-voided ban/timeout case
/// (and, for `tempban`, matches the currently active `temp_bans.case_id`).
/// Works both immediately before and immediately after `void_case` marks `case_id` voided.
pub async fn check_case_reversal_eligibility(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    action: &str,
    target_user_id: u64,
) -> ModCaseResult<ReversalEligibility> {
    let skip = |for_staff: String| {
        Ok(ReversalEligibility::Skip(Reversal::new(
            PenaltyNow::Unknown,
            for_staff,
        )))
    };
    let action_family: &[&str] = match action {
        "ban" | "tempban" => &["ban", "tempban"],
        "timeout" => &["timeout"],
        _ => return Ok(ReversalEligibility::Skip(Reversal::nothing_to_lift())),
    };
    let name = penalty_name(action);

    let Some(case_row) = get_case(pool, guild_id, case_id).await? else {
        return skip(format!(
            "Case #{case_id} wasn't found, so the {name} wasn't lifted."
        ));
    };
    if case_row.target_user_id != Some(target_user_id as i64) || case_row.action != action {
        return skip(format!(
            "Case #{case_id} is about someone or something else, so the {name} wasn't lifted."
        ));
    }

    // The case itself always counts, so without a newer one this is the case itself.
    let newer: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM moderation_logs
        WHERE guild_id = $1
          AND target_user_id = $2
          AND action = ANY($3)
          AND (voided_at IS NULL OR id = $4)
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(target_user_id as i64)
    .bind(action_family)
    .bind(case_id)
    .fetch_optional(pool)
    .await?
    .filter(|latest: &i64| *latest != case_id);
    if newer.is_some() {
        return Ok(ReversalEligibility::Replaced { newer });
    }

    let timer = match action {
        "ban" | "tempban" => get_active_temp_ban(pool, guild_id, target_user_id).await?,
        _ => None,
    };
    match timer {
        Some(timer) if timer.case_id == Some(case_id) => Ok(ReversalEligibility::Allowed {
            active_temp_ban_id: Some(timer.id),
        }),
        Some(timer) => Ok(ReversalEligibility::Replaced {
            newer: timer.case_id,
        }),
        // Its time was up, or someone replaced it. A ban they have now isn't this one.
        None if action == "tempban" => Ok(ReversalEligibility::Replaced { newer: None }),
        None => Ok(ReversalEligibility::Allowed {
            active_temp_ban_id: None,
        }),
    }
}

/// Result of voiding a disciplinary moderation case (`MOD-14`), carrying any pending appeal
/// that was automatically overturned in the same transaction (so callers can DM the appellant)
/// and any linked active `warnings` row that was automatically marked inactive.
#[derive(Debug, Clone)]
pub struct VoidCaseOutcome {
    pub case: ModerationLogRow,
    pub auto_overturned_appeal: Option<AppealRow>,
    pub resolved_warning_id: Option<i64>,
}

/// When a `warn_yellow` or `warn_red` moderation case is voided or overturned via appeal,
/// locate and mark the corresponding active `warnings` row inactive in the same transaction
/// so `/warnings`, `/dossier`, and the Flags & Warnings dashboard never display an overturned
/// or voided warning as still active (`MOD-14`).
async fn resolve_linked_warning_for_case_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: u64,
    case: &ModerationLogRow,
    resolved_by: u64,
    resolution_note: &str,
) -> sqlx::Result<Option<i64>> {
    let warning_type = match case.action.as_str() {
        "warn_yellow" => "yellow",
        "warn_red" => "red",
        _ => return Ok(None),
    };
    let Some(target_user_id) = case.target_user_id else {
        return Ok(None);
    };
    let note = serde_snowflake::truncate_chars(resolution_note, 300);
    let (window_start, window_end) = match DateTime::parse_from_rfc3339(&case.created_at) {
        Ok(dt) => {
            let utc = dt.with_timezone(&Utc);
            (
                Some(
                    (utc - Duration::seconds(120))
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string(),
                ),
                Some(
                    (utc + Duration::seconds(120))
                        .format("%Y-%m-%dT%H:%M:%SZ")
                        .to_string(),
                ),
            )
        }
        Err(_) => (None, None),
    };

    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        WITH candidate AS (
            SELECT id
            FROM warnings
            WHERE guild_id = $1
              AND user_id = $2
              AND moderator_id = $3
              AND warning_type = $4
              AND reason = $5
              AND channel_id IS NOT DISTINCT FROM $6
              AND is_active = TRUE
              AND deleted_at IS NULL
              AND ($7::text IS NULL OR created_at >= $7)
              AND ($8::text IS NULL OR created_at <= $8)
            ORDER BY id DESC
            LIMIT 1
            FOR UPDATE SKIP LOCKED
        )
        UPDATE warnings w
        SET is_active = FALSE,
            resolved_by = $9,
            resolved_at = utc_now_iso(),
            resolution_note = $10
        FROM candidate
        WHERE w.id = candidate.id
        RETURNING w.id
        "#,
    )
    .bind(guild_id as i64)
    .bind(target_user_id)
    .bind(case.moderator_id)
    .bind(warning_type)
    .bind(&case.reason)
    .bind(case.channel_id)
    .bind(window_start.as_deref())
    .bind(window_end.as_deref())
    .bind(resolved_by as i64)
    .bind(&note)
    .fetch_optional(&mut **tx)
    .await?;

    Ok(row.map(|(id,)| id))
}

/// Void a disciplinary moderation case while preserving its immutable audit record.
/// Automatically records an internal `[VOIDED]` comment, marks any linked active warning inactive,
/// closes any pending appeal for the case (returning it so callers can DM the appellant),
/// and records a `case_voided` audit log.
pub async fn void_case_with_outcome(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    actor_id: u64,
    raw_reason: &str,
) -> ModCaseResult<VoidCaseOutcome> {
    let clean_reason = sanitize_control_chars(raw_reason);
    if clean_reason.is_empty() || clean_reason.chars().count() > 500 {
        return Err(ModCaseError::Validation(
            "Please provide a void reason between 1 and 500 characters.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;
    let existing: Option<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .fetch_optional(&mut *tx)
    .await?;

    let existing = existing.ok_or_else(|| {
        ModCaseError::NotFound(format!("Moderation case #{case_id} was not found."))
    })?;
    if !is_voidable_action(&existing.action) {
        return Err(ModCaseError::Validation(format!(
            "Action `{}` is not a disciplinary moderation case and cannot be voided.",
            existing.action
        )));
    }
    if existing.voided_at.is_some() {
        return Err(ModCaseError::Conflict(format!(
            "Case #{case_id} has already been voided."
        )));
    }

    let updated: Option<ModerationLogRow> = sqlx::query_as(
        r#"
        UPDATE moderation_logs
        SET voided_at = utc_now_iso(),
            voided_by = $3,
            void_reason = $4
        WHERE guild_id = $1 AND id = $2 AND voided_at IS NULL AND action = ANY($5)
        RETURNING id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
                  voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(actor_id as i64)
    .bind(&clean_reason)
    .bind(VOIDABLE_ACTIONS)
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

    let resolved_warning_id = resolve_linked_warning_for_case_tx(
        &mut tx,
        guild_id,
        &voided,
        actor_id,
        &format!("Case #{case_id} voided: {clean_reason}"),
    )
    .await?;

    // Auto-close any pending appeal for this case inside the same transaction so the
    // 72h appeal-timeout task never closes an appeal for an already-voided case as unanswered,
    // and return the full `AppealRow` so callers can notify the waiting appellant via DM.
    let auto_close_reason = format!("The moderators took this penalty back: {clean_reason}");
    let closed_appeal: Option<AppealRow> = sqlx::query_as(
        r#"
        UPDATE moderation_appeals
        SET status = 'overturned',
            reviewer_id = $3,
            reviewer_reason = $4,
            resolved_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND case_id = $2
          AND status = 'pending'
        RETURNING id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
                  status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .bind(actor_id as i64)
    .bind(&auto_close_reason)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(ref appeal) = closed_appeal {
        sqlx::query(
            r#"
            INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
            VALUES ($1, $2, $3, $4)
            "#,
        )
        .bind(guild_id as i64)
        .bind(case_id)
        .bind(actor_id as i64)
        .bind(format!(
            "Appeal #{}: {}. Case #{case_id} was voided: {clean_reason}",
            appeal.id,
            appeal.result().label()
        ))
        .execute(&mut *tx)
        .await?;
    }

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

    Ok(VoidCaseOutcome {
        case: voided,
        auto_overturned_appeal: closed_appeal,
        resolved_warning_id,
    })
}

/// Void a disciplinary moderation case while preserving its immutable audit record.
/// Automatically records an internal `[VOIDED]` comment, marks any linked active warning inactive,
/// closes any pending appeal for the case, and records a `case_voided` audit log.
pub async fn void_case(
    pool: &PgPool,
    guild_id: u64,
    case_id: i64,
    actor_id: u64,
    raw_reason: &str,
) -> ModCaseResult<ModerationLogRow> {
    void_case_with_outcome(pool, guild_id, case_id, actor_id, raw_reason)
        .await
        .map(|outcome| outcome.case)
}

/// List recent non-voided disciplinary cases for `/modundo` autocomplete.
pub async fn list_recent_voidable_cases(
    pool: &PgPool,
    guild_id: u64,
    search: Option<&str>,
    limit: i64,
) -> ModCaseResult<Vec<ModerationLogRow>> {
    let raw = search.map(str::trim).filter(|s| !s.is_empty());
    let numeric_id = raw
        .map(|s| s.trim_start_matches('#').trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<i64>().ok());
    let escaped = raw.map(|s| {
        let stripped = s.strip_prefix('#').unwrap_or(s);
        crate::db::escape_like_pattern(stripped)
    });

    let rows: Vec<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1
          AND voided_at IS NULL
          AND action = ANY($2)
          AND ($3::text IS NULL
               OR ($4::bigint IS NOT NULL AND id = $4)
               OR CAST(id AS TEXT) LIKE '%' || $3 || '%' ESCAPE '\'
               OR LOWER(action) LIKE '%' || LOWER($3) || '%' ESCAPE '\'
               OR LOWER(reason) LIKE '%' || LOWER($3) || '%' ESCAPE '\')
        ORDER BY CASE WHEN $4::bigint IS NOT NULL AND id = $4 THEN 0 ELSE 1 END,
                 created_at DESC, id DESC
        LIMIT $5
        "#,
    )
    .bind(guild_id as i64)
    .bind(VOIDABLE_ACTIONS)
    .bind(escaped.as_deref())
    .bind(numeric_id)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;
    Ok(rows)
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

/// Fetch an appeal together with its authoritative case target and original moderator IDs,
/// falling back to `moderation_logs` when `appellant_id` or `original_moderator_id` was
/// anonymized to `0` by GDPR erasure (`CHAOS-01`).
///
/// Returns `(appeal, effective_target_user_id, effective_original_moderator_id)`.
pub async fn get_appeal_with_case_target(
    pool: &PgPool,
    guild_id: u64,
    appeal_id: i64,
) -> ModCaseResult<Option<(AppealRow, Option<u64>, i64)>> {
    #[derive(sqlx::FromRow)]
    struct AppealWithCaseRow {
        id: i64,
        guild_id: i64,
        case_id: i64,
        appellant_id: i64,
        original_moderator_id: i64,
        action: String,
        reason: String,
        status: String,
        reviewer_id: Option<i64>,
        reviewer_reason: Option<String>,
        timeout_at: String,
        resolved_at: Option<String>,
        created_at: String,
        updated_at: String,
        effective_target_user_id: Option<i64>,
        effective_original_moderator_id: i64,
    }

    let row: Option<AppealWithCaseRow> = sqlx::query_as(
        r#"
        SELECT a.id, a.guild_id, a.case_id, a.appellant_id, a.original_moderator_id, a.action, a.reason,
               a.status, a.reviewer_id, a.reviewer_reason, a.timeout_at, a.resolved_at, a.created_at, a.updated_at,
               COALESCE(NULLIF(a.appellant_id, 0), ml.target_user_id) AS effective_target_user_id,
               COALESCE(NULLIF(a.original_moderator_id, 0), ml.moderator_id, 0) AS effective_original_moderator_id
        FROM moderation_appeals a
        LEFT JOIN moderation_logs ml
               ON ml.guild_id = a.guild_id AND ml.id = a.case_id
        WHERE a.guild_id = $1 AND a.id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(appeal_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| {
        let effective_target = r
            .effective_target_user_id
            .and_then(serde_snowflake::from_db_id)
            .map(|nz| nz.get());
        let effective_orig_mod = r.effective_original_moderator_id;
        let appeal = AppealRow {
            id: r.id,
            guild_id: r.guild_id,
            case_id: r.case_id,
            appellant_id: r.appellant_id,
            original_moderator_id: r.original_moderator_id,
            action: r.action,
            reason: r.reason,
            status: r.status,
            reviewer_id: r.reviewer_id,
            reviewer_reason: r.reviewer_reason,
            timeout_at: r.timeout_at,
            resolved_at: r.resolved_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        };
        (appeal, effective_target, effective_orig_mod)
    }))
}

/// Fetch appeals matching any of `case_ids` in `guild_id`, including GDPR-erased/withdrawn rows
/// where `appellant_id = 0` (`CHAOS-01`).
pub async fn list_appeals_for_case_ids(
    pool: &PgPool,
    guild_id: u64,
    case_ids: &[i64],
) -> ModCaseResult<Vec<AppealRow>> {
    if case_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<AppealRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, case_id, appellant_id, original_moderator_id, action, reason,
               status, reviewer_id, reviewer_reason, timeout_at, resolved_at, created_at, updated_at
        FROM moderation_appeals
        WHERE guild_id = $1 AND case_id = ANY($2)
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows)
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

    let mut tx = pool.begin().await?;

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
    .fetch_one(&mut *tx)
    .await?;
    if recent_count > 0 {
        return Err(ModCaseError::RateLimited(
            "Please wait a minute before submitting another appeal.".to_string(),
        ));
    }

    // Lock the case row so concurrent void_case cannot race past our voided_at check.
    let case: Option<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(case_id)
    .fetch_optional(&mut *tx)
    .await?;
    let case =
        case.ok_or_else(|| ModCaseError::NotFound(format!("Case #{case_id} was not found.")))?;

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
    .fetch_optional(&mut *tx)
    .await?;

    let row = inserted.ok_or_else(|| {
        ModCaseError::Conflict(format!("Case #{case_id} has already been appealed."))
    })?;
    tx.commit().await?;
    Ok(row)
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
        && !matches!(
            st,
            "pending" | "upheld" | "reduced" | "overturned" | "withdrawn"
        )
    {
        return Err(ModCaseError::Validation(
            "Status filter must be pending, upheld, reduced, overturned, or withdrawn.".to_string(),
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
        ORDER BY status = 'pending' DESC,
                 CASE WHEN status = 'pending' THEN timeout_at END ASC,
                 created_at DESC, id DESC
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

/// Why each of these cases was opened, by its number.
pub async fn reasons_of_cases(
    pool: &PgPool,
    guild_id: u64,
    cases: &[i64],
) -> sqlx::Result<HashMap<i64, String>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, reason FROM moderation_logs WHERE guild_id = $1 AND id = ANY($2)",
    )
    .bind(guild_id as i64)
    .bind(cases)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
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

/// Return distinct guild IDs where `user_id` has at least one non-voided appealable moderation
/// case or an existing appeal, enabling kicked/banned users in non-primary guilds to select
/// their server on `/appeals` (`MOD-11`).
pub async fn list_guilds_with_user_appealable_cases(
    pool: &PgPool,
    user_id: u64,
) -> ModCaseResult<Vec<u64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT DISTINCT guild_id
        FROM (
            SELECT guild_id
            FROM moderation_logs
            WHERE target_user_id = $1
              AND voided_at IS NULL
              AND action = ANY($2)
            UNION
            SELECT guild_id
            FROM moderation_appeals
            WHERE appellant_id = $1
        ) AS g
        WHERE guild_id > 0
        "#,
    )
    .bind(user_id as i64)
    .bind(APPEALABLE_ACTIONS)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(gid,)| serde_snowflake::from_db_id(gid).map(|nz| nz.get()))
        .collect())
}

/// List a user's non-voided, unappealed disciplinary cases for `/appeal submit` autocomplete.
pub async fn list_user_unappealed_cases(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> ModCaseResult<Vec<ModerationLogRow>> {
    let rows: Vec<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT m.id, m.guild_id, m.action, m.target_user_id, m.channel_id, m.moderator_id, m.reason,
               m.voided_at, m.voided_by, m.void_reason, m.track, m.severity_weight, m.duration_minutes, m.created_at
        FROM moderation_logs m
        WHERE m.guild_id = $1
          AND m.target_user_id = $2
          AND m.voided_at IS NULL
          AND m.action = ANY($3)
          AND NOT EXISTS (
              SELECT 1 FROM moderation_appeals a
              WHERE a.guild_id = m.guild_id AND a.case_id = m.id
          )
        ORDER BY m.created_at DESC, m.id DESC
        LIMIT 25
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(APPEALABLE_ACTIONS)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Nobody decides about their own penalty, or about one they gave. `reviewer_id` is `0` for the
/// sign-in on this computer that only exists while developing.
pub fn check_not_involved(
    reviewer_id: u64,
    member_id: Option<u64>,
    issuer_id: i64,
) -> Result<(), &'static str> {
    if reviewer_id == 0 {
        Ok(())
    } else if member_id == Some(reviewer_id) {
        Err("This is about you, so someone else has to decide.")
    } else if issuer_id == reviewer_id as i64 {
        Err("You gave this penalty, so someone else has to decide.")
    } else {
        Ok(())
    }
}

/// Resolve a pending appeal with dual conflict-of-interest locks
/// (`reviewer_id != original_moderator_id` AND `reviewer_id != appellant_id` when `reviewer_id > 0`)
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

    let (existing, effective_target_uid, effective_orig_mod_id) =
        get_appeal_with_case_target(pool, guild_id, appeal_id)
            .await?
            .ok_or_else(|| ModCaseError::NotFound(format!("Appeal #{appeal_id} was not found.")))?;

    if existing.status != "pending" {
        return Err(existing.already_closed());
    }

    // Conflict-of-interest lock using COALESCE(NULLIF(a.appellant_id, 0), ml.target_user_id) and
    // COALESCE(NULLIF(a.original_moderator_id, 0), ml.moderator_id) so GDPR erasure cannot bypass COI (`CHAOS-01`).
    check_not_involved(reviewer_id, effective_target_uid, effective_orig_mod_id)
        .map_err(|why| ModCaseError::Forbidden(why.to_string()))?;

    let mut tx = pool.begin().await?;
    let updated: Option<AppealRow> = sqlx::query_as(
        r#"
        UPDATE moderation_appeals a
        SET status = $3,
            reviewer_id = $4,
            reviewer_reason = $5,
            resolved_at = utc_now_iso(),
            updated_at = utc_now_iso()
        FROM moderation_logs ml
        WHERE a.guild_id = $1
          AND a.id = $2
          AND ml.guild_id = a.guild_id
          AND ml.id = a.case_id
          AND a.status = 'pending'
          AND (
              $4 <= 0
              OR (
                  COALESCE(NULLIF(a.original_moderator_id, 0), ml.moderator_id, 0) <> $4
                  AND COALESCE(NULLIF(a.appellant_id, 0), ml.target_user_id, 0) <> $4
              )
          )
        RETURNING a.id, a.guild_id, a.case_id, a.appellant_id, a.original_moderator_id, a.action, a.reason,
                  a.status, a.reviewer_id, a.reviewer_reason, a.timeout_at, a.resolved_at, a.created_at, a.updated_at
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
        "Appeal #{appeal_id}: {}. {clean_reason}",
        resolved.result().label()
    ))
    .execute(&mut *tx)
    .await?;

    // If overturned, also mark the original case voided so it does not count against escalation,
    // and mark any linked active `warnings` row inactive in the same transaction (`MOD-14`).
    if clean_status == "overturned" {
        let overturn_note = format!("Appeal #{appeal_id} was accepted: {clean_reason}");
        let voided_case: Option<ModerationLogRow> = sqlx::query_as(
            r#"
            UPDATE moderation_logs
            SET voided_at = COALESCE(voided_at, utc_now_iso()),
                voided_by = COALESCE(voided_by, $3),
                void_reason = COALESCE(void_reason, $4)
            WHERE guild_id = $1 AND id = $2
            RETURNING id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
                      voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
            "#,
        )
        .bind(guild_id as i64)
        .bind(resolved.case_id)
        .bind(reviewer_id as i64)
        .bind(&overturn_note)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(ref case_row) = voided_case {
            resolve_linked_warning_for_case_tx(
                &mut tx,
                guild_id,
                case_row,
                reviewer_id,
                &overturn_note,
            )
            .await?;
        }
    }

    tx.commit().await?;

    let _ = moderation::record_action(
        pool,
        guild_id,
        "appeal_resolved",
        effective_target_uid,
        None,
        reviewer_id,
        &format!(
            "Appeal #{appeal_id} about Case #{}: {}. {clean_reason}",
            resolved.case_id,
            resolved.result().label()
        ),
    )
    .await;

    Ok(resolved)
}

/// Closes the appeals that nobody decided about in time. The penalties stand.
pub async fn expire_overdue_appeals(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<AppealRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let auto_reason =
        format!("Nobody decided within {APPEAL_WINDOW_HOURS} hours, so the penalty stands.");
    let rows: Vec<AppealRow> = sqlx::query_as(
        r#"
        UPDATE moderation_appeals a
        SET status = 'upheld',
            reviewer_id = 0,
            reviewer_reason = $3,
            resolved_at = utc_now_iso(),
            updated_at = utc_now_iso()
        FROM moderation_logs m
        WHERE a.guild_id = $1
          AND a.status = 'pending'
          AND a.timeout_at <= $2
          AND m.guild_id = a.guild_id
          AND m.id = a.case_id
          AND m.voided_at IS NULL
        RETURNING a.id, a.guild_id, a.case_id, a.appellant_id, a.original_moderator_id, a.action, a.reason,
                  a.status, a.reviewer_id, a.reviewer_reason, a.timeout_at, a.resolved_at, a.created_at, a.updated_at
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
        .bind(format!(
            "Appeal #{}: {}. {auto_reason}",
            row.id,
            row.result().label()
        ))
        .execute(pool)
        .await;
    }

    Ok(rows)
}

/// The appeals that run out within `hours` and that the team wasn't reminded of yet, the most
/// urgent first.
pub async fn appeals_to_remind_of(
    pool: &PgPool,
    guild_id: u64,
    hours: i64,
    limit: i64,
) -> ModCaseResult<Vec<AppealRow>> {
    let before = (Utc::now() + Duration::hours(hours))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let rows = sqlx::query_as(
        r#"
        SELECT a.id, a.guild_id, a.case_id, a.appellant_id, a.original_moderator_id, a.action, a.reason,
               a.status, a.reviewer_id, a.reviewer_reason, a.timeout_at, a.resolved_at, a.created_at, a.updated_at
        FROM moderation_appeals a
        JOIN moderation_logs m ON m.guild_id = a.guild_id AND m.id = a.case_id
        WHERE a.guild_id = $1
          AND a.status = 'pending'
          AND a.reminded_at IS NULL
          AND a.timeout_at <= $2
          AND m.voided_at IS NULL
        ORDER BY a.timeout_at, a.id
        LIMIT $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn mark_appeals_reminded(
    pool: &PgPool,
    guild_id: u64,
    appeals: &[i64],
) -> ModCaseResult<()> {
    sqlx::query(
        "UPDATE moderation_appeals SET reminded_at = utc_now_iso()
         WHERE guild_id = $1 AND id = ANY($2)",
    )
    .bind(guild_id as i64)
    .bind(appeals)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Temporary Bans ──────────────────────────────────────────────────────────

/// A Discord-bound case with an already committed expiry. Neither identifier is optional.
#[derive(Debug)]
pub struct PreparedTempBan {
    pub case_id: i64,
    pub timer_id: i64,
    pub expires_at: DateTime<Utc>,
    pub reason: String,
}

/// Record intent before contacting Discord. Pending attempts carry no disciplinary weight,
/// and never replace an existing timer before the original ban is resolved.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_temp_ban(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
    case_reason: &str,
    duration_minutes: i64,
) -> ModCaseResult<PreparedTempBan> {
    if !(1..=MAX_TEMP_BAN_MINUTES).contains(&duration_minutes) {
        return Err(ModCaseError::Validation(
            "Invalid temporary ban duration.".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(temp_ban_advisory_key(guild_id, user_id))
        .execute(&mut *tx)
        .await?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM temp_bans WHERE guild_id=$1 AND user_id=$2 AND lifted_at IS NULL)",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;
    if active {
        return Err(ModCaseError::Conflict(
            "A temporary ban or pending attempt already exists. Check that case before trying again.".into(),
        ));
    }
    let case_id: i64 = sqlx::query_scalar(
        "INSERT INTO moderation_logs
         (guild_id, action, target_user_id, channel_id, moderator_id, reason, duration_minutes, severity_weight)
         VALUES ($1, 'tempban_pending', $2, $3, $4, $5, $6, 0) RETURNING id",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(channel_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(sanitize_control_chars(case_reason))
    .bind(duration_minutes)
    .fetch_one(&mut *tx)
    .await?;
    let expires_at = Utc::now() + Duration::minutes(duration_minutes);
    let reason = sanitize_control_chars(reason);
    let timer_id: i64 = sqlx::query_scalar(
        "INSERT INTO temp_bans (guild_id, user_id, case_id, moderator_id, reason, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(case_id)
    .bind(moderator_id as i64)
    .bind(&reason)
    .bind(expires_at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(PreparedTempBan {
        case_id,
        timer_id,
        expires_at,
        reason,
    })
}

/// Finish only the original pending attempt. An absent or different live ban must never
/// cause us to cancel a different timer or count this attempt as a confirmed sanction.
pub async fn finish_pending_temp_ban(
    pool: &PgPool,
    guild_id: u64,
    timer_id: i64,
    case_id: i64,
    confirmed: bool,
) -> ModCaseResult<bool> {
    let mut tx = pool.begin().await?;
    let row: Option<String> = sqlx::query_scalar(
        "SELECT m.action FROM temp_bans t
         JOIN moderation_logs m ON m.id=t.case_id AND m.guild_id=t.guild_id
            AND m.target_user_id=t.user_id
         WHERE t.guild_id=$1 AND t.id=$2 AND t.case_id=$3 AND t.lifted_at IS NULL
         FOR UPDATE OF t, m",
    )
    .bind(guild_id as i64)
    .bind(timer_id)
    .bind(case_id)
    .fetch_optional(&mut *tx)
    .await?;
    if row.as_deref() != Some("tempban_pending") {
        tx.commit().await?;
        return Ok(false);
    }
    let action = if confirmed {
        "tempban"
    } else {
        "tempban_unconfirmed"
    };
    sqlx::query("UPDATE moderation_logs SET action=$1, severity_weight=$2 WHERE id=$3")
        .bind(action)
        .bind(moderation::default_severity_weight(action))
        .bind(case_id)
        .execute(&mut *tx)
        .await?;
    if !confirmed {
        sqlx::query(
            "UPDATE temp_bans SET lifted_at=utc_now_iso(), lifted_reason='Temporary ban not confirmed'
             WHERE id=$1 AND case_id=$2",
        )
        .bind(timer_id)
        .bind(case_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Allow time for the initial DM and Discord request. A crash or a lost response can
/// leave a pending case even though the timer itself is already ready for expiry.
pub async fn list_pending_temp_bans(
    pool: &PgPool,
    guild_id: u64,
) -> ModCaseResult<Vec<TempBanRow>> {
    let cutoff = (Utc::now() - Duration::seconds(60))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let rows = sqlx::query_as(
        "SELECT t.id, t.guild_id, t.user_id, t.case_id, t.moderator_id, t.reason,
                t.expires_at, t.lifted_at, t.lifted_reason, t.created_at
         FROM moderation_logs m JOIN temp_bans t ON t.case_id=m.id AND t.guild_id=m.guild_id
         WHERE m.guild_id=$1 AND m.action='tempban_pending' AND t.lifted_at IS NULL
           AND t.created_at <= $2
         ORDER BY t.expires_at, t.id LIMIT 100",
    )
    .bind(guild_id as i64)
    .bind(cutoff)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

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
    let clean_reason = sanitize_control_chars(reason);
    let expires_at = (Utc::now() + Duration::minutes(duration_minutes))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(temp_ban_advisory_key(guild_id, user_id))
        .execute(&mut *tx)
        .await?;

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
    .bind(&clean_reason)
    .bind(&expires_at)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn get_active_temp_ban(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> ModCaseResult<Option<TempBanRow>> {
    let row: Option<TempBanRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
               lifted_at, lifted_reason, created_at,
               EXISTS (SELECT 1 FROM moderation_logs m
                       WHERE m.id=temp_bans.case_id AND m.guild_id=temp_bans.guild_id
                         AND m.action='tempban_pending') AS confirmation_pending
        FROM temp_bans
        WHERE guild_id = $1 AND user_id = $2 AND lifted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_active_temp_bans(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<TempBanRow>> {
    let rows: Vec<TempBanRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
               lifted_at, lifted_reason, created_at,
               EXISTS (SELECT 1 FROM moderation_logs m
                       WHERE m.id=temp_bans.case_id AND m.guild_id=temp_bans.guild_id
                         AND m.action='tempban_pending') AS confirmation_pending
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
    let clean_lifted = sanitize_control_chars(lifted_reason);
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
    .bind(&clean_lifted)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// List expired active temporary bans ready for unban attempt (respecting retry backoff).
/// Does NOT mark `lifted_at` so transient Discord API failures can be retried cleanly.
pub async fn list_due_temp_bans(pool: &PgPool, guild_id: u64) -> ModCaseResult<Vec<TempBanRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<TempBanRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, case_id, moderator_id, reason, expires_at,
               lifted_at, lifted_reason, created_at
        FROM temp_bans
        WHERE guild_id = $1
          AND lifted_at IS NULL
          AND expires_at <= $2
          AND (next_retry_at IS NULL OR next_retry_at <= $2)
        ORDER BY expires_at ASC, id ASC
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Atomically mark a specific temp-ban row lifted after Discord confirms the unban (or 404).
pub async fn mark_temp_ban_lifted_by_id(
    pool: &PgPool,
    guild_id: u64,
    temp_ban_id: i64,
    lifted_reason: &str,
) -> ModCaseResult<bool> {
    let clean_lifted = sanitize_control_chars(lifted_reason);
    let res = sqlx::query(
        r#"
        UPDATE temp_bans
        SET lifted_at = utc_now_iso(),
            lifted_reason = $3,
            next_retry_at = NULL
        WHERE guild_id = $1 AND id = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(temp_ban_id)
    .bind(&clean_lifted)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Record a transient Discord API error while lifting an expired temp ban, scheduling exponential
/// retry backoff (1m, 2m, 4m, 8m, 16m, capped at 30m) without marking `lifted_at`.
pub async fn record_temp_ban_retry_failure(
    pool: &PgPool,
    guild_id: u64,
    temp_ban_id: i64,
) -> ModCaseResult<i64> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT retry_count
        FROM temp_bans
        WHERE guild_id = $1 AND id = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(temp_ban_id)
    .fetch_optional(pool)
    .await?;
    let next_count = row.map(|(c,)| c + 1).unwrap_or(1);
    let backoff_mins = (1_i64 << (next_count - 1).min(5)).min(30);
    let next_retry_at = (Utc::now() + Duration::minutes(backoff_mins))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query(
        r#"
        UPDATE temp_bans
        SET retry_count = $3,
            next_retry_at = $4
        WHERE guild_id = $1 AND id = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(temp_ban_id)
    .bind(next_count)
    .bind(&next_retry_at)
    .execute(pool)
    .await?;
    Ok(next_count)
}

/// DB-first atomic claim of expired temporary bans (retained for compatibility; the background
/// expiry worker uses `list_due_temp_bans` + `mark_temp_ban_lifted_by_id` to retry transient errors).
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

#[cfg(test)]
mod tests {
    use super::*;

    fn appeal(status: &str, reviewer_id: Option<i64>, closed_at: Option<&str>) -> AppealRow {
        AppealRow {
            id: 1,
            guild_id: 700,
            case_id: 42,
            appellant_id: 5,
            original_moderator_id: 6,
            action: "timeout".to_string(),
            reason: "It was a joke between friends.".to_string(),
            status: status.to_string(),
            reviewer_id,
            reviewer_reason: None,
            timeout_at: "2026-12-10T12:00:00Z".to_string(),
            resolved_at: closed_at.map(str::to_string),
            created_at: "2026-12-07T12:00:00Z".to_string(),
            updated_at: "2026-12-07T12:00:00Z".to_string(),
        }
    }

    #[test]
    fn the_result_is_about_the_appeal_and_not_about_the_penalty() {
        let in_time = Some("2026-12-08T09:00:00Z");
        for (status, result) in [
            ("upheld", AppealResult::TurnedDown),
            ("reduced", AppealResult::PartlyAccepted),
            ("overturned", AppealResult::Accepted),
        ] {
            assert_eq!(appeal(status, Some(8), in_time).result(), result);
        }
        assert_eq!(
            appeal("pending", None, None).result(),
            AppealResult::Waiting
        );
        assert_eq!(
            appeal("withdrawn", None, None).result(),
            AppealResult::Withdrawn
        );
    }

    #[test]
    fn an_appeal_ran_out_only_if_nobody_closed_it() {
        let late = Some("2026-12-10T12:10:00Z");
        assert_eq!(
            appeal("upheld", Some(0), late).result(),
            AppealResult::RanOut
        );
        // Someone decided just before the bot came around to close it.
        assert_eq!(
            appeal("upheld", Some(8), late).result(),
            AppealResult::TurnedDown
        );
        // Someone decided, and had their own data erased later.
        assert_eq!(
            appeal("upheld", None, late).result(),
            AppealResult::TurnedDown
        );
        // Someone decided while developing, where nobody has an account.
        assert_eq!(
            appeal("upheld", Some(0), Some("2026-12-08T09:00:00Z")).result(),
            AppealResult::TurnedDown
        );
    }
}
