use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use super::inventory::add_to_inventory_tx;
use super::{
    DAILY_COOLDOWN_HOURS, DAILY_STREAK_GRACE_HOURS, ITEM_FRESH_BASIL, SELECT_STATS_BY_USER_SQL,
    STARTER_COINS, TomatoEconomySummary, TomatoStatField, TomatoStats, ensure_and_lock_stats_rows,
    ensure_stats_row, roll_lootbox_with_pity,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoinTransferResult {
    Transferred {
        sender_balance: i64,
        recipient_balance: i64,
    },
    InsufficientFunds {
        sender_balance: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DailyClaimResult {
    Claimed {
        reward: i64,
        streak_bonus: i64,
        new_balance: i64,
        streak: i64,
        best_streak: i64,
        weekly_bonus_item: Option<&'static str>,
    },
    OnCooldown {
        hours: i64,
        minutes: i64,
        next_available_unix: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityMilestoneProgress {
    pub message_count: i64,
    pub reached_milestone: bool,
    pub basil_only: bool,
}

/// Read-only lookup of a user's `tomato_stats` row in `scope_key`.
pub async fn get_stats(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> sqlx::Result<Option<TomatoStats>> {
    sqlx::query_as(SELECT_STATS_BY_USER_SQL)
        .bind(scope_key)
        .bind(user_id as i64)
        .fetch_optional(pool)
        .await
}

/// Fetch or create a user's `tomato_stats` row in `scope_key`.
pub async fn get_or_create_stats(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> sqlx::Result<TomatoStats> {
    ensure_stats_row(pool, scope_key, user_id).await?;
    get_stats(pool, scope_key, user_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// Atomically claim the starter pack (5 Regular Tomatoes + 2 Fresh Basil + 50 Coins, once per scope).
pub async fn claim_starter_tomatoes(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET claimed_starter = TRUE,
            coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4 AND claimed_starter = FALSE
        "#,
    )
    .bind(STARTER_COINS)
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    add_to_inventory_tx(&mut tx, scope_key, user_id, "Regular Tomato", 5).await?;
    add_to_inventory_tx(&mut tx, scope_key, user_id, ITEM_FRESH_BASIL, 2).await?;
    tx.commit().await?;
    Ok(true)
}

/// Atomically check the 22-hour cooldown and grant base coins + daily streak bonus.
pub async fn process_daily_claim(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    base_reward_coins: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<DailyClaimResult> {
    process_daily_claim_with_bonus(pool, scope_key, user_id, base_reward_coins, now, 0.25).await
}

pub async fn process_daily_claim_with_bonus(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    base_reward_coins: i64,
    now: DateTime<Utc>,
    weekly_bonus_roll: f64,
) -> sqlx::Result<DailyClaimResult> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (last_claim, current_coins, prev_streak, prev_best, prev_pity): (
        Option<String>,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT last_daily_claim, coins, daily_streak, best_daily_streak, lootbox_pity FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let cooldown = Duration::hours(DAILY_COOLDOWN_HOURS);
    let grace = Duration::hours(DAILY_STREAK_GRACE_HOURS);
    let mut next_streak = 1i64;

    let now_secs = DateTime::<Utc>::from_timestamp(now.timestamp(), 0).unwrap_or(now);

    if let Some(last_str) = last_claim
        && let Ok(last_dt) = DateTime::parse_from_rfc3339(&last_str)
    {
        let last_utc_raw = last_dt.with_timezone(&Utc);
        let last_utc =
            DateTime::<Utc>::from_timestamp(last_utc_raw.timestamp(), 0).unwrap_or(last_utc_raw);
        let elapsed = now_secs.signed_duration_since(last_utc);
        if elapsed < cooldown {
            let remaining = cooldown - elapsed;
            let total_minutes = remaining.num_minutes().max(0);
            let hours = total_minutes / 60;
            let minutes = total_minutes % 60;
            let next_available_unix = (last_utc + cooldown).timestamp();
            tx.commit().await?;
            return Ok(DailyClaimResult::OnCooldown {
                hours,
                minutes,
                next_available_unix,
            });
        }
        if elapsed <= grace {
            next_streak = prev_streak.saturating_add(1).max(1);
        }
    }

    let best_streak = prev_best.max(next_streak);
    let streak_bonus = 10 * (next_streak - 1).clamp(0, 10);
    let total_reward = base_reward_coins.max(0).saturating_add(streak_bonus);
    let new_balance = current_coins
        .saturating_add(total_reward)
        .clamp(0, MAX_TOMATO_COINS);
    let now_str = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let (weekly_bonus_item, new_pity) = if next_streak % 7 == 0 {
        let (item, updated_pity) = roll_lootbox_with_pity(prev_pity, weekly_bonus_roll);
        add_to_inventory_tx(&mut tx, scope_key, user_id, item, 1).await?;
        (Some(item), updated_pity)
    } else {
        (None, prev_pity)
    };

    add_to_inventory_tx(&mut tx, scope_key, user_id, ITEM_FRESH_BASIL, 1).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = $1,
            last_daily_claim = $2,
            daily_streak = $3,
            best_daily_streak = $4,
            lootbox_pity = $5,
            updated_at = utc_now_iso()
        WHERE scope_key = $6 AND user_id = $7
        "#,
    )
    .bind(new_balance)
    .bind(now_str)
    .bind(next_streak)
    .bind(best_streak)
    .bind(new_pity)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DailyClaimResult::Claimed {
        reward: total_reward,
        streak_bonus,
        new_balance,
        streak: next_streak,
        best_streak,
        weekly_bonus_item,
    })
}

/// Atomically increment one of the whitelisted numeric stat columns.
pub async fn increment_stat(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    field: TomatoStatField,
    delta: i64,
) -> sqlx::Result<()> {
    if delta < 0 {
        return Err(sqlx::Error::Protocol(
            "stat increment delta must be non-negative".into(),
        ));
    }
    if field == TomatoStatField::FastestReflex && delta == 0 {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    if field == TomatoStatField::Coins {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = LEAST(coins + $1, $2),
                updated_at = utc_now_iso()
            WHERE scope_key = $3 AND user_id = $4
            "#,
        )
        .bind(delta.min(MAX_TOMATO_COINS))
        .bind(MAX_TOMATO_COINS)
        .bind(scope_key)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(field.increment_sql())
            .bind(delta)
            .bind(scope_key)
            .bind(user_id as i64)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Increment `message_count` and evaluate/update the persisted `next_milestone`.
pub async fn record_activity_message(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    next_gap: i64,
) -> sqlx::Result<ActivityMilestoneProgress> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (opted_out, basil_only, prev_count): (bool, bool, i64) = sqlx::query_as(
        "SELECT opted_out, basil_only, message_count FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if opted_out {
        tx.commit().await?;
        return Ok(ActivityMilestoneProgress {
            message_count: prev_count,
            reached_milestone: false,
            basil_only,
        });
    }

    let (count, milestone): (i64, Option<i64>) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET message_count = message_count + 1,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        RETURNING message_count, next_milestone
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let reached_milestone = match milestone {
        None => {
            sqlx::query(
                "UPDATE tomato_stats SET next_milestone = $1 WHERE scope_key = $2 AND user_id = $3",
            )
            .bind(count + next_gap)
            .bind(scope_key)
            .bind(user_id as i64)
            .execute(&mut *tx)
            .await?;
            false
        }
        Some(target) if count >= target => {
            sqlx::query(
                "UPDATE tomato_stats SET next_milestone = $1 WHERE scope_key = $2 AND user_id = $3",
            )
            .bind(count + next_gap)
            .bind(scope_key)
            .bind(user_id as i64)
            .execute(&mut *tx)
            .await?;
            true
        }
        Some(_) => false,
    };

    tx.commit().await?;
    Ok(ActivityMilestoneProgress {
        message_count: count,
        reached_milestone,
        basil_only,
    })
}

pub async fn get_leaderboard(
    pool: &PgPool,
    scope_key: &str,
    field: TomatoStatField,
    limit: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    get_leaderboard_page(pool, scope_key, field, limit, 0).await
}

pub async fn get_leaderboard_page(
    pool: &PgPool,
    scope_key: &str,
    field: TomatoStatField,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    sqlx::query_as(field.leaderboard_sql())
        .bind(scope_key)
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(pool)
        .await
}

pub async fn count_leaderboard_players(
    pool: &PgPool,
    scope_key: &str,
    field: TomatoStatField,
) -> sqlx::Result<i64> {
    let (count,): (i64,) = sqlx::query_as(field.count_sql())
        .bind(scope_key)
        .fetch_one(pool)
        .await?;
    Ok(count)
}

/// 1-based leaderboard rank for a user on a given `TomatoStatField` in `scope_key`.
pub async fn get_user_rank(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    field: TomatoStatField,
) -> sqlx::Result<Option<i64>> {
    let Some((Some(val),)) = sqlx::query_as::<_, (Option<i64>,)>(field.select_value_sql())
        .bind(scope_key)
        .bind(user_id as i64)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    if val <= 0 {
        return Ok(None);
    }
    let (rank,): (i64,) = sqlx::query_as(field.rank_sql())
        .bind(scope_key)
        .bind(val)
        .bind(user_id as i64)
        .fetch_one(pool)
        .await?;
    Ok(Some(rank))
}

/// Check whether `user_id` has an active `game_participation` GDPR restriction in ANY of
/// `privacy_scope_keys` (used for shared Tomato networks with per-guild privacy settings).
pub async fn is_game_participation_restricted_any_scope(
    pool: &PgPool,
    privacy_scope_keys: &[String],
    user_id: u64,
) -> sqlx::Result<bool> {
    if privacy_scope_keys.is_empty() {
        return Ok(false);
    }
    let (restricted,): (bool,) = sqlx::query_as(
        "SELECT EXISTS(
            SELECT 1 FROM processing_restrictions
            WHERE scope_key = ANY($1) AND user_id = $2
              AND restriction_type = 'game_participation' AND lifted_at IS NULL
        )",
    )
    .bind(privacy_scope_keys)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(restricted)
}

/// Privacy-filtered paginated public Tomato leaderboard excluding `opted_out = TRUE` players
/// and anyone with an active `game_participation` GDPR restriction in ANY scope of
/// `privacy_scope_keys`.
pub async fn get_public_leaderboard_page_for_scopes(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_keys: &[String],
    field: TomatoStatField,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    sqlx::query_as(field.public_leaderboard_sql())
        .bind(scope_key)
        .bind(privacy_scope_keys)
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(pool)
        .await
}

/// Privacy-filtered paginated public Tomato leaderboard excluding `opted_out = TRUE` players
/// and anyone with an active `game_participation` GDPR restriction in `privacy_scope_key`.
pub async fn get_public_leaderboard_page(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_key: &str,
    field: TomatoStatField,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    let scopes = [privacy_scope_key.to_string()];
    get_public_leaderboard_page_for_scopes(pool, scope_key, &scopes, field, limit, offset).await
}

pub async fn count_public_leaderboard_players_for_scopes(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_keys: &[String],
    field: TomatoStatField,
) -> sqlx::Result<i64> {
    let (count,): (i64,) = sqlx::query_as(field.public_count_sql())
        .bind(scope_key)
        .bind(privacy_scope_keys)
        .fetch_one(pool)
        .await?;
    Ok(count)
}

pub async fn count_public_leaderboard_players(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_key: &str,
    field: TomatoStatField,
) -> sqlx::Result<i64> {
    let scopes = [privacy_scope_key.to_string()];
    count_public_leaderboard_players_for_scopes(pool, scope_key, &scopes, field).await
}

pub async fn get_public_user_rank_for_scopes(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_keys: &[String],
    user_id: u64,
    field: TomatoStatField,
) -> sqlx::Result<Option<(i64, i64)>> {
    if is_game_participation_restricted_any_scope(pool, privacy_scope_keys, user_id).await? {
        return Ok(None);
    }

    let opted_out: Option<(bool,)> =
        sqlx::query_as("SELECT opted_out FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
            .bind(user_id as i64)
            .fetch_optional(pool)
            .await?;
    let Some((false,)) = opted_out else {
        return Ok(None);
    };

    let Some((Some(val),)) = sqlx::query_as::<_, (Option<i64>,)>(field.select_value_sql())
        .bind(scope_key)
        .bind(user_id as i64)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    if val <= 0 {
        return Ok(None);
    }
    let (rank,): (i64,) = sqlx::query_as(field.public_rank_sql())
        .bind(scope_key)
        .bind(privacy_scope_keys)
        .bind(val)
        .bind(user_id as i64)
        .fetch_one(pool)
        .await?;
    Ok(Some((rank, val)))
}

pub async fn get_public_user_rank(
    pool: &PgPool,
    scope_key: &str,
    privacy_scope_key: &str,
    user_id: u64,
    field: TomatoStatField,
) -> sqlx::Result<Option<(i64, i64)>> {
    let scopes = [privacy_scope_key.to_string()];
    get_public_user_rank_for_scopes(pool, scope_key, &scopes, user_id, field).await
}

/// Atomically transfer Tomato Coins from `sender_id` to `recipient_id` within `scope_key`.
pub async fn transfer_coins(
    pool: &PgPool,
    scope_key: &str,
    sender_id: u64,
    recipient_id: u64,
    amount: i64,
) -> sqlx::Result<CoinTransferResult> {
    if amount <= 0 || sender_id == recipient_id {
        let sender_balance = get_stats(pool, scope_key, sender_id)
            .await?
            .map(|s| s.coins)
            .unwrap_or(0);
        return Ok(CoinTransferResult::InsufficientFunds { sender_balance });
    }
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[sender_id, recipient_id]).await?;

    let (sender_coins,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
            .bind(sender_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    if sender_coins < amount {
        tx.commit().await?;
        return Ok(CoinTransferResult::InsufficientFunds {
            sender_balance: sender_coins,
        });
    }

    let (recipient_coins,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
            .bind(recipient_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    // Check cap BEFORE debiting sender so coins can never be silently destroyed on transfer.
    if recipient_coins.saturating_add(amount) > MAX_TOMATO_COINS {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol(format!(
            "recipient coin balance would exceed MAX_TOMATO_COINS ({MAX_TOMATO_COINS})"
        )));
    }

    let (sender_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins - $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        RETURNING coins
        "#,
    )
    .bind(amount)
    .bind(scope_key)
    .bind(sender_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let (recipient_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins + $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        RETURNING coins
        "#,
    )
    .bind(amount)
    .bind(scope_key)
    .bind(recipient_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(CoinTransferResult::Transferred {
        sender_balance,
        recipient_balance,
    })
}

/// Aggregate summary of the Tomato Game economy for a scope.
pub async fn get_economy_summary(
    pool: &PgPool,
    scope_key: &str,
) -> sqlx::Result<TomatoEconomySummary> {
    sqlx::query_as(
        r#"
        SELECT
            COUNT(*)::bigint AS total_players,
            COALESCE(SUM(coins), 0)::bigint AS total_coins,
            COALESCE(SUM(tomatoes_thrown), 0)::bigint AS total_thrown,
            COALESCE(SUM(tomatoes_landed), 0)::bigint AS total_landed,
            COALESCE(SUM(tomatoes_dodged), 0)::bigint AS total_dodged,
            COALESCE(SUM(CASE WHEN opted_out THEN 1 ELSE 0 END), 0)::bigint AS opted_out_count,
            COALESCE(SUM(perfect_catches), 0)::bigint AS total_perfect_catches,
            COALESCE(SUM(duels_won), 0)::bigint AS total_duels
        FROM tomato_stats
        WHERE scope_key = $1
        "#,
    )
    .bind(scope_key)
    .fetch_one(pool)
    .await
}

pub const MAX_TOMATO_COINS: i64 = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoinAdjustMode {
    Add,
    Set,
    Reset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoinAdjustment {
    pub old_coins: i64,
    pub new_coins: i64,
}

/// Atomically add/subtract, set, or reset a member's Tomato Coins balance (Admin).
pub async fn admin_adjust_coins(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    mode: CoinAdjustMode,
    amount: i64,
) -> sqlx::Result<CoinAdjustment> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (old_coins,): (i64,) = sqlx::query_as(
        "SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_coins = match mode {
        CoinAdjustMode::Add => old_coins.saturating_add(amount).clamp(0, MAX_TOMATO_COINS),
        CoinAdjustMode::Set => amount.clamp(0, MAX_TOMATO_COINS),
        CoinAdjustMode::Reset => 0,
    };

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        "#,
    )
    .bind(new_coins)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(CoinAdjustment {
        old_coins,
        new_coins,
    })
}

/// Clear a member's `/daily` cooldown so they can claim immediately (and optionally set their streak).
pub async fn admin_reset_daily(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    restore_streak: Option<i64>,
) -> sqlx::Result<(i64, i64)> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (prev_streak, prev_best): (i64, i64) = sqlx::query_as(
        "SELECT daily_streak, best_daily_streak FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let next_streak = restore_streak
        .map(|s| s.clamp(0, 3_650))
        .unwrap_or(prev_streak);
    let next_best = prev_best.max(next_streak);
    let next_last_claim: Option<String> = if next_streak > 0 {
        Some(
            (Utc::now() - Duration::hours(DAILY_COOLDOWN_HOURS + 1))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        )
    } else {
        None
    };

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET last_daily_claim = $1,
            daily_streak = $2,
            best_daily_streak = $3,
            updated_at = utc_now_iso()
        WHERE scope_key = $4 AND user_id = $5
        "#,
    )
    .bind(next_last_claim)
    .bind(next_streak)
    .bind(next_best)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok((next_streak, next_best))
}

#[derive(Debug, Clone)]
pub struct MemberTomatoBrief {
    pub coins: i64,
    pub tomatoes_thrown: i64,
    pub opted_out: bool,
    pub basil_only: bool,
    pub splatted_until: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct MemberTomatoBriefRow {
    user_id: i64,
    coins: i64,
    tomatoes_thrown: i64,
    opted_out: bool,
    basil_only: bool,
    splatted_until: Option<String>,
}

/// Bulk-load lightweight Tomato Game summary fields per user for a guild's member directory
/// (wallet/stats from `scope_key`, active cosmetic splat from `tomato_splatted_states` for `guild_id`).
pub async fn get_all_member_tomato_briefs(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, MemberTomatoBrief>> {
    let rows: Vec<MemberTomatoBriefRow> = sqlx::query_as(
        r#"
        SELECT
            t.user_id,
            t.coins,
            t.tomatoes_thrown,
            t.opted_out,
            t.basil_only,
            s.splatted_until
        FROM tomato_stats t
        LEFT JOIN tomato_splatted_states s
            ON s.guild_id = $2 AND s.user_id = t.user_id
        WHERE t.scope_key = $1
        "#,
    )
    .bind(scope_key)
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let uid = crate::serde_snowflake::from_db_id(r.user_id)?.get();
            Some((
                uid,
                MemberTomatoBrief {
                    coins: r.coins,
                    tomatoes_thrown: r.tomatoes_thrown,
                    opted_out: r.opted_out,
                    basil_only: r.basil_only,
                    splatted_until: r.splatted_until,
                },
            ))
        })
        .collect())
}
