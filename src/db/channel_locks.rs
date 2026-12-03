use chrono::Utc;
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ChannelLockSnapshot {
    pub guild_id: i64,
    pub channel_id: i64,
    pub role_id: i64,
    pub had_overwrite: bool,
    pub prev_allow: i64,
    pub prev_deny: i64,
    pub locked_by: i64,
    pub locked_at: String,
    pub unlock_at: Option<String>,
    pub is_thread: bool,
    pub log_channel_id: Option<i64>,
    pub log_message_id: Option<i64>,
    pub lock_token: Option<String>,
}

fn channel_lock_advisory_key(guild_id: u64, channel_id: u64) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in b"channel_locks:" {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in guild_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in channel_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash as i64
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LockedChannelRow {
    pub channel_id: i64,
    pub locked_by: i64,
    pub locked_at: String,
    pub unlock_at: Option<String>,
    pub is_thread: bool,
    pub role_count: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct NewChannelLockEntry {
    pub role_id: u64,
    pub had_overwrite: bool,
    pub prev_allow: u64,
    pub prev_deny: u64,
}

/// Atomically persist pre-lock role permission snapshots for a channel (or a single marker row
/// for a locked thread). Returns `false` if the channel already has an active lock record.
pub async fn save_lock_snapshots(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    locked_by: u64,
    entries: &[NewChannelLockEntry],
) -> sqlx::Result<bool> {
    save_lock_snapshots_ext(pool, guild_id, channel_id, locked_by, entries, None, false).await
}

/// Extended version of `save_lock_snapshots` supporting optional auto-unlock timestamp and thread locks.
pub async fn save_lock_snapshots_ext(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    locked_by: u64,
    entries: &[NewChannelLockEntry],
    unlock_at: Option<&str>,
    is_thread: bool,
) -> sqlx::Result<bool> {
    save_lock_snapshots_with_token(
        pool, guild_id, channel_id, locked_by, entries, unlock_at, is_thread,
    )
    .await
    .map(|opt| opt.is_some())
}

/// Persist pre-lock snapshots atomically with a unique per-lock instance token so stale
/// `#mod-log` unlock buttons from earlier locks cannot unlock a newer lock.
/// Returns `Ok(Some(lock_token))` on success or `Ok(None)` if the channel is already locked.
pub async fn save_lock_snapshots_with_token(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    locked_by: u64,
    entries: &[NewChannelLockEntry],
    unlock_at: Option<&str>,
    is_thread: bool,
) -> sqlx::Result<Option<String>> {
    let mut tx = pool.begin().await?;
    let lock_key = channel_lock_advisory_key(guild_id, channel_id);
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key)
        .execute(&mut *tx)
        .await?;

    let (existing,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM channel_locks WHERE guild_id = $1 AND channel_id = $2",
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if existing > 0 {
        tx.commit().await?;
        return Ok(None);
    }

    let lock_token = Utc::now().timestamp_millis().to_string();

    for entry in entries {
        let res = sqlx::query(
            r#"
            INSERT INTO channel_locks (
                guild_id, channel_id, role_id, had_overwrite, prev_allow, prev_deny,
                locked_by, unlock_at, is_thread, lock_token
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .bind(entry.role_id as i64)
        .bind(entry.had_overwrite)
        .bind(entry.prev_allow as i64)
        .bind(entry.prev_deny as i64)
        .bind(locked_by as i64)
        .bind(unlock_at)
        .bind(is_thread)
        .bind(&lock_token)
        .execute(&mut *tx)
        .await;

        if let Err(sqlx::Error::Database(db_err)) = &res
            && db_err.code().as_deref() == Some("23505")
        {
            return Ok(None);
        }
        res?;
    }

    tx.commit().await?;
    Ok(Some(lock_token))
}

/// Record the `#mod-log` message coordinates for an active channel lock so any unlock path
/// can sync/disable the lock card's Unlock button.
pub async fn set_lock_log_message(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    log_channel_id: u64,
    log_message_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE channel_locks
        SET log_channel_id = $1, log_message_id = $2
        WHERE guild_id = $3 AND channel_id = $4
        "#,
    )
    .bind(log_channel_id as i64)
    .bind(log_message_id as i64)
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Load stored pre-lock overwrite snapshots for a channel or thread (empty if not locked via `/lock`).
pub async fn get_lock_snapshots(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<Vec<ChannelLockSnapshot>> {
    sqlx::query_as(
        r#"
        SELECT
            guild_id,
            channel_id,
            role_id,
            had_overwrite,
            prev_allow,
            prev_deny,
            locked_by,
            locked_at,
            unlock_at,
            is_thread,
            log_channel_id,
            log_message_id,
            lock_token
        FROM channel_locks
        WHERE guild_id = $1 AND channel_id = $2
        ORDER BY role_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .fetch_all(pool)
    .await
}

/// Delete stored lock snapshots for a channel (after successful `/unlock` or lock rollback).
/// Returns `true` if at least one row was deleted (atomic claim preventing duplicate unlock logs).
pub async fn delete_lock_snapshots(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM channel_locks WHERE guild_id = $1 AND channel_id = $2")
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Delete stored lock snapshots only if `expected_token` matches (or is `None`), returning the
/// deleted rows so callers can sync any `#mod-log` card atomically.
pub async fn delete_lock_snapshots_returning(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    expected_token: Option<&str>,
) -> sqlx::Result<Vec<ChannelLockSnapshot>> {
    sqlx::query_as(
        r#"
        DELETE FROM channel_locks
        WHERE guild_id = $1
          AND channel_id = $2
          AND ($3::text IS NULL OR lock_token = $3)
        RETURNING
            guild_id,
            channel_id,
            role_id,
            had_overwrite,
            prev_allow,
            prev_deny,
            locked_by,
            locked_at,
            unlock_at,
            is_thread,
            log_channel_id,
            log_message_id,
            lock_token
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(expected_token)
    .fetch_all(pool)
    .await
}

/// List all channels and threads currently locked via `/lock` in a guild, ordered newest first.
pub async fn list_locked_channels(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<LockedChannelRow>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            MIN(locked_by) AS locked_by,
            MIN(locked_at) AS locked_at,
            MIN(unlock_at) AS unlock_at,
            BOOL_OR(is_thread) AS is_thread,
            COUNT(*) AS role_count
        FROM channel_locks
        WHERE guild_id = $1
        GROUP BY channel_id
        ORDER BY MIN(locked_at) DESC, channel_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// List distinct `(guild_id, channel_id)` locks whose scheduled `unlock_at` has elapsed.
pub async fn list_due_auto_unlocks(pool: &PgPool, now_iso: &str) -> sqlx::Result<Vec<(i64, i64)>> {
    sqlx::query_as(
        r#"
        SELECT guild_id, channel_id
        FROM channel_locks
        WHERE unlock_at IS NOT NULL AND unlock_at <= $1
        GROUP BY guild_id, channel_id
        ORDER BY MIN(unlock_at) ASC
        "#,
    )
    .bind(now_iso)
    .fetch_all(pool)
    .await
}

/// Count distinct channels currently locked via `/lock` in a guild.
pub async fn count_locked_channels(pool: &PgPool, guild_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(DISTINCT channel_id) FROM channel_locks WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}
