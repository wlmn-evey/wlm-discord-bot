use std::collections::VecDeque;
use std::future::Future;
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum_extra::extract::cookie::Key;
use chrono::{DateTime, Utc};
use dashmap::{DashMap, DashSet};
use serde::Serialize;
use serenity::cache::Cache;
use serenity::http::Http;
use serenity::model::id::GuildId;
use serenity::model::permissions::Permissions;
use sha2::{Digest, Sha512};
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::warn;

use crate::bot::forms::OpenLists;
use crate::config::{AppConfig, DEFAULT_BOT_NAME};
use crate::db;
use crate::db::goose::{GooseError, GooseRampageRow, GooseSettingsRow};
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::xp_ledger::{XpError, XpRoleMultiplierRow, XpSettingsRow};

const MAX_RATE_LIMIT_KEYS: usize = 4_096;
const MAX_AUTOMOD_SPAM_KEYS: usize = 8_192;
const MAX_INVALID_WEBHOOK_SIG_EVENTS_PER_GUILD: usize = 10_000;
pub const MAX_GUILD_CONFIG_CACHE_ENTRIES: usize = 512;
const GUILD_CONFIG_CACHE_TTL: Duration = Duration::from_secs(60);
const XP_SETTINGS_CACHE_TTL: Duration = Duration::from_secs(60);
const XP_ROLE_MULTIPLIERS_CACHE_TTL: Duration = Duration::from_secs(60);
const GOOSE_ACTIVE_RAMPAGE_CACHE_TTL: Duration = Duration::from_secs(30);
const GOOSE_SETTINGS_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_GUILD_HOT_CACHE_ENTRIES: usize = 512;
const RECENT_BOT_NICKNAME_TTL: Duration = Duration::from_secs(10);
const BOT_NICKNAME_UPDATES_PER_MINUTE: usize = 5;
const MEMBER_NOT_FOUND_TTL: Duration = Duration::from_secs(60);
const MAX_MEMBER_NOT_FOUND_CACHE_ENTRIES: usize = 4_096;
const MAX_FLAG_VELOCITY_CHANNELS: usize = 1_024;
const MAX_FLAG_VELOCITY_ENTRIES_PER_CHANNEL: usize = 32;
const FLAG_VELOCITY_PER_USER_DEDUP: Duration = Duration::from_secs(60);
pub const MAX_XP_COOLDOWN_ENTRIES: usize = 8_192;
const XP_COOLDOWN_SOFT_PRUNE_THRESHOLD: usize = 1_000;
const XP_COOLDOWN_PRUNE_INTERVAL_SECS: u64 = 30;
const RECENT_BOT_NICKNAME_PRUNE_INTERVAL_SECS: u64 = 15;
pub const MAX_CHANNEL_ACTIVITY_ENTRIES: usize = 2_048;
pub const MAX_CHANNEL_COOLDOWN_ENTRIES: usize = 2_048;
pub const MAX_USER_COOLDOWN_ENTRIES: usize = 4_096;
pub const MAX_WAITING_ROOM_GREETING_ENTRIES: usize = 4_096;
pub const MAX_RECENT_BOT_BAN_ENTRIES: usize = 1_024;
/// How long Discord takes answers to a form once someone has sent it.
const FORM_LIFETIME: Duration = Duration::from_secs(15 * 60);
pub const PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES: usize = 4_000;
pub const DEFAULT_MAP_PRUNE_INTERVAL_SECS: u64 = 20;

/// Current Unix epoch seconds used for lock-free prune-sweep throttling across bounded DashMaps.
#[inline]
pub fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Lock-free prune throttle: returns `true` at most once per `min_interval_secs` so saturated maps
/// never run `O(N)` all-shard `DashMap::retain()` sweeps on every write or request.
pub fn try_acquire_prune_window(last_prune_epoch: &AtomicU64, min_interval_secs: u64) -> bool {
    try_acquire_prune_window_at(last_prune_epoch, current_epoch_secs(), min_interval_secs)
}

/// Deterministic epoch-seconds variant of [`try_acquire_prune_window`] for tests and custom clocks.
pub fn try_acquire_prune_window_at(
    last_prune_epoch: &AtomicU64,
    now_epoch_secs: u64,
    min_interval_secs: u64,
) -> bool {
    let min_gap = min_interval_secs.max(1);
    let mut prev = last_prune_epoch.load(Ordering::Relaxed);
    loop {
        if prev != 0 && now_epoch_secs.saturating_sub(prev) < min_gap {
            return false;
        }
        // Store at least 1 so `0` stays reserved as the "never pruned yet" sentinel.
        let next = now_epoch_secs.max(1);
        match last_prune_epoch.compare_exchange_weak(
            prev,
            next,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(observed) => prev = observed,
        }
    }
}

/// Enforce both a hard entry cap (`max_entries`) and a lock-free `AtomicU64` prune throttle
/// (`min_prune_interval_secs`) on any `DashMap<K, V>`.
///
/// - Below `soft_prune_threshold` (and below `max_entries`): O(1) no-op.
/// - Above `soft_prune_threshold`: runs `retain(is_live)` at most once per `min_prune_interval_secs`.
/// - At or above `max_entries`: when the prune window is open, drops expired entries first and, if
///   still full, evicts the oldest 25% (bringing size to 75% for amortized O(1) inserts). While the
///   prune window is throttled, performs O(1) sampled eviction (at most 8 entries inspected) so the
///   hard cap is never violated and hot paths never stall on repeated O(N) all-shard scans.
#[allow(clippy::too_many_arguments)]
pub fn ensure_bounded_throttled_capacity_at<K, V, FAlive, FTime>(
    map: &DashMap<K, V>,
    incoming_key: &K,
    last_prune_epoch: &AtomicU64,
    now_epoch_secs: u64,
    min_prune_interval_secs: u64,
    soft_prune_threshold: usize,
    max_entries: usize,
    is_live: FAlive,
    sort_timestamp: FTime,
) where
    K: Eq + Hash + Clone,
    FAlive: Fn(&V) -> bool,
    FTime: Fn(&V) -> Instant,
{
    if max_entries == 0 || map.contains_key(incoming_key) {
        return;
    }

    let len = map.len();
    if len < soft_prune_threshold && len < max_entries {
        return;
    }

    if try_acquire_prune_window_at(last_prune_epoch, now_epoch_secs, min_prune_interval_secs) {
        map.retain(|_, v| is_live(v));
        if map.len() < max_entries {
            return;
        }
        let target_len = (max_entries * 3) / 4;
        let to_evict = map.len().saturating_sub(target_len).max(1);
        let mut candidates: Vec<(Instant, K)> = map
            .iter()
            .map(|entry| (sort_timestamp(entry.value()), entry.key().clone()))
            .collect();
        candidates.sort_by_key(|(ts, _)| *ts);
        for (_, key) in candidates.into_iter().take(to_evict) {
            map.remove(&key);
        }
        return;
    }

    if map.len() >= max_entries {
        let need = map
            .len()
            .saturating_sub(max_entries.saturating_sub(1))
            .clamp(1, 8);
        let mut sample: Vec<(Instant, K)> = map
            .iter()
            .take(need.max(8))
            .map(|entry| (sort_timestamp(entry.value()), entry.key().clone()))
            .collect();
        sample.sort_by_key(|(ts, _)| *ts);
        for (_, key) in sample.into_iter().take(need) {
            map.remove(&key);
        }
    }
}

/// Wall-clock wrapper around [`ensure_bounded_throttled_capacity_at`].
#[allow(clippy::too_many_arguments)]
pub fn ensure_bounded_throttled_capacity<K, V, FAlive, FTime>(
    map: &DashMap<K, V>,
    incoming_key: &K,
    last_prune_epoch: &AtomicU64,
    min_prune_interval_secs: u64,
    soft_prune_threshold: usize,
    max_entries: usize,
    is_live: FAlive,
    sort_timestamp: FTime,
) where
    K: Eq + Hash + Clone,
    FAlive: Fn(&V) -> bool,
    FTime: Fn(&V) -> Instant,
{
    ensure_bounded_throttled_capacity_at(
        map,
        incoming_key,
        last_prune_epoch,
        current_epoch_secs(),
        min_prune_interval_secs,
        soft_prune_threshold,
        max_entries,
        is_live,
        sort_timestamp,
    );
}

/// Resolved bot identity & rename capability inside a specific Discord guild.
#[derive(Debug, Clone, Serialize)]
pub struct BotGuildIdentity {
    pub bot_nickname: Option<String>,
    pub bot_display_name: String,
    pub bot_global_name: String,
    pub bot_avatar_url: Option<String>,
    pub bot_can_change_nickname: bool,
}

/// Tracks waiting-room join greeting `(channel_id, message_id, posted_at)`.
pub type WaitingRoomGreeting = (u64, u64, Instant);

/// Enforce a hard upper bound on a `DashMap<K, VecDeque<Instant>>` without running `O(N)`
/// scans on every request: only runs when inserting a brand-new key at capacity, first dropping
/// expired buckets and then evicting the oldest 25% of low-activity buckets so amortized cost
/// stays `O(1)` and active rate-limited offenders remain tracked.
fn ensure_bounded_deque_capacity<K>(
    map: &DashMap<K, VecDeque<Instant>>,
    incoming_key: &K,
    now: Instant,
    window: Duration,
    max_entries: usize,
    priority_threshold: usize,
) where
    K: Eq + Hash + Clone,
{
    if map.contains_key(incoming_key) || map.len() < max_entries {
        return;
    }

    map.retain(|_, q| {
        q.back()
            .is_some_and(|ts| now.saturating_duration_since(*ts) < window)
    });

    if map.len() < max_entries {
        return;
    }

    let target_len = (max_entries * 3) / 4;
    let to_evict = map.len().saturating_sub(target_len).max(1);

    let mut candidates: Vec<(bool, Instant, K)> = map
        .iter()
        .map(|entry| {
            let q = entry.value();
            let last_ts = q.back().copied().unwrap_or(now);
            let is_active_offender = priority_threshold > 0 && q.len() >= priority_threshold;
            (is_active_offender, last_ts, entry.key().clone())
        })
        .collect();

    // Evict non-offenders and oldest-seen entries first; retain actively rate-limited offenders.
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (_, _, key) in candidates.into_iter().take(to_evict) {
        map.remove(&key);
    }
}

/// Enforce a hard upper bound on a `DashMap<K, Instant>` cooldown map with amortized `O(1)` eviction.
fn ensure_bounded_instant_capacity<K>(
    map: &DashMap<K, Instant>,
    incoming_key: &K,
    now: Instant,
    window: Duration,
    max_entries: usize,
) where
    K: Eq + Hash + Clone,
{
    if map.contains_key(incoming_key) || map.len() < max_entries {
        return;
    }
    map.retain(|_, ts| now.saturating_duration_since(*ts) < window);
    if map.len() < max_entries {
        return;
    }
    let target_len = (max_entries * 3) / 4;
    let to_evict = map.len().saturating_sub(target_len).max(1);
    let mut candidates: Vec<(Instant, K)> = map
        .iter()
        .map(|entry| (*entry.value(), entry.key().clone()))
        .collect();
    candidates.sort_by_key(|(ts, _)| *ts);
    for (_, key) in candidates.into_iter().take(to_evict) {
        map.remove(&key);
    }
}

/// Enforce a hard upper bound on `guild_config_cache`: drops TTL-expired entries first, then
/// evicts the oldest 25% of entries if still at capacity so memory stays bounded under load.
fn ensure_bounded_guild_config_capacity(
    map: &DashMap<u64, (Instant, Arc<ResolvedGuildConfig>)>,
    incoming_key: u64,
    now: Instant,
    ttl: Duration,
    max_entries: usize,
) {
    if map.contains_key(&incoming_key) || map.len() < max_entries {
        return;
    }

    map.retain(|_, (ts, _)| now.saturating_duration_since(*ts) < ttl);

    if map.len() < max_entries {
        return;
    }

    let target_len = (max_entries * 3) / 4;
    let to_evict = map.len().saturating_sub(target_len).max(1);
    let mut candidates: Vec<(Instant, u64)> = map
        .iter()
        .map(|entry| (entry.value().0, *entry.key()))
        .collect();
    candidates.sort_by_key(|(ts, _)| *ts);

    for (_, key) in candidates.into_iter().take(to_evict) {
        map.remove(&key);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BotRuntimeStatus {
    pub logged_in: bool,
    pub bot_tag: Option<String>,
    pub bot_id: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_error: Option<String>,
}

impl Default for BotRuntimeStatus {
    fn default() -> Self {
        Self {
            logged_in: false,
            bot_tag: None,
            bot_id: None,
            started_at: Utc::now(),
            last_error: None,
        }
    }
}

#[derive(Clone)]
pub struct DiscordHandle {
    pub http: Arc<Http>,
    pub cache: Arc<Cache>,
}

pub type QaVoteFlipKey = (u64, u64, &'static str, i64);
pub type FlagVelocityAttempts = VecDeque<(Instant, u64)>;
type XpRoleMultipliersCache = DashMap<u64, (Instant, Arc<Vec<XpRoleMultiplierRow>>)>;
type GooseActiveRampageCache = DashMap<u64, (Instant, Option<Arc<GooseRampageRow>>)>;

#[derive(Debug, Clone)]
pub struct VoiceXpSession {
    pub channel_id: u64,
    pub started_at_utc: DateTime<Utc>,
    pub last_settled_at_utc: DateTime<Utc>,
    pub intervals_awarded: u64,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: AppConfig,
    pub missing_config: Vec<String>,
    pub runtime: Arc<RwLock<BotRuntimeStatus>>,
    pub discord: Arc<RwLock<Option<DiscordHandle>>>,
    pub http_client: reqwest::Client,
    pub cookie_key: Key,
    pub shutdown: CancellationToken,
    /// Tracks background workers and critical detached tasks so graceful shutdown drains them cleanly.
    pub tasks: TaskTracker,
    /// Cached per-guild resolved configuration (invalidated on settings / network mutations).
    pub guild_config_cache: Arc<DashMap<u64, (Instant, Arc<ResolvedGuildConfig>)>>,
    /// Cached per-guild XP engine settings (60s TTL, invalidated on writes).
    xp_settings_cache: Arc<DashMap<u64, (Instant, Arc<XpSettingsRow>)>>,
    xp_settings_cache_last_prune: Arc<AtomicU64>,
    /// Cached per-guild XP role multipliers (60s TTL, invalidated on writes).
    xp_role_multipliers_cache: Arc<XpRoleMultipliersCache>,
    xp_role_multipliers_cache_last_prune: Arc<AtomicU64>,
    /// Cached per-guild active Goose rampage lookup including negative (`None`) cache (30s TTL).
    goose_active_rampage_cache: Arc<GooseActiveRampageCache>,
    goose_active_rampage_cache_last_prune: Arc<AtomicU64>,
    /// Cached per-guild Goose settings (60s TTL, invalidated on writes).
    goose_settings_cache: Arc<DashMap<u64, (Instant, Arc<GooseSettingsRow>)>>,
    goose_settings_cache_last_prune: Arc<AtomicU64>,
    /// Per-guild locks preventing overlapping SAM channel appraisals & DB snapshot races.
    pub sam_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Prevents concurrent admin PostgreSQL snapshot backups.
    pub backup_lock: Arc<Mutex<()>>,
    /// Per-guild locks serializing one-time auto-creation and positioning of the cosmetic `🍅 Splatted` Discord role.
    pub splatted_role_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Tracks `(guild_id, role_id)` pairs whose hierarchy position has already been checked this run.
    pub splatted_role_priority_checked: Arc<DashSet<(u64, u64)>>,
    /// Deduplicates concurrent member approvals keyed by `(guild_id, user_id)`.
    pub approvals_in_flight: Arc<DashSet<(u64, u64)>>,
    /// Per-guild locks serializing missed-join onboarding reconciliation sweeps.
    pub onboarding_reconcile_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Per-guild locks serializing Q&A Forum reply catch-up sweeps.
    pub qa_forum_reconcile_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Deduplicates concurrent waiting-room onboarding keyed by `(guild_id, user_id)`.
    pub onboarding_in_flight: Arc<DashSet<(u64, u64)>>,
    /// Fast-path in-memory message XP cooldown expirations (`expires_at`) keyed by `(guild_id, user_id)`.
    pub xp_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    xp_cooldowns_last_prune: Arc<AtomicU64>,
    /// Fast-path in-memory reaction XP cooldown expirations (`expires_at`) keyed by `(guild_id, user_id)`.
    pub xp_reaction_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    xp_reaction_cooldowns_last_prune: Arc<AtomicU64>,
    /// Active eligible voice sessions keyed by `(guild_id, user_id)` for interval-based Voice XP.
    pub voice_xp_sessions: Arc<DashMap<(u64, u64), VoiceXpSession>>,
    /// Per-guild locks serializing voice XP ticks against voice-state & member-leave updates.
    pub voice_xp_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    pub tomato_msg_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    tomato_msg_cooldowns_last_prune: Arc<AtomicU64>,
    /// Prevents overlapping incoming tomatoes aimed at the same `(guild_id, target_id)` simultaneously.
    pub tomato_targets_in_flight: Arc<DashSet<(u64, u64)>>,
    /// Brief splat immunity per `(guild_id, target_id)` after getting hit.
    pub tomato_target_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    /// Prevents a player from participating in multiple simultaneous `/tomato-duel` matches per guild.
    pub tomato_active_duels: Arc<DashSet<(u64, u64)>>,
    /// Per-target cooldown preventing back-to-back Caprese splat combos on the same `(guild_id, target_id)`.
    pub caprese_target_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    /// Ensures at most one `/caprese` Kitchen Rush runs per channel at a time.
    pub caprese_active_channels: Arc<DashSet<u64>>,
    /// Per-channel cooldown between `/caprese` Kitchen Rush rounds.
    pub caprese_channel_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Tracks recent bot-initiated bans/unbans `(guild_id, user_id, is_ban)` so native audit-log
    /// listeners never duplicate `/ban` or `/unban` entries.
    pub recent_bot_ban_events: Arc<DashMap<(u64, u64, bool), Instant>>,
    recent_bot_ban_events_last_prune: Arc<AtomicU64>,
    /// Tracks waiting-room join greeting `(channel_id, message_id, posted_at)` per `(guild_id, user_id)`.
    pub waiting_room_greetings: Arc<DashMap<(u64, u64), WaitingRoomGreeting>>,
    waiting_room_greetings_last_prune: Arc<AtomicU64>,
    /// Rate-limits proactive grace-window DMs when an approved member removes their pronouns `(guild_id, user_id)`.
    pub pronoun_warning_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    pronoun_warning_cooldowns_last_prune: Arc<AtomicU64>,
    /// Rolling 60-second human message window `(timestamp, author_id)` per channel for busy-awareness.
    pub channel_activity: Arc<DashMap<u64, VecDeque<(Instant, u64)>>>,
    channel_activity_last_prune: Arc<AtomicU64>,
    /// Per-channel cooldown throttling passive 1-line celebrations in busy channels.
    pub busy_notice_cooldowns: Arc<DashMap<u64, Instant>>,
    busy_notice_cooldowns_last_prune: Arc<AtomicU64>,
    /// Per-channel breather between `/tomato` throws while a channel is very busy.
    pub busy_tomato_channel_cooldowns: Arc<DashMap<u64, Instant>>,
    busy_tomato_channel_cooldowns_last_prune: Arc<AtomicU64>,
    /// Per-`(guild_id, user_id)` cooldown for clicking `📢 Share in Chat` from private info cards.
    pub share_cooldowns: Arc<DashMap<(u64, u64), Instant>>,
    /// Per-`(guild_id, user_id)` cooldown `(raised_at, flag_type)` for member `/yellow` and `/red` flags.
    pub flag_user_cooldowns: Arc<DashMap<(u64, u64), (Instant, crate::db::warnings::FlagType)>>,
    /// Per-`(guild_id, channel_id)` recent flag dedup `(raised_at, flag_type)` for `/yellow` and `/red`.
    pub flag_channel_cooldowns: Arc<DashMap<(u64, u64), (Instant, crate::db::warnings::FlagType)>>,
    /// Per-guild locks serializing safety flag velocity auto-escalation and repeat-pattern evaluation.
    pub flag_abuse_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Bounded corroborating channel-dedup flag attempts `(timestamp, user_id)` keyed by `(guild_id, channel_id)`.
    pub flag_channel_velocity_attempts: Arc<DashMap<(u64, u64), FlagVelocityAttempts>>,
    /// Sliding 1-hour window of Q&A vote direction flips per `(guild_id, voter_id, target_type, target_id)`.
    pub qa_vote_flips: Arc<DashMap<QaVoteFlipKey, VecDeque<Instant>>>,
    /// Sliding 1-hour window of public DSR submissions per client key (3/hour limit).
    pub public_dsr_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-(guild_id, user_id) recent message timestamps for Automod `spam_rate` detection.
    pub automod_spam_windows: Arc<DashMap<(u64, u64), VecDeque<Instant>>>,
    /// Per-(guild_id, user_id) 5-minute dedup window for Goose activity recharge tracking.
    pub goose_activity_dedup: Arc<DashMap<(u64, u64), Instant>>,
    goose_activity_dedup_last_prune: Arc<AtomicU64>,
    /// Per-channel 60-second cooldown for subtle `🪿` Goose footprint reactions.
    pub goose_footprint_cooldowns: Arc<DashMap<u64, Instant>>,
    goose_footprint_cooldowns_last_prune: Arc<AtomicU64>,
    /// Per-guild locks serializing concurrent Goose rampage lifecycle ticks and force-end transitions.
    pub goose_lifecycle_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Serializes Givebutter donation reconciliation sweeps (hourly worker, webhook catch-up, manual admin runs).
    pub donation_reconcile_lock: Arc<Mutex<()>>,
    /// Per-guild locks serializing 1-minute scheduled announcement delivery sweeps.
    pub scheduled_messages_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Per-guild locks serializing daily timezone-aware birthday announcement sweeps.
    pub birthday_announce_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Per-guild locks serializing 60-second Ask a Mod SLA breach reminder sweeps.
    pub ask_mod_sla_locks: Arc<DashMap<u64, Arc<Mutex<()>>>>,
    /// Per-(member_id, action) rolling 1-hour rate limits for self-service donation claim requests & verifications.
    pub donation_claim_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-guild cooldown preventing repeated on-demand Givebutter API syncs during claim bursts.
    pub donation_live_sync_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Per-IP rolling rate limit for Discord OAuth2 `/api/auth/login` and `/api/auth/callback`.
    pub oauth_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-IP rolling rate limit for `POST /api/webhooks/givebutter`.
    pub webhook_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Bounded cooldown suppressing repeated PostgreSQL audit writes once a key is rate-limited.
    pub rate_limit_audit_cooldowns: Arc<DashMap<String, Instant>>,
    /// In-memory rolling 24h counter of rejected invalid-signature Givebutter webhook attempts
    /// (avoids unauthenticated PostgreSQL flooding).
    pub invalid_webhook_signatures: Arc<DashMap<u64, VecDeque<Instant>>>,
    /// Per-guild rolling 60-second rate limit for dashboard bot nickname updates (5 / 60s).
    pub bot_nickname_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-(guild_id, actor_user_id) rolling 5-minute rate limit for step-up challenge issuance (15 / 5m).
    pub step_up_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Short-lived post-REST confirmation cache `(confirmed_at, nick)` to prevent stale-cache
    /// flicker before Discord's `GUILD_MEMBER_UPDATE` gateway event arrives.
    pub recent_bot_nicknames: Arc<DashMap<u64, (Instant, Option<String>)>>,
    recent_bot_nicknames_last_prune: Arc<AtomicU64>,
    /// Per-instance debounce cache for Public Q&A question view count increments
    /// keyed by `(guild_id, question_id, viewer_bucket)`.
    pub public_qa_view_debounce: Arc<DashMap<(u64, i64, String), Instant>>,
    public_qa_view_debounce_last_prune: Arc<AtomicU64>,
    /// Short-TTL negative cache for Discord REST `404` guild-member lookups keyed by `(guild_id, user_id)`
    /// to prevent repeated sequential 404 storms during multi-guild auth listing.
    member_not_found_cache: Arc<DashMap<(u64, u64), Instant>>,
    /// Servers whose whole member list has arrived since the bot last connected to them.
    whole_member_lists: Arc<DashSet<u64>>,
    /// The lists and cards open in Discord right now, so a form can tell the one it came from
    /// that it is done.
    pub open_lists: Arc<OpenLists>,
    /// Forms that arrived lately. See [`is_first_delivery`](Self::is_first_delivery).
    received_forms: Arc<DashMap<u64, Instant>>,
}

impl AppState {
    pub fn new(
        pool: PgPool,
        config: AppConfig,
        missing_config: Vec<String>,
        shutdown: CancellationToken,
    ) -> Self {
        let cookie_key = derive_cookie_key(config.session_secret.as_deref());
        let http_client = reqwest::Client::builder()
            .user_agent(concat!(
                "WLMNBot/",
                env!("CARGO_PKG_VERSION"),
                " (+https://bot.wlmn.org)"
            ))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            pool,
            config,
            missing_config,
            runtime: Arc::new(RwLock::new(BotRuntimeStatus::default())),
            discord: Arc::new(RwLock::new(None)),
            http_client,
            cookie_key,
            shutdown,
            tasks: TaskTracker::new(),
            guild_config_cache: Arc::new(DashMap::new()),
            xp_settings_cache: Arc::new(DashMap::new()),
            xp_settings_cache_last_prune: Arc::new(AtomicU64::new(0)),
            xp_role_multipliers_cache: Arc::new(DashMap::new()),
            xp_role_multipliers_cache_last_prune: Arc::new(AtomicU64::new(0)),
            goose_active_rampage_cache: Arc::new(DashMap::new()),
            goose_active_rampage_cache_last_prune: Arc::new(AtomicU64::new(0)),
            goose_settings_cache: Arc::new(DashMap::new()),
            goose_settings_cache_last_prune: Arc::new(AtomicU64::new(0)),
            sam_locks: Arc::new(DashMap::new()),
            backup_lock: Arc::new(Mutex::new(())),
            splatted_role_locks: Arc::new(DashMap::new()),
            splatted_role_priority_checked: Arc::new(DashSet::new()),
            approvals_in_flight: Arc::new(DashSet::new()),
            onboarding_reconcile_locks: Arc::new(DashMap::new()),
            qa_forum_reconcile_locks: Arc::new(DashMap::new()),
            onboarding_in_flight: Arc::new(DashSet::new()),
            xp_cooldowns: Arc::new(DashMap::new()),
            xp_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            xp_reaction_cooldowns: Arc::new(DashMap::new()),
            xp_reaction_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            voice_xp_sessions: Arc::new(DashMap::new()),
            voice_xp_locks: Arc::new(DashMap::new()),
            tomato_msg_cooldowns: Arc::new(DashMap::new()),
            tomato_msg_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            tomato_targets_in_flight: Arc::new(DashSet::new()),
            tomato_target_cooldowns: Arc::new(DashMap::new()),
            tomato_active_duels: Arc::new(DashSet::new()),
            caprese_target_cooldowns: Arc::new(DashMap::new()),
            caprese_active_channels: Arc::new(DashSet::new()),
            caprese_channel_cooldowns: Arc::new(DashMap::new()),
            recent_bot_ban_events: Arc::new(DashMap::new()),
            recent_bot_ban_events_last_prune: Arc::new(AtomicU64::new(0)),
            waiting_room_greetings: Arc::new(DashMap::new()),
            waiting_room_greetings_last_prune: Arc::new(AtomicU64::new(0)),
            pronoun_warning_cooldowns: Arc::new(DashMap::new()),
            pronoun_warning_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            channel_activity: Arc::new(DashMap::new()),
            channel_activity_last_prune: Arc::new(AtomicU64::new(0)),
            busy_notice_cooldowns: Arc::new(DashMap::new()),
            busy_notice_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            busy_tomato_channel_cooldowns: Arc::new(DashMap::new()),
            busy_tomato_channel_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            share_cooldowns: Arc::new(DashMap::new()),
            flag_user_cooldowns: Arc::new(DashMap::new()),
            flag_channel_cooldowns: Arc::new(DashMap::new()),
            flag_abuse_locks: Arc::new(DashMap::new()),
            flag_channel_velocity_attempts: Arc::new(DashMap::new()),
            qa_vote_flips: Arc::new(DashMap::new()),
            public_dsr_rate_limits: Arc::new(DashMap::new()),
            automod_spam_windows: Arc::new(DashMap::new()),
            goose_activity_dedup: Arc::new(DashMap::new()),
            goose_activity_dedup_last_prune: Arc::new(AtomicU64::new(0)),
            goose_footprint_cooldowns: Arc::new(DashMap::new()),
            goose_footprint_cooldowns_last_prune: Arc::new(AtomicU64::new(0)),
            goose_lifecycle_locks: Arc::new(DashMap::new()),
            donation_reconcile_lock: Arc::new(Mutex::new(())),
            scheduled_messages_locks: Arc::new(DashMap::new()),
            birthday_announce_locks: Arc::new(DashMap::new()),
            ask_mod_sla_locks: Arc::new(DashMap::new()),
            donation_claim_rate_limits: Arc::new(DashMap::new()),
            donation_live_sync_cooldowns: Arc::new(DashMap::new()),
            oauth_rate_limits: Arc::new(DashMap::new()),
            webhook_rate_limits: Arc::new(DashMap::new()),
            rate_limit_audit_cooldowns: Arc::new(DashMap::new()),
            invalid_webhook_signatures: Arc::new(DashMap::new()),
            bot_nickname_rate_limits: Arc::new(DashMap::new()),
            step_up_rate_limits: Arc::new(DashMap::new()),
            recent_bot_nicknames: Arc::new(DashMap::new()),
            recent_bot_nicknames_last_prune: Arc::new(AtomicU64::new(0)),
            public_qa_view_debounce: Arc::new(DashMap::new()),
            public_qa_view_debounce_last_prune: Arc::new(AtomicU64::new(0)),
            member_not_found_cache: Arc::new(DashMap::new()),
            whole_member_lists: Arc::new(DashSet::new()),
            open_lists: Arc::new(OpenLists::new()),
            received_forms: Arc::new(DashMap::new()),
        }
    }

    /// Spawn a background task tracked by `self.tasks` so graceful shutdown drains in-flight work.
    pub fn spawn_tracked<F>(&self, fut: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn(fut)
    }

    /// Returns `true` if a recent Discord REST `404` confirmed `(guild_id, user_id)` is not a member.
    pub fn is_member_negatively_cached(&self, guild_id: u64, user_id: u64) -> bool {
        let now = Instant::now();
        if let Some(ts) = self.member_not_found_cache.get(&(guild_id, user_id)) {
            if now.saturating_duration_since(*ts) < MEMBER_NOT_FOUND_TTL {
                return true;
            }
            drop(ts);
            self.member_not_found_cache
                .remove_if(&(guild_id, user_id), |_, cached| {
                    now.saturating_duration_since(*cached) >= MEMBER_NOT_FOUND_TTL
                });
        }
        false
    }

    /// Record a short-TTL negative cache entry after Discord REST `404` for `(guild_id, user_id)`.
    pub fn record_member_not_found(&self, guild_id: u64, user_id: u64) {
        let now = Instant::now();
        let key = (guild_id, user_id);
        ensure_bounded_instant_capacity(
            &self.member_not_found_cache,
            &key,
            now,
            MEMBER_NOT_FOUND_TTL,
            MAX_MEMBER_NOT_FOUND_CACHE_ENTRIES,
        );
        self.member_not_found_cache.insert(key, now);
    }

    /// Remove any stale negative-cache entry when `(guild_id, user_id)` is observed in cache/REST.
    pub fn clear_member_not_found(&self, guild_id: u64, user_id: u64) {
        self.member_not_found_cache.remove(&(guild_id, user_id));
    }

    /// Enforce per-guild rolling 60-second rate limit for dashboard bot nickname changes.
    pub fn check_bot_nickname_rate_limit(&self, guild_id: u64) -> Result<(), u64> {
        self.check_bounded_window_limit(
            &self.bot_nickname_rate_limits,
            &guild_id.to_string(),
            Duration::from_secs(60),
            BOT_NICKNAME_UPDATES_PER_MINUTE,
            MAX_RATE_LIMIT_KEYS,
        )
    }

    /// Enforce per-(guild, actor) rolling 5-minute rate limit for step-up challenge requests (15 / 5 min).
    pub fn check_step_up_rate_limit(&self, guild_id: u64, actor_user_id: u64) -> Result<(), u64> {
        let key = format!("{guild_id}:{actor_user_id}");
        self.check_bounded_window_limit(
            &self.step_up_rate_limits,
            &key,
            Duration::from_secs(300),
            15,
            MAX_RATE_LIMIT_KEYS,
        )
    }

    /// Cache a just-confirmed REST bot nickname for a short TTL so immediate dashboard reads do not
    /// flicker back to pre-update Serenity gateway cache values.
    pub fn record_recent_bot_nickname(&self, guild_id: u64, nickname: Option<String>) {
        let now = Instant::now();
        ensure_bounded_throttled_capacity(
            &self.recent_bot_nicknames,
            &guild_id,
            &self.recent_bot_nicknames_last_prune,
            RECENT_BOT_NICKNAME_PRUNE_INTERVAL_SECS,
            256,
            MAX_GUILD_HOT_CACHE_ENTRIES,
            |(ts, _)| now.saturating_duration_since(*ts) < RECENT_BOT_NICKNAME_TTL,
            |(ts, _)| *ts,
        );
        self.recent_bot_nicknames.insert(guild_id, (now, nickname));
    }

    /// Clear any short-lived REST nickname override once the Discord gateway cache has updated.
    pub fn clear_recent_bot_nickname(&self, guild_id: u64) {
        self.recent_bot_nicknames.remove(&guild_id);
    }

    /// Resolve the bot's effective identity and `Change Nickname` capability inside `guild_id`.
    pub async fn resolve_bot_guild_identity(&self, guild_id: u64) -> BotGuildIdentity {
        let recent_override = self.recent_bot_nicknames.get(&guild_id).and_then(|entry| {
            if Instant::now().saturating_duration_since(entry.0) < RECENT_BOT_NICKNAME_TTL {
                Some(entry.1.clone())
            } else {
                None
            }
        });
        let gcfg = self.guild_config(guild_id).await;
        let handle = self.discord_handle().await;

        if let Some(handle) = handle {
            let current_user = handle.cache.current_user();
            let bot_uid = current_user.id;
            let bot_global_name = {
                let raw = current_user.name.trim();
                if raw.is_empty() {
                    DEFAULT_BOT_NAME.to_string()
                } else {
                    raw.to_string()
                }
            };
            let global_avatar = current_user.face();
            drop(current_user);

            if let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) {
                let bot_member = guild.members.get(&bot_uid);
                let live_nick = bot_member
                    .and_then(|bm| bm.nick.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let bot_nickname = match recent_override {
                    Some(confirmed) => confirmed,
                    None if bot_member.is_some() => live_nick,
                    None => gcfg.bot_nickname.clone(),
                };
                let bot_display_name = bot_nickname
                    .clone()
                    .unwrap_or_else(|| DEFAULT_BOT_NAME.to_string());
                let bot_avatar_url = Some(bot_member.map(|bm| bm.face()).unwrap_or(global_avatar));
                let bot_can_change_nickname = bot_member.is_some_and(|bm| {
                    guild
                        .member_permissions(bm)
                        .contains(Permissions::CHANGE_NICKNAME)
                });

                return BotGuildIdentity {
                    bot_nickname,
                    bot_display_name,
                    bot_global_name,
                    bot_avatar_url,
                    bot_can_change_nickname,
                };
            }

            let bot_nickname = recent_override.unwrap_or_else(|| gcfg.bot_nickname.clone());
            let bot_display_name = bot_nickname
                .clone()
                .unwrap_or_else(|| DEFAULT_BOT_NAME.to_string());
            return BotGuildIdentity {
                bot_nickname,
                bot_display_name,
                bot_global_name,
                bot_avatar_url: Some(global_avatar),
                bot_can_change_nickname: false,
            };
        }

        let bot_nickname = recent_override.unwrap_or_else(|| gcfg.bot_nickname.clone());
        let bot_display_name = bot_nickname
            .clone()
            .unwrap_or_else(|| DEFAULT_BOT_NAME.to_string());
        BotGuildIdentity {
            bot_nickname,
            bot_display_name,
            bot_global_name: DEFAULT_BOT_NAME.to_string(),
            bot_avatar_url: None,
            bot_can_change_nickname: false,
        }
    }

    /// Resolve the bot's display name for `guild_id` (custom per-server nickname or `WLMNOP`).
    pub async fn bot_display_name(&self, guild_id: Option<u64>) -> String {
        match guild_id {
            Some(gid) => self.resolve_bot_guild_identity(gid).await.bot_display_name,
            None => DEFAULT_BOT_NAME.to_string(),
        }
    }

    /// Enforce per-key rolling 1-hour rate limit for self-service donation claim requests/verifications.
    pub fn check_donation_claim_rate_limit(
        &self,
        key: &str,
        max_per_hour: usize,
    ) -> Result<(), u64> {
        self.check_bounded_window_limit(
            &self.donation_claim_rate_limits,
            key,
            Duration::from_secs(3600),
            max_per_hour,
            MAX_RATE_LIMIT_KEYS,
        )
    }

    /// Enforce per-client public DSR submission rate limit (max 3 requests per rolling hour).
    pub fn check_public_dsr_rate_limit(&self, client_key: &str) -> bool {
        self.check_bounded_window_limit(
            &self.public_dsr_rate_limits,
            client_key,
            Duration::from_secs(3600),
            3,
            MAX_RATE_LIMIT_KEYS,
        )
        .is_ok()
    }

    /// Enforce per-IP OAuth login/callback rate limit (max 30 requests per rolling 10 minutes).
    pub fn check_oauth_rate_limit(&self, client_key: &str) -> Result<(), u64> {
        self.check_bounded_window_limit(
            &self.oauth_rate_limits,
            client_key,
            Duration::from_secs(600),
            30,
            MAX_RATE_LIMIT_KEYS,
        )
    }

    /// Enforce per-IP Givebutter webhook ingress rate limit (max 120 requests per rolling minute).
    pub fn check_webhook_rate_limit(&self, client_key: &str) -> Result<(), u64> {
        self.check_bounded_window_limit(
            &self.webhook_rate_limits,
            client_key,
            Duration::from_secs(60),
            120,
            MAX_RATE_LIMIT_KEYS,
        )
    }

    /// Returns `true` at most once per 15 minutes per audit key so post-lockout bursts never flood PostgreSQL.
    pub fn should_write_rate_limit_audit(&self, key: &str) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(900);
        let key_owned = key.to_string();
        ensure_bounded_instant_capacity(
            &self.rate_limit_audit_cooldowns,
            &key_owned,
            now,
            window,
            MAX_RATE_LIMIT_KEYS,
        );
        let mut should_write = false;
        self.rate_limit_audit_cooldowns
            .entry(key_owned)
            .and_modify(|last| {
                if now.saturating_duration_since(*last) >= window {
                    *last = now;
                    should_write = true;
                }
            })
            .or_insert_with(|| {
                should_write = true;
                now
            });
        should_write
    }

    /// Record an unauthenticated invalid-signature webhook attempt in bounded memory (zero DB writes).
    pub fn record_invalid_webhook_signature(&self, guild_id: u64) {
        let now = Instant::now();
        let window = Duration::from_secs(86_400);
        ensure_bounded_deque_capacity(
            &self.invalid_webhook_signatures,
            &guild_id,
            now,
            window,
            64,
            0,
        );
        let mut entry = self.invalid_webhook_signatures.entry(guild_id).or_default();
        while entry
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) >= window)
        {
            entry.pop_front();
        }
        if entry.len() >= MAX_INVALID_WEBHOOK_SIG_EVENTS_PER_GUILD {
            entry.pop_front();
        }
        entry.push_back(now);
    }

    /// Count invalid-signature webhook attempts observed in memory over the past 24 hours.
    pub fn count_invalid_webhook_signatures_24h(&self, guild_id: u64) -> i64 {
        let now = Instant::now();
        let window = Duration::from_secs(86_400);
        let Some(mut entry) = self.invalid_webhook_signatures.get_mut(&guild_id) else {
            return 0;
        };
        while entry
            .front()
            .is_some_and(|ts| now.saturating_duration_since(*ts) >= window)
        {
            entry.pop_front();
        }
        entry.len() as i64
    }

    fn check_bounded_window_limit(
        &self,
        map: &DashMap<String, VecDeque<Instant>>,
        key: &str,
        window: Duration,
        max_allowed: usize,
        max_entries: usize,
    ) -> Result<(), u64> {
        let now = Instant::now();
        let key_owned = key.to_string();
        ensure_bounded_deque_capacity(map, &key_owned, now, window, max_entries, max_allowed);
        let mut entry = map.entry(key_owned).or_default();
        while let Some(front) = entry.front() {
            if now.saturating_duration_since(*front) >= window {
                entry.pop_front();
            } else {
                break;
            }
        }
        if entry.len() >= max_allowed {
            let retry_after = entry
                .front()
                .map(|oldest| {
                    window
                        .saturating_sub(now.saturating_duration_since(*oldest))
                        .as_secs()
                        .max(1)
                })
                .unwrap_or(60);
            return Err(retry_after);
        }
        entry.push_back(now);
        Ok(())
    }

    /// Enforce the Q&A vote direction-flip rate limit (max `VOTE_FLIPS_PER_HOUR` flips per
    /// `(guild_id, voter, target)` within a rolling 1-hour window). Records the flip when allowed.
    pub fn check_qa_vote_flip_allowed(
        &self,
        guild_id: u64,
        voter_id: u64,
        target_type: &'static str,
        target_id: i64,
    ) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        let key = (guild_id, voter_id, target_type, target_id);
        ensure_bounded_deque_capacity(
            &self.qa_vote_flips,
            &key,
            now,
            window,
            MAX_RATE_LIMIT_KEYS,
            crate::db::qa::VOTE_FLIPS_PER_HOUR,
        );
        let mut entry = self.qa_vote_flips.entry(key).or_default();
        while let Some(front) = entry.front() {
            if now.saturating_duration_since(*front) >= window {
                entry.pop_front();
            } else {
                break;
            }
        }
        if entry.len() >= crate::db::qa::VOTE_FLIPS_PER_HOUR {
            return false;
        }
        entry.push_back(now);
        true
    }

    pub fn sam_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.sam_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn splatted_role_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.splatted_role_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn onboarding_reconcile_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.onboarding_reconcile_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn qa_forum_reconcile_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.qa_forum_reconcile_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn goose_lifecycle_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.goose_lifecycle_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn voice_xp_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.voice_xp_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn scheduled_messages_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.scheduled_messages_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn birthday_announce_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.birthday_announce_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn ask_mod_sla_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.ask_mod_sla_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn flag_abuse_lock_for(&self, guild_id: u64) -> Arc<Mutex<()>> {
        self.flag_abuse_locks
            .entry(guild_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Record a corroborating dedup-blocked `/yellow` attempt for velocity escalation.
    /// Enforces a per-user 60-second dedup so one member cannot inflate channel velocity,
    /// and bounds both map keys (1,024) and per-channel entries (32).
    pub fn record_flag_channel_velocity_attempt(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
        now: Instant,
        window: Duration,
    ) -> bool {
        let key = (guild_id, channel_id);
        let max_keep = window.max(Duration::from_secs(60));
        if !self.flag_channel_velocity_attempts.contains_key(&key)
            && self.flag_channel_velocity_attempts.len() >= MAX_FLAG_VELOCITY_CHANNELS
        {
            self.flag_channel_velocity_attempts.retain(|_, q| {
                q.back()
                    .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) < max_keep)
            });
            if self.flag_channel_velocity_attempts.len() >= MAX_FLAG_VELOCITY_CHANNELS {
                let target_len = (MAX_FLAG_VELOCITY_CHANNELS * 3) / 4;
                let to_evict = self
                    .flag_channel_velocity_attempts
                    .len()
                    .saturating_sub(target_len)
                    .max(1);
                let mut candidates: Vec<(Instant, (u64, u64))> = self
                    .flag_channel_velocity_attempts
                    .iter()
                    .map(|e| {
                        let last = e.value().back().map(|(ts, _)| *ts).unwrap_or(now);
                        (last, *e.key())
                    })
                    .collect();
                candidates.sort_by_key(|(ts, _)| *ts);
                for (_, evict_key) in candidates.into_iter().take(to_evict) {
                    self.flag_channel_velocity_attempts.remove(&evict_key);
                }
            }
        }

        let mut entry = self.flag_channel_velocity_attempts.entry(key).or_default();
        while entry
            .front()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) >= max_keep)
        {
            entry.pop_front();
        }
        if entry.iter().any(|(ts, uid)| {
            *uid == user_id && now.saturating_duration_since(*ts) < FLAG_VELOCITY_PER_USER_DEDUP
        }) {
            return false;
        }
        if entry.len() >= MAX_FLAG_VELOCITY_ENTRIES_PER_CHANNEL {
            entry.pop_front();
        }
        entry.push_back((now, user_id));
        true
    }

    /// Return reporter IDs from corroborating dedup-blocked `/yellow` attempts within `window`.
    pub fn recent_flag_channel_velocity_attempts(
        &self,
        guild_id: u64,
        channel_id: u64,
        now: Instant,
        window: Duration,
    ) -> Vec<u64> {
        let Some(mut entry) = self
            .flag_channel_velocity_attempts
            .get_mut(&(guild_id, channel_id))
        else {
            return Vec::new();
        };
        while entry
            .front()
            .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) >= window)
        {
            entry.pop_front();
        }
        entry.iter().map(|(_, uid)| *uid).collect()
    }

    /// Returns `true` if a message XP cooldown for `(guild_id, user_id)` has not yet expired.
    pub fn is_xp_cooldown_active(&self, guild_id: u64, user_id: u64, now: Instant) -> bool {
        self.xp_cooldowns
            .get(&(guild_id, user_id))
            .is_some_and(|exp| *exp > now)
    }

    /// Record a message XP cooldown expiration (`now + duration`), bounded at `MAX_XP_COOLDOWN_ENTRIES`
    /// with lock-free prune throttling so active servers never scan `O(N)` on every write.
    pub fn record_xp_cooldown(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
        duration: Duration,
    ) {
        let key = (guild_id, user_id);
        ensure_bounded_throttled_capacity(
            &self.xp_cooldowns,
            &key,
            &self.xp_cooldowns_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            XP_COOLDOWN_SOFT_PRUNE_THRESHOLD,
            MAX_XP_COOLDOWN_ENTRIES,
            |exp| *exp > now,
            |exp| *exp,
        );
        self.xp_cooldowns.insert(key, now + duration);
    }

    /// Returns `true` if a reaction XP cooldown for `(guild_id, user_id)` has not yet expired.
    pub fn is_xp_reaction_cooldown_active(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
    ) -> bool {
        self.xp_reaction_cooldowns
            .get(&(guild_id, user_id))
            .is_some_and(|exp| *exp > now)
    }

    /// Record a reaction XP cooldown expiration (`now + duration`), bounded at `MAX_XP_COOLDOWN_ENTRIES`
    /// with lock-free prune throttling so active servers never scan `O(N)` on every write.
    pub fn record_xp_reaction_cooldown(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
        duration: Duration,
    ) {
        let key = (guild_id, user_id);
        ensure_bounded_throttled_capacity(
            &self.xp_reaction_cooldowns,
            &key,
            &self.xp_reaction_cooldowns_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            XP_COOLDOWN_SOFT_PRUNE_THRESHOLD,
            MAX_XP_COOLDOWN_ENTRIES,
            |exp| *exp > now,
            |exp| *exp,
        );
        self.xp_reaction_cooldowns.insert(key, now + duration);
    }

    /// Record a waiting-room greeting with bounded hard cap and throttled 7-day TTL pruning.
    pub fn record_waiting_room_greeting(
        &self,
        guild_id: u64,
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        now: Instant,
    ) {
        let key = (guild_id, user_id);
        let ttl = Duration::from_secs(7 * 86_400);
        ensure_bounded_throttled_capacity(
            &self.waiting_room_greetings,
            &key,
            &self.waiting_room_greetings_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            1_000,
            MAX_WAITING_ROOM_GREETING_ENTRIES,
            |(_, _, ts)| now.saturating_duration_since(*ts) < ttl,
            |(_, _, ts)| *ts,
        );
        self.waiting_room_greetings
            .insert(key, (channel_id, message_id, now));
    }

    /// Record a pronoun-removal grace-window DM cooldown with bounded capacity and throttled pruning.
    pub fn record_pronoun_warning_cooldown(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
        cooldown: Duration,
    ) {
        let key = (guild_id, user_id);
        ensure_bounded_throttled_capacity(
            &self.pronoun_warning_cooldowns,
            &key,
            &self.pronoun_warning_cooldowns_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            1_000,
            MAX_USER_COOLDOWN_ENTRIES,
            |ts| now.saturating_duration_since(*ts) < cooldown,
            |ts| *ts,
        );
        self.pronoun_warning_cooldowns.insert(key, now);
    }

    /// Enforce bounded capacity + throttled pruning before inserting into `channel_activity`.
    pub fn ensure_channel_activity_capacity(
        &self,
        channel_id: u64,
        now: Instant,
        window: Duration,
    ) {
        ensure_bounded_throttled_capacity(
            &self.channel_activity,
            &channel_id,
            &self.channel_activity_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            500,
            MAX_CHANNEL_ACTIVITY_ENTRIES,
            |q| {
                q.back()
                    .is_some_and(|(ts, _)| now.saturating_duration_since(*ts) < window)
            },
            |q| q.back().map(|(ts, _)| *ts).unwrap_or(now),
        );
    }

    /// Enforce bounded capacity + throttled pruning before inserting into `busy_notice_cooldowns`.
    pub fn ensure_busy_notice_capacity(&self, channel_id: u64, now: Instant) {
        ensure_bounded_throttled_capacity(
            &self.busy_notice_cooldowns,
            &channel_id,
            &self.busy_notice_cooldowns_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            500,
            MAX_CHANNEL_COOLDOWN_ENTRIES,
            |until| *until > now,
            |until| *until,
        );
    }

    /// Enforce bounded capacity + throttled pruning before inserting into `busy_tomato_channel_cooldowns`.
    pub fn ensure_busy_tomato_channel_capacity(&self, channel_id: u64, now: Instant) {
        ensure_bounded_throttled_capacity(
            &self.busy_tomato_channel_cooldowns,
            &channel_id,
            &self.busy_tomato_channel_cooldowns_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            500,
            MAX_CHANNEL_COOLDOWN_ENTRIES,
            |until| *until > now,
            |until| *until,
        );
    }

    /// Record a Goose footprint channel cooldown with bounded capacity and throttled pruning.
    pub fn record_goose_footprint_cooldown(
        &self,
        channel_id: u64,
        now: Instant,
        cooldown: Duration,
    ) {
        ensure_bounded_throttled_capacity(
            &self.goose_footprint_cooldowns,
            &channel_id,
            &self.goose_footprint_cooldowns_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            500,
            MAX_CHANNEL_COOLDOWN_ENTRIES,
            |ts| now.saturating_duration_since(*ts) < cooldown,
            |ts| *ts,
        );
        self.goose_footprint_cooldowns.insert(channel_id, now);
    }

    /// Record a Goose chat activity dedup entry with bounded capacity and throttled pruning.
    pub fn record_goose_activity_dedup(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
        window: Duration,
    ) {
        let key = (guild_id, user_id);
        ensure_bounded_throttled_capacity(
            &self.goose_activity_dedup,
            &key,
            &self.goose_activity_dedup_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            2_000,
            MAX_USER_COOLDOWN_ENTRIES,
            |ts| now.saturating_duration_since(*ts) < window,
            |ts| *ts,
        );
        self.goose_activity_dedup.insert(key, now);
    }

    /// Record a Tomato message drop cooldown with bounded capacity and throttled pruning.
    pub fn record_tomato_msg_cooldown(
        &self,
        guild_id: u64,
        user_id: u64,
        now: Instant,
        window: Duration,
    ) {
        let key = (guild_id, user_id);
        ensure_bounded_throttled_capacity(
            &self.tomato_msg_cooldowns,
            &key,
            &self.tomato_msg_cooldowns_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            1_000,
            MAX_USER_COOLDOWN_ENTRIES,
            |ts| now.saturating_duration_since(*ts) < window,
            |ts| *ts,
        );
        self.tomato_msg_cooldowns.insert(key, now);
    }

    /// Record a recent bot-initiated ban/unban dedup entry with bounded capacity and throttled pruning.
    pub fn record_recent_bot_ban_event(
        &self,
        guild_id: u64,
        user_id: u64,
        is_ban: bool,
        now: Instant,
        ttl: Duration,
    ) {
        let key = (guild_id, user_id, is_ban);
        ensure_bounded_throttled_capacity(
            &self.recent_bot_ban_events,
            &key,
            &self.recent_bot_ban_events_last_prune,
            DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            256,
            MAX_RECENT_BOT_BAN_ENTRIES,
            |ts| now.saturating_duration_since(*ts) < ttl,
            |ts| *ts,
        );
        self.recent_bot_ban_events.insert(key, now);
    }

    /// Notes that a form has arrived. Returns `false` if the very same one was here before, which
    /// can happen when the connection to Discord drops and then catches up. A form that someone
    /// sends again has a new ID.
    pub(crate) fn is_first_delivery(&self, interaction_id: u64) -> bool {
        let now = Instant::now();
        ensure_bounded_instant_capacity(
            &self.received_forms,
            &interaction_id,
            now,
            FORM_LIFETIME,
            MAX_USER_COOLDOWN_ENTRIES,
        );
        self.received_forms.insert(interaction_id, now).is_none()
    }

    /// Debounce Public Q&A question view increments with a hard entry cap and throttled `retain()`
    /// sweep (at most once per `DEFAULT_MAP_PRUNE_INTERVAL_SECS`) so saturated maps never pay an
    /// `O(4,000)` all-shard lock sweep on every unauthenticated GET request.
    pub fn try_record_public_qa_view(
        &self,
        guild_id: u64,
        question_id: i64,
        viewer_key: String,
        now: Instant,
        window: Duration,
    ) -> bool {
        self.try_record_public_qa_view_at(
            guild_id,
            question_id,
            viewer_key,
            now,
            current_epoch_secs(),
            window,
        )
    }

    /// Deterministic epoch-seconds variant of [`Self::try_record_public_qa_view`] for testing.
    pub fn try_record_public_qa_view_at(
        &self,
        guild_id: u64,
        question_id: i64,
        viewer_key: String,
        now: Instant,
        now_epoch_secs: u64,
        window: Duration,
    ) -> bool {
        let map = &self.public_qa_view_debounce;
        let key = (guild_id, question_id, viewer_key);
        if let Some(prev) = map.get(&key)
            && now.saturating_duration_since(*prev) < window
        {
            return false;
        }
        if !map.contains_key(&key) && map.len() >= PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES {
            if try_acquire_prune_window_at(
                &self.public_qa_view_debounce_last_prune,
                now_epoch_secs,
                DEFAULT_MAP_PRUNE_INTERVAL_SECS,
            ) {
                map.retain(|_, ts| now.saturating_duration_since(*ts) < window);
            }
            if map.len() >= PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES {
                // Saturated under high anonymous rotation: fail fast in O(1) without growing or
                // re-scanning all shards on every unauthenticated GET.
                return false;
            }
        }
        map.insert(key, now);
        true
    }

    /// Cached per-guild XP engine settings (60s TTL, bounded, explicitly invalidated on writes).
    pub async fn xp_settings_cached(&self, guild_id: u64) -> Result<Arc<XpSettingsRow>, XpError> {
        let now = Instant::now();
        if let Some(entry) = self.xp_settings_cache.get(&guild_id) {
            if now.saturating_duration_since(entry.0) < XP_SETTINGS_CACHE_TTL {
                return Ok(Arc::clone(&entry.1));
            }
            drop(entry);
            self.xp_settings_cache.remove_if(&guild_id, |_, (ts, _)| {
                now.saturating_duration_since(*ts) >= XP_SETTINGS_CACHE_TTL
            });
        }
        let fresh = Arc::new(db::xp_ledger::get_xp_settings(&self.pool, guild_id).await?);
        ensure_bounded_throttled_capacity(
            &self.xp_settings_cache,
            &guild_id,
            &self.xp_settings_cache_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            256,
            MAX_GUILD_HOT_CACHE_ENTRIES,
            |(ts, _)| now.saturating_duration_since(*ts) < XP_SETTINGS_CACHE_TTL,
            |(ts, _)| *ts,
        );
        self.xp_settings_cache
            .insert(guild_id, (now, Arc::clone(&fresh)));
        Ok(fresh)
    }

    /// Invalidate cached XP settings for `guild_id` after any settings write.
    pub fn invalidate_xp_settings(&self, guild_id: u64) {
        self.xp_settings_cache.remove(&guild_id);
    }

    /// Cached per-guild XP role multipliers (60s TTL, bounded, explicitly invalidated on writes).
    pub async fn xp_role_multipliers_cached(
        &self,
        guild_id: u64,
    ) -> Result<Arc<Vec<XpRoleMultiplierRow>>, XpError> {
        let now = Instant::now();
        if let Some(entry) = self.xp_role_multipliers_cache.get(&guild_id) {
            if now.saturating_duration_since(entry.0) < XP_ROLE_MULTIPLIERS_CACHE_TTL {
                return Ok(Arc::clone(&entry.1));
            }
            drop(entry);
            self.xp_role_multipliers_cache
                .remove_if(&guild_id, |_, (ts, _)| {
                    now.saturating_duration_since(*ts) >= XP_ROLE_MULTIPLIERS_CACHE_TTL
                });
        }
        let fresh = Arc::new(db::xp_ledger::list_role_multipliers(&self.pool, guild_id).await?);
        ensure_bounded_throttled_capacity(
            &self.xp_role_multipliers_cache,
            &guild_id,
            &self.xp_role_multipliers_cache_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            256,
            MAX_GUILD_HOT_CACHE_ENTRIES,
            |(ts, _)| now.saturating_duration_since(*ts) < XP_ROLE_MULTIPLIERS_CACHE_TTL,
            |(ts, _)| *ts,
        );
        self.xp_role_multipliers_cache
            .insert(guild_id, (now, Arc::clone(&fresh)));
        Ok(fresh)
    }

    /// Invalidate cached XP role multipliers for `guild_id` after any multiplier mutation.
    pub fn invalidate_xp_role_multipliers(&self, guild_id: u64) {
        self.xp_role_multipliers_cache.remove(&guild_id);
    }

    /// Cached per-guild active Goose rampage lookup (30s TTL including `None` idle cache,
    /// explicitly invalidated on spawn/end/feed/extend mutations).
    pub async fn goose_active_rampage_cached(
        &self,
        guild_id: u64,
    ) -> Result<Option<Arc<GooseRampageRow>>, GooseError> {
        let now = Instant::now();
        if let Some(entry) = self.goose_active_rampage_cache.get(&guild_id) {
            if now.saturating_duration_since(entry.0) < GOOSE_ACTIVE_RAMPAGE_CACHE_TTL {
                return Ok(entry.1.clone());
            }
            drop(entry);
            self.goose_active_rampage_cache
                .remove_if(&guild_id, |_, (ts, _)| {
                    now.saturating_duration_since(*ts) >= GOOSE_ACTIVE_RAMPAGE_CACHE_TTL
                });
        }
        let fresh = db::goose::get_active_rampage(&self.pool, guild_id)
            .await?
            .map(Arc::new);
        ensure_bounded_throttled_capacity(
            &self.goose_active_rampage_cache,
            &guild_id,
            &self.goose_active_rampage_cache_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            256,
            MAX_GUILD_HOT_CACHE_ENTRIES,
            |(ts, _)| now.saturating_duration_since(*ts) < GOOSE_ACTIVE_RAMPAGE_CACHE_TTL,
            |(ts, _)| *ts,
        );
        self.goose_active_rampage_cache
            .insert(guild_id, (now, fresh.clone()));
        Ok(fresh)
    }

    /// Invalidate cached active Goose rampage for `guild_id` after spawn/end/feed/extend writes.
    pub fn invalidate_goose_active_rampage(&self, guild_id: u64) {
        self.goose_active_rampage_cache.remove(&guild_id);
    }

    /// Cached per-guild Goose settings (60s TTL, bounded, explicitly invalidated on writes).
    pub async fn goose_settings_cached(
        &self,
        guild_id: u64,
    ) -> Result<Arc<GooseSettingsRow>, GooseError> {
        let now = Instant::now();
        if let Some(entry) = self.goose_settings_cache.get(&guild_id) {
            if now.saturating_duration_since(entry.0) < GOOSE_SETTINGS_CACHE_TTL {
                return Ok(Arc::clone(&entry.1));
            }
            drop(entry);
            self.goose_settings_cache
                .remove_if(&guild_id, |_, (ts, _)| {
                    now.saturating_duration_since(*ts) >= GOOSE_SETTINGS_CACHE_TTL
                });
        }
        let fresh = Arc::new(db::goose::get_settings(&self.pool, guild_id).await?);
        ensure_bounded_throttled_capacity(
            &self.goose_settings_cache,
            &guild_id,
            &self.goose_settings_cache_last_prune,
            XP_COOLDOWN_PRUNE_INTERVAL_SECS,
            256,
            MAX_GUILD_HOT_CACHE_ENTRIES,
            |(ts, _)| now.saturating_duration_since(*ts) < GOOSE_SETTINGS_CACHE_TTL,
            |(ts, _)| *ts,
        );
        self.goose_settings_cache
            .insert(guild_id, (now, Arc::clone(&fresh)));
        Ok(fresh)
    }

    /// Invalidate cached Goose settings for `guild_id` after settings updates.
    pub fn invalidate_goose_settings(&self, guild_id: u64) {
        self.goose_settings_cache.remove(&guild_id);
    }

    /// Purge all guild-keyed in-memory runtime caches, locks, sessions, and cooldowns when the
    /// bot leaves a guild (`GuildDelete`) or reconciles offline removals on `Ready`.
    pub fn cleanup_guild_runtime_state(&self, guild_id: u64) {
        self.whole_member_lists.remove(&guild_id);
        self.guild_config_cache.remove(&guild_id);
        self.xp_settings_cache.remove(&guild_id);
        self.xp_role_multipliers_cache.remove(&guild_id);
        self.goose_active_rampage_cache.remove(&guild_id);
        self.goose_settings_cache.remove(&guild_id);
        self.sam_locks.remove(&guild_id);
        self.splatted_role_locks.remove(&guild_id);
        self.splatted_role_priority_checked
            .retain(|(g, _)| *g != guild_id);
        self.approvals_in_flight.retain(|(g, _)| *g != guild_id);
        self.onboarding_reconcile_locks.remove(&guild_id);
        self.qa_forum_reconcile_locks.remove(&guild_id);
        self.onboarding_in_flight.retain(|(g, _)| *g != guild_id);
        self.xp_cooldowns.retain(|(g, _), _| *g != guild_id);
        self.xp_reaction_cooldowns
            .retain(|(g, _), _| *g != guild_id);
        self.voice_xp_sessions.retain(|(g, _), _| *g != guild_id);
        self.voice_xp_locks.remove(&guild_id);
        self.tomato_msg_cooldowns.retain(|(g, _), _| *g != guild_id);
        self.tomato_targets_in_flight
            .retain(|(g, _)| *g != guild_id);
        self.tomato_target_cooldowns
            .retain(|(g, _), _| *g != guild_id);
        self.tomato_active_duels.retain(|(g, _)| *g != guild_id);
        self.caprese_target_cooldowns
            .retain(|(g, _), _| *g != guild_id);
        self.recent_bot_ban_events
            .retain(|(g, _, _), _| *g != guild_id);
        self.waiting_room_greetings
            .retain(|(g, _), _| *g != guild_id);
        self.pronoun_warning_cooldowns
            .retain(|(g, _), _| *g != guild_id);
        self.share_cooldowns.retain(|(g, _), _| *g != guild_id);
        self.flag_user_cooldowns.retain(|(g, _), _| *g != guild_id);
        self.flag_channel_cooldowns
            .retain(|(g, _), _| *g != guild_id);
        self.flag_abuse_locks.remove(&guild_id);
        self.flag_channel_velocity_attempts
            .retain(|(g, _), _| *g != guild_id);
        self.qa_vote_flips.retain(|(g, _, _, _), _| *g != guild_id);
        self.automod_spam_windows.retain(|(g, _), _| *g != guild_id);
        self.goose_activity_dedup.retain(|(g, _), _| *g != guild_id);
        self.goose_lifecycle_locks.remove(&guild_id);
        self.scheduled_messages_locks.remove(&guild_id);
        self.birthday_announce_locks.remove(&guild_id);
        self.ask_mod_sla_locks.remove(&guild_id);
        self.donation_live_sync_cooldowns.remove(&guild_id);
        self.invalid_webhook_signatures.remove(&guild_id);
        self.bot_nickname_rate_limits.remove(&guild_id.to_string());
        let step_up_prefix = format!("{guild_id}:");
        self.step_up_rate_limits
            .retain(|k, _| !k.starts_with(&step_up_prefix));
        self.recent_bot_nicknames.remove(&guild_id);
        self.public_qa_view_debounce
            .retain(|(g, _, _), _| *g != guild_id);
        self.member_not_found_cache
            .retain(|(g, _), _| *g != guild_id);
    }

    /// Purge channel-keyed in-memory runtime caches and cooldowns belonging to a departed guild
    /// while preserving existing channel-ID map key types for cross-module callers.
    pub fn cleanup_guild_channel_runtime_state(&self, channel_ids: &[u64]) {
        for &channel_id in channel_ids {
            self.caprese_active_channels.remove(&channel_id);
            self.caprese_channel_cooldowns.remove(&channel_id);
            self.channel_activity.remove(&channel_id);
            self.busy_notice_cooldowns.remove(&channel_id);
            self.busy_tomato_channel_cooldowns.remove(&channel_id);
            self.goose_footprint_cooldowns.remove(&channel_id);
        }
    }

    /// Returns `true` if `guild_id` passes `ALLOWED_GUILD_IDS` (or if allowlist is empty).
    pub fn is_guild_allowed(&self, guild_id: u64) -> bool {
        self.config.is_guild_allowed(guild_id)
    }

    /// Returns `true` when `guild_id` corresponds to a known server on this instance:
    /// either the configured env primary guild (`AppConfig.guild_id`), currently present in the
    /// live Discord gateway cache, or registered in PostgreSQL `guilds`.
    pub async fn is_known_guild(&self, guild_id: u64) -> sqlx::Result<bool> {
        if self.config.guild_id == Some(guild_id) {
            return Ok(true);
        }
        if self
            .discord_handle()
            .await
            .is_some_and(|h| h.cache.guild(GuildId::new(guild_id)).is_some())
        {
            return Ok(true);
        }
        db::guilds::guild_exists(&self.pool, guild_id).await
    }

    /// Resolve per-guild configuration from cache or PostgreSQL (never bleeds `.env` IDs into non-primary servers).
    /// Unknown/nonexistent guilds are resolved safely on demand without being inserted into `guild_config_cache`.
    /// Settings that can't be read are an error here. [`guild_config`](Self::guild_config) treats
    /// everything optional as switched off then, which is the safe choice before doing something,
    /// but wrong for anything that tells people what is there.
    pub async fn try_guild_config(&self, guild_id: u64) -> sqlx::Result<Arc<ResolvedGuildConfig>> {
        let now = Instant::now();
        if let Some(entry) = self.guild_config_cache.get(&guild_id) {
            if now.saturating_duration_since(entry.0) < GUILD_CONFIG_CACHE_TTL {
                return Ok(Arc::clone(&entry.1));
            }
            drop(entry);
            self.guild_config_cache.remove_if(&guild_id, |_, (ts, _)| {
                now.saturating_duration_since(*ts) >= GUILD_CONFIG_CACHE_TTL
            });
        }

        let (resolved, exists_in_db_or_env) =
            db::guilds::load_resolved_guild_config_with_existence(
                &self.pool,
                &self.config,
                guild_id,
            )
            .await?;
        let arc = Arc::new(resolved);
        let is_known = exists_in_db_or_env
            || self
                .discord_handle()
                .await
                .is_some_and(|h| h.cache.guild(GuildId::new(guild_id)).is_some());
        if is_known {
            ensure_bounded_guild_config_capacity(
                &self.guild_config_cache,
                guild_id,
                now,
                GUILD_CONFIG_CACHE_TTL,
                MAX_GUILD_CONFIG_CACHE_ENTRIES,
            );
            self.guild_config_cache
                .insert(guild_id, (now, Arc::clone(&arc)));
        }
        Ok(arc)
    }

    /// Like [`try_guild_config`](Self::try_guild_config), but always gives an answer: if the settings
    /// can't be read, everything optional counts as switched off.
    pub async fn guild_config(&self, guild_id: u64) -> Arc<ResolvedGuildConfig> {
        match self.try_guild_config(guild_id).await {
            Ok(config) => config,
            Err(err) => {
                warn!(guild_id, error = %err, "Failed to load resolved guild config; falling back to safe defaults");
                let is_env_primary = self.config.guild_id == Some(guild_id);
                Arc::new(ResolvedGuildConfig {
                    guild_id,
                    guild_name: None,
                    icon_hash: None,
                    is_active: true,
                    is_primary: is_env_primary,
                    setup_completed_at: None,
                    network_id: None,
                    network_slug: None,
                    network_name: None,
                    tomato_scope_key: db::networks::guild_scope_key(guild_id),
                    privacy_scope_key: db::networks::guild_scope_key(guild_id),
                    share_tomato_economy: false,
                    share_privacy_preferences: false,
                    share_givebutter_supporters: is_env_primary,
                    bot_nickname: None,
                    approval_enabled: false,
                    approval_waiting_room_channel_id: if is_env_primary {
                        self.config.approval_waiting_room_channel_id
                    } else {
                        None
                    },
                    approval_unapproved_role_id: if is_env_primary {
                        self.config.approval_unapproved_role_id
                    } else {
                        None
                    },
                    approval_member_role_id: if is_env_primary {
                        self.config.approval_member_role_id
                    } else {
                        None
                    },
                    pronoun_regex: if is_env_primary {
                        self.config.pronoun_regex.clone()
                    } else {
                        crate::config::DEFAULT_PRONOUN_REGEX.to_string()
                    },
                    pronoun_format_hint: None,
                    welcome_wagon_enabled: false,
                    welcome_wagon_role_id: if is_env_primary {
                        self.config.welcome_wagon_role_id
                    } else {
                        None
                    },
                    welcome_new_in_town_role_id: if is_env_primary {
                        self.config.welcome_new_in_town_role_id
                    } else {
                        None
                    },
                    welcome_wagon_report_channel_id: if is_env_primary {
                        self.config.welcome_wagon_report_channel_id
                    } else {
                        None
                    },
                    welcome_celebration_channel_id: None,
                    welcome_graduation_threshold: if is_env_primary {
                        self.config.welcome_graduation_threshold
                    } else {
                        50
                    },
                    flag_moderator_role_ids: if is_env_primary {
                        self.config.flag_moderator_role_ids.clone()
                    } else {
                        std::collections::HashSet::new()
                    },
                    flag_notify_user_ids: if is_env_primary {
                        self.config.flag_notify_user_ids.clone()
                    } else {
                        Vec::new()
                    },
                    mod_log_channel_id: if is_env_primary {
                        self.config.mod_log_channel_id
                    } else {
                        None
                    },
                    flag_alert_channel_id: if is_env_primary {
                        self.config.flag_alert_channel_id
                    } else {
                        None
                    },
                    level_up_channel_id: None,
                    level_up_announcements: is_env_primary,
                    level_up_overflow_only: false,
                    sam_excluded_channel_ids: std::collections::HashSet::new(),
                    sam_excluded_category_ids: std::collections::HashSet::new(),
                    sam_report_channel_id: None,
                    sam_digest_cadence: "off".to_string(),
                    xp_excluded_channel_ids: std::collections::HashSet::new(),
                    xp_excluded_category_ids: std::collections::HashSet::new(),
                    tomato_splatted_role_id: None,
                    tomato_splatted_role_enabled: is_env_primary,
                    tomato_splatted_role_disabled: !is_env_primary,
                    tomato_chat_drops_enabled: is_env_primary,
                    busy_mode: "balanced".to_string(),
                    busy_exempt_channel_ids: std::collections::HashSet::new(),
                    busy_exempt_category_ids: std::collections::HashSet::new(),
                    onboarding_mode: "existing_server".to_string(),
                    approval_existing_member_policy: "new_joins_only".to_string(),
                    approval_grandfathered_before: None,
                    restricted_role_ids: std::collections::HashSet::new(),
                    tomato_enabled: is_env_primary,
                    sam_enabled: is_env_primary,
                    organization_name: None,
                    // Suppress live side effects until the guild configuration is available.
                    rehearsal_mode: true,
                    rehearsal_started_at: None,
                    rehearsal_ended_at: None,
                })
            }
        }
    }

    pub fn invalidate_guild_config(&self, guild_id: u64) {
        self.guild_config_cache.remove(&guild_id);
    }

    pub fn invalidate_all_guild_configs(&self) {
        self.guild_config_cache.clear();
    }

    pub async fn tomato_scope_key(&self, guild_id: u64) -> String {
        self.guild_config(guild_id).await.tomato_scope_key.clone()
    }

    pub async fn privacy_scope_key(&self, guild_id: u64) -> String {
        self.guild_config(guild_id).await.privacy_scope_key.clone()
    }

    /// Fail-closed GDPR privacy restriction check for a member in `guild_id`.
    /// Uses the cached `privacy_scope_key` on a fresh cache hit; on cache miss, delegates directly
    /// to `is_restricted_for_guild_fail_closed` so transient DB errors ALWAYS fail closed (`true`)
    /// rather than silently falling back to `guild:<id>` for a networked server.
    pub async fn is_privacy_restricted(
        &self,
        guild_id: u64,
        user_id: u64,
        restriction_type: &str,
    ) -> bool {
        let now = Instant::now();
        if let Some(entry) = self.guild_config_cache.get(&guild_id)
            && now.saturating_duration_since(entry.0) < GUILD_CONFIG_CACHE_TTL
        {
            let scope_key = entry.1.privacy_scope_key.clone();
            drop(entry);
            return db::privacy::is_restricted_fail_closed(
                &self.pool,
                &scope_key,
                user_id,
                restriction_type,
            )
            .await;
        }

        db::privacy::is_restricted_for_guild_fail_closed(
            &self.pool,
            guild_id,
            user_id,
            restriction_type,
        )
        .await
    }

    /// Resolve the primary guild ID (DB `guilds.is_primary` -> `.env` `PRIMARY_GUILD_ID`/`GUILD_ID` -> first active guild).
    pub async fn primary_guild_id(&self) -> Option<u64> {
        if let Ok(Some(gid)) = db::guilds::get_primary_guild_id(&self.pool).await
            && self.is_guild_allowed(gid)
        {
            return Some(gid);
        }
        if let Some(gid) = self.config.guild_id
            && self.is_guild_allowed(gid)
        {
            return Some(gid);
        }
        self.active_guild_ids().await.into_iter().next()
    }

    /// List all currently active & allowed guild IDs (union of active DB guilds + live Discord cache),
    /// ordered with the primary guild first. Never re-inserts `config.guild_id` if PostgreSQL has
    /// explicitly marked it inactive (`is_active = FALSE`); only falls back to `config.guild_id`
    /// when the DB query fails or the guild has not yet been registered in `guilds`.
    pub async fn active_guild_ids(&self) -> Vec<u64> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();

        let db_active_res = db::guilds::list_active_guild_ids(&self.pool).await;
        if let Ok(ref db_ids) = db_active_res {
            for &raw in db_ids {
                if self.is_guild_allowed(raw) && seen.insert(raw) {
                    out.push(raw);
                }
            }
        }
        if let Some(handle) = self.discord_handle().await {
            for gid in handle.cache.guilds() {
                let raw = gid.get();
                if self.is_guild_allowed(raw) && seen.insert(raw) {
                    out.push(raw);
                }
            }
        }

        if out.is_empty()
            && let Some(env_gid) = self.config.guild_id
            && self.is_guild_allowed(env_gid)
        {
            let explicitly_inactive = match db_active_res {
                Ok(_) => matches!(
                    db::guilds::get_guild(&self.pool, env_gid).await,
                    Ok(Some(row)) if !row.is_active
                ),
                Err(_) => false,
            };
            if !explicitly_inactive && seen.insert(env_gid) {
                out.push(env_gid);
            }
        }

        out
    }

    /// Clone the active Discord handle while dropping the `RwLockReadGuard` immediately.
    pub async fn discord_handle(&self) -> Option<DiscordHandle> {
        self.discord.read().await.clone()
    }

    /// Whether the bot knows everyone in this server. Discord sends the member list in pieces after
    /// the bot has connected, and until the last one is in, nobody can be said to be missing.
    pub fn has_whole_member_list(&self, guild_id: u64) -> bool {
        self.whole_member_lists.contains(&guild_id)
    }

    pub fn set_whole_member_list(&self, guild_id: u64, is_whole: bool) {
        if is_whole {
            self.whole_member_lists.insert(guild_id);
        } else {
            self.whole_member_lists.remove(&guild_id);
        }
    }

    pub async fn mark_bot_ready(&self, bot_tag: String, bot_id: u64, handle: DiscordHandle) {
        {
            let mut discord = self.discord.write().await;
            *discord = Some(handle);
        }
        let mut status = self.runtime.write().await;
        status.logged_in = true;
        status.bot_tag = Some(bot_tag);
        status.bot_id = Some(bot_id.to_string());
        status.last_error = None;
    }

    pub async fn mark_bot_error(&self, err: impl Into<String>) {
        {
            let mut discord = self.discord.write().await;
            *discord = None;
        }
        let mut status = self.runtime.write().await;
        status.logged_in = false;
        status.last_error = Some(err.into());
    }

    pub async fn mark_bot_offline(&self) {
        {
            let mut discord = self.discord.write().await;
            *discord = None;
        }
        let mut status = self.runtime.write().await;
        status.logged_in = false;
    }

    /// Record a message timestamp for `(guild_id, user_id)` and return the count of messages sent
    /// within the past `window_secs` seconds (retaining up to 5 minutes of history, bounded capacity).
    pub fn record_automod_spam_sample(
        &self,
        guild_id: u64,
        user_id: u64,
        window_secs: u64,
    ) -> usize {
        let now = Instant::now();
        let max_keep = Duration::from_secs(300);
        let window = Duration::from_secs(window_secs.clamp(1, 300));
        let key = (guild_id, user_id);
        ensure_bounded_deque_capacity(
            &self.automod_spam_windows,
            &key,
            now,
            max_keep,
            MAX_AUTOMOD_SPAM_KEYS,
            0,
        );
        let mut entry = self.automod_spam_windows.entry(key).or_default();
        while entry
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > max_keep)
        {
            entry.pop_front();
        }
        entry.push_back(now);
        if entry.len() > 200 {
            entry.pop_front();
        }
        entry
            .iter()
            .filter(|t| now.saturating_duration_since(**t) <= window)
            .count()
    }
}

fn derive_cookie_key(secret: Option<&str>) -> Key {
    match secret {
        Some(s) if !s.is_empty() => {
            if s.len() < 32 {
                warn!(
                    "SESSION_SECRET is shorter than 32 bytes; generate a strong secret (e.g. `openssl rand -hex 64`) for production."
                );
            }
            // Derive a uniform 64-byte signing/encryption key via SHA-512 with domain separation.
            let mut hasher = Sha512::new();
            hasher.update(b"wlm-discord-bot:cookie-key:v1:");
            hasher.update(s.as_bytes());
            let digest = hasher.finalize();
            Key::from(&digest[..])
        }
        _ => Key::generate(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_deque_eviction_caps_size_and_keeps_active_offenders() {
        let map: DashMap<String, VecDeque<Instant>> = DashMap::new();
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        let max_entries = 16;

        // Seed 1 offender at the rate limit threshold (3 hits)
        let mut offender_q = VecDeque::new();
        offender_q.push_back(now);
        offender_q.push_back(now);
        offender_q.push_back(now);
        map.insert("offender".to_string(), offender_q);

        // Flood with 40 single-hit spoofed keys
        for i in 0..40 {
            let key = format!("spoof-{i}");
            ensure_bounded_deque_capacity(&map, &key, now, window, max_entries, 3);
            let mut q = VecDeque::new();
            q.push_back(now);
            map.insert(key, q);
            assert!(map.len() <= max_entries);
        }

        // The actively rate-limited offender was NOT evicted by spoofed probes.
        assert!(map.contains_key("offender"));
    }

    #[test]
    fn bounded_guild_config_cache_evicts_expired_then_oldest_entries() {
        let map: DashMap<u64, (Instant, Arc<ResolvedGuildConfig>)> = DashMap::new();
        let base = Instant::now();
        let ttl = Duration::from_secs(60);
        let max_entries = 8;

        let make_cfg = |gid: u64| {
            Arc::new(ResolvedGuildConfig {
                guild_id: gid,
                guild_name: None,
                icon_hash: None,
                is_active: true,
                is_primary: false,
                setup_completed_at: None,
                network_id: None,
                network_slug: None,
                network_name: None,
                tomato_scope_key: format!("guild:{gid}"),
                privacy_scope_key: format!("guild:{gid}"),
                share_tomato_economy: false,
                share_privacy_preferences: false,
                share_givebutter_supporters: false,
                bot_nickname: None,
                approval_enabled: false,
                approval_waiting_room_channel_id: None,
                approval_unapproved_role_id: None,
                approval_member_role_id: None,
                pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
                pronoun_format_hint: None,
                welcome_wagon_enabled: false,
                welcome_wagon_role_id: None,
                welcome_new_in_town_role_id: None,
                welcome_wagon_report_channel_id: None,
                welcome_celebration_channel_id: None,
                welcome_graduation_threshold: 50,
                flag_moderator_role_ids: std::collections::HashSet::new(),
                flag_notify_user_ids: Vec::new(),
                mod_log_channel_id: None,
                flag_alert_channel_id: None,
                level_up_channel_id: None,
                level_up_announcements: false,
                level_up_overflow_only: false,
                sam_excluded_channel_ids: std::collections::HashSet::new(),
                sam_excluded_category_ids: std::collections::HashSet::new(),
                sam_report_channel_id: None,
                sam_digest_cadence: "off".to_string(),
                xp_excluded_channel_ids: std::collections::HashSet::new(),
                xp_excluded_category_ids: std::collections::HashSet::new(),
                tomato_splatted_role_id: None,
                tomato_splatted_role_enabled: false,
                tomato_splatted_role_disabled: true,
                tomato_chat_drops_enabled: false,
                busy_mode: "balanced".to_string(),
                busy_exempt_channel_ids: std::collections::HashSet::new(),
                busy_exempt_category_ids: std::collections::HashSet::new(),
                ..ResolvedGuildConfig::default()
            })
        };

        // 1. Fill to capacity: 4 old entries at `base` and 4 fresh entries at `base + 50s`.
        for gid in 1..=4 {
            map.insert(gid, (base, make_cfg(gid)));
        }
        for gid in 5..=8 {
            map.insert(gid, (base + Duration::from_secs(50), make_cfg(gid)));
        }

        // At `base + 70s`, entries 1..=4 are TTL-expired while 5..=8 are still valid.
        let t_expire = base + Duration::from_secs(70);
        ensure_bounded_guild_config_capacity(&map, 9, t_expire, ttl, max_entries);
        map.insert(9, (t_expire, make_cfg(9)));
        for expired_gid in 1..=4 {
            assert!(!map.contains_key(&expired_gid));
        }
        for fresh_gid in 5..=9 {
            assert!(map.contains_key(&fresh_gid));
        }

        // 2. Flood beyond capacity with all fresh entries: must evict oldest and stay <= max_entries.
        for offset in 10..=30u64 {
            let ts = t_expire + Duration::from_millis(offset);
            ensure_bounded_guild_config_capacity(&map, offset, ts, ttl, max_entries);
            map.insert(offset, (ts, make_cfg(offset)));
            assert!(map.len() <= max_entries);
        }
        assert!(map.contains_key(&30));
        assert!(!map.contains_key(&5));
    }
}
