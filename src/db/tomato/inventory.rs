use sqlx::SqlitePool;

use super::TomatoInventoryItem;

pub async fn get_inventory(
    pool: &SqlitePool,
    user_id: u64,
) -> sqlx::Result<Vec<TomatoInventoryItem>> {
    sqlx::query_as(
        r#"
        SELECT user_id, item_name, quantity
        FROM tomato_inventory
        WHERE user_id = ? AND quantity > 0
        ORDER BY item_name ASC
        "#,
    )
    .bind(user_id as i64)
    .fetch_all(pool)
    .await
}

pub async fn get_item_quantity(
    pool: &SqlitePool,
    user_id: u64,
    item_name: &str,
) -> sqlx::Result<i64> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT quantity FROM tomato_inventory WHERE user_id = ? AND item_name = ?")
            .bind(user_id as i64)
            .bind(item_name)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(q,)| q.max(0)).unwrap_or(0))
}

pub(super) async fn get_item_quantity_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user_id: u64,
    item_name: &str,
) -> sqlx::Result<i64> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT quantity FROM tomato_inventory WHERE user_id = ? AND item_name = ?")
            .bind(user_id as i64)
            .bind(item_name)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(row.map(|(q,)| q.max(0)).unwrap_or(0))
}

pub async fn add_to_inventory(
    pool: &SqlitePool,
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
    add_to_inventory_tx(&mut tx, user_id, item_name, quantity).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn add_to_inventory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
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
        INSERT INTO tomato_inventory (user_id, item_name, quantity)
        VALUES (?, ?, ?)
        ON CONFLICT(user_id, item_name) DO UPDATE SET
            quantity = tomato_inventory.quantity + excluded.quantity
        "#,
    )
    .bind(user_id as i64)
    .bind(item_name)
    .bind(quantity)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn remove_from_inventory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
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
        SET quantity = quantity - ?
        WHERE user_id = ? AND item_name = ? AND quantity >= ?
        "#,
    )
    .bind(quantity)
    .bind(user_id as i64)
    .bind(item_name)
    .bind(quantity)
    .execute(&mut **tx)
    .await?;

    if updated.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query(
        "DELETE FROM tomato_inventory WHERE user_id = ? AND item_name = ? AND quantity <= 0",
    )
    .bind(user_id as i64)
    .bind(item_name)
    .execute(&mut **tx)
    .await?;

    Ok(true)
}

/// Atomically remove `quantity` of `item_name` from a user's inventory.
/// Returns `false` if the user does not have enough of that item.
pub async fn remove_from_inventory(
    pool: &SqlitePool,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<bool> {
    if quantity <= 0 {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let removed = remove_from_inventory_tx(&mut tx, user_id, item_name, quantity).await?;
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
/// optionally enforcing an inventory cap on the recipient (e.g., max 3 Tomato Umbrellas).
pub async fn transfer_item(
    pool: &SqlitePool,
    sender_id: u64,
    recipient_id: u64,
    item_name: &str,
    quantity: i64,
    recipient_cap: Option<i64>,
) -> sqlx::Result<ItemTransferResult> {
    if quantity <= 0 || sender_id == recipient_id {
        let sender_owned = get_item_quantity(pool, sender_id, item_name).await?;
        return Ok(ItemTransferResult::InsufficientItems { sender_owned });
    }
    let mut tx = pool.begin().await?;
    // Acquire SQLite write lock before reading so concurrent transfers/purchases serialize
    // via busy_timeout instead of failing with SQLITE_BUSY on read->write upgrade.
    super::ensure_stats_row(&mut *tx, sender_id).await?;
    let recipient_owned = get_item_quantity_tx(&mut tx, recipient_id, item_name).await?;
    if let Some(cap) = recipient_cap
        && recipient_owned.saturating_add(quantity) > cap
    {
        tx.commit().await?;
        return Ok(ItemTransferResult::RecipientCapReached {
            recipient_owned,
            max_owned: cap,
        });
    }

    let removed = remove_from_inventory_tx(&mut tx, sender_id, item_name, quantity).await?;
    if !removed {
        let sender_owned = get_item_quantity_tx(&mut tx, sender_id, item_name).await?;
        tx.commit().await?;
        return Ok(ItemTransferResult::InsufficientItems { sender_owned });
    }

    add_to_inventory_tx(&mut tx, recipient_id, item_name, quantity).await?;
    let sender_remaining = get_item_quantity_tx(&mut tx, sender_id, item_name).await?;
    let recipient_quantity = get_item_quantity_tx(&mut tx, recipient_id, item_name).await?;
    tx.commit().await?;
    Ok(ItemTransferResult::Transferred {
        sender_remaining,
        recipient_quantity,
    })
}
