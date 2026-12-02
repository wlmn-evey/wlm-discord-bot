use std::collections::VecDeque;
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
    /// Per-(member_id, action) rolling 1-hour rate limits for self-service donation claim requests & verifications.
    pub donation_claim_rate_limits: Arc<DashMap<String, VecDeque<Instant>>>,
    /// Per-guild cooldown preventing repeated on-demand Givebutter API syncs during claim bursts.
    pub donation_live_sync_cooldowns: Arc<DashMap<u64, Instant>>,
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
            donation_claim_rate_limits: Arc::new(DashMap::new()),
            donation_live_sync_cooldowns: Arc::new(DashMap::new()),
        }
    }

    /// Enforce per-key rolling 1-hour rate limit for self-service donation claim requests/verifications.
    pub fn check_donation_claim_rate_limit(
        &self,
        key: &str,
        max_per_hour: usize,
    ) -> Result<(), u64> {
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        if self.donation_claim_rate_limits.len() > 2_000 {
            self.donation_claim_rate_limits.retain(|_, q| {
                q.back()
                    .is_some_and(|ts| now.saturating_duration_since(*ts) < window)
            });
        }
        let mut entry = self
            .donation_claim_rate_limits
            .entry(key.to_string())
            .or_default();
        while let Some(front) = entry.front() {
            if now.saturating_duration_since(*front) >= window {
                entry.pop_front();
            } else {
                break;
            }
        }
        if entry.len() >= max_per_hour {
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

    /// Enforce per-client public DSR submission rate limit (max 3 requests per rolling hour).
    pub fn check_public_dsr_rate_limit(&self, client_key: &str) -> bool {
        const MAX_PER_HOUR: usize = 3;
        let now = Instant::now();
        let window = Duration::from_secs(3600);
        if self.public_dsr_rate_limits.len() > 2_000 {
            self.public_dsr_rate_limits.retain(|_, q| {
                q.back()
                    .is_some_and(|ts| now.saturating_duration_since(*ts) < window)
            });
        }
        let mut entry = self
            .public_dsr_rate_limits
            .entry(client_key.to_string())
            .or_default();
        while let Some(front) = entry.front() {
            if now.saturating_duration_since(*front) >= window {
                entry.pop_front();
            } else {
                break;
            }
        }
        if entry.len() >= MAX_PER_HOUR {
            return false;
        }
        entry.push_back(now);
        true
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
        if self.qa_vote_flips.len() > 2_000 {
            self.qa_vote_flips.retain(|_, q| {
                q.back()
                    .is_some_and(|ts| now.saturating_duration_since(*ts) < window)
            });
        }
        let mut entry = self
            .qa_vote_flips
            .entry((voter_id, target_type, target_id))
            .or_default();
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
    /// within the past `window_secs` seconds (retaining up to 5 minutes of history).
    pub fn record_automod_spam_sample(
        &self,
        guild_id: u64,
        user_id: u64,
        window_secs: u64,
    ) -> usize {
        let now = Instant::now();
        let max_keep = Duration::from_secs(300);
        let window = Duration::from_secs(window_secs.clamp(1, 300));
        let mut entry = self
            .automod_spam_windows
            .entry((guild_id, user_id))
            .or_default();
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
