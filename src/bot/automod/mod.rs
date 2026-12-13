pub mod engine;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, EditChannel, EditMember, GuildId, Member,
    Message, PermissionOverwriteType, Permissions, RoleId, Timestamp, UserId,
};
use tracing::{error, info, warn};

use crate::bot::moderation::role_guard::top_role_rank;
use crate::bot::moderation::{
    ModLogCard, clear_bot_ban_event, guild_member_is_staff_moderator, is_staff_moderator,
    mark_bot_ban_event, resolve_dm_privacy_url, send_mod_log_v2,
};
use crate::bot::rehearsal::{
    DEFAULT_NOISY_DEBOUNCE_SECS, EVENT_AUTOMOD_TRIGGER, SEVERITY_WARNING, ShadowEventPayload,
};
use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use crate::db::automod::{self, AutomodError, EscalationTrackPreview};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, truncate_chars, truncate_discord_audit_reason,
};
use crate::state::AppState;

use engine::{MessageEvalContext, RuleMatch};

pub const JOB_RAID_MODE_EXPIRY: &str = "raid_mode_expiry";

const RAID_ALERT_WINDOW: Duration = Duration::from_secs(10);
const MAX_RAID_ALERT_BATCH: usize = 50;
const MAX_RAID_SLOWMODE_CHANNELS: usize = 50;
const AUTOMOD_THREAD_PARENT_TTL: Duration = Duration::from_secs(300);
const MAX_AUTOMOD_THREAD_PARENT_ENTRIES: usize = 4_096;

/// TTL and capacity cap for the per-guild enabled Automod rules cache (`PERF-04`).
pub const AUTOMOD_RULES_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_AUTOMOD_RULES_CACHE_ENTRIES: usize = 512;

/// Short per-user enforcement dedup windows preventing concurrent burst races (`MOD-09`).
pub const AUTOMOD_SPAM_TRIGGER_COOLDOWN: Duration = Duration::from_secs(5);
pub const AUTOMOD_REMOVAL_DEDUP_WINDOW: Duration = Duration::from_secs(15);
const MAX_AUTOMOD_USER_TRACKERS: usize = 2_048;

struct RaidAlertBatch {
    last_sent_at: Instant,
    flush_scheduled: bool,
    pending_joins: Vec<(u64, i64)>,
    expires_label: String,
}

struct RulesCacheSlot {
    started_at: Instant,
    snapshot: tokio::sync::OnceCell<Arc<CachedAutomodRules>>,
}

struct CachedAutomodRules {
    rules: Arc<Vec<automod::AutomodRuleRow>>,
    prepared: Vec<engine::PreparedRule>,
}

impl CachedAutomodRules {
    fn applicable(
        &self,
        is_edit: bool,
    ) -> impl Iterator<Item = (&automod::AutomodRuleRow, &engine::PreparedRule)> {
        self.rules
            .iter()
            .zip(&self.prepared)
            .filter(move |(row, _)| {
                !is_edit
                    || matches!(
                        row.rule_type.as_str(),
                        "keyword" | "regex" | "link_filter" | "mention_limit"
                    )
            })
    }

    fn matches(
        &self,
        is_edit: bool,
        ctx: &MessageEvalContext<'_>,
        norm: &engine::NormalizedMessage,
        parts: &engine::MessageParts,
    ) -> Vec<RuleMatch> {
        self.applicable(is_edit)
            .filter_map(|(row, prepared)| {
                engine::evaluate_prepared_rule(row, prepared, ctx, norm, parts)
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct RecentAutomodEnforcement {
    last_spam_trigger: Option<Instant>,
    last_removal_at: Option<Instant>,
}

type UserEnforceLockMap = DashMap<(u64, u64), Arc<tokio::sync::Mutex<()>>>;

type ThreadParentCacheMap = DashMap<(u64, u64), (Option<u64>, Option<u64>, Instant)>;

static RAID_ALERT_TRACKER: OnceLock<DashMap<u64, RaidAlertBatch>> = OnceLock::new();
static RAID_SLOWMODE_SNAPSHOTS: OnceLock<DashMap<u64, Vec<(ChannelId, u16)>>> = OnceLock::new();
static AUTOMOD_RULES_CACHE: OnceLock<DashMap<u64, Arc<RulesCacheSlot>>> = OnceLock::new();
static AUTOMOD_ENFORCE_LOCKS: OnceLock<UserEnforceLockMap> = OnceLock::new();
static AUTOMOD_RECENT_ENFORCEMENTS: OnceLock<DashMap<(u64, u64), RecentAutomodEnforcement>> =
    OnceLock::new();
static AUTOMOD_THREAD_PARENT_CACHE: OnceLock<ThreadParentCacheMap> = OnceLock::new();

/// Drop any buffered raid-mode join alerts for `guild_id` when Raid Mode ends or expires.
pub fn clear_raid_alert_tracker(guild_id: u64) {
    if let Some(tracker) = RAID_ALERT_TRACKER.get() {
        tracker.remove(&guild_id);
    }
}

/// Invalidate the cached enabled Automod rules for `guild_id` after any rule mutation
/// (create, update, delete, promote, or proposal approval).
pub fn invalidate_automod_rules_cache(guild_id: u64) {
    if let Some(cache) = AUTOMOD_RULES_CACHE.get() {
        cache.remove(&guild_id);
    }
}

/// Fetch enabled Automod rules for `guild_id` via a bounded 30-second TTL cache.
pub async fn get_cached_enabled_rules(
    state: &AppState,
    guild_id: u64,
) -> Result<Arc<Vec<automod::AutomodRuleRow>>, AutomodError> {
    Ok(Arc::clone(
        &cached_rule_snapshot(state, guild_id).await?.rules,
    ))
}

async fn cached_rule_snapshot(
    state: &AppState,
    guild_id: u64,
) -> Result<Arc<CachedAutomodRules>, AutomodError> {
    let cache = AUTOMOD_RULES_CACHE.get_or_init(DashMap::new);
    let now = Instant::now();
    let fresh = cache.get(&guild_id).and_then(|slot| {
        (now.saturating_duration_since(slot.started_at) < AUTOMOD_RULES_CACHE_TTL)
            .then(|| Arc::clone(slot.value()))
    });
    let slot = fresh.unwrap_or_else(|| {
        cache.remove_if(&guild_id, |_, slot| {
            now.saturating_duration_since(slot.started_at) >= AUTOMOD_RULES_CACHE_TTL
        });
        if cache.len() >= MAX_AUTOMOD_RULES_CACHE_ENTRIES && !cache.contains_key(&guild_id) {
            cache.retain(|_, slot| {
                now.saturating_duration_since(slot.started_at) < AUTOMOD_RULES_CACHE_TTL
            });
            if cache.len() >= MAX_AUTOMOD_RULES_CACHE_ENTRIES
                && let Some(oldest) = cache
                    .iter()
                    .min_by_key(|slot| slot.started_at)
                    .map(|slot| *slot.key())
            {
                cache.remove(&oldest);
            }
        }
        Arc::clone(
            cache
                .entry(guild_id)
                .or_insert_with(|| {
                    Arc::new(RulesCacheSlot {
                        started_at: now,
                        snapshot: tokio::sync::OnceCell::new(),
                    })
                })
                .value(),
        )
    });
    // Invalidation detaches this slot even if a DB read is still running.
    slot.snapshot
        .get_or_try_init(|| async {
            let rules = Arc::new(automod::list_enabled_rules(&state.pool, guild_id).await?);
            Ok(Arc::new(CachedAutomodRules {
                prepared: rules.iter().map(engine::PreparedRule::new).collect(),
                rules,
            }))
        })
        .await
        .cloned()
}

/// Return the bounded per-`(guild_id, user_id)` async enforcement mutex serializing concurrent
/// Automod enforcement actions so burst messages cannot race into duplicate cases or 404 kicks/bans.
pub fn automod_enforce_lock_for(guild_id: u64, user_id: u64) -> Arc<tokio::sync::Mutex<()>> {
    let locks = AUTOMOD_ENFORCE_LOCKS.get_or_init(DashMap::new);
    if locks.len() > MAX_AUTOMOD_USER_TRACKERS {
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    Arc::clone(
        locks
            .entry((guild_id, user_id))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .value(),
    )
}

fn prune_recent_automod_enforcements(
    map: &DashMap<(u64, u64), RecentAutomodEnforcement>,
    now: Instant,
) {
    if map.len() > MAX_AUTOMOD_USER_TRACKERS {
        map.retain(|_, rec| {
            rec.last_spam_trigger
                .is_some_and(|ts| now.saturating_duration_since(ts) < AUTOMOD_SPAM_TRIGGER_COOLDOWN)
                || rec.last_removal_at.is_some_and(|ts| {
                    now.saturating_duration_since(ts) < AUTOMOD_REMOVAL_DEDUP_WINDOW
                })
        });
        if map.len() > MAX_AUTOMOD_USER_TRACKERS {
            map.clear();
        }
    }
}

/// Returns `true` if `(guild_id, user_id)` was already kicked or banned by Automod within the
/// short dedup window so concurrent burst tasks don't fire 404 kick/ban failure panic cards.
pub fn is_recently_removed_by_automod(guild_id: u64, user_id: u64, now: Instant) -> bool {
    AUTOMOD_RECENT_ENFORCEMENTS
        .get()
        .and_then(|map| map.get(&(guild_id, user_id)).map(|e| *e.value()))
        .and_then(|rec| rec.last_removal_at)
        .is_some_and(|ts| now.saturating_duration_since(ts) < AUTOMOD_REMOVAL_DEDUP_WINDOW)
}

/// Record that `(guild_id, user_id)` was just removed (`kick` / `ban`) by Automod.
pub fn mark_recently_removed_by_automod(guild_id: u64, user_id: u64, now: Instant) {
    let map = AUTOMOD_RECENT_ENFORCEMENTS.get_or_init(DashMap::new);
    prune_recent_automod_enforcements(map, now);
    map.entry((guild_id, user_id))
        .and_modify(|rec| rec.last_removal_at = Some(now))
        .or_insert(RecentAutomodEnforcement {
            last_spam_trigger: None,
            last_removal_at: Some(now),
        });
}

/// Returns `true` if `(guild_id, user_id)` already triggered a `spam_rate` rule within the
/// short post-trigger cooldown window so trailing burst messages don't refill the cleared bucket.
pub fn has_recent_spam_trigger(guild_id: u64, user_id: u64, now: Instant) -> bool {
    AUTOMOD_RECENT_ENFORCEMENTS
        .get()
        .and_then(|map| map.get(&(guild_id, user_id)).map(|e| *e.value()))
        .and_then(|rec| rec.last_spam_trigger)
        .is_some_and(|ts| now.saturating_duration_since(ts) < AUTOMOD_SPAM_TRIGGER_COOLDOWN)
}

/// Atomically claim a `spam_rate` trigger while holding `automod_enforce_lock_for(guild_id, user_id)`
/// and immediately clear the user's `automod_spam_windows` deque. Returns `false` if a concurrent
/// task in the same burst already claimed and cleared the window.
pub fn claim_spam_rate_trigger(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    max_messages: usize,
    window_secs: u64,
    now: Instant,
) -> bool {
    let map = AUTOMOD_RECENT_ENFORCEMENTS.get_or_init(DashMap::new);
    prune_recent_automod_enforcements(map, now);
    if map
        .get(&(guild_id, user_id))
        .and_then(|e| e.value().last_spam_trigger)
        .is_some_and(|ts| now.saturating_duration_since(ts) < AUTOMOD_SPAM_TRIGGER_COOLDOWN)
    {
        return false;
    }

    let window = Duration::from_secs(window_secs.clamp(1, 300));
    let current_count = state
        .automod_spam_windows
        .get(&(guild_id, user_id))
        .map(|entry| {
            entry
                .iter()
                .filter(|t| now.saturating_duration_since(**t) <= window)
                .count()
        })
        .unwrap_or(0);
    if current_count <= max_messages {
        return false;
    }

    // Mark cooldown FIRST, then clear the user's spam window so concurrent burst tasks checking
    // `has_recent_spam_trigger` do not immediately refill the cleared bucket.
    map.entry((guild_id, user_id))
        .and_modify(|rec| rec.last_spam_trigger = Some(now))
        .or_insert(RecentAutomodEnforcement {
            last_spam_trigger: Some(now),
            last_removal_at: None,
        });
    state.automod_spam_windows.remove(&(guild_id, user_id));
    true
}

/// Build a newline-joined composite inspection string covering all user-authored text surfaces
/// on a Discord message: `msg.content`, forwarded messages (`msg.message_snapshots` text &
/// attachment filenames/titles/descriptions), Discord polls (`msg.poll` question + answer labels),
/// and message attachments (`filename`, `title`, and `description`/alt-text).
pub fn build_automod_inspection_content(msg: &Message) -> String {
    fn push_non_empty<'a>(parts: &mut Vec<&'a str>, raw: &'a str) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    let mut parts: Vec<&str> = Vec::new();

    push_non_empty(&mut parts, &msg.content);

    for att in msg.attachments.iter() {
        push_non_empty(&mut parts, &att.filename);
        if let Some(ref title) = att.title
            && title.trim() != att.filename.trim()
        {
            push_non_empty(&mut parts, title);
        }
        if let Some(ref desc) = att.description {
            push_non_empty(&mut parts, desc);
        }
    }

    if let Some(ref poll) = msg.poll {
        if let Some(ref q_text) = poll.question.text {
            push_non_empty(&mut parts, q_text);
        }
        for ans in poll.answers.iter() {
            if let Some(ref ans_text) = ans.poll_media.text {
                push_non_empty(&mut parts, ans_text);
            }
        }
    }

    for snap in msg.message_snapshots.iter() {
        push_non_empty(&mut parts, &snap.content);
        for att in snap.attachments.iter() {
            push_non_empty(&mut parts, &att.filename);
            if let Some(ref title) = att.title
                && title.trim() != att.filename.trim()
            {
                push_non_empty(&mut parts, title);
            }
            if let Some(ref desc) = att.description {
                push_non_empty(&mut parts, desc);
            }
        }
    }

    parts.join("\n")
}

/// Purge guild-keyed automod in-memory trackers when the bot leaves a guild or reconciles offline removals.
pub fn cleanup_guild_state(guild_id: u64) {
    clear_raid_alert_tracker(guild_id);
    if let Some(snaps) = RAID_SLOWMODE_SNAPSHOTS.get() {
        snaps.remove(&guild_id);
    }
    invalidate_automod_rules_cache(guild_id);
    if let Some(locks) = AUTOMOD_ENFORCE_LOCKS.get() {
        locks.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    }
    if let Some(recent) = AUTOMOD_RECENT_ENFORCEMENTS.get() {
        recent.retain(|(g, _), _| *g != guild_id);
    }
    if let Some(parents) = AUTOMOD_THREAD_PARENT_CACHE.get() {
        parents.retain(|(g, _), _| *g != guild_id);
    }
}

fn automod_tier_rank(tier: &str) -> u8 {
    match tier {
        "enforce" => 3,
        "soft" => 2,
        "shadow" => 1,
        _ => 0,
    }
}

fn automod_action_rank(action: &str) -> u8 {
    match action {
        "ban" => 4,
        "kick" => 3,
        "timeout" => 2,
        "warn" | "warn_yellow" | "warn_red" => 1,
        _ => 0,
    }
}

/// Select the highest-severity matched automod rule by `(tier, action_severity)`
/// (`enforce > soft > shadow`, `ban > kick > timeout > warn`), breaking ties by longer timeout
/// duration and then lowest `rule_id`.
pub fn select_highest_severity_hit(hits: Vec<RuleMatch>) -> Option<RuleMatch> {
    hits.into_iter().max_by_key(|h| {
        let timeout_mins = if h.action == "timeout" {
            h.action_duration_minutes.unwrap_or(10)
        } else {
            0
        };
        (
            automod_tier_rank(&h.tier),
            automod_action_rank(&h.action),
            timeout_mins,
            Reverse(h.rule_id),
        )
    })
}

/// Clamp a Discord `X-Audit-Log-Reason` header value so its URL percent-encoded byte length
/// never exceeds `max_encoded_bytes` (Discord's hard limit is 512 encoded bytes).
pub fn clamp_discord_audit_reason(raw: &str, max_encoded_bytes: usize) -> String {
    truncate_discord_audit_reason(raw, max_encoded_bytes)
}

fn automod_error_user_message(err: &AutomodError) -> String {
    match err {
        AutomodError::Validation(m) | AutomodError::NotFound(m) | AutomodError::Conflict(m) => {
            m.clone()
        }
        AutomodError::Database(_) => {
            "Something went wrong updating Raid Mode right now. Please try again in a moment."
                .to_string()
        }
    }
}

fn format_discord_ts(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| format!("<t:{}:f> (<t:{}:R>)", dt.timestamp(), dt.timestamp()))
        .unwrap_or_else(|_| iso.to_string())
}

fn title_case_snake(raw: &str) -> String {
    let mut out = String::new();
    for word in raw.split(['_', '-']).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Moderation Action".to_string()
    } else {
        out
    }
}

/// Convert a raw database moderation action key (e.g. `"warn_yellow"`, `"tempban"`)
/// into a plain-English label safe for member DMs, slash commands, and autocomplete.
pub fn humanize_mod_action(action: &str) -> Cow<'static, str> {
    let normalized = action.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" => Cow::Borrowed("Moderation Action"),
        "warn" | "warn_yellow" => Cow::Borrowed("Yellow Warning"),
        "warn_red" => Cow::Borrowed("Red Warning"),
        "warn_deleted" => Cow::Borrowed("Warning Deleted"),
        "flag_yellow" | "channel_flag_yellow" => Cow::Borrowed("Channel Yellow Flag"),
        "flag_red" | "channel_flag_red" => Cow::Borrowed("Channel Red Flag"),
        "flag_resolved" => Cow::Borrowed("Flag Resolved"),
        "flag_reopened" => Cow::Borrowed("Flag Reopened"),
        "flag_deleted" => Cow::Borrowed("Flag Deleted"),
        "flag_velocity_escalated" => Cow::Borrowed("Channel Velocity Escalation"),
        "flag_pattern_alert" => Cow::Borrowed("Flag Pattern Alert"),
        "flag_restricted" => Cow::Borrowed("Channel Flag Access Paused"),
        "flag_unrestricted" => Cow::Borrowed("Channel Flag Access Restored"),
        "timeout" => Cow::Borrowed("Timeout"),
        "untimeout" => Cow::Borrowed("Timeout Lifted"),
        "kick" => Cow::Borrowed("Kick"),
        "ban" => Cow::Borrowed("Ban"),
        "tempban" => Cow::Borrowed("Temporary Ban"),
        "softban" => Cow::Borrowed("Softban"),
        "unban" => Cow::Borrowed("Unban"),
        "case_voided" => Cow::Borrowed("Case Voided"),
        "appeal_resolved" => Cow::Borrowed("Appeal Resolved"),
        "lock" => Cow::Borrowed("Channel Lock"),
        "unlock" => Cow::Borrowed("Channel Unlock"),
        "purge" => Cow::Borrowed("Messages Cleared"),
        "slowmode" => Cow::Borrowed("Slowmode Updated"),
        "note" => Cow::Borrowed("Staff Note"),
        "note_deleted" => Cow::Borrowed("Staff Note Deleted"),
        "role_update" => Cow::Borrowed("Roles Updated"),
        "promote" => Cow::Borrowed("Promotion"),
        "demote" => Cow::Borrowed("Demotion"),
        "raid_mode_on" => Cow::Borrowed("Raid Mode Activated"),
        "raid_mode_off" => Cow::Borrowed("Raid Mode Deactivated"),
        other => Cow::Owned(title_case_snake(other)),
    }
}

/// Build a member-safe action description for Automod DMs that never leaks staff-only
/// diagnostics (API errors, role-hierarchy skips, or message delete failures).
fn build_automod_member_action_summary(
    effective_action: &str,
    deleted: bool,
    timeout_mins: Option<i64>,
) -> String {
    match effective_action {
        "timeout" => {
            let mins = timeout_mins.unwrap_or(10).max(1);
            let unit = if mins == 1 { "minute" } else { "minutes" };
            if deleted {
                format!("Your message was removed and you were timed out for {mins} {unit}.")
            } else {
                format!("You were timed out for {mins} {unit}.")
            }
        }
        "kick" => {
            if deleted {
                "Your message was removed and you were kicked from the server.".to_string()
            } else {
                "You were kicked from the server.".to_string()
            }
        }
        "ban" => {
            if deleted {
                "Your message was removed and you were banned from the server.".to_string()
            } else {
                "You were banned from the server.".to_string()
            }
        }
        _ => {
            if deleted {
                "Your message was removed and a formal warning was recorded.".to_string()
            } else {
                "A formal warning was recorded.".to_string()
            }
        }
    }
}

fn build_automod_dm_body(
    hit: &RuleMatch,
    member_action_summary: &str,
    case_id: Option<i64>,
    is_removal: bool,
    escalation: Option<&EscalationTrackPreview>,
) -> String {
    let is_enforce = hit.tier == "enforce";
    let mut body = format!(
        "**Rule:** {}\n**Action:** {member_action_summary}",
        hit.rule_name
    );
    if let Some(cid) = case_id {
        body.push_str(&format!("\n**Case ID:** `#{cid}`"));
    }
    if let Some(esc) = escalation
        && let Some(ref next) = esc.next_tier
    {
        let next_label = next.label.trim();
        let step_text: Cow<'_, str> = if next_label.is_empty()
            || matches!(
                next_label.to_ascii_lowercase().as_str(),
                "warn"
                    | "warn_yellow"
                    | "warn_red"
                    | "timeout"
                    | "kick"
                    | "ban"
                    | "tempban"
                    | "softban"
            ) {
            humanize_mod_action(if next_label.is_empty() {
                &next.recommended_action
            } else {
                next_label
            })
        } else {
            Cow::Borrowed(next_label)
        };
        body.push_str(&format!(
            "\n**Heads-up:** Further rule breaks in this category may lead to **{step_text}**."
        ));
    }
    if is_enforce {
        if is_removal {
            if let Some(cid) = case_id {
                body.push_str(&format!(
                    "\n\nIf you believe this was a mistake, you can submit an appeal through the server's Member Appeals web portal referencing **Case #{cid}**."
                ));
            } else {
                body.push_str(
                    "\n\nIf you believe this was a mistake, you can submit an appeal through the server's Member Appeals web portal.",
                );
            }
        } else if let Some(cid) = case_id {
            body.push_str(&format!(
                "\n\nIf you believe this was a mistake, you can request a staff review with `/appeal submit case_id:{cid}`."
            ));
        } else {
            body.push_str(
                "\n\nIf you believe this was a mistake, you can request a staff review with `/appeal submit`.",
            );
        }
    }
    body
}

#[allow(clippy::too_many_arguments)]
async fn send_automod_dm(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    hit: &RuleMatch,
    member_action_summary: &str,
    case_id: Option<i64>,
    is_removal: bool,
    escalation: Option<&EscalationTrackPreview>,
    public_dsr_url: Option<&str>,
) -> bool {
    let is_enforce = hit.tier == "enforce";
    let (color, title) = if is_enforce {
        (
            Color::DARK_ORANGE,
            format!("🛡️ Automated Moderation Notice from {guild_name}"),
        )
    } else {
        (
            Color::GOLD,
            format!("💬 Automated Filter Notice from {guild_name}"),
        )
    };

    let body = build_automod_dm_body(hit, member_action_summary, case_id, is_removal, escalation);

    let mut children = vec![
        text(format!("## {title}")),
        divider(),
        text(safe_v2_text(&body, 1_500)),
    ];
    if is_enforce
        && matches!(hit.action.as_str(), "timeout" | "kick" | "ban")
        && let Some(pointer) = db::privacy::build_privacy_rights_pointer(public_dsr_url)
    {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }

    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(
            http,
            v2_channel_message(
                vec![container(color, children)],
                CreateAllowedMentions::new(),
            ),
        )
        .await
        .is_ok()
}

struct MemberEvalSnapshot {
    is_staff: bool,
    role_ids: Vec<u64>,
    guild_name: String,
    bot_can_act_on_target: bool,
    parent_channel_id: Option<u64>,
    category_id: Option<u64>,
    member_cached: bool,
    channel_cached: bool,
}

fn inspect_guild_member_snapshot(
    cache: &serenity::Cache,
    guild_id: GuildId,
    msg: &Message,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
) -> MemberEvalSnapshot {
    let bot_uid = cache.current_user().id;
    let author_id = msg.author.id;
    cache
        .guild(guild_id)
        .map(|g| {
            let (parent_channel_id, category_id, channel_cached) = if let Some(thread) = g
                .threads
                .iter()
                .find(|t| t.id.get() == msg.channel_id.get())
            {
                let parent = thread.parent_id;
                let cat = g
                    .viewable_channels
                    .get(&parent)
                    .and_then(|ch| ch.parent_id)
                    .map(|c| c.get());
                (Some(parent.get()), cat, true)
            } else if let Some(ch) = g
                .viewable_channels
                .get(&serenity::ChannelId::new(msg.channel_id.get()))
            {
                (None, ch.parent_id.map(|c| c.get()), true)
            } else {
                (None, None, false)
            };

            let bot_top = g
                .members
                .get(&bot_uid)
                .and_then(|bm| top_role_rank(&g, &bm.roles));

            if let Some(member) = g.members.get(&author_id) {
                let is_staff = guild_member_is_staff_moderator(&g, member, &state.config, gcfg);
                let roles: Vec<u64> = member.roles.iter().map(|r| r.get()).collect();
                let target_top = top_role_rank(&g, &member.roles);
                let bot_above = g.owner_id != member.user.id
                    && match (bot_top, target_top) {
                        (Some(b), Some(t)) => b > t,
                        (Some(_), None) => true,
                        _ => false,
                    };
                MemberEvalSnapshot {
                    is_staff,
                    role_ids: roles,
                    guild_name: g.name.to_string(),
                    bot_can_act_on_target: bot_above,
                    parent_channel_id,
                    category_id,
                    member_cached: true,
                    channel_cached,
                }
            } else if let Some(ref partial) = msg.member {
                // Fall back to the gateway's PartialMember payload when member cache missed.
                let partial_roles: Vec<RoleId> = partial.roles.to_vec();
                let role_ids: Vec<u64> = partial_roles.iter().map(|r| r.get()).collect();
                let has_mod_role = role_ids
                    .iter()
                    .any(|rid| gcfg.flag_moderator_role_ids.contains(rid));
                let has_perm_mod = partial.permissions.is_some_and(|p| {
                    p.administrator() || p.contains(Permissions::MODERATE_MEMBERS)
                }) || partial_roles.iter().any(|rid| {
                    g.roles.get(rid).is_some_and(|r| {
                        r.permissions.administrator()
                            || r.permissions.contains(Permissions::MODERATE_MEMBERS)
                    })
                });
                let is_staff = g.owner_id == author_id || has_mod_role || has_perm_mod;
                let target_top = top_role_rank(&g, &partial_roles);
                let bot_above = g.owner_id != author_id
                    && match (bot_top, target_top) {
                        (Some(b), Some(t)) => b > t,
                        (Some(_), None) => true,
                        _ => false,
                    };
                MemberEvalSnapshot {
                    is_staff,
                    role_ids,
                    guild_name: g.name.to_string(),
                    bot_can_act_on_target: bot_above,
                    parent_channel_id,
                    category_id,
                    member_cached: false,
                    channel_cached,
                }
            } else {
                MemberEvalSnapshot {
                    is_staff: g.owner_id == author_id,
                    role_ids: vec![],
                    guild_name: g.name.to_string(),
                    bot_can_act_on_target: false,
                    parent_channel_id,
                    category_id,
                    member_cached: false,
                    channel_cached,
                }
            }
        })
        .unwrap_or_else(|| MemberEvalSnapshot {
            is_staff: false,
            role_ids: vec![],
            guild_name: "the server".to_string(),
            bot_can_act_on_target: false,
            parent_channel_id: None,
            category_id: None,
            member_cached: false,
            channel_cached: false,
        })
}

/// Resolve an uncached channel or thread's `(parent_channel_id, category_id)` via bounded TTL
/// cache + REST fallback so exempt parent channels and categories are always honored (`MOD-17`).
/// Returns `None` on transient REST failure so callers fail closed instead of mis-enforcing.
async fn resolve_uncached_channel_parents(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: serenity::GenericChannelId,
) -> Option<(Option<u64>, Option<u64>)> {
    let gid = guild_id.get();
    let cid = channel_id.get();
    let map = AUTOMOD_THREAD_PARENT_CACHE.get_or_init(DashMap::new);
    let now = Instant::now();
    if let Some(entry) = map.get(&(gid, cid)) {
        if now.saturating_duration_since(entry.2) < AUTOMOD_THREAD_PARENT_TTL {
            return Some((entry.0, entry.1));
        }
        drop(entry);
        map.remove_if(&(gid, cid), |_, v| {
            now.saturating_duration_since(v.2) >= AUTOMOD_THREAD_PARENT_TTL
        });
    }

    let resolved = match channel_id.to_channel(http, Some(guild_id)).await {
        Ok(serenity::Channel::GuildThread(th)) => {
            let parent = th.parent_id;
            let cached_cat = cache.guild(guild_id).and_then(|g| {
                g.viewable_channels
                    .get(&parent)
                    .map(|ch| ch.parent_id.map(|c| c.get()))
            });
            let category_id = match cached_cat {
                Some(cat) => cat,
                None => match parent.widen().to_channel(http, Some(guild_id)).await {
                    Ok(serenity::Channel::GuildViewable(parent_ch)) => {
                        parent_ch.parent_id.map(|c| c.get())
                    }
                    Ok(_) => None,
                    Err(err) => {
                        warn!(
                            guild_id = gid,
                            channel_id = cid,
                            parent_channel_id = parent.get(),
                            error = %err,
                            "Failed to fetch uncached parent channel for automod exemption check; failing closed"
                        );
                        return None;
                    }
                },
            };
            (Some(parent.get()), category_id)
        }
        Ok(serenity::Channel::GuildViewable(ch)) => (None, ch.parent_id.map(|c| c.get())),
        Ok(_) => (None, None),
        Err(err) => {
            warn!(
                guild_id = gid,
                channel_id = cid,
                error = %err,
                "Failed to fetch uncached channel/thread for automod exemption check; failing closed"
            );
            return None;
        }
    };

    let inserted_at = Instant::now();
    if map.len() >= MAX_AUTOMOD_THREAD_PARENT_ENTRIES && !map.contains_key(&(gid, cid)) {
        map.retain(|_, v| inserted_at.saturating_duration_since(v.2) < AUTOMOD_THREAD_PARENT_TTL);
        if map.len() >= MAX_AUTOMOD_THREAD_PARENT_ENTRIES {
            map.clear();
        }
    }
    map.insert((gid, cid), (resolved.0, resolved.1, inserted_at));
    Some(resolved)
}

/// Evaluate an incoming Discord guild message against enabled automod rules.
/// Returns `true` if a `soft` or `enforce` rule matched so downstream handlers (XP, activity) skip it.
pub async fn on_message(ctx: &serenity::Context, msg: &Message, state: &AppState) -> bool {
    evaluate_and_enforce_message_with_handles(&ctx.http, &ctx.cache, msg, state, false).await
}

/// Evaluate an edited Discord guild message against content-based automod rules
/// (`keyword`, `regex`, `link_filter`, `mention_limit`).
pub async fn on_message_update(ctx: &serenity::Context, msg: &Message, state: &AppState) -> bool {
    if msg.edited_timestamp.is_none() {
        return false;
    }
    evaluate_and_enforce_message_with_handles(&ctx.http, &ctx.cache, msg, state, true).await
}

/// Pure guild-resolution guard ensuring private DMs (`msg_guild_id == None`) are never
/// evaluated as guild messages by Automod and disallowed guilds are skipped.
fn resolve_automod_guild_id_from_parts(
    msg_guild_id: Option<GuildId>,
    is_edit: bool,
    cached_channel_guild_id: Option<GuildId>,
    is_allowed: impl Fn(u64) -> bool,
) -> Option<GuildId> {
    match msg_guild_id {
        Some(gid) if is_allowed(gid.get()) => Some(gid),
        Some(_) => None,
        // Discord always sets `guild_id` on guild MESSAGE_CREATE and omits it on DMs.
        None if !is_edit => None,
        // Partial MESSAGE_UPDATE payloads may omit `guild_id`; only accept when live guild
        // cache confirms the channel belongs to an allowed guild.
        None => cached_channel_guild_id.filter(|gid| is_allowed(gid.get())),
    }
}

fn resolve_automod_guild_id(
    cache: &serenity::Cache,
    msg: &Message,
    state: &AppState,
    is_edit: bool,
) -> Option<GuildId> {
    let cached_channel_guild_id = if is_edit && msg.guild_id.is_none() {
        let cid = serenity::ChannelId::new(msg.channel_id.get());
        cache.guilds().into_iter().find(|&gid| {
            state.is_guild_allowed(gid.get())
                && cache.guild(gid).is_some_and(|g| {
                    g.viewable_channels.contains_key(&cid)
                        || g.threads.iter().any(|t| t.id.get() == msg.channel_id.get())
                })
        })
    } else {
        None
    };
    resolve_automod_guild_id_from_parts(msg.guild_id, is_edit, cached_channel_guild_id, |gid| {
        state.is_guild_allowed(gid)
    })
}

/// Evaluate and enforce Automod rules using explicit Serenity HTTP/Cache handles (called by
/// `on_message` / `on_message_update` and directly testable against mock Discord servers).
pub async fn evaluate_and_enforce_message_with_handles(
    http: &Arc<serenity::Http>,
    cache: &Arc<serenity::Cache>,
    msg: &Message,
    state: &AppState,
    is_edit: bool,
) -> bool {
    if msg.author.bot() {
        return false;
    }
    // Skip Discord auto-generated embed unfurls (`edited_timestamp == None`) so unedited messages
    // are never re-evaluated or double-punished (`MOD-17`).
    if is_edit && msg.edited_timestamp.is_none() {
        return false;
    }
    let Some(guild_id) = resolve_automod_guild_id(cache, msg, state, is_edit) else {
        return false;
    };

    let gid = guild_id.get();
    let uid = msg.author.id.get();

    // Never automod bot owners, guild owner, or staff moderators/admins.
    if state.config.bot_owner_ids.contains(&uid) {
        return false;
    }

    let gcfg = state.guild_config(gid).await;
    let mut snap = inspect_guild_member_snapshot(cache, guild_id, msg, state, &gcfg);
    if snap.is_staff {
        return false;
    }

    let rules = match cached_rule_snapshot(state, gid).await {
        Ok(r) if r.applicable(is_edit).next().is_some() => r,
        _ => return false,
    };

    // Resolve uncached thread/channel parent and category via REST before evaluating exemptions
    // so exempt parent channels and categories cannot be bypassed on cold cache (`MOD-17`).
    if !snap.channel_cached
        && rules
            .applicable(is_edit)
            .any(|(_, p)| !p.exempt_channels.is_empty())
    {
        let Some((resolved_parent, resolved_category)) =
            resolve_uncached_channel_parents(http.as_ref(), cache, guild_id, msg.channel_id).await
        else {
            return false;
        };
        snap.parent_channel_id = resolved_parent;
        snap.category_id = resolved_category;
        snap.channel_cached = true;
    }

    // Only record a spam_rate sample when at least one enabled, non-exempt `spam_rate` rule
    // applies to `(channel_id, parent_channel_id, category_id, role_ids)` AND the user is not
    // already in the immediate post-trigger cooldown or recently removed, so exempt channels and
    // trailing burst messages never bleed into or refill a cleared bucket (`MOD-09`).
    let eval_now = Instant::now();
    let has_spam_rule = !has_recent_spam_trigger(gid, uid, eval_now)
        && !is_recently_removed_by_automod(gid, uid, eval_now)
        && !is_edit
        && rules.applicable(false).any(|(_, p)| {
            p.spam_params().is_some()
                && !p.exempt(
                    Some(msg.channel_id.get()),
                    snap.parent_channel_id,
                    snap.category_id,
                    &snap.role_ids,
                )
        });
    let spam_timestamps: Vec<Instant> = if has_spam_rule {
        let _ = state.record_automod_spam_sample(gid, uid, 300);
        state
            .automod_spam_windows
            .get(&(gid, uid))
            .map(|entry| entry.iter().copied().collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let spam_counter = |window_secs: u64| -> usize {
        if !has_spam_rule {
            return 0;
        }
        let window = Duration::from_secs(window_secs.clamp(1, 300));
        spam_timestamps
            .iter()
            .filter(|t| eval_now.saturating_duration_since(**t) <= window)
            .count()
    };

    let inspection_content = build_automod_inspection_content(msg);
    let mention_count = (msg.mentions.len() as usize)
        + (msg.mention_roles.len() as usize)
        + usize::from(msg.mention_everyone());
    let norm = engine::normalize_content(&inspection_content);
    let parts = engine::MessageParts::default();
    let initial_hits = {
        let eval_ctx = MessageEvalContext {
            raw_content: &inspection_content,
            mention_count,
            channel_id: Some(msg.channel_id.get()),
            parent_channel_id: snap.parent_channel_id,
            category_id: snap.category_id,
            role_ids: &snap.role_ids,
            spam_window_counts: &spam_counter,
        };
        rules.matches(is_edit, &eval_ctx, &norm, &parts)
    };
    if initial_hits.is_empty() {
        return false;
    }

    // On member cache miss, fetch live member state and re-evaluate ALL rules with live roles so
    // staff / exempt-role members are never hit by mistake and higher-severity non-exempt hits
    // still enforce. Fail closed on transient REST errors or missing guild cache.
    // In Rehearsal Mode, avoid extra REST lookups: trust gateway partial member roles when present
    // and fail safe if neither cache nor partial member is available.
    let final_hits = if !snap.member_cached {
        if gcfg.rehearsal_mode {
            if msg.member.is_none() {
                return false;
            }
            initial_hits
        } else {
            let live_member = match guild_id.member(http, msg.author.id).await {
                Ok(member) => member,
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Skipping automod enforcement on member cache miss: failed to fetch live member"
                    );
                    return false;
                }
            };
            let bot_uid = cache.current_user().id;
            let Some((live_staff, live_roles, live_bot_above)) = cache.guild(guild_id).map(|g| {
                let is_staff =
                    guild_member_is_staff_moderator(&g, &live_member, &state.config, &gcfg);
                let roles: Vec<u64> = live_member.roles.iter().map(|r| r.get()).collect();
                let bot_top = g
                    .members
                    .get(&bot_uid)
                    .and_then(|bm| top_role_rank(&g, &bm.roles));
                let target_top = top_role_rank(&g, &live_member.roles);
                let bot_above = g.owner_id != live_member.user.id
                    && match (bot_top, target_top) {
                        (Some(b), Some(t)) => b > t,
                        (Some(_), None) => true,
                        _ => false,
                    };
                (is_staff, roles, bot_above)
            }) else {
                warn!(
                    guild_id = gid,
                    user_id = uid,
                    "Skipping automod enforcement on member cache miss: guild not cached to verify staff/hierarchy"
                );
                return false;
            };
            if live_staff {
                return false;
            }
            snap.role_ids = live_roles;
            snap.bot_can_act_on_target = live_bot_above;
            snap.member_cached = true;

            let eval_ctx = MessageEvalContext {
                raw_content: &inspection_content,
                mention_count,
                channel_id: Some(msg.channel_id.get()),
                parent_channel_id: snap.parent_channel_id,
                category_id: snap.category_id,
                role_ids: &snap.role_ids,
                spam_window_counts: &spam_counter,
            };
            rules.matches(is_edit, &eval_ctx, &norm, &parts)
        }
    } else {
        initial_hits
    };

    let Some(hit) = select_highest_severity_hit(final_hits) else {
        return false;
    };

    if gcfg.rehearsal_mode {
        let (actor_name, channel_name, mod_log_name) = cache
            .guild(guild_id)
            .map(|g| {
                let actor = g
                    .members
                    .get(&msg.author.id)
                    .map(|m| m.display_name().to_string())
                    .unwrap_or_else(|| msg.author.display_name().to_string());
                let ch = g
                    .viewable_channels
                    .get(&ChannelId::new(msg.channel_id.get()))
                    .map(|c| c.base.name.to_string())
                    .or_else(|| {
                        g.threads
                            .iter()
                            .find(|t| t.id.get() == msg.channel_id.get())
                            .map(|t| t.base.name.to_string())
                    })
                    .unwrap_or_else(|| format!("channel-{}", msg.channel_id.get()));
                let ml = gcfg.mod_log_channel_id.and_then(|cid| {
                    g.viewable_channels
                        .get(&ChannelId::new(cid))
                        .map(|c| c.base.name.to_string())
                });
                (actor, ch, ml)
            })
            .unwrap_or_else(|| {
                (
                    msg.author.display_name().to_string(),
                    format!("channel-{}", msg.channel_id.get()),
                    None,
                )
            });
        let payload = engine::build_automod_rehearsal_shadow_event(
            gid,
            uid,
            &actor_name,
            msg.channel_id.get(),
            &channel_name,
            mod_log_name.as_deref(),
            is_edit,
            &hit,
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        return false;
    }

    // Serialize enforcement per `(guild_id, user_id)` so concurrent burst messages cannot log
    // duplicate cases, multiply escalation scores, or race into 404 kick/ban panic cards (`MOD-09`).
    let enforce_lock = automod_enforce_lock_for(gid, uid);
    let _enforce_guard = enforce_lock.lock().await;
    let enforce_now = Instant::now();

    if hit.tier == "enforce" && is_recently_removed_by_automod(gid, uid, enforce_now) {
        let delete_reason = clamp_discord_audit_reason(
            &format!("Automod (enforce): {}", hit.rule_name),
            DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
        );
        let _ = msg.delete(http, Some(&delete_reason)).await;
        return true;
    }

    if hit.rule_type == "spam_rate" {
        let (max_messages, window_secs) = rules
            .applicable(false)
            .find(|(row, _)| row.id == hit.rule_id)
            .and_then(|(_, p)| p.spam_params())
            .unwrap_or((5, 10));
        if !claim_spam_rate_trigger(state, gid, uid, max_messages, window_secs, enforce_now) {
            state.automod_spam_windows.remove(&(gid, uid));
            if hit.tier != "shadow" {
                let delete_reason = clamp_discord_audit_reason(
                    &format!("Automod ({}): {}", hit.tier, hit.rule_name),
                    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
                );
                let _ = msg.delete(http, Some(&delete_reason)).await;
                return true;
            }
            return false;
        }
    }

    let _ = automod::record_rule_hit(&state.pool, hit.rule_id).await;
    let snippet = truncate_chars(inspection_content.trim(), 300);
    let source_tag = if is_edit { " (edited message)" } else { "" };

    match hit.tier.as_str() {
        "shadow" => {
            let card = ModLogCard::new(
                format!("👁️ Automod Shadow Hit · {}{source_tag}", hit.rule_name),
                Color::from_rgb(148, 163, 184),
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field(
                "Rule Type",
                format!("`{}` (shadow mode: no action taken)", hit.rule_type),
            )
            .field("Match", &hit.matched_detail)
            .block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(http, state, guild_id, card).await;
            false
        }
        "soft" => {
            let delete_reason = clamp_discord_audit_reason(
                &format!("Automod (soft): {}", hit.rule_name),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            );
            let deleted = msg.delete(http, Some(&delete_reason)).await.is_ok();
            let dm_action_text = if deleted {
                "Your message was removed as a reminder (no formal moderation strike recorded)."
            } else {
                "Your message was flagged by the automated filter as a reminder (no formal moderation strike recorded)."
            };
            let dm_ok = send_automod_dm(
                http,
                msg.author.id,
                &snap.guild_name,
                &hit,
                dm_action_text,
                None,
                false,
                None,
                None,
            )
            .await;
            let card = ModLogCard::new(
                format!("🧹 Automod Soft Action · {}{source_tag}", hit.rule_name),
                Color::GOLD,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field("Match", &hit.matched_detail)
            .field(
                "Result",
                format!(
                    "{} · {}",
                    if deleted { "Deleted" } else { "Delete failed" },
                    if dm_ok { "DM sent" } else { "DMs closed" }
                ),
            )
            .block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(http, state, guild_id, card).await;
            true
        }
        _ => {
            // `enforce` tier: delete message, verify hierarchy & execute Discord action honestly,
            // DM BEFORE kick/ban so Discord does not reject with 50007, and record only the
            // action that actually took effect so escalation weights stay accurate.
            let delete_reason = clamp_discord_audit_reason(
                &format!("Automod (enforce): {}", hit.rule_name),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            );
            let deleted = msg.delete(http, Some(&delete_reason)).await.is_ok();
            let del_prefix = if deleted {
                "Message deleted"
            } else {
                "Message delete failed"
            };
            let requested_action = match hit.action.as_str() {
                "timeout" => "timeout",
                "kick" => "kick",
                "ban" => "ban",
                _ => "warn_yellow",
            };
            let audit_reason = clamp_discord_audit_reason(
                &format!(
                    "Automod [{}]{source_tag}: {}",
                    hit.rule_name, hit.matched_detail
                ),
                DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
            );
            let privacy_url = resolve_dm_privacy_url(state, gid).await;

            let mut case_db_failed = false;
            let mut pre_removal_dm_mismatch = false;

            let (case_id, mod_log_summary, dm_ok) = if !snap.bot_can_act_on_target
                && requested_action != "warn_yellow"
            {
                let cid = match db::moderation::record_case(
                    &state.pool,
                    gid,
                    "warn_yellow",
                    Some(uid),
                    Some(msg.channel_id.get()),
                    0,
                    &format!("{audit_reason} (skipped {requested_action}: role hierarchy)"),
                    &hit.track,
                    db::moderation::default_severity_weight("warn_yellow"),
                    None,
                )
                .await
                {
                    Ok(id) => Some(id),
                    Err(err) => {
                        case_db_failed = true;
                        error!(guild_id = gid, user_id = uid, error = %err, "Failed to record automod hierarchy-fallback case");
                        None
                    }
                };
                let mod_log_summary = format!(
                    "{del_prefix} & formal warning recorded (skipped Discord {requested_action} due to role hierarchy)"
                );
                let member_dm_summary =
                    build_automod_member_action_summary("warn_yellow", deleted, None);
                let escalation =
                    automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                        .await
                        .ok();
                let dm_ok = send_automod_dm(
                    http,
                    msg.author.id,
                    &snap.guild_name,
                    &hit,
                    &member_dm_summary,
                    cid,
                    false,
                    escalation.as_ref(),
                    privacy_url.as_deref(),
                )
                .await;
                (cid, mod_log_summary, dm_ok)
            } else {
                match requested_action {
                    "timeout" => {
                        let mins = hit.action_duration_minutes.unwrap_or(10).clamp(1, 40_320);
                        let until = Utc::now() + chrono::Duration::minutes(mins);
                        let timeout_ok = if let Ok(ts) =
                            Timestamp::from_unix_timestamp(until.timestamp())
                        {
                            match guild_id
                                .edit_member(
                                    http,
                                    msg.author.id,
                                    EditMember::new()
                                        .disable_communication_until(ts)
                                        .audit_log_reason(&audit_reason),
                                )
                                .await
                            {
                                Ok(_) => true,
                                Err(err) => {
                                    warn!(user_id = uid, error = %err, "Automod timeout failed");
                                    false
                                }
                            }
                        } else {
                            false
                        };
                        let (actual_action, dur_opt, mod_log_summary, member_dm_summary) =
                            if timeout_ok {
                                (
                                    "timeout",
                                    Some(mins),
                                    format!("{del_prefix} & timed out for {mins} minute(s)"),
                                    build_automod_member_action_summary(
                                        "timeout",
                                        deleted,
                                        Some(mins),
                                    ),
                                )
                            } else {
                                (
                                    "warn_yellow",
                                    None,
                                    format!("{del_prefix} & warning logged (timeout API failed)"),
                                    build_automod_member_action_summary(
                                        "warn_yellow",
                                        deleted,
                                        None,
                                    ),
                                )
                            };
                        let cid = match db::moderation::record_case(
                            &state.pool,
                            gid,
                            actual_action,
                            Some(uid),
                            Some(msg.channel_id.get()),
                            0,
                            &audit_reason,
                            &hit.track,
                            db::moderation::default_severity_weight(actual_action),
                            dur_opt,
                        )
                        .await
                        {
                            Ok(id) => Some(id),
                            Err(err) => {
                                case_db_failed = true;
                                error!(guild_id = gid, user_id = uid, action = actual_action, error = %err, "Failed to record automod timeout case");
                                None
                            }
                        };
                        let escalation =
                            automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                                .await
                                .ok();
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &member_dm_summary,
                            cid,
                            false,
                            escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        (cid, mod_log_summary, dm_ok)
                    }
                    "kick" => {
                        let reserved_cid = match db::moderation::reserve_case_id(&state.pool).await
                        {
                            Ok(id) => Some(id),
                            Err(err) => {
                                error!(guild_id = gid, user_id = uid, error = %err, "Failed to reserve case ID for automod kick");
                                None
                            }
                        };
                        let pre_escalation =
                            automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                                .await
                                .ok();
                        let member_dm_summary =
                            build_automod_member_action_summary("kick", deleted, None);
                        // Send DM BEFORE kicking so Discord shares a guild and delivers the notice.
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &member_dm_summary,
                            reserved_cid,
                            true,
                            pre_escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        let kicked = match guild_id
                            .kick(http, msg.author.id, Some(&audit_reason))
                            .await
                        {
                            Ok(()) => {
                                mark_recently_removed_by_automod(gid, uid, Instant::now());
                                state.automod_spam_windows.remove(&(gid, uid));
                                if let Err(err) = db::sessions::revoke_guild_user_sessions(
                                    &state.pool,
                                    gid,
                                    gcfg.is_primary,
                                    uid,
                                )
                                .await
                                {
                                    warn!(
                                        guild_id = gid,
                                        user_id = uid,
                                        error = %err,
                                        "Failed to revoke web sessions after automod kick"
                                    );
                                }
                                true
                            }
                            Err(err) => {
                                warn!(user_id = uid, error = %err, "Automod kick failed");
                                false
                            }
                        };
                        if !kicked && dm_ok {
                            pre_removal_dm_mismatch = true;
                        }
                        let (actual_action, mod_log_summary) = if kicked {
                            ("kick", format!("{del_prefix} & kicked from the server"))
                        } else if dm_ok {
                            (
                                "warn_yellow",
                                format!(
                                    "{del_prefix} & warning logged (Discord kick API failed AFTER pre-removal DM was sent; manual follow-up needed)"
                                ),
                            )
                        } else {
                            (
                                "warn_yellow",
                                format!("{del_prefix} & warning logged (kick API failed)"),
                            )
                        };
                        let cid = match reserved_cid {
                            Some(id) => match db::moderation::record_case_with_id(
                                &state.pool,
                                id,
                                gid,
                                actual_action,
                                Some(uid),
                                Some(msg.channel_id.get()),
                                0,
                                &audit_reason,
                                &hit.track,
                                db::moderation::default_severity_weight(actual_action),
                                None,
                            )
                            .await
                            {
                                Ok(saved_id) => Some(saved_id),
                                Err(err) => {
                                    case_db_failed = true;
                                    error!(
                                        guild_id = gid,
                                        user_id = uid,
                                        reserved_case_id = id,
                                        action = actual_action,
                                        error = %err,
                                        "Failed to persist reserved automod kick case in DB; omitted from #mod-log"
                                    );
                                    None
                                }
                            },
                            None => match db::moderation::record_case(
                                &state.pool,
                                gid,
                                actual_action,
                                Some(uid),
                                Some(msg.channel_id.get()),
                                0,
                                &audit_reason,
                                &hit.track,
                                db::moderation::default_severity_weight(actual_action),
                                None,
                            )
                            .await
                            {
                                Ok(saved_id) => Some(saved_id),
                                Err(err) => {
                                    case_db_failed = true;
                                    error!(guild_id = gid, user_id = uid, action = actual_action, error = %err, "Failed to record automod kick case");
                                    None
                                }
                            },
                        };
                        (cid, mod_log_summary, dm_ok)
                    }
                    "ban" => {
                        let reserved_cid = match db::moderation::reserve_case_id(&state.pool).await
                        {
                            Ok(id) => Some(id),
                            Err(err) => {
                                error!(guild_id = gid, user_id = uid, error = %err, "Failed to reserve case ID for automod ban");
                                None
                            }
                        };
                        let pre_escalation =
                            automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                                .await
                                .ok();
                        let member_dm_summary =
                            build_automod_member_action_summary("ban", deleted, None);
                        // Send DM BEFORE banning so Discord shares a guild and delivers the notice.
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &member_dm_summary,
                            reserved_cid,
                            true,
                            pre_escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        mark_bot_ban_event(state, gid, uid, true);
                        let banned = match guild_id
                            .ban(http, msg.author.id, 0, Some(&audit_reason))
                            .await
                        {
                            Ok(()) => {
                                mark_recently_removed_by_automod(gid, uid, Instant::now());
                                state.automod_spam_windows.remove(&(gid, uid));
                                if let Err(err) = db::sessions::revoke_guild_user_sessions(
                                    &state.pool,
                                    gid,
                                    gcfg.is_primary,
                                    uid,
                                )
                                .await
                                {
                                    warn!(
                                        guild_id = gid,
                                        user_id = uid,
                                        error = %err,
                                        "Failed to revoke web sessions after automod ban"
                                    );
                                }
                                if let Err(first_err) = db::moderation_cases::mark_temp_ban_lifted(
                                    &state.pool,
                                    gid,
                                    uid,
                                    "Superseded by permanent automod ban",
                                )
                                .await
                                {
                                    tokio::time::sleep(Duration::from_millis(150)).await;
                                    if let Err(retry_err) =
                                        db::moderation_cases::mark_temp_ban_lifted(
                                            &state.pool,
                                            gid,
                                            uid,
                                            "Superseded by permanent automod ban",
                                        )
                                        .await
                                    {
                                        error!(
                                            guild_id = gid,
                                            user_id = uid,
                                            first_error = %first_err,
                                            retry_error = %retry_err,
                                            "Failed to supersede active temp-ban after permanent automod ban"
                                        );
                                    }
                                }
                                true
                            }
                            Err(err) => {
                                clear_bot_ban_event(state, gid, uid, true);
                                warn!(user_id = uid, error = %err, "Automod ban failed");
                                false
                            }
                        };
                        if !banned && dm_ok {
                            pre_removal_dm_mismatch = true;
                        }
                        let (actual_action, mod_log_summary) = if banned {
                            ("ban", format!("{del_prefix} & banned from the server"))
                        } else if dm_ok {
                            (
                                "warn_yellow",
                                format!(
                                    "{del_prefix} & warning logged (Discord ban API failed AFTER pre-removal DM was sent; manual follow-up needed)"
                                ),
                            )
                        } else {
                            (
                                "warn_yellow",
                                format!("{del_prefix} & warning logged (ban API failed)"),
                            )
                        };
                        let cid = match reserved_cid {
                            Some(id) => match db::moderation::record_case_with_id(
                                &state.pool,
                                id,
                                gid,
                                actual_action,
                                Some(uid),
                                Some(msg.channel_id.get()),
                                0,
                                &audit_reason,
                                &hit.track,
                                db::moderation::default_severity_weight(actual_action),
                                None,
                            )
                            .await
                            {
                                Ok(saved_id) => Some(saved_id),
                                Err(err) => {
                                    case_db_failed = true;
                                    error!(
                                        guild_id = gid,
                                        user_id = uid,
                                        reserved_case_id = id,
                                        action = actual_action,
                                        error = %err,
                                        "Failed to persist reserved automod ban case in DB; omitted from #mod-log"
                                    );
                                    None
                                }
                            },
                            None => match db::moderation::record_case(
                                &state.pool,
                                gid,
                                actual_action,
                                Some(uid),
                                Some(msg.channel_id.get()),
                                0,
                                &audit_reason,
                                &hit.track,
                                db::moderation::default_severity_weight(actual_action),
                                None,
                            )
                            .await
                            {
                                Ok(saved_id) => Some(saved_id),
                                Err(err) => {
                                    case_db_failed = true;
                                    error!(guild_id = gid, user_id = uid, action = actual_action, error = %err, "Failed to record automod ban case");
                                    None
                                }
                            },
                        };
                        (cid, mod_log_summary, dm_ok)
                    }
                    _ => {
                        let cid = match db::moderation::record_case(
                            &state.pool,
                            gid,
                            "warn_yellow",
                            Some(uid),
                            Some(msg.channel_id.get()),
                            0,
                            &audit_reason,
                            &hit.track,
                            db::moderation::default_severity_weight("warn_yellow"),
                            None,
                        )
                        .await
                        {
                            Ok(id) => Some(id),
                            Err(err) => {
                                case_db_failed = true;
                                error!(guild_id = gid, user_id = uid, error = %err, "Failed to record automod warning case");
                                None
                            }
                        };
                        let mod_log_summary = format!("{del_prefix} & formal warning recorded");
                        let member_dm_summary =
                            build_automod_member_action_summary("warn_yellow", deleted, None);
                        let escalation =
                            automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                                .await
                                .ok();
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &member_dm_summary,
                            cid,
                            false,
                            escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        (cid, mod_log_summary, dm_ok)
                    }
                }
            };

            let escalation = automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                .await
                .ok();

            let dm_notice_label = if pre_removal_dm_mismatch {
                "Sent (pre-removal notice; Discord action failed!)"
            } else if dm_ok {
                "Sent"
            } else {
                "DMs closed"
            };
            let mut card = ModLogCard::new(
                format!("🚨 Automod Enforced · {}{source_tag}", hit.rule_name),
                Color::DARK_RED,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field("Match", &hit.matched_detail)
            .field("Action", &mod_log_summary)
            .field("DM Notice", dm_notice_label);
            if let Some(cid) = case_id {
                card = card.field("Case", format!("#{cid}"));
            } else if case_db_failed {
                card = card.field("Case", "⚠️ Failed to save in DB (check server logs)");
            }
            if let Some(ref esc) = escalation {
                card = card.field(
                    "Advisory Escalation",
                    format!(
                        "{} score: {:.1} ({} infractions)",
                        esc.track, esc.score, esc.infraction_count
                    ),
                );
            }
            card = card.block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(http, state, guild_id, card).await;
            true
        }
    }
}

async fn send_raid_join_batch_card(
    http: &Arc<serenity::Http>,
    state: &AppState,
    guild_id: GuildId,
    joins: &[(u64, i64)],
    expires_label: &str,
) {
    if joins.is_empty() {
        return;
    }
    if joins.len() == 1 {
        let (uid, created_unix) = joins[0];
        let card = ModLogCard::new("🚨 Raid Mode Join Alert", Color::DARK_RED)
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field(
                "Account Created",
                format!("<t:{created_unix}:f> (<t:{created_unix}:R>)"),
            )
            .field("Raid Mode Expires", expires_label);
        send_mod_log_v2(http, state, guild_id, card).await;
        return;
    }
    let mut lines: Vec<String> = joins
        .iter()
        .take(15)
        .map(|(uid, created_unix)| format!("• <@{uid}> (`{uid}`), created <t:{created_unix}:R>"))
        .collect();
    if joins.len() > 15 {
        lines.push(format!(
            "…and {} more join(s) in this window",
            joins.len() - 15
        ));
    }
    let card = ModLogCard::new(
        format!("🚨 Raid Mode Join Burst ({} Members)", joins.len()),
        Color::DARK_RED,
    )
    .field("Raid Mode Expires", expires_label)
    .block("Recent Joins", lines.join("\n"));
    send_mod_log_v2(http, state, guild_id, card).await;
}

/// Return `true` only when Raid Mode is marked active AND its `expires_at` timestamp (if present)
/// has not yet elapsed (`MOD-12 / HYG-07`).
pub fn is_raid_mode_effectively_active(raid: &automod::RaidModeRow, now: DateTime<Utc>) -> bool {
    if !raid.active {
        return false;
    }
    match raid.expires_at.as_deref() {
        Some(iso) => DateTime::parse_from_rfc3339(iso)
            .map(|exp| exp.with_timezone(&Utc) > now)
            .unwrap_or(true),
        None => true,
    }
}

/// Append a new joiner to a pending raid-alert batch, immediately draining and returning the full
/// batch once `max_batch` is reached instead of silently dropping overflow joiners (`MOD-12`).
pub fn push_raid_join_with_overflow(
    pending: &mut Vec<(u64, i64)>,
    join: (u64, i64),
    max_batch: usize,
) -> Option<Vec<(u64, i64)>> {
    pending.push(join);
    if pending.len() >= max_batch.max(1) {
        Some(std::mem::take(pending))
    } else {
        None
    }
}

fn is_public_raid_slowmode_channel(
    guild: &serenity::Guild,
    ch: &serenity::GuildChannel,
    gcfg: &ResolvedGuildConfig,
    bot_uid: UserId,
) -> bool {
    if !matches!(ch.base.kind, ChannelType::Text | ChannelType::Forum) {
        return false;
    }
    let cid = ch.id.get();
    if [
        gcfg.mod_log_channel_id,
        gcfg.flag_alert_channel_id,
        gcfg.approval_waiting_room_channel_id,
        gcfg.welcome_wagon_report_channel_id,
        gcfg.sam_report_channel_id,
    ]
    .into_iter()
    .flatten()
    .any(|sys_id| sys_id == cid)
    {
        return false;
    }

    if let Some(bot_member) = guild.members.get(&bot_uid)
        && !guild
            .user_permissions_in(ch, bot_member)
            .contains(Permissions::MANAGE_CHANNELS)
    {
        return false;
    }

    let everyone_rid = RoleId::new(guild.id.get());
    let everyone_base = guild
        .roles
        .get(&everyone_rid)
        .map(|r| r.permissions)
        .unwrap_or(Permissions::empty());
    let everyone_ow = ch
        .permission_overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_rid));

    let apply_ow =
        |perms: Permissions, ow: Option<&serenity::PermissionOverwrite>| -> Permissions {
            match ow {
                Some(o) => (perms & !o.deny) | o.allow,
                None => perms,
            }
        };

    let required = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
    let everyone_perms = apply_ow(everyone_base, everyone_ow);
    if everyone_perms.contains(required) {
        return true;
    }

    if let Some(member_rid) = gcfg.approval_member_role_id.map(RoleId::new) {
        let member_base = everyone_base
            | guild
                .roles
                .get(&member_rid)
                .map(|r| r.permissions)
                .unwrap_or(Permissions::empty());
        let member_ow = ch
            .permission_overwrites
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(member_rid));
        let member_perms = apply_ow(apply_ow(member_base, everyone_ow), member_ow);
        if member_perms.contains(required) {
            return true;
        }
    }

    false
}

/// Apply Raid Mode slowmode across up to 50 public non-exempt text/forum channels, saving each
/// channel's pre-raid `rate_limit_per_user` once so deactivation/expiry restores prior values
/// cleanly (`MOD-12 / HYG-07`). Returns `(updated_count, failed_count)`.
pub async fn apply_raid_mode_slowmode(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    slowmode_seconds: i64,
) -> (usize, usize) {
    let gid = guild_id.get();
    let target_secs = slowmode_seconds.clamp(0, 21_600) as u16;
    if target_secs == 0 {
        return restore_raid_mode_slowmode(http, cache, state, guild_id, 0).await;
    }

    let gcfg = state.guild_config(gid).await;
    let bot_uid = cache.current_user().id;
    let mut candidates: Vec<(u16, ChannelId, u16)> = cache
        .guild(guild_id)
        .map(|g| {
            g.viewable_channels
                .iter()
                .filter(|ch| is_public_raid_slowmode_channel(&g, ch, &gcfg, bot_uid))
                .map(|ch| {
                    let prev = ch.base.rate_limit_per_user.map(|v| v.get()).unwrap_or(0);
                    (ch.position, ch.id, prev)
                })
                .collect()
        })
        .unwrap_or_default();
    candidates.sort_by_key(|(pos, cid, _)| (*pos, cid.get()));
    candidates.truncate(MAX_RAID_SLOWMODE_CHANNELS);

    let snapshots = RAID_SLOWMODE_SNAPSHOTS.get_or_init(DashMap::new);
    let existing_ids: HashSet<ChannelId> = snapshots
        .get(&gid)
        .map(|entry| entry.iter().map(|(cid, _)| *cid).collect())
        .unwrap_or_default();

    let rate_limit = ::serenity::nonmax::NonMaxU16::new(target_secs)
        .unwrap_or(::serenity::nonmax::NonMaxU16::ZERO);
    let audit_reason = truncate_discord_audit_reason(
        &format!("Raid Mode activated: channel slowmode set to {target_secs}s"),
        DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
    );

    let mut updated = 0usize;
    let mut failed = 0usize;
    let mut newly_snapshotted: Vec<(ChannelId, u16)> = Vec::new();

    for (_, cid, prev_secs) in candidates {
        let already_snapshotted = existing_ids.contains(&cid);
        // Never weaken a channel that already had a stricter manual slowmode prior to Raid Mode.
        if !already_snapshotted && prev_secs >= target_secs {
            continue;
        }
        if already_snapshotted && prev_secs == target_secs {
            continue;
        }
        match cid
            .edit(
                http,
                EditChannel::new()
                    .rate_limit_per_user(rate_limit)
                    .audit_log_reason(&audit_reason),
            )
            .await
        {
            Ok(_) => {
                updated += 1;
                if !already_snapshotted {
                    newly_snapshotted.push((cid, prev_secs));
                }
            }
            Err(err) => {
                failed += 1;
                warn!(
                    guild_id = gid,
                    channel_id = cid.get(),
                    target_secs,
                    error = %err,
                    "Failed to apply Raid Mode slowmode to channel"
                );
            }
        }
    }

    if !newly_snapshotted.is_empty() {
        snapshots
            .entry(gid)
            .and_modify(|list| list.extend(newly_snapshotted.iter().copied()))
            .or_insert(newly_snapshotted);
    }

    (updated, failed)
}

/// Restore pre-raid channel slowmodes saved during [`apply_raid_mode_slowmode`] (or, after a
/// restart when no in-memory snapshot exists, reset public channels still set to
/// `previous_slowmode_seconds` back to `0`). Returns `(restored_count, failed_count)`.
pub async fn restore_raid_mode_slowmode(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    previous_slowmode_seconds: i64,
) -> (usize, usize) {
    let gid = guild_id.get();
    let saved = RAID_SLOWMODE_SNAPSHOTS
        .get()
        .and_then(|map| map.remove(&gid))
        .map(|(_, list)| list);

    let targets: Vec<(ChannelId, u16)> = if let Some(list) = saved {
        list
    } else if previous_slowmode_seconds > 0 {
        let prev_target = previous_slowmode_seconds.clamp(1, 21_600) as u16;
        let gcfg = state.guild_config(gid).await;
        let bot_uid = cache.current_user().id;
        let mut fallback: Vec<(u16, ChannelId)> = cache
            .guild(guild_id)
            .map(|g| {
                g.viewable_channels
                    .iter()
                    .filter(|ch| {
                        is_public_raid_slowmode_channel(&g, ch, &gcfg, bot_uid)
                            && ch.base.rate_limit_per_user.map(|v| v.get()).unwrap_or(0)
                                == prev_target
                    })
                    .map(|ch| (ch.position, ch.id))
                    .collect()
            })
            .unwrap_or_default();
        fallback.sort_by_key(|(pos, cid)| (*pos, cid.get()));
        fallback.truncate(MAX_RAID_SLOWMODE_CHANNELS);
        fallback.into_iter().map(|(_, cid)| (cid, 0u16)).collect()
    } else {
        return (0, 0);
    };

    let audit_reason = truncate_discord_audit_reason(
        "Raid Mode ended: restoring previous channel slowmode",
        DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
    );
    let mut restored = 0usize;
    let mut failed = 0usize;

    for (cid, orig_secs) in targets {
        let rate_limit = ::serenity::nonmax::NonMaxU16::new(orig_secs)
            .unwrap_or(::serenity::nonmax::NonMaxU16::ZERO);
        match cid
            .edit(
                http,
                EditChannel::new()
                    .rate_limit_per_user(rate_limit)
                    .audit_log_reason(&audit_reason),
            )
            .await
        {
            Ok(_) => restored += 1,
            Err(err) => {
                failed += 1;
                warn!(
                    guild_id = gid,
                    channel_id = cid.get(),
                    orig_secs,
                    error = %err,
                    "Failed to restore channel slowmode after Raid Mode ended"
                );
            }
        }
    }

    (restored, failed)
}

/// Post a throttled/batched `#mod-log` join alert when a member joins while Raid Mode is active.
pub async fn on_member_join_raid_check(ctx: &serenity::Context, member: &Member, state: &AppState) {
    let gid = member.guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let Ok(raid) = automod::get_raid_mode(&state.pool, gid).await else {
        return;
    };
    if !is_raid_mode_effectively_active(&raid, Utc::now()) {
        clear_raid_alert_tracker(gid);
        return;
    }
    if !raid.alert_on_join {
        return;
    }
    let gcfg = state.guild_config(gid).await;
    if gcfg.rehearsal_mode {
        let display_name = member.display_name().to_string();
        let payload = ShadowEventPayload::new(
            gid,
            EVENT_AUTOMOD_TRIGGER,
            SEVERITY_WARNING,
            format!("Raid Mode join alert would post for @{display_name}"),
        )
        .actor(member.user.id.get(), &display_name)
        .channel(gcfg.mod_log_channel_id)
        .planned_actions(vec![
            "Post Raid Mode Join Alert card in #mod-log".to_string(),
        ])
        .blocked_reason("Rehearsal Mode active: zero mod-log alerts posted.");
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        return;
    }
    let uid = member.user.id.get();
    let created_unix = member.user.id.created_at().unix_timestamp();
    let expires_label = raid
        .expires_at
        .as_deref()
        .map(format_discord_ts)
        .unwrap_or_else(|| "Manual".to_string());

    let tracker = RAID_ALERT_TRACKER.get_or_init(DashMap::new);
    let now = Instant::now();

    let mut immediate_joins: Option<Vec<(u64, i64)>> = None;
    let mut should_spawn_flush = false;
    {
        let mut entry = tracker.entry(gid).or_insert_with(|| RaidAlertBatch {
            last_sent_at: now.checked_sub(RAID_ALERT_WINDOW).unwrap_or(now),
            flush_scheduled: false,
            pending_joins: Vec::new(),
            expires_label: expires_label.clone(),
        });
        entry.expires_label = expires_label.clone();
        if now.saturating_duration_since(entry.last_sent_at) >= RAID_ALERT_WINDOW
            && !entry.flush_scheduled
        {
            let mut batch = std::mem::take(&mut entry.pending_joins);
            batch.push((uid, created_unix));
            entry.last_sent_at = now;
            immediate_joins = Some(batch);
        } else if let Some(overflow_batch) = push_raid_join_with_overflow(
            &mut entry.pending_joins,
            (uid, created_unix),
            MAX_RAID_ALERT_BATCH,
        ) {
            entry.last_sent_at = now;
            immediate_joins = Some(overflow_batch);
        } else if !entry.flush_scheduled {
            entry.flush_scheduled = true;
            should_spawn_flush = true;
        }
    }

    if let Some(joins) = immediate_joins {
        send_raid_join_batch_card(&ctx.http, state, member.guild_id, &joins, &expires_label).await;
    } else if should_spawn_flush {
        let http = ctx.http.clone();
        let state_clone = state.clone();
        let guild_id = member.guild_id;
        state.spawn_tracked(async move {
            tokio::select! {
                _ = state_clone.shutdown.cancelled() => return,
                _ = tokio::time::sleep(RAID_ALERT_WINDOW) => {}
            }
            let (joins, exp_lbl) = {
                let tracker = RAID_ALERT_TRACKER.get_or_init(DashMap::new);
                if let Some(mut entry) = tracker.get_mut(&gid) {
                    entry.flush_scheduled = false;
                    entry.last_sent_at = Instant::now();
                    (
                        std::mem::take(&mut entry.pending_joins),
                        entry.expires_label.clone(),
                    )
                } else {
                    (Vec::new(), String::new())
                }
            };
            if !joins.is_empty()
                && automod::get_raid_mode(&state_clone.pool, gid)
                    .await
                    .is_ok_and(|r| {
                        is_raid_mode_effectively_active(&r, Utc::now()) && r.alert_on_join
                    })
            {
                send_raid_join_batch_card(&http, &state_clone, guild_id, &joins, &exp_lbl).await;
            }
        });
    }
}

/// Toggle or check server emergency Raid Mode (`/raidmode on|off|status`).
#[poise::command(
    slash_command,
    guild_only,
    subcommands("on", "off", "status"),
    subcommand_required
)]
pub async fn raidmode(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Activate timed emergency Raid Mode with join alerts, optional public slowmode, and auto-expiry.
#[poise::command(slash_command)]
pub async fn on(
    ctx: BotContext<'_>,
    #[description = "How many minutes Raid Mode should stay active (5–360, default: 30)"]
    #[min = 5]
    #[max = 360]
    duration_minutes: Option<i64>,
    #[description = "Why Raid Mode is being activated"]
    #[max_length = 300]
    reason: Option<String>,
    #[description = "Optional slowmode in seconds to apply to public channels (0–21600, default: 0)"]
    #[min = 0]
    #[max = 21600]
    slowmode_seconds: Option<u16>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can control Raid Mode.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let mins = duration_minutes.unwrap_or(30);
    let slowmode = i64::from(slowmode_seconds.unwrap_or(0));
    let actor = ctx.author().id.get();

    let updated = match automod::activate_raid_mode(
        &state.pool,
        guild_id.get(),
        actor,
        mins,
        reason.as_deref(),
        slowmode,
        true,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            warn!(error = %err, "Failed to activate Raid Mode via /raidmode on");
            ctx.say(format!("⚠️ {}", automod_error_user_message(&err)))
                .await?;
            return Ok(());
        }
    };

    let (slowmode_applied, slowmode_failed) =
        apply_raid_mode_slowmode(ctx.http(), ctx.cache(), &state, guild_id, slowmode).await;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "raid_mode_on",
        None,
        Some(ctx.channel_id().get()),
        actor,
        &format!(
            "Activated Raid Mode for {mins}m: {}",
            updated.reason.as_deref().unwrap_or("Emergency protection")
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Automod,
            "automod.raid_mode_activated",
            format!("Activated Raid Mode for {mins}m via /raidmode on"),
        )
        .target(
            AuditTargetType::Guild,
            guild_id.get().to_string(),
            "Raid Mode",
        )
        .details(serde_json::json!({
            "duration_minutes": mins,
            "slowmode_seconds": slowmode,
            "slowmode_channels_updated": slowmode_applied,
            "slowmode_channels_failed": slowmode_failed,
            "reason": updated.reason.as_deref().unwrap_or("Emergency protection"),
        })),
    )
    .await;

    let expires_label = updated
        .expires_at
        .as_deref()
        .map(format_discord_ts)
        .unwrap_or_else(|| "Unknown".to_string());
    let mut log_card = ModLogCard::new("🚨 Raid Mode ACTIVATED", Color::DARK_RED)
        .field("Activated By", format!("<@{actor}>"))
        .field("Auto-Expires", &expires_label)
        .field("Join Alerts", "Enabled");
    if slowmode > 0 {
        log_card = log_card.field(
            "Public Slowmode",
            format!("{slowmode}s ({slowmode_applied} channel(s) updated)"),
        );
    }
    log_card = log_card.block(
        "Reason",
        updated.reason.as_deref().unwrap_or("Emergency protection"),
    );
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    let slowmode_summary = if slowmode > 0 {
        format!(
            " Applied **{slowmode}s slowmode** to **{slowmode_applied}** public channel(s){}.",
            if slowmode_failed > 0 {
                format!(" ({slowmode_failed} failed)")
            } else {
                String::new()
            }
        )
    } else {
        String::new()
    };
    let card = container(
        Color::DARK_RED,
        vec![
            text("### 🚨 Raid Mode Activated"),
            divider(),
            text(safe_v2_text(
                &format!(
                    "Raid Mode is now **active** for **{mins} minutes** (auto-expires {expires_label}).{slowmode_summary} New member joins will post alerts in `#mod-log`. Run `/raidmode off` anytime to end it early."
                ),
                1_200,
            )),
        ],
    );
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Deactivate Raid Mode early and return to normal operations.
#[poise::command(slash_command)]
pub async fn off(
    ctx: BotContext<'_>,
    #[description = "Optional reason for ending Raid Mode early"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can control Raid Mode.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let actor = ctx.author().id.get();

    let deact = match automod::deactivate_raid_mode(&state.pool, guild_id.get()).await {
        Ok(d) => d,
        Err(err) => {
            warn!(error = %err, "Failed to deactivate Raid Mode via /raidmode off");
            ctx.say(format!("⚠️ {}", automod_error_user_message(&err)))
                .await?;
            return Ok(());
        }
    };
    if !deact.was_active {
        clear_raid_alert_tracker(guild_id.get());
        ctx.say("ℹ️ Raid Mode is already inactive.").await?;
        return Ok(());
    }
    clear_raid_alert_tracker(guild_id.get());
    let (restored_channels, restore_failed) = restore_raid_mode_slowmode(
        ctx.http(),
        ctx.cache(),
        &state,
        guild_id,
        deact.previous_slowmode_seconds,
    )
    .await;

    let note = reason.as_deref().unwrap_or("Deactivated manually by staff");
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "raid_mode_off",
        None,
        Some(ctx.channel_id().get()),
        actor,
        note,
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Automod,
            "automod.raid_mode_deactivated",
            "Deactivated Raid Mode via /raidmode off",
        )
        .target(
            AuditTargetType::Guild,
            guild_id.get().to_string(),
            "Raid Mode",
        )
        .details(serde_json::json!({
            "reason": note,
            "slowmode_channels_restored": restored_channels,
            "slowmode_channels_restore_failed": restore_failed,
        })),
    )
    .await;

    let mut log_card = ModLogCard::new("✅ Raid Mode Deactivated", Color::DARK_GREEN)
        .field("Deactivated By", format!("<@{actor}>"));
    if restored_channels > 0 {
        log_card = log_card.field(
            "Slowmode Restored",
            format!("{restored_channels} channel(s)"),
        );
    }
    log_card = log_card.block("Note", note);
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    let restore_suffix = if restored_channels > 0 {
        format!(" Restored slowmode on **{restored_channels}** channel(s).")
    } else {
        String::new()
    };
    ctx.say(format!(
        "✅ Raid Mode has been **deactivated**.{restore_suffix}"
    ))
    .await?;
    Ok(())
}

/// Check whether Raid Mode is currently active and when it expires.
#[poise::command(slash_command)]
pub async fn status(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can check Raid Mode status.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let raid = match automod::get_raid_mode(&state.pool, guild_id.get()).await {
        Ok(r) => r,
        Err(err) => {
            warn!(error = %err, "Failed to load Raid Mode status via /raidmode status");
            ctx.say(format!("⚠️ {}", automod_error_user_message(&err)))
                .await?;
            return Ok(());
        }
    };

    let (color, headline, body) = if is_raid_mode_effectively_active(&raid, Utc::now()) {
        let expires = raid
            .expires_at
            .as_deref()
            .map(format_discord_ts)
            .unwrap_or_else(|| "Manual".to_string());
        let slowmode_line = if raid.slowmode_seconds > 0 {
            format!("\n**Public Slowmode:** {}s", raid.slowmode_seconds)
        } else {
            String::new()
        };
        (
            Color::DARK_RED,
            "### 🚨 Raid Mode is ACTIVE",
            format!(
                "**Expires:** {expires}\n**Reason:** {}\n**Join Alerts:** {}{slowmode_line}",
                raid.reason.as_deref().unwrap_or("Emergency protection"),
                if raid.alert_on_join {
                    "Enabled"
                } else {
                    "Disabled"
                }
            ),
        )
    } else {
        (
            Color::DARK_GREEN,
            "### ✅ Raid Mode is Inactive",
            "Normal server operations. Run `/raidmode on` if an active raid occurs.".to_string(),
        )
    };
    let card = container(color, vec![text(headline), divider(), text(body)]);
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Background worker running every 30 seconds to auto-deactivate expired Raid Mode sessions.
pub fn spawn_raid_mode_expiry_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let active_guilds = state.active_guild_ids().await;
                    for gid in active_guilds {
                        let expired = match automod::expire_raid_mode_if_due(&state.pool, gid).await {
                            Ok(opt) => opt,
                            Err(err) => {
                                warn!(guild_id = gid, error = %err, "Raid mode expiry check failed");
                                continue;
                            }
                        };
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_RAID_MODE_EXPIRY).await;
                        let Some(prev) = expired else {
                            continue;
                        };
                        clear_raid_alert_tracker(gid);
                        let mut restored_channels = 0usize;
                        let mut restore_failed = 0usize;
                        let handle_opt = state.discord_handle().await;
                        if let Some(ref handle) = handle_opt {
                            (restored_channels, restore_failed) = restore_raid_mode_slowmode(
                                &handle.http,
                                &handle.cache,
                                &state,
                                GuildId::new(gid),
                                prev.slowmode_seconds,
                            )
                            .await;
                        }
                        let _ = db::moderation::record_action(
                            &state.pool,
                            gid,
                            "raid_mode_off",
                            None,
                            None,
                            0,
                            "Raid Mode expired automatically",
                        )
                        .await;
                        db::admin_audit::record(
                            &state.pool,
                            AuditEntry::new(
                                gid,
                                AuditCategory::Automod,
                                "automod.raid_mode_expired",
                                "Raid Mode expired automatically",
                            )
                            .system_actor()
                            .target(AuditTargetType::Guild, gid, "Raid Mode")
                            .details(serde_json::json!({
                                "previous_reason": prev.reason.as_deref().unwrap_or("Emergency protection"),
                                "previous_slowmode_seconds": prev.slowmode_seconds,
                                "slowmode_channels_restored": restored_channels,
                                "slowmode_channels_restore_failed": restore_failed,
                            })),
                        )
                        .await;
                        if let Some(handle) = handle_opt {
                            let mut card = ModLogCard::new("⏳ Raid Mode Expired Automatically", Color::DARK_GREEN);
                            if restored_channels > 0 {
                                card = card.field(
                                    "Slowmode Restored",
                                    format!("{restored_channels} channel(s)"),
                                );
                            }
                            card = card.block(
                                "Previous Reason",
                                prev.reason.as_deref().unwrap_or("Emergency protection"),
                            );
                            send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
                        }
                        info!(
                            guild_id = gid,
                            restored_channels,
                            restore_failed,
                            "Raid Mode expired automatically"
                        );
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dm_messages_and_dm_edits_are_never_evaluated_by_automod() {
        let g1 = GuildId::new(123_456_789);
        let g2 = GuildId::new(222_333_444);
        let denied = GuildId::new(999_999_999);
        let allow_two = |gid: u64| gid == g1.get() || gid == g2.get();

        // Incoming DM (`guild_id == None`, `is_edit == false`) is always ignored.
        assert_eq!(
            resolve_automod_guild_id_from_parts(None, false, None, allow_two),
            None
        );
        assert_eq!(
            resolve_automod_guild_id_from_parts(None, false, Some(g1), allow_two),
            None
        );

        // Edited DM (`guild_id == None`, `is_edit == true`, no cached guild channel) is ignored.
        assert_eq!(
            resolve_automod_guild_id_from_parts(None, true, None, allow_two),
            None
        );

        // Edited guild message with omitted `guild_id` resolves when channel cache matches an allowed guild.
        assert_eq!(
            resolve_automod_guild_id_from_parts(None, true, Some(g1), allow_two),
            Some(g1)
        );
        assert_eq!(
            resolve_automod_guild_id_from_parts(None, true, Some(denied), allow_two),
            None
        );

        // Regular guild messages match any allowed guild and reject disallowed guilds.
        assert_eq!(
            resolve_automod_guild_id_from_parts(Some(g1), false, None, allow_two),
            Some(g1)
        );
        assert_eq!(
            resolve_automod_guild_id_from_parts(Some(g2), false, None, allow_two),
            Some(g2)
        );
        assert_eq!(
            resolve_automod_guild_id_from_parts(Some(denied), false, Some(denied), allow_two),
            None
        );
    }

    #[test]
    fn humanize_mod_action_maps_known_enums_and_falls_back_cleanly() {
        assert_eq!(humanize_mod_action("warn_yellow"), "Yellow Warning");
        assert_eq!(humanize_mod_action("WARN_RED"), "Red Warning");
        assert_eq!(humanize_mod_action("tempban"), "Temporary Ban");
        assert_eq!(humanize_mod_action("softban"), "Softban");
        assert_eq!(humanize_mod_action("timeout"), "Timeout");
        assert_eq!(
            humanize_mod_action("flag_restricted"),
            "Channel Flag Access Paused"
        );
        assert_eq!(humanize_mod_action("custom_mod_step"), "Custom Mod Step");
        assert_eq!(humanize_mod_action(""), "Moderation Action");
    }

    #[test]
    fn automod_member_dm_never_leaks_api_failures_role_hierarchy_or_numeric_scores() {
        let hit = RuleMatch {
            rule_id: 7,
            rule_name: "Spam Guard".to_string(),
            rule_type: "spam_rate".to_string(),
            tier: "enforce".to_string(),
            action: "timeout".to_string(),
            action_duration_minutes: Some(15),
            track: "content".to_string(),
            matched_detail: "6 messages in 10s".to_string(),
        };
        let esc = EscalationTrackPreview {
            track: "content".to_string(),
            window_days: 90,
            score: 1.5,
            infraction_count: 2,
            matched_tier: None,
            next_tier: Some(automod::EscalationTierRow {
                id: 3,
                guild_id: 100,
                track: "content".to_string(),
                tier_order: 2,
                severity_threshold: 3.0,
                recommended_action: "tempban".to_string(),
                duration_minutes: Some(1440),
                label: "tempban".to_string(),
                created_at: "2026-12-07T00:00:00Z".to_string(),
                updated_at: "2026-12-07T00:00:00Z".to_string(),
            }),
        };

        let warn_summary = build_automod_member_action_summary("warn_yellow", false, None);
        assert_eq!(warn_summary, "A formal warning was recorded.");
        assert!(!warn_summary.contains("API failed"));
        assert!(!warn_summary.contains("role hierarchy"));
        assert!(!warn_summary.contains("delete failed"));

        let timeout_summary = build_automod_member_action_summary("timeout", true, Some(15));
        assert_eq!(
            timeout_summary,
            "Your message was removed and you were timed out for 15 minutes."
        );

        let dm_body = build_automod_dm_body(&hit, &warn_summary, Some(42), false, Some(&esc));
        assert!(dm_body.contains("Temporary Ban"));
        assert!(dm_body.contains("**Heads-up:**"));
        assert!(!dm_body.contains("score"));
        assert!(!dm_body.contains("1.5"));
        assert!(!dm_body.contains("3.0"));
        assert!(!dm_body.contains("`tempban`"));
        assert!(!dm_body.contains('—'));
    }
}
