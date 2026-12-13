use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use chrono::DateTime;
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serde::Serialize;
use serenity::{
    ChannelId, ChannelType, CreateAllowedMentions, CreateForumPost, EditMessage, EditThread,
    EmojiId, ForumEmoji, ForumTag, ForumTagId, GenericChannelId, GetMessages, GuildId, Message,
    MessageFlags, MessageId, MessageType, ThreadId,
};
use sqlx::PgPool;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::bot::ui::v2_channel_message;
use crate::db;
use crate::db::qa::{self, BODY_MAX_LEN, QaQuestionRow, QaTagRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::cards::{build_forum_answer_card, build_forum_question_card};
use super::resolve_public_author_label;

pub const DISCORD_FORUM_MAX_AVAILABLE_TAGS: usize = 20;
pub const DISCORD_FORUM_MAX_APPLIED_TAGS: usize = 5;
pub const DISCORD_FORUM_TAG_NAME_MAX_LEN: usize = 20;
/// Persistent job watermark key in `scheduled_job_runs` for Q&A Forum reply reconciliation.
pub const JOB_QA_FORUM_RECONCILE: &str = "qa_forum_reconcile";
/// Periodic background safety-net cadence to catch any dropped Forum reply events.
const PERIODIC_FORUM_RECONCILE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Maximum Discord REST pages fetched per Forum thread during catch-up (10 * 100 = 1,000 messages).
const MAX_FORUM_HISTORY_PAGES: usize = 10;
/// Maximum age (in days) of closed Q&A questions scanned during automated Forum reconciliation
/// sweeps (`PERF-10`). Manual dashboard reconciliation still scans all closed threads.
pub const CLOSED_FORUM_RECONCILE_WINDOW_DAYS: i64 = 30;
/// Cooldown preventing back-to-back `Ready` + `GuildCreate` reconciliation storms (`PERF-10`).
const GUILD_CREATE_RECONCILE_COOLDOWN_SECS: u64 = 60;
/// Debounce window for vote-triggered Forum starter edits per `(guild_id, question_id)`.
const FORUM_VOTE_SYNC_DEBOUNCE_SECS: u64 = 10;
/// Debounce window for vote-triggered Forum answer card edits per `(guild_id, answer_id)` (`QA-14`).
const FORUM_ANSWER_VOTE_SYNC_DEBOUNCE_SECS: u64 = 10;

type EntitySyncLockMap = DashMap<(u64, i64), Arc<Mutex<()>>>;

static FORUM_VOTE_SYNC_DEBOUNCE: OnceLock<DashMap<(u64, i64), Instant>> = OnceLock::new();
static FORUM_VOTE_SYNC_DEBOUNCE_LAST_PRUNE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static FORUM_ANSWER_VOTE_SYNC_DEBOUNCE: OnceLock<DashMap<(u64, i64), Instant>> = OnceLock::new();
static FORUM_ANSWER_VOTE_SYNC_DEBOUNCE_LAST_PRUNE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Module-private per-channel async mutex serializing `PATCH /channels/{id}` (`available_tags`)
/// inside `ensure_forum_tags_for_question` so concurrent question approvals never clobber tags.
static FORUM_TAG_PATCH_LOCKS: LazyLock<DashMap<u64, Arc<Mutex<()>>>> = LazyLock::new(DashMap::new);
/// Per-`(guild_id, question_id)` async mutex preventing duplicate Discord Forum thread creation
/// when concurrent approvals, edits, or manual syncs race (`QA-10`).
static QUESTION_FORUM_SYNC_LOCKS: LazyLock<EntitySyncLockMap> = LazyLock::new(DashMap::new);
/// Per-`(guild_id, answer_id)` async mutex preventing duplicate Discord Forum answer cards (`QA-10`).
static ANSWER_FORUM_SYNC_LOCKS: LazyLock<EntitySyncLockMap> = LazyLock::new(DashMap::new);
/// Last successful reconciliation completion per guild for `GuildCreate` storm deduplication (`PERF-10`).
static LAST_FORUM_RECONCILE_COMPLETED: LazyLock<DashMap<u64, Instant>> =
    LazyLock::new(DashMap::new);

/// Purge Q&A forum static debounce entries and idle sync/tag locks belonging to a departed guild.
pub fn cleanup_guild_state(guild_id: u64, channel_ids: &[u64]) {
    if let Some(map) = FORUM_VOTE_SYNC_DEBOUNCE.get() {
        map.retain(|(g, _), _| *g != guild_id);
    }
    if let Some(map) = FORUM_ANSWER_VOTE_SYNC_DEBOUNCE.get() {
        map.retain(|(g, _), _| *g != guild_id);
    }
    QUESTION_FORUM_SYNC_LOCKS.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    ANSWER_FORUM_SYNC_LOCKS.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    LAST_FORUM_RECONCILE_COMPLETED.remove(&guild_id);
    if !channel_ids.is_empty() {
        let departing: HashSet<u64> = channel_ids.iter().copied().collect();
        FORUM_TAG_PATCH_LOCKS
            .retain(|cid, lock| !departing.contains(cid) || Arc::strong_count(lock) > 1);
    }
}

pub fn forum_tag_patch_lock(forum_channel_id: u64) -> Arc<Mutex<()>> {
    if FORUM_TAG_PATCH_LOCKS.len() > 500 {
        FORUM_TAG_PATCH_LOCKS.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    FORUM_TAG_PATCH_LOCKS
        .entry(forum_channel_id)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

pub(crate) fn question_forum_sync_lock(guild_id: u64, question_id: i64) -> Arc<Mutex<()>> {
    if QUESTION_FORUM_SYNC_LOCKS.len() > 2_000 {
        QUESTION_FORUM_SYNC_LOCKS.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    QUESTION_FORUM_SYNC_LOCKS
        .entry((guild_id, question_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

pub(crate) fn answer_forum_sync_lock(guild_id: u64, answer_id: i64) -> Arc<Mutex<()>> {
    if ANSWER_FORUM_SYNC_LOCKS.len() > 2_000 {
        ANSWER_FORUM_SYNC_LOCKS.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    ANSWER_FORUM_SYNC_LOCKS
        .entry((guild_id, answer_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelGuildStatus {
    MatchesGuild,
    DifferentGuild,
    NotFound,
    TransientError,
}

pub(crate) fn is_discord_not_found(err: &serenity::Error) -> bool {
    match err {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) => {
            resp.status_code == serenity::http::StatusCode::NOT_FOUND
                || matches!(resp.error.code.0 as i64, 10003 | 10008)
        }
        serenity::Error::Http(http_err) => {
            http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
        }
        _ => false,
    }
}

pub(crate) fn is_thread_archived_error(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp))
            if resp.error.code.0 as i64 == 50083
    )
}

pub(crate) async fn inspect_channel_guild_status(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    channel_id: u64,
) -> ChannelGuildStatus {
    if let Some(c) = cache {
        let cid = ChannelId::new(channel_id);
        if c.guild(GuildId::new(guild_id)).is_some_and(|g| {
            g.viewable_channels.contains_key(&cid)
                || g.threads.iter().any(|t| t.id.get() == channel_id)
        }) {
            return ChannelGuildStatus::MatchesGuild;
        }
        for other_gid in c.guilds() {
            if other_gid.get() != guild_id
                && c.guild(other_gid).is_some_and(|g| {
                    g.viewable_channels.contains_key(&cid)
                        || g.threads.iter().any(|t| t.id.get() == channel_id)
                })
            {
                return ChannelGuildStatus::DifferentGuild;
            }
        }
    }
    match ChannelId::new(channel_id)
        .widen()
        .to_channel(http, None)
        .await
    {
        Ok(serenity::Channel::GuildViewable(ch)) => {
            if ch.base.guild_id.get() == guild_id {
                ChannelGuildStatus::MatchesGuild
            } else {
                ChannelGuildStatus::DifferentGuild
            }
        }
        Ok(serenity::Channel::GuildThread(th)) => {
            if th.base.guild_id.get() == guild_id {
                ChannelGuildStatus::MatchesGuild
            } else {
                ChannelGuildStatus::DifferentGuild
            }
        }
        Ok(_) => ChannelGuildStatus::DifferentGuild,
        Err(ref err) if is_discord_not_found(err) => ChannelGuildStatus::NotFound,
        Err(_) => ChannelGuildStatus::TransientError,
    }
}

#[derive(Debug, Clone)]
pub enum QaForumSyncError {
    QuestionNotFound,
    NotConfigured,
    NotPublishable,
    Discord(String),
    Database(String),
}

fn should_run_debounced_forum_vote_sync(guild_id: u64, question_id: i64) -> bool {
    let map = FORUM_VOTE_SYNC_DEBOUNCE.get_or_init(DashMap::new);
    let now = Instant::now();
    let window = Duration::from_secs(FORUM_VOTE_SYNC_DEBOUNCE_SECS);
    let key = (guild_id, question_id);
    crate::state::ensure_bounded_throttled_capacity(
        map,
        &key,
        &FORUM_VOTE_SYNC_DEBOUNCE_LAST_PRUNE,
        crate::state::DEFAULT_MAP_PRUNE_INTERVAL_SECS,
        2_000,
        4_096,
        |ts| now.saturating_duration_since(*ts) < window,
        |ts| *ts,
    );
    if let Some(prev) = map.get(&key)
        && now.saturating_duration_since(*prev) < window
    {
        return false;
    }
    map.insert(key, now);
    true
}

/// Debounced wrapper around `sync_question_forum_post` for vote mutations so bursts of votes
/// never fan out unbounded Discord REST edits.
pub async fn sync_question_forum_post_debounced(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> Option<u64> {
    if !should_run_debounced_forum_vote_sync(guild_id, question_id) {
        return None;
    }
    sync_question_forum_post(http, cache, pool, guild_id, question_id).await
}

fn should_run_debounced_forum_answer_vote_sync(guild_id: u64, answer_id: i64) -> bool {
    let map = FORUM_ANSWER_VOTE_SYNC_DEBOUNCE.get_or_init(DashMap::new);
    let now = Instant::now();
    let window = Duration::from_secs(FORUM_ANSWER_VOTE_SYNC_DEBOUNCE_SECS);
    let key = (guild_id, answer_id);
    crate::state::ensure_bounded_throttled_capacity(
        map,
        &key,
        &FORUM_ANSWER_VOTE_SYNC_DEBOUNCE_LAST_PRUNE,
        crate::state::DEFAULT_MAP_PRUNE_INTERVAL_SECS,
        2_000,
        4_096,
        |ts| now.saturating_duration_since(*ts) < window,
        |ts| *ts,
    );
    if let Some(prev) = map.get(&key)
        && now.saturating_duration_since(*prev) < window
    {
        return false;
    }
    map.insert(key, now);
    true
}

/// Debounced wrapper around `sync_answer_forum_message` for Public Q&A / Discord answer vote
/// bursts (`QA-14`).
pub async fn sync_answer_forum_message_debounced(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
) -> Option<u64> {
    if !should_run_debounced_forum_answer_vote_sync(guild_id, answer_id) {
        return None;
    }
    sync_answer_forum_message(http, cache, pool, guild_id, answer_id).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredForumTag {
    pub name: String,
    pub moderated: bool,
    pub emoji_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct PatchForumTag {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<ForumTagId>,
    name: String,
    moderated: bool,
    emoji_id: Option<EmojiId>,
    emoji_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct PatchForumTagsPayload {
    available_tags: Vec<PatchForumTag>,
}

/// Build the direct Discord URL to a Forum thread/post.
pub fn forum_thread_url(guild_id: u64, thread_id: u64) -> String {
    format!("https://discord.com/channels/{guild_id}/{thread_id}")
}

/// Determine the ordered list of Discord Forum tags to apply to a question (max 5):
/// slot 1 is always the moderated lifecycle status tag (`Open`, `Answered`, or `Closed`),
/// followed by up to 4 Q&A topic tags truncated to Discord's 20-char tag name limit.
pub fn desired_forum_tags(question: &QaQuestionRow, tags: &[QaTagRow]) -> Vec<DesiredForumTag> {
    let status_tag = if question.status == "closed" {
        DesiredForumTag {
            name: "Closed".to_string(),
            moderated: true,
            emoji_name: Some("🔒".to_string()),
        }
    } else if question.accepted_answer_id.is_some() {
        DesiredForumTag {
            name: "Answered".to_string(),
            moderated: true,
            emoji_name: Some("✅".to_string()),
        }
    } else {
        DesiredForumTag {
            name: "Open".to_string(),
            moderated: true,
            emoji_name: Some("❓".to_string()),
        }
    };

    let mut out = Vec::with_capacity(DISCORD_FORUM_MAX_APPLIED_TAGS);
    let mut seen_lower = HashSet::new();
    seen_lower.insert(status_tag.name.to_ascii_lowercase());
    out.push(status_tag);

    for tag in tags {
        if out.len() >= DISCORD_FORUM_MAX_APPLIED_TAGS {
            break;
        }
        let clean = truncate_chars(tag.name.trim(), DISCORD_FORUM_TAG_NAME_MAX_LEN);
        if clean.is_empty() {
            continue;
        }
        let lower = clean.to_ascii_lowercase();
        if seen_lower.insert(lower) {
            out.push(DesiredForumTag {
                name: clean,
                moderated: false,
                emoji_name: None,
            });
        }
    }

    out
}

/// Normalize a Discord Forum tag name by stripping emojis/punctuation, collapsing whitespace,
/// and lowercasing (e.g. `"✅ Solved!"` -> `"solved"`, `"❓ Open"` -> `"open"`,
/// `"Won't Fix"` -> `"wont fix"`).
pub fn normalize_forum_tag_label(raw: &str) -> String {
    raw.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.replace('\'', "").to_ascii_lowercase())
        .filter(|tok| !tok.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn qa_status_synonyms(canonical_lower: &str) -> Option<&'static [&'static str]> {
    match canonical_lower {
        "open" => Some(&["open", "unanswered", "question", "needs answer"]),
        "answered" => Some(&["answered", "solved", "resolved"]),
        "closed" => Some(&["closed", "locked", "archived"]),
        _ => None,
    }
}

fn find_matching_qa_forum_tag<'a>(
    available: &'a [ForumTag],
    want: &DesiredForumTag,
) -> Option<&'a ForumTag> {
    let want_norm = normalize_forum_tag_label(&want.name);
    // 1. Exact normalized match first (e.g., `"❓ Open"` matches `"Open"` before `"Question"`).
    if let Some(exact) = available
        .iter()
        .find(|t| normalize_forum_tag_label(&t.name) == want_norm)
    {
        return Some(exact);
    }
    // 2. For moderated lifecycle status tags, match existing synonym tags (e.g. `"Solved"`,
    //    `"Resolved"`, `"Unanswered"`, `"Locked"`) so existing forums are not polluted with duplicates.
    if want.moderated
        && let Some(synonyms) = qa_status_synonyms(&want_norm)
    {
        for syn in synonyms {
            if let Some(found) = available
                .iter()
                .find(|t| normalize_forum_tag_label(&t.name) == *syn)
            {
                return Some(found);
            }
        }
    }
    None
}

fn plan_forum_tag_patch(
    existing: &[ForumTag],
    desired: &[DesiredForumTag],
) -> (bool, Vec<PatchForumTag>) {
    let mut seen_norm: HashSet<String> = HashSet::new();
    let mut patched: Vec<PatchForumTag> = Vec::with_capacity(existing.len() + desired.len());

    // Preserve every existing Forum tag WITH its original ID so existing posts keep their tags.
    for tag in existing {
        seen_norm.insert(normalize_forum_tag_label(&tag.name));
        let (emoji_id, emoji_name) = match &tag.emoji {
            Some(ForumEmoji::Id(id)) => (Some(*id), None),
            Some(ForumEmoji::Name(name)) => (None, Some(name.to_string())),
            _ => (None, None),
        };
        patched.push(PatchForumTag {
            id: Some(tag.id),
            name: tag.name.to_string(),
            moderated: tag.moderated,
            emoji_id,
            emoji_name,
        });
    }

    let mut added = false;
    for want in desired {
        if patched.len() >= DISCORD_FORUM_MAX_AVAILABLE_TAGS {
            break;
        }
        // Skip auto-creating a duplicate tag if an existing tag already matches (exact or status synonym).
        if find_matching_qa_forum_tag(existing, want).is_some() {
            continue;
        }
        let norm = normalize_forum_tag_label(&want.name);
        if seen_norm.insert(norm) {
            patched.push(PatchForumTag {
                id: None,
                name: want.name.clone(),
                moderated: want.moderated,
                emoji_id: None,
                emoji_name: want.emoji_name.clone(),
            });
            added = true;
        }
    }

    (added, patched)
}

fn resolve_applied_tag_ids(available: &[ForumTag], desired: &[DesiredForumTag]) -> Vec<ForumTagId> {
    let mut out = Vec::with_capacity(DISCORD_FORUM_MAX_APPLIED_TAGS);
    let mut seen_ids = HashSet::new();
    for want in desired {
        if out.len() >= DISCORD_FORUM_MAX_APPLIED_TAGS {
            break;
        }
        if let Some(found) = find_matching_qa_forum_tag(available, want)
            && seen_ids.insert(found.id)
        {
            out.push(found.id);
        }
    }
    out
}

/// Resolve which Discord Forum channel should host a question in `category_id` (per-category
/// override first, falling back to `qa_settings.default_forum_channel_id`).
pub async fn resolve_target_forum_channel(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
) -> Option<ChannelId> {
    let cfg = qa::get_settings(pool, guild_id).await.ok()?;
    if !cfg.enabled || !cfg.forum_sync_enabled {
        return None;
    }
    let cat_override = qa::get_category(pool, guild_id, category_id)
        .await
        .ok()
        .flatten()
        .and_then(|c| c.forum_channel_id);
    let raw = cat_override.or(cfg.default_forum_channel_id)?;
    from_db_id(raw).map(|nz| ChannelId::new(nz.get()))
}

const QA_MANAGED_STATUS_TAG_NAMES: &[&str] = &["open", "answered", "closed"];

struct QaForumTagResolution {
    desired_tag_ids: Vec<ForumTagId>,
    managed_tag_ids: HashSet<ForumTagId>,
}

/// Merge Q&A bot-managed Forum tags (status + Q&A taxonomy tags) with any manually applied
/// unmanaged Discord Forum tags already present on the thread (`QA-19`), respecting Discord's
/// 5-tag thread cap. Keeps the primary Q&A status tag first, then preserves unmanaged manual
/// Discord tags so bot syncs never wipe them, and fills remaining slots with desired Q&A tags.
pub fn merge_qa_forum_applied_tags(
    existing_applied: &[ForumTagId],
    managed_tag_ids: &HashSet<ForumTagId>,
    desired_managed_ids: &[ForumTagId],
) -> Vec<ForumTagId> {
    let mut out = Vec::with_capacity(DISCORD_FORUM_MAX_APPLIED_TAGS);
    let mut seen = HashSet::new();
    if let Some(&status_id) = desired_managed_ids.first()
        && seen.insert(status_id)
    {
        out.push(status_id);
    }
    for &tag_id in existing_applied {
        if out.len() >= DISCORD_FORUM_MAX_APPLIED_TAGS {
            break;
        }
        if !managed_tag_ids.contains(&tag_id) && seen.insert(tag_id) {
            out.push(tag_id);
        }
    }
    for &tag_id in desired_managed_ids.iter().skip(1) {
        if out.len() >= DISCORD_FORUM_MAX_APPLIED_TAGS {
            break;
        }
        if seen.insert(tag_id) {
            out.push(tag_id);
        }
    }
    out
}

/// Ensure all desired Forum tags exist on `forum_channel_id` (preserving existing tag IDs and
/// respecting Discord's 20-tag channel cap) and return both the desired `ForumTagId`s and the full
/// set of Q&A-managed tag IDs so unmanaged manual tags on existing threads are preserved (`QA-19`).
async fn ensure_forum_tags_for_question(
    http: &serenity::Http,
    forum_channel_id: ChannelId,
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    guild_tags: &[QaTagRow],
) -> Option<QaForumTagResolution> {
    let lock = forum_tag_patch_lock(forum_channel_id.get());
    let _guard = lock.lock().await;
    let channel = match forum_channel_id.widen().to_channel(http, None).await {
        Ok(ch) => ch,
        Err(err) => {
            warn!(
                channel_id = forum_channel_id.get(),
                question_id = question.id,
                error = %err,
                "Failed to fetch Q&A Forum channel from Discord"
            );
            return None;
        }
    };

    let guild_ch = channel.guild()?;
    if guild_ch.base.guild_id.get() != question.guild_id as u64 {
        warn!(
            guild_id = question.guild_id,
            channel_guild_id = guild_ch.base.guild_id.get(),
            channel_id = forum_channel_id.get(),
            "Configured Q&A Forum channel belongs to a different guild"
        );
        return None;
    }
    if guild_ch.base.kind != ChannelType::Forum {
        warn!(
            channel_id = forum_channel_id.get(),
            kind = ?guild_ch.base.kind,
            "Configured Q&A Forum channel is not a Discord Forum channel"
        );
        return None;
    }

    let desired = desired_forum_tags(question, tags);
    let (needs_patch, patch_tags) = plan_forum_tag_patch(&guild_ch.available_tags, &desired);

    let effective_tags: Vec<ForumTag> = if needs_patch {
        let payload = PatchForumTagsPayload {
            available_tags: patch_tags,
        };
        match http
            .edit_channel(
                forum_channel_id.widen(),
                &payload,
                Some("Sync Community Q&A Forum tags"),
            )
            .await
        {
            Ok(updated) => updated
                .guild()
                .map(|g| g.available_tags.into_vec())
                .unwrap_or_else(|| guild_ch.available_tags.into_vec()),
            Err(err) => {
                warn!(
                    channel_id = forum_channel_id.get(),
                    question_id = question.id,
                    error = %err,
                    "Could not auto-create missing Forum tags (check Manage Channels permission); applying existing tags only"
                );
                guild_ch.available_tags.into_vec()
            }
        }
    } else {
        guild_ch.available_tags.into_vec()
    };

    let desired_tag_ids = resolve_applied_tag_ids(&effective_tags, &desired);
    let mut managed_norm: HashSet<String> = HashSet::new();
    for &canonical in QA_MANAGED_STATUS_TAG_NAMES {
        managed_norm.insert(canonical.to_string());
        if let Some(syns) = qa_status_synonyms(canonical) {
            for &syn in syns {
                managed_norm.insert(syn.to_string());
            }
        }
    }
    for want in &desired {
        managed_norm.insert(normalize_forum_tag_label(&want.name));
    }
    for gt in guild_tags {
        let clean = truncate_chars(gt.name.trim(), DISCORD_FORUM_TAG_NAME_MAX_LEN);
        if !clean.is_empty() {
            managed_norm.insert(normalize_forum_tag_label(&clean));
        }
    }
    let managed_tag_ids: HashSet<ForumTagId> = effective_tags
        .iter()
        .filter(|t| managed_norm.contains(&normalize_forum_tag_label(&t.name)))
        .map(|t| t.id)
        .collect();

    Some(QaForumTagResolution {
        desired_tag_ids,
        managed_tag_ids,
    })
}

/// Publish an approved question to its configured Discord Forum channel (if not yet published),
/// or update its existing Forum starter post, title, applied tags, and locked/archived state.
/// Returns a typed result distinguishing configuration gaps from Discord/DB errors.
pub async fn sync_question_forum_post_checked(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> Result<u64, QaForumSyncError> {
    let sync_lock = question_forum_sync_lock(guild_id, question_id);
    let _sync_guard = sync_lock.lock().await;

    let question = qa::get_question(pool, guild_id, question_id)
        .await
        .map_err(|err| QaForumSyncError::Database(err.to_string()))?
        .filter(|question| question.author_id > 0)
        .ok_or(QaForumSyncError::QuestionNotFound)?;
    let settings = qa::get_settings(pool, guild_id)
        .await
        .map_err(|err| QaForumSyncError::Database(err.to_string()))?;
    let tags = qa::list_tags_for_question(pool, guild_id, question.id)
        .await
        .unwrap_or_default();
    let accepted_preview = match question.accepted_answer_id {
        Some(aid) => qa::get_answer(pool, guild_id, aid)
            .await
            .ok()
            .flatten()
            .map(|a| {
                let author =
                    resolve_public_author_label(cache, guild_id, a.author_id, a.show_author_name);
                (author, a.body)
            }),
        None => None,
    };

    let author_label = resolve_public_author_label(
        cache,
        guild_id,
        question.author_id,
        question.show_author_name,
    );
    let build_components = || {
        build_forum_question_card(
            &question,
            &tags,
            &author_label,
            accepted_preview
                .as_ref()
                .map(|(author, body)| (author.as_str(), body.as_str())),
        )
    };

    let post_title = truncate_chars(question.title.trim(), 100);
    let post_name = if post_title.chars().count() < 2 {
        format!("Question #{}", question.id)
    } else {
        post_title
    };

    // Existing Forum post: verify guild ownership and clear stale links on confirmed 404/10003
    // (`QA-09`), always unarchive first so edits on closed/archived threads never fail with
    // Discord `50083`, preserve unmanaged manual tags (`QA-19`), and restore lock/archive state.
    if let Some(tid_nz) = question.forum_thread_id.and_then(from_db_id) {
        let tid = tid_nz.get();
        let mut stale_thread_cleared = false;
        match inspect_channel_guild_status(http, cache, guild_id, tid).await {
            ChannelGuildStatus::MatchesGuild => {}
            ChannelGuildStatus::NotFound => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    thread_id = tid,
                    "Linked Q&A Forum thread no longer exists in Discord (404/10003); clearing stale link"
                );
                let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                stale_thread_cleared = true;
            }
            ChannelGuildStatus::DifferentGuild => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    thread_id = tid,
                    "Refusing to sync Q&A Forum thread outside guild"
                );
                return Err(QaForumSyncError::Discord(
                    "Configured Q&A Forum thread does not belong to this server.".to_string(),
                ));
            }
            ChannelGuildStatus::TransientError => {
                return Err(QaForumSyncError::Discord(
                    "Temporarily unable to verify Q&A Forum thread in Discord.".to_string(),
                ));
            }
        }

        if !stale_thread_cleared {
            let starter_mid = question
                .forum_starter_message_id
                .and_then(from_db_id)
                .map(|nz| nz.get())
                .unwrap_or(tid);

            let mut pre_edit = EditThread::new().archived(false);
            if question.status == "approved" {
                pre_edit = pre_edit.locked(false);
            }
            let mut existing_applied_tags: Option<Vec<ForumTagId>> = None;
            match pre_edit.execute(http, ThreadId::new(tid)).await {
                Ok(th) => {
                    existing_applied_tags = Some(th.applied_tags.to_vec());
                }
                Err(ref err) if is_discord_not_found(err) => {
                    warn!(
                        guild_id,
                        question_id = question.id,
                        thread_id = tid,
                        error = %err,
                        "Linked Q&A Forum thread vanished before edit (404/10003); clearing stale link"
                    );
                    let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                    stale_thread_cleared = true;
                }
                Err(_) => {}
            }

            if !stale_thread_cleared {
                if existing_applied_tags.is_none() {
                    existing_applied_tags =
                        match ChannelId::new(tid).widen().to_channel(http, None).await {
                            Ok(serenity::Channel::GuildThread(th)) => {
                                Some(th.applied_tags.to_vec())
                            }
                            _ => cache.and_then(|c| {
                                c.guild(GuildId::new(guild_id)).and_then(|g| {
                                    g.threads
                                        .iter()
                                        .find(|t| t.id.get() == tid)
                                        .map(|t| t.applied_tags.to_vec())
                                })
                            }),
                        };
                }

                match ChannelId::new(tid)
                    .widen()
                    .edit_message(
                        http,
                        MessageId::new(starter_mid),
                        EditMessage::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(build_components())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(ref err) if is_discord_not_found(err) => {
                        warn!(
                            guild_id,
                            question_id = question.id,
                            thread_id = tid,
                            message_id = starter_mid,
                            error = %err,
                            "Q&A Forum starter post not found (404/10003/10008); clearing stale link"
                        );
                        let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                        stale_thread_cleared = true;
                    }
                    Err(err) => {
                        warn!(
                            question_id = question.id,
                            thread_id = tid,
                            error = %err,
                            "Failed to update Q&A Forum starter message"
                        );
                        // Restore locked/archived state if we just unarchived a closed, rejected, or pending thread.
                        if (question.status == "closed" && settings.forum_auto_archive_on_close)
                            || question.status == "rejected"
                        {
                            let _ = EditThread::new()
                                .locked(true)
                                .archived(true)
                                .execute(http, ThreadId::new(tid))
                                .await;
                        } else if question.status == "closed" || question.status == "pending" {
                            let _ = EditThread::new()
                                .locked(true)
                                .execute(http, ThreadId::new(tid))
                                .await;
                        }
                        return Err(QaForumSyncError::Discord(err.to_string()));
                    }
                }
            }

            if !stale_thread_cleared {
                let forum_cid = question
                    .forum_channel_id
                    .and_then(from_db_id)
                    .map(|nz| ChannelId::new(nz.get()))
                    .or(resolve_target_forum_channel(pool, guild_id, question.category_id).await);

                let mut edit_thread = EditThread::new();
                let mut has_thread_changes = false;

                if question.status == "approved" {
                    edit_thread = edit_thread.name(post_name.clone());
                    has_thread_changes = true;
                }

                if (question.status == "approved" || question.status == "closed")
                    && let Some(fcid) = forum_cid
                    && let Some(existing_tags) = existing_applied_tags.as_deref()
                {
                    let guild_tags = qa::list_tags(pool, guild_id).await.unwrap_or_default();
                    if let Some(tag_res) =
                        ensure_forum_tags_for_question(http, fcid, &question, &tags, &guild_tags)
                            .await
                    {
                        let merged = merge_qa_forum_applied_tags(
                            existing_tags,
                            &tag_res.managed_tag_ids,
                            &tag_res.desired_tag_ids,
                        );
                        edit_thread = edit_thread.applied_tags(merged);
                        has_thread_changes = true;
                    }
                }

                if question.status == "closed" {
                    edit_thread = edit_thread.locked(true);
                    if settings.forum_auto_archive_on_close {
                        edit_thread = edit_thread.archived(true);
                    }
                    has_thread_changes = true;
                } else if question.status == "pending" || question.status == "rejected" {
                    // Lock thread while an edited question awaits moderator re-review, and archive if rejected.
                    edit_thread = edit_thread.locked(true);
                    if question.status == "rejected" {
                        edit_thread = edit_thread.archived(true);
                    }
                    has_thread_changes = true;
                } else if question.status == "approved" {
                    edit_thread = edit_thread.locked(false).archived(false);
                    has_thread_changes = true;
                }

                if has_thread_changes
                    && let Err(err) = edit_thread.execute(http, ThreadId::new(tid)).await
                {
                    warn!(
                        question_id = question.id,
                        thread_id = tid,
                        error = %err,
                        "Failed to update Q&A Forum thread metadata/tags"
                    );
                }

                return Ok(tid);
            }
        }
    }

    // Not yet published: only auto-publish approved questions when a Forum channel is configured.
    if question.status != "approved" {
        return Err(QaForumSyncError::NotPublishable);
    }
    let forum_cid = resolve_target_forum_channel(pool, guild_id, question.category_id)
        .await
        .ok_or(QaForumSyncError::NotConfigured)?;
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, forum_cid.get()).await {
        warn!(
            guild_id,
            question_id = question.id,
            forum_channel_id = forum_cid.get(),
            "Refusing to publish Q&A question to Forum channel outside guild"
        );
        return Err(QaForumSyncError::NotConfigured);
    }
    let guild_tags = qa::list_tags(pool, guild_id).await.unwrap_or_default();
    let applied_tags =
        ensure_forum_tags_for_question(http, forum_cid, &question, &tags, &guild_tags)
            .await
            .map(|r| r.desired_tag_ids)
            .unwrap_or_default();

    let starter_msg = v2_channel_message(build_components(), CreateAllowedMentions::new());
    let mut create_post = CreateForumPost::new(post_name, starter_msg);
    if !applied_tags.is_empty() {
        create_post = create_post.set_applied_tags(applied_tags);
    }

    match create_post.execute(http, forum_cid).await {
        Ok(thread) => {
            let tid = thread.id.get();
            let starter_mid = tid; // In Discord Forums, starter message ID == thread ID.
            if let Err(err) = qa::set_question_forum_post(
                pool,
                guild_id,
                question.id,
                forum_cid.get(),
                tid,
                starter_mid,
            )
            .await
            {
                warn!(
                    question_id = question.id,
                    thread_id = tid,
                    error = %err,
                    "Published Q&A Forum post but failed to persist thread IDs; deleting orphaned thread"
                );
                let _ = ChannelId::new(tid)
                    .widen()
                    .delete(
                        http,
                        Some("Rollback orphaned Q&A Forum thread after DB error"),
                    )
                    .await;
                return Err(QaForumSyncError::Database(err.to_string()));
            }
            info!(
                guild_id,
                question_id = question.id,
                forum_channel_id = forum_cid.get(),
                thread_id = tid,
                "Published Q&A question to Discord Forum"
            );
            Ok(tid)
        }
        Err(err) => {
            warn!(
                question_id = question.id,
                forum_channel_id = forum_cid.get(),
                error = %err,
                "Failed to create Discord Forum post for approved Q&A question"
            );
            Err(QaForumSyncError::Discord(err.to_string()))
        }
    }
}

/// Publish an approved question to its configured Discord Forum channel (if not yet published),
/// or update its existing Forum starter post, applied tags, and locked/archived state.
/// Returns the Forum thread ID if published/synced.
pub async fn sync_question_forum_post(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> Option<u64> {
    sync_question_forum_post_checked(http, cache, pool, guild_id, question_id)
        .await
        .ok()
}

/// Publish an approved official/anonymous answer into its parent question's Forum thread,
/// or edit the existing answer card in place (e.g. after voting, accepting, or attribution toggle).
pub async fn sync_answer_forum_message(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
) -> Option<u64> {
    let sync_lock = answer_forum_sync_lock(guild_id, answer_id);
    let _sync_guard = sync_lock.lock().await;

    let answer = qa::get_answer(pool, guild_id, answer_id).await.ok()??;
    if answer.author_id <= 0 || answer.status != "approved" {
        return None;
    }
    // Direct Forum text replies are authored directly by members inside the thread;
    // never post a duplicate bot card or attempt to edit another user's Discord message.
    if answer.source == "forum" {
        return answer
            .forum_message_id
            .and_then(from_db_id)
            .map(|nz| nz.get());
    }
    let question = qa::get_question(pool, guild_id, answer.question_id)
        .await
        .ok()??;

    // Ensure the parent question has a live Forum thread first (healing stale 404 thread links
    // when approved; `QA-09`).
    let thread_id = match question.forum_thread_id.and_then(from_db_id) {
        Some(nz) => match inspect_channel_guild_status(http, cache, guild_id, nz.get()).await {
            ChannelGuildStatus::MatchesGuild => nz.get(),
            ChannelGuildStatus::NotFound => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    answer_id = answer.id,
                    thread_id = nz.get(),
                    "Parent Q&A Forum thread no longer exists (404/10003); clearing stale link"
                );
                let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                let _ = qa::clear_answer_forum_message_link_only(pool, guild_id, answer.id).await;
                if question.status == "approved" {
                    sync_question_forum_post(http, cache, pool, guild_id, question.id).await?
                } else {
                    return None;
                }
            }
            ChannelGuildStatus::DifferentGuild => {
                warn!(
                    guild_id,
                    answer_id = answer.id,
                    thread_id = nz.get(),
                    "Refusing to sync Q&A answer to Forum thread outside guild"
                );
                return None;
            }
            ChannelGuildStatus::TransientError => return None,
        },
        None => sync_question_forum_post(http, cache, pool, guild_id, question.id).await?,
    };

    let author_label =
        resolve_public_author_label(cache, guild_id, answer.author_id, answer.show_author_name);
    let build_components = || build_forum_answer_card(&question, &answer, &author_label);
    let should_rearchive_closed_or_rejected = question.status == "rejected"
        || (question.status == "closed"
            && qa::get_settings(pool, guild_id)
                .await
                .is_ok_and(|s| s.forum_auto_archive_on_close));

    let mut existing_mid = answer
        .forum_message_id
        .and_then(from_db_id)
        .map(|nz| nz.get());
    if question
        .forum_thread_id
        .and_then(from_db_id)
        .map(|nz| nz.get())
        != Some(thread_id)
    {
        // Parent thread was just recreated after 404; prior message ID cannot exist in new thread.
        existing_mid = None;
    }

    if let Some(mid) = existing_mid {
        let ch = ChannelId::new(thread_id).widen();
        match ch
            .edit_message(
                http,
                MessageId::new(mid),
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(build_components())
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
        {
            Ok(_) => return Some(mid),
            Err(ref err) if is_discord_not_found(err) => {
                warn!(
                    guild_id,
                    answer_id = answer.id,
                    thread_id,
                    message_id = mid,
                    error = %err,
                    "Q&A Forum answer card not found (404/10008); clearing stale message link"
                );
                let _ = qa::clear_answer_forum_message_link_only(pool, guild_id, answer.id).await;
            }
            Err(ref err) if is_thread_archived_error(err) => {
                let was_locked = match EditThread::new()
                    .archived(false)
                    .execute(http, ThreadId::new(thread_id))
                    .await
                {
                    Ok(th) => th.thread_metadata.locked(),
                    Err(ref e) if is_discord_not_found(e) => {
                        let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                        let _ = qa::clear_answer_forum_message_link_only(pool, guild_id, answer.id)
                            .await;
                        return None;
                    }
                    Err(e) => {
                        warn!(
                            answer_id = answer.id,
                            thread_id,
                            message_id = mid,
                            error = %e,
                            "Failed to unarchive Q&A Forum thread before updating answer card"
                        );
                        return Some(mid);
                    }
                };
                let mut cleared_missing = false;
                match ch
                    .edit_message(
                        http,
                        MessageId::new(mid),
                        EditMessage::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(build_components())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(ref e) if is_discord_not_found(e) => {
                        let _ = qa::clear_answer_forum_message_link_only(pool, guild_id, answer.id)
                            .await;
                        cleared_missing = true;
                    }
                    Err(e) => {
                        warn!(
                            answer_id = answer.id,
                            thread_id,
                            message_id = mid,
                            error = %e,
                            "Failed to update Q&A Forum answer card after unarchiving thread"
                        );
                    }
                }
                let mut restore = EditThread::new().archived(true);
                if was_locked || should_rearchive_closed_or_rejected || question.status == "closed"
                {
                    restore = restore.locked(true);
                }
                let _ = restore.execute(http, ThreadId::new(thread_id)).await;
                if !cleared_missing {
                    return Some(mid);
                }
            }
            Err(err) => {
                warn!(
                    answer_id = answer.id,
                    thread_id,
                    message_id = mid,
                    error = %err,
                    "Failed to update Q&A Forum answer card"
                );
                return Some(mid);
            }
        }
    }

    if question.status != "approved" && question.status != "closed" {
        return None;
    }

    let ch = ChannelId::new(thread_id).widen();
    let mut unarchived_for_send: Option<bool> = None;
    let send_res = match ch
        .send_message(
            http,
            v2_channel_message(build_components(), CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(sent) => Ok(sent),
        Err(ref err) if is_thread_archived_error(err) => {
            match EditThread::new()
                .archived(false)
                .execute(http, ThreadId::new(thread_id))
                .await
            {
                Ok(th) => {
                    unarchived_for_send = Some(th.thread_metadata.locked());
                    ch.send_message(
                        http,
                        v2_channel_message(build_components(), CreateAllowedMentions::new()),
                    )
                    .await
                }
                Err(e) => Err(e),
            }
        }
        Err(err) => Err(err),
    };

    if let Some(was_locked) = unarchived_for_send
        && (was_locked || should_rearchive_closed_or_rejected)
    {
        let mut restore = EditThread::new().archived(true);
        if was_locked || question.status == "closed" || question.status == "rejected" {
            restore = restore.locked(true);
        }
        let _ = restore.execute(http, ThreadId::new(thread_id)).await;
    }

    match send_res {
        Ok(sent) => {
            let mid = sent.id.get();
            if let Err(err) = qa::set_answer_forum_message(pool, guild_id, answer.id, mid).await {
                warn!(
                    answer_id = answer.id,
                    message_id = mid,
                    error = %err,
                    "Posted Q&A Forum answer card but failed to persist forum_message_id; deleting orphaned card"
                );
                let _ = delete_forum_answer_message(
                    http,
                    thread_id,
                    mid,
                    "Rollback orphaned Q&A answer card after DB error",
                )
                .await;
                return None;
            }
            Some(mid)
        }
        Err(err) => {
            warn!(
                answer_id = answer.id,
                thread_id,
                error = %err,
                "Failed to post approved Q&A answer card into Forum thread"
            );
            None
        }
    }
}

/// Delete a Discord message (either a member's direct Forum reply or a bot-posted answer card)
/// inside a Q&A Forum thread, automatically handling archived threads (`50083 Thread is archived`)
/// by transiently unarchiving and restoring the prior archived/locked state afterward (`QA-04`).
/// Treats `404 Not Found` / `10003` / `10008` as already deleted and returns `true` if gone.
async fn delete_forum_answer_message_inner(
    http: &serenity::Http,
    thread_id: u64,
    message_id: u64,
    reason: &str,
    keep_locked_archived: bool,
) -> bool {
    let ch = ChannelId::new(thread_id).widen();
    match ch
        .delete_message(http, MessageId::new(message_id), Some(reason))
        .await
    {
        Ok(()) => true,
        Err(ref err) if is_discord_not_found(err) => true,
        Err(ref err) if is_thread_archived_error(err) => {
            let was_locked = match EditThread::new()
                .archived(false)
                .execute(http, ThreadId::new(thread_id))
                .await
            {
                Ok(th) => th.thread_metadata.locked(),
                Err(ref e) if is_discord_not_found(e) => return true,
                Err(e) => {
                    warn!(
                        thread_id,
                        message_id,
                        error = %e,
                        "Failed to unarchive Q&A Forum thread before deleting response message"
                    );
                    return false;
                }
            };
            let deleted = match ch
                .delete_message(http, MessageId::new(message_id), Some(reason))
                .await
            {
                Ok(()) => true,
                Err(ref e) if is_discord_not_found(e) => true,
                Err(e) => {
                    warn!(
                        thread_id,
                        message_id,
                        error = %e,
                        "Failed to delete Q&A response message after unarchiving Forum thread"
                    );
                    false
                }
            };
            let mut restore = EditThread::new().archived(true);
            if keep_locked_archived || was_locked {
                restore = restore.locked(true);
            }
            if let Err(e) = restore.execute(http, ThreadId::new(thread_id)).await {
                warn!(
                    thread_id,
                    message_id,
                    error = %e,
                    "Failed to re-archive Q&A Forum thread after deleting response message"
                );
            }
            deleted
        }
        Err(err) => {
            warn!(
                thread_id,
                message_id,
                error = %err,
                "Failed to delete Q&A response message from Discord Forum thread"
            );
            false
        }
    }
}

/// Delete a Discord message (either a member's direct Forum reply or a bot-posted answer card)
/// inside a Q&A Forum thread. Treats `404 Not Found` as already deleted and returns `true` if gone.
pub async fn delete_forum_answer_message(
    http: &serenity::Http,
    thread_id: u64,
    message_id: u64,
    reason: &str,
) -> bool {
    delete_forum_answer_message_inner(http, thread_id, message_id, reason, false).await
}

/// Guild-verified wrapper around `delete_forum_answer_message_inner` (`QA-04`): refuses cross-guild
/// deletion, treats deleted threads (`404`/`10003`) as already removed, and transparently handles
/// archived/locked threads (`50083`) while restoring their locked/archived state afterward.
pub async fn delete_forum_answer_message_in_guild(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    thread_id: u64,
    message_id: u64,
    reason: &str,
    keep_locked_archived: bool,
) -> bool {
    match inspect_channel_guild_status(http, cache, guild_id, thread_id).await {
        ChannelGuildStatus::MatchesGuild => {
            delete_forum_answer_message_inner(
                http,
                thread_id,
                message_id,
                reason,
                keep_locked_archived,
            )
            .await
        }
        ChannelGuildStatus::NotFound => true,
        ChannelGuildStatus::DifferentGuild => {
            warn!(
                guild_id,
                thread_id,
                message_id,
                "Refusing to delete Q&A response message in Forum thread outside guild"
            );
            false
        }
        ChannelGuildStatus::TransientError => {
            warn!(
                guild_id,
                thread_id,
                message_id,
                "Transient Discord error verifying Q&A Forum thread before deleting response message"
            );
            false
        }
    }
}

/// Sync a question's Forum starter post AND all of its approved official answers inside the thread,
/// also backfilling any unrecorded human text replies already present in the Forum thread.
/// Ideal after accepting/switching the accepted answer or manually syncing from the Staff Dashboard.
pub async fn sync_question_and_answers_forum(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> Result<u64, QaForumSyncError> {
    // If the question already has a Forum thread, reconcile all human text replies first
    // (adds, edits, and deletes) so `answer_count` and accepted preview are immediately accurate.
    if let Ok(Some(existing)) = qa::get_question(pool, guild_id, question_id).await
        && existing.forum_thread_id.is_some()
    {
        let _ = reconcile_forum_thread_replies(http, pool, guild_id, &existing).await;
    }

    let tid = sync_question_forum_post_checked(http, cache, pool, guild_id, question_id).await?;
    if let Ok((answers, _)) = qa::list_answers(pool, guild_id, question_id, true, 100, 0).await {
        for ans in answers {
            let _ = sync_answer_forum_message(http, cache, pool, guild_id, ans.id).await;
        }
    }
    Ok(tid)
}

/// Format a Discord message's text content and attachments into a Q&A answer body.
/// Returns `None` if the message has neither non-whitespace text nor attachments.
pub fn extract_forum_reply_body(content: &str, attachments: &[(String, String)]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let trimmed = content.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    for (filename, url) in attachments {
        let clean_url = url.trim();
        if clean_url.is_empty() {
            continue;
        }
        let clean_name = filename.trim();
        if clean_name.is_empty() {
            parts.push(format!("📎 {clean_url}"));
        } else {
            parts.push(format!("📎 {clean_name}: {clean_url}"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(truncate_chars(&parts.join("\n"), BODY_MAX_LEN))
}

fn message_forum_reply_body(msg: &Message) -> Option<String> {
    let attachments: Vec<(String, String)> = msg
        .attachments
        .iter()
        .map(|a| (a.filename.to_string(), a.url.to_string()))
        .collect();
    extract_forum_reply_body(&msg.content, &attachments)
}

fn is_recordable_forum_reply(
    msg: &Message,
    thread_id: u64,
    starter_message_id: Option<i64>,
) -> bool {
    if msg.author.bot() || msg.webhook_id.is_some() {
        return false;
    }
    if !matches!(msg.kind, MessageType::Regular | MessageType::InlineReply) {
        return false;
    }
    let mid = msg.id.get();
    mid != thread_id && starter_message_id != Some(mid as i64)
}

fn message_timestamp_iso(msg: &Message) -> Option<String> {
    DateTime::from_timestamp(msg.timestamp.unix_timestamp(), 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn is_known_non_thread_channel(
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: u64,
) -> bool {
    cache.guild(guild_id).is_some_and(|g| {
        g.viewable_channels
            .contains_key(&ChannelId::new(channel_id))
    })
}

fn resolve_guild_id_from_cache(cache: &serenity::Cache, channel_id: u64) -> Option<u64> {
    cache.guilds().into_iter().find_map(|gid| {
        let g = cache.guild(gid)?;
        if g.threads.iter().any(|t| t.id.get() == channel_id)
            || g.viewable_channels
                .contains_key(&ChannelId::new(channel_id))
        {
            Some(gid.get())
        } else {
            None
        }
    })
}

/// Record direct human text replies posted inside a Q&A Forum thread into `qa_answers`.
pub async fn on_forum_message(ctx: &serenity::Context, msg: &Message, state: &AppState) {
    if msg.author.bot() || msg.webhook_id.is_some() {
        return;
    }
    if !matches!(msg.kind, MessageType::Regular | MessageType::InlineReply) {
        return;
    }
    let Some(guild_id) = msg.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let channel_id = msg.channel_id.get();
    if is_known_non_thread_channel(&ctx.cache, guild_id, channel_id) {
        return;
    }

    let Ok(Some(question)) = qa::get_question_by_forum_thread(&state.pool, gid, channel_id).await
    else {
        return;
    };
    if question.status != "approved" {
        return;
    }
    if !is_recordable_forum_reply(msg, channel_id, question.forum_starter_message_id) {
        return;
    }

    let Ok(cfg) = qa::get_settings(&state.pool, gid).await else {
        return;
    };
    if !cfg.enabled || !cfg.forum_sync_enabled {
        return;
    }

    // GDPR Art. 21 fail-closed enforcement: never ingest replies from members opted out of Q&A.
    if state
        .is_privacy_restricted(gid, msg.author.id.get(), "qa_participation")
        .await
    {
        return;
    }

    let Some(body) = message_forum_reply_body(msg) else {
        return;
    };
    let created_iso = message_timestamp_iso(msg);

    match qa::record_forum_reply(
        &state.pool,
        gid,
        question.id,
        msg.author.id.get(),
        msg.id.get(),
        &body,
        created_iso.as_deref(),
    )
    .await
    {
        Ok(Some(recorded)) => {
            info!(
                guild_id = gid,
                question_id = question.id,
                answer_id = recorded.id,
                message_id = msg.id.get(),
                "Recorded direct Discord Forum reply as Q&A answer"
            );
            let _ = sync_question_forum_post(
                &ctx.http,
                Some(&ctx.cache),
                &state.pool,
                gid,
                question.id,
            )
            .await;
        }
        Ok(None) => {}
        Err(err) => {
            warn!(
                guild_id = gid,
                question_id = question.id,
                message_id = msg.id.get(),
                error = %err,
                "Failed to record direct Discord Forum reply into Q&A"
            );
        }
    }
}

/// Sync edits to a previously-recorded direct Discord Forum reply into `qa_answers`.
pub async fn on_forum_message_update(ctx: &serenity::Context, updated: &Message, state: &AppState) {
    if updated.author.bot() || updated.webhook_id.is_some() {
        return;
    }
    let Some(gid) = updated
        .guild_id
        .map(|g| g.get())
        .or_else(|| resolve_guild_id_from_cache(&ctx.cache, updated.channel_id.get()))
    else {
        return;
    };
    if !state.is_guild_allowed(gid) {
        return;
    }
    let channel_id = updated.channel_id.get();
    if is_known_non_thread_channel(&ctx.cache, GuildId::new(gid), channel_id) {
        return;
    }
    let Ok(cfg) = qa::get_settings(&state.pool, gid).await else {
        return;
    };
    if !cfg.enabled || !cfg.forum_sync_enabled {
        return;
    }
    if state
        .is_privacy_restricted(gid, updated.author.id.get(), "qa_participation")
        .await
    {
        return;
    }

    let Some(body) = message_forum_reply_body(updated) else {
        return;
    };

    match qa::update_forum_reply_body(&state.pool, gid, updated.id.get(), &body).await {
        Ok(Some(ans)) => {
            info!(
                guild_id = gid,
                question_id = ans.question_id,
                answer_id = ans.id,
                message_id = updated.id.get(),
                "Synced edited Discord Forum reply into Q&A"
            );
            if ans.is_accepted {
                let _ = sync_question_forum_post(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    ans.question_id,
                )
                .await;
            }
        }
        Ok(None) => {}
        Err(err) => {
            warn!(
                guild_id = gid,
                message_id = updated.id.get(),
                error = %err,
                "Failed to sync edited Discord Forum reply into Q&A"
            );
        }
    }
}

/// Remove recorded direct Discord Forum replies when their Discord messages are deleted.
pub async fn on_forum_messages_deleted(
    ctx: &serenity::Context,
    guild_id: Option<GuildId>,
    channel_id: GenericChannelId,
    message_ids: &[MessageId],
    state: &AppState,
) {
    if message_ids.is_empty() {
        return;
    }
    let Some(gid) = guild_id
        .map(|g| g.get())
        .or_else(|| resolve_guild_id_from_cache(&ctx.cache, channel_id.get()))
    else {
        return;
    };
    if !state.is_guild_allowed(gid) {
        return;
    }
    let cid = channel_id.get();
    if is_known_non_thread_channel(&ctx.cache, GuildId::new(gid), cid) {
        return;
    }

    let Ok(Some(question)) = qa::get_question_by_forum_thread(&state.pool, gid, cid).await else {
        return;
    };

    let mut deleted_count = 0usize;
    for mid in message_ids {
        match qa::delete_forum_reply_by_message(&state.pool, gid, mid.get()).await {
            Ok(Some(_)) => deleted_count += 1,
            Ok(None) => {}
            Err(err) => {
                warn!(
                    guild_id = gid,
                    question_id = question.id,
                    message_id = mid.get(),
                    error = %err,
                    "Failed to remove deleted Discord Forum reply from Q&A"
                );
            }
        }
    }

    if deleted_count > 0 {
        info!(
            guild_id = gid,
            question_id = question.id,
            deleted_count,
            "Removed deleted Discord Forum reply(s) from Q&A"
        );
        let _ =
            sync_question_forum_post(&ctx.http, Some(&ctx.cache), &state.pool, gid, question.id)
                .await;
    }
}

/// Lightweight representation of a Discord Forum thread reply for deterministic reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForumReplyMessage {
    pub message_id: u64,
    pub author_id: u64,
    pub body: String,
    pub created_at_iso: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForumThreadReconcileStats {
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub accepted_updated: bool,
    pub had_error: bool,
    pub thread_cleared: bool,
}

impl ForumThreadReconcileStats {
    pub fn starter_needs_refresh(&self) -> bool {
        self.added > 0 || self.deleted > 0 || self.accepted_updated
    }

    pub fn has_changes(&self) -> bool {
        self.added > 0 || self.updated > 0 || self.deleted > 0
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ForumReconcileSummary {
    pub threads_checked: usize,
    pub threads_updated: usize,
    pub replies_added: usize,
    pub replies_updated: usize,
    pub replies_deleted: usize,
    pub had_failures: bool,
}

/// Reconcile a snapshot of Discord Forum replies for a single question against PostgreSQL:
/// - Records any missed new replies (`source = 'forum'`, auto-approved, preserving timestamps)
/// - Updates any replies whose body was edited while offline (never overriding staff moderation status)
/// - Removes recorded Forum replies deleted on Discord while offline (only when `complete_history` is true)
pub async fn reconcile_forum_thread_snapshot(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    discord_replies: &[ForumReplyMessage],
    complete_history: bool,
) -> ForumThreadReconcileStats {
    let mut stats = ForumThreadReconcileStats::default();

    let allow_new_inserts = match qa::get_question(pool, guild_id, question_id).await {
        Ok(Some(q)) => q.status == "approved",
        Ok(None) => return stats,
        Err(err) => {
            warn!(
                guild_id,
                question_id,
                error = %err,
                "Failed to load parent question during Q&A Forum reply reconciliation"
            );
            stats.had_error = true;
            return stats;
        }
    };

    let existing_rows = match qa::list_forum_reply_records(pool, guild_id, question_id).await {
        Ok(rows) => rows,
        Err(err) => {
            warn!(
                guild_id,
                question_id,
                error = %err,
                "Failed to load existing Q&A Forum reply records during reconciliation"
            );
            stats.had_error = true;
            return stats;
        }
    };

    let existing_by_msg: HashMap<u64, &qa::QaForumReplyRecord> = existing_rows
        .iter()
        .filter_map(|r| from_db_id(r.forum_message_id).map(|nz| (nz.get(), r)))
        .collect();

    let mut seen_discord_ids: HashSet<u64> = HashSet::with_capacity(discord_replies.len());

    // Process oldest-first (caller supplies chronological order) so new answer IDs follow thread order.
    for msg in discord_replies {
        seen_discord_ids.insert(msg.message_id);
        let clean_body = truncate_chars(msg.body.trim(), BODY_MAX_LEN);
        if clean_body.is_empty() {
            continue;
        }

        if let Some(existing) = existing_by_msg.get(&msg.message_id) {
            if existing.body != clean_body {
                match qa::update_forum_reply_body(pool, guild_id, msg.message_id, &clean_body).await
                {
                    Ok(Some(updated)) => {
                        stats.updated += 1;
                        if updated.is_accepted {
                            stats.accepted_updated = true;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        warn!(
                            guild_id,
                            question_id,
                            message_id = msg.message_id,
                            error = %err,
                            "Failed to update edited Forum reply during reconciliation"
                        );
                        stats.had_error = true;
                    }
                }
            }
        } else if allow_new_inserts {
            // GDPR Art. 21 fail-closed enforcement: never ingest replies from opted-out authors.
            if db::privacy::is_restricted_for_guild_fail_closed(
                pool,
                guild_id,
                msg.author_id,
                "qa_participation",
            )
            .await
            {
                continue;
            }
            match qa::record_forum_reply(
                pool,
                guild_id,
                question_id,
                msg.author_id,
                msg.message_id,
                &clean_body,
                msg.created_at_iso.as_deref(),
            )
            .await
            {
                Ok(Some(_)) => stats.added += 1,
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        guild_id,
                        question_id,
                        message_id = msg.message_id,
                        error = %err,
                        "Failed to record missed Forum reply during reconciliation"
                    );
                    stats.had_error = true;
                }
            }
        }
    }

    // Only prune deleted Forum messages when we fetched the complete thread history cleanly.
    if complete_history {
        for (mid, _) in existing_by_msg {
            if !seen_discord_ids.contains(&mid) {
                match qa::delete_forum_reply_by_message(pool, guild_id, mid).await {
                    Ok(Some(_)) => stats.deleted += 1,
                    Ok(None) => {}
                    Err(err) => {
                        warn!(
                            guild_id,
                            question_id,
                            message_id = mid,
                            error = %err,
                            "Failed to prune deleted Forum reply during reconciliation"
                        );
                        stats.had_error = true;
                    }
                }
            }
        }
    }

    stats
}

/// Fetch a question's Discord Forum thread history and reconcile adds, edits, and deletes against
/// `qa_answers`. Safe and idempotent across restarts, reconnects, and manual refreshes.
pub async fn reconcile_forum_thread_replies(
    http: &serenity::Http,
    pool: &PgPool,
    guild_id: u64,
    question: &QaQuestionRow,
) -> ForumThreadReconcileStats {
    let Some(tid_nz) = question.forum_thread_id.and_then(from_db_id) else {
        return ForumThreadReconcileStats::default();
    };
    let tid = tid_nz.get();
    let thread_ch = ChannelId::new(tid).widen();

    let mut collected: Vec<Message> = Vec::new();
    let mut before: Option<MessageId> = None;
    let mut fetch_error = false;
    let mut reached_end = false;

    for _ in 0..MAX_FORUM_HISTORY_PAGES {
        let mut req = GetMessages::new().limit(100);
        if let Some(b) = before {
            req = req.before(b);
        }
        let batch = match thread_ch.messages(http, req).await {
            Ok(msgs) => msgs,
            Err(ref err) if is_discord_not_found(err) => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    thread_id = tid,
                    error = %err,
                    "Linked Q&A Forum thread no longer exists in Discord (404/10003); clearing stale link so reconcile watermark can advance"
                );
                let _ = qa::clear_question_forum_post(pool, guild_id, question.id).await;
                return ForumThreadReconcileStats {
                    thread_cleared: true,
                    ..Default::default()
                };
            }
            Err(err) => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    thread_id = tid,
                    error = %err,
                    "Failed to fetch Forum thread history for Q&A reply reconciliation"
                );
                fetch_error = true;
                break;
            }
        };
        if batch.is_empty() {
            reached_end = true;
            break;
        }
        let batch_len = batch.len();
        before = batch.last().map(|m| m.id);
        collected.extend(batch);
        if batch_len < 100 {
            reached_end = true;
            break;
        }
    }

    // Order oldest-first so newly inserted answer IDs follow natural thread chronology.
    collected.reverse();

    let discord_replies: Vec<ForumReplyMessage> = collected
        .iter()
        .filter(|msg| is_recordable_forum_reply(msg, tid, question.forum_starter_message_id))
        .filter_map(|msg| {
            let body = message_forum_reply_body(msg)?;
            Some(ForumReplyMessage {
                message_id: msg.id.get(),
                author_id: msg.author.id.get(),
                body,
                created_at_iso: message_timestamp_iso(msg),
            })
        })
        .collect();

    let complete_history = !fetch_error && reached_end;
    let mut stats = reconcile_forum_thread_snapshot(
        pool,
        guild_id,
        question.id,
        &discord_replies,
        complete_history,
    )
    .await;
    if fetch_error {
        stats.had_error = true;
    }

    if stats.has_changes() {
        info!(
            guild_id,
            question_id = question.id,
            thread_id = tid,
            added = stats.added,
            updated = stats.updated,
            deleted = stats.deleted,
            "Reconciled direct Discord Forum replies for Q&A question"
        );
    }

    stats
}

/// Catch up all Discord Forum-linked Q&A questions for `guild_id` (missed replies, edits, and
/// deletions while offline or during gateway hiccups). Serialized per guild via
/// `state.qa_forum_reconcile_lock_for(guild_id)`.
pub async fn reconcile_all_forum_replies_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: u64,
    trigger: &'static str,
    include_closed: bool,
) -> ForumReconcileSummary {
    let lock = state.qa_forum_reconcile_lock_for(guild_id);
    // Avoid overlapping background sweep storms on `GuildCreate` / `periodic` (`PERF-10`).
    let _guard = if matches!(trigger, "guild_create" | "periodic") {
        match lock.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                info!(
                    trigger,
                    guild_id,
                    "Skipping overlapping Q&A Forum reply reconciliation sweep (already running)"
                );
                return ForumReconcileSummary::default();
            }
        }
    } else {
        lock.lock().await
    };
    let mut summary = ForumReconcileSummary::default();
    if state.shutdown.is_cancelled() {
        return summary;
    }

    if trigger == "guild_create"
        && let Some(prev) = LAST_FORUM_RECONCILE_COMPLETED.get(&guild_id)
        && prev.elapsed() < Duration::from_secs(GUILD_CREATE_RECONCILE_COOLDOWN_SECS)
    {
        return summary;
    }

    let Ok(cfg) = qa::get_settings(&state.pool, guild_id).await else {
        return summary;
    };
    if !cfg.enabled || !cfg.forum_sync_enabled {
        return summary;
    }

    let only_approved = !include_closed;
    let closed_since_iso: Option<String> = if include_closed && trigger != "dashboard_manual" {
        Some(
            (chrono::Utc::now() - chrono::Duration::days(CLOSED_FORUM_RECONCILE_WINDOW_DAYS))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        )
    } else {
        None
    };
    let page_size: i64 = 100;
    let mut offset: i64 = 0;

    loop {
        if state.shutdown.is_cancelled() {
            break;
        }
        let batch = match qa::list_forum_linked_questions_windowed(
            &state.pool,
            guild_id,
            only_approved,
            closed_since_iso.as_deref(),
            page_size,
            offset,
        )
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                warn!(
                    trigger,
                    guild_id,
                    error = %err,
                    "Failed to list Forum-linked Q&A questions during reconciliation"
                );
                summary.had_failures = true;
                break;
            }
        };
        if batch.is_empty() {
            break;
        }
        let batch_len = batch.len() as i64;
        let mut cleared_in_batch: i64 = 0;

        for q in batch {
            if state.shutdown.is_cancelled() {
                break;
            }
            summary.threads_checked += 1;
            let stats = reconcile_forum_thread_replies(http, &state.pool, guild_id, &q).await;
            summary.replies_added += stats.added;
            summary.replies_updated += stats.updated;
            summary.replies_deleted += stats.deleted;
            if stats.thread_cleared {
                cleared_in_batch += 1;
            }
            if stats.had_error {
                summary.had_failures = true;
            }
            if stats.has_changes() {
                summary.threads_updated += 1;
            }
            if stats.starter_needs_refresh() {
                let _ =
                    sync_question_forum_post(http, Some(cache), &state.pool, guild_id, q.id).await;
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(150)) => {}
            }
        }

        offset = (offset + batch_len - cleared_in_batch).max(0);
        if batch_len < page_size {
            break;
        }
    }

    if summary.threads_updated > 0 || summary.had_failures || trigger == "dashboard_manual" {
        info!(
            trigger,
            guild_id,
            threads_checked = summary.threads_checked,
            threads_updated = summary.threads_updated,
            replies_added = summary.replies_added,
            replies_updated = summary.replies_updated,
            replies_deleted = summary.replies_deleted,
            had_failures = summary.had_failures,
            "Completed Q&A Forum reply catch-up sweep"
        );
    }

    if !summary.had_failures && !state.shutdown.is_cancelled() {
        LAST_FORUM_RECONCILE_COMPLETED.insert(guild_id, Instant::now());
        let _ = db::jobs::record_run(&state.pool, guild_id, JOB_QA_FORUM_RECONCILE).await;
    }

    summary
}

/// Spawn a non-blocking Forum reply catch-up sweep for `guild_id` (called immediately on `Ready`,
/// `GuildCreate`, and `Resume` so restarts, deploys, and gateway reconnects never drop comments
/// posted while offline).
pub fn trigger_qa_forum_reply_reconciliation(
    http: Arc<serenity::Http>,
    cache: Arc<serenity::Cache>,
    state: AppState,
    guild_id: u64,
    trigger: &'static str,
    include_closed: bool,
) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        if state.shutdown.is_cancelled() {
            return;
        }
        let _ = reconcile_all_forum_replies_once(
            &http,
            &cache,
            &state,
            guild_id,
            trigger,
            include_closed,
        )
        .await;
    });
}

/// Ongoing periodic safety-net worker that reconciles all open Q&A Forum threads across every
/// active guild every 15 minutes so even silently dropped gateway events are always caught up.
pub fn spawn_qa_forum_reply_reconcile_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(PERIODIC_FORUM_RECONCILE_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Immediate catch-up is already triggered by `Ready`; first periodic tick runs 15m later.
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Q&A Forum reply reconciliation task");
                    break;
                }
                _ = ticker.tick() => {
                    if let Some(handle) = state.discord_handle().await {
                        for gid in state.active_guild_ids().await {
                            if state.shutdown.is_cancelled() {
                                break;
                            }
                            let _ = reconcile_all_forum_replies_once(
                                &handle.http,
                                &handle.cache,
                                &state,
                                gid,
                                "periodic",
                                false,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_question(status: &str, accepted_answer_id: Option<i64>) -> QaQuestionRow {
        QaQuestionRow {
            id: 42,
            guild_id: 1,
            category_id: 1,
            category_name: "Support".to_string(),
            author_id: 100,
            show_author_name: false,
            title: "How do I choose pronouns?".to_string(),
            body: "Looking for advice.".to_string(),
            status: status.to_string(),
            vote_score: 0,
            answer_count: 0,
            view_count: 0,
            accepted_answer_id,
            escalation_level: 0,
            moderated_by: None,
            moderated_at: None,
            moderation_reason: None,
            closed_at: None,
            closed_by: None,
            close_reason: None,
            internal_close_note: None,
            mod_alert_channel_id: None,
            mod_alert_message_id: None,
            forum_channel_id: None,
            forum_thread_id: None,
            forum_starter_message_id: None,
            created_at: "2026-12-01T00:00:00Z".to_string(),
            updated_at: "2026-12-01T00:00:00Z".to_string(),
        }
    }

    fn sample_tag(id: i64, name: &str) -> QaTagRow {
        QaTagRow {
            id,
            guild_id: 1,
            name: name.to_string(),
            slug: name.to_ascii_lowercase(),
            question_count: 1,
            created_at: "2026-12-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn desired_forum_tags_prioritizes_status_and_caps_at_five() {
        let q_open = sample_question("approved", None);
        let tags = vec![
            sample_tag(1, "Pronouns"),
            sample_tag(2, "open"), // duplicate of status tag (case-insensitive)
            sample_tag(3, "Community"),
            sample_tag(4, "A Very Long Tag Name Exceeding Twenty Chars"),
            sample_tag(5, "Newcomers"),
            sample_tag(6, "OverflowTag"),
        ];

        let desired = desired_forum_tags(&q_open, &tags);
        assert_eq!(desired.len(), 5);
        assert_eq!(desired[0].name, "Open");
        assert!(desired[0].moderated);
        assert_eq!(desired[1].name, "Pronouns");
        assert!(!desired[1].moderated);
        assert_eq!(desired[2].name, "Community");
        assert!(desired[3].name.chars().count() <= DISCORD_FORUM_TAG_NAME_MAX_LEN);
        assert_eq!(desired[4].name, "Newcomers");

        let q_answered = sample_question("approved", Some(99));
        assert_eq!(desired_forum_tags(&q_answered, &[])[0].name, "Answered");

        let q_closed = sample_question("closed", Some(99));
        assert_eq!(desired_forum_tags(&q_closed, &[])[0].name, "Closed");
    }

    #[test]
    fn plan_forum_tag_patch_preserves_existing_ids_and_respects_20_tag_cap() {
        let mut existing = Vec::new();
        for i in 1..=19u64 {
            let json = serde_json::json!({
                "id": i.to_string(),
                "name": format!("Tag{i}"),
                "moderated": false,
                "emoji_id": null,
                "emoji_name": null
            });
            existing.push(serde_json::from_value::<ForumTag>(json).unwrap());
        }

        let desired = vec![
            DesiredForumTag {
                name: "Open".to_string(),
                moderated: true,
                emoji_name: Some("❓".to_string()),
            },
            DesiredForumTag {
                name: "tag1".to_string(), // already exists
                moderated: false,
                emoji_name: None,
            },
            DesiredForumTag {
                name: "ShouldBeCapped".to_string(), // would exceed 20
                moderated: false,
                emoji_name: None,
            },
        ];

        let (needs_patch, patched) = plan_forum_tag_patch(&existing, &desired);
        assert!(needs_patch);
        assert_eq!(patched.len(), 20);
        // Existing 19 keep their exact IDs
        for (idx, item) in patched.iter().take(19).enumerate() {
            assert_eq!(item.id, Some(ForumTagId::new((idx + 1) as u64)));
        }
        // Only "Open" was added (20th slot), and "ShouldBeCapped" was skipped
        assert_eq!(patched[19].id, None);
        assert_eq!(patched[19].name, "Open");
        assert!(patched[19].moderated);
    }

    #[test]
    fn extract_forum_reply_body_handles_short_text_attachments_and_empty() {
        assert_eq!(extract_forum_reply_body("   \n\t ", &[]), None);
        assert_eq!(
            extract_forum_reply_body("  Yes!  ", &[]),
            Some("Yes!".to_string())
        );
        assert_eq!(
            extract_forum_reply_body(
                "Here is a chart",
                &[(
                    "guide.png".to_string(),
                    "https://cdn.example.com/guide.png".to_string()
                )]
            ),
            Some("Here is a chart\n📎 guide.png: https://cdn.example.com/guide.png".to_string())
        );
        assert_eq!(
            extract_forum_reply_body(
                "",
                &[(
                    "".to_string(),
                    "https://cdn.example.com/img.png".to_string()
                )]
            ),
            Some("📎 https://cdn.example.com/img.png".to_string())
        );
        let huge = "a".repeat(BODY_MAX_LEN + 250);
        let extracted = extract_forum_reply_body(&huge, &[]).unwrap();
        assert_eq!(extracted.chars().count(), BODY_MAX_LEN);
    }

    #[test]
    fn qa_forum_reuses_emoji_and_synonym_status_tags_without_duplicating() {
        let mk_tag = |id: u64, name: &str| -> ForumTag {
            serde_json::from_value(serde_json::json!({
                "id": id.to_string(),
                "name": name,
                "moderated": true,
                "emoji_id": null,
                "emoji_name": null
            }))
            .unwrap()
        };
        let existing = vec![
            mk_tag(101, "❓ Unanswered"),
            mk_tag(102, "✅ Solved"),
            mk_tag(103, "🔒 Locked"),
        ];

        for (status, accepted, expected_id) in [
            ("approved", None, 101u64),
            ("approved", Some(5), 102u64),
            ("closed", None, 103u64),
        ] {
            let q = sample_question(status, accepted);
            let desired = desired_forum_tags(&q, &[]);
            let (needs_patch, _) = plan_forum_tag_patch(&existing, &desired);
            assert!(
                !needs_patch,
                "existing synonym tag should be reused without patching a duplicate for status={status}"
            );
            let resolved = resolve_applied_tag_ids(&existing, &desired);
            assert_eq!(resolved, vec![ForumTagId::new(expected_id)]);
        }
    }
}
