use poise::serenity_prelude as serenity;
use serenity::{Color, GuildId, Member, UserId};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::auth::{can_actor_manage_staff_notes_for, is_staff_moderator, resolve_live_member};
use super::mod_log::{ModLogCard, send_mod_log_v2};

pub(super) enum NoteDeleteOutcome {
    Deleted,
    NotFound,
    Forbidden(&'static str),
}

async fn autocomplete_guild_notes<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let actor = ctx.author_member().await;
    let q = partial.trim();
    let rows = db::notes::list_recent_guild_notes(
        &ctx.data().pool,
        guild_id.get(),
        (!q.is_empty()).then_some(q),
        25,
    )
    .await
    .unwrap_or_default();
    let state = ctx.data();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = rows
        .into_iter()
        .filter(|n| {
            let Some(actor_ref) = actor.as_deref() else {
                return false;
            };
            let Some(uid) = from_db_id(n.user_id) else {
                return true;
            };
            can_actor_manage_staff_notes_for(
                ctx.cache(),
                guild_id,
                actor_ref,
                UserId::new(uid.get()),
                &state,
            )
            .is_ok()
        })
        .map(|n| {
            let label = truncate_chars(&format!("#{} ({}) {}", n.id, n.author_name, n.content), 95);
            serenity::AutocompleteChoice::new(label, n.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

pub(super) async fn delete_note_and_log(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    actor: &Member,
    note_id: i64,
    only_for_user: Option<u64>,
) -> Result<NoteDeleteOutcome, BotError> {
    let Some(existing) =
        db::notes::get_note_by_id(&ctx.data().pool, guild_id.get(), note_id).await?
    else {
        return Ok(NoteDeleteOutcome::NotFound);
    };
    if let Some(uid) = only_for_user
        && existing.user_id != uid as i64
    {
        return Ok(NoteDeleteOutcome::NotFound);
    }
    if let Some(target_uid) = from_db_id(existing.user_id)
        && let Err(msg) = can_actor_manage_staff_notes_for(
            ctx.cache(),
            guild_id,
            actor,
            UserId::new(target_uid.get()),
            &ctx.data(),
        )
    {
        return Ok(NoteDeleteOutcome::Forbidden(msg));
    }

    let deleted = match only_for_user {
        Some(uid) => {
            db::notes::delete_note_for_user(&ctx.data().pool, guild_id.get(), uid, note_id).await?
        }
        None => db::notes::delete_note(&ctx.data().pool, guild_id.get(), note_id).await?,
    };
    let Some(deleted) = deleted else {
        return Ok(NoteDeleteOutcome::NotFound);
    };

    let actor_id = actor.user.id.get();
    let target_uid = from_db_id(deleted.user_id).map(|n| n.get());
    let preserved = truncate_chars(&deleted.content, 300);
    let author_label = from_db_id(deleted.author_id)
        .map(|id| format!("<@{}>", id.get()))
        .unwrap_or_else(|| deleted.author_name.clone());
    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note_deleted",
        target_uid,
        None,
        actor_id,
        &format!("Deleted staff note #{note_id} (by {author_label}): {preserved}"),
    )
    .await?;

    let mut log_card = ModLogCard::new(
        format!("🗑️ Staff Note #{note_id} Deleted"),
        Color::DARK_GREY,
    )
    .field("Deleted By", format!("<@{actor_id}>"))
    .field("Original Author", author_label);
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    log_card = log_card.block("Original Note", &preserved);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    Ok(NoteDeleteOutcome::Deleted)
}

/// Delete a staff note by its ID (with search autocomplete).
#[poise::command(slash_command, guild_only)]
pub async fn delnote(
    ctx: BotContext<'_>,
    #[description = "Note to delete (search by ID, author, or text)"]
    #[min = 1]
    #[autocomplete = "autocomplete_guild_notes"]
    id: i64,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can delete staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;
    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Couldn't verify your server roles right now.")
            .await?;
        return Ok(());
    };
    match delete_note_and_log(ctx, guild_id, &actor, id, None).await? {
        NoteDeleteOutcome::Deleted => {
            ctx.say(format!("🗑️ Deleted staff note **#{id}**.")).await?;
        }
        NoteDeleteOutcome::NotFound => {
            ctx.say(format!("Couldn't find a staff note with ID `#{id}`."))
                .await?;
        }
        NoteDeleteOutcome::Forbidden(msg) => {
            ctx.say(msg).await?;
        }
    }
    Ok(())
}
