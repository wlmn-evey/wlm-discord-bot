pub mod cards;
pub mod commands;
pub mod forum;
pub mod interactions;
pub mod modals;
pub mod workers;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, EditMessage, GuildId, MessageFlags, MessageId, UserId,
};
use tracing::warn;

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db::qa::{self, QaAnswerRow, QaQuestionRow, QaTagRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

pub const QA_CUSTOM_ID_PREFIX: &str = "qa:";

pub use commands::{post_qa_hub_panel, qa, setup_qa_panel};
pub use forum::{
    CLOSED_FORUM_RECONCILE_WINDOW_DAYS, ForumReconcileSummary, ForumReplyMessage,
    ForumThreadReconcileStats, JOB_QA_FORUM_RECONCILE, QaForumSyncError,
    delete_forum_answer_message, delete_forum_answer_message_in_guild, forum_thread_url,
    merge_qa_forum_applied_tags, on_forum_message, on_forum_message_update,
    on_forum_messages_deleted, reconcile_all_forum_replies_once, reconcile_forum_thread_replies,
    reconcile_forum_thread_snapshot, spawn_qa_forum_reply_reconcile_task,
    sync_answer_forum_message, sync_answer_forum_message_debounced,
    sync_question_and_answers_forum, sync_question_forum_post, sync_question_forum_post_debounced,
    trigger_qa_forum_reply_reconciliation,
};
pub use interactions::handle_qa_interaction;
pub use workers::{
    spawn_qa_counter_reconciliation_task, spawn_qa_stale_escalation_task, spawn_qa_xp_award_task,
};

/// Resolve a guild member's display name from the live cache when `show_author_name` is true.
/// Never leaks raw Discord IDs into public cards — falls back to `"Community Member"` if uncached.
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

/// Resolve a guild member's mention/name for **staff-only** moderation surfaces.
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

/// Post a persistent pending-question moderation alert card to `mod_alert_channel_id` (if set).
pub async fn post_question_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    is_resubmission: bool,
) {
    let Ok(cfg) = qa::get_settings(&state.pool, guild_id).await else {
        return;
    };
    let Some(ch_raw) = cfg.mod_alert_channel_id.and_then(from_db_id) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            question_id = question.id,
            channel_id = ch_raw.get(),
            "Refusing to post Q&A question mod alert to channel outside guild"
        );
        return;
    }

    let author_label = resolve_staff_author_label(cache, guild_id, question.author_id);
    let components =
        cards::build_mod_alert_question(question, tags, &author_label, is_resubmission);
    let msg_payload = v2_channel_message(components, CreateAllowedMentions::new());
    match ChannelId::new(ch_raw.get())
        .widen()
        .send_message(http, msg_payload)
        .await
    {
        Ok(sent) => {
            let _ = qa::set_question_mod_alert_message(
                &state.pool,
                guild_id,
                question.id,
                ch_raw.get(),
                sent.id.get(),
            )
            .await;
        }
        Err(err) => {
            warn!(
                question_id = question.id,
                channel_id = ch_raw.get(),
                error = %err,
                "Failed to post Q&A question moderation alert card"
            );
        }
    }
}

/// Post a persistent pending-answer moderation alert card to `mod_alert_channel_id` (if set).
pub async fn post_answer_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
) {
    let Ok(cfg) = qa::get_settings(&state.pool, guild_id).await else {
        return;
    };
    let Some(ch_raw) = cfg.mod_alert_channel_id.and_then(from_db_id) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            answer_id = answer.id,
            channel_id = ch_raw.get(),
            "Refusing to post Q&A answer mod alert to channel outside guild"
        );
        return;
    }

    let author_label = resolve_staff_author_label(cache, guild_id, answer.author_id);
    let components = cards::build_mod_alert_answer(question, answer, &author_label);
    let msg_payload = v2_channel_message(components, CreateAllowedMentions::new());
    match ChannelId::new(ch_raw.get())
        .widen()
        .send_message(http, msg_payload)
        .await
    {
        Ok(sent) => {
            let _ = qa::set_answer_mod_alert_message(
                &state.pool,
                guild_id,
                answer.id,
                ch_raw.get(),
                sent.id.get(),
            )
            .await;
        }
        Err(err) => {
            warn!(
                answer_id = answer.id,
                channel_id = ch_raw.get(),
                error = %err,
                "Failed to post Q&A answer moderation alert card"
            );
        }
    }
}

/// Refresh the existing persistent staff Discord mod-alert card when a `pending` question is
/// edited before review (`QA-01`), updating its text and revision-guarded Approve button in-place.
/// Falls back to posting a fresh card if the prior card was deleted or not yet posted.
pub async fn refresh_pending_question_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    question: &QaQuestionRow,
    tags: &[QaTagRow],
) {
    if let (Some(ch_raw), Some(msg_raw)) = (
        question.mod_alert_channel_id.and_then(from_db_id),
        question.mod_alert_message_id.and_then(from_db_id),
    ) && crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await
    {
        let author_label = resolve_staff_author_label(cache, guild_id, question.author_id);
        let components = cards::build_mod_alert_question(question, tags, &author_label, true);
        let edit = EditMessage::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .allowed_mentions(CreateAllowedMentions::new());
        match ChannelId::new(ch_raw.get())
            .widen()
            .edit_message(http, MessageId::new(msg_raw.get()), edit)
            .await
        {
            Ok(_) => return,
            Err(err) => {
                warn!(
                    guild_id,
                    question_id = question.id,
                    channel_id = ch_raw.get(),
                    message_id = msg_raw.get(),
                    error = %err,
                    "Failed to refresh pending Q&A mod-alert card in-place; posting fresh card"
                );
            }
        }
    }
    post_question_mod_alert(http, cache, state, guild_id, question, tags, true).await;
}

/// Update the persisted Discord mod-alert card for a question once it has been moderated
/// (whether from Discord OR from the Staff Dashboard!).
pub async fn sync_question_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    question: &QaQuestionRow,
    tags: &[QaTagRow],
    moderator_label: &str,
) {
    let (Some(ch_raw), Some(msg_raw)) = (
        question.mod_alert_channel_id.and_then(from_db_id),
        question.mod_alert_message_id.and_then(from_db_id),
    ) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            question_id = question.id,
            channel_id = ch_raw.get(),
            "Refusing to sync Q&A question mod alert in channel outside guild"
        );
        return;
    }
    let author_label = resolve_staff_author_label(cache, guild_id, question.author_id);
    let components =
        cards::build_mod_alert_question_resolved(question, tags, &author_label, moderator_label);
    let edit = EditMessage::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .components(components)
        .allowed_mentions(CreateAllowedMentions::new());
    let _ = ChannelId::new(ch_raw.get())
        .widen()
        .edit_message(http, MessageId::new(msg_raw.get()), edit)
        .await;
}

/// Update the persisted Discord mod-alert card for an answer once it has been moderated.
pub async fn sync_answer_mod_alert(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
    moderator_label: &str,
) {
    let (Some(ch_raw), Some(msg_raw)) = (
        answer.mod_alert_channel_id.and_then(from_db_id),
        answer.mod_alert_message_id.and_then(from_db_id),
    ) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_raw.get()).await {
        warn!(
            guild_id,
            answer_id = answer.id,
            channel_id = ch_raw.get(),
            "Refusing to sync Q&A answer mod alert in channel outside guild"
        );
        return;
    }
    let author_label = resolve_staff_author_label(cache, guild_id, answer.author_id);
    let components =
        cards::build_mod_alert_answer_resolved(question, answer, &author_label, moderator_label);
    let edit = EditMessage::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .components(components)
        .allowed_mentions(CreateAllowedMentions::new());
    let _ = ChannelId::new(ch_raw.get())
        .widen()
        .edit_message(http, MessageId::new(msg_raw.get()), edit)
        .await;
}

/// Best-effort DM to the question author when a moderator approves, rejects, or closes their question.
pub async fn notify_author_question_moderated(
    http: &serenity::Http,
    question: &QaQuestionRow,
    new_status: &str,
    reason: Option<&str>,
) {
    let Some(uid) = from_db_id(question.author_id) else {
        return;
    };
    let Ok(dm) = UserId::new(uid.get()).create_dm_channel(http).await else {
        return;
    };

    let (accent, heading, body) = match new_status {
        "approved" => {
            let forum_line = question
                .forum_thread_id
                .and_then(from_db_id)
                .map(|tid| {
                    format!(
                        "\n\n📌 **Forum post:** {}",
                        forum::forum_thread_url(question.guild_id as u64, tid.get())
                    )
                })
                .unwrap_or_default();
            (
                Color::DARK_GREEN,
                "### ✅ Your Q&A Question Was Approved",
                format!(
                    "Your question **{}** (`#{}`) is now live in the community Q&A!{forum_line}\n\n\
                     -# You can check replies or adjust your name visibility anytime with `/qa mine`.",
                    truncate_chars(&question.title, 180),
                    question.id
                ),
            )
        }
        "rejected" => {
            let feedback = reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| format!("\n\n**Moderator feedback:**\n> {}", truncate_chars(r, 400)))
                .unwrap_or_default();
            (
                Color::ORANGE,
                "### 📝 Update on Your Q&A Question",
                format!(
                    "Your question **{}** (`#{}`) wasn't approved as written.{feedback}\n\n\
                     -# You can edit and resubmit it anytime from `/qa mine`.",
                    truncate_chars(&question.title, 180),
                    question.id
                ),
            )
        }
        "closed" => {
            let close_line = reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| format!("\n\n**Reason:** {}", truncate_chars(r, 400)))
                .unwrap_or_default();
            (
                Color::DARK_GREY,
                "### 🔒 Your Q&A Question Was Closed",
                format!(
                    "Your question **{}** (`#{}`) has been closed to new answers.{close_line}",
                    truncate_chars(&question.title, 180),
                    question.id
                ),
            )
        }
        _ => return,
    };

    let card = vec![container(
        accent,
        vec![text(heading), divider(), text(safe_v2_text(&body, 3_500))],
    )];
    let _ = dm
        .id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await;
}

/// Best-effort DM to an answer author when a moderator approves or rejects their answer.
pub async fn notify_author_answer_moderated(
    http: &serenity::Http,
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
    new_status: &str,
    reason: Option<&str>,
) {
    let Some(uid) = from_db_id(answer.author_id) else {
        return;
    };
    let Ok(dm) = UserId::new(uid.get()).create_dm_channel(http).await else {
        return;
    };

    let (accent, heading, body) = match new_status {
        "approved" => {
            let forum_line = question
                .forum_thread_id
                .and_then(from_db_id)
                .map(|tid| {
                    format!(
                        "\n\n📌 **Forum post:** {}",
                        forum::forum_thread_url(question.guild_id as u64, tid.get())
                    )
                })
                .unwrap_or_default();
            (
                Color::DARK_GREEN,
                "### ✅ Your Q&A Answer Was Approved",
                format!(
                    "Your answer to **{}** (`#{}`) is now live in the community Q&A! Thank you for sharing your perspective.{forum_line}",
                    truncate_chars(&question.title, 180),
                    question.id
                ),
            )
        }
        "rejected" => {
            let feedback = reason
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|r| format!("\n\n**Moderator feedback:**\n> {}", truncate_chars(r, 400)))
                .unwrap_or_default();
            (
                Color::ORANGE,
                "### 📝 Update on Your Q&A Answer",
                format!(
                    "Your answer to **{}** (`#{}`) wasn't approved.{feedback}",
                    truncate_chars(&question.title, 180),
                    question.id
                ),
            )
        }
        _ => return,
    };

    let card = vec![container(
        accent,
        vec![text(heading), divider(), text(safe_v2_text(&body, 3_500))],
    )];
    let _ = dm
        .id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await;
}

/// Best-effort DM to an answer author when the question author accepts their answer.
pub async fn notify_author_answer_accepted(
    http: &serenity::Http,
    question: &QaQuestionRow,
    answer: &QaAnswerRow,
) {
    if question.author_id == answer.author_id {
        return;
    }
    let Some(uid) = from_db_id(answer.author_id) else {
        return;
    };
    let Ok(dm) = UserId::new(uid.get()).create_dm_channel(http).await else {
        return;
    };

    let body = format!(
        "The person who asked **{}** (`#{}`) marked your answer as the accepted solution! Thanks for helping out.",
        truncate_chars(&question.title, 180),
        question.id
    );
    let card = vec![container(
        Color::DARK_GREEN,
        vec![
            text("### 🌟 Your Q&A Answer Was Accepted!"),
            divider(),
            text(safe_v2_text(&body, 3_500)),
        ],
    )];
    let _ = dm
        .id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await;
}
