pub mod cards;
pub mod commands;
pub mod interactions;
pub mod modals;

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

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

type SuggestionSyncLockMap = DashMap<(u64, i64), Arc<Mutex<()>>>;

static SUGGESTION_SYNC_LOCKS: OnceLock<SuggestionSyncLockMap> = OnceLock::new();

fn suggestion_sync_lock_for(guild_id: u64, suggestion_id: i64) -> Arc<Mutex<()>> {
    let map = SUGGESTION_SYNC_LOCKS.get_or_init(DashMap::new);
    if map.len() > 1_024 {
        map.retain(|_, v| Arc::strong_count(v) > 1);
    }
    map.entry((guild_id, suggestion_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Purge idle per-suggestion sync locks belonging to a departed guild (`GuildDelete`).
pub fn cleanup_guild_state(guild_id: u64) {
    if let Some(map) = SUGGESTION_SYNC_LOCKS.get() {
        map.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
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
    let target_lower = tag_name.to_ascii_lowercase();

    let mut available: Vec<ForumTag> = guild_ch.available_tags.into_vec();
    if !available
        .iter()
        .any(|t| t.name.trim().to_ascii_lowercase() == target_lower)
        && available.len() < 20
    {
        let mut seen = HashSet::new();
        let mut patched: Vec<PatchForumTag> = available
            .iter()
            .map(|t| {
                seen.insert(t.name.trim().to_ascii_lowercase());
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
        if seen.insert(target_lower.clone()) {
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
            if let Ok(updated) = http
                .edit_channel(
                    forum_cid.widen(),
                    &payload,
                    Some("Sync Suggestion Box status Forum tag"),
                )
                .await
                && let Some(g) = updated.guild()
            {
                available = g.available_tags.into_vec();
            }
        }
    }

    let managed_names: HashSet<String> = MANAGED_STATUS_KEYS
        .iter()
        .map(|k| status_label(k).to_ascii_lowercase())
        .collect();
    let managed_status_tag_ids: HashSet<ForumTagId> = available
        .iter()
        .filter(|t| managed_names.contains(&t.name.trim().to_ascii_lowercase()))
        .map(|t| t.id)
        .collect();
    let target_tag = available
        .iter()
        .find(|t| t.name.trim().to_ascii_lowercase() == target_lower)
        .map(|t| t.id);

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
    let sync_lock = suggestion_sync_lock_for(guild_id, suggestion_id);
    let _guard = sync_lock.lock().await;

    let Some(suggestion) = suggestions::get_suggestion(&state.pool, guild_id, suggestion_id)
        .await
        .ok()
        .flatten()
    else {
        return (None, false);
    };
    if !is_public_status(&suggestion.status) {
        return (Some(suggestion), false);
    }

    let author_label = resolve_public_author_label(
        cache,
        guild_id,
        suggestion.author_id,
        suggestion.show_author_name,
    );
    let components = cards::build_board_card(&suggestion, &author_label);

    // Existing board post: update card in-place (and Forum tags/archive state or discussion thread lock).
    if let (Some(ch_nz), Some(msg_nz)) = (
        suggestion.board_channel_id.and_then(from_db_id),
        suggestion.board_message_id.and_then(from_db_id),
    ) {
        if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_nz.get()).await {
            warn!(
                guild_id,
                suggestion_id = suggestion.id,
                channel_id = ch_nz.get(),
                "Refusing to sync Suggestion Box board post in channel outside guild"
            );
            return (Some(suggestion), false);
        }
        let is_forum_post = suggestion
            .board_thread_id
            .and_then(from_db_id)
            .is_some_and(|tid| tid.get() == msg_nz.get());

        let mut synced = true;
        if is_forum_post {
            if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, msg_nz.get())
                .await
            {
                warn!(
                    guild_id,
                    suggestion_id = suggestion.id,
                    thread_id = msg_nz.get(),
                    "Refusing to sync Suggestion Box Forum thread outside guild"
                );
                return (Some(suggestion), false);
            }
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
                    Ok(serenity::Channel::GuildThread(th)) => Some(th.applied_tags.to_vec()),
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
                synced = false;
                warn!(
                    suggestion_id = suggestion.id,
                    thread_id = msg_nz.get(),
                    error = %err,
                    "Failed to edit Suggestion Box Forum starter card"
                );
            }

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
                synced = false;
                warn!(
                    suggestion_id = suggestion.id,
                    channel_id = ch_nz.get(),
                    message_id = msg_nz.get(),
                    error = %err,
                    "Failed to edit Suggestion Box board message"
                );
            }
            // Also lock & archive (or unlock/unarchive) attached discussion threads on text-channel boards.
            if let Some(tid_nz) = suggestion.board_thread_id.and_then(from_db_id) {
                let tid = ThreadId::new(tid_nz.get());
                let thread_edit = if !is_votable_status(&suggestion.status) {
                    EditThread::new().locked(true).archived(true)
                } else {
                    EditThread::new().archived(false).locked(false)
                };
                if let Err(err) = thread_edit.execute(http, tid).await {
                    warn!(
                        suggestion_id = suggestion.id,
                        thread_id = tid_nz.get(),
                        error = %err,
                        "Failed to update Suggestion Box discussion thread lock state"
                    );
                }
            }
        }

        return (Some(suggestion), synced);
    }

    // Not yet published: check configured board channel.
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

    let is_forum = match cache.and_then(|c| {
        c.guild(GuildId::new(guild_id)).and_then(|g| {
            g.viewable_channels
                .get(&board_cid)
                .map(|ch| ch.base.kind == ChannelType::Forum)
        })
    }) {
        Some(v) => v,
        None => board_cid
            .widen()
            .to_channel(http, None)
            .await
            .ok()
            .and_then(|ch| ch.guild())
            .is_some_and(|g| {
                g.base.guild_id.get() == guild_id && g.base.kind == ChannelType::Forum
            }),
    };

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
                        .kind(ChannelType::PublicThread)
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
