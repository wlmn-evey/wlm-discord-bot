use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;

use super::inventory::add_to_inventory_tx;
use super::{TomatoEconomySummary, TomatoStatField, TomatoStats, ensure_stats_row};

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
        new_balance: i64,
    },
    OnCooldown {
        hours: i64,
        minutes: i64,
        next_available_unix: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LootboxPurchaseResult {
    Purchased { new_balance: i64 },
    InsufficientFunds { current_balance: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityMilestoneProgress {
    pub message_count: i64,
    pub reached_milestone: bool,
}

/// Read-only lookup of a user's `tomato_stats` row (returns `None` if user hasn't played yet).
pub async fn get_stats(pool: &SqlitePool, user_id: u64) -> sqlx::Result<Option<TomatoStats>> {
    sqlx::query_as(
        r#"
        SELECT
            user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            CAST(claimed_starter AS BOOLEAN) AS claimed_starter,
            coins, last_daily_claim, message_count, next_milestone
        FROM tomato_stats
        WHERE user_id = ?
        "#,
    )
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await
}

/// Fetch or create a user's `tomato_stats` row.
pub async fn get_or_create_stats(pool: &SqlitePool, user_id: u64) -> sqlx::Result<TomatoStats> {
    ensure_stats_row(pool, user_id).await?;
    get_stats(pool, user_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// Atomically claim the 5 starter Regular Tomatoes (once per user).
pub async fn claim_starter_tomatoes(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET claimed_starter = 1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND claimed_starter = 0
        "#,
    )
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    add_to_inventory_tx(&mut tx, user_id, "Regular Tomato", 5).await?;
    tx.commit().await?;
    Ok(true)
}

/// Atomically check the 22-hour cooldown and grant `reward_coins` if eligible.
pub async fn process_daily_claim(
    pool: &SqlitePool,
    user_id: u64,
    reward_coins: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<DailyClaimResult> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (last_claim, current_coins): (Option<String>, i64) =
        sqlx::query_as("SELECT last_daily_claim, coins FROM tomato_stats WHERE user_id = ?")
            .bind(user_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    let cooldown = Duration::hours(22);
    if let Some(last_str) = last_claim
        && let Ok(last_dt) = DateTime::parse_from_rfc3339(&last_str)
    {
        let elapsed = now.signed_duration_since(last_dt.with_timezone(&Utc));
        if elapsed < cooldown {
            let remaining = cooldown - elapsed;
            let total_minutes = remaining.num_minutes().max(0);
            let hours = total_minutes / 60;
            let minutes = total_minutes % 60;
            let next_available_unix = (last_dt.with_timezone(&Utc) + cooldown).timestamp();
            tx.commit().await?;
            return Ok(DailyClaimResult::OnCooldown {
                hours,
                minutes,
                next_available_unix,
            });
        }
    }

    let now_str = now.to_rfc3339();
    let new_balance = current_coins + reward_coins;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = ?,
            last_daily_claim = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(new_balance)
    .bind(now_str)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DailyClaimResult::Claimed {
        reward: reward_coins,
        new_balance,
    })
}

/// Atomically deduct `cost` coins and add `chosen_item` to inventory in a single transaction.
/// Prevents TOCTOU race conditions where concurrent `/lootbox` calls drive coins negative.
pub async fn purchase_lootbox(
    pool: &SqlitePool,
    user_id: u64,
    cost: i64,
    chosen_item: &str,
) -> sqlx::Result<LootboxPurchaseResult> {
    purchase_lootboxes_bulk(pool, user_id, cost, &[(chosen_item, 1)]).await
}

/// Atomically deduct `total_cost` coins and add multiple rolled items in one transaction.
pub async fn purchase_lootboxes_bulk(
    pool: &SqlitePool,
    user_id: u64,
    total_cost: i64,
    items: &[(&str, i64)],
) -> sqlx::Result<LootboxPurchaseResult> {
    if total_cost <= 0 {
        return Err(sqlx::Error::Protocol(
            "lootbox cost must be positive".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND coins >= ?
        "#,
    )
    .bind(total_cost)
    .bind(user_id as i64)
    .bind(total_cost)
    .execute(&mut *tx)
    .await?;

    let (balance,): (i64,) = sqlx::query_as("SELECT coins FROM tomato_stats WHERE user_id = ?")
        .bind(user_id as i64)
        .fetch_one(&mut *tx)
        .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(LootboxPurchaseResult::InsufficientFunds {
            current_balance: balance,
        });
    }

    for (item_name, qty) in items {
        if *qty > 0 {
            add_to_inventory_tx(&mut tx, user_id, item_name, *qty).await?;
        }
    }
    tx.commit().await?;
    Ok(LootboxPurchaseResult::Purchased {
        new_balance: balance,
    })
}

/// Atomically increment one of the whitelisted numeric stat columns.
pub async fn increment_stat(
    pool: &SqlitePool,
    user_id: u64,
    field: TomatoStatField,
    delta: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    sqlx::query(field.increment_sql())
        .bind(delta)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

/// Increment `message_count` and evaluate/update the persisted `next_milestone`.
pub async fn record_activity_message(
    pool: &SqlitePool,
    user_id: u64,
    next_gap: i64,
) -> sqlx::Result<ActivityMilestoneProgress> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (count, milestone): (i64, Option<i64>) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET message_count = message_count + 1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING message_count, next_milestone
        "#,
    )
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let reached_milestone = match milestone {
        None => {
            sqlx::query("UPDATE tomato_stats SET next_milestone = ? WHERE user_id = ?")
                .bind(count + next_gap)
                .bind(user_id as i64)
                .execute(&mut *tx)
                .await?;
            false
        }
        Some(target) if count >= target => {
            sqlx::query("UPDATE tomato_stats SET next_milestone = ? WHERE user_id = ?")
                .bind(count + next_gap)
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
    })
}

pub async fn get_leaderboard(
    pool: &SqlitePool,
    field: TomatoStatField,
    limit: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    get_leaderboard_page(pool, field, limit, 0).await
}

pub async fn get_leaderboard_page(
    pool: &SqlitePool,
    field: TomatoStatField,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    sqlx::query_as(field.leaderboard_sql())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(pool)
        .await
}

pub async fn count_leaderboard_players(
    pool: &SqlitePool,
    field: TomatoStatField,
) -> sqlx::Result<i64> {
    let (count,): (i64,) = sqlx::query_as(field.leaderboard_count_sql())
        .fetch_one(pool)
        .await?;
    Ok(count)
}

/// Atomically transfer Tomato Coins from `sender_id` to `recipient_id`.
pub async fn transfer_coins(
    pool: &SqlitePool,
    sender_id: u64,
    recipient_id: u64,
    amount: i64,
) -> sqlx::Result<CoinTransferResult> {
    if amount <= 0 || sender_id == recipient_id {
        let sender_balance = get_stats(pool, sender_id)
            .await?
            .map(|s| s.coins)
            .unwrap_or(0);
        return Ok(CoinTransferResult::InsufficientFunds { sender_balance });
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, sender_id).await?;
    ensure_stats_row(&mut *tx, recipient_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND coins >= ?
        "#,
    )
    .bind(amount)
    .bind(sender_id as i64)
    .bind(amount)
    .execute(&mut *tx)
    .await?;

    let (sender_balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE user_id = ?")
            .bind(sender_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(CoinTransferResult::InsufficientFunds { sender_balance });
    }

    let (recipient_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING coins
        "#,
    )
    .bind(amount)
    .bind(recipient_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(CoinTransferResult::Transferred {
        sender_balance,
        recipient_balance,
    })
}

/// Aggregate summary of the Tomato Game economy for the dashboard.
pub async fn get_economy_summary(pool: &SqlitePool) -> sqlx::Result<TomatoEconomySummary> {
    sqlx::query_as(
        r#"
        SELECT
            COUNT(*) AS total_players,
            COALESCE(SUM(coins), 0) AS total_coins,
            COALESCE(SUM(tomatoes_thrown), 0) AS total_thrown,
            COALESCE(SUM(tomatoes_landed), 0) AS total_landed,
            COALESCE(SUM(tomatoes_dodged), 0) AS total_dodged
        FROM tomato_stats
        "#,
    )
    .fetch_one(pool)
    .await
}
