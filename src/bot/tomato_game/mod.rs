mod economy;
mod stats;
mod throw;

use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{CreateAllowedMentions, CreateMessage, Message, MessageType};
use tracing::{info, warn};

use crate::db;
use crate::db::tomato::TomatoStatField;
use crate::state::AppState;

pub use economy::{balance, claim, daily, give, inventory, lootbox, tomato_info};
pub use stats::{coins, dodged, hit, landed, thrown, tomatoleaderboard, tomatostats};
pub use throw::tomato;

pub(super) const LOOTBOX_COST: i64 = 100;
pub(super) const GOLDEN_BONUS_COINS: i64 = 50;
pub(super) const ROTTEN_BONUS_COINS: i64 = 15;
const TOMATO_MSG_COOLDOWN_SECS: u64 = 45;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum TomatoChoice {
    #[name = "Regular Tomato (8s dodge)"]
    Regular,
    #[name = "Rotten Tomato (5s dodge, 10% backfire, +15 coins on hit)"]
    Rotten,
    #[name = "Golden Tomato (8s dodge, +50 coins on hit)"]
    Golden,
}

impl TomatoChoice {
    pub fn as_str(&self) -> &'static str {
        match self {
            TomatoChoice::Regular => "Regular Tomato",
            TomatoChoice::Rotten => "Rotten Tomato",
            TomatoChoice::Golden => "Golden Tomato",
        }
    }

    pub fn dodge_window_secs(&self) -> u64 {
        match self {
            TomatoChoice::Rotten => 5,
            TomatoChoice::Regular | TomatoChoice::Golden => 8,
        }
    }
}

/// Deterministic weighted roll mapper: 70% Regular, 25% Rotten, 5% Golden.
pub fn roll_lootbox_from_unit(roll: f64) -> &'static str {
    if roll < 0.70 {
        "Regular Tomato"
    } else if roll < 0.95 {
        "Rotten Tomato"
    } else {
        "Golden Tomato"
    }
}

pub(super) fn roll_lootbox_item() -> &'static str {
    let mut rng = rand::rng();
    roll_lootbox_from_unit(rng.random::<f64>())
}

pub(super) fn roll_range(min: i64, max: i64) -> i64 {
    let mut rng = rand::rng();
    rng.random_range(min..=max)
}

pub(super) fn roll_chance(probability: f64) -> bool {
    let mut rng = rand::rng();
    rng.random::<f64>() < probability
}

/// Grant occasional coin or free lootbox rewards for active chatting outside `#waiting-room` (5+ words, 45s cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }
    if state.config.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }
    if message.content.split_whitespace().count() < 5 {
        return;
    }

    let user_id = message.author.id.get();
    let now_inst = Instant::now();
    let cooldown_dur = Duration::from_secs(TOMATO_MSG_COOLDOWN_SECS);
    if let Some(last) = state.tomato_msg_cooldowns.get(&user_id)
        && now_inst.duration_since(*last) < cooldown_dur
    {
        return;
    }
    if state.tomato_msg_cooldowns.len() > 1000 {
        state
            .tomato_msg_cooldowns
            .retain(|_, ts| now_inst.duration_since(*ts) < cooldown_dur);
    }
    state.tomato_msg_cooldowns.insert(user_id, now_inst);

    let next_gap = roll_range(15, 30);

    let progress = match db::tomato::record_activity_message(&state.pool, user_id, next_gap).await {
        Ok(p) => p,
        Err(err) => {
            warn!(user_id, error = %err, "Failed to update tomato activity progress");
            return;
        }
    };

    if !progress.reached_milestone {
        return;
    }

    let display_name = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&message.author.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| message.author.display_name().to_string());

    let notification = if roll_chance(0.80) {
        let reward_amount = roll_range(5, 25);
        if let Err(err) =
            db::tomato::increment_stat(&state.pool, user_id, TomatoStatField::Coins, reward_amount)
                .await
        {
            warn!(user_id, error = %err, "Failed to award milestone coins");
            return;
        }
        info!(
            user_id,
            reward_amount, "Granted tomato activity coin milestone"
        );
        format!("🎉 **{display_name}**, your activity earned you **{reward_amount} Tomato Coins**!")
    } else {
        let chosen_item = roll_lootbox_item();
        if let Err(err) = db::tomato::add_to_inventory(&state.pool, user_id, chosen_item, 1).await {
            warn!(user_id, error = %err, "Failed to award milestone lootbox");
            return;
        }
        info!(
            user_id,
            chosen_item, "Granted tomato activity lootbox milestone"
        );
        format!(
            "🎁 **{display_name}**, your activity earned you a free lootbox containing a **{chosen_item}**!"
        )
    };

    match message
        .channel_id
        .send_message(
            &ctx.http,
            CreateMessage::new()
                .content(notification)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(sent) => {
            let http = ctx.http.clone();
            let shutdown = state.shutdown.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                    _ = shutdown.cancelled() => {}
                }
                let _ = sent.delete(&http).await;
            });
        }
        Err(err) => {
            warn!(channel_id = message.channel_id.get(), error = %err, "Could not send activity reward notice");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lootbox_thresholds_match_configured_odds() {
        assert_eq!(roll_lootbox_from_unit(0.0), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.699), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.70), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.949), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.95), "Golden Tomato");
        assert_eq!(roll_lootbox_from_unit(0.999), "Golden Tomato");
    }
}
