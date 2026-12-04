use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

use crate::serde_snowflake;

pub const XP_COOLDOWN_SECONDS: i64 = 60;
/// Hard ceiling for stored user XP so `level_for_total_xp` stays fast and overflow-free.
pub const MAX_USER_XP: i64 = 100_000_000;
/// Highest level achievable within `MAX_USER_XP` (`cumulative_xp_for_level(387) > MAX_USER_XP`).
pub const MAX_ACHIEVABLE_LEVEL: i64 = 386;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XpAdjustment {
    pub old_xp: i64,
    pub new_xp: i64,
    pub old_level: i64,
    pub new_level: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct UserProfileRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub xp: i64,
    pub level: i64,
    pub is_approved: bool,
    pub notes: String,
    pub last_xp_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XpAwardOutcome {
    pub awarded: bool,
    pub xp_gained: i64,
    pub total_xp: i64,
    pub old_level: i64,
    pub new_level: i64,
}

impl XpAwardOutcome {
    pub fn leveled_up(&self) -> bool {
        self.awarded && self.new_level > self.old_level
    }
}

/// Cumulative XP required to reach `level` (level 1 starts at 0 XP).
/// Smooth quadratic curve: XP needed from level L to L+1 is `5*L^2 + 50*L + 100`.
pub fn xp_needed_for_next_level(level: i64) -> i64 {
    let l = level.clamp(1, MAX_ACHIEVABLE_LEVEL + 1);
    5_i64
        .saturating_mul(l)
        .saturating_mul(l)
        .saturating_add(50_i64.saturating_mul(l))
        .saturating_add(100)
}

/// Cumulative total XP threshold where `level` begins.
pub fn cumulative_xp_for_level(level: i64) -> i64 {
    let target = level.clamp(1, MAX_ACHIEVABLE_LEVEL + 1);
    let mut total = 0_i64;
    for l in 1..target {
        total = total.saturating_add(xp_needed_for_next_level(l));
    }
    total
}

/// Derive level (1-based) from cumulative total XP (defensively clamped to `0..=MAX_USER_XP`).
pub fn level_for_total_xp(total_xp: i64) -> i64 {
    let mut level = 1;
    let mut remaining = total_xp.clamp(0, MAX_USER_XP);
    loop {
        let needed = xp_needed_for_next_level(level);
        if remaining < needed {
            return level;
        }
        remaining -= needed;
        level += 1;
    }
}

/// Progress within the current level: `(level, xp_into_level, xp_required_for_level)`.
pub fn level_progress(total_xp: i64) -> (i64, i64, i64) {
    let level = level_for_total_xp(total_xp);
    let floor = cumulative_xp_for_level(level);
    let needed = xp_needed_for_next_level(level);
    (level, (total_xp - floor).max(0), needed)
}

async fn ensure_user_row(
    executor: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(executor)
    .await?;
    Ok(())
}

/// Atomically award `xp_gain` if the user's 60-second cooldown has elapsed.
pub async fn award_message_xp(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    xp_gain: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<XpAwardOutcome> {
    let mut tx = pool.begin().await?;
    ensure_user_row(&mut *tx, user_id, guild_id).await?;

    let (current_xp, current_level, last_xp_at): (i64, i64, Option<String>) = sqlx::query_as(
        "SELECT xp, level, last_xp_at FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if let Some(last_str) = last_xp_at
        && let Ok(last_dt) = DateTime::parse_from_rfc3339(&last_str)
        && now.signed_duration_since(last_dt.with_timezone(&Utc))
            < Duration::seconds(XP_COOLDOWN_SECONDS)
    {
        tx.commit().await?;
        return Ok(XpAwardOutcome {
            awarded: false,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }

    if xp_gain <= 0 {
        tx.commit().await?;
        return Ok(XpAwardOutcome {
            awarded: false,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }

    let new_xp = current_xp.saturating_add(xp_gain).clamp(0, MAX_USER_XP);
    let effective_gain = new_xp - current_xp;
    if effective_gain <= 0 {
        tx.commit().await?;
        return Ok(XpAwardOutcome {
            awarded: false,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }
    let new_level = level_for_total_xp(new_xp);
    let now_str = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    crate::db::xp_ledger::insert_ledger_entry_in_tx(
        &mut tx,
        guild_id,
        user_id,
        effective_gain,
        crate::db::xp_ledger::XpSource::Message,
        "Chat message XP",
        None,
        None,
        &now_str,
    )
    .await?;

    sqlx::query(
        r#"
        UPDATE users
        SET xp = $1,
            level = $2,
            last_xp_at = $3,
            updated_at = utc_now_iso()
        WHERE user_id = $4 AND guild_id = $5
        "#,
    )
    .bind(new_xp)
    .bind(new_level)
    .bind(now_str)
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAwardOutcome {
        awarded: true,
        xp_gained: effective_gain,
        total_xp: new_xp,
        old_level: current_level,
        new_level,
    })
}

/// Atomically set a user's exact XP (clamped to `0..=MAX_USER_XP`) and recalculate their level.
pub async fn set_user_xp(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    target_xp: i64,
) -> sqlx::Result<XpAdjustment> {
    let mut tx = pool.begin().await?;
    ensure_user_row(&mut *tx, user_id, guild_id).await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_xp = target_xp.clamp(0, MAX_USER_XP);
    let new_level = level_for_total_xp(new_xp);
    let delta = new_xp - old_xp;
    if delta != 0 {
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        crate::db::xp_ledger::insert_ledger_entry_in_tx(
            &mut tx,
            guild_id,
            user_id,
            delta,
            crate::db::xp_ledger::XpSource::AdminAward,
            "Exact XP update",
            None,
            None,
            &now_iso,
        )
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE users
        SET xp = $1,
            level = $2,
            updated_at = utc_now_iso()
        WHERE user_id = $3 AND guild_id = $4
        "#,
    )
    .bind(new_xp)
    .bind(new_level)
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    })
}

/// Atomically add or subtract XP (clamped to `0..=MAX_USER_XP`) and recalculate the user's level.
pub async fn adjust_user_xp(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    delta: i64,
) -> sqlx::Result<XpAdjustment> {
    let mut tx = pool.begin().await?;
    ensure_user_row(&mut *tx, user_id, guild_id).await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_xp = old_xp.saturating_add(delta).clamp(0, MAX_USER_XP);
    let new_level = level_for_total_xp(new_xp);
    let effective_delta = new_xp - old_xp;
    if effective_delta != 0 {
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        crate::db::xp_ledger::insert_ledger_entry_in_tx(
            &mut tx,
            guild_id,
            user_id,
            effective_delta,
            crate::db::xp_ledger::XpSource::AdminAward,
            "XP adjustment",
            None,
            None,
            &now_iso,
        )
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE users
        SET xp = $1,
            level = $2,
            updated_at = utc_now_iso()
        WHERE user_id = $3 AND guild_id = $4
        "#,
    )
    .bind(new_xp)
    .bind(new_level)
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    })
}

/// Read-only lookup of a user profile (does not insert rows for unranked members/bots).
pub async fn get_user(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<Option<UserProfileRow>> {
    sqlx::query_as(
        r#"
        SELECT
            user_id, guild_id, xp, level, is_approved, notes, last_xp_at
        FROM users
        WHERE user_id = $1 AND guild_id = $2
        "#,
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn get_or_create_user(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<UserProfileRow> {
    ensure_user_row(pool, user_id, guild_id).await?;
    get_user(pool, user_id, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// 1-based rank of a user within the guild ordered by XP descending (returns `None` if user has 0 XP).
pub async fn get_user_rank(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<Option<i64>> {
    let Some(profile) = get_user(pool, user_id, guild_id).await? else {
        return Ok(None);
    };
    if profile.xp <= 0 {
        return Ok(None);
    }

    let (higher_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM users WHERE guild_id = $1 AND xp > 0 AND (xp > $2 OR (xp = $2 AND user_id < $3))",
    )
    .bind(guild_id as i64)
    .bind(profile.xp)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(Some(higher_count + 1))
}

pub async fn count_ranked_users(pool: &PgPool, guild_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM users WHERE guild_id = $1 AND xp > 0")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

pub async fn get_xp_leaderboard(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<UserProfileRow>> {
    let clamped_limit = limit.clamp(1, 500);
    let clamped_offset = offset.max(0);
    sqlx::query_as(
        r#"
        SELECT
            user_id, guild_id, xp, level, is_approved, notes, last_xp_at
        FROM users
        WHERE guild_id = $1 AND xp > 0
        ORDER BY xp DESC, user_id ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(clamped_limit)
    .bind(clamped_offset)
    .fetch_all(pool)
    .await
}

/// Fetch all persisted user profiles for a guild in one query (avoids N+1 queries for directory views).
pub async fn get_all_guild_user_profiles(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, UserProfileRow>> {
    let rows: Vec<UserProfileRow> = sqlx::query_as(
        r#"
        SELECT
            user_id, guild_id, xp, level, is_approved, notes, last_xp_at
        FROM users
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let uid = serde_snowflake::from_db_id(r.user_id)?.get();
            Some((uid, r))
        })
        .collect())
}

pub async fn set_user_approved(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    approved: bool,
) -> sqlx::Result<()> {
    ensure_user_row(pool, user_id, guild_id).await?;
    sqlx::query(
        r#"
        UPDATE users
        SET is_approved = $1,
            updated_at = utc_now_iso()
        WHERE user_id = $2 AND guild_id = $3
        "#,
    )
    .bind(approved)
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn append_user_note(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    moderator_tag: &str,
    note: &str,
) -> sqlx::Result<String> {
    let mut tx = pool.begin().await?;
    ensure_user_row(&mut *tx, user_id, guild_id).await?;

    let (existing,): (String,) =
        sqlx::query_as("SELECT notes FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE")
            .bind(user_id as i64)
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    let timestamp = Utc::now().format("%Y-%m-%d %H:%M UTC");
    let entry = format!("[{timestamp}] ({moderator_tag}): {}", note.trim());
    let updated = if existing.trim().is_empty() {
        entry
    } else {
        format!("{existing}\n{entry}")
    };

    sqlx::query(
        r#"
        UPDATE users
        SET notes = $1,
            updated_at = utc_now_iso()
        WHERE user_id = $2 AND guild_id = $3
        "#,
    )
    .bind(&updated)
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(updated)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct LevelRoleRewardRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub level: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub role_id: i64,
    pub bonus_coins: i64,
    pub created_at: String,
}

/// Upsert a milestone level role reward (with optional Tomato Coin bonus).
pub async fn upsert_level_role_reward(
    pool: &PgPool,
    guild_id: u64,
    level: i64,
    role_id: u64,
    bonus_coins: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO level_role_rewards (guild_id, level, role_id, bonus_coins)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT(guild_id, level) DO UPDATE SET
            role_id = EXCLUDED.role_id,
            bonus_coins = EXCLUDED.bonus_coins
        "#,
    )
    .bind(guild_id as i64)
    .bind(level.clamp(2, MAX_ACHIEVABLE_LEVEL))
    .bind(role_id as i64)
    .bind(bonus_coins.clamp(0, 100_000))
    .execute(pool)
    .await?;
    Ok(())
}

/// Delete a configured milestone level reward. Returns `true` if one existed.
pub async fn delete_level_role_reward(
    pool: &PgPool,
    guild_id: u64,
    level: i64,
) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM level_role_rewards WHERE guild_id = $1 AND level = $2")
        .bind(guild_id as i64)
        .bind(level)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// List all milestone level role rewards for a guild ordered by level ascending.
pub async fn list_level_role_rewards(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<LevelRoleRewardRow>> {
    sqlx::query_as(
        r#"
        SELECT guild_id, level, role_id, bonus_coins, created_at
        FROM level_role_rewards
        WHERE guild_id = $1
        ORDER BY level ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// List milestone rewards crossed when leveling from `old_level` to `new_level` (exclusive..=inclusive).
pub async fn get_level_rewards_in_range(
    pool: &PgPool,
    guild_id: u64,
    old_level: i64,
    new_level: i64,
) -> sqlx::Result<Vec<LevelRoleRewardRow>> {
    if new_level <= old_level {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        r#"
        SELECT guild_id, level, role_id, bonus_coins, created_at
        FROM level_role_rewards
        WHERE guild_id = $1 AND level > $2 AND level <= $3
        ORDER BY level ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(old_level)
    .bind(new_level)
    .fetch_all(pool)
    .await
}

/// Atomically claim a level milestone's Tomato Coin bonus once per `(guild_id, user_id, level)`
/// and credit the coins to `tomato_stats` (clamped to `MAX_TOMATO_COINS`) inside one transaction.
/// Returns `Ok(true)` if newly claimed and credited, or `Ok(false)` if already claimed or `<= 0`.
pub async fn claim_level_bonus_coins(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    level: i64,
    bonus_coins: i64,
) -> sqlx::Result<bool> {
    if bonus_coins <= 0 {
        return Ok(false);
    }

    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"
        INSERT INTO level_coin_rewards_claimed (guild_id, user_id, level, coins_awarded)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (guild_id, user_id, level) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(level)
    .bind(bonus_coins)
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    let scope_key = crate::db::networks::resolve_tomato_scope_key_in_tx(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO tomato_stats (scope_key, user_id) VALUES ($1, $2) ON CONFLICT (scope_key, user_id) DO NOTHING",
    )
    .bind(&scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(bonus_coins)
    .bind(crate::db::tomato::MAX_TOMATO_COINS)
    .bind(&scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Return `(target_rank, xp_gap)` for the member ranked directly ahead of `user_id`, if any.
pub async fn get_xp_gap_to_next_rank(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
) -> sqlx::Result<Option<(i64, i64)>> {
    let Some(rank) = get_user_rank(pool, user_id, guild_id).await? else {
        return Ok(None);
    };
    if rank <= 1 {
        return Ok(None);
    }
    let Some(profile) = get_user(pool, user_id, guild_id).await? else {
        return Ok(None);
    };
    let ahead: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT xp
        FROM users
        WHERE guild_id = $1 AND xp > 0 AND (xp > $2 OR (xp = $2 AND user_id < $3))
        ORDER BY xp ASC, user_id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(profile.xp)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(ahead.map(|(ahead_xp,)| (rank - 1, (ahead_xp - profile.xp).max(1))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_curve_is_monotonic_and_consistent() {
        assert_eq!(level_for_total_xp(0), 1);
        assert_eq!(xp_needed_for_next_level(1), 155);
        assert_eq!(level_for_total_xp(154), 1);
        assert_eq!(level_for_total_xp(155), 2);
        let (lvl, into, needed) = level_progress(200);
        assert_eq!(lvl, 2);
        assert_eq!(into, 45);
        assert_eq!(needed, xp_needed_for_next_level(2));
    }
}
