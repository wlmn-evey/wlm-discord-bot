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
    pub manageable_guilds_json: Option<String>,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub user_agent: Option<String>,
    pub expires_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionGuildAccessRow {
    pub session_id: String,
    pub guild_id: i64,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub is_guild_member: bool,
    pub updated_at: String,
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
            manageable_guilds_json, created_at, last_seen_at, user_agent, expires_at, revoked_at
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
            manageable_guilds_json, created_at, last_seen_at, user_agent, expires_at, revoked_at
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
            manageable_guilds_json, created_at, last_seen_at, user_agent, expires_at, revoked_at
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

/// Guild-scoped stale session cleanup for Guild Admin retention runs: removes expired/revoked
/// `session_guild_access` and `session_guild_revocations` rows for `guild_id`, then deletes any
/// orphaned stale `sessions` rows from that batch without returning cross-guild telemetry counts.
pub async fn prune_stale_sessions_for_guild(pool: &PgPool, guild_id: u64) -> sqlx::Result<u64> {
    let now_str = format_utc_iso(Utc::now());
    let mut tx = pool.begin().await?;

    let removed_access: Vec<(String,)> = sqlx::query_as(
        r#"
        DELETE FROM session_guild_access g
        USING sessions s
        WHERE g.session_id = s.id
          AND g.guild_id = $1
          AND (s.revoked_at IS NOT NULL OR s.expires_at <= $2)
        RETURNING g.session_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_str)
    .fetch_all(&mut *tx)
    .await?;

    let removed_revs: Vec<(String,)> = sqlx::query_as(
        r#"
        DELETE FROM session_guild_revocations r
        USING sessions s
        WHERE r.session_id = s.id
          AND r.guild_id = $1
          AND (s.revoked_at IS NOT NULL OR s.expires_at <= $2)
        RETURNING r.session_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_str)
    .fetch_all(&mut *tx)
    .await?;

    let mut candidate_ids: Vec<String> = removed_access
        .iter()
        .chain(removed_revs.iter())
        .map(|(id,)| id.clone())
        .collect();
    candidate_ids.sort();
    candidate_ids.dedup();

    if !candidate_ids.is_empty() {
        sqlx::query(
            r#"
            DELETE FROM sessions s
            WHERE s.id = ANY($1)
              AND (s.revoked_at IS NOT NULL OR s.expires_at <= $2)
              AND NOT EXISTS (SELECT 1 FROM session_guild_access g WHERE g.session_id = s.id)
            "#,
        )
        .bind(&candidate_ids)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(candidate_ids.len() as u64)
}

/// Persist the lightweight snapshot of guilds the user can manage/invite the bot into (from OAuth login).
pub async fn set_session_manageable_guilds_json(
    pool: &PgPool,
    raw_session_id: &str,
    json: Option<&str>,
) -> sqlx::Result<()> {
    let hashed_id = hash_session_token(raw_session_id);
    sqlx::query("UPDATE sessions SET manageable_guilds_json = $1 WHERE id = $2")
        .bind(json)
        .bind(&hashed_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Upsert per-guild access flags for an existing session row (accepts the stored hashed `session_id`).
pub async fn upsert_session_guild_access(
    pool: &PgPool,
    hashed_session_id: &str,
    guild_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
    is_guild_member: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO session_guild_access (
            session_id, guild_id, is_admin, is_moderator, is_welcome_wagon, is_guild_member, updated_at
        )
        SELECT $1, $2, $3, $4, $5, $6, utc_now_iso()
        WHERE NOT EXISTS (
            SELECT 1 FROM session_guild_access
            WHERE session_id = $1 AND guild_id = $2 AND is_admin = $3 AND is_moderator = $4
              AND is_welcome_wagon = $5 AND is_guild_member = $6
        )
        ON CONFLICT (session_id, guild_id) DO UPDATE SET
            is_admin = EXCLUDED.is_admin,
            is_moderator = EXCLUDED.is_moderator,
            is_welcome_wagon = EXCLUDED.is_welcome_wagon,
            is_guild_member = EXCLUDED.is_guild_member,
            updated_at = utc_now_iso()
        WHERE (session_guild_access.is_admin, session_guild_access.is_moderator,
               session_guild_access.is_welcome_wagon, session_guild_access.is_guild_member)
              IS DISTINCT FROM
              (EXCLUDED.is_admin, EXCLUDED.is_moderator, EXCLUDED.is_welcome_wagon, EXCLUDED.is_guild_member)
        "#,
    )
    .bind(hashed_session_id)
    .bind(guild_id as i64)
    .bind(is_admin)
    .bind(is_moderator)
    .bind(is_welcome_wagon)
    .bind(is_guild_member)
    .execute(pool)
    .await?;
    Ok(())
}

/// Upsert per-guild access flags across all active sessions for `user_id`.
pub async fn upsert_user_guild_access(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
    is_guild_member: bool,
) -> sqlx::Result<()> {
    let now_str = format_utc_iso(Utc::now());
    sqlx::query(
        r#"
        INSERT INTO session_guild_access (
            session_id, guild_id, is_admin, is_moderator, is_welcome_wagon, is_guild_member, updated_at
        )
        SELECT id, $2, $3, $4, $5, $6, utc_now_iso()
        FROM sessions
        WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > $7
        ON CONFLICT (session_id, guild_id) DO UPDATE SET
            is_admin = EXCLUDED.is_admin,
            is_moderator = EXCLUDED.is_moderator,
            is_welcome_wagon = EXCLUDED.is_welcome_wagon,
            is_guild_member = EXCLUDED.is_guild_member,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .bind(is_admin)
    .bind(is_moderator)
    .bind(is_welcome_wagon)
    .bind(is_guild_member)
    .bind(now_str)
    .execute(pool)
    .await?;
    Ok(())
}

/// Revoke a user's staff capabilities for a single guild without affecting sessions on other servers.
pub async fn revoke_user_guild_staff_access(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r#"
        UPDATE session_guild_access
        SET is_admin = FALSE,
            is_moderator = FALSE,
            is_welcome_wagon = FALSE,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND session_id IN (SELECT id FROM sessions WHERE user_id = $2 AND revoked_at IS NULL)
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Remove a user's `session_guild_access` rows for a single guild (e.g., on server leave or ban).
pub async fn revoke_user_guild_membership(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r#"
        DELETE FROM session_guild_access
        WHERE guild_id = $1
          AND session_id IN (SELECT id FROM sessions WHERE user_id = $2)
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn get_session_guild_access(
    pool: &PgPool,
    hashed_session_id: &str,
    guild_id: u64,
) -> sqlx::Result<Option<SessionGuildAccessRow>> {
    sqlx::query_as(
        r#"
        SELECT session_id, guild_id, is_admin, is_moderator, is_welcome_wagon, is_guild_member, updated_at
        FROM session_guild_access
        WHERE session_id = $1 AND guild_id = $2
        "#,
    )
    .bind(hashed_session_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn list_session_guild_access(
    pool: &PgPool,
    hashed_session_id: &str,
) -> sqlx::Result<Vec<SessionGuildAccessRow>> {
    sqlx::query_as(
        r#"
        SELECT session_id, guild_id, is_admin, is_moderator, is_welcome_wagon, is_guild_member, updated_at
        FROM session_guild_access
        WHERE session_id = $1
        ORDER BY guild_id ASC
        "#,
    )
    .bind(hashed_session_id)
    .fetch_all(pool)
    .await
}

/// Check whether a specific session (by stored hashed `session_id`) has been durably force-revoked
/// for `guild_id`. Callers must check this BEFORE hydrating live Discord roles so stolen or
/// admin-revoked cookies cannot silently re-acquire capabilities for that guild.
pub async fn is_session_revoked_for_guild(
    pool: &PgPool,
    hashed_session_id: &str,
    guild_id: u64,
) -> sqlx::Result<bool> {
    let found: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT 1::bigint
        FROM session_guild_revocations
        WHERE session_id = $1 AND guild_id = $2
        LIMIT 1
        "#,
    )
    .bind(hashed_session_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Batch-check which guilds from `guild_ids` have durable per-guild revocations for a session
/// (by stored hashed `session_id`), replacing per-guild N+1 SQL lookups.
pub async fn list_revoked_guilds_for_session(
    pool: &PgPool,
    hashed_session_id: &str,
    guild_ids: &[u64],
) -> sqlx::Result<std::collections::HashSet<u64>> {
    if guild_ids.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    let guild_ids_i64: Vec<i64> = guild_ids.iter().map(|&g| g as i64).collect();
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT guild_id
        FROM session_guild_revocations
        WHERE session_id = $1 AND guild_id = ANY($2)
        "#,
    )
    .bind(hashed_session_id)
    .bind(&guild_ids_i64)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(gid,)| gid as u64).collect())
}

/// Durably record a per-guild revocation for a single session (by stored hashed `session_id`)
/// and delete its `session_guild_access` row for `guild_id`.
pub async fn record_session_guild_revocation(
    pool: &PgPool,
    hashed_session_id: &str,
    guild_id: u64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO session_guild_revocations (session_id, guild_id, revoked_at)
        VALUES ($1, $2, utc_now_iso())
        ON CONFLICT (session_id, guild_id) DO UPDATE SET
            revoked_at = utc_now_iso()
        "#,
    )
    .bind(hashed_session_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM session_guild_access WHERE session_id = $1 AND guild_id = $2")
        .bind(hashed_session_id)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

/// List active staff sessions that have access to a specific guild (for Guild Admin session management).
pub async fn list_guild_active_sessions(
    pool: &PgPool,
    guild_id: u64,
    is_primary_guild: bool,
    current_session_id: Option<&str>,
) -> sqlx::Result<Vec<PublicSessionDto>> {
    let now_str = format_utc_iso(Utc::now());
    let rows: Vec<SessionRow> = sqlx::query_as(
        r#"
        SELECT
            s.id,
            s.public_id,
            s.user_id,
            s.username,
            s.display_name,
            s.avatar_url,
            COALESCE(g.is_admin, s.is_admin) AS is_admin,
            COALESCE(g.is_moderator, s.is_moderator) AS is_moderator,
            COALESCE(g.is_welcome_wagon, s.is_welcome_wagon) AS is_welcome_wagon,
            COALESCE(g.is_guild_member, s.is_guild_member) AS is_guild_member,
            s.session_scope,
            s.manageable_guilds_json,
            s.created_at,
            s.last_seen_at,
            s.user_agent,
            s.expires_at,
            s.revoked_at
        FROM sessions s
        LEFT JOIN session_guild_access g
            ON g.session_id = s.id AND g.guild_id = $1
        WHERE s.revoked_at IS NULL
          AND s.expires_at > $2
          AND NOT EXISTS (
              SELECT 1 FROM session_guild_revocations r
              WHERE r.session_id = s.id AND r.guild_id = $1
          )
          AND (
              (g.session_id IS NOT NULL AND (g.is_admin OR g.is_moderator OR g.is_welcome_wagon))
              OR (
                  $3 = TRUE
                  AND g.session_id IS NULL
                  AND NOT EXISTS (SELECT 1 FROM session_guild_access any_g WHERE any_g.session_id = s.id)
                  AND (s.is_admin OR s.is_moderator OR s.is_welcome_wagon)
              )
          )
        ORDER BY COALESCE(s.last_seen_at, s.created_at) DESC
        LIMIT 200
        "#,
    )
    .bind(guild_id as i64)
    .bind(now_str)
    .bind(is_primary_guild)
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

fn has_remaining_manageable_guilds(raw_json: Option<&str>, excluded_guild_id: u64) -> bool {
    let Some(raw) = raw_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return false;
    };
    let excluded = excluded_guild_id.to_string();
    items.into_iter().any(|item| {
        item.get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .is_some_and(|id| !id.is_empty() && id != excluded)
    })
}

/// Durably revoke a user's access to `guild_id` across active sessions that actually hold
/// access to `guild_id`:
/// - Deletes `session_guild_access` rows for `guild_id` (and identifies legacy primary-guild
///   sessions ONLY when `is_primary_guild` is true).
/// - Writes rows to `session_guild_revocations` ONLY for those affected sessions (never writing
///   revocations for unrelated sessions of non-members and never exposing an active-session
///   presence oracle when the user has zero access in `guild_id`).
/// - Revokes an underlying global `staff` session ONLY if THAT SPECIFIC session lost a staff
///   grant in `guild_id` AND has zero remaining staff grants in `session_guild_access` AND zero
///   remaining invitable guilds in `manageable_guilds_json`.
pub async fn revoke_guild_user_sessions(
    pool: &PgPool,
    guild_id: u64,
    is_primary_guild: bool,
    user_id: u64,
) -> sqlx::Result<u64> {
    let mut tx = pool.begin().await?;

    // 1. Identify legacy primary-guild sessions BEFORE deleting `session_guild_access`, so
    //    multi-guild sessions whose last access row is about to be deleted are never
    //    misclassified as legacy single-guild sessions.
    let legacy_primary_sessions: Vec<(String, bool)> = if is_primary_guild {
        sqlx::query_as(
            r#"
            SELECT s.id, (s.is_admin OR s.is_moderator OR s.is_welcome_wagon)
            FROM sessions s
            WHERE s.user_id = $1
              AND s.revoked_at IS NULL
              AND (s.is_admin OR s.is_moderator OR s.is_welcome_wagon OR s.is_guild_member)
              AND NOT EXISTS (
                  SELECT 1 FROM session_guild_access g WHERE g.session_id = s.id
              )
            "#,
        )
        .bind(user_id as i64)
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };

    // 2. Delete per-guild access rows for active sessions of `user_id` in `guild_id`,
    //    recording exactly which sessions were affected and which lost a staff grant.
    let deleted_access: Vec<(String, bool)> = sqlx::query_as(
        r#"
        DELETE FROM session_guild_access
        WHERE guild_id = $1
          AND session_id IN (
              SELECT id FROM sessions WHERE user_id = $2 AND revoked_at IS NULL
          )
        RETURNING session_id, (is_admin OR is_moderator OR is_welcome_wagon)
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_all(&mut *tx)
    .await?;

    let mut all_affected_ids: Vec<String> =
        Vec::with_capacity(deleted_access.len() + legacy_primary_sessions.len());
    let mut staff_affected_ids: Vec<String> = Vec::new();
    for (sid, had_staff) in deleted_access.iter().chain(legacy_primary_sessions.iter()) {
        if !all_affected_ids.contains(sid) {
            all_affected_ids.push(sid.clone());
        }
        if *had_staff && !staff_affected_ids.contains(sid) {
            staff_affected_ids.push(sid.clone());
        }
    }

    if all_affected_ids.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }

    // 3. Durably record per-guild revocations ONLY for sessions that actually had access
    //    to `guild_id` (prevents cross-guild active-session oracles and unrelated lockouts).
    let recorded_revocations = sqlx::query(
        r#"
        INSERT INTO session_guild_revocations (session_id, guild_id, revoked_at)
        SELECT sid, $1, utc_now_iso()
        FROM UNNEST($2::text[]) AS sid
        ON CONFLICT (session_id, guild_id) DO UPDATE SET
            revoked_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(&all_affected_ids)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    // 4. Revoke an underlying global `staff` session ONLY if THAT SPECIFIC session lost a
    //    staff grant in `guild_id` AND has zero remaining staff grants in `session_guild_access`
    //    AND zero remaining invitable/manageable guilds in `manageable_guilds_json`.
    let revoked_sessions = if staff_affected_ids.is_empty() {
        0
    } else {
        let candidates: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"
            SELECT s.id, s.manageable_guilds_json
            FROM sessions s
            WHERE s.id = ANY($1)
              AND s.user_id = $2
              AND s.revoked_at IS NULL
              AND s.session_scope = 'staff'
              AND NOT EXISTS (
                  SELECT 1 FROM session_guild_access g
                  WHERE g.session_id = s.id
                    AND (g.is_admin OR g.is_moderator OR g.is_welcome_wagon)
              )
            "#,
        )
        .bind(&staff_affected_ids)
        .bind(user_id as i64)
        .fetch_all(&mut *tx)
        .await?;

        let to_revoke: Vec<String> = candidates
            .into_iter()
            .filter(|(_, mg_json)| !has_remaining_manageable_guilds(mg_json.as_deref(), guild_id))
            .map(|(sid, _)| sid)
            .collect();

        if to_revoke.is_empty() {
            0
        } else {
            sqlx::query(
                r#"
                UPDATE sessions
                SET revoked_at = utc_now_iso()
                WHERE id = ANY($1)
                  AND revoked_at IS NULL
                "#,
            )
            .bind(&to_revoke)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        }
    };

    tx.commit().await?;
    Ok((deleted_access.len() as u64)
        .max(revoked_sessions)
        .max(recorded_revocations))
}
