use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionRow {
    pub id: String,
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub expires_at: String,
    pub revoked_at: Option<String>,
}

pub struct NewSession<'a> {
    pub id: &'a str,
    pub user_id: u64,
    pub username: &'a str,
    pub display_name: &'a str,
    pub avatar_url: Option<&'a str>,
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
    pub expires_at: DateTime<Utc>,
}

pub async fn create_session(pool: &SqlitePool, session: &NewSession<'_>) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO sessions (
            id, user_id, username, display_name, avatar_url,
            is_admin, is_moderator, is_welcome_wagon, expires_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(session.id)
    .bind(session.user_id as i64)
    .bind(session.username)
    .bind(session.display_name)
    .bind(session.avatar_url)
    .bind(session.is_admin)
    .bind(session.is_moderator)
    .bind(session.is_welcome_wagon)
    .bind(session.expires_at.to_rfc3339())
    .execute(pool)
    .await?;

    Ok(())
}

/// Look up an active (non-revoked, non-expired) session by ID.
pub async fn get_active_session(
    pool: &SqlitePool,
    session_id: &str,
) -> sqlx::Result<Option<SessionRow>> {
    let row: Option<SessionRow> = sqlx::query_as(
        r#"
        SELECT
            id, user_id, username, display_name, avatar_url,
            CAST(is_admin AS BOOLEAN) AS is_admin,
            CAST(is_moderator AS BOOLEAN) AS is_moderator,
            CAST(is_welcome_wagon AS BOOLEAN) AS is_welcome_wagon,
            expires_at, revoked_at
        FROM sessions
        WHERE id = ? AND revoked_at IS NULL
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let expired = DateTime::parse_from_rfc3339(&row.expires_at)
        .map(|dt| dt.with_timezone(&Utc) <= Utc::now())
        .unwrap_or(true);

    if expired {
        let _ = revoke_session(pool, session_id).await;
        return Ok(None);
    }

    Ok(Some(row))
}

pub async fn revoke_session(pool: &SqlitePool, session_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND revoked_at IS NULL
        "#,
    )
    .bind(session_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn revoke_all_user_sessions(pool: &SqlitePool, user_id: u64) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND revoked_at IS NULL
        "#,
    )
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persist live Discord capability changes (e.g. partial demotion) across all active sessions for a user.
pub async fn update_user_session_capabilities(
    pool: &SqlitePool,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET is_admin = ?, is_moderator = ?, is_welcome_wagon = ?
        WHERE user_id = ? AND revoked_at IS NULL
        "#,
    )
    .bind(is_admin)
    .bind(is_moderator)
    .bind(is_welcome_wagon)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Delete expired or revoked sessions so the `sessions` table does not grow unboundedly.
pub async fn prune_stale_sessions(pool: &SqlitePool) -> sqlx::Result<u64> {
    let now_str = Utc::now().to_rfc3339();
    let res = sqlx::query("DELETE FROM sessions WHERE revoked_at IS NOT NULL OR expires_at <= ?")
        .bind(now_str)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}
