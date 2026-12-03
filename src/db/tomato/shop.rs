use std::collections::BTreeMap;

use sqlx::PgPool;

use super::inventory::{add_to_inventory_tx, get_item_quantity_tx};
use super::{ensure_stats_row, roll_lootbox_with_pity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LootboxPurchaseResult {
    Purchased { new_balance: i64 },
    InsufficientFunds { current_balance: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LootboxRollResult {
    Purchased {
        items: Vec<(&'static str, i64)>,
        new_balance: i64,
        new_pity: i64,
    },
    InsufficientFunds {
        current_balance: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShopPurchaseResult {
    Purchased {
        new_balance: i64,
        new_quantity: i64,
    },
    InsufficientFunds {
        current_balance: i64,
    },
    InventoryCapReached {
        current_quantity: i64,
        max_quantity: i64,
    },
}

/// Atomically deduct `cost` coins and add `chosen_item` to inventory in a single transaction.
pub async fn purchase_lootbox(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    cost: i64,
    chosen_item: &str,
) -> sqlx::Result<LootboxPurchaseResult> {
    purchase_lootboxes_bulk(pool, scope_key, user_id, cost, &[(chosen_item, 1)]).await
}

/// Atomically deduct `total_cost` coins and add multiple rolled items in one transaction.
pub async fn purchase_lootboxes_bulk(
    pool: &PgPool,
    scope_key: &str,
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
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3 AND coins >= $1
        "#,
    )
    .bind(total_cost)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let (balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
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
            add_to_inventory_tx(&mut tx, scope_key, user_id, item_name, *qty).await?;
        }
    }
    tx.commit().await?;
    Ok(LootboxPurchaseResult::Purchased {
        new_balance: balance,
    })
}

/// Atomically deduct `unit_cost * rolls.len()`, evaluate pity across every box,
/// persist updated `lootbox_pity`, and grant all rolled items in a single transaction.
pub async fn purchase_lootboxes_with_pity(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    unit_cost: i64,
    unit_rolls: &[f64],
) -> sqlx::Result<LootboxRollResult> {
    if unit_cost <= 0 || unit_rolls.is_empty() {
        return Err(sqlx::Error::Protocol(
            "lootbox cost and roll count must be positive".into(),
        ));
    }
    let total_cost = unit_cost
        .checked_mul(unit_rolls.len() as i64)
        .ok_or_else(|| sqlx::Error::Protocol("lootbox total cost overflow".into()))?;
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3 AND coins >= $1
        "#,
    )
    .bind(total_cost)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let (balance, mut pity): (i64, i64) = sqlx::query_as(
        "SELECT coins, lootbox_pity FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(LootboxRollResult::InsufficientFunds {
            current_balance: balance,
        });
    }

    let mut counts: BTreeMap<&'static str, i64> = BTreeMap::new();
    for &roll in unit_rolls {
        let (item, next_pity) = roll_lootbox_with_pity(pity, roll);
        pity = next_pity;
        *counts.entry(item).or_insert(0) += 1;
    }

    sqlx::query("UPDATE tomato_stats SET lootbox_pity = $1 WHERE scope_key = $2 AND user_id = $3")
        .bind(pity)
        .bind(scope_key)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;

    let items: Vec<(&'static str, i64)> = counts.into_iter().collect();
    for &(item_name, qty) in &items {
        add_to_inventory_tx(&mut tx, scope_key, user_id, item_name, qty).await?;
    }

    tx.commit().await?;
    Ok(LootboxRollResult::Purchased {
        items,
        new_balance: balance,
        new_pity: pity,
    })
}

/// Atomically purchase a catalog item from `/tomato-shop`, enforcing optional inventory cap.
pub async fn purchase_shop_item(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    cost: i64,
    item_name: &str,
    quantity: i64,
    max_owned: Option<i64>,
) -> sqlx::Result<ShopPurchaseResult> {
    if cost <= 0 || quantity <= 0 {
        return Err(sqlx::Error::Protocol(
            "shop cost and quantity must be positive".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let _: (i64,) = sqlx::query_as(
        "SELECT user_id FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let current_qty = get_item_quantity_tx(&mut tx, scope_key, user_id, item_name).await?;
    let next_qty = current_qty.saturating_add(quantity);
    if let Some(cap) = max_owned
        && next_qty > cap
    {
        tx.commit().await?;
        return Ok(ShopPurchaseResult::InventoryCapReached {
            current_quantity: current_qty,
            max_quantity: cap,
        });
    }

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3 AND coins >= $1
        "#,
    )
    .bind(cost)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let (balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
            .bind(user_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(ShopPurchaseResult::InsufficientFunds {
            current_balance: balance,
        });
    }

    add_to_inventory_tx(&mut tx, scope_key, user_id, item_name, quantity).await?;
    tx.commit().await?;
    Ok(ShopPurchaseResult::Purchased {
        new_balance: balance,
        new_quantity: next_qty,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminLootboxGrantResult {
    pub items: Vec<(&'static str, i64)>,
    pub new_pity: i64,
}

/// Atomically grant `unit_rolls.len()` free lootboxes to `user_id` without charging coins (Admin).
pub async fn admin_grant_lootboxes_with_pity(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    unit_rolls: &[f64],
) -> sqlx::Result<AdminLootboxGrantResult> {
    if unit_rolls.is_empty() {
        return Err(sqlx::Error::Protocol(
            "lootbox roll count must be positive".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (mut pity,): (i64,) = sqlx::query_as(
        "SELECT lootbox_pity FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let mut counts: BTreeMap<&'static str, i64> = BTreeMap::new();
    for &roll in unit_rolls {
        let (item, next_pity) = roll_lootbox_with_pity(pity, roll);
        pity = next_pity;
        *counts.entry(item).or_insert(0) += 1;
    }

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET lootbox_pity = $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        "#,
    )
    .bind(pity)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let items: Vec<(&'static str, i64)> = counts.into_iter().collect();
    for &(item_name, qty) in &items {
        add_to_inventory_tx(&mut tx, scope_key, user_id, item_name, qty).await?;
    }

    tx.commit().await?;
    Ok(AdminLootboxGrantResult {
        items,
        new_pity: pity,
    })
}
