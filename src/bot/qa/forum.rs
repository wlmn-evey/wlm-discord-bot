use std::collections::HashSet;

use poise::serenity_prelude as serenity;
use serde::Serialize;
use serenity::{
    ChannelId, ChannelType, CreateAllowedMentions, CreateForumPost, EditMessage, EditThread,
    EmojiId, ForumEmoji, ForumTag, ForumTagId, MessageFlags, MessageId, ThreadId,
};
use sqlx::PgPool;
use tracing::{info, warn};

use crate::bot::ui::v2_channel_message;
use crate::db::qa::{self, QaQuestionRow, QaTagRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::cards::{build_forum_answer_card, build_forum_question_card};
use super::resolve_public_author_label;

pub const DISCORD_FORUM_MAX_AVAILABLE_TAGS: usize = 20;
pub const DISCORD_FORUM_MAX_APPLIED_TAGS: usize = 5;
pub const DISCORD_FORUM_TAG_NAME_MAX_LEN: usize = 20;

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

fn plan_forum_tag_patch(
    existing: &[ForumTag],
    desired: &[DesiredForumTag],
) -> (bool, Vec<PatchForumTag>) {
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut patched: Vec<PatchForumTag> = Vec::with_capacity(existing.len() + desired.len());

    // Preserve every existing Forum tag WITH its original ID so existing posts keep their tags.
    for tag in existing {
        seen_lower.insert(tag.name.trim().to_ascii_lowercase());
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
        let lower = want.name.trim().to_ascii_lowercase();
        if seen_lower.insert(lower) {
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
        let target = want.name.trim().to_ascii_lowercase();
        if let Some(found) = available
            .iter()
            .find(|t| t.name.trim().to_ascii_lowercase() == target)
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

/// Ensure all desired Forum tags exist on `forum_channel_id` (preserving existing tag IDs and
/// respecting Discord's 20-tag channel cap) and return the up-to-5 `ForumTagId`s to apply.
async fn ensure_forum_tags_for_question(
    http: &serenity::Http,
    forum_channel_id: ChannelId,
    question: &QaQuestionRow,
    tags: &[QaTagRow],
) -> Option<Vec<ForumTagId>> {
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

    Some(resolve_applied_tag_ids(&effective_tags, &desired))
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
    let question = qa::get_question(pool, guild_id, question_id).await.ok()??;
    let settings = qa::get_settings(pool, guild_id).await.ok()?;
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
    let components = build_forum_question_card(
        &question,
        &tags,
        &author_label,
        accepted_preview
            .as_ref()
            .map(|(author, body)| (author.as_str(), body.as_str())),
    );

    // Existing Forum post: update starter card + tags + archive/lock state.
    if let Some(tid_nz) = question.forum_thread_id.and_then(from_db_id) {
        let tid = tid_nz.get();
        let starter_mid = question
            .forum_starter_message_id
            .and_then(from_db_id)
            .map(|nz| nz.get())
            .unwrap_or(tid);

        // If the question is open/approved, make sure the thread is unarchived before editing.
        if question.status == "approved" {
            let _ = EditThread::new()
                .archived(false)
                .locked(false)
                .execute(http, ThreadId::new(tid))
                .await;
        }

        if let Err(err) = ChannelId::new(tid)
            .widen()
            .edit_message(
                http,
                MessageId::new(starter_mid),
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(components)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
        {
            warn!(
                question_id = question.id,
                thread_id = tid,
                error = %err,
                "Failed to update Q&A Forum starter message"
            );
        }

        let forum_cid = question
            .forum_channel_id
            .and_then(from_db_id)
            .map(|nz| ChannelId::new(nz.get()))
            .or(resolve_target_forum_channel(pool, guild_id, question.category_id).await);

        let mut edit_thread = EditThread::new();
        let mut has_thread_changes = false;

        if let Some(fcid) = forum_cid
            && let Some(applied) =
                ensure_forum_tags_for_question(http, fcid, &question, &tags).await
        {
            edit_thread = edit_thread.applied_tags(applied);
            has_thread_changes = true;
        }

        if question.status == "closed" && settings.forum_auto_archive_on_close {
            edit_thread = edit_thread.locked(true).archived(true);
            has_thread_changes = true;
        } else if question.status == "approved" {
            edit_thread = edit_thread.locked(false).archived(false);
            has_thread_changes = true;
        }

        if has_thread_changes && let Err(err) = edit_thread.execute(http, ThreadId::new(tid)).await
        {
            warn!(
                question_id = question.id,
                thread_id = tid,
                error = %err,
                "Failed to update Q&A Forum thread metadata/tags"
            );
        }

        return Some(tid);
    }

    // Not yet published: only auto-publish approved questions when a Forum channel is configured.
    if question.status != "approved" {
        return None;
    }
    let forum_cid = resolve_target_forum_channel(pool, guild_id, question.category_id).await?;
    let applied_tags = ensure_forum_tags_for_question(http, forum_cid, &question, &tags)
        .await
        .unwrap_or_default();

    let post_title = truncate_chars(question.title.trim(), 100);
    let post_name = if post_title.chars().count() < 2 {
        format!("Question #{}", question.id)
    } else {
        post_title
    };

    let starter_msg = v2_channel_message(components, CreateAllowedMentions::new());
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
                    "Published Q&A Forum post but failed to persist thread IDs"
                );
            } else {
                info!(
                    guild_id,
                    question_id = question.id,
                    forum_channel_id = forum_cid.get(),
                    thread_id = tid,
                    "Published Q&A question to Discord Forum"
                );
            }
            Some(tid)
        }
        Err(err) => {
            warn!(
                question_id = question.id,
                forum_channel_id = forum_cid.get(),
                error = %err,
                "Failed to create Discord Forum post for approved Q&A question"
            );
            None
        }
    }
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
    let answer = qa::get_answer(pool, guild_id, answer_id).await.ok()??;
    if answer.status != "approved" {
        return None;
    }
    let question = qa::get_question(pool, guild_id, answer.question_id)
        .await
        .ok()??;

    // Ensure the parent question has a Forum thread first (if Forum sync is enabled).
    let thread_id = match question.forum_thread_id.and_then(from_db_id) {
        Some(nz) => nz.get(),
        None => sync_question_forum_post(http, cache, pool, guild_id, question.id).await?,
    };

    let author_label =
        resolve_public_author_label(cache, guild_id, answer.author_id, answer.show_author_name);
    let components = build_forum_answer_card(&question, &answer, &author_label);

    if let Some(mid_nz) = answer.forum_message_id.and_then(from_db_id) {
        let mid = mid_nz.get();
        if let Err(err) = ChannelId::new(thread_id)
            .widen()
            .edit_message(
                http,
                MessageId::new(mid),
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(components)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
        {
            warn!(
                answer_id = answer.id,
                thread_id,
                message_id = mid,
                error = %err,
                "Failed to update Q&A Forum answer card"
            );
        }
        return Some(mid);
    }

    match ChannelId::new(thread_id)
        .widen()
        .send_message(
            http,
            v2_channel_message(components, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(sent) => {
            let mid = sent.id.get();
            if let Err(err) = qa::set_answer_forum_message(pool, guild_id, answer.id, mid).await {
                warn!(
                    answer_id = answer.id,
                    message_id = mid,
                    error = %err,
                    "Posted Q&A Forum answer card but failed to persist forum_message_id"
                );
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

/// Sync a question's Forum starter post AND all of its approved official answers inside the thread.
/// Ideal after accepting/switching the accepted answer or manually syncing from the Staff Dashboard.
pub async fn sync_question_and_answers_forum(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> Option<u64> {
    let tid = sync_question_forum_post(http, cache, pool, guild_id, question_id).await?;
    if let Ok((answers, _)) = qa::list_answers(pool, guild_id, question_id, true, 100, 0).await {
        for ans in answers {
            let _ = sync_answer_forum_message(http, cache, pool, guild_id, ans.id).await;
        }
    }
    Some(tid)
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
}
