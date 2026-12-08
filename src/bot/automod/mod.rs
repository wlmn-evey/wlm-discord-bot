pub mod engine;

use std::cmp::Reverse;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, EditMember, GuildId, Member, Message, Permissions, RoleId,
    Timestamp, UserId,
};
use tracing::{error, info, warn};

use crate::bot::moderation::role_guard::top_role_rank;
use crate::bot::moderation::{
    ModLogCard, clear_bot_ban_event, guild_member_is_staff_moderator, is_staff_moderator,
    mark_bot_ban_event, resolve_dm_privacy_url, send_mod_log_v2,
};
use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::automod::{self, AutomodError, EscalationTrackPreview};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::truncate_chars;
use crate::state::AppState;

use engine::{MessageEvalContext, RuleMatch, evaluate_rules};

pub const JOB_RAID_MODE_EXPIRY: &str = "raid_mode_expiry";

const RAID_ALERT_WINDOW: Duration = Duration::from_secs(10);
const MAX_RAID_ALERT_BATCH: usize = 50;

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

struct CachedAutomodRules {
    fetched_at: Instant,
    rules: Arc<Vec<automod::AutomodRuleRow>>,
}

#[derive(Debug, Clone, Copy, Default)]
struct RecentAutomodEnforcement {
    last_spam_trigger: Option<Instant>,
    last_removal_at: Option<Instant>,
}

type UserEnforceLockMap = DashMap<(u64, u64), Arc<tokio::sync::Mutex<()>>>;

static RAID_ALERT_TRACKER: OnceLock<DashMap<u64, RaidAlertBatch>> = OnceLock::new();
static AUTOMOD_RULES_CACHE: OnceLock<DashMap<u64, CachedAutomodRules>> = OnceLock::new();
static AUTOMOD_ENFORCE_LOCKS: OnceLock<UserEnforceLockMap> = OnceLock::new();
static AUTOMOD_RECENT_ENFORCEMENTS: OnceLock<DashMap<(u64, u64), RecentAutomodEnforcement>> =
    OnceLock::new();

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
    let cache = AUTOMOD_RULES_CACHE.get_or_init(DashMap::new);
    let now = Instant::now();
    if let Some(entry) = cache.get(&guild_id) {
        if now.saturating_duration_since(entry.fetched_at) < AUTOMOD_RULES_CACHE_TTL {
            return Ok(Arc::clone(&entry.rules));
        }
        drop(entry);
        cache.remove_if(&guild_id, |_, v| {
            now.saturating_duration_since(v.fetched_at) >= AUTOMOD_RULES_CACHE_TTL
        });
    }

    let rules = Arc::new(automod::list_enabled_rules(&state.pool, guild_id).await?);
    let inserted_at = Instant::now();

    if cache.len() >= MAX_AUTOMOD_RULES_CACHE_ENTRIES && !cache.contains_key(&guild_id) {
        cache.retain(|_, v| {
            inserted_at.saturating_duration_since(v.fetched_at) < AUTOMOD_RULES_CACHE_TTL
        });
        if cache.len() >= MAX_AUTOMOD_RULES_CACHE_ENTRIES
            && let Some(oldest_gid) = cache
                .iter()
                .min_by_key(|e| e.value().fetched_at)
                .map(|e| *e.key())
        {
            cache.remove(&oldest_gid);
        }
    }
    cache.insert(
        guild_id,
        CachedAutomodRules {
            fetched_at: inserted_at,
            rules: Arc::clone(&rules),
        },
    );
    Ok(rules)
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
    if let Some(tracker) = RAID_ALERT_TRACKER.get() {
        tracker.remove(&guild_id);
    }
    invalidate_automod_rules_cache(guild_id);
    if let Some(locks) = AUTOMOD_ENFORCE_LOCKS.get() {
        locks.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    }
    if let Some(recent) = AUTOMOD_RECENT_ENFORCEMENTS.get() {
        recent.retain(|(g, _), _| *g != guild_id);
    }
}

const DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES: usize = 512;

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

fn conservative_url_encoded_len(ch: char) -> usize {
    if ch.is_ascii_alphanumeric() {
        1
    } else {
        ch.len_utf8() * 3
    }
}

/// Clamp a Discord `X-Audit-Log-Reason` header value so its URL percent-encoded byte length
/// never exceeds `max_encoded_bytes` (Discord's hard limit is 512 encoded bytes).
pub fn clamp_discord_audit_reason(raw: &str, max_encoded_bytes: usize) -> String {
    if max_encoded_bytes == 0 {
        return String::new();
    }
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim();
    let total_encoded: usize = trimmed.chars().map(conservative_url_encoded_len).sum();
    if total_encoded <= max_encoded_bytes {
        return trimmed.to_string();
    }

    // Conservative worst-case encoded cost for "..." is 9 bytes (`%2E%2E%2E`).
    let ellipsis = "...";
    let ellipsis_encoded = 9usize;
    let budget = max_encoded_bytes.saturating_sub(ellipsis_encoded);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in trimmed.chars() {
        let cost = conservative_url_encoded_len(ch);
        if used + cost > budget {
            break;
        }
        out.push(ch);
        used += cost;
    }
    if max_encoded_bytes >= ellipsis_encoded {
        out.push_str(ellipsis);
    }
    out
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

#[allow(clippy::too_many_arguments)]
async fn send_automod_dm(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    hit: &RuleMatch,
    applied_summary: &str,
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

    let mut body = format!("**Rule:** {}\n**Action:** {applied_summary}", hit.rule_name);
    if let Some(cid) = case_id {
        body.push_str(&format!("\n**Case ID:** `#{cid}`"));
    }
    if let Some(esc) = escalation
        && let Some(ref next) = esc.next_tier
    {
        body.push_str(&format!(
            "\n**Next Escalation Step:** {} (`{}` at score {:.1}; your current {} score is {:.1})",
            next.label, next.recommended_action, next.severity_threshold, esc.track, esc.score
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
            let (parent_channel_id, category_id) = if let Some(thread) = g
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
                (Some(parent.get()), cat)
            } else if let Some(ch) = g
                .viewable_channels
                .get(&serenity::ChannelId::new(msg.channel_id.get()))
            {
                (None, ch.parent_id.map(|c| c.get()))
            } else {
                (None, None)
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
        })
}

/// Evaluate an incoming Discord guild message against enabled automod rules.
/// Returns `true` if a `soft` or `enforce` rule matched so downstream handlers (XP, activity) skip it.
pub async fn on_message(ctx: &serenity::Context, msg: &Message, state: &AppState) -> bool {
    evaluate_and_enforce_message_with_handles(&ctx.http, &ctx.cache, msg, state, false).await
}

/// Evaluate an edited Discord guild message against content-based automod rules
/// (`keyword`, `regex`, `link_filter`, `mention_limit`).
pub async fn on_message_update(ctx: &serenity::Context, msg: &Message, state: &AppState) -> bool {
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

    let cached_rules = match get_cached_enabled_rules(state, gid).await {
        Ok(r) if !r.is_empty() => r,
        _ => return false,
    };
    let filtered_edit_rules: Vec<automod::AutomodRuleRow>;
    let rules: &[automod::AutomodRuleRow] = if is_edit {
        // Message edits evaluate content rules only (never spam_rate).
        filtered_edit_rules = cached_rules
            .iter()
            .filter(|r| {
                matches!(
                    r.rule_type.as_str(),
                    "keyword" | "regex" | "link_filter" | "mention_limit"
                )
            })
            .cloned()
            .collect();
        if filtered_edit_rules.is_empty() {
            return false;
        }
        &filtered_edit_rules
    } else {
        &cached_rules
    };

    // Only record a spam_rate sample when at least one enabled, non-exempt `spam_rate` rule
    // applies to `(channel_id, parent_channel_id, category_id, role_ids)` AND the user is not
    // already in the immediate post-trigger cooldown or recently removed, so exempt channels and
    // trailing burst messages never bleed into or refill a cleared bucket (`MOD-09`).
    let eval_now = Instant::now();
    let has_spam_rule = !has_recent_spam_trigger(gid, uid, eval_now)
        && !is_recently_removed_by_automod(gid, uid, eval_now)
        && engine::should_record_spam_sample(
            rules,
            is_edit,
            Some(msg.channel_id.get()),
            snap.parent_channel_id,
            snap.category_id,
            &snap.role_ids,
        );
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
        let (_norm, hits) = evaluate_rules(rules, &eval_ctx);
        hits
    };
    if initial_hits.is_empty() {
        return false;
    }

    // On member cache miss, fetch live member state and re-evaluate ALL rules with live roles so
    // staff / exempt-role members are never hit by mistake and higher-severity non-exempt hits
    // still enforce. Fail closed on transient REST errors or missing guild cache.
    let final_hits = if !snap.member_cached {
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
            let is_staff = guild_member_is_staff_moderator(&g, &live_member, &state.config, &gcfg);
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
        let (_norm, reeval_hits) = evaluate_rules(rules, &eval_ctx);
        reeval_hits
    } else {
        initial_hits
    };

    let Some(hit) = select_highest_severity_hit(final_hits) else {
        return false;
    };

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
            .iter()
            .find(|r| r.id == hit.rule_id)
            .map(engine::spam_rate_rule_params)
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
                format!("`{}` (shadow mode — no action taken)", hit.rule_type),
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
                "Message deleted (soft reminder — no formal moderation strike recorded)"
            } else {
                "Flagged by automated filter (soft reminder — no formal moderation strike recorded)"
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

            let (case_id, applied_summary, dm_ok) = if !snap.bot_can_act_on_target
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
                let summary = format!(
                    "{del_prefix} & formal warning recorded (skipped Discord {requested_action} due to role hierarchy)"
                );
                let escalation =
                    automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                        .await
                        .ok();
                let dm_ok = send_automod_dm(
                    http,
                    msg.author.id,
                    &snap.guild_name,
                    &hit,
                    &summary,
                    cid,
                    false,
                    escalation.as_ref(),
                    privacy_url.as_deref(),
                )
                .await;
                (cid, summary, dm_ok)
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
                        let (actual_action, dur_opt, summary) = if timeout_ok {
                            (
                                "timeout",
                                Some(mins),
                                format!("{del_prefix} & timed out for {mins} minute(s)"),
                            )
                        } else {
                            (
                                "warn_yellow",
                                None,
                                format!("{del_prefix} & warning logged (timeout API failed)"),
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
                            &summary,
                            cid,
                            false,
                            escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        (cid, summary, dm_ok)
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
                        let dm_summary = format!("{del_prefix} & kicked from the server");
                        // Send DM BEFORE kicking so Discord shares a guild and delivers the notice.
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &dm_summary,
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
                        let (actual_action, summary) = if kicked {
                            ("kick", dm_summary)
                        } else if dm_ok {
                            (
                                "warn_yellow",
                                format!(
                                    "{del_prefix} & warning logged (Discord kick API failed AFTER pre-removal DM was sent — manual follow-up needed)"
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
                        (cid, summary, dm_ok)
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
                        let dm_summary = format!("{del_prefix} & banned from the server");
                        // Send DM BEFORE banning so Discord shares a guild and delivers the notice.
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &dm_summary,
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
                                let _ = db::sessions::revoke_user_guild_membership(
                                    &state.pool,
                                    uid,
                                    gid,
                                )
                                .await;
                                let _ = db::moderation_cases::mark_temp_ban_lifted(
                                    &state.pool,
                                    gid,
                                    uid,
                                    "Superseded by permanent automod ban",
                                )
                                .await;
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
                        let (actual_action, summary) = if banned {
                            ("ban", dm_summary)
                        } else if dm_ok {
                            (
                                "warn_yellow",
                                format!(
                                    "{del_prefix} & warning logged (Discord ban API failed AFTER pre-removal DM was sent — manual follow-up needed)"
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
                        (cid, summary, dm_ok)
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
                        let summary = format!("{del_prefix} & formal warning recorded");
                        let escalation =
                            automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                                .await
                                .ok();
                        let dm_ok = send_automod_dm(
                            http,
                            msg.author.id,
                            &snap.guild_name,
                            &hit,
                            &summary,
                            cid,
                            false,
                            escalation.as_ref(),
                            privacy_url.as_deref(),
                        )
                        .await;
                        (cid, summary, dm_ok)
                    }
                }
            };

            let escalation = automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                .await
                .ok();

            let dm_notice_label = if pre_removal_dm_mismatch {
                "Sent (pre-removal notice — Discord action failed!)"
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
            .field("Action", &applied_summary)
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
        .map(|(uid, created_unix)| format!("• <@{uid}> (`{uid}`) — created <t:{created_unix}:R>"))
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

/// Post a throttled/batched `#mod-log` join alert when a member joins while Raid Mode is active.
pub async fn on_member_join_raid_check(ctx: &serenity::Context, member: &Member, state: &AppState) {
    let gid = member.guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let Ok(raid) = automod::get_raid_mode(&state.pool, gid).await else {
        return;
    };
    if !raid.active || !raid.alert_on_join {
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
        } else {
            if entry.pending_joins.len() < MAX_RAID_ALERT_BATCH {
                entry.pending_joins.push((uid, created_unix));
            }
            if !entry.flush_scheduled {
                entry.flush_scheduled = true;
                should_spawn_flush = true;
            }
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
            if !joins.is_empty() {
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

/// Activate timed emergency Raid Mode with join alerts and auto-expiry.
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
    let actor = ctx.author().id.get();

    let updated = match automod::activate_raid_mode(
        &state.pool,
        guild_id.get(),
        actor,
        mins,
        reason.as_deref(),
        0,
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
            "reason": updated.reason.as_deref().unwrap_or("Emergency protection"),
        })),
    )
    .await;

    let expires_label = updated
        .expires_at
        .as_deref()
        .map(format_discord_ts)
        .unwrap_or_else(|| "Unknown".to_string());
    let log_card = ModLogCard::new("🚨 Raid Mode ACTIVATED", Color::DARK_RED)
        .field("Activated By", format!("<@{actor}>"))
        .field("Auto-Expires", &expires_label)
        .field("Join Alerts", "Enabled")
        .block(
            "Reason",
            updated.reason.as_deref().unwrap_or("Emergency protection"),
        );
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    let card = container(
        Color::DARK_RED,
        vec![
            text("### 🚨 Raid Mode Activated"),
            divider(),
            text(safe_v2_text(
                &format!(
                    "Raid Mode is now **active** for **{mins} minutes** (auto-expires {expires_label}). New member joins will post alerts in `#mod-log`. Run `/raidmode off` anytime to end it early."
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

    if let Err(err) = automod::deactivate_raid_mode(&state.pool, guild_id.get()).await {
        warn!(error = %err, "Failed to deactivate Raid Mode via /raidmode off");
        ctx.say(format!("⚠️ {}", automod_error_user_message(&err)))
            .await?;
        return Ok(());
    }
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
        .details(serde_json::json!({ "reason": note })),
    )
    .await;

    let log_card = ModLogCard::new("✅ Raid Mode Deactivated", Color::DARK_GREEN)
        .field("Deactivated By", format!("<@{actor}>"))
        .block("Note", note);
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    ctx.say("✅ Raid Mode has been **deactivated**.").await?;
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

    let (color, headline, body) = if raid.active {
        let expires = raid
            .expires_at
            .as_deref()
            .map(format_discord_ts)
            .unwrap_or_else(|| "Manual".to_string());
        (
            Color::DARK_RED,
            "### 🚨 Raid Mode is ACTIVE",
            format!(
                "**Expires:** {expires}\n**Reason:** {}\n**Join Alerts:** {}",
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
                        if let Some(handle) = state.discord_handle().await {
                            let card = ModLogCard::new("⏳ Raid Mode Expired Automatically", Color::DARK_GREEN)
                                .block("Previous Reason", prev.reason.as_deref().unwrap_or("Emergency protection"));
                            send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
                        }
                        info!(guild_id = gid, "Raid Mode expired automatically");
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
}
