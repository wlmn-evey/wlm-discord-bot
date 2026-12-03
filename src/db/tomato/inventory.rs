use sqlx::PgPool;

use super::TomatoInventoryItem;

pub async fn get_inventory(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> sqlx::Result<Vec<TomatoInventoryItem>> {
    sqlx::query_as(
        r#"
        SELECT user_id, item_name, quantity
        FROM tomato_inventory
        WHERE scope_key = $1 AND user_id = $2 AND quantity > 0
        ORDER BY item_name ASC
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_all(pool)
    .await
}

pub async fn get_item_quantity(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
) -> sqlx::Result<i64> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT quantity FROM tomato_inventory WHERE scope_key = $1 AND user_id = $2 AND item_name = $3",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(item_name)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(q,)| q.max(0)).unwrap_or(0))
}

pub(super) async fn get_item_quantity_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
) -> sqlx::Result<i64> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT quantity FROM tomato_inventory WHERE scope_key = $1 AND user_id = $2 AND item_name = $3",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(item_name)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(q,)| q.max(0)).unwrap_or(0))
}

pub async fn add_to_inventory(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<()> {
    if quantity <= 0 {
        return Err(sqlx::Error::Protocol(
            "inventory quantity to add must be positive".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    add_to_inventory_tx(&mut tx, scope_key, user_id, item_name, quantity).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn add_to_inventory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<()> {
    if quantity <= 0 {
        return Err(sqlx::Error::Protocol(
            "inventory quantity to add must be positive".into(),
        ));
    }
    sqlx::query(
        r#"
        INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT(scope_key, user_id, item_name) DO UPDATE SET
            quantity = tomato_inventory.quantity + EXCLUDED.quantity
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(item_name)
    .bind(quantity)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn remove_from_inventory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<bool> {
    if quantity <= 0 {
        return Ok(false);
    }

    let updated = sqlx::query(
        r#"
        UPDATE tomato_inventory
        SET quantity = quantity - $1
        WHERE scope_key = $2 AND user_id = $3 AND item_name = $4 AND quantity >= $1
        "#,
    )
    .bind(quantity)
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(item_name)
    .execute(&mut **tx)
    .await?;

    if updated.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query(
        "DELETE FROM tomato_inventory WHERE scope_key = $1 AND user_id = $2 AND item_name = $3 AND quantity <= 0",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(item_name)
    .execute(&mut **tx)
    .await?;

    Ok(true)
}

/// Atomically remove `quantity` of `item_name` from a user's inventory.
pub async fn remove_from_inventory(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<bool> {
    if quantity <= 0 {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let removed =
        remove_from_inventory_tx(&mut tx, scope_key, user_id, item_name, quantity).await?;
    tx.commit().await?;
    Ok(removed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemTransferResult {
    Transferred {
        sender_remaining: i64,
        recipient_quantity: i64,
    },
    InsufficientItems {
        sender_owned: i64,
    },
    RecipientCapReached {
        recipient_owned: i64,
        max_owned: i64,
    },
}

/// Atomically transfer `quantity` of `item_name` from `sender_id` to `recipient_id`,
/// optionally enforcing an inventory cap on the recipient.
pub async fn transfer_item(
    pool: &PgPool,
    scope_key: &str,
    sender_id: u64,
    recipient_id: u64,
    item_name: &str,
    quantity: i64,
    recipient_cap: Option<i64>,
) -> sqlx::Result<ItemTransferResult> {
    if quantity <= 0 || sender_id == recipient_id {
        let sender_owned = get_item_quantity(pool, scope_key, sender_id, item_name).await?;
        return Ok(ItemTransferResult::InsufficientItems { sender_owned });
    }
    let mut tx = pool.begin().await?;
    super::ensure_and_lock_stats_rows(&mut tx, scope_key, &[sender_id, recipient_id]).await?;

    let recipient_owned = get_item_quantity_tx(&mut tx, scope_key, recipient_id, item_name).await?;
    if let Some(cap) = recipient_cap
        && recipient_owned.saturating_add(quantity) > cap
    {
        tx.commit().await?;
        return Ok(ItemTransferResult::RecipientCapReached {
            recipient_owned,
            max_owned: cap,
        });
    }

    let removed =
        remove_from_inventory_tx(&mut tx, scope_key, sender_id, item_name, quantity).await?;
    if !removed {
        let sender_owned = get_item_quantity_tx(&mut tx, scope_key, sender_id, item_name).await?;
        tx.commit().await?;
        return Ok(ItemTransferResult::InsufficientItems { sender_owned });
    }

    add_to_inventory_tx(&mut tx, scope_key, recipient_id, item_name, quantity).await?;
    let sender_remaining = get_item_quantity_tx(&mut tx, scope_key, sender_id, item_name).await?;
    let recipient_quantity =
        get_item_quantity_tx(&mut tx, scope_key, recipient_id, item_name).await?;
    tx.commit().await?;
    Ok(ItemTransferResult::Transferred {
        sender_remaining,
        recipient_quantity,
    })
}

pub const MAX_ADMIN_ITEM_QUANTITY: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventoryAdjustMode {
    Add,
    Remove,
    Set,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryAdjustment {
    pub old_quantity: i64,
    pub new_quantity: i64,
}

/// Atomically add, remove, or set an inventory item for a member (Admin).
/// Enforces an optional cap (e.g., Tomato Umbrella max 3) unless `cap` is `None`.
pub async fn admin_adjust_inventory_item(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    item_name: &str,
    mode: InventoryAdjustMode,
    quantity: i64,
    cap: Option<i64>,
) -> sqlx::Result<InventoryAdjustment> {
    let mut tx = pool.begin().await?;
    super::ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let _: (i64,) = sqlx::query_as(
        "SELECT user_id FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let old_quantity = get_item_quantity_tx(&mut tx, scope_key, user_id, item_name).await?;
    let max_limit = cap
        .map(|c| c.clamp(0, MAX_ADMIN_ITEM_QUANTITY))
        .unwrap_or(MAX_ADMIN_ITEM_QUANTITY);

    let new_quantity = match mode {
        InventoryAdjustMode::Add => old_quantity
            .saturating_add(quantity.max(0))
            .clamp(0, max_limit),
        InventoryAdjustMode::Remove => old_quantity.saturating_sub(quantity.max(0)).max(0),
        InventoryAdjustMode::Set => quantity.clamp(0, max_limit),
    };

    if new_quantity <= 0 {
        sqlx::query(
            "DELETE FROM tomato_inventory WHERE scope_key = $1 AND user_id = $2 AND item_name = $3",
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(item_name)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT(scope_key, user_id, item_name) DO UPDATE SET
                quantity = EXCLUDED.quantity
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(item_name)
        .bind(new_quantity)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(InventoryAdjustment {
        old_quantity,
        new_quantity,
    })
}
