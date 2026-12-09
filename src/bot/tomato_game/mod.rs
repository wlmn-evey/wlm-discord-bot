mod admin;
mod bag;
mod basil;
mod caprese;
mod caprese_combo;
mod cards;
mod duel;
mod duel_round;
mod economy;
pub mod flavor;
mod gifting;
mod lootbox;
mod player_stats;
mod rally;
mod shop;
mod splatted;
mod stats;
mod stats_render;
mod throw;

use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashSet;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{Color, CreateAllowedMentions, CreateMessage, Message, MessageType};
use tracing::{info, warn};

use crate::bot::BotContext;
use crate::bot::busy::{
    ChannelBusyLevel, channel_busy_level, react_emoji_silent, spawn_auto_delete,
    try_claim_busy_notice_slot,
};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::tomato::{ITEM_FRESH_BASIL, TomatoStatField, roll_lootbox_with_pity};
use crate::state::AppState;

pub use admin::tomato_admin;
pub use bag::inventory;
pub use basil::{basil, tomato_optout};
pub use caprese::caprese;
pub use duel::tomato_duel;
pub use economy::{balance, claim, daily};
pub use gifting::give;
pub use lootbox::{lootbox, tomato_info};
pub use player_stats::tomatostats;
pub(crate) use shop::SHOP_UMBRELLA_MAX;
pub use shop::tomato_shop;
pub use splatted::{
    GuildRoleRankInfo, can_auto_create_splatted_role, clear_splatted_across_tomato_network,
    clear_splatted_for_erased_guilds, clear_user_splatted_across_guilds,
    compute_target_splatted_role_position, filter_public_splatted_rows, is_reserved_splatted_role,
    is_splatted_role_name_match, resolve_tomato_network_guild_ids, spawn_old_splatted_role_cleanup,
    spawn_splatted_cleanup_task, splatted, validate_cosmetic_splatted_role,
    validate_cosmetic_splatted_role_attrs,
};
pub(crate) use splatted::{apply_splatted_status, clear_splatted_role_or_queue_retry};
pub use stats::{
    basil_board, caprese_board, catches, coins, dodged, duels, hit, landed, reflex, streaks,
    thrown, tomatoleaderboard,
};
pub(crate) use throw::execute_tomato_throw;
pub use throw::tomato;

/// Refund the caller's Poise `user_cooldown` when a command rejects on early validation.
pub(crate) fn refund_user_cooldown(ctx: BotContext<'_>) {
    let dur = ctx
        .command()
        .cooldown_config
        .read()
        .ok()
        .and_then(|c| c.user)
        .unwrap_or(Duration::from_secs(15));
    if let Some(past) = Instant::now().checked_sub(dur + Duration::from_secs(1))
        && let Ok(mut tracker) = ctx.command().cooldowns.lock()
    {
        tracker.set_last_invocation(poise::CooldownType::User(ctx.author().id), past);
    }
}

/// Check whether `target` has `VIEW_CHANNEL` in the current command channel (or parent channel
/// when invoked inside a thread) using the guild cache. Returns `false` if unknown/cannot view so
/// callers avoid ghost-pinging unreachable members in private channels.
pub(super) fn target_can_view_current_channel(
    ctx: BotContext<'_>,
    guild_id: serenity::GuildId,
    target: &serenity::Member,
) -> bool {
    ctx.cache()
        .guild(guild_id)
        .and_then(|g| {
            let cid = ctx.channel_id().get();
            let ch = g
                .viewable_channels
                .iter()
                .find(|c| c.id.get() == cid)
                .or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id.get() == cid)
                        .and_then(|t| g.viewable_channels.get(&t.parent_id))
                })?;
            Some(
                g.user_permissions_in(ch, target)
                    .contains(serenity::Permissions::VIEW_CHANNEL),
            )
        })
        .unwrap_or(false)
}

/// High-bit tag separating Community Network IDs (`net:<id>`) from Discord guild snowflakes
/// (which are stored as positive `i64` in PostgreSQL, so bit 63 is always `0`) when keying
/// `u64`-based cooldown and lock maps in `AppState` across shared-economy networks (`GAME-07`).
const NETWORK_SCOPE_BUCKET_TAG: u64 = 1u64 << 63;

/// Derive a collision-free `u64` runtime lock/cooldown bucket from a guild's `tomato_scope_key`:
/// - Shared Community Networks (`"net:<id>"`) share `NETWORK_SCOPE_BUCKET_TAG | id` across every
///   participating server so hopping guilds cannot bypass cooldowns or active locks (`GAME-07`).
/// - Standalone guilds (`"guild:<id>"`) use `guild_id`.
pub fn tomato_runtime_scope_bucket(gcfg: &ResolvedGuildConfig) -> u64 {
    tomato_runtime_scope_bucket_from_key(&gcfg.tomato_scope_key, gcfg.guild_id)
}

/// Pure helper parsing `scope_key` (`"net:<id>"` vs `"guild:<id>"`) into a collision-free `u64`
/// runtime lock/cooldown bucket (`GAME-07`).
pub fn tomato_runtime_scope_bucket_from_key(scope_key: &str, fallback_guild_id: u64) -> u64 {
    if let Some(net_id) = scope_key
        .strip_prefix("net:")
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|&id| id > 0)
    {
        return NETWORK_SCOPE_BUCKET_TAG | (net_id & !NETWORK_SCOPE_BUCKET_TAG);
    }
    fallback_guild_id
}

/// Shared channel & waiting-room guard (`GAME-11`, `CHAOS-14`) blocking unapproved members and
/// Tomato Game commands inside `#waiting-room` or private Ask a Mod inquiry threads, refunding the
/// caller's command cooldown cleanly.
pub(super) async fn ensure_game_channel_allowed(
    ctx: BotContext<'_>,
    gid: u64,
    gcfg: &ResolvedGuildConfig,
) -> Result<bool, crate::bot::BotError> {
    let state = ctx.data();
    let guild_id = serenity::GuildId::new(gid);
    let approval_err = match ctx.author_member().await {
        Some(member) => crate::bot::approval::is_member_approved_for_community(
            ctx.cache(),
            guild_id,
            &member,
            &state.config,
            gcfg,
        )
        .err(),
        None if gcfg.approval_enabled => {
            Some("Could not verify your server membership right now. Please try again in a moment.")
        }
        None => None,
    };
    if let Some(msg) = approval_err {
        reject_with_cooldown_refund(ctx, msg).await?;
        return Ok(false);
    }
    let cid = ctx.channel_id().get();
    if gcfg.approval_waiting_room_channel_id == Some(cid) {
        reject_with_cooldown_refund(
            ctx,
            "Tomato Game commands can't be used in the waiting room.",
        )
        .await?;
        return Ok(false);
    }
    if db::ask_mod::get_inquiry_by_thread(&ctx.data().pool, gid, cid)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        reject_with_cooldown_refund(
            ctx,
            "Tomato Game commands can't be used inside a private Ask a Mod thread.",
        )
        .await?;
        return Ok(false);
    }
    Ok(true)
}

/// Reply ephemerally and refund the caller's command cooldown on early validation rejection.
pub(super) async fn reject_with_cooldown_refund(
    ctx: BotContext<'_>,
    msg: impl Into<String>,
) -> Result<(), crate::bot::BotError> {
    refund_user_cooldown(ctx);
    ctx.send(
        poise::CreateReply::default()
            .content(msg.into())
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

pub(super) const LOOTBOX_COST: i64 = 100;
pub(super) const DODGE_COINS: i64 = 10;
pub(super) const PERFECT_CATCH_WINDOW_MS: u128 = 1_750;
pub(super) const CLUTCH_DODGE_REMAINING_MS: u128 = 1_000;
pub(super) const TARGET_HIT_COOLDOWN_SECS: u64 = 30;
pub(super) const THROW_BACK_WINDOW_SECS: u64 = 20;
pub(super) const MAX_RALLY_VOLLEYS: usize = 10;
const TOMATO_MSG_COOLDOWN_SECS: u64 = 45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomatoKind {
    Regular,
    Rotten,
    Spicy,
    Mystery,
    Golden,
}

impl TomatoKind {
    /// Smart fallback order when the user omits `item` (or clicks Throw Back!).
    pub const FALLBACK_ORDER: [TomatoKind; 5] = [
        TomatoKind::Regular,
        TomatoKind::Rotten,
        TomatoKind::Spicy,
        TomatoKind::Mystery,
        TomatoKind::Golden,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            TomatoKind::Regular => "Regular Tomato",
            TomatoKind::Rotten => "Rotten Tomato",
            TomatoKind::Spicy => "Spicy Tomato",
            TomatoKind::Mystery => "Mystery Tomato",
            TomatoKind::Golden => "Golden Tomato",
        }
    }

    pub fn short_name(&self) -> &'static str {
        match self {
            TomatoKind::Regular => "Regular",
            TomatoKind::Rotten => "Rotten",
            TomatoKind::Spicy => "Spicy",
            TomatoKind::Mystery => "Mystery",
            TomatoKind::Golden => "Golden",
        }
    }

    pub fn from_item_name(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_lowercase();
        match lower.as_str() {
            "regular" | "regular tomato" => Some(TomatoKind::Regular),
            "rotten" | "rotten tomato" => Some(TomatoKind::Rotten),
            "spicy" | "spicy tomato" => Some(TomatoKind::Spicy),
            "mystery" | "mystery tomato" => Some(TomatoKind::Mystery),
            "golden" | "golden tomato" => Some(TomatoKind::Golden),
            _ => None,
        }
    }

    pub fn emoji(&self) -> &'static str {
        match self {
            TomatoKind::Regular => "🍅",
            TomatoKind::Rotten => "🤢",
            TomatoKind::Spicy => "🌶️",
            TomatoKind::Mystery => "🎲",
            TomatoKind::Golden => "✨",
        }
    }

    pub fn rarity_rank(&self) -> u8 {
        match self {
            TomatoKind::Golden => 5,
            TomatoKind::Mystery => 4,
            TomatoKind::Spicy => 3,
            TomatoKind::Rotten => 2,
            TomatoKind::Regular => 1,
        }
    }

    pub fn rarity_label(&self) -> &'static str {
        match self {
            TomatoKind::Regular => "Common",
            TomatoKind::Rotten => "Uncommon",
            TomatoKind::Spicy => "Rare",
            TomatoKind::Mystery => "Rare",
            TomatoKind::Golden => "Legendary",
        }
    }

    pub fn embed_color(&self) -> Color {
        match self {
            TomatoKind::Golden => Color::GOLD,
            TomatoKind::Mystery => Color::PURPLE,
            TomatoKind::Spicy => Color::ORANGE,
            TomatoKind::Rotten => Color::DARK_GREEN,
            TomatoKind::Regular => Color::RED,
        }
    }

    pub fn dodge_window_secs(&self) -> u64 {
        match self {
            TomatoKind::Spicy => 4,
            TomatoKind::Rotten => 5,
            TomatoKind::Mystery => 7,
            TomatoKind::Regular | TomatoKind::Golden => 8,
        }
    }

    pub fn hit_coins(&self) -> i64 {
        match self {
            TomatoKind::Regular => 15,
            TomatoKind::Rotten => 25,
            TomatoKind::Spicy => 35,
            TomatoKind::Mystery => 0, // Determined by wildcard outcome
            TomatoKind::Golden => 75,
        }
    }
}

/// RAII lock guard for in-flight sets (`tomato_targets_in_flight`, `tomato_active_duels`, `caprese_active_channels`).
pub(super) struct UserSetGuard<K: Eq + Hash + Copy> {
    set: Arc<DashSet<K>>,
    ids: Vec<K>,
}

impl<K: Eq + Hash + Copy> UserSetGuard<K> {
    pub(super) fn try_acquire_one(set: &Arc<DashSet<K>>, id: K) -> Option<Self> {
        if set.insert(id) {
            Some(Self {
                set: set.clone(),
                ids: vec![id],
            })
        } else {
            None
        }
    }

    pub(super) fn try_acquire_pair(set: &Arc<DashSet<K>>, a: K, b: K) -> Option<Self>
    where
        K: Ord,
    {
        let (first, second) = if a <= b { (a, b) } else { (b, a) };
        if !set.insert(first) {
            return None;
        }
        if first != second && !set.insert(second) {
            set.remove(&first);
            return None;
        }
        Some(Self {
            set: set.clone(),
            ids: if first == second {
                vec![first]
            } else {
                vec![first, second]
            },
        })
    }
}

impl<K: Eq + Hash + Copy> Drop for UserSetGuard<K> {
    fn drop(&mut self) {
        for id in &self.ids {
            self.set.remove(id);
        }
    }
}

/// Optional subtle footer label shown when a guild shares its Tomato economy across a Community Network.
pub(super) fn shared_network_label(gcfg: &ResolvedGuildConfig) -> Option<String> {
    if !gcfg.share_tomato_economy {
        return None;
    }
    Some(
        match gcfg
            .network_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => format!("🌐 Shared across {name}"),
            None => "🌐 Shared across your Community Network".to_string(),
        },
    )
}

/// Deterministic weighted roll mapper (pity = 0):
/// 55% Regular, 22% Rotten, 11% Spicy, 7% Mystery, 5% Golden.
pub fn roll_lootbox_from_unit(roll: f64) -> &'static str {
    roll_lootbox_with_pity(0, roll).0
}

pub(crate) fn roll_unit() -> f64 {
    let mut rng = rand::rng();
    rng.random::<f64>()
}

pub(super) fn roll_lootbox_item() -> &'static str {
    roll_lootbox_from_unit(roll_unit())
}

pub(super) fn roll_range(min: i64, max: i64) -> i64 {
    let mut rng = rand::rng();
    rng.random_range(min..=max)
}

pub(super) fn roll_chance(probability: f64) -> bool {
    roll_unit() < probability
}

/// Check that a slash command is running in an allowed guild with Tomato Game opted in,
/// replying ephemerally (and refunding any user cooldown) if disabled.
/// Returns `Ok(Some(guild_id))` when allowed, or `Ok(None)` after replying.
pub(super) async fn ensure_configured_guild(
    ctx: BotContext<'_>,
) -> Result<Option<u64>, crate::bot::BotError> {
    let Some(gid) = ctx.guild_id().map(|g| g.get()) else {
        refund_user_cooldown(ctx);
        ctx.send(
            poise::CreateReply::default()
                .content("The Tomato Game only works inside a server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    };
    if !ctx.data().is_guild_allowed(gid) {
        refund_user_cooldown(ctx);
        ctx.send(
            poise::CreateReply::default()
                .content("The Tomato Game isn't enabled in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    let gcfg = ctx.data().guild_config(gid).await;
    if !gcfg.tomato_enabled {
        refund_user_cooldown(ctx);
        let setup_link = crate::bot::dashboard_guild_url(&ctx.data(), gid, "configuration")
            .map(|url| format!(" ([Open Setup & Settings]({url}))"))
            .unwrap_or_default();
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🍅 The Tomato Game is currently disabled on this server. Admins can enable it anytime in **Setup & Settings**{setup_link}."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    Ok(Some(gid))
}

/// Returns `true` when unprompted Tomato chat drops are allowed for a guild.
/// Always returns `false` while `rehearsal_mode` is active to guarantee zero public noise.
pub fn should_run_tomato_chat_drops(gcfg: &ResolvedGuildConfig) -> bool {
    !gcfg.rehearsal_mode && gcfg.tomato_enabled && gcfg.tomato_chat_drops_enabled
}

/// Grant occasional coin or free lootbox rewards for active chatting outside `#waiting-room` (5+ words, 45s cooldown).
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    let Some(guild_id) = message.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let gcfg = state.guild_config(gid).await;
    on_message_with_config(ctx, message, state, &gcfg, false).await;
}

/// Dispatch-optimized Tomato chat-drop listener accepting pre-resolved `gcfg` and
/// `known_not_ask_mod_thread` from `FullEvent::Message`.
pub async fn on_message_with_config(
    ctx: &serenity::Context,
    message: &Message,
    state: &AppState,
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
    known_not_ask_mod_thread: bool,
) {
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
    if message.content.split_whitespace().count() < 5 {
        return;
    }
    if !should_run_tomato_chat_drops(gcfg) {
        return;
    }
    if !crate::bot::goose::is_public_community_channel(
        &ctx.cache,
        gcfg,
        gid,
        message.channel_id.get(),
    ) {
        return;
    }

    let user_id = message.author.id.get();
    // Check the in-memory 45s per-user chat-drop cooldown BEFORE any database queries
    // (`get_inquiry_by_thread`, `is_privacy_restricted`) to avoid hot-path DB load, keyed by the
    // shared network scope bucket when `share_tomato_economy = true` (`GAME-07`).
    let now_inst = Instant::now();
    let cooldown_dur = Duration::from_secs(TOMATO_MSG_COOLDOWN_SECS);
    let scope_bucket = tomato_runtime_scope_bucket(gcfg);
    let cd_key = (scope_bucket, user_id);
    if let Some(last) = state.tomato_msg_cooldowns.get(&cd_key)
        && now_inst.duration_since(*last) < cooldown_dur
    {
        return;
    }

    // Never interrupt active private Ask a Mod threads with chat drops or notices.
    if !known_not_ask_mod_thread {
        let is_known_top_level_channel = ctx.cache.guild(guild_id).is_some_and(|g| {
            g.viewable_channels
                .contains_key(&serenity::ChannelId::new(message.channel_id.get()))
        });
        if !is_known_top_level_channel
            && db::ask_mod::get_inquiry_by_thread(&state.pool, gid, message.channel_id.get())
                .await
                .ok()
                .flatten()
                .is_some()
        {
            return;
        }
    }

    if state
        .is_privacy_restricted(gid, user_id, "game_participation")
        .await
    {
        return;
    }
    state.record_tomato_msg_cooldown(scope_bucket, user_id, now_inst, cooldown_dur);

    let scope_key = gcfg.tomato_scope_key.as_str();
    let next_gap = roll_range(15, 30);

    let progress = match db::tomato::record_activity_message(
        &state.pool,
        scope_key,
        user_id,
        next_gap,
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            warn!(guild_id = gid, user_id, error = %err, "Failed to update tomato activity progress");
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

    let (notification, delete_after_secs, reaction_emoji, is_golden) = if roll_chance(0.80) {
        let reward_amount = roll_range(15, 35);
        if let Err(err) = db::tomato::increment_stat(
            &state.pool,
            scope_key,
            user_id,
            TomatoStatField::Coins,
            reward_amount,
        )
        .await
        {
            warn!(guild_id = gid, user_id, error = %err, "Failed to award milestone coins");
            return;
        }
        info!(
            guild_id = gid,
            user_id, reward_amount, "Granted tomato activity coin milestone"
        );
        (
            format!(
                "🎉 **{display_name}** picked up **{reward_amount} Tomato Coins** for chatting!"
            ),
            25u64,
            "🪙",
            false,
        )
    } else if progress.basil_only || roll_chance(0.15) {
        if let Err(err) =
            db::tomato::add_to_inventory(&state.pool, scope_key, user_id, ITEM_FRESH_BASIL, 1).await
        {
            warn!(guild_id = gid, user_id, error = %err, "Failed to award milestone Fresh Basil");
            return;
        }
        info!(
            guild_id = gid,
            user_id, "Granted tomato activity Fresh Basil milestone"
        );
        (
            format!(
                "🌿 **{display_name}** picked up a fresh sprig of **Fresh Basil** while chatting!"
            ),
            25u64,
            "🌿",
            false,
        )
    } else {
        let chosen_item = roll_lootbox_item();
        let emoji = TomatoKind::from_item_name(chosen_item)
            .map(|k| k.emoji())
            .unwrap_or("🍅");
        if let Err(err) =
            db::tomato::add_to_inventory(&state.pool, scope_key, user_id, chosen_item, 1).await
        {
            warn!(guild_id = gid, user_id, error = %err, "Failed to award milestone lootbox");
            return;
        }
        info!(
            guild_id = gid,
            user_id, chosen_item, "Granted tomato activity lootbox milestone"
        );
        let golden = chosen_item == "Golden Tomato";
        let ttl = if golden { 60 } else { 25 };
        (
            format!(
                "🎁 **{display_name}** found a bonus lootbox while chatting and pulled {emoji} **{chosen_item}**!"
            ),
            ttl,
            if golden { "✨" } else { "🎁" },
            golden,
        )
    };

    let busy_level = channel_busy_level(state, &ctx.cache, guild_id, message.channel_id).await;
    let final_ttl = match busy_level {
        ChannelBusyLevel::Quiet => delete_after_secs,
        ChannelBusyLevel::Busy => {
            if is_golden {
                25
            } else if try_claim_busy_notice_slot(state, message.channel_id.get()) {
                15
            } else {
                react_emoji_silent(&ctx.http, message, reaction_emoji).await;
                return;
            }
        }
        ChannelBusyLevel::VeryBusy => {
            react_emoji_silent(&ctx.http, message, reaction_emoji).await;
            return;
        }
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
            spawn_auto_delete(state, ctx.http.clone(), sent, final_ttl);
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
    fn lootbox_thresholds_and_pity_match_configured_odds() {
        assert_eq!(roll_lootbox_from_unit(0.0), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.549), "Regular Tomato");
        assert_eq!(roll_lootbox_from_unit(0.55), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.769), "Rotten Tomato");
        assert_eq!(roll_lootbox_from_unit(0.77), "Spicy Tomato");
        assert_eq!(roll_lootbox_from_unit(0.879), "Spicy Tomato");
        assert_eq!(roll_lootbox_from_unit(0.88), "Mystery Tomato");
        assert_eq!(roll_lootbox_from_unit(0.949), "Mystery Tomato");
        assert_eq!(roll_lootbox_from_unit(0.95), "Golden Tomato");
        assert_eq!(roll_lootbox_from_unit(0.999), "Golden Tomato");

        // Box 15 (pity == 14) guarantees Golden and resets pity to 0
        assert_eq!(roll_lootbox_with_pity(14, 0.01), ("Golden Tomato", 0));
        assert_eq!(roll_lootbox_with_pity(5, 0.96), ("Golden Tomato", 0));
        assert_eq!(roll_lootbox_with_pity(5, 0.10), ("Regular Tomato", 6));
    }

    #[test]
    fn rehearsal_mode_suppresses_unprompted_tomato_chat_drops() {
        let mut gcfg = ResolvedGuildConfig {
            tomato_enabled: true,
            tomato_chat_drops_enabled: true,
            rehearsal_mode: false,
            ..Default::default()
        };
        assert!(should_run_tomato_chat_drops(&gcfg));
        gcfg.rehearsal_mode = true;
        assert!(!should_run_tomato_chat_drops(&gcfg));
    }
}
