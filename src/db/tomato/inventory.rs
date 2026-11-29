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

pub async fn add_to_inventory(
    pool: &SqlitePool,
    user_id: u64,
    item_name: &str,
    quantity: i64,
) -> sqlx::Result<()> {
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
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "DELETE FROM tomato_inventory WHERE user_id = ? AND item_name = ? AND quantity <= 0",
    )
    .bind(user_id as i64)
    .bind(item_name)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}
