mod economy;
mod inventory;

use serde::Serialize;

use crate::serde_snowflake;

pub use economy::{
    ActivityMilestoneProgress, CoinTransferResult, DailyClaimResult, LootboxPurchaseResult,
    claim_starter_tomatoes, count_leaderboard_players, get_economy_summary, get_leaderboard,
    get_leaderboard_page, get_or_create_stats, get_stats, increment_stat, process_daily_claim,
    purchase_lootbox, purchase_lootboxes_bulk, record_activity_message, transfer_coins,
};
pub use inventory::{add_to_inventory, get_inventory, remove_from_inventory};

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
}

#[derive(Debug, Clone, Copy)]
pub enum TomatoStatField {
    TomatoesThrown,
    TomatoesLanded,
    TomatoesDodged,
    TimesHit,
    Coins,
}

impl TomatoStatField {
    pub(super) fn increment_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "UPDATE tomato_stats SET tomatoes_thrown = tomatoes_thrown + ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE user_id = ?"
            }
            TomatoStatField::TomatoesLanded => {
                "UPDATE tomato_stats SET tomatoes_landed = tomatoes_landed + ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE user_id = ?"
            }
            TomatoStatField::TomatoesDodged => {
                "UPDATE tomato_stats SET tomatoes_dodged = tomatoes_dodged + ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE user_id = ?"
            }
            TomatoStatField::TimesHit => {
                "UPDATE tomato_stats SET times_hit = times_hit + ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE user_id = ?"
            }
            TomatoStatField::Coins => {
                "UPDATE tomato_stats SET coins = coins + ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE user_id = ?"
            }
        }
    }

    pub(super) fn leaderboard_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "SELECT user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, CAST(claimed_starter AS BOOLEAN) AS claimed_starter, coins, last_daily_claim, message_count, next_milestone FROM tomato_stats WHERE tomatoes_thrown > 0 ORDER BY tomatoes_thrown DESC, user_id ASC LIMIT ? OFFSET ?"
            }
            TomatoStatField::TomatoesLanded => {
                "SELECT user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, CAST(claimed_starter AS BOOLEAN) AS claimed_starter, coins, last_daily_claim, message_count, next_milestone FROM tomato_stats WHERE tomatoes_landed > 0 ORDER BY tomatoes_landed DESC, user_id ASC LIMIT ? OFFSET ?"
            }
            TomatoStatField::TomatoesDodged => {
                "SELECT user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, CAST(claimed_starter AS BOOLEAN) AS claimed_starter, coins, last_daily_claim, message_count, next_milestone FROM tomato_stats WHERE tomatoes_dodged > 0 ORDER BY tomatoes_dodged DESC, user_id ASC LIMIT ? OFFSET ?"
            }
            TomatoStatField::TimesHit => {
                "SELECT user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, CAST(claimed_starter AS BOOLEAN) AS claimed_starter, coins, last_daily_claim, message_count, next_milestone FROM tomato_stats WHERE times_hit > 0 ORDER BY times_hit DESC, user_id ASC LIMIT ? OFFSET ?"
            }
            TomatoStatField::Coins => {
                "SELECT user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, CAST(claimed_starter AS BOOLEAN) AS claimed_starter, coins, last_daily_claim, message_count, next_milestone FROM tomato_stats WHERE coins > 0 ORDER BY coins DESC, user_id ASC LIMIT ? OFFSET ?"
            }
        }
    }

    pub(super) fn leaderboard_count_sql(&self) -> &'static str {
        match self {
            TomatoStatField::TomatoesThrown => {
                "SELECT COUNT(*) FROM tomato_stats WHERE tomatoes_thrown > 0"
            }
            TomatoStatField::TomatoesLanded => {
                "SELECT COUNT(*) FROM tomato_stats WHERE tomatoes_landed > 0"
            }
            TomatoStatField::TomatoesDodged => {
                "SELECT COUNT(*) FROM tomato_stats WHERE tomatoes_dodged > 0"
            }
            TomatoStatField::TimesHit => "SELECT COUNT(*) FROM tomato_stats WHERE times_hit > 0",
            TomatoStatField::Coins => "SELECT COUNT(*) FROM tomato_stats WHERE coins > 0",
        }
    }
}

pub(super) async fn ensure_stats_row(
    executor: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
    user_id: u64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT OR IGNORE INTO tomato_stats (user_id) VALUES (?)")
        .bind(user_id as i64)
        .execute(executor)
        .await?;
    Ok(())
}
