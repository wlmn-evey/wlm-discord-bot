mod basil_caprese;
mod economy;
mod inventory;
mod outcomes;
mod shop;

use serde::Serialize;

use crate::serde_snowflake;

pub use basil_caprese::{
    BasilGarnishResult, CapreseComboResult, CapreseRushChefPayout, TomatoPlayMode,
    clear_expired_user_splatted, clear_user_splatted, get_user_splatted_until, has_expired_splat,
    list_active_splatted_users, list_expired_splatted_users, list_user_splatted_guilds,
    mark_splatted_retry_pending, mark_user_splatted, record_basil_garnish, record_caprese_combo,
    record_caprese_rush_payouts, set_play_mode, toggle_opt_out,
};
pub use economy::{
    ActivityMilestoneProgress, CoinAdjustMode, CoinAdjustment, CoinTransferResult,
    DailyClaimResult, MAX_TOMATO_COINS, MemberTomatoBrief, admin_adjust_coins, admin_reset_daily,
    claim_starter_tomatoes, count_leaderboard_players, count_public_leaderboard_players,
    count_public_leaderboard_players_for_scopes, get_all_member_tomato_briefs, get_economy_summary,
    get_leaderboard, get_leaderboard_page, get_or_create_stats, get_public_leaderboard_page,
    get_public_leaderboard_page_for_scopes, get_public_user_rank, get_public_user_rank_for_scopes,
    get_stats, get_user_rank, increment_stat, is_game_participation_restricted_any_scope,
    process_daily_claim, process_daily_claim_with_bonus, record_activity_message, transfer_coins,
};
pub use inventory::{
    InventoryAdjustMode, InventoryAdjustment, ItemTransferResult, MAX_ADMIN_ITEM_QUANTITY,
    add_to_inventory, admin_adjust_inventory_item, get_inventory, get_item_quantity,
    remove_from_inventory, transfer_item,
};
pub use outcomes::{
    DodgeOutcome, DuelEscrowResult, DuelEscrowRow, DuelSettlement, MAX_HIT_STREAK_BONUS_COINS,
    PerfectCatchOutcome, ThrowHitOutcome, escrow_duel_wager, escrow_duel_wager_persisted,
    record_backfire, record_boomerang, record_confetti_dud, record_duel_result,
    record_mystery_pinata, record_perfect_catch, record_throw_dodge, record_throw_hit,
    record_umbrella_block, refund_duel_escrow, refund_duel_wager, refund_stale_duel_escrows,
    settle_duel_escrow, settle_escrowed_duel,
};
pub use shop::{
    AdminLootboxGrantResult, LootboxPurchaseResult, LootboxRollResult, ShopPurchaseResult,
    admin_grant_lootboxes_with_pity, purchase_lootbox, purchase_lootboxes_bulk,
    purchase_lootboxes_with_pity, purchase_shop_item,
};

pub const DAILY_COOLDOWN_HOURS: i64 = 22;
pub const DAILY_STREAK_GRACE_HOURS: i64 = 48;
pub const GOLDEN_PITY_THRESHOLD: i64 = 15;
pub const STARTER_COINS: i64 = 50;
pub const ITEM_TOMATO_UMBRELLA: &str = "Tomato Umbrella";
pub const ITEM_FRESH_BASIL: &str = "Fresh Basil";
pub const ALL_TOMATO_ITEMS: [&str; 7] = [
    "Regular Tomato",
    "Rotten Tomato",
    "Spicy Tomato",
    "Mystery Tomato",
    "Golden Tomato",
    ITEM_FRESH_BASIL,
    ITEM_TOMATO_UMBRELLA,
];

/// Normalize a user/API item name into one of the 7 canonical Tomato Game inventory items.
pub fn normalize_tomato_item_name(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "regular" | "regular tomato" => Some("Regular Tomato"),
        "rotten" | "rotten tomato" => Some("Rotten Tomato"),
        "spicy" | "spicy tomato" => Some("Spicy Tomato"),
        "mystery" | "mystery tomato" => Some("Mystery Tomato"),
        "golden" | "golden tomato" => Some("Golden Tomato"),
        "basil" | "fresh basil" => Some(ITEM_FRESH_BASIL),
        "umbrella" | "tomato umbrella" => Some(ITEM_TOMATO_UMBRELLA),
        _ => None,
    }
}
pub const BASIL_BUFF_BONUS_COINS: i64 = 10;
pub const BASIL_BUFF_MAX_CHARGES: i64 = 3;
pub const BASIL_TARGET_COINS: i64 = 10;
pub const BASIL_SENDER_COINS: i64 = 5;
pub const BASIL_WIPE_BONUS_COINS: i64 = 5;
pub const SPLATTED_DURATION_SECS: i64 = 1_800;
pub const CAPRESE_CHEF_COINS: i64 = 25;
pub const CAPRESE_SALAD_COINS: i64 = 20;

/// Deterministic lootbox roller with 15-box Golden pity guarantee:
/// 55% Regular, 22% Rotten, 11% Spicy, 7% Mystery, 5% Golden (guaranteed on box 15).
pub fn roll_lootbox_with_pity(current_pity: i64, unit_roll: f64) -> (&'static str, i64) {
    if current_pity >= GOLDEN_PITY_THRESHOLD - 1 {
        return ("Golden Tomato", 0);
    }
    if unit_roll < 0.55 {
        ("Regular Tomato", current_pity + 1)
    } else if unit_roll < 0.77 {
        ("Rotten Tomato", current_pity + 1)
    } else if unit_roll < 0.88 {
        ("Spicy Tomato", current_pity + 1)
    } else if unit_roll < 0.95 {
        ("Mystery Tomato", current_pity + 1)
    } else {
        ("Golden Tomato", 0)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TomatoStats {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub tomatoes_thrown: i64,
    pub tomatoes_landed: i64,
    pub tomatoes_dodged: i64,
    pub times_hit: i64,
    pub claimed_starter: bool,
    pub coins: i64,
    pub last_daily_claim: Option<String>,
    pub message_count: i64,
    pub next_milestone: Option<i64>,
    pub daily_streak: i64,
    pub best_daily_streak: i64,
    pub lootbox_pity: i64,
    pub current_hit_streak: i64,
    pub best_hit_streak: i64,
    pub current_dodge_streak: i64,
    pub best_dodge_streak: i64,
    pub perfect_catches: i64,
    pub fastest_dodge_ms: Option<i64>,
    pub duels_won: i64,
    pub duels_lost: i64,
    pub opted_out: bool,
    pub basil_only: bool,
    pub basil_given: i64,
    pub basil_received: i64,
    pub basil_buff_charges: i64,
    pub caprese_plated: i64,
    pub splatted_until: Option<String>,
}

impl TomatoStats {
    pub fn play_mode(&self) -> TomatoPlayMode {
        TomatoPlayMode::from_flags(self.opted_out, self.basil_only)
    }

    pub fn active_splatted_until_unix(&self, now: chrono::DateTime<chrono::Utc>) -> Option<i64> {
        let raw = self.splatted_until.as_deref()?;
        let until = chrono::DateTime::parse_from_rfc3339(raw)
            .ok()?
            .with_timezone(&chrono::Utc);
        (until > now).then(|| until.timestamp())
    }

    pub fn effective_daily_streak(&self, now: chrono::DateTime<chrono::Utc>) -> i64 {
        if self.daily_streak <= 0 {
            return 0;
        }
        let Some(last_str) = self.last_daily_claim.as_deref() else {
            return 0;
        };
        let Ok(last_dt) = chrono::DateTime::parse_from_rfc3339(last_str) else {
            return 0;
        };
        let elapsed = now.signed_duration_since(last_dt.with_timezone(&chrono::Utc));
        if elapsed <= chrono::Duration::hours(DAILY_STREAK_GRACE_HOURS) {
            self.daily_streak
        } else {
            0
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TomatoInventoryItem {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub item_name: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TomatoEconomySummary {
    pub total_players: i64,
    pub total_coins: i64,
    pub total_thrown: i64,
    pub total_landed: i64,
    pub total_dodged: i64,
    pub opted_out_count: i64,
    pub total_perfect_catches: i64,
    pub total_duels: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomatoStatField {
    TomatoesThrown,
    TomatoesLanded,
    TomatoesDodged,
    TimesHit,
    Coins,
    PerfectCatches,
    BestHitStreak,
    DuelsWon,
    FastestReflex,
    BasilGiven,
    CapresePlated,
}

macro_rules! stats_select_cols {
    () => {
        "user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, \
         claimed_starter, coins, last_daily_claim, message_count, next_milestone, \
         daily_streak, best_daily_streak, lootbox_pity, \
         current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak, \
         perfect_catches, fastest_dodge_ms, duels_won, duels_lost, \
         opted_out, basil_only, basil_given, basil_received, basil_buff_charges, \
         caprese_plated, splatted_until"
    };
}

macro_rules! leaderboard_query {
    ($col:literal) => {
        concat!(
            "SELECT ",
            stats_select_cols!(),
            " FROM tomato_stats WHERE scope_key = $1 AND ",
            $col,
            " > 0 ORDER BY ",
            $col,
            " DESC, user_id ASC LIMIT $2 OFFSET $3"
        )
    };
}

macro_rules! public_leaderboard_query {
    ($col:literal) => {
        concat!(
            "SELECT ",
            stats_select_cols!(),
            " FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND ts.",
            $col,
            " > 0 AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL) ORDER BY ts.",
            $col,
            " DESC, ts.user_id ASC LIMIT $3 OFFSET $4"
        )
    };
}

macro_rules! public_count_query {
    ($col:literal) => {
        concat!(
            "SELECT COUNT(*)::bigint FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND ts.",
            $col,
            " > 0 AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL)"
        )
    };
}

macro_rules! public_rank_query {
    ($col:literal) => {
        concat!(
            "SELECT COUNT(*)::bigint + 1 FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND (ts.",
            $col,
            " > $3 OR (ts.",
            $col,
            " = $3 AND ts.user_id < $4)) AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL)"
        )
    };
}

pub(super) const SELECT_STATS_BY_USER_SQL: &str = concat!(
    "SELECT ",
    stats_select_cols!(),
    " FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
);

impl TomatoStatField {
    pub(super) fn increment_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "UPDATE tomato_stats SET tomatoes_thrown = tomatoes_thrown + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::TomatoesLanded => {
                "UPDATE tomato_stats SET tomatoes_landed = tomatoes_landed + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::TomatoesDodged => {
                "UPDATE tomato_stats SET tomatoes_dodged = tomatoes_dodged + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::TimesHit => {
                "UPDATE tomato_stats SET times_hit = times_hit + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::Coins => {
                "UPDATE tomato_stats SET coins = coins + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::PerfectCatches => {
                "UPDATE tomato_stats SET perfect_catches = perfect_catches + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::BestHitStreak => {
                "UPDATE tomato_stats SET best_hit_streak = GREATEST(best_hit_streak, $1), updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::DuelsWon => {
                "UPDATE tomato_stats SET duels_won = duels_won + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::FastestReflex => {
                "UPDATE tomato_stats SET fastest_dodge_ms = LEAST(COALESCE(fastest_dodge_ms, 9223372036854775807), $1), updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::BasilGiven => {
                "UPDATE tomato_stats SET basil_given = basil_given + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
            TomatoStatField::CapresePlated => {
                "UPDATE tomato_stats SET caprese_plated = caprese_plated + $1, updated_at = utc_now_iso() WHERE scope_key = $2 AND user_id = $3"
            }
        }
    }

    pub(super) fn leaderboard_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => leaderboard_query!("tomatoes_thrown"),
            TomatoStatField::TomatoesLanded => leaderboard_query!("tomatoes_landed"),
            TomatoStatField::TomatoesDodged => leaderboard_query!("tomatoes_dodged"),
            TomatoStatField::TimesHit => leaderboard_query!("times_hit"),
            TomatoStatField::Coins => leaderboard_query!("coins"),
            TomatoStatField::PerfectCatches => leaderboard_query!("perfect_catches"),
            TomatoStatField::BestHitStreak => leaderboard_query!("best_hit_streak"),
            TomatoStatField::DuelsWon => leaderboard_query!("duels_won"),
            TomatoStatField::FastestReflex => concat!(
                "SELECT ",
                stats_select_cols!(),
                " FROM tomato_stats WHERE scope_key = $1 AND fastest_dodge_ms IS NOT NULL AND fastest_dodge_ms > 0 ORDER BY fastest_dodge_ms ASC, user_id ASC LIMIT $2 OFFSET $3"
            ),
            TomatoStatField::BasilGiven => leaderboard_query!("basil_given"),
            TomatoStatField::CapresePlated => leaderboard_query!("caprese_plated"),
        }
    }

    pub(super) fn count_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND tomatoes_thrown > 0"
            }
            TomatoStatField::TomatoesLanded => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND tomatoes_landed > 0"
            }
            TomatoStatField::TomatoesDodged => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND tomatoes_dodged > 0"
            }
            TomatoStatField::TimesHit => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND times_hit > 0"
            }
            TomatoStatField::Coins => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND coins > 0"
            }
            TomatoStatField::PerfectCatches => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND perfect_catches > 0"
            }
            TomatoStatField::BestHitStreak => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND best_hit_streak > 0"
            }
            TomatoStatField::DuelsWon => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND duels_won > 0"
            }
            TomatoStatField::FastestReflex => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND fastest_dodge_ms IS NOT NULL AND fastest_dodge_ms > 0"
            }
            TomatoStatField::BasilGiven => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND basil_given > 0"
            }
            TomatoStatField::CapresePlated => {
                "SELECT COUNT(*) FROM tomato_stats WHERE scope_key = $1 AND caprese_plated > 0"
            }
        }
    }

    pub(super) fn select_value_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "SELECT tomatoes_thrown FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::TomatoesLanded => {
                "SELECT tomatoes_landed FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::TomatoesDodged => {
                "SELECT tomatoes_dodged FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::TimesHit => {
                "SELECT times_hit FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::Coins => {
                "SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::PerfectCatches => {
                "SELECT perfect_catches FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::BestHitStreak => {
                "SELECT best_hit_streak FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::DuelsWon => {
                "SELECT duels_won FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::FastestReflex => {
                "SELECT fastest_dodge_ms FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::BasilGiven => {
                "SELECT basil_given FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
            TomatoStatField::CapresePlated => {
                "SELECT caprese_plated FROM tomato_stats WHERE scope_key = $1 AND user_id = $2"
            }
        }
    }

    pub(super) fn rank_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (tomatoes_thrown > $2 OR (tomatoes_thrown = $2 AND user_id < $3))"
            }
            TomatoStatField::TomatoesLanded => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (tomatoes_landed > $2 OR (tomatoes_landed = $2 AND user_id < $3))"
            }
            TomatoStatField::TomatoesDodged => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (tomatoes_dodged > $2 OR (tomatoes_dodged = $2 AND user_id < $3))"
            }
            TomatoStatField::TimesHit => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (times_hit > $2 OR (times_hit = $2 AND user_id < $3))"
            }
            TomatoStatField::Coins => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (coins > $2 OR (coins = $2 AND user_id < $3))"
            }
            TomatoStatField::PerfectCatches => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (perfect_catches > $2 OR (perfect_catches = $2 AND user_id < $3))"
            }
            TomatoStatField::BestHitStreak => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (best_hit_streak > $2 OR (best_hit_streak = $2 AND user_id < $3))"
            }
            TomatoStatField::DuelsWon => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (duels_won > $2 OR (duels_won = $2 AND user_id < $3))"
            }
            TomatoStatField::FastestReflex => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND fastest_dodge_ms IS NOT NULL AND fastest_dodge_ms > 0 AND (fastest_dodge_ms < $2 OR (fastest_dodge_ms = $2 AND user_id < $3))"
            }
            TomatoStatField::BasilGiven => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (basil_given > $2 OR (basil_given = $2 AND user_id < $3))"
            }
            TomatoStatField::CapresePlated => {
                "SELECT COUNT(*) + 1 FROM tomato_stats WHERE scope_key = $1 AND (caprese_plated > $2 OR (caprese_plated = $2 AND user_id < $3))"
            }
        }
    }

    pub(super) fn public_leaderboard_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => public_leaderboard_query!("tomatoes_thrown"),
            TomatoStatField::TomatoesLanded => public_leaderboard_query!("tomatoes_landed"),
            TomatoStatField::TomatoesDodged => public_leaderboard_query!("tomatoes_dodged"),
            TomatoStatField::TimesHit => public_leaderboard_query!("times_hit"),
            TomatoStatField::Coins => public_leaderboard_query!("coins"),
            TomatoStatField::PerfectCatches => public_leaderboard_query!("perfect_catches"),
            TomatoStatField::BestHitStreak => public_leaderboard_query!("best_hit_streak"),
            TomatoStatField::DuelsWon => public_leaderboard_query!("duels_won"),
            TomatoStatField::FastestReflex => concat!(
                "SELECT ",
                stats_select_cols!(),
                " FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND ts.fastest_dodge_ms IS NOT NULL AND ts.fastest_dodge_ms > 0 AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL) ORDER BY ts.fastest_dodge_ms ASC, ts.user_id ASC LIMIT $3 OFFSET $4"
            ),
            TomatoStatField::BasilGiven => public_leaderboard_query!("basil_given"),
            TomatoStatField::CapresePlated => public_leaderboard_query!("caprese_plated"),
        }
    }

    pub(super) fn public_count_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => public_count_query!("tomatoes_thrown"),
            TomatoStatField::TomatoesLanded => public_count_query!("tomatoes_landed"),
            TomatoStatField::TomatoesDodged => public_count_query!("tomatoes_dodged"),
            TomatoStatField::TimesHit => public_count_query!("times_hit"),
            TomatoStatField::Coins => public_count_query!("coins"),
            TomatoStatField::PerfectCatches => public_count_query!("perfect_catches"),
            TomatoStatField::BestHitStreak => public_count_query!("best_hit_streak"),
            TomatoStatField::DuelsWon => public_count_query!("duels_won"),
            TomatoStatField::FastestReflex => {
                "SELECT COUNT(*)::bigint FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND ts.fastest_dodge_ms IS NOT NULL AND ts.fastest_dodge_ms > 0 AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL)"
            }
            TomatoStatField::BasilGiven => public_count_query!("basil_given"),
            TomatoStatField::CapresePlated => public_count_query!("caprese_plated"),
        }
    }

    pub(super) fn public_rank_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => public_rank_query!("tomatoes_thrown"),
            TomatoStatField::TomatoesLanded => public_rank_query!("tomatoes_landed"),
            TomatoStatField::TomatoesDodged => public_rank_query!("tomatoes_dodged"),
            TomatoStatField::TimesHit => public_rank_query!("times_hit"),
            TomatoStatField::Coins => public_rank_query!("coins"),
            TomatoStatField::PerfectCatches => public_rank_query!("perfect_catches"),
            TomatoStatField::BestHitStreak => public_rank_query!("best_hit_streak"),
            TomatoStatField::DuelsWon => public_rank_query!("duels_won"),
            TomatoStatField::FastestReflex => {
                "SELECT COUNT(*)::bigint + 1 FROM tomato_stats ts WHERE ts.scope_key = $1 AND ts.opted_out = FALSE AND ts.fastest_dodge_ms IS NOT NULL AND ts.fastest_dodge_ms > 0 AND (ts.fastest_dodge_ms < $3 OR (ts.fastest_dodge_ms = $3 AND ts.user_id < $4)) AND NOT EXISTS (SELECT 1 FROM processing_restrictions pr WHERE pr.scope_key = ANY($2) AND pr.user_id = ts.user_id AND pr.restriction_type = 'game_participation' AND pr.lifted_at IS NULL)"
            }
            TomatoStatField::BasilGiven => public_rank_query!("basil_given"),
            TomatoStatField::CapresePlated => public_rank_query!("caprese_plated"),
        }
    }

    pub fn value_of(&self, stats: &TomatoStats) -> i64 {
        match self {
            TomatoStatField::TomatoesThrown => stats.tomatoes_thrown,
            TomatoStatField::TomatoesLanded => stats.tomatoes_landed,
            TomatoStatField::TomatoesDodged => stats.tomatoes_dodged,
            TomatoStatField::TimesHit => stats.times_hit,
            TomatoStatField::Coins => stats.coins,
            TomatoStatField::PerfectCatches => stats.perfect_catches,
            TomatoStatField::BestHitStreak => stats.best_hit_streak,
            TomatoStatField::DuelsWon => stats.duels_won,
            TomatoStatField::FastestReflex => stats.fastest_dodge_ms.unwrap_or(0),
            TomatoStatField::BasilGiven => stats.basil_given,
            TomatoStatField::CapresePlated => stats.caprese_plated,
        }
    }
}

pub(super) async fn ensure_stats_row(
    executor: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO tomato_stats (scope_key, user_id) VALUES ($1, $2) ON CONFLICT (scope_key, user_id) DO NOTHING",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(executor)
    .await?;
    Ok(())
}

/// Ensure every user in `user_ids` has a `tomato_stats` row in `scope_key` and lock all of them
/// in ascending `user_id` order (`FOR UPDATE`) to prevent `40P01` deadlocks across
/// concurrent multi-user transactions.
pub(super) async fn ensure_and_lock_stats_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_ids: &[u64],
) -> sqlx::Result<()> {
    let mut sorted: Vec<u64> = user_ids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return Ok(());
    }
    for &uid in &sorted {
        ensure_stats_row(&mut **tx, scope_key, uid).await?;
    }
    let ids_i64: Vec<i64> = sorted.into_iter().map(|u| u as i64).collect();
    let _: Vec<(i64,)> = sqlx::query_as(
        "SELECT user_id FROM tomato_stats WHERE scope_key = $1 AND user_id = ANY($2) ORDER BY user_id ASC FOR UPDATE",
    )
    .bind(scope_key)
    .bind(&ids_i64)
    .fetch_all(&mut **tx)
    .await?;
    Ok(())
}
