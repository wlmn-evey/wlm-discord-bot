use std::collections::VecDeque;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum_extra::extract::cookie::Key;
use chrono::{DateTime, Utc};
use dashmap::{DashMap, DashSet};
use serde::Serialize;
use serenity::cache::Cache;
use serenity::http::Http;
use sha2::{Digest, Sha512};
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::config::AppConfig;

const MAX_RATE_LIMIT_KEYS: usize = 4_096;
const MAX_AUTOMOD_SPAM_KEYS: usize = 8_192;
const MAX_INVALID_WEBHOOK_SIG_EVENTS_PER_GUILD: usize = 10_000;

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

pub type QaVoteFlipKey = (u64, &'static str, i64);

#[derive(Debug, Clone)]
pub struct VoiceXpSession {
    pub channel_id: u64,
    pub started_at_utc: DateTime<Utc>,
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
    /// Prevents overlapping SAM channel appraisals & DB snapshot races.
    pub sam_lock: Arc<Mutex<()>>,
    /// Prevents concurrent admin PostgreSQL snapshot backups.
    pub backup_lock: Arc<Mutex<()>>,
    /// Serializes one-time auto-creation and positioning of the cosmetic `🍅 Splatted` Discord role.
    pub splatted_role_lock: Arc<Mutex<()>>,
    /// Tracks `🍅 Splatted` role IDs whose hierarchy position has already been checked this run.
    pub splatted_role_priority_checked: Arc<DashSet<u64>>,
    /// Deduplicates concurrent member approvals triggered by button + `GUILD_MEMBER_UPDATE`.
    pub approvals_in_flight: Arc<DashSet<u64>>,
    /// Serializes missed-join onboarding reconciliation sweeps across startup, resume, and periodic ticks.
    pub onboarding_reconcile_lock: Arc<Mutex<()>>,
    /// Serializes Q&A Forum reply catch-up sweeps across startup, resume, periodic ticks, and dashboard sync.
    pub qa_forum_reconcile_lock: Arc<Mutex<()>>,
    /// Deduplicates concurrent waiting-room onboarding triggered by live joins and reconciliation sweeps.
    pub onboarding_in_flight: Arc<DashSet<u64>>,
    /// Fast-path in-memory cooldowns to avoid unnecessary database writes on message spam.
    pub xp_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Fast-path in-memory cooldowns for reaction XP awards.
    pub xp_reaction_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Active eligible voice sessions keyed by `(guild_id, user_id)` for interval-based Voice XP.
    pub voice_xp_sessions: Arc<DashMap<(u64, u64), VoiceXpSession>>,
    /// Serializes periodic voice XP settlement ticks against voice-state updates.
    pub voice_xp_tick_lock: Arc<Mutex<()>>,
    pub tomato_msg_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Prevents overlapping incoming tomatoes aimed at the same target simultaneously.
    pub tomato_targets_in_flight: Arc<DashSet<u64>>,
    /// Brief splat immunity per target after getting hit (waived on voluntary Throw Back volleys).
    pub tomato_target_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Prevents a player from participating in multiple simultaneous `/tomato-duel` matches.
    pub tomato_active_duels: Arc<DashSet<u64>>,
    /// Per-target cooldown preventing back-to-back Caprese splat combos on the same member.
    pub caprese_target_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Ensures at most one `/caprese` Kitchen Rush runs per channel at a time.
    pub caprese_active_channels: Arc<DashSet<u64>>,
    /// Per-channel cooldown between `/caprese` Kitchen Rush rounds.
    pub caprese_channel_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Tracks recent bot-initiated bans/unbans `(guild_id, user_id, is_ban)` so native audit-log
    /// listeners never duplicate `/ban` or `/unban` entries.
    pub recent_bot_ban_events: Arc<DashMap<(u64, u64, bool), Instant>>,
    /// Tracks waiting-room join greeting `(channel_id, message_id, posted_at)` per user so
    /// approval, leaves, or bans can tidy up their old waiting-room card automatically.
    pub waiting_room_greetings: Arc<DashMap<u64, (u64, u64, Instant)>>,
    /// Rate-limits proactive grace-window DMs when an approved member removes their pronouns.
    pub pronoun_warning_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Rolling 60-second human message window `(timestamp, author_id)` per channel for busy-awareness.
    pub channel_activity: Arc<DashMap<u64, VecDeque<(Instant, u64)>>>,
    /// Per-channel cooldown throttling passive 1-line celebrations in busy channels.
    pub busy_notice_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Per-channel breather between `/tomato` throws while a channel is very busy.
    pub busy_tomato_channel_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Per-user cooldown for clicking `📢 Share in Chat` from private info cards.
    pub share_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Sliding 1-hour window of Q&A vote direction flips per `(voter_id, target_type, target_id)`.
    pub qa_vote_flips: Arc<DashMap<QaVoteFlipKey, VecDeque<Instant>>>,
    /// Sliding 1-hour window of public DSR submissions per client key (3/hour limit).
    pub public_dsr_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-(guild_id, user_id) recent message timestamps for Automod `spam_rate` detection.
    pub automod_spam_windows: Arc<DashMap<(u64, u64), VecDeque<Instant>>>,
    /// Per-(guild_id, user_id) 5-minute dedup window for Goose activity recharge tracking.
    pub goose_activity_dedup: Arc<DashMap<(u64, u64), Instant>>,
    /// Per-channel 60-second cooldown for subtle `🪿` Goose footprint reactions.
    pub goose_footprint_cooldowns: Arc<DashMap<u64, Instant>>,
    /// Serializes concurrent Goose rampage lifecycle ticks and force-end transitions.
    pub goose_lifecycle_lock: Arc<Mutex<()>>,
    /// Serializes Givebutter donation reconciliation sweeps (hourly worker, webhook catch-up, manual admin runs).
    pub donation_reconcile_lock: Arc<Mutex<()>>,
    /// Serializes 1-minute scheduled announcement delivery sweeps.
    pub scheduled_messages_lock: Arc<Mutex<()>>,
    /// Serializes daily timezone-aware birthday announcement sweeps.
    pub birthday_announce_lock: Arc<Mutex<()>>,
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
            sam_lock: Arc::new(Mutex::new(())),
            backup_lock: Arc::new(Mutex::new(())),
            splatted_role_lock: Arc::new(Mutex::new(())),
            splatted_role_priority_checked: Arc::new(DashSet::new()),
            approvals_in_flight: Arc::new(DashSet::new()),
            onboarding_reconcile_lock: Arc::new(Mutex::new(())),
            qa_forum_reconcile_lock: Arc::new(Mutex::new(())),
            onboarding_in_flight: Arc::new(DashSet::new()),
            xp_cooldowns: Arc::new(DashMap::new()),
            xp_reaction_cooldowns: Arc::new(DashMap::new()),
            voice_xp_sessions: Arc::new(DashMap::new()),
            voice_xp_tick_lock: Arc::new(Mutex::new(())),
            tomato_msg_cooldowns: Arc::new(DashMap::new()),
            tomato_targets_in_flight: Arc::new(DashSet::new()),
            tomato_target_cooldowns: Arc::new(DashMap::new()),
            tomato_active_duels: Arc::new(DashSet::new()),
            caprese_target_cooldowns: Arc::new(DashMap::new()),
            caprese_active_channels: Arc::new(DashSet::new()),
            caprese_channel_cooldowns: Arc::new(DashMap::new()),
            recent_bot_ban_events: Arc::new(DashMap::new()),
            waiting_room_greetings: Arc::new(DashMap::new()),
            pronoun_warning_cooldowns: Arc::new(DashMap::new()),
            channel_activity: Arc::new(DashMap::new()),
            busy_notice_cooldowns: Arc::new(DashMap::new()),
            busy_tomato_channel_cooldowns: Arc::new(DashMap::new()),
            share_cooldowns: Arc::new(DashMap::new()),
            qa_vote_flips: Arc::new(DashMap::new()),
            public_dsr_rate_limits: Arc::new(DashMap::new()),
            automod_spam_windows: Arc::new(DashMap::new()),
            goose_activity_dedup: Arc::new(DashMap::new()),
            goose_footprint_cooldowns: Arc::new(DashMap::new()),
            goose_lifecycle_lock: Arc::new(Mutex::new(())),
            donation_reconcile_lock: Arc::new(Mutex::new(())),
            scheduled_messages_lock: Arc::new(Mutex::new(())),
            birthday_announce_lock: Arc::new(Mutex::new(())),
            donation_claim_rate_limits: Arc::new(DashMap::new()),
            donation_live_sync_cooldowns: Arc::new(DashMap::new()),
            oauth_rate_limits: Arc::new(DashMap::new()),
            webhook_rate_limits: Arc::new(DashMap::new()),
            rate_limit_audit_cooldowns: Arc::new(DashMap::new()),
            invalid_webhook_signatures: Arc::new(DashMap::new()),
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
    /// `(voter, target)` within a rolling 1-hour window). Records the flip when allowed.
    pub fn check_qa_vote_flip_allowed(
        &self,
        voter_id: u64,
        target_type: &'static str,
        target_id: i64,
    ) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        let key = (voter_id, target_type, target_id);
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

    /// Clone the active Discord handle while dropping the `RwLockReadGuard` immediately.
    pub async fn discord_handle(&self) -> Option<DiscordHandle> {
        self.discord.read().await.clone()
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
}
