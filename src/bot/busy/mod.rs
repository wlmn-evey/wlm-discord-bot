mod share;

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GenericChannelId, GuildId, Message, MessageType};
use tokio_util::sync::CancellationToken;

use crate::bot::ui::unicode_emoji;
use crate::db::settings::GuildSettingsRow;
use crate::state::AppState;

pub use share::{
    handle_paginated_share_click, make_share_button, make_shared_done_button, post_shared_card,
    send_ephemeral_with_share,
};

/// Rolling window used to measure how active a Discord channel currently is.
pub const ACTIVITY_WINDOW: Duration = Duration::from_secs(60);
const MAX_EVENTS_PER_CHANNEL: usize = 64;
pub const BUSY_PASSIVE_NOTICE_COOLDOWN: Duration = Duration::from_secs(30);
pub const VERY_BUSY_TOMATO_CHANNEL_COOLDOWN: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyMode {
    Off,
    Gentle,
    Balanced,
    Strict,
}

impl BusyMode {
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim() {
            "off" => Self::Off,
            "gentle" => Self::Gentle,
            "strict" => Self::Strict,
            _ => Self::Balanced,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelBusyLevel {
    Quiet,
    Busy,
    VeryBusy,
}

/// Deterministic busy classifier based on recent human message volume and unique speaker count
/// over the trailing 60-second window.
pub fn classify_busy_level(
    mode: BusyMode,
    recent_msgs: usize,
    unique_speakers: usize,
) -> ChannelBusyLevel {
    match mode {
        BusyMode::Off => ChannelBusyLevel::Quiet,
        BusyMode::Gentle => {
            if (recent_msgs >= 20 && unique_speakers >= 4) || recent_msgs >= 30 {
                ChannelBusyLevel::VeryBusy
            } else if (recent_msgs >= 10 && unique_speakers >= 3) || recent_msgs >= 16 {
                ChannelBusyLevel::Busy
            } else {
                ChannelBusyLevel::Quiet
            }
        }
        BusyMode::Balanced => {
            if (recent_msgs >= 14 && unique_speakers >= 3) || recent_msgs >= 22 {
                ChannelBusyLevel::VeryBusy
            } else if (recent_msgs >= 6 && unique_speakers >= 2) || recent_msgs >= 10 {
                ChannelBusyLevel::Busy
            } else {
                ChannelBusyLevel::Quiet
            }
        }
        BusyMode::Strict => {
            if (recent_msgs >= 9 && unique_speakers >= 2) || recent_msgs >= 14 {
                ChannelBusyLevel::VeryBusy
            } else if (recent_msgs >= 4 && unique_speakers >= 2) || recent_msgs >= 7 {
                ChannelBusyLevel::Busy
            } else {
                ChannelBusyLevel::Quiet
            }
        }
    }
}

/// Record a human message in the rolling per-channel activity window for busy-awareness.
pub fn record_human_message(state: &AppState, message: &Message) {
    if message.author.bot() {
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
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let waiting_room_ch = if let Some(entry) = state.guild_config_cache.get(&gid) {
        entry.1.approval_waiting_room_channel_id
    } else if state.config.guild_id == Some(gid) {
        state.config.approval_waiting_room_channel_id
    } else {
        None
    };
    if waiting_room_ch == Some(message.channel_id.get()) {
        return;
    }
    record_activity_sample(
        state,
        message.channel_id.get(),
        message.author.id.get(),
        Instant::now(),
    );
}

/// Low-level activity recorder (exposed directly for deterministic testing).
pub fn record_activity_sample(state: &AppState, channel_id: u64, author_id: u64, now: Instant) {
    if state.channel_activity.len() > 500 {
        state.channel_activity.retain(|_, q| {
            q.back()
                .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) < ACTIVITY_WINDOW)
        });
    }
    let mut entry = state
        .channel_activity
        .entry(channel_id)
        .or_insert_with(|| VecDeque::with_capacity(16));
    while let Some((ts, _)) = entry.front() {
        if now.saturating_duration_since(*ts) >= ACTIVITY_WINDOW {
            entry.pop_front();
        } else {
            break;
        }
    }
    if entry.len() >= MAX_EVENTS_PER_CHANNEL {
        entry.pop_front();
    }
    entry.push_back((now, author_id));
}

/// Return `(recent_message_count, unique_speaker_count)` for `channel_id` over the last 60s.
pub fn channel_activity_counts(state: &AppState, channel_id: u64, now: Instant) -> (usize, usize) {
    let Some(entry) = state.channel_activity.get(&channel_id) else {
        return (0, 0);
    };
    let mut msgs = 0usize;
    let mut speakers = HashSet::new();
    for &(ts, uid) in entry.iter() {
        if now.saturating_duration_since(ts) < ACTIVITY_WINDOW {
            msgs += 1;
            speakers.insert(uid);
        }
    }
    (msgs, speakers.len())
}

fn is_channel_busy_exempt_sets(
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    exempt_channels: &HashSet<u64>,
    exempt_categories: &HashSet<u64>,
) -> bool {
    if exempt_channels.is_empty() && exempt_categories.is_empty() {
        return false;
    }

    let raw_id = channel_id.get();
    if exempt_channels.contains(&raw_id) {
        return true;
    }
    cache.guild(guild_id).is_some_and(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&ChannelId::new(raw_id)) {
            return ch
                .parent_id
                .is_some_and(|cat| exempt_categories.contains(&cat.get()));
        }
        if let Some(th) = guild.threads.iter().find(|t| t.id.get() == raw_id) {
            if exempt_channels.contains(&th.parent_id.get()) {
                return true;
            }
            return guild
                .viewable_channels
                .get(&th.parent_id)
                .and_then(|parent| parent.parent_id)
                .is_some_and(|cat| exempt_categories.contains(&cat.get()));
        }
        false
    })
}

/// Check whether a channel (or its parent thread channel / category) is marked "Always Full Mode"
/// (exempt from busy-awareness).
pub fn is_channel_busy_exempt(
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    settings: Option<&GuildSettingsRow>,
) -> bool {
    let Some(settings) = settings else {
        return false;
    };
    let exempt_channels = settings.busy_exempt_channels();
    let exempt_categories = settings.busy_exempt_categories();
    is_channel_busy_exempt_sets(
        cache,
        guild_id,
        channel_id,
        &exempt_channels,
        &exempt_categories,
    )
}

/// Evaluate a channel's current busy level using already-loaded guild settings.
pub fn channel_busy_level_from_settings(
    state: &AppState,
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    settings: Option<&GuildSettingsRow>,
) -> ChannelBusyLevel {
    let mode = settings
        .map(|s| BusyMode::from_str_lossy(s.busy_mode_str()))
        .unwrap_or(BusyMode::Balanced);
    if mode == BusyMode::Off {
        return ChannelBusyLevel::Quiet;
    }
    if is_channel_busy_exempt(cache, guild_id, channel_id, settings) {
        return ChannelBusyLevel::Quiet;
    }
    let (msgs, speakers) = channel_activity_counts(state, channel_id.get(), Instant::now());
    classify_busy_level(mode, msgs, speakers)
}

/// Fetch resolved per-guild config and evaluate a channel's current busy level.
pub async fn channel_busy_level(
    state: &AppState,
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
) -> ChannelBusyLevel {
    let gcfg = state.guild_config(guild_id.get()).await;
    let mode = BusyMode::from_str_lossy(&gcfg.busy_mode);
    if mode == BusyMode::Off {
        return ChannelBusyLevel::Quiet;
    }
    if is_channel_busy_exempt_sets(
        cache,
        guild_id,
        channel_id,
        &gcfg.busy_exempt_channel_ids,
        &gcfg.busy_exempt_category_ids,
    ) {
        return ChannelBusyLevel::Quiet;
    }
    let (msgs, speakers) = channel_activity_counts(state, channel_id.get(), Instant::now());
    classify_busy_level(mode, msgs, speakers)
}

/// Atomically claim the passive celebration slot for a busy channel (`true` = allowed to post a
/// compact 1-line toast; `false` = another passive notice posted recently, so use a reaction).
pub fn try_claim_busy_notice_slot(state: &AppState, channel_id: u64) -> bool {
    let now = Instant::now();
    if state.busy_notice_cooldowns.len() > 500 {
        state.busy_notice_cooldowns.retain(|_, until| *until > now);
    }
    let next = now + BUSY_PASSIVE_NOTICE_COOLDOWN;
    match state.busy_notice_cooldowns.entry(channel_id) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            if *occ.get() > now {
                false
            } else {
                *occ.get_mut() = next;
                true
            }
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert(next);
            true
        }
    }
}

/// Read-only check of whether a `VeryBusy` channel is currently in its `/tomato` breather window.
pub fn very_busy_tomato_remaining(state: &AppState, channel_id: u64) -> Option<u64> {
    let now = Instant::now();
    state
        .busy_tomato_channel_cooldowns
        .get(&channel_id)
        .and_then(|until| (*until > now).then(|| until.duration_since(now).as_secs().max(1)))
}

/// Atomically claim the Very-Busy channel slot for starting a new `/tomato` throw.
/// Returns `None` if allowed, or `Some(remaining_secs)` if the channel needs a short breather.
pub fn try_claim_very_busy_tomato_slot(state: &AppState, channel_id: u64) -> Option<u64> {
    let now = Instant::now();
    if state.busy_tomato_channel_cooldowns.len() > 500 {
        state
            .busy_tomato_channel_cooldowns
            .retain(|_, until| *until > now);
    }
    let next = now + VERY_BUSY_TOMATO_CHANNEL_COOLDOWN;
    match state.busy_tomato_channel_cooldowns.entry(channel_id) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            if *occ.get() > now {
                Some(occ.get().duration_since(now).as_secs().max(1))
            } else {
                *occ.get_mut() = next;
                None
            }
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert(next);
            None
        }
    }
}

/// Quietly add a single Unicode emoji reaction to a message (ignores missing Add Reactions perms).
pub async fn react_emoji_silent(http: &serenity::Http, message: &Message, emoji: &str) {
    let _ = message.react(http, unicode_emoji(emoji)).await;
}

/// Delete a transient notification message after `delay_secs` (or immediately on graceful shutdown).
pub fn spawn_auto_delete(
    http: Arc<serenity::Http>,
    shutdown: CancellationToken,
    msg: Message,
    delay_secs: u64,
) {
    tokio::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
            _ = shutdown.cancelled() => {}
        }
        let _ = msg.delete(&http, None).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_thresholds_respect_mode_volume_and_speaker_counts() {
        assert_eq!(
            classify_busy_level(BusyMode::Off, 50, 10),
            ChannelBusyLevel::Quiet
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 6, 1),
            ChannelBusyLevel::Quiet
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 6, 2),
            ChannelBusyLevel::Busy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 10, 1),
            ChannelBusyLevel::Busy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 14, 2),
            ChannelBusyLevel::Busy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 14, 3),
            ChannelBusyLevel::VeryBusy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Balanced, 22, 1),
            ChannelBusyLevel::VeryBusy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Gentle, 9, 3),
            ChannelBusyLevel::Quiet
        );
        assert_eq!(
            classify_busy_level(BusyMode::Gentle, 10, 3),
            ChannelBusyLevel::Busy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Gentle, 20, 4),
            ChannelBusyLevel::VeryBusy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Strict, 4, 2),
            ChannelBusyLevel::Busy
        );
        assert_eq!(
            classify_busy_level(BusyMode::Strict, 9, 2),
            ChannelBusyLevel::VeryBusy
        );
    }
}
