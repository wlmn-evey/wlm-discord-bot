use chrono::{DateTime, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::db::donations::crypto::constant_time_eq_bytes;
use crate::serde_snowflake;

/// Compute the canonical SHA-256 hex digest of a raw bearer session token for storage in `sessions.id`.
/// Raw bearer tokens are never persisted or compared in plaintext in PostgreSQL.
pub fn hash_session_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn format_utc_iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn matches_current_session(current_session_id: Option<&str>, stored_hashed_id: &str) -> bool {
    let Some(cid) = current_session_id else {
        return false;
    };
    if constant_time_eq_bytes(cid.as_bytes(), stored_hashed_id.as_bytes()) {
        return true;
    }
    let hashed_cid = hash_session_token(cid);
    constant_time_eq_bytes(hashed_cid.as_bytes(), stored_hashed_id.as_bytes())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionRow {
    pub id: String,
    pub public_id: Option<String>,
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub is_guild_member: bool,
    pub session_scope: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub user_agent: Option<String>,
    pub expires_at: String,
    pub revoked_at: Option<String>,
}

/// Safe public session representation (NEVER exposes the raw cookie token `id`).
#[derive(Debug, Clone, Serialize)]
pub struct PublicSessionDto {
    pub session_id: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub is_guild_member: bool,
    pub session_scope: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub expires_at: String,
    pub user_agent: Option<String>,
    pub is_current: bool,
}

pub struct NewSession<'a> {
    pub id: &'a str,
    pub public_id: &'a str,
    pub user_id: u64,
    pub username: &'a str,
    pub display_name: &'a str,
    pub avatar_url: Option<&'a str>,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub is_guild_member: bool,
    pub session_scope: &'a str,
    pub user_agent: Option<&'a str>,
    pub expires_at: DateTime<Utc>,
}

pub async fn create_session(pool: &PgPool, session: &NewSession<'_>) -> sqlx::Result<()> {
    let now_str = format_utc_iso(Utc::now());
    let expires_str = format_utc_iso(session.expires_at);
    let hashed_id = hash_session_token(session.id);
    let scope = match session.session_scope {
        "member" => "member",
        _ => "staff",
    };
    sqlx::query(
        r#"
        INSERT INTO sessions (
            id, public_id, user_id, username, display_name, avatar_url,
            is_admin, is_moderator, is_welcome_wagon, is_guild_member, session_scope,
            last_seen_at, user_agent, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        "#,
    )
    .bind(&hashed_id)
    .bind(session.public_id)
    .bind(session.user_id as i64)
    .bind(session.username)
    .bind(session.display_name)
    .bind(session.avatar_url)
    .bind(session.is_admin)
    .bind(session.is_moderator)
    .bind(session.is_welcome_wagon)
    .bind(session.is_guild_member)
    .bind(scope)
    .bind(now_str)
    .bind(session.user_agent)
    .bind(expires_str)
    .execute(pool)
    .await?;

    Ok(())
}

/// Look up an active (non-revoked, non-expired) session by raw bearer cookie token (hashed before querying).
pub async fn get_active_session(
    pool: &PgPool,
    session_id: &str,
) -> sqlx::Result<Option<SessionRow>> {
    let hashed_id = hash_session_token(session_id);
    let row: Option<SessionRow> = sqlx::query_as(
        r#"
        SELECT
            id, public_id, user_id, username, display_name, avatar_url,
            is_admin, is_moderator, is_welcome_wagon, is_guild_member, session_scope,
            created_at, last_seen_at, user_agent, expires_at, revoked_at
        FROM sessions
        WHERE id = $1 AND revoked_at IS NULL
        "#,
    )
    .bind(&hashed_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let expired = DateTime::parse_from_rfc3339(&row.expires_at)
        .map(|dt| dt.with_timezone(&Utc) <= Utc::now())
        .unwrap_or(true);

    if expired {
        let _ = revoke_session_by_hash(pool, &hashed_id).await;
        return Ok(None);
    }

    Ok(Some(row))
}

/// Update `last_seen_at` if stale (>5 minutes) to avoid excessive writes (hashes incoming raw cookie token).
pub async fn touch_session_last_seen(
    pool: &PgPool,
    session_id: &str,
    previous: Option<&str>,
) -> sqlx::Result<()> {
    let should_touch = match previous.and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
        Some(prev) => {
            Utc::now()
                .signed_duration_since(prev.with_timezone(&Utc))
                .num_seconds()
                >= 300
        }
        None => true,
    };
    if !should_touch {
        return Ok(());
    }
    let now_str = format_utc_iso(Utc::now());
    let hashed_id = hash_session_token(session_id);
    sqlx::query("UPDATE sessions SET last_seen_at = $1 WHERE id = $2 AND revoked_at IS NULL")
        .bind(now_str)
        .bind(&hashed_id)
        .execute(pool)
        .await?;
    Ok(())
}

fn generate_opaque_public_id() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Ensure a session row has a non-empty opaque `public_id` (lazily backfilling legacy rows).
async fn ensure_public_id(
    pool: &PgPool,
    stored_session_id: &str,
    existing: Option<String>,
) -> sqlx::Result<String> {
    if let Some(pid) = existing.filter(|s| !s.trim().is_empty()) {
        return Ok(pid);
    }
    let fresh = generate_opaque_public_id();
    sqlx::query(
        "UPDATE sessions SET public_id = $1 WHERE id = $2 AND (public_id IS NULL OR public_id = '')",
    )
    .bind(&fresh)
    .bind(stored_session_id)
    .execute(pool)
    .await?;
    let stored: Option<(Option<String>,)> =
        sqlx::query_as("SELECT public_id FROM sessions WHERE id = $1")
            .bind(stored_session_id)
            .fetch_optional(pool)
            .await?;
    Ok(stored
        .and_then(|(p,)| p)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fresh))
}

pub async fn list_user_sessions(
    pool: &PgPool,
    user_id: u64,
    current_session_id: Option<&str>,
) -> sqlx::Result<Vec<PublicSessionDto>> {
    let now_str = format_utc_iso(Utc::now());
    let rows: Vec<SessionRow> = sqlx::query_as(
        r#"
        SELECT
            id, public_id, user_id, username, display_name, avatar_url,
            is_admin, is_moderator, is_welcome_wagon, is_guild_member, session_scope,
            created_at, last_seen_at, user_agent, expires_at, revoked_at
        FROM sessions
        WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > $2
        ORDER BY COALESCE(last_seen_at, created_at) DESC
        LIMIT 100
        "#,
    )
    .bind(user_id as i64)
    .bind(now_str)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let is_current = matches_current_session(current_session_id, &r.id);
        let session_id = ensure_public_id(pool, &r.id, r.public_id).await?;
        out.push(PublicSessionDto {
            session_id,
            user_id: r.user_id,
            username: r.username,
            display_name: r.display_name,
            is_admin: r.is_admin,
            is_moderator: r.is_moderator,
            is_welcome_wagon: r.is_welcome_wagon,
            is_guild_member: r.is_guild_member,
            session_scope: r.session_scope,
            created_at: r.created_at,
            last_seen_at: r.last_seen_at,
            expires_at: r.expires_at,
            user_agent: r.user_agent,
            is_current,
        });
    }
    Ok(out)
}

pub async fn list_all_active_sessions(
    pool: &PgPool,
    current_session_id: Option<&str>,
) -> sqlx::Result<Vec<PublicSessionDto>> {
    let now_str = format_utc_iso(Utc::now());
    let rows: Vec<SessionRow> = sqlx::query_as(
        r#"
        SELECT
            id, public_id, user_id, username, display_name, avatar_url,
            is_admin, is_moderator, is_welcome_wagon, is_guild_member, session_scope,
            created_at, last_seen_at, user_agent, expires_at, revoked_at
        FROM sessions
        WHERE revoked_at IS NULL AND expires_at > $1
        ORDER BY COALESCE(last_seen_at, created_at) DESC
        LIMIT 200
        "#,
    )
    .bind(now_str)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let is_current = matches_current_session(current_session_id, &r.id);
        let session_id = ensure_public_id(pool, &r.id, r.public_id).await?;
        out.push(PublicSessionDto {
            session_id,
            user_id: r.user_id,
            username: r.username,
            display_name: r.display_name,
            is_admin: r.is_admin,
            is_moderator: r.is_moderator,
            is_welcome_wagon: r.is_welcome_wagon,
            is_guild_member: r.is_guild_member,
            session_scope: r.session_scope,
            created_at: r.created_at,
            last_seen_at: r.last_seen_at,
            expires_at: r.expires_at,
            user_agent: r.user_agent,
            is_current,
        });
    }
    Ok(out)
}

pub async fn revoke_session_by_public_id(
    pool: &PgPool,
    user_id: u64,
    public_id: &str,
) -> sqlx::Result<bool> {
    let trimmed = public_id.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let res = sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = utc_now_iso()
        WHERE user_id = $1 AND (public_id = $2 OR id = $2) AND revoked_at IS NULL
        "#,
    )
    .bind(user_id as i64)
    .bind(trimmed)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

async fn revoke_session_by_hash(pool: &PgPool, hashed_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = utc_now_iso()
        WHERE id = $1 AND revoked_at IS NULL
        "#,
    )
    .bind(hashed_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Revoke a session given its raw bearer cookie token (hashes before querying).
pub async fn revoke_session(pool: &PgPool, session_id: &str) -> sqlx::Result<()> {
    let hashed_id = hash_session_token(session_id);
    revoke_session_by_hash(pool, &hashed_id).await
}

pub async fn revoke_all_user_sessions(pool: &PgPool, user_id: u64) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = utc_now_iso()
        WHERE user_id = $1 AND revoked_at IS NULL
        "#,
    )
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Revoke only staff-elevated sessions for a user (used when roles change so demoted staff
/// lose dashboard access immediately while regular member sessions remain intact).
pub async fn revoke_user_staff_sessions(pool: &PgPool, user_id: u64) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = utc_now_iso()
        WHERE user_id = $1
          AND revoked_at IS NULL
          AND session_scope = 'staff'
        "#,
    )
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Persist live Discord capability and membership changes across all active sessions for a user.
pub async fn update_user_session_capabilities(
    pool: &PgPool,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
    is_guild_member: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET is_admin = $1, is_moderator = $2, is_welcome_wagon = $3, is_guild_member = $4
        WHERE user_id = $5 AND revoked_at IS NULL
        "#,
    )
    .bind(is_admin)
    .bind(is_moderator)
    .bind(is_welcome_wagon)
    .bind(is_guild_member)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Delete expired or revoked sessions so the `sessions` table does not grow unboundedly.
pub async fn prune_stale_sessions(pool: &PgPool) -> sqlx::Result<u64> {
    let now_str = format_utc_iso(Utc::now());
    let res = sqlx::query("DELETE FROM sessions WHERE revoked_at IS NOT NULL OR expires_at <= $1")
        .bind(now_str)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}
