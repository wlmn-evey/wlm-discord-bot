use sqlx::SqlitePool;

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
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LockedChannelRow {
    pub channel_id: i64,
    pub locked_by: i64,
    pub locked_at: String,
    pub role_count: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct NewChannelLockEntry {
    pub role_id: u64,
    pub had_overwrite: bool,
    pub prev_allow: u64,
    pub prev_deny: u64,
}

/// Atomically persist pre-lock role permission snapshots for a channel.
/// Returns `false` (without overwriting) if the channel already has an active lock record.
pub async fn save_lock_snapshots(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
    locked_by: u64,
    entries: &[NewChannelLockEntry],
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let (existing,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM channel_locks WHERE guild_id = ? AND channel_id = ?")
            .bind(guild_id as i64)
            .bind(channel_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    if existing > 0 {
        tx.commit().await?;
        return Ok(false);
    }

    for entry in entries {
        sqlx::query(
            r#"
            INSERT INTO channel_locks (
                guild_id, channel_id, role_id, had_overwrite, prev_allow, prev_deny, locked_by
            )
            VALUES (?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .bind(entry.role_id as i64)
        .bind(entry.had_overwrite)
        .bind(entry.prev_allow as i64)
        .bind(entry.prev_deny as i64)
        .bind(locked_by as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(true)
}

/// Load stored pre-lock overwrite snapshots for a channel (empty if not locked via `/lock`).
pub async fn get_lock_snapshots(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<Vec<ChannelLockSnapshot>> {
    sqlx::query_as(
        r#"
        SELECT
            guild_id,
            channel_id,
            role_id,
            CAST(had_overwrite AS BOOLEAN) AS had_overwrite,
            prev_allow,
            prev_deny,
            locked_by,
            locked_at
        FROM channel_locks
        WHERE guild_id = ? AND channel_id = ?
        ORDER BY role_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .fetch_all(pool)
    .await
}

/// Delete stored lock snapshots for a channel (after successful `/unlock` or lock rollback).
pub async fn delete_lock_snapshots(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM channel_locks WHERE guild_id = ? AND channel_id = ?")
        .bind(guild_id as i64)
        .bind(channel_id as i64)
        .execute(pool)
        .await?;
    Ok(())
}

/// List all channels currently locked via `/lock` in a guild, ordered newest first.
pub async fn list_locked_channels(
    pool: &SqlitePool,
    guild_id: u64,
) -> sqlx::Result<Vec<LockedChannelRow>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            MIN(locked_by) AS locked_by,
            MIN(locked_at) AS locked_at,
            COUNT(*) AS role_count
        FROM channel_locks
        WHERE guild_id = ?
        GROUP BY channel_id
        ORDER BY MIN(locked_at) DESC, channel_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// Count distinct channels currently locked via `/lock` in a guild.
pub async fn count_locked_channels(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(DISTINCT channel_id) FROM channel_locks WHERE guild_id = ?")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}
