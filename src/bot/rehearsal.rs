//! Runtime helpers for **Rehearsal Mode** (Quiet Observation Shadow Log & diagnostics).
//!
//! All bot handlers use this module when `gcfg.rehearsal_mode == true` so automated paths
//! record accurate, bounded, best-effort "would-have-done" shadow events while performing
//! zero live Discord mutations, DMs, or channel posts.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use sqlx::PgPool;
use tracing::warn;

use crate::db::rehearsal::{self, NewShadowEvent};
use crate::state::AppState;

// ── DB-constrained Shadow Event Severities (`0031_rehearsal_mode.sql`) ────────

pub const SEVERITY_INFO: &str = "info";
pub const SEVERITY_ACTION: &str = "action";
pub const SEVERITY_WARNING: &str = "warning";
pub const SEVERITY_CIRCUIT_BREAKER: &str = "circuit_breaker";

// ── Shadow Event Types ────────────────────────────────────────────────────────

pub const EVENT_MEMBER_JOIN: &str = "member_join";
pub const EVENT_NICKNAME_UPDATE: &str = "nickname_update";
pub const EVENT_PRONOUN_ENFORCEMENT: &str = "pronoun_enforcement";
pub const EVENT_MISSED_JOIN_RECONCILE: &str = "missed_join_reconcile";
pub const EVENT_WELCOME_CHECKIN: &str = "welcome_checkin";
pub const EVENT_WELCOME_GRADUATION: &str = "welcome_graduation";
pub const EVENT_AUTOMOD_TRIGGER: &str = "automod_trigger";
pub const EVENT_LEVEL_UP: &str = "level_up";
pub const EVENT_SUPPORTER_GRANT: &str = "supporter_grant";
pub const EVENT_COMMAND_ACCESS: &str = "command_access";

/// Maximum per-member sample shadow events recorded for a single batch sweep
/// (Pronoun Enforcement or Missed-Join Reconciliation).
pub const MAX_SWEEP_SAMPLE_EVENTS: usize = 10;

/// Default debounce window (seconds) for high-frequency per-message triggers
/// (`automod_trigger`, `level_up`, `nickname_update`) so active communities do not
/// flood the Shadow Log with identical duplicate rows.
pub const DEFAULT_NOISY_DEBOUNCE_SECS: u64 = 45;

/// Bounded capacity of the in-memory shadow debounce cache.
const MAX_DEBOUNCE_ENTRIES: usize = 4_096;

/// Default retention window used when pruning stale debounce entries on capacity pressure.
const DEBOUNCE_PRUNE_AGE: Duration = Duration::from_secs(30 * 60);

/// Composite key `(guild_id, event_type, actor_user_id)` for per-actor/event shadow debouncing.
pub type ShadowDebounceKey = (u64, String, Option<u64>);

/// Lightweight, bounded in-memory debounce tracker preventing repetitive shadow event floods.
pub struct ShadowDebounceCache {
    entries: DashMap<ShadowDebounceKey, Instant>,
    max_entries: usize,
}

impl ShadowDebounceCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_entries: max_entries.max(1),
        }
    }

    /// Returns `true` if the event should be recorded at `now` (and records `now` as the latest
    /// emission timestamp), or `false` if an identical `(guild_id, event_type, actor_user_id)`
    /// was already emitted within `window`.
    pub fn check_and_record(
        &self,
        guild_id: u64,
        event_type: &str,
        actor_user_id: Option<u64>,
        now: Instant,
        window: Duration,
    ) -> bool {
        if window.is_zero() {
            return true;
        }
        let key = (guild_id, event_type.to_string(), actor_user_id);
        if let Some(prev) = self.entries.get(&key)
            && now.saturating_duration_since(*prev) < window
        {
            return false;
        }

        if self.entries.len() >= self.max_entries && !self.entries.contains_key(&key) {
            let prune_age = window.max(DEBOUNCE_PRUNE_AGE);
            self.entries
                .retain(|_, ts| now.saturating_duration_since(*ts) < prune_age);
            if self.entries.len() >= self.max_entries {
                self.entries.clear();
            }
        }

        self.entries.insert(key, now);
        true
    }

    /// Purge all cached debounce timestamps belonging to `guild_id`.
    pub fn cleanup_guild(&self, guild_id: u64) {
        self.entries.retain(|(gid, _, _), _| *gid != guild_id);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

static SHADOW_DEBOUNCE_CACHE: LazyLock<ShadowDebounceCache> =
    LazyLock::new(|| ShadowDebounceCache::new(MAX_DEBOUNCE_ENTRIES));

/// Purge guild-keyed rehearsal debounce entries when the bot leaves a guild (`GuildDelete`).
pub fn cleanup_guild_state(guild_id: u64) {
    SHADOW_DEBOUNCE_CACHE.cleanup_guild(guild_id);
}

/// Claim a debounce slot for `(guild_id, event_type, actor_user_id)` using the process-wide
/// shadow debounce cache. Returns `true` when the caller should proceed to write shadow event(s).
pub fn try_claim_shadow_debounce(
    guild_id: u64,
    event_type: &str,
    actor_user_id: Option<u64>,
    window: Duration,
) -> bool {
    SHADOW_DEBOUNCE_CACHE.check_and_record(
        guild_id,
        event_type,
        actor_user_id,
        Instant::now(),
        window,
    )
}

/// Owned, unit-testable Quiet Observation shadow event payload produced by guarded bot handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowEventPayload {
    pub guild_id: u64,
    pub event_type: String,
    pub severity: &'static str,
    pub actor_user_id: Option<u64>,
    pub actor_username: Option<String>,
    pub channel_id: Option<u64>,
    pub summary: String,
    pub planned_actions: Vec<String>,
    pub blocked_reason: Option<String>,
}

impl ShadowEventPayload {
    pub fn new(
        guild_id: u64,
        event_type: impl Into<String>,
        severity: &'static str,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            guild_id,
            event_type: event_type.into(),
            severity: rehearsal::normalize_shadow_severity(severity),
            actor_user_id: None,
            actor_username: None,
            channel_id: None,
            summary: summary.into(),
            planned_actions: Vec::new(),
            blocked_reason: None,
        }
    }

    pub fn actor(mut self, user_id: u64, username: impl Into<String>) -> Self {
        self.actor_user_id = Some(user_id);
        let clean = username.into();
        let trimmed = clean.trim();
        self.actor_username = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }

    pub fn channel(mut self, channel_id: Option<u64>) -> Self {
        self.channel_id = channel_id;
        self
    }

    pub fn planned_actions(mut self, actions: Vec<String>) -> Self {
        self.planned_actions = actions;
        self
    }

    pub fn blocked_reason(mut self, reason: impl Into<String>) -> Self {
        let r = reason.into();
        let trimmed = r.trim();
        self.blocked_reason = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }
}

/// Best-effort insert into `rehearsal_shadow_events`. Logs a warning on DB failure and never
/// panics or aborts the calling bot handler.
pub async fn record_shadow_event_best_effort(
    pool: &PgPool,
    payload: &ShadowEventPayload,
) -> Option<i64> {
    let event = NewShadowEvent {
        guild_id: payload.guild_id,
        event_type: &payload.event_type,
        severity: rehearsal::normalize_shadow_severity(payload.severity),
        actor_user_id: payload.actor_user_id,
        actor_username: payload.actor_username.as_deref(),
        channel_id: payload.channel_id,
        summary: &payload.summary,
        planned_actions: serde_json::json!(&payload.planned_actions),
        blocked_reason: payload.blocked_reason.as_deref(),
    };
    match rehearsal::record_shadow_event(pool, &event).await {
        Ok(id) => {
            if try_claim_shadow_debounce(
                payload.guild_id,
                "_retention",
                None,
                Duration::from_secs(60),
            ) && let Err(err) =
                rehearsal::prune_shadow_events_for_guild(pool, payload.guild_id).await
            {
                warn!(guild_id = payload.guild_id, error = %err, "Failed to trim rehearsal shadow log");
            }
            Some(id)
        }
        Err(err) => {
            warn!(
                guild_id = payload.guild_id,
                event_type = %payload.event_type,
                error = %err,
                "Failed to record Rehearsal Mode shadow event (best-effort; continuing)"
            );
            None
        }
    }
}

/// Convenience wrapper over [`record_shadow_event_best_effort`] accepting `&AppState`.
pub async fn record_shadow_event(state: &AppState, payload: &ShadowEventPayload) -> Option<i64> {
    record_shadow_event_best_effort(&state.pool, payload).await
}

/// Record a shadow event with per-`(guild_id, event_type, actor_user_id)` in-memory debouncing
/// so high-frequency triggers never spam `rehearsal_shadow_events`.
pub async fn record_shadow_event_debounced(
    pool: &PgPool,
    payload: &ShadowEventPayload,
    window: Duration,
) -> Option<i64> {
    if !try_claim_shadow_debounce(
        payload.guild_id,
        &payload.event_type,
        payload.actor_user_id,
        window,
    ) {
        return None;
    }
    record_shadow_event_best_effort(pool, payload).await
}

/// Convenience debounced wrapper accepting `&AppState`.
pub async fn record_shadow_event_with_debounce(
    state: &AppState,
    payload: &ShadowEventPayload,
    window: Duration,
) -> Option<i64> {
    record_shadow_event_debounced(&state.pool, payload, window).await
}

/// Format the concise Rehearsal Mode diagnostic line shown in `/setup` and `/status`.
pub fn format_rehearsal_diagnostic_line(
    shadow_events_total: i64,
    staged_pending_count: i64,
    rehearsal_url: Option<&str>,
) -> String {
    let safe_events = shadow_events_total.max(0);
    let safe_staged = staged_pending_count.max(0);
    let events_word = if safe_events == 1 {
        "shadow event"
    } else {
        "shadow events"
    };
    let items_word = if safe_staged == 1 {
        "staged item"
    } else {
        "staged items"
    };
    let base = format!(
        "🧪 **Rehearsal Mode: ACTIVE** · 0 live changes · **{safe_events}** {events_word} · **{safe_staged}** {items_word}"
    );
    match rehearsal_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(url) => format!("{base} · [Open Rehearsal Studio]({url})"),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_debounce_suppresses_duplicates_within_window_and_allows_after_expiry() {
        let cache = ShadowDebounceCache::new(8);
        let t0 = Instant::now();
        let window = Duration::from_secs(45);

        assert!(cache.check_and_record(100, EVENT_AUTOMOD_TRIGGER, Some(42), t0, window));
        // Duplicate within window is suppressed.
        assert!(!cache.check_and_record(
            100,
            EVENT_AUTOMOD_TRIGGER,
            Some(42),
            t0 + Duration::from_secs(10),
            window
        ));
        // Different actor, event type, or guild is NOT suppressed.
        assert!(cache.check_and_record(
            100,
            EVENT_AUTOMOD_TRIGGER,
            Some(99),
            t0 + Duration::from_secs(10),
            window
        ));
        assert!(cache.check_and_record(
            100,
            EVENT_LEVEL_UP,
            Some(42),
            t0 + Duration::from_secs(10),
            window
        ));
        assert!(cache.check_and_record(
            200,
            EVENT_AUTOMOD_TRIGGER,
            Some(42),
            t0 + Duration::from_secs(10),
            window
        ));

        // Same key after window elapses is allowed again.
        assert!(cache.check_and_record(
            100,
            EVENT_AUTOMOD_TRIGGER,
            Some(42),
            t0 + Duration::from_secs(46),
            window
        ));

        // Guild cleanup only removes guild 100 entries.
        cache.cleanup_guild(100);
        assert_eq!(cache.len(), 1);
        assert!(cache.check_and_record(
            100,
            EVENT_AUTOMOD_TRIGGER,
            Some(42),
            t0 + Duration::from_secs(47),
            window
        ));
    }

    #[test]
    fn shadow_debounce_respects_capacity_bound() {
        let cache = ShadowDebounceCache::new(3);
        let t0 = Instant::now();
        let window = Duration::from_secs(30);

        for uid in 1..=6u64 {
            assert!(cache.check_and_record(1, EVENT_LEVEL_UP, Some(uid), t0, window));
        }
        assert!(cache.len() <= 3);
    }

    #[test]
    fn shadow_severity_constants_match_db_normalization() {
        for sev in [
            SEVERITY_INFO,
            SEVERITY_ACTION,
            SEVERITY_WARNING,
            SEVERITY_CIRCUIT_BREAKER,
        ] {
            assert_eq!(rehearsal::normalize_shadow_severity(sev), sev);
        }
    }

    #[test]
    fn diagnostic_line_formats_counts_and_rehearsal_studio_link() {
        let with_link = format_rehearsal_diagnostic_line(
            24,
            3,
            Some("https://staff.example.com/g/99/rehearsal"),
        );
        assert!(with_link.contains("Rehearsal Mode: ACTIVE"));
        assert!(with_link.contains("0 live changes"));
        assert!(with_link.contains("24** shadow events"));
        assert!(with_link.contains("3** staged items"));
        assert!(with_link.contains("https://staff.example.com/g/99/rehearsal"));

        let singular = format_rehearsal_diagnostic_line(1, 1, None);
        assert!(singular.contains("1** shadow event · **1** staged item"));
        assert!(!singular.contains("Open Rehearsal Studio"));
    }
}
