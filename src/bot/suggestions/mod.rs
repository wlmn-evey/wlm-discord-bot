pub mod cards;
pub mod commands;
pub mod interactions;
pub mod modals;

use std::collections::HashSet;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serde::Serialize;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateForumPost, CreateThread,
    EditMessage, EditThread, EmojiId, ForumEmoji, ForumTag, ForumTagId, GuildId, MessageFlags,
    MessageId, ThreadId, UserId,
};
use tokio::sync::Mutex;
use tracing::{error, info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db::suggestions::{
    self, SuggestionRow, is_public_status, is_votable_status, status_label,
};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

pub const SUG_CUSTOM_ID_PREFIX: &str = "sug:";

pub use commands::{post_suggestion_hub_panel, setup_suggestion_panel, suggest};
pub use interactions::handle_suggestion_interaction;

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

/// Build the direct Discord link to a published suggestion board card or Forum post.
pub fn suggestion_board_url(guild_id: u64, suggestion: &SuggestionRow) -> Option<String> {
    let ch = suggestion.board_channel_id.and_then(from_db_id)?.get();
    let msg = suggestion.board_message_id.and_then(from_db_id)?.get();
    if let Some(tid) = suggestion.board_thread_id.and_then(from_db_id)
        && tid.get() == msg
    {
        return Some(format!("https://discord.com/channels/{guild_id}/{msg}"));
    }
    Some(format!(
        "https://discord.com/channels/{guild_id}/{ch}/{msg}"
    ))
}

/// Resolve public author label (never leaks raw Discord IDs when anonymous).
pub fn resolve_public_author_label(
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    author_id: i64,
    show_author_name: bool,
) -> String {
    if !show_author_name {
        return "Anonymous".to_string();
    }
    if let (Some(c), Some(uid)) = (cache, from_db_id(author_id))
        && let Some(guild) = c.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return member.display_name().to_string();
    }
    "Community Member".to_string()
}

/// Resolve staff-only author label with mention for moderation alerts.
pub fn resolve_staff_author_label(
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    author_id: i64,
) -> String {
    let Some(uid) = from_db_id(author_id) else {
        return "Unknown user".to_string();
    };
    if let Some(c) = cache
        && let Some(guild) = c.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return format!("{} (<@{}>)", member.display_name(), uid.get());
    }
    format!("<@{}>", uid.get())
}

const MANAGED_STATUS_KEYS: &[&str] = &[
    "pending",
    "open",
    "under_review",
    "planned",
    "implemented",
    "declined",
    "rejected",
];

const SUGGESTION_VOTE_SYNC_DEBOUNCE_SECS: u64 = 10;

type SuggestionSyncLockMap = DashMap<(u64, i64), Arc<Mutex<()>>>;
type SuggestionForumTagLockMap = DashMap<u64, Arc<Mutex<()>>>;

static SUGGESTION_SYNC_LOCKS: OnceLock<SuggestionSyncLockMap> = OnceLock::new();
static SUGGESTION_FORUM_TAG_LOCKS: OnceLock<SuggestionForumTagLockMap> = OnceLock::new();
static SUGGESTION_VOTE_SYNC_DEBOUNCE: OnceLock<DashMap<(u64, i64), Instant>> = OnceLock::new();
static SUGGESTION_VOTE_SYNC_DEBOUNCE_LAST_PRUNE: AtomicU64 = AtomicU64::new(0);

fn suggestion_forum_tag_lock(forum_channel_id: u64) -> Arc<Mutex<()>> {
    let map = SUGGESTION_FORUM_TAG_LOCKS.get_or_init(DashMap::new);
    if map.len() > 256 {
        map.retain(|_, v| Arc::strong_count(v) > 1);
    }
    map.entry(forum_channel_id)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn suggestion_status_synonyms(status_key: &str) -> &'static [&'static str] {
    match status_key {
        "pending" => &["pending", "new", "triage", "submitted"],
        "open" => &["open", "voting", "active"],
        "under_review" => &["under review", "in review", "reviewing", "considering"],
        "planned" => &["planned", "accepted", "approved", "roadmap", "in progress"],
        "implemented" => &["implemented", "shipped", "done", "completed", "launched"],
        "declined" => &["declined", "wont fix", "not planned", "closed"],
        "rejected" => &["rejected", "declined", "wont fix", "denied"],
        _ => &[],
    }
}

/// Match an existing Suggestion Forum tag for `status` using normalized, emoji-stripped wording
/// and common synonyms (e.g. `"🚀 Shipped"` or `"Done"` for `implemented`, `"Won't Fix"` for
/// `declined`). Exact normalized label wins before falling back to synonyms.
pub fn find_matching_suggestion_status_tag<'a>(
    available: &'a [ForumTag],
    status: &str,
) -> Option<&'a ForumTag> {
    let exact_norm = crate::bot::qa::forum::normalize_forum_tag_label(status_label(status));
    if let Some(found) = available
        .iter()
        .find(|t| crate::bot::qa::forum::normalize_forum_tag_label(&t.name) == exact_norm)
    {
        return Some(found);
    }
    for &syn in suggestion_status_synonyms(status) {
        if let Some(found) = available
            .iter()
            .find(|t| crate::bot::qa::forum::normalize_forum_tag_label(&t.name) == syn)
        {
            return Some(found);
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionSyncMode {
    /// Refresh only the board card message content (votes, attribution). Never changes `locked`,
    /// never leaves an archived thread unarchived, and never syncs Forum tags (`QA-07`).
    CardContentOnly,
    /// Full publication or staff status-transition sync: publishes if unlinked, syncs Forum
    /// status tags, and applies lock/archive state for non-votable statuses.
    StatusTransition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelGuildStatus {
    MatchesGuild,
    DifferentGuild,
    NotFound,
    TransientError,
}

fn is_discord_not_found(err: &serenity::Error) -> bool {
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

fn is_thread_archived_error(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp))
            if resp.error.code.0 as i64 == 50083
    )
}

async fn inspect_channel_guild_status(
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

/// Select the Discord thread type for auto-created Suggestion discussion threads (`QA-05`):
/// Announcement (`News`) channels require `ChannelType::NewsThread`; standard Text channels use
/// `ChannelType::PublicThread`.
pub fn discussion_thread_kind_for_board(board_kind: Option<ChannelType>) -> ChannelType {
    match board_kind {
        Some(ChannelType::News) => ChannelType::NewsThread,
        _ => ChannelType::PublicThread,
    }
}

fn should_run_debounced_suggestion_vote_sync(guild_id: u64, suggestion_id: i64) -> bool {
    let map = SUGGESTION_VOTE_SYNC_DEBOUNCE.get_or_init(DashMap::new);
    let now = Instant::now();
    let window = Duration::from_secs(SUGGESTION_VOTE_SYNC_DEBOUNCE_SECS);
    let key = (guild_id, suggestion_id);
    crate::state::ensure_bounded_throttled_capacity(
        map,
        &key,
        &SUGGESTION_VOTE_SYNC_DEBOUNCE_LAST_PRUNE,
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

pub(crate) fn suggestion_sync_lock_for(guild_id: u64, suggestion_id: i64) -> Arc<Mutex<()>> {
    let map = SUGGESTION_SYNC_LOCKS.get_or_init(DashMap::new);
    if map.len() > 1_024 {
        map.retain(|_, v| Arc::strong_count(v) > 1);
    }
    map.entry((guild_id, suggestion_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Purge idle per-suggestion sync locks and vote debounce state belonging to a departed guild (`GuildDelete`).
pub fn cleanup_guild_state(guild_id: u64) {
    if let Some(map) = SUGGESTION_SYNC_LOCKS.get() {
        map.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    }
    if let Some(map) = SUGGESTION_VOTE_SYNC_DEBOUNCE.get() {
        map.retain(|(g, _), _| *g != guild_id);
    }
}

struct ForumStatusTagResolution {
    target_tag: Option<ForumTagId>,
    managed_status_tag_ids: HashSet<ForumTagId>,
}

/// Merge a newly resolved Suggestion Box status tag into a Forum thread's existing `applied_tags`
/// without wiping non-status category or staff tags, while enforcing Discord's 5-tag thread cap.
pub fn merge_forum_status_tags(
    existing_tags: &[ForumTagId],
    managed_status_tag_ids: &HashSet<ForumTagId>,
    target_status_tag: Option<ForumTagId>,
) -> Vec<ForumTagId> {
    let mut non_status: Vec<ForumTagId> = Vec::new();
    for &tag in existing_tags {
        if !managed_status_tag_ids.contains(&tag) && !non_status.contains(&tag) {
            non_status.push(tag);
        }
    }
    if let Some(status_tag) = target_status_tag {
        non_status.truncate(4);
        if !non_status.contains(&status_tag) {
            non_status.push(status_tag);
        }
    } else {
        non_status.truncate(5);
    }
    non_status
}

async fn ensure_forum_status_tag(
    http: &serenity::Http,
    guild_id: u64,
    forum_cid: ChannelId,
    status: &str,
) -> Option<ForumStatusTagResolution> {
    let lock = suggestion_forum_tag_lock(forum_cid.get());
    let _guard = lock.lock().await;

    let channel = forum_cid.widen().to_channel(http, None).await.ok()?;
    let guild_ch = channel.guild()?;
    if guild_ch.base.guild_id.get() != guild_id {
        warn!(
            guild_id,
            channel_guild_id = guild_ch.base.guild_id.get(),
            channel_id = forum_cid.get(),
            "Configured Suggestion Box Forum channel belongs to a different guild"
        );
        return None;
    }
    if guild_ch.base.kind != ChannelType::Forum {
        return None;
    }

    let tag_name = status_label(status);
    let emoji_name = cards::status_emoji(status).to_string();
    let target_norm = crate::bot::qa::forum::normalize_forum_tag_label(tag_name);

    let mut available: Vec<ForumTag> = guild_ch.available_tags.into_vec();
    if find_matching_suggestion_status_tag(&available, status).is_none() && available.len() < 20 {
        let mut seen = HashSet::new();
        let mut patched: Vec<PatchForumTag> = available
            .iter()
            .map(|t| {
                seen.insert(crate::bot::qa::forum::normalize_forum_tag_label(&t.name));
                let (emoji_id, emoji_name) = match &t.emoji {
                    Some(ForumEmoji::Id(id)) => (Some(*id), None),
                    Some(ForumEmoji::Name(name)) => (None, Some(name.to_string())),
                    _ => (None, None),
                };
                PatchForumTag {
                    id: Some(t.id),
                    name: t.name.to_string(),
                    moderated: t.moderated,
                    emoji_id,
                    emoji_name,
                }
            })
            .collect();
        if seen.insert(target_norm) {
            patched.push(PatchForumTag {
                id: None,
                name: tag_name.to_string(),
                moderated: true,
                emoji_id: None,
                emoji_name: Some(emoji_name),
            });
            let payload = PatchForumTagsPayload {
                available_tags: patched,
            };
            match http
                .edit_channel(
                    forum_cid.widen(),
                    &payload,
                    Some("Sync Suggestion Box status Forum tag"),
                )
                .await
            {
                Ok(updated) => {
                    if let Some(g) = updated.guild() {
                        available = g.available_tags.into_vec();
                    }
                }
                Err(err) => {
                    warn!(
                        guild_id,
                        channel_id = forum_cid.get(),
                        status,
                        error = %err,
                        "Could not auto-create missing Suggestion Box Forum status tag (check Manage Channels permission); applying existing tags only"
                    );
                }
            }
        }
    }

    let mut managed_norm: HashSet<String> = HashSet::new();
    for &key in MANAGED_STATUS_KEYS {
        managed_norm.insert(crate::bot::qa::forum::normalize_forum_tag_label(
            status_label(key),
        ));
        for &syn in suggestion_status_synonyms(key) {
            managed_norm.insert(syn.to_string());
        }
    }
    let managed_status_tag_ids: HashSet<ForumTagId> = available
        .iter()
        .filter(|t| {
            managed_norm.contains(&crate::bot::qa::forum::normalize_forum_tag_label(&t.name))
        })
        .map(|t| t.id)
        .collect();
    let target_tag = find_matching_suggestion_status_tag(&available, status).map(|t| t.id);

    Some(ForumStatusTagResolution {
        target_tag,
        managed_status_tag_ids,
    })
}

/// Publish a public suggestion to `board_channel_id` (supporting both Text/Announcement channels
/// and Discord Forum channels) OR edit its existing board card in-place.
/// Serialized per `(guild_id, suggestion_id)` to prevent duplicate concurrent publishes.
/// Returns `(Option<SuggestionRow>, bool)` where the `bool` indicates whether the Discord board
/// post was successfully created/persisted or updated.
pub async fn sync_suggestion_board_post_with_status(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
) -> (Option<SuggestionRow>, bool) {
    sync_suggestion_board_post_mode(
        http,
        cache,
        state,
        guild_id,
        suggestion_id,
        SuggestionSyncMode::StatusTransition,
    )
    .await
}

/// Refresh ONLY an existing suggestion board card's content/counters/attribution without ever
/// changing thread `locked`/`archived` state or patching Forum tags (`QA-07`).
pub async fn refresh_suggestion_board_card_with_status(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
) -> (Option<SuggestionRow>, bool) {
    sync_suggestion_board_post_mode(
        http,
        cache,
        state,
        guild_id,
        suggestion_id,
        SuggestionSyncMode::CardContentOnly,
    )
    .await
}

/// Debounced card-content refresh for Suggestion Box vote clicks (`QA-07`).
/// Never mutates thread `locked` state, never syncs Forum tags, and coalesces rapid votes.
pub async fn refresh_suggestion_board_card_debounced(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
) -> Option<SuggestionRow> {
    if !should_run_debounced_suggestion_vote_sync(guild_id, suggestion_id) {
        return None;
    }
    refresh_suggestion_board_card_with_status(http, cache, state, guild_id, suggestion_id)
        .await
        .0
}

async fn sync_suggestion_board_post_mode(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
    mode: SuggestionSyncMode,
) -> (Option<SuggestionRow>, bool) {
    let sync_lock = suggestion_sync_lock_for(guild_id, suggestion_id);
    let _guard = sync_lock.lock().await;

    let Some(mut suggestion) = suggestions::get_suggestion(&state.pool, guild_id, suggestion_id)
        .await
        .ok()
        .flatten()
    else {
        return (None, false);
    };
    if suggestion.author_id <= 0 || !is_public_status(&suggestion.status) {
        return (Some(suggestion), false);
    }

    let author_label = resolve_public_author_label(
        cache,
        guild_id,
        suggestion.author_id,
        suggestion.show_author_name,
    );

    // Existing board post: update card in-place (and for StatusTransition only, Forum tags/locks).
    if let (Some(ch_nz), Some(msg_nz)) = (
        suggestion.board_channel_id.and_then(from_db_id),
        suggestion.board_message_id.and_then(from_db_id),
    ) {
        let mut stale_cleared = false;
        match inspect_channel_guild_status(http, cache, guild_id, ch_nz.get()).await {
            ChannelGuildStatus::MatchesGuild => {}
            ChannelGuildStatus::NotFound => {
                warn!(
                    guild_id,
                    suggestion_id = suggestion.id,
                    channel_id = ch_nz.get(),
                    "Suggestion Box board channel was deleted in Discord (404); clearing stale board link"
                );
                let _ = suggestions::clear_board_post(&state.pool, guild_id, suggestion.id).await;
                suggestion.board_channel_id = None;
                suggestion.board_message_id = None;
                suggestion.board_thread_id = None;
                stale_cleared = true;
            }
            ChannelGuildStatus::DifferentGuild | ChannelGuildStatus::TransientError => {
                warn!(
                    guild_id,
                    suggestion_id = suggestion.id,
                    channel_id = ch_nz.get(),
                    "Refusing to sync Suggestion Box board post in unverified/foreign channel"
                );
                return (Some(suggestion), false);
            }
        }

        if !stale_cleared {
            let is_forum_post = suggestion
                .board_thread_id
                .and_then(from_db_id)
                .is_some_and(|tid| tid.get() == msg_nz.get());

            if is_forum_post {
                match inspect_channel_guild_status(http, cache, guild_id, msg_nz.get()).await {
                    ChannelGuildStatus::MatchesGuild => {}
                    ChannelGuildStatus::NotFound => {
                        warn!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            thread_id = msg_nz.get(),
                            "Suggestion Box Forum thread was deleted in Discord (404); clearing stale board link"
                        );
                        let _ = suggestions::clear_board_post(&state.pool, guild_id, suggestion.id)
                            .await;
                        suggestion.board_channel_id = None;
                        suggestion.board_message_id = None;
                        suggestion.board_thread_id = None;
                        stale_cleared = true;
                    }
                    ChannelGuildStatus::DifferentGuild | ChannelGuildStatus::TransientError => {
                        warn!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            thread_id = msg_nz.get(),
                            "Refusing to sync Suggestion Box Forum thread outside guild"
                        );
                        return (Some(suggestion), false);
                    }
                }
            }

            if !stale_cleared {
                let mut synced = true;
                if mode == SuggestionSyncMode::CardContentOnly {
                    // Card-content-only refresh (`QA-07`): edit the message directly, NEVER touch
                    // `locked`, NEVER sync Forum tags, and ONLY unarchive/re-archive transiently on `50083`.
                    let target_channel = if is_forum_post {
                        ChannelId::new(msg_nz.get())
                    } else {
                        ChannelId::new(ch_nz.get())
                    };
                    let build_edit = || {
                        let comps = cards::build_board_card(&suggestion, &author_label);
                        EditMessage::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(comps)
                            .allowed_mentions(CreateAllowedMentions::new())
                    };
                    match target_channel
                        .widen()
                        .edit_message(http, MessageId::new(msg_nz.get()), build_edit())
                        .await
                    {
                        Ok(_) => {}
                        Err(err) if is_forum_post && is_thread_archived_error(&err) => {
                            let tid = ThreadId::new(msg_nz.get());
                            let _ = EditThread::new().archived(false).execute(http, tid).await;
                            if let Err(retry_err) = target_channel
                                .widen()
                                .edit_message(http, MessageId::new(msg_nz.get()), build_edit())
                                .await
                            {
                                synced = false;
                                if is_discord_not_found(&retry_err) {
                                    let _ = suggestions::clear_board_post(
                                        &state.pool,
                                        guild_id,
                                        suggestion.id,
                                    )
                                    .await;
                                } else {
                                    warn!(
                                        suggestion_id = suggestion.id,
                                        thread_id = msg_nz.get(),
                                        error = %retry_err,
                                        "Failed to edit archived Suggestion Box Forum card"
                                    );
                                }
                            }
                            let _ = EditThread::new().archived(true).execute(http, tid).await;
                        }
                        Err(err) if is_discord_not_found(&err) => {
                            synced = false;
                            warn!(
                                suggestion_id = suggestion.id,
                                channel_id = target_channel.get(),
                                message_id = msg_nz.get(),
                                "Suggestion Box board message was deleted in Discord (404); clearing stale link"
                            );
                            let _ =
                                suggestions::clear_board_post(&state.pool, guild_id, suggestion.id)
                                    .await;
                        }
                        Err(err) => {
                            synced = false;
                            warn!(
                                suggestion_id = suggestion.id,
                                channel_id = target_channel.get(),
                                message_id = msg_nz.get(),
                                error = %err,
                                "Failed to refresh Suggestion Box board card"
                            );
                        }
                    }
                    return (Some(suggestion), synced);
                }

                // Full StatusTransition sync: update card content, Forum status tags, and lock/archive state.
                let components = cards::build_board_card(&suggestion, &author_label);
                if is_forum_post {
                    let tid = ThreadId::new(msg_nz.get());
                    let mut existing_applied_tags: Option<Vec<ForumTagId>> = EditThread::new()
                        .archived(false)
                        .locked(false)
                        .execute(http, tid)
                        .await
                        .ok()
                        .map(|th| th.applied_tags.to_vec());

                    if existing_applied_tags.is_none() {
                        existing_applied_tags = match tid.widen().to_channel(http, None).await {
                            Ok(serenity::Channel::GuildThread(th)) => {
                                Some(th.applied_tags.to_vec())
                            }
                            _ => cache.and_then(|c| {
                                c.guild(GuildId::new(guild_id)).and_then(|g| {
                                    g.threads
                                        .iter()
                                        .find(|t| t.id == tid)
                                        .map(|t| t.applied_tags.to_vec())
                                })
                            }),
                        };
                    }

                    if let Err(err) = ChannelId::new(msg_nz.get())
                        .widen()
                        .edit_message(
                            http,
                            MessageId::new(msg_nz.get()),
                            EditMessage::new()
                                .flags(MessageFlags::IS_COMPONENTS_V2)
                                .components(components)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await
                    {
                        if is_discord_not_found(&err) {
                            warn!(
                                suggestion_id = suggestion.id,
                                thread_id = msg_nz.get(),
                                "Suggestion Box Forum starter card returned 404; clearing stale link to republish"
                            );
                            let _ =
                                suggestions::clear_board_post(&state.pool, guild_id, suggestion.id)
                                    .await;
                            suggestion.board_channel_id = None;
                            suggestion.board_message_id = None;
                            suggestion.board_thread_id = None;
                            stale_cleared = true;
                        } else {
                            synced = false;
                            warn!(
                                suggestion_id = suggestion.id,
                                thread_id = msg_nz.get(),
                                error = %err,
                                "Failed to edit Suggestion Box Forum starter card"
                            );
                        }
                    }

                    if !stale_cleared {
                        let mut edit_thread = EditThread::new();
                        let mut has_thread_changes = false;
                        if let Some(tag_res) = ensure_forum_status_tag(
                            http,
                            guild_id,
                            ChannelId::new(ch_nz.get()),
                            &suggestion.status,
                        )
                        .await
                            && let Some(existing_tags) = existing_applied_tags.as_deref()
                        {
                            let merged = merge_forum_status_tags(
                                existing_tags,
                                &tag_res.managed_status_tag_ids,
                                tag_res.target_tag,
                            );
                            edit_thread = edit_thread.applied_tags(merged);
                            has_thread_changes = true;
                        }
                        if !is_votable_status(&suggestion.status) {
                            edit_thread = edit_thread.locked(true).archived(true);
                            has_thread_changes = true;
                        }
                        if has_thread_changes {
                            let _ = edit_thread.execute(http, tid).await;
                        }
                    }
                } else {
                    if let Err(err) = ChannelId::new(ch_nz.get())
                        .widen()
                        .edit_message(
                            http,
                            MessageId::new(msg_nz.get()),
                            EditMessage::new()
                                .flags(MessageFlags::IS_COMPONENTS_V2)
                                .components(components)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await
                    {
                        if is_discord_not_found(&err) {
                            warn!(
                                suggestion_id = suggestion.id,
                                channel_id = ch_nz.get(),
                                message_id = msg_nz.get(),
                                "Suggestion Box board message returned 404; clearing stale link to republish"
                            );
                            let _ =
                                suggestions::clear_board_post(&state.pool, guild_id, suggestion.id)
                                    .await;
                            suggestion.board_channel_id = None;
                            suggestion.board_message_id = None;
                            suggestion.board_thread_id = None;
                            stale_cleared = true;
                        } else {
                            synced = false;
                            warn!(
                                suggestion_id = suggestion.id,
                                channel_id = ch_nz.get(),
                                message_id = msg_nz.get(),
                                error = %err,
                                "Failed to edit Suggestion Box board message"
                            );
                        }
                    }
                    // Also lock & archive (or unlock/unarchive) attached discussion threads on text/news boards.
                    if !stale_cleared
                        && let Some(tid_nz) = suggestion.board_thread_id.and_then(from_db_id)
                    {
                        let tid = ThreadId::new(tid_nz.get());
                        let thread_edit = if !is_votable_status(&suggestion.status) {
                            EditThread::new().locked(true).archived(true)
                        } else {
                            EditThread::new().archived(false).locked(false)
                        };
                        if let Err(err) = thread_edit.execute(http, tid).await {
                            if is_discord_not_found(&err) {
                                let _ = suggestions::clear_board_thread(
                                    &state.pool,
                                    guild_id,
                                    suggestion.id,
                                )
                                .await;
                            } else {
                                warn!(
                                    suggestion_id = suggestion.id,
                                    thread_id = tid_nz.get(),
                                    error = %err,
                                    "Failed to update Suggestion Box discussion thread lock state"
                                );
                            }
                        }
                    }
                }

                if !stale_cleared {
                    return (Some(suggestion), synced);
                }
            }
        }

        // For card-content-only refreshes, never auto-republish a brand-new post on a vote click.
        if mode == SuggestionSyncMode::CardContentOnly {
            return (Some(suggestion), false);
        }
    }

    if mode == SuggestionSyncMode::CardContentOnly {
        return (Some(suggestion), false);
    }

    // Not yet published (or stale 404 link just cleared on StatusTransition): publish to configured board channel.
    let components = cards::build_board_card(&suggestion, &author_label);
    let Ok(cfg) = suggestions::get_settings(&state.pool, guild_id).await else {
        return (Some(suggestion), false);
    };
    let Some(board_cid) = cfg
        .board_channel_id
        .and_then(from_db_id)
        .map(|nz| ChannelId::new(nz.get()))
    else {
        return (Some(suggestion), false);
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, board_cid.get()).await {
        warn!(
            guild_id,
            suggestion_id = suggestion.id,
            channel_id = board_cid.get(),
            "Refusing to publish suggestion to board channel outside guild"
        );
        return (Some(suggestion), false);
    }

    let board_kind: Option<ChannelType> = match cache.and_then(|c| {
        c.guild(GuildId::new(guild_id))
            .and_then(|g| g.viewable_channels.get(&board_cid).map(|ch| ch.base.kind))
    }) {
        Some(kind) => Some(kind),
        None => board_cid
            .widen()
            .to_channel(http, None)
            .await
            .ok()
            .and_then(|ch| ch.guild())
            .filter(|g| g.base.guild_id.get() == guild_id)
            .map(|g| g.base.kind),
    };
    let is_forum = board_kind == Some(ChannelType::Forum);

    let mut published = false;
    if is_forum {
        let tags: Vec<ForumTagId> =
            ensure_forum_status_tag(http, guild_id, board_cid, &suggestion.status)
                .await
                .and_then(|res| res.target_tag)
                .into_iter()
                .collect();
        let raw_name = format!("#{} — {}", suggestion.id, suggestion.title.trim());
        let post_name = truncate_chars(&raw_name, 100);
        let starter_msg = v2_channel_message(components, CreateAllowedMentions::new());
        let mut create_post = CreateForumPost::new(post_name, starter_msg);
        if !tags.is_empty() {
            create_post = create_post.set_applied_tags(tags);
        }

        match create_post.execute(http, board_cid).await {
            Ok(thread) => {
                let tid = thread.id.get();
                match suggestions::set_board_post(
                    &state.pool,
                    guild_id,
                    suggestion.id,
                    board_cid.get(),
                    tid,
                    Some(tid),
                )
                .await
                {
                    Ok(()) => {
                        if !is_votable_status(&suggestion.status) {
                            let _ = EditThread::new()
                                .locked(true)
                                .archived(true)
                                .execute(http, thread.id)
                                .await;
                        }
                        published = true;
                        info!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            forum_channel_id = board_cid.get(),
                            thread_id = tid,
                            "Published suggestion to Discord Forum"
                        );
                    }
                    Err(err) => {
                        error!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            forum_channel_id = board_cid.get(),
                            thread_id = tid,
                            error = %err,
                            "Failed to persist Suggestion Box Forum post in DB; cleaning up unlinked Discord thread"
                        );
                        let _ = ChannelId::new(tid).widen().delete(http, None).await;
                    }
                }
            }
            Err(err) => {
                warn!(
                    suggestion_id = suggestion.id,
                    channel_id = board_cid.get(),
                    error = %err,
                    "Failed to publish suggestion to Discord Forum"
                );
            }
        }
    } else {
        let payload = v2_channel_message(components, CreateAllowedMentions::new());
        match board_cid.widen().send_message(http, payload).await {
            Ok(sent) => {
                let mut thread_id: Option<u64> = None;
                if cfg.auto_create_discussion_thread {
                    let thread_name = truncate_chars(
                        &format!("Suggestion #{}: {}", suggestion.id, suggestion.title.trim()),
                        100,
                    );
                    if let Ok(th) = CreateThread::new(thread_name)
                        .kind(discussion_thread_kind_for_board(board_kind))
                        .execute(http, board_cid, Some(sent.id))
                        .await
                    {
                        thread_id = Some(th.id.get());
                        if !is_votable_status(&suggestion.status) {
                            let _ = EditThread::new()
                                .locked(true)
                                .archived(true)
                                .execute(http, th.id)
                                .await;
                        }
                    }
                }
                match suggestions::set_board_post(
                    &state.pool,
                    guild_id,
                    suggestion.id,
                    board_cid.get(),
                    sent.id.get(),
                    thread_id,
                )
                .await
                {
                    Ok(()) => {
                        published = true;
                        info!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            channel_id = board_cid.get(),
                            message_id = sent.id.get(),
                            "Published suggestion to board channel"
                        );
                    }
                    Err(err) => {
                        error!(
                            guild_id,
                            suggestion_id = suggestion.id,
                            channel_id = board_cid.get(),
                            message_id = sent.id.get(),
                            error = %err,
                            "Failed to persist Suggestion Box board post in DB; cleaning up unlinked Discord message"
                        );
                        let _ = board_cid.widen().delete_message(http, sent.id, None).await;
                        if let Some(tid) = thread_id {
                            let _ = ChannelId::new(tid).widen().delete(http, None).await;
                        }
                    }
                }
            }
            Err(err) => {
                warn!(
                    suggestion_id = suggestion.id,
                    channel_id = board_cid.get(),
                    error = %err,
                    "Failed to post suggestion to board channel"
                );
            }
        }
    }

    let refreshed = suggestions::get_suggestion(&state.pool, guild_id, suggestion_id)
        .await
        .ok()
        .flatten()
        .or(Some(suggestion));
    (refreshed, published)
}

/// Publish a public suggestion to `board_channel_id` OR edit its existing board card in-place.
pub async fn sync_suggestion_board_post(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
) -> Option<SuggestionRow> {
    sync_suggestion_board_post_with_status(http, cache, state, guild_id, suggestion_id)
        .await
        .0
}

/// Delete the public Discord board message/thread (if any) when staff delete a suggestion.
pub async fn cleanup_suggestion_discord_messages(http: &serenity::Http, row: &SuggestionRow) {
    if let (Some(ch_nz), Some(msg_nz)) = (
        row.board_channel_id.and_then(from_db_id),
        row.board_message_id.and_then(from_db_id),
    ) {
        let is_forum_post = row
            .board_thread_id
            .and_then(from_db_id)
            .is_some_and(|tid| tid.get() == msg_nz.get());
        if is_forum_post {
            let _ = ChannelId::new(msg_nz.get())
                .widen()
                .delete(http, None)
                .await;
        } else {
            let _ = ChannelId::new(ch_nz.get())
                .widen()
                .delete_message(http, MessageId::new(msg_nz.get()), None)
                .await;
            if let Some(tid) = row.board_thread_id.and_then(from_db_id) {
                let _ = EditThread::new()
                    .locked(true)
                    .archived(true)
                    .execute(http, ThreadId::new(tid.get()))
                    .await;
            }
        }
    }
    if let (Some(ch_nz), Some(msg_nz)) = (
        row.mod_alert_channel_id.and_then(from_db_id),
        row.mod_alert_message_id.and_then(from_db_id),
    ) {
        let _ = ChannelId::new(ch_nz.get())
            .widen()
            .delete_message(http, MessageId::new(msg_nz.get()), None)
            .await;
    }
}

/// Post a persistent pending-suggestion moderation alert card to `mod_alert_channel_id` (if set).
pub async fn post_suggestion_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    suggestion: &SuggestionRow,
) {
    let Ok(cfg) = suggestions::get_settings(&state.pool, guild_id).await else {
        return;
    };
    let Some(ch_raw) = cfg.mod_alert_channel_id.and_then(from_db_id) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            suggestion_id = suggestion.id,
            channel_id = ch_raw.get(),
            "Refusing to post Suggestion Box mod alert to channel outside guild"
        );
        return;
    }

    let author_label = resolve_staff_author_label(cache, guild_id, suggestion.author_id);
    let components = cards::build_mod_alert_card(suggestion, &author_label);
    let msg_payload = v2_channel_message(components, CreateAllowedMentions::new());
    match ChannelId::new(ch_raw.get())
        .widen()
        .send_message(http, msg_payload)
        .await
    {
        Ok(sent) => {
            let _ = suggestions::set_mod_alert_message(
                &state.pool,
                guild_id,
                suggestion.id,
                ch_raw.get(),
                sent.id.get(),
            )
            .await;
        }
        Err(err) => {
            warn!(
                suggestion_id = suggestion.id,
                channel_id = ch_raw.get(),
                error = %err,
                "Failed to post Suggestion Box moderation alert card"
            );
        }
    }
}

/// Update the persisted Discord mod-alert card once reviewed from Discord or the Staff Dashboard.
pub async fn sync_suggestion_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    suggestion: &SuggestionRow,
    moderator_label: &str,
) {
    let (Some(ch_raw), Some(msg_raw)) = (
        suggestion.mod_alert_channel_id.and_then(from_db_id),
        suggestion.mod_alert_message_id.and_then(from_db_id),
    ) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            suggestion_id = suggestion.id,
            channel_id = ch_raw.get(),
            "Refusing to sync Suggestion Box mod alert in channel outside guild"
        );
        return;
    }
    let author_label = resolve_staff_author_label(cache, guild_id, suggestion.author_id);
    let board_url = suggestion_board_url(guild_id, suggestion);
    let components = cards::build_mod_alert_resolved_card(
        suggestion,
        &author_label,
        moderator_label,
        board_url.as_deref(),
    );
    let edit = EditMessage::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .components(components)
        .allowed_mentions(CreateAllowedMentions::new());
    let _ = ChannelId::new(ch_raw.get())
        .widen()
        .edit_message(http, MessageId::new(msg_raw.get()), edit)
        .await;
}

/// Best-effort DM to the suggestion author when approved, rejected, or updated by staff.
/// Returns `true` if the DM was delivered successfully.
pub async fn notify_author_suggestion_updated(
    http: &serenity::Http,
    guild_id: u64,
    suggestion: &SuggestionRow,
    event_kind: &str,
) -> bool {
    let Some(uid) = from_db_id(suggestion.author_id) else {
        return false;
    };
    let Ok(dm) = UserId::new(uid.get()).create_dm_channel(http).await else {
        return false;
    };

    let board_line = suggestion_board_url(guild_id, suggestion)
        .map(|url| format!("\n\n📌 **Suggestion board post:** {url}"))
        .unwrap_or_default();
    let staff_note = suggestion
        .staff_response
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|r| format!("\n\n**Staff note:**\n> {}", truncate_chars(r, 450)))
        .unwrap_or_default();

    let (accent, heading, body) = match event_kind {
        "approved" => (
            Color::DARK_GREEN,
            "### ✅ Your Suggestion Was Approved!",
            format!(
                "Your suggestion **{}** (`#{}`) is now live in the Suggestion Box for community voting!{staff_note}{board_line}\n\n\
                 -# Check votes or toggle name visibility anytime with `/suggest mine`.",
                truncate_chars(&suggestion.title, 150),
                suggestion.id
            ),
        ),
        "rejected" => (
            Color::ORANGE,
            "### 📝 Update on Your Suggestion",
            format!(
                "Your suggestion **{}** (`#{}`) wasn't published to the public board.{staff_note}\n\n\
                 -# Thanks for taking the time to share ideas with the team!",
                truncate_chars(&suggestion.title, 150),
                suggestion.id
            ),
        ),
        "status_updated" => (
            cards::status_color(&suggestion.status),
            "### 💡 Update on Your Suggestion",
            format!(
                "Staff updated your suggestion **{}** (`#{}`) to **{} {}**.{staff_note}{board_line}",
                truncate_chars(&suggestion.title, 150),
                suggestion.id,
                cards::status_emoji(&suggestion.status),
                status_label(&suggestion.status),
            ),
        ),
        _ => return false,
    };

    let card = vec![container(
        accent,
        vec![text(heading), divider(), text(safe_v2_text(&body, 3_500))],
    )];
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_forum_tag(id: u64, name: &str) -> ForumTag {
        serde_json::from_value(serde_json::json!({
            "id": id.to_string(),
            "name": name,
            "moderated": true,
            "emoji_id": null,
            "emoji_name": null
        }))
        .unwrap()
    }

    #[test]
    fn suggestion_forum_matches_emoji_and_synonym_status_tags() {
        let tags = vec![
            mk_forum_tag(1, "🚀 Shipped"),
            mk_forum_tag(2, "Won't Fix"),
            mk_forum_tag(3, "🔍 In Review"),
            mk_forum_tag(4, "Accepted"),
            mk_forum_tag(5, "Voting"),
        ];

        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "implemented").map(|t| t.id.get()),
            Some(1)
        );
        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "declined").map(|t| t.id.get()),
            Some(2)
        );
        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "rejected").map(|t| t.id.get()),
            Some(2)
        );
        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "under_review").map(|t| t.id.get()),
            Some(3)
        );
        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "planned").map(|t| t.id.get()),
            Some(4)
        );
        assert_eq!(
            find_matching_suggestion_status_tag(&tags, "open").map(|t| t.id.get()),
            Some(5)
        );

        // Exact normalized match wins over synonyms when both exist.
        let both = vec![mk_forum_tag(10, "Done"), mk_forum_tag(11, "✅ Implemented")];
        assert_eq!(
            find_matching_suggestion_status_tag(&both, "implemented").map(|t| t.id.get()),
            Some(11)
        );
    }
}
