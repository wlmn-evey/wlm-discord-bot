use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use url::Url;

use crate::db::announcements::{AnnouncementError, validate_iana_timezone_db};
use crate::db::escape_like_pattern;
use crate::db::networks;
use crate::db::privacy::{self, sanitize_control_chars};
use crate::serde_snowflake;

pub const DISPLAY_NAME_MAX_LEN: usize = 100;
pub const PRONOUNS_MAX_LEN: usize = 50;
pub const BIO_MAX_LEN: usize = 500;
pub const LOCATION_MAX_LEN: usize = 100;
pub const TIMEZONE_MAX_LEN: usize = 50;
pub const AVATAR_URL_MAX_LEN: usize = 500;
pub const MEMBER_SEARCH_MAX_LEN: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    Validation(String),
    Conflict(String),
    NotFound(String),
    Database(String),
}

impl ProfileError {
    /// User-safe error message suitable for Discord responses (never leaks raw SQL / DB details).
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(m) | Self::Conflict(m) | Self::NotFound(m) => m.clone(),
            Self::Database(_) => {
                "A temporary database error occurred. Please try again in a moment.".to_string()
            }
        }
    }
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::Conflict(m) | Self::NotFound(m) | Self::Database(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for ProfileError {}

impl From<sqlx::Error> for ProfileError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type ProfileResult<T> = Result<T, ProfileError>;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct MemberProfileRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub display_name: String,
    pub pronouns: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub timezone: Option<String>,
    pub birthday_month: Option<i16>,
    pub birthday_day: Option<i16>,
    pub avatar_url: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// PII-hidden list summary (omits birthday, location, timezone, bio, pronouns per security rules).
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct MemberProfileListItem {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct UpsertMemberProfileInput {
    pub display_name: String,
    pub pronouns: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub timezone: Option<String>,
    pub birthday_month: Option<i16>,
    pub birthday_day: Option<i16>,
    pub avatar_url: Option<String>,
}

fn clean_opt_field(
    raw: Option<&str>,
    max_len: usize,
    label: &str,
    allow_newlines: bool,
) -> ProfileResult<Option<String>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let mut cleaned = sanitize_control_chars(s);
    if !allow_newlines {
        cleaned = cleaned.replace(['\n', '\t'], " ").trim().to_string();
    }
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > max_len {
        return Err(ProfileError::Validation(format!(
            "{label} cannot exceed {max_len} characters."
        )));
    }
    Ok(Some(cleaned))
}

pub fn validate_birthday(
    month: Option<i16>,
    day: Option<i16>,
) -> ProfileResult<(Option<i16>, Option<i16>)> {
    match (month, day) {
        (None, None) => Ok((None, None)),
        (Some(_), None) | (None, Some(_)) => Err(ProfileError::Validation(
            "Provide both birthday month and birthday day, or leave both blank.".to_string(),
        )),
        (Some(m), Some(d)) => {
            if !(1..=12).contains(&m) {
                return Err(ProfileError::Validation(
                    "Birthday month must be between 1 and 12.".to_string(),
                ));
            }
            let max_day = match m {
                2 => 29,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            if d < 1 || d > max_day {
                return Err(ProfileError::Validation(format!(
                    "Birthday day must be between 1 and {max_day} for month {m}."
                )));
            }
            Ok((Some(m), Some(d)))
        }
    }
}

pub fn validate_https_avatar_url(raw: Option<&str>) -> ProfileResult<Option<String>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > AVATAR_URL_MAX_LEN {
        return Err(ProfileError::Validation(format!(
            "Avatar URL cannot exceed {AVATAR_URL_MAX_LEN} characters."
        )));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        ProfileError::Validation(
            "Avatar URL must be a valid Discord CDN https:// URL (cdn.discordapp.com or media.discordapp.net)."
                .to_string(),
        )
    })?;
    let host_ok = parsed.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("cdn.discordapp.com")
            || h.eq_ignore_ascii_case("media.discordapp.net")
    });
    if parsed.scheme() != "https"
        || !host_ok
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ProfileError::Validation(
            "Avatar URL must be an https:// URL on cdn.discordapp.com or media.discordapp.net (no custom ports or embedded credentials)."
                .to_string(),
        ));
    }
    Ok(Some(parsed.to_string()))
}

pub async fn validate_optional_timezone_db(
    pool: &PgPool,
    raw: Option<&str>,
) -> ProfileResult<Option<String>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > TIMEZONE_MAX_LEN {
        return Err(ProfileError::Validation(format!(
            "Timezone cannot exceed {TIMEZONE_MAX_LEN} characters."
        )));
    }
    match validate_iana_timezone_db(pool, trimmed).await {
        Ok(canonical) => Ok(Some(canonical)),
        Err(AnnouncementError::Validation(msg)) => Err(ProfileError::Validation(msg)),
        Err(other) => Err(ProfileError::Database(other.to_string())),
    }
}

/// Parse a `MM/DD` or `MM-DD` string into `(month, day)` (used by Discord modal input).
pub fn parse_birthday_mmdd(raw: &str) -> ProfileResult<(Option<i16>, Option<i16>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok((None, None));
    }
    let sep = if trimmed.contains('/') {
        '/'
    } else if trimmed.contains('-') {
        '-'
    } else {
        return Err(ProfileError::Validation(
            "Enter your birthday as MM/DD (for example `04/19`), or leave blank.".to_string(),
        ));
    };
    let parts: Vec<&str> = trimmed.split(sep).collect();
    if parts.len() != 2 {
        return Err(ProfileError::Validation(
            "Enter your birthday as MM/DD (for example `04/19`), or leave blank.".to_string(),
        ));
    }
    let m: i16 = parts[0].trim().parse().map_err(|_| {
        ProfileError::Validation("Birthday month must be a number between 1 and 12.".to_string())
    })?;
    let d: i16 = parts[1].trim().parse().map_err(|_| {
        ProfileError::Validation("Birthday day must be a valid day number.".to_string())
    })?;
    validate_birthday(Some(m), Some(d))
}

pub fn format_birthday_display(month: i16, day: i16) -> String {
    let month_name = match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Unknown",
    };
    format!("{month_name} {day}")
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

const PROFILE_DATA_PAUSED_ERROR: &str = "Your community profile is currently paused by your privacy settings (Profile details). Re-enable Profile details via /privacy consent, /privacy opt-in, or Privacy Settings before editing your profile.";

/// A tab with a blank draft can outlive the signed-in account or guild.
pub(crate) fn empty_profile_version(guild_id: u64, user_id: u64) -> String {
    format!("{:x}", Sha256::digest(format!("{guild_id}:{user_id}:new")))
}

/// A row's database transaction ID changes even when two edits happen during
/// the same second. Keep it opaque and bind it to the original profile.
async fn edit_version(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
) -> ProfileResult<(bool, String)> {
    let revision: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, xmin::text FROM member_profiles WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(&mut **tx)
    .await?;
    let exists = revision.is_some();
    let version = match revision {
        None => empty_profile_version(guild_id, user_id),
        Some((id, xid)) => format!(
            "{:x}",
            Sha256::digest(format!("{guild_id}:{user_id}:{id}:{xid}"))
        ),
    };
    Ok((exists, version))
}

async fn check_version(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
    expected: Option<&str>,
) -> ProfileResult<()> {
    if let Some(expected) = expected
        && edit_version(tx, guild_id, user_id).await?.1 != expected
    {
        return Err(ProfileError::Conflict(
            "Your profile changed since you opened it. Reopen the latest profile before making changes.".into(),
        ));
    }
    Ok(())
}

/// The same lock order is used by erasure, network changes, and privacy settings.
async fn profile_access(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
) -> ProfileResult<(String, bool)> {
    privacy::erasure::lock_member_privacy(tx, user_id).await?;
    let scope = networks::resolve_privacy_scope_key_in_tx(tx, guild_id).await?;
    let paused = privacy::restrictions::is_restricted_in_tx(tx, &scope, user_id, "profile_data")
        .await
        .map_err(|e| ProfileError::Database(e.to_string()))?;
    Ok((scope, paused))
}

pub async fn upsert_profile(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    input: &UpsertMemberProfileInput,
) -> ProfileResult<MemberProfileRow> {
    let saved = upsert_profile_checked(pool, guild_id, user_id, input, None).await?;
    saved
        .profile
        .ok_or_else(|| ProfileError::Database("Missing saved profile".to_string()))
}

pub(crate) async fn upsert_profile_checked(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    input: &UpsertMemberProfileInput,
    expected: Option<&str>,
) -> ProfileResult<OwnerProfile> {
    save_profile(pool, guild_id, user_id, input, expected, false).await
}

async fn save_profile(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    input: &UpsertMemberProfileInput,
    expected: Option<&str>,
    preserve_web_fields: bool,
) -> ProfileResult<OwnerProfile> {
    let display_name = clean_opt_field(
        Some(&input.display_name),
        DISPLAY_NAME_MAX_LEN,
        "Display name",
        false,
    )?
    .ok_or_else(|| ProfileError::Validation("Display name is required.".to_string()))?;
    let pronouns = clean_opt_field(
        input.pronouns.as_deref(),
        PRONOUNS_MAX_LEN,
        "Pronouns",
        false,
    )?;
    let bio = clean_opt_field(input.bio.as_deref(), BIO_MAX_LEN, "Bio", true)?;
    let location = clean_opt_field(
        input.location.as_deref(),
        LOCATION_MAX_LEN,
        "Location",
        false,
    )?;
    let timezone = validate_optional_timezone_db(pool, input.timezone.as_deref()).await?;
    let (birthday_month, birthday_day) =
        validate_birthday(input.birthday_month, input.birthday_day)?;
    let avatar_url = validate_https_avatar_url(input.avatar_url.as_deref())?;

    let mut tx = pool.begin().await?;
    let (scope, paused) = profile_access(&mut tx, guild_id, user_id).await?;
    if paused {
        return Err(ProfileError::Validation(
            PROFILE_DATA_PAUSED_ERROR.to_string(),
        ));
    }
    check_version(&mut tx, guild_id, user_id, expected).await?;
    let row: MemberProfileRow = sqlx::query_as(
        r#"
        INSERT INTO member_profiles (
            guild_id, user_id, display_name, pronouns, bio, location, timezone,
            birthday_month, birthday_day, avatar_url, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, utc_now_iso())
        ON CONFLICT (guild_id, user_id) DO UPDATE SET
            display_name = EXCLUDED.display_name,
            pronouns = EXCLUDED.pronouns,
            bio = EXCLUDED.bio,
            location = EXCLUDED.location,
            timezone = CASE WHEN $11 THEN member_profiles.timezone ELSE EXCLUDED.timezone END,
            birthday_month = EXCLUDED.birthday_month,
            birthday_day = EXCLUDED.birthday_day,
            avatar_url = CASE WHEN $11 THEN member_profiles.avatar_url ELSE EXCLUDED.avatar_url END,
            updated_at = utc_now_iso()
        RETURNING
            id, guild_id, user_id, display_name, pronouns, bio, location, timezone,
            birthday_month, birthday_day, avatar_url, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(&display_name)
    .bind(&pronouns)
    .bind(&bio)
    .bind(&location)
    .bind(&timezone)
    .bind(birthday_month)
    .bind(birthday_day)
    .bind(&avatar_url)
    .bind(preserve_web_fields)
    .fetch_one(&mut *tx)
    .await?;

    // Build the response before commit so a failed preference lookup cannot
    // report a save failure after a successful write.
    let owner = owner_snapshot(&mut tx, guild_id, user_id, &scope, false, Some(row)).await?;
    tx.commit().await?;
    Ok(owner)
}

#[derive(Debug, Clone, Default)]
pub struct UpsertProfileModalInput {
    pub display_name: String,
    pub pronouns: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub birthday_month: Option<i16>,
    pub birthday_day: Option<i16>,
}

/// Partial Discord modal edits must preserve the web-only timezone and avatar.
pub async fn upsert_profile_modal_fields(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    input: &UpsertProfileModalInput,
) -> ProfileResult<MemberProfileRow> {
    upsert_profile_modal_checked(pool, guild_id, user_id, input, None).await
}

pub async fn upsert_profile_modal_checked(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    input: &UpsertProfileModalInput,
    expected: Option<&str>,
) -> ProfileResult<MemberProfileRow> {
    let input = UpsertMemberProfileInput {
        display_name: input.display_name.clone(),
        pronouns: input.pronouns.clone(),
        bio: input.bio.clone(),
        location: input.location.clone(),
        birthday_month: input.birthday_month,
        birthday_day: input.birthday_day,
        ..Default::default()
    };
    let saved = save_profile(pool, guild_id, user_id, &input, expected, true).await?;
    saved
        .profile
        .ok_or_else(|| ProfileError::Database("Missing saved profile".to_string()))
}

/// A timezone command changes only that field. Clearing a timezone must never
/// create a new profile, including when a simultaneous deletion finished first.
pub async fn set_profile_timezone(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    default_name: &str,
    timezone: Option<&str>,
) -> ProfileResult<Option<String>> {
    let validated = validate_optional_timezone_db(pool, timezone).await?;
    let mut tx = pool.begin().await?;
    let (_, paused) = profile_access(&mut tx, guild_id, user_id).await?;
    if paused {
        return Err(ProfileError::Validation(
            PROFILE_DATA_PAUSED_ERROR.to_string(),
        ));
    }
    if let Some(tz) = &validated {
        let name = clean_opt_field(
            Some(default_name),
            DISPLAY_NAME_MAX_LEN,
            "Display name",
            false,
        )?
        .ok_or_else(|| ProfileError::Validation("Display name is required.".to_string()))?;
        sqlx::query(
            "INSERT INTO member_profiles (guild_id, user_id, display_name, timezone)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (guild_id, user_id) DO UPDATE SET
               timezone = EXCLUDED.timezone, updated_at = utc_now_iso()",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .bind(name)
        .bind(tz)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE member_profiles SET timezone = NULL, updated_at = utc_now_iso()
             WHERE guild_id = $1 AND user_id = $2 AND timezone IS NOT NULL",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(validated)
}

pub async fn get_profile(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> ProfileResult<Option<MemberProfileRow>> {
    let mut tx = pool.begin().await?;
    let (_, paused) = profile_access(&mut tx, guild_id, user_id).await?;
    let profile = if paused {
        None
    } else {
        read_visible_profile(&mut tx, guild_id, user_id).await?
    };
    tx.commit().await?;
    Ok(profile)
}

/// Keep existence and version information private to the owner, including
/// while paused. No paused display fields are fetched from the database.
#[derive(Debug)]
pub struct OwnerProfile {
    pub paused: bool,
    pub birthday_opted_out: bool,
    pub has_saved_profile: bool,
    pub profile: Option<MemberProfileRow>,
    pub edit_version: String,
    pub shared_network_name: Option<String>,
}

pub async fn get_owner_profile(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> ProfileResult<OwnerProfile> {
    let mut tx = pool.begin().await?;
    let (scope, paused) = profile_access(&mut tx, guild_id, user_id).await?;
    let profile = if paused {
        None
    } else {
        read_visible_profile(&mut tx, guild_id, user_id).await?
    };
    let owner = owner_snapshot(&mut tx, guild_id, user_id, &scope, paused, profile).await?;
    tx.commit().await?;
    Ok(owner)
}

async fn owner_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
    scope: &str,
    paused: bool,
    profile: Option<MemberProfileRow>,
) -> ProfileResult<OwnerProfile> {
    let birthday_opted_out =
        privacy::restrictions::is_restricted_in_tx(tx, scope, user_id, "birthday_announcements")
            .await
            .map_err(|e| ProfileError::Database(e.to_string()))?;
    let shared_network_name = if scope.starts_with("net:") {
        Some(
            sqlx::query_scalar::<_, String>(
                "SELECT n.name FROM guilds g JOIN community_networks n ON n.id = g.network_id
             WHERE g.guild_id = $1 AND n.share_privacy_preferences",
            )
            .bind(guild_id as i64)
            .fetch_one(&mut **tx)
            .await?,
        )
    } else {
        None
    };
    let (has_saved_profile, edit_version) = edit_version(tx, guild_id, user_id).await?;
    Ok(OwnerProfile {
        paused,
        birthday_opted_out,
        has_saved_profile,
        profile,
        edit_version,
        shared_network_name,
    })
}

async fn read_visible_profile(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
) -> ProfileResult<Option<MemberProfileRow>> {
    let row: Option<MemberProfileRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, user_id, display_name, pronouns, bio, location, timezone,
            birthday_month, birthday_day, avatar_url, created_at, updated_at
        FROM member_profiles
        WHERE guild_id = $1 AND user_id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

pub async fn delete_profile(pool: &PgPool, guild_id: u64, user_id: u64) -> ProfileResult<bool> {
    delete_profile_checked(pool, guild_id, user_id, None).await
}

pub async fn delete_profile_checked(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    expected: Option<&str>,
) -> ProfileResult<bool> {
    let mut tx = pool.begin().await?;
    privacy::erasure::lock_member_privacy(&mut tx, user_id).await?;
    check_version(&mut tx, guild_id, user_id, expected).await?;
    let res = sqlx::query("DELETE FROM member_profiles WHERE guild_id = $1 AND user_id = $2")
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(res.rows_affected() > 0)
}

/// Paginated, PII-hidden admin list of member profiles with optional literal-safe search on
/// `display_name` (case-insensitive substring) OR exact `user_id` match.
/// Automatically hides members who have opted out of or revoked `profile_data` consent.
pub async fn list_profiles_admin(
    pool: &PgPool,
    guild_id: u64,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> ProfileResult<(Vec<MemberProfileListItem>, i64)> {
    let clamped_limit = limit.clamp(1, 100);
    let clamped_offset = offset.clamp(0, 100_000);
    let privacy_scope = networks::resolve_privacy_scope_key(pool, guild_id).await?;

    let trimmed = search.map(str::trim).filter(|s| !s.is_empty());
    if let Some(term) = trimmed
        && term.chars().count() > MEMBER_SEARCH_MAX_LEN
    {
        return Err(ProfileError::Validation(format!(
            "Search query cannot exceed {MEMBER_SEARCH_MAX_LEN} characters."
        )));
    }

    if let Some(term) = trimmed {
        let escaped = format!("%{}%", escape_like_pattern(term));
        let exact_uid: Option<i64> = term.parse::<u64>().ok().map(|u| u as i64);

        let (total,): (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM member_profiles mp
            WHERE mp.guild_id = $1
              AND (
                  mp.display_name ILIKE $2 ESCAPE '\'
                  OR ($3::bigint IS NOT NULL AND mp.user_id = $3)
              )
              AND NOT EXISTS (
                  SELECT 1 FROM processing_restrictions pr
                  WHERE pr.user_id = mp.user_id
                    AND pr.scope_key = $4
                    AND pr.restriction_type = 'profile_data'
                    AND pr.lifted_at IS NULL
              )
              AND NOT (
                  EXISTS (
                      SELECT 1 FROM privacy_consents pc_rev
                      WHERE pc_rev.user_id = mp.user_id
                        AND pc_rev.scope_key = $4
                        AND pc_rev.consent_type = 'profile_data'
                        AND pc_rev.revoked_at IS NOT NULL
                  )
                  AND NOT EXISTS (
                      SELECT 1 FROM privacy_consents pc_act
                      WHERE pc_act.user_id = mp.user_id
                        AND pc_act.scope_key = $4
                        AND pc_act.consent_type = 'profile_data'
                        AND pc_act.revoked_at IS NULL
                  )
              )
            "#,
        )
        .bind(guild_id as i64)
        .bind(&escaped)
        .bind(exact_uid)
        .bind(&privacy_scope)
        .fetch_one(pool)
        .await?;

        let rows: Vec<MemberProfileListItem> = sqlx::query_as(
            r#"
            SELECT mp.id, mp.user_id, mp.display_name, mp.avatar_url, mp.created_at, mp.updated_at
            FROM member_profiles mp
            WHERE mp.guild_id = $1
              AND (
                  mp.display_name ILIKE $2 ESCAPE '\'
                  OR ($3::bigint IS NOT NULL AND mp.user_id = $3)
              )
              AND NOT EXISTS (
                  SELECT 1 FROM processing_restrictions pr
                  WHERE pr.user_id = mp.user_id
                    AND pr.scope_key = $4
                    AND pr.restriction_type = 'profile_data'
                    AND pr.lifted_at IS NULL
              )
              AND NOT (
                  EXISTS (
                      SELECT 1 FROM privacy_consents pc_rev
                      WHERE pc_rev.user_id = mp.user_id
                        AND pc_rev.scope_key = $4
                        AND pc_rev.consent_type = 'profile_data'
                        AND pc_rev.revoked_at IS NOT NULL
                  )
                  AND NOT EXISTS (
                      SELECT 1 FROM privacy_consents pc_act
                      WHERE pc_act.user_id = mp.user_id
                        AND pc_act.scope_key = $4
                        AND pc_act.consent_type = 'profile_data'
                        AND pc_act.revoked_at IS NULL
                  )
              )
            ORDER BY LOWER(mp.display_name) ASC, mp.id ASC
            LIMIT $5 OFFSET $6
            "#,
        )
        .bind(guild_id as i64)
        .bind(&escaped)
        .bind(exact_uid)
        .bind(&privacy_scope)
        .bind(clamped_limit)
        .bind(clamped_offset)
        .fetch_all(pool)
        .await?;

        Ok((rows, total))
    } else {
        let (total,): (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM member_profiles mp
            WHERE mp.guild_id = $1
              AND NOT EXISTS (
                  SELECT 1 FROM processing_restrictions pr
                  WHERE pr.user_id = mp.user_id
                    AND pr.scope_key = $2
                    AND pr.restriction_type = 'profile_data'
                    AND pr.lifted_at IS NULL
              )
              AND NOT (
                  EXISTS (
                      SELECT 1 FROM privacy_consents pc_rev
                      WHERE pc_rev.user_id = mp.user_id
                        AND pc_rev.scope_key = $2
                        AND pc_rev.consent_type = 'profile_data'
                        AND pc_rev.revoked_at IS NOT NULL
                  )
                  AND NOT EXISTS (
                      SELECT 1 FROM privacy_consents pc_act
                      WHERE pc_act.user_id = mp.user_id
                        AND pc_act.scope_key = $2
                        AND pc_act.consent_type = 'profile_data'
                        AND pc_act.revoked_at IS NULL
                  )
              )
            "#,
        )
        .bind(guild_id as i64)
        .bind(&privacy_scope)
        .fetch_one(pool)
        .await?;

        let rows: Vec<MemberProfileListItem> = sqlx::query_as(
            r#"
            SELECT mp.id, mp.user_id, mp.display_name, mp.avatar_url, mp.created_at, mp.updated_at
            FROM member_profiles mp
            WHERE mp.guild_id = $1
              AND NOT EXISTS (
                  SELECT 1 FROM processing_restrictions pr
                  WHERE pr.user_id = mp.user_id
                    AND pr.scope_key = $2
                    AND pr.restriction_type = 'profile_data'
                    AND pr.lifted_at IS NULL
              )
              AND NOT (
                  EXISTS (
                      SELECT 1 FROM privacy_consents pc_rev
                      WHERE pc_rev.user_id = mp.user_id
                        AND pc_rev.scope_key = $2
                        AND pc_rev.consent_type = 'profile_data'
                        AND pc_rev.revoked_at IS NOT NULL
                  )
                  AND NOT EXISTS (
                      SELECT 1 FROM privacy_consents pc_act
                      WHERE pc_act.user_id = mp.user_id
                        AND pc_act.scope_key = $2
                        AND pc_act.consent_type = 'profile_data'
                        AND pc_act.revoked_at IS NULL
                  )
              )
            ORDER BY LOWER(mp.display_name) ASC, mp.id ASC
            LIMIT $3 OFFSET $4
            "#,
        )
        .bind(guild_id as i64)
        .bind(&privacy_scope)
        .bind(clamped_limit)
        .bind(clamped_offset)
        .fetch_all(pool)
        .await?;

        Ok((rows, total))
    }
}

/// Find members whose birthday matches `local_date` (celebrating Feb 29 birthdays on Feb 28 in
/// non-leap years), excluding anyone already announced for `local_date` and excluding anyone with
/// an active GDPR `birthday_announcements` or `profile_data` restriction (or revoked `profile_data`
/// consent) in `privacy_scope_key`.
pub async fn find_unannounced_birthdays_for_date(
    pool: &PgPool,
    guild_id: u64,
    privacy_scope_key: &str,
    local_date: NaiveDate,
) -> ProfileResult<Vec<MemberProfileRow>> {
    Ok(birthday_candidates(pool, guild_id, privacy_scope_key, local_date, None).await?)
}

// Reuse the full eligibility criteria during the final claim. A member can
// change their birthday, pause announcements or erase their profile while
// we are verifying Discord membership for the initial list.
pub(crate) async fn birthday_candidates(
    executor: impl sqlx::PgExecutor<'_>,
    guild_id: u64,
    privacy_scope_key: &str,
    local_date: NaiveDate,
    batch: Option<&[i64]>,
) -> sqlx::Result<Vec<MemberProfileRow>> {
    let month = local_date.month() as i16;
    let day = local_date.day() as i16;
    let include_leap_feb29 = month == 2 && day == 28 && !is_leap_year(local_date.year());
    let date_key = local_date.format("%Y-%m-%d").to_string();

    let rows: Vec<MemberProfileRow> = sqlx::query_as(
        r#"
        SELECT
            mp.id, mp.guild_id, mp.user_id, mp.display_name, mp.pronouns, mp.bio,
            mp.location, mp.timezone, mp.birthday_month, mp.birthday_day,
            mp.avatar_url, mp.created_at, mp.updated_at
        FROM member_profiles mp
        WHERE mp.guild_id = $1
          AND ($7::bigint[] IS NULL OR mp.user_id = ANY($7))
          AND (
              (mp.birthday_month = $2 AND mp.birthday_day = $3)
              OR ($4 AND mp.birthday_month = 2 AND mp.birthday_day = 29)
          )
          AND NOT EXISTS (
              SELECT 1
              FROM birthday_announcement_log bal
              WHERE bal.guild_id = mp.guild_id
                AND bal.user_id = mp.user_id
                AND bal.announced_date = $5
          )
          AND NOT EXISTS (
              SELECT 1
              FROM processing_restrictions pr
              WHERE pr.user_id = mp.user_id
                AND pr.scope_key = $6
                AND pr.restriction_type IN ('birthday_announcements', 'profile_data')
                AND pr.lifted_at IS NULL
          )
          AND NOT (
              EXISTS (
                  SELECT 1
                  FROM privacy_consents pc_rev
                  WHERE pc_rev.user_id = mp.user_id
                    AND pc_rev.scope_key = $6
                    AND pc_rev.consent_type = 'profile_data'
                    AND pc_rev.revoked_at IS NOT NULL
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM privacy_consents pc_act
                  WHERE pc_act.user_id = mp.user_id
                    AND pc_act.scope_key = $6
                    AND pc_act.consent_type = 'profile_data'
                    AND pc_act.revoked_at IS NULL
              )
          )
        ORDER BY LOWER(mp.display_name) ASC, mp.user_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(month)
    .bind(day)
    .bind(include_leap_feb29)
    .bind(&date_key)
    .bind(privacy_scope_key)
    .bind(batch)
    .fetch_all(executor)
    .await?;

    Ok(rows)
}

/// Atomically claim unannounced celebrants in `birthday_announcement_log` BEFORE posting to
/// Discord so a post-send database outage can never cause duplicate birthday posts on retry.
/// Uses a single `UNNEST` bulk insert and returns the subset of `user_ids` newly claimed by this
/// call (preserving input order).
pub async fn claim_birthdays_for_announcement(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
    local_date: NaiveDate,
) -> ProfileResult<Vec<u64>> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let date_key = local_date.format("%Y-%m-%d").to_string();
    let ids_i64: Vec<i64> = user_ids.iter().map(|&id| id as i64).collect();
    let inserted: Vec<i64> = sqlx::query_scalar(
        r#"
        INSERT INTO birthday_announcement_log (guild_id, user_id, announced_date)
        SELECT $1, uid, $3
        FROM UNNEST($2::bigint[]) AS uid
        ON CONFLICT (guild_id, user_id, announced_date) DO NOTHING
        RETURNING user_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&ids_i64)
    .bind(&date_key)
    .fetch_all(pool)
    .await?;

    let claimed_set: HashSet<u64> = inserted
        .into_iter()
        .filter_map(|id| u64::try_from(id).ok())
        .collect();
    let mut seen = HashSet::with_capacity(claimed_set.len());
    let ordered: Vec<u64> = user_ids
        .iter()
        .copied()
        .filter(|uid| claimed_set.contains(uid) && seen.insert(*uid))
        .collect();
    Ok(ordered)
}

/// Release previously claimed birthday rows when Discord delivery fails so the next tick retries.
pub async fn unclaim_birthdays_for_announcement(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
    local_date: NaiveDate,
) -> ProfileResult<u64> {
    if user_ids.is_empty() {
        return Ok(0);
    }
    let date_key = local_date.format("%Y-%m-%d").to_string();
    let ids_i64: Vec<i64> = user_ids.iter().map(|&id| id as i64).collect();
    let res = sqlx::query(
        r#"
        DELETE FROM birthday_announcement_log
        WHERE guild_id = $1
          AND announced_date = $2
          AND user_id = ANY($3::bigint[])
        "#,
    )
    .bind(guild_id as i64)
    .bind(&date_key)
    .bind(&ids_i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Record that birthday announcements were sent for `user_ids` on `local_date` (idempotent, batched).
pub async fn record_birthdays_announced(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
    local_date: NaiveDate,
) -> ProfileResult<u64> {
    if user_ids.is_empty() {
        return Ok(0);
    }
    let date_key = local_date.format("%Y-%m-%d").to_string();
    let ids_i64: Vec<i64> = user_ids.iter().map(|&id| id as i64).collect();
    let res = sqlx::query(
        r#"
        INSERT INTO birthday_announcement_log (guild_id, user_id, announced_date)
        SELECT $1, uid, $3
        FROM UNNEST($2::bigint[]) AS uid
        ON CONFLICT (guild_id, user_id, announced_date) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(&ids_i64)
    .bind(&date_key)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Count visible profiles with a birthday configured (non-PII aggregate metric for staff overview),
/// excluding members who have opted out of or revoked `profile_data`.
pub async fn count_profiles_summary(pool: &PgPool, guild_id: u64) -> ProfileResult<(i64, i64)> {
    let privacy_scope = networks::resolve_privacy_scope_key(pool, guild_id).await?;
    let (total, with_bday): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*),
            COUNT(*) FILTER (WHERE mp.birthday_month IS NOT NULL AND mp.birthday_day IS NOT NULL)
        FROM member_profiles mp
        WHERE mp.guild_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions pr
              WHERE pr.user_id = mp.user_id
                AND pr.scope_key = $2
                AND pr.restriction_type = 'profile_data'
                AND pr.lifted_at IS NULL
          )
          AND NOT (
              EXISTS (
                  SELECT 1 FROM privacy_consents pc_rev
                  WHERE pc_rev.user_id = mp.user_id
                    AND pc_rev.scope_key = $2
                    AND pc_rev.consent_type = 'profile_data'
                    AND pc_rev.revoked_at IS NOT NULL
              )
              AND NOT EXISTS (
                  SELECT 1 FROM privacy_consents pc_act
                  WHERE pc_act.user_id = mp.user_id
                    AND pc_act.scope_key = $2
                    AND pc_act.consent_type = 'profile_data'
                    AND pc_act.revoked_at IS NULL
              )
          )
        "#,
    )
    .bind(guild_id as i64)
    .bind(&privacy_scope)
    .fetch_one(pool)
    .await?;
    Ok((total, with_bday))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_profile_versions_follow_the_account_and_server() {
        let token = empty_profile_version(1, 23);
        assert_ne!(token, empty_profile_version(1, 24));
        assert_ne!(token, empty_profile_version(2, 23));
        assert_ne!(token, empty_profile_version(12, 3));
    }

    #[test]
    fn birthday_validation_checks_month_lengths() {
        assert_eq!(validate_birthday(None, None).unwrap(), (None, None));
        assert!(validate_birthday(Some(2), None).is_err());
        assert!(validate_birthday(None, Some(15)).is_err());
        assert!(validate_birthday(Some(2), Some(29)).is_ok());
        assert!(validate_birthday(Some(2), Some(30)).is_err());
        assert!(validate_birthday(Some(4), Some(30)).is_ok());
        assert!(validate_birthday(Some(4), Some(31)).is_err());
        assert!(validate_birthday(Some(12), Some(31)).is_ok());
        assert!(validate_birthday(Some(13), Some(1)).is_err());
        assert_eq!(parse_birthday_mmdd("04/19").unwrap(), (Some(4), Some(19)));
        assert_eq!(parse_birthday_mmdd("").unwrap(), (None, None));
        assert!(parse_birthday_mmdd("02/30").is_err());
    }

    #[test]
    fn avatar_url_enforces_https_only() {
        assert_eq!(validate_https_avatar_url(None).unwrap(), None);
        assert_eq!(validate_https_avatar_url(Some("   ")).unwrap(), None);
        assert!(validate_https_avatar_url(Some("https://cdn.discordapp.com/a.png")).is_ok());
        assert!(validate_https_avatar_url(Some("https://media.discordapp.net/a.png")).is_ok());
        assert!(validate_https_avatar_url(Some("https://example.com/a.png")).is_err());
        assert!(validate_https_avatar_url(Some("https://cdn.discordapp.com:8443/a.png")).is_err());
        assert!(validate_https_avatar_url(Some("http://cdn.discordapp.com/a.png")).is_err());
        assert!(validate_https_avatar_url(Some("javascript:alert(1)")).is_err());
        assert!(validate_https_avatar_url(Some("data:image/png;base64,abc")).is_err());
        assert!(validate_https_avatar_url(Some("/relative/path.png")).is_err());
        assert!(
            validate_https_avatar_url(Some("https://user:pass@cdn.discordapp.com/a.png")).is_err()
        );
    }
}
