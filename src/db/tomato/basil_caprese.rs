use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use super::inventory::{add_to_inventory_tx, get_item_quantity_tx, remove_from_inventory_tx};
use super::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_SENDER_COINS, BASIL_TARGET_COINS,
    BASIL_WIPE_BONUS_COINS, CAPRESE_CHEF_COINS, CAPRESE_SALAD_COINS, ITEM_FRESH_BASIL,
    ensure_stats_row,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomatoPlayMode {
    Full,
    BasilOnly,
    OptedOut,
}

impl TomatoPlayMode {
    pub fn from_flags(opted_out: bool, basil_only: bool) -> Self {
        if opted_out {
            Self::OptedOut
        } else if basil_only {
            Self::BasilOnly
        } else {
            Self::Full
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "🍅 Full Tomato Game",
            Self::BasilOnly => "🌿 Basil Only (Cozy Mode)",
            Self::OptedOut => "🛡️ Opted Out",
        }
    }
}

/// Persist a user's chosen play mode (`Full`, `BasilOnly`, or `OptedOut`).
pub async fn set_play_mode(
    pool: &SqlitePool,
    user_id: u64,
    mode: TomatoPlayMode,
) -> sqlx::Result<TomatoPlayMode> {
    let (opted_out, basil_only, clear_splat) = match mode {
        TomatoPlayMode::Full => (0i64, 0i64, false),
        TomatoPlayMode::BasilOnly => (0i64, 1i64, true),
        TomatoPlayMode::OptedOut => (1i64, 0i64, true),
    };
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET opted_out = ?,
            basil_only = ?,
            splatted_until = CASE WHEN ? != 0 THEN NULL ELSE splatted_until END,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(opted_out)
    .bind(basil_only)
    .bind(if clear_splat { 1i64 } else { 0i64 })
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(mode)
}

/// Toggle a user's Tomato Game opt-out status and return the new state (`true` = opted out).
/// Resets `basil_only` to 0 and clears any active `splatted_until` when opting out.
pub async fn toggle_opt_out(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (opted_out,): (bool,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET opted_out = CASE WHEN opted_out = 0 THEN 1 ELSE 0 END,
            basil_only = 0,
            splatted_until = CASE WHEN opted_out = 0 THEN NULL ELSE splatted_until END,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING CAST(opted_out AS BOOLEAN)
        "#,
    )
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(opted_out)
}

/// Persist a visible `🍅 SPLATTED` expiration timestamp (RFC 3339 UTC, `Z` suffix) ONLY if the
/// member is still in Full Game mode (`opted_out = 0 AND basil_only = 0`).
/// Returns `true` if updated, or `false` if they switched to Basil-Only / Opted Out mid-throw.
pub async fn mark_user_splatted(
    pool: &SqlitePool,
    user_id: u64,
    until_rfc3339: &str,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;
    let res = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET splatted_until = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND opted_out = 0 AND basil_only = 0
        "#,
    )
    .bind(until_rfc3339)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(res.rows_affected() > 0)
}

/// Write an already-expired sentinel timestamp (`1970-01-01T00:00:00Z`) when an interactive role
/// removal hit a transient Discord failure, ensuring the 60s sweeper retries until removed
/// without displaying the user as active in `/splatted` or re-triggering the `+5c` hero bonus.
pub async fn mark_splatted_retry_pending(pool: &SqlitePool, user_id: u64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET splatted_until = '1970-01-01T00:00:00Z',
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND splatted_until IS NULL
        "#,
    )
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Clear a member's persisted `splatted_until` timestamp unconditionally (e.g., on guild leave/ban).
pub async fn clear_user_splatted(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET splatted_until = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND splatted_until IS NOT NULL
        "#,
    )
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Clear `splatted_until` ONLY if it is still expired (`<= now_iso`), so a concurrent fresh
/// re-splat is never erased by the background sweeper.
pub async fn clear_expired_user_splatted(
    pool: &SqlitePool,
    user_id: u64,
    now_iso: &str,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET splatted_until = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND splatted_until IS NOT NULL AND splatted_until <= ?
        "#,
    )
    .bind(user_id as i64)
    .bind(now_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Check whether `user_id` currently has an expired `splatted_until` (`<= now_iso`).
pub async fn has_expired_splat(
    pool: &SqlitePool,
    user_id: u64,
    now_iso: &str,
) -> sqlx::Result<bool> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM tomato_stats WHERE user_id = ? AND splatted_until IS NOT NULL AND splatted_until <= ?",
    )
    .bind(user_id as i64)
    .bind(now_iso)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// List members currently holding an active `🍅 SPLATTED` status (`splatted_until > now_iso`).
pub async fn list_active_splatted_users(
    pool: &SqlitePool,
    now_iso: &str,
) -> sqlx::Result<Vec<(u64, String)>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT user_id, splatted_until
        FROM tomato_stats
        WHERE splatted_until IS NOT NULL AND splatted_until > ?
        ORDER BY splatted_until DESC
        LIMIT 50
        "#,
    )
    .bind(now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, ts)| u64::try_from(id).ok().map(|uid| (uid, ts)))
        .collect())
}

/// List members whose temporary `🍅 SPLATTED` status has expired (`splatted_until <= now_iso`).
pub async fn list_expired_splatted_users(
    pool: &SqlitePool,
    now_iso: &str,
) -> sqlx::Result<Vec<u64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT user_id
        FROM tomato_stats
        WHERE splatted_until IS NOT NULL AND splatted_until <= ?
        LIMIT 100
        "#,
    )
    .bind(now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id,)| u64::try_from(id).ok())
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BasilGarnishResult {
    Garnished {
        sender_remaining: i64,
        target_buff_charges: i64,
        buff_capped: bool,
        target_coins_added: i64,
        sender_coins_added: i64,
        wiped_splat: bool,
        /// True whenever any `splatted_until` row was cleared (even if recently expired and not
        /// yet swept), so callers always remove any lingering `🍅 Splatted` Discord role.
        had_splat_record: bool,
    },
    NoBasil,
}

/// Atomically consume 1 `Fresh Basil` from `sender_id`, grant `target_id` coins + a Fresh Basil
/// Buff charge (up to `BASIL_BUFF_MAX_CHARGES`), wipe any active `🍅 SPLATTED` status on
/// `target_id` (granting `sender_id` an extra `+BASIL_WIPE_BONUS_COINS` cleanup hero bonus),
/// and award `sender_id` a thank-you tip.
pub async fn record_basil_garnish(
    pool: &SqlitePool,
    sender_id: u64,
    target_id: u64,
    now: DateTime<Utc>,
) -> sqlx::Result<BasilGarnishResult> {
    if sender_id == target_id {
        return Ok(BasilGarnishResult::NoBasil);
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, sender_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let removed = remove_from_inventory_tx(&mut tx, sender_id, ITEM_FRESH_BASIL, 1).await?;
    if !removed {
        tx.commit().await?;
        return Ok(BasilGarnishResult::NoBasil);
    }

    let (prev_charges, prev_splat): (i64, Option<String>) = sqlx::query_as(
        "SELECT basil_buff_charges, splatted_until FROM tomato_stats WHERE user_id = ?",
    )
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let had_splat_record = prev_splat.is_some();
    let wiped_splat = prev_splat
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|dt| dt.with_timezone(&Utc) > now);
    let sender_coins_added = if wiped_splat {
        BASIL_SENDER_COINS + BASIL_WIPE_BONUS_COINS
    } else {
        BASIL_SENDER_COINS
    };

    let buff_capped = prev_charges >= BASIL_BUFF_MAX_CHARGES;
    let next_charges = (prev_charges + 1).min(BASIL_BUFF_MAX_CHARGES);

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            basil_given = basil_given + 1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(sender_coins_added)
    .bind(sender_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            basil_received = basil_received + 1,
            basil_buff_charges = ?,
            splatted_until = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(BASIL_TARGET_COINS)
    .bind(next_charges)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    let sender_remaining = get_item_quantity_tx(&mut tx, sender_id, ITEM_FRESH_BASIL).await?;
    tx.commit().await?;
    Ok(BasilGarnishResult::Garnished {
        sender_remaining,
        target_buff_charges: next_charges,
        buff_capped,
        target_coins_added: BASIL_TARGET_COINS,
        sender_coins_added,
        wiped_splat,
        had_splat_record,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapreseComboResult {
    pub chef_ids: Vec<u64>,
    pub chef_coins_each: i64,
    pub salad_coins: i64,
}

/// Atomically reward all contributing chefs and the "salad" target when a splatted member is
/// turned into a 5-Star Caprese Salad (`Tomato -> Mozzarella -> Basil`).
pub async fn record_caprese_combo(
    pool: &SqlitePool,
    chef_ids: &[u64],
    target_id: u64,
) -> sqlx::Result<CapreseComboResult> {
    let mut unique_chefs: Vec<u64> = Vec::new();
    for &uid in chef_ids {
        if uid != target_id && !unique_chefs.contains(&uid) {
            unique_chefs.push(uid);
        }
    }

    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, target_id).await?;
    for &cid in &unique_chefs {
        ensure_stats_row(&mut *tx, cid).await?;
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = coins + ?,
                caprese_plated = caprese_plated + 1,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE user_id = ?
            "#,
        )
        .bind(CAPRESE_CHEF_COINS)
        .bind(cid as i64)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            splatted_until = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(CAPRESE_SALAD_COINS)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(CapreseComboResult {
        chef_ids: unique_chefs,
        chef_coins_each: CAPRESE_CHEF_COINS,
        salad_coins: CAPRESE_SALAD_COINS,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapreseRushChefPayout {
    pub user_id: u64,
    pub base_coins: i64,
    pub teamwork_coins: i64,
    pub basil_bonus_coins: i64,
    pub total_coins: i64,
    pub plates_credited: i64,
    pub got_mvp_basil: bool,
}

/// Atomically settle a completed `/caprese` Kitchen Rush across all participating chefs.
/// Deduplicates participants, ignores 0-plate entries, scales coins by plates helped (`8c/plate`,
/// capped at `60c`), adds `+10c` teamwork bonus for 2+ chefs, consumes 1 Fresh Basil Buff charge
/// (`+10c`) per chef if active, and grants the MVP chef 1× `Fresh Basil` when 3+ plates were
/// served by a team of 2+ chefs.
pub async fn record_caprese_rush_payouts(
    pool: &SqlitePool,
    participants: &[(u64, i64)],
    total_plates: i64,
    mvp_user_id: Option<u64>,
) -> sqlx::Result<Vec<CapreseRushChefPayout>> {
    if total_plates <= 0 || participants.is_empty() {
        return Ok(Vec::new());
    }

    let mut unique: Vec<(u64, i64)> = Vec::with_capacity(participants.len());
    for &(uid, raw_plates) in participants {
        if raw_plates <= 0 {
            continue;
        }
        if let Some(existing) = unique.iter_mut().find(|(id, _)| *id == uid) {
            existing.1 = existing.1.max(raw_plates);
        } else {
            unique.push((uid, raw_plates));
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }

    let teamwork_coins = if unique.len() >= 2 { 10 } else { 0 };
    let award_mvp_basil = total_plates >= 3 && unique.len() >= 2;

    let mut tx = pool.begin().await?;
    let mut payouts = Vec::with_capacity(unique.len());

    for (uid, raw_plates) in unique {
        ensure_stats_row(&mut *tx, uid).await?;
        let (buff_charges,): (i64,) =
            sqlx::query_as("SELECT basil_buff_charges FROM tomato_stats WHERE user_id = ?")
                .bind(uid as i64)
                .fetch_one(&mut *tx)
                .await?;

        let (basil_bonus_coins, next_charges) = if buff_charges > 0 {
            (BASIL_BUFF_BONUS_COINS, buff_charges - 1)
        } else {
            (0, 0)
        };
        let plates_credited = raw_plates.clamp(1, total_plates);
        let base_coins = (plates_credited * 8).clamp(8, 60);
        let total_coins = base_coins
            .saturating_add(teamwork_coins)
            .saturating_add(basil_bonus_coins);

        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = coins + ?,
                caprese_plated = caprese_plated + ?,
                basil_buff_charges = ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE user_id = ?
            "#,
        )
        .bind(total_coins)
        .bind(plates_credited)
        .bind(next_charges)
        .bind(uid as i64)
        .execute(&mut *tx)
        .await?;

        let got_mvp_basil = award_mvp_basil && mvp_user_id == Some(uid);
        if got_mvp_basil {
            add_to_inventory_tx(&mut tx, uid, ITEM_FRESH_BASIL, 1).await?;
        }

        payouts.push(CapreseRushChefPayout {
            user_id: uid,
            base_coins,
            teamwork_coins,
            basil_bonus_coins,
            total_coins,
            plates_credited,
            got_mvp_basil,
        });
    }

    tx.commit().await?;
    Ok(payouts)
}
