//! Delivery is separate from the database erasure. Only edit known bot messages,
//! never republish a deleted post or edit a member's own Discord reply.
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, EditMessage, EditThread, MessageFlags, MessageId,
    ThreadId,
};
use sqlx::PgPool;
use tracing::warn;

use crate::bot::qa::{
    self,
    forum::{self, ChannelGuildStatus},
};
use crate::bot::ui::{container, text};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

#[derive(sqlx::FromRow)]
struct Work {
    id: i64,
    guild_id: i64,
    kind: String,
    source_table: String,
    source_id: i64,
    target_id: i64,
    channel_id: i64,
    attempts: i32,
    restore_archive: bool,
}

async fn claim(pool: &PgPool) -> sqlx::Result<Option<Work>> {
    // A crashed worker leaves a short lease, not a permanently stuck claim.
    sqlx::query_as(
        "UPDATE privacy_discord_cleanup SET next_attempt = NOW() + INTERVAL '3 minutes'
         WHERE id = (SELECT id FROM privacy_discord_cleanup WHERE next_attempt <= NOW()
                     ORDER BY next_attempt, id LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id, guild_id, kind, source_table, source_id, target_id, channel_id,
                   attempts, restore_archive",
    )
    .fetch_optional(pool)
    .await
}

async fn acknowledge(pool: &PgPool, work: &Work, ok: bool) -> sqlx::Result<()> {
    if ok {
        sqlx::query("DELETE FROM privacy_discord_cleanup WHERE id = $1 AND attempts = $2")
            .bind(work.id)
            .bind(work.attempts)
            .execute(pool)
            .await?;
    } else {
        let seconds = 30_i32 * 2_i32.pow(work.attempts.clamp(0, 7) as u32);
        sqlx::query(
            "UPDATE privacy_discord_cleanup SET attempts = attempts + 1,
                    next_attempt = NOW() + make_interval(secs => $3::int)
                    WHERE id = $1 AND attempts = $2",
        )
        .bind(work.id)
        .bind(work.attempts)
        .bind(seconds)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn delivered<T>(result: Result<T, serenity::Error>) -> bool {
    match result {
        Ok(_) => true,
        Err(e) => forum::is_discord_not_found(&e),
    }
}

// Record the restoration before opening an archived thread. A crash or
// a rejected re-archive must not leave a private thread open on the next try.
async fn temporarily_open(
    pool: &PgPool,
    discord: &DiscordHandle,
    work: &Work,
) -> anyhow::Result<()> {
    let updated = sqlx::query(
        "UPDATE privacy_discord_cleanup SET restore_archive = TRUE
         WHERE id = $1 AND attempts = $2",
    )
    .bind(work.id)
    .bind(work.attempts)
    .execute(pool)
    .await?;
    anyhow::ensure!(updated.rows_affected() == 1, "superseded privacy cleanup");
    EditThread::new()
        .archived(false)
        .execute(&discord.http, ThreadId::new(work.channel_id as u64))
        .await?;
    Ok(())
}

async fn deliver(pool: &PgPool, discord: &DiscordHandle, work: &Work) -> anyhow::Result<bool> {
    let guild = work.guild_id as u64;
    let ch = work.channel_id as u64;
    let http = &discord.http;
    let cache = Some(discord.cache.as_ref());
    match forum::inspect_channel_guild_status(http, cache, guild, ch).await {
        ChannelGuildStatus::NotFound => return Ok(true),
        ChannelGuildStatus::MatchesGuild => {}
        _ => return Ok(false),
    }
    // Wait for pending publishes. Later publishers re-read the author under
    // these same locks and will no longer render an erased row.
    let _guard = match work.source_table.as_str() {
        "ask_mod_threads" => crate::bot::ask_mod::ask_mod_inquiry_lock_for(guild, work.source_id),
        "qa_questions" => forum::question_forum_sync_lock(guild, work.source_id),
        "qa_answers" => forum::answer_forum_sync_lock(guild, work.source_id),
        "suggestions" => crate::bot::suggestions::suggestion_sync_lock_for(guild, work.source_id),
        _ => return Ok(false),
    }
    .lock_owned()
    .await;
    let thread = ThreadId::new(ch);
    if work.restore_archive {
        match EditThread::new().archived(true).execute(http, thread).await {
            Ok(_) => {}
            Err(e) => return Ok(forum::is_discord_not_found(&e)),
        }
        sqlx::query(
            "UPDATE privacy_discord_cleanup SET restore_archive = FALSE
             WHERE id = $1 AND attempts = $2",
        )
        .bind(work.id)
        .bind(work.attempts)
        .execute(pool)
        .await?;
    }
    if matches!(work.kind.as_str(), "ask_thread" | "thread_name") {
        let mut edit = EditThread::new().name("Removed content");
        if work.kind == "ask_thread" {
            edit = edit.locked(true).archived(true);
        }
        let result = edit.clone().execute(http, thread).await;
        if result.as_ref().is_err_and(forum::is_thread_archived_error) {
            temporarily_open(pool, discord, work).await?;
            let result = edit.archived(true).execute(http, thread).await;
            if result.is_err() {
                let _ = EditThread::new().archived(true).execute(http, thread).await;
            }
            return Ok(delivered(result));
        }
        return Ok(delivered(result));
    }

    let mut message_id = work.target_id as u64;
    let mut components = vec![container(
        Color::DARK_GREY,
        vec![text("This content was removed.")],
    )];
    // A deleted accepted answer must be removed from the starter without
    // overwriting another member's question. Serialize against normal updates.
    if work.kind == "qa_question" {
        let Some(q) = db::qa::get_question(pool, guild, work.target_id).await? else {
            return Ok(true);
        };
        if q.forum_thread_id != Some(work.channel_id) {
            return Ok(true);
        }
        message_id = q
            .forum_starter_message_id
            .and_then(from_db_id)
            .map_or(ch, |v| v.get());
        if q.author_id > 0 {
            let tags = db::qa::list_tags_for_question(pool, guild, q.id).await?;
            let author =
                qa::resolve_public_author_label(cache, guild, q.author_id, q.show_author_name);
            let accepted = match q.accepted_answer_id {
                Some(id) => db::qa::get_answer(pool, guild, id).await?.map(|a| {
                    (
                        qa::resolve_public_author_label(
                            cache,
                            guild,
                            a.author_id,
                            a.show_author_name,
                        ),
                        a.body,
                    )
                }),
                None => None,
            };
            components = qa::cards::build_forum_question_card(
                &q,
                &tags,
                &author,
                accepted.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            );
        }
    }
    let edit = EditMessage::new()
        .flags(MessageFlags::IS_COMPONENTS_V2)
        .components(components)
        .allowed_mentions(CreateAllowedMentions::new());
    let channel = ChannelId::new(ch).widen();
    let id = MessageId::new(message_id);
    let result = channel.edit_message(http, id, edit.clone()).await;
    if result.as_ref().is_err_and(forum::is_thread_archived_error) {
        // Keep the lock bit intact. Re-archive even if the edit fails.
        temporarily_open(pool, discord, work).await?;
        let result = channel.edit_message(http, id, edit).await;
        let restored = EditThread::new().archived(true).execute(http, thread).await;
        return Ok(delivered(result) && delivered(restored));
    }
    Ok(delivered(result))
}

pub fn spawn_discord_cleanup_worker(state: AppState) {
    let worker = state.clone();
    state.spawn_tracked(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = worker.shutdown.cancelled() => break,
                _ = tick.tick() => {}
            }
            let Some(discord) = worker.discord_handle().await else { continue };
            for _ in 0..24 {
                if worker.shutdown.is_cancelled() { break; }
                let work = match claim(&worker.pool).await {
                    Ok(Some(work)) => work,
                    Ok(None) => break,
                    Err(err) => {
                        warn!(error = %err, "Could not claim Discord privacy cleanup");
                        break;
                    }
                };
                let completed = worker.is_guild_allowed(work.guild_id as u64)
                    && deliver(&worker.pool, &discord, &work).await.unwrap_or(false);
                if !completed && work.attempts % 5 == 0 {
                    warn!(guild_id=work.guild_id, operation=%work.kind, job=work.id,
                        "Discord privacy cleanup pending. Check bot access and channel permissions");
                }
                if let Err(err) = acknowledge(&worker.pool, &work, completed).await {
                    warn!(error = %err, "Could not acknowledge Discord privacy cleanup");
                    break;
                }
            }
        }
    });
}
