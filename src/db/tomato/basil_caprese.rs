use sqlx::SqlitePool;

use super::inventory::{add_to_inventory_tx, get_item_quantity_tx, remove_from_inventory_tx};
use super::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_SENDER_COINS, BASIL_TARGET_COINS,
    CAPRESE_CHEF_COINS, CAPRESE_SALAD_COINS, ITEM_FRESH_BASIL, ensure_stats_row,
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
    let (opted_out, basil_only) = match mode {
        TomatoPlayMode::Full => (0i64, 0i64),
        TomatoPlayMode::BasilOnly => (0i64, 1i64),
        TomatoPlayMode::OptedOut => (1i64, 0i64),
    };
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET opted_out = ?,
            basil_only = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(opted_out)
    .bind(basil_only)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(mode)
}

/// Toggle a user's Tomato Game opt-out status and return the new state (`true` = opted out).
/// Resets `basil_only` to 0 so opting back in returns cleanly to Full mode.
pub async fn toggle_opt_out(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (opted_out,): (bool,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET opted_out = CASE WHEN opted_out = 0 THEN 1 ELSE 0 END,
            basil_only = 0,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BasilGarnishResult {
    Garnished {
        sender_remaining: i64,
        target_buff_charges: i64,
        buff_capped: bool,
        target_coins_added: i64,
        sender_coins_added: i64,
    },
    NoBasil,
}

/// Atomically consume 1 `Fresh Basil` from `sender_id`, grant `target_id` coins + a Fresh Basil
/// Buff charge (up to `BASIL_BUFF_MAX_CHARGES`), and award `sender_id` a small thank-you tip.
pub async fn record_basil_garnish(
    pool: &SqlitePool,
    sender_id: u64,
    target_id: u64,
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

    let (prev_charges,): (i64,) =
        sqlx::query_as("SELECT basil_buff_charges FROM tomato_stats WHERE user_id = ?")
            .bind(target_id as i64)
            .fetch_one(&mut *tx)
            .await?;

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
    .bind(BASIL_SENDER_COINS)
    .bind(sender_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            basil_received = basil_received + 1,
            basil_buff_charges = ?,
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
        sender_coins_added: BASIL_SENDER_COINS,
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
