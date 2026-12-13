pub mod cards;
pub mod commands;
pub mod interactions;
pub mod modals;
pub mod sla;

use std::sync::{Arc, OnceLock};

use dashmap::{DashMap, DashSet};
use poise::serenity_prelude as serenity;
use serenity::{
    AutoArchiveDuration, ChannelId, ChannelType, Color, CreateAllowedMentions, CreateThread,
    EditMessage, EditThread, GenericChannelId, GuildId, Message, MessageFlags, MessageId,
    MessageType, RoleId, ThreadId, UserId,
};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::bot::moderation::member_is_staff_moderator;
use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db::ask_mod::{
    self, AskModAttachment, AskModError, AskModSettingsRow, AskModThreadRow, NewAskModInquiry,
    NewAskModMessage,
};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

pub const ASK_MOD_CUSTOM_ID_PREFIX: &str = "modq:";

pub use commands::{ask_a_mod, post_ask_mod_hub_panel, setup_ask_mod_panel};
pub use interactions::handle_ask_mod_interaction;
pub use sla::{
    EVENT_ASK_MOD_SLA, build_sla_allowed_mentions, build_sla_reminder_card, run_ask_mod_sla_sweep,
    run_ask_mod_sla_sweep_for_guild, spawn_ask_mod_sla_task,
};

/// Direct Discord URL to a private Ask a Mod thread.
pub fn thread_url(guild_id: u64, thread_id: u64) -> String {
    format!("https://discord.com/channels/{guild_id}/{thread_id}")
}

/// Convert stored minutes into Serenity's `AutoArchiveDuration`.
pub fn auto_archive_duration_from_minutes(minutes: i64) -> AutoArchiveDuration {
    match minutes {
        60 => AutoArchiveDuration::OneHour,
        1440 => AutoArchiveDuration::OneDay,
        10080 => AutoArchiveDuration::OneWeek,
        _ => AutoArchiveDuration::ThreeDays,
    }
}

/// Resolve the moderator role IDs to invite/ping into new Ask a Mod threads.
/// Uses `ask_mod_settings.ping_role_ids` when configured, falling back to the guild's configured
/// `flag_moderator_role_ids`.
pub fn resolve_ping_roles(gcfg: &ResolvedGuildConfig, cfg: &AskModSettingsRow) -> Vec<RoleId> {
    let custom = cfg.parsed_ping_role_ids();
    let ids: Vec<u64> = if !custom.is_empty() {
        custom
    } else {
        gcfg.flag_moderator_role_ids.iter().copied().collect()
    };
    ids.into_iter().map(RoleId::new).collect()
}

pub fn resolve_member_label(
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    user_id: i64,
) -> String {
    let Some(uid) = from_db_id(user_id) else {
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

pub fn resolve_member_plain_name(
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    user_id: i64,
) -> String {
    let Some(uid) = from_db_id(user_id) else {
        return "Unknown".to_string();
    };
    if let Some(c) = cache
        && let Some(guild) = c.guild(GuildId::new(guild_id))
        && let Some(member) = guild.members.get(&UserId::new(uid.get()))
    {
        return member.display_name().to_string();
    }
    format!("User {}", uid.get())
}

static ASK_MOD_OPEN_IN_FLIGHT: OnceLock<DashSet<(u64, u64)>> = OnceLock::new();

type InquiryLifecycleLockMap = DashMap<(u64, i64), Arc<Mutex<()>>>;

static ASK_MOD_INQUIRY_LOCKS: OnceLock<InquiryLifecycleLockMap> = OnceLock::new();

/// Per-`(guild_id, inquiry_id)` async mutex serializing Discord thread lifecycle operations
/// (`reply`, `claim`, `close`, `reopen`) so a concurrent dashboard reply or claim can never
/// unlock or post into a concurrently closed thread (`QA-16`).
pub fn ask_mod_inquiry_lock_for(guild_id: u64, inquiry_id: i64) -> Arc<Mutex<()>> {
    let map = ASK_MOD_INQUIRY_LOCKS.get_or_init(DashMap::new);
    if map.len() > 1_024 {
        map.retain(|_, v| Arc::strong_count(v) > 1);
    }
    map.entry((guild_id, inquiry_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn is_thread_archived_error(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp))
            if resp.error.code.0 as i64 == 50083
    )
}

struct OpenInFlightGuard {
    key: (u64, u64),
}

impl OpenInFlightGuard {
    fn acquire(guild_id: u64, author_id: u64) -> Option<Self> {
        let set = ASK_MOD_OPEN_IN_FLIGHT.get_or_init(DashSet::new);
        let key = (guild_id, author_id);
        if set.insert(key) {
            Some(Self { key })
        } else {
            None
        }
    }
}

impl Drop for OpenInFlightGuard {
    fn drop(&mut self) {
        if let Some(set) = ASK_MOD_OPEN_IN_FLIGHT.get() {
            set.remove(&self.key);
        }
    }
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

/// End-to-end flow: validate, check limits, create private Discord thread, add member + ping mods,
/// persist in PostgreSQL, and optionally post a staff alert card.
#[allow(clippy::too_many_arguments)]
pub async fn open_ask_mod_inquiry(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    author_id: u64,
    author_display_name: &str,
    topic: &str,
    subject: &str,
    initial_message: &str,
) -> Result<AskModThreadRow, AskModError> {
    let (clean_topic, clean_subject, clean_msg) =
        ask_mod::validate_inquiry_fields(topic, subject, initial_message)?;
    let _in_flight = OpenInFlightGuard::acquire(guild_id, author_id).ok_or_else(|| {
        AskModError::RateLimited(
            "Your Ask a Mod thread is already being created — please wait a second!".to_string(),
        )
    })?;
    let cfg = ask_mod::check_can_open_inquiry(&state.pool, guild_id, author_id).await?;

    let parent_cid = cfg
        .parent_channel_id
        .and_then(from_db_id)
        .map(|nz| ChannelId::new(nz.get()))
        .ok_or_else(|| {
            AskModError::Conflict(
                "Ask a Mod host channel is not configured yet. Please let an admin know."
                    .to_string(),
            )
        })?;

    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, parent_cid.get()).await {
        warn!(
            guild_id,
            parent_channel_id = parent_cid.get(),
            "Refusing to create Ask a Mod thread in host channel outside guild"
        );
        return Err(AskModError::Conflict(
            "The configured Ask a Mod host channel does not belong to this server. Please let an admin know."
                .to_string(),
        ));
    }

    // Discord strictly forbids `ChannelType::PrivateThread` inside Announcement (`News`) channels (`QA-05`).
    let cached_host_kind = cache.and_then(|c| {
        c.guild(GuildId::new(guild_id))
            .and_then(|g| g.viewable_channels.get(&parent_cid).map(|ch| ch.base.kind))
    });
    let host_kind = match cached_host_kind {
        Some(kind) => Some(kind),
        None => match parent_cid.widen().to_channel(http, None).await {
            Ok(serenity::Channel::GuildViewable(ch)) if ch.base.guild_id.get() == guild_id => {
                Some(ch.base.kind)
            }
            _ => None,
        },
    };
    if let Some(kind) = host_kind
        && kind != ChannelType::Text
    {
        warn!(
            guild_id,
            parent_channel_id = parent_cid.get(),
            channel_kind = ?kind,
            "Refusing to create Ask a Mod private thread in non-Text host channel"
        );
        return Err(AskModError::Conflict(
            "The configured Ask a Mod host channel does not support private threads (Announcement channels are unsupported). Please ask an admin to select a standard Text channel."
                .to_string(),
        ));
    }

    let thread_name = truncate_chars(&format!("ask-mod · {clean_subject}"), 96);
    let created_thread = CreateThread::new(thread_name)
        .kind(ChannelType::PrivateThread)
        .invitable(false)
        .auto_archive_duration(auto_archive_duration_from_minutes(cfg.auto_archive_minutes))
        .audit_log_reason("Ask a Mod private thread")
        .execute(http, parent_cid, None)
        .await
        .map_err(|err| {
            warn!(
                guild_id,
                parent_channel_id = parent_cid.get(),
                error = %err,
                "Failed to create Ask a Mod private Discord thread"
            );
            AskModError::Conflict(
                "Couldn't create a private thread in the configured channel. Please let an admin know to check bot thread permissions.".to_string(),
            )
        })?;

    let tid = created_thread.id;
    if let Err(err) = tid.add_thread_member(http, UserId::new(author_id)).await {
        warn!(
            thread_id = tid.get(),
            author_id,
            error = %err,
            "Failed to add member to newly created Ask a Mod private thread; deleting orphaned thread"
        );
        let _ = ChannelId::new(tid.get())
            .widen()
            .delete(http, Some("Cleanup failed Ask a Mod thread creation"))
            .await;
        return Err(AskModError::Conflict(
            "Couldn't add you to the new private thread. Please check your server permissions or try again."
                .to_string(),
        ));
    }

    let inquiry = match ask_mod::create_inquiry(
        &state.pool,
        &NewAskModInquiry {
            guild_id,
            author_id,
            author_name: author_display_name,
            topic: &clean_topic,
            subject: &clean_subject,
            initial_message: &clean_msg,
            parent_channel_id: parent_cid.get(),
            thread_id: tid.get(),
            starter_message_id: None,
        },
    )
    .await
    {
        Ok(inq) => inq,
        Err(err) => {
            warn!(
                guild_id,
                thread_id = tid.get(),
                author_id,
                error = %err,
                "Failed to persist Ask a Mod inquiry; deleting orphaned Discord thread"
            );
            let _ = ChannelId::new(tid.get())
                .widen()
                .delete(http, Some("Cleanup failed Ask a Mod DB creation"))
                .await;
            return Err(err);
        }
    };

    // Post opening Components V2 card with member + mod role pings so mods are added & notified.
    let gcfg = state.guild_config(guild_id).await;
    let ping_roles = resolve_ping_roles(&gcfg, &cfg);
    let role_mentions = ping_roles
        .iter()
        .map(|r| format!("<@&{}>", r.get()))
        .collect::<Vec<_>>()
        .join(" ");
    let ping_banner = if role_mentions.is_empty() {
        format!("🛡️ Private Ask a Mod thread for <@{author_id}>")
    } else {
        format!("🛡️ Private Ask a Mod thread for <@{author_id}> • {role_mentions}")
    };

    let author_label = resolve_member_label(cache, guild_id, inquiry.author_id);
    let starter_components = cards::build_thread_starter_components(
        &inquiry,
        &author_label,
        None,
        cfg.welcome_message.as_deref(),
        Some(ping_banner),
    );
    let allowed = CreateAllowedMentions::new()
        .users(vec![UserId::new(author_id)])
        .roles(ping_roles);

    match ChannelId::new(tid.get())
        .widen()
        .send_message(http, v2_channel_message(starter_components, allowed))
        .await
    {
        Ok(sent) => {
            let _ = ask_mod::set_starter_message(&state.pool, guild_id, inquiry.id, sent.id.get())
                .await;
        }
        Err(err) => {
            warn!(
                inquiry_id = inquiry.id,
                thread_id = tid.get(),
                error = %err,
                "Failed to post starter card inside Ask a Mod thread"
            );
        }
    }

    // Optional staff alert channel card with direct Jump to Thread & Claim buttons.
    if let Some(alert_nz) = cfg.staff_alert_channel_id.and_then(from_db_id) {
        if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, alert_nz.get()).await
        {
            warn!(
                guild_id,
                inquiry_id = inquiry.id,
                channel_id = alert_nz.get(),
                "Refusing to post Ask a Mod staff alert to channel outside guild"
            );
        } else {
            let url = thread_url(guild_id, tid.get());
            let alert_card = cards::build_staff_alert_card(&inquiry, &url);
            match ChannelId::new(alert_nz.get())
                .widen()
                .send_message(
                    http,
                    v2_channel_message(alert_card, CreateAllowedMentions::new()),
                )
                .await
            {
                Ok(sent) => {
                    let _ = ask_mod::set_staff_alert_message(
                        &state.pool,
                        guild_id,
                        inquiry.id,
                        alert_nz.get(),
                        sent.id.get(),
                    )
                    .await;
                }
                Err(err) => {
                    warn!(
                        inquiry_id = inquiry.id,
                        channel_id = alert_nz.get(),
                        error = %err,
                        "Failed to post Ask a Mod staff alert card"
                    );
                }
            }
        }
    }

    info!(
        guild_id,
        inquiry_id = inquiry.id,
        thread_id = tid.get(),
        author_id,
        "Created Ask a Mod private thread"
    );

    Ok(ask_mod::get_inquiry(&state.pool, guild_id, inquiry.id)
        .await?
        .unwrap_or(inquiry))
}

/// Update both the private thread starter card and the optional staff alert card in-place.
pub async fn sync_inquiry_cards(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    inquiry: &AskModThreadRow,
) {
    let lock = ask_mod_inquiry_lock_for(guild_id, inquiry.id);
    let _guard = lock.lock().await;
    let Ok(Some(live)) = ask_mod::get_inquiry(&state.pool, guild_id, inquiry.id).await else {
        return;
    };
    if live.author_id <= 0 || !ask_mod::is_active_status(&live.status) {
        return;
    }
    sync_inquiry_cards_locked(http, cache, state, guild_id, &live).await;
}

// Close and reopen already own the inquiry lock. Never acquire it twice.
async fn sync_inquiry_cards_locked(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    inquiry: &AskModThreadRow,
) {
    let cfg = ask_mod::get_settings(&state.pool, guild_id)
        .await
        .unwrap_or_else(|_| AskModSettingsRow::defaults_for(guild_id));
    let author_label = resolve_member_label(cache, guild_id, inquiry.author_id);
    let claimed_label = inquiry
        .claimed_by
        .map(|cid| resolve_member_plain_name(cache, guild_id, cid));

    if let (Some(tid_nz), Some(mid_nz)) = (
        from_db_id(inquiry.thread_id),
        inquiry.starter_message_id.and_then(from_db_id),
    ) && crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, tid_nz.get()).await
    {
        // Unarchive first in case Discord auto-archived the thread so message editing succeeds.
        let _ = EditThread::new()
            .archived(false)
            .execute(http, ThreadId::new(tid_nz.get()))
            .await;

        let components = cards::build_thread_starter_components(
            inquiry,
            &author_label,
            claimed_label.as_deref(),
            cfg.welcome_message.as_deref(),
            None,
        );
        let edit = EditMessage::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .allowed_mentions(CreateAllowedMentions::new());
        let _ = ChannelId::new(tid_nz.get())
            .widen()
            .edit_message(http, MessageId::new(mid_nz.get()), edit)
            .await;
    }

    if let (Some(ch_nz), Some(msg_nz)) = (
        inquiry.staff_alert_channel_id.and_then(from_db_id),
        inquiry.staff_alert_message_id.and_then(from_db_id),
    ) && crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch_nz.get()).await
    {
        let url = thread_url(guild_id, inquiry.thread_id as u64);
        let components = cards::build_staff_alert_card(inquiry, &url);
        let edit = EditMessage::new()
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .allowed_mentions(CreateAllowedMentions::new());
        let _ = ChannelId::new(ch_nz.get())
            .widen()
            .edit_message(http, MessageId::new(msg_nz.get()), edit)
            .await;
    }
}

/// Post a staff claim/unclaim notice inside an active Ask a Mod private thread after verifying
/// guild ownership and live open status. Unarchives transiently on Discord `50083` without ever
/// clearing `locked` (`QA-16`).
pub async fn post_claim_notice_to_discord(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    inquiry_id: i64,
    thread_id: u64,
    note: &str,
) {
    let lock = ask_mod_inquiry_lock_for(guild_id, inquiry_id);
    let _guard = lock.lock().await;

    let Ok(Some(live)) = ask_mod::get_inquiry(&state.pool, guild_id, inquiry_id).await else {
        return;
    };
    if live.author_id <= 0 || !ask_mod::is_active_status(&live.status) {
        return;
    }
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, thread_id).await {
        warn!(
            guild_id,
            inquiry_id,
            thread_id,
            "Refusing to post Ask a Mod claim notice into thread outside guild"
        );
        return;
    }

    let send_once = || {
        ChannelId::new(thread_id).widen().send_message(
            http,
            v2_channel_message(
                vec![container(
                    Color::from_rgb(99, 102, 241),
                    vec![text(note.to_string())],
                )],
                CreateAllowedMentions::new(),
            ),
        )
    };

    if let Err(err) = send_once().await {
        if is_thread_archived_error(&err) {
            // Active thread auto-archived due to inactivity: unarchive WITHOUT unlocking.
            let _ = EditThread::new()
                .archived(false)
                .execute(http, ThreadId::new(thread_id))
                .await;
            let _ = send_once().await;
        } else {
            warn!(
                guild_id,
                inquiry_id,
                thread_id,
                error = %err,
                "Failed to post Ask a Mod claim notice"
            );
        }
    }
}

pub struct DashboardReply {
    pub discord_message_id: u64,
    pub transcript: Option<ask_mod::AskModMessageRow>,
    pub replayed: bool,
}

/// Relay a staff reply written in the Staff Dashboard directly into the private Discord thread
/// and persist it in `ask_mod_messages`.
/// Serialized per `(guild_id, inquiry_id)`, verifies guild ownership and live active status, and
/// NEVER unlocks a closed/locked thread (`QA-16`).
#[allow(clippy::too_many_arguments)]
pub async fn post_dashboard_staff_reply(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    inquiry: &AskModThreadRow,
    staff_id: u64,
    staff_display_name: &str,
    content: &str,
    request_id: &str,
) -> Result<DashboardReply, AskModError> {
    let clean = content.trim();
    if clean.is_empty() || clean.chars().count() > ask_mod::REPLY_MAX_LEN {
        return Err(AskModError::Validation(format!(
            "Reply must be between 1 and {} characters.",
            ask_mod::REPLY_MAX_LEN
        )));
    }

    let lock = ask_mod_inquiry_lock_for(guild_id, inquiry.id);
    let _guard = lock.lock().await;

    // Re-read live DB status inside the per-inquiry lock so a concurrent close/resolve blocks the reply.
    let live = ask_mod::get_inquiry(&state.pool, guild_id, inquiry.id)
        .await?
        .ok_or_else(|| AskModError::NotFound("Ask a Mod inquiry not found.".to_string()))?;
    if live.author_id <= 0 || !ask_mod::is_active_status(&live.status) {
        return Err(AskModError::Conflict(
            "Reopen this inquiry before sending a new reply.".to_string(),
        ));
    }

    let tid_nz = from_db_id(live.thread_id)
        .ok_or_else(|| AskModError::Conflict("Invalid Discord thread ID.".to_string()))?;
    let cache = state.discord_handle().await.map(|h| h.cache);
    if !crate::bot::verify_channel_belongs_to_guild(http, cache.as_deref(), guild_id, tid_nz.get())
        .await
    {
        warn!(
            guild_id,
            inquiry_id = live.id,
            thread_id = tid_nz.get(),
            "Refusing to relay Ask a Mod dashboard reply to thread outside guild"
        );
        return Err(AskModError::Conflict(
            "The Discord thread for this inquiry does not belong to this server or is no longer available."
                .to_string(),
        ));
    }

    let build_payload = || {
        let card = vec![container(
            Color::from_rgb(99, 102, 241),
            vec![
                text(format!(
                    "-# 🛡️ **{}** *(Moderator reply)*",
                    truncate_chars(staff_display_name, 80)
                )),
                text(safe_v2_text(clean, 2_500)),
            ],
        )];
        v2_channel_message(card, CreateAllowedMentions::new())
    };

    // Never call `.locked(false)` here: send directly first, and ONLY transiently unarchive on
    // Discord `50083` (inactivity auto-archive) after re-verifying the inquiry is still active.
    let request = ask_mod::ReplyRequest::new(guild_id, live.id, staff_id, request_id)?;
    if let Some(mid) = request.claim(&state.pool).await? {
        let transcript = request.transcript(&state.pool, mid).await?;
        if transcript.as_ref().is_some_and(|row| row.content != clean) {
            return Err(AskModError::Conflict(
                "This reply was already posted. Check the thread before sending a different reply."
                    .into(),
            ));
        }
        return Ok(DashboardReply {
            discord_message_id: mid,
            transcript,
            replayed: true,
        });
    }
    let payload = || {
        build_payload()
            .nonce(serenity::Nonce::Number(request.nonce()))
            .enforce_nonce(true)
    };
    let channel = ChannelId::new(tid_nz.get()).widen();
    let result = match channel.send_message(http, payload()).await {
        Err(err) if is_thread_archived_error(&err) => {
            let still_active = ask_mod::get_inquiry(&state.pool, guild_id, live.id)
                .await?
                .is_some_and(|r| r.author_id > 0 && ask_mod::is_active_status(&r.status));
            if !still_active {
                request.finish(&state.pool, None).await?;
                return Err(AskModError::Conflict(
                    "Reopen this inquiry before sending a new reply.".to_string(),
                ));
            }
            let _ = EditThread::new()
                .archived(false)
                .execute(http, ThreadId::new(tid_nz.get()))
                .await;
            channel.send_message(http, payload()).await
        }
        other => other,
    };
    let sent = match result {
        Ok(sent) => sent,
        Err(err) => {
            warn!(inquiry_id = live.id, error = %err, "Ask a Mod Discord reply failed");
            if sla::delivery_definitely_rejected(&err) {
                request.finish(&state.pool, None).await?;
                return Err(AskModError::Conflict(
                    "Discord rejected the reply. Check the thread and bot permissions.".into(),
                ));
            }
            return Err(AskModError::Conflict(
                "Delivery is unconfirmed. Check the private Discord thread before trying again."
                    .into(),
            ));
        }
    };

    let message_id = sent.id.get();
    if let Err(err) = request.finish(&state.pool, Some(message_id)).await {
        // The committed claim still blocks retries even if its receipt write failed.
        warn!(inquiry_id = live.id, message_id, error = %err, "Could not save Ask a Mod Discord receipt");
    }

    let saved = ask_mod::record_message(
        &state.pool,
        &NewAskModMessage {
            inquiry_id: live.id,
            guild_id,
            discord_message_id: Some(sent.id.get()),
            author_id: staff_id,
            author_name: staff_display_name,
            is_staff: true,
            via_dashboard: true,
            content: clean,
            attachments: vec![],
        },
    )
    .await;
    let transcript = match saved {
        Ok(Some(row)) => Some(row),
        // A previous DB commit may have succeeded despite a failed acknowledgement.
        Ok(None) => request
            .transcript(&state.pool, message_id)
            .await
            .unwrap_or_default(),
        Err(err) => {
            warn!(inquiry_id = live.id, message_id, error = %err, "Discord reply posted but transcript write failed");
            None
        }
    };
    Ok(DashboardReply {
        discord_message_id: message_id,
        transcript,
        replayed: false,
    })
}

/// Apply close/resolve state to Discord: update cards, post wrap-up notice, lock & archive thread,
/// and optionally send a polite best-effort DM to the member.
pub async fn apply_close_to_discord(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    inquiry: &AskModThreadRow,
    actor_label: &str,
) {
    let lock = ask_mod_inquiry_lock_for(guild_id, inquiry.id);
    let _guard = lock.lock().await;

    // Re-check live DB status so a stale close never re-locks a subsequently reopened thread.
    let live = match ask_mod::get_inquiry(&state.pool, guild_id, inquiry.id).await {
        Ok(Some(row)) if row.author_id > 0 => row,
        _ => return,
    };
    if ask_mod::is_active_status(&live.status) {
        return;
    }

    let Some(tid_nz) = from_db_id(live.thread_id) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, tid_nz.get()).await {
        warn!(
            guild_id,
            inquiry_id = live.id,
            thread_id = tid_nz.get(),
            "Refusing to close Ask a Mod thread outside guild"
        );
        return;
    }
    let tid = ThreadId::new(tid_nz.get());

    // Unarchive briefly so we can post the closing notice and edit the starter card cleanly.
    let _ = EditThread::new().archived(false).execute(http, tid).await;

    sync_inquiry_cards_locked(http, cache, state, guild_id, &live).await;

    let label = ask_mod::status_label(&live.status);
    let summary_part = live
        .close_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n**Summary:**\n> {}", s.replace('\n', "\n> ")))
        .unwrap_or_default();
    let notice = vec![container(
        cards::status_color(&live.status),
        vec![text(safe_v2_text(
            &format!(
                "{} This Ask a Mod thread was marked **{label}** by **{actor_label}** and is now archived.{summary_part}\n\n\
                 -# Need help with something else? You can always open a new thread with `/ask-a-mod open`.",
                cards::status_emoji(&live.status)
            ),
            2_500,
        ))],
    )];
    let _ = ChannelId::new(tid_nz.get())
        .widen()
        .send_message(
            http,
            v2_channel_message(notice, CreateAllowedMentions::new()),
        )
        .await;

    if let Err(err) = EditThread::new()
        .locked(true)
        .archived(true)
        .execute(http, tid)
        .await
    {
        warn!(
            inquiry_id = live.id,
            thread_id = tid_nz.get(),
            error = %err,
            "Failed to lock and archive closed Ask a Mod thread"
        );
    }

    let cfg = ask_mod::get_settings(&state.pool, guild_id)
        .await
        .unwrap_or_else(|_| AskModSettingsRow::defaults_for(guild_id));
    let closed_by_self = live.closed_by == Some(live.author_id);
    if cfg.dm_on_close
        && !closed_by_self
        && let Some(uid_nz) = from_db_id(live.author_id)
        && let Ok(dm) = UserId::new(uid_nz.get()).create_dm_channel(http).await
    {
        let url = thread_url(guild_id, tid_nz.get());
        let dm_card = vec![container(
            cards::status_color(&live.status),
            vec![
                text(format!(
                    "### {} Your Ask a Mod Thread Was {label}",
                    cards::status_emoji(&live.status)
                )),
                divider(),
                text(safe_v2_text(
                    &format!(
                        "Your question **{}** (`#{}`) has been marked **{label}**.{summary_part}\n\n\
                         📌 **Thread archive:** {url}\n\
                         -# If you have another question anytime, just use `/ask-a-mod open`.",
                        truncate_chars(&live.subject, 100),
                        live.id
                    ),
                    3_000,
                )),
            ],
        )];
        let _ = dm
            .id
            .widen()
            .send_message(
                http,
                v2_channel_message(dm_card, CreateAllowedMentions::new()),
            )
            .await;
    }
}

/// Apply reopen state to Discord: unlock & unarchive thread, update cards, and post notice.
pub async fn apply_reopen_to_discord(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: u64,
    inquiry: &AskModThreadRow,
    actor_label: &str,
) {
    let lock = ask_mod_inquiry_lock_for(guild_id, inquiry.id);
    let _guard = lock.lock().await;

    // Re-check live DB status so a stale reopen never unlocks a subsequently closed thread.
    let live = match ask_mod::get_inquiry(&state.pool, guild_id, inquiry.id).await {
        Ok(Some(row)) if row.author_id > 0 => row,
        _ => return,
    };
    if !ask_mod::is_active_status(&live.status) {
        return;
    }

    let Some(tid_nz) = from_db_id(live.thread_id) else {
        return;
    };
    if !crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, tid_nz.get()).await {
        warn!(
            guild_id,
            inquiry_id = live.id,
            thread_id = tid_nz.get(),
            "Refusing to reopen Ask a Mod thread outside guild"
        );
        return;
    }
    let tid = ThreadId::new(tid_nz.get());
    let _ = EditThread::new()
        .archived(false)
        .locked(false)
        .execute(http, tid)
        .await;

    sync_inquiry_cards_locked(http, cache, state, guild_id, &live).await;

    let notice = vec![container(
        Color::from_rgb(59, 130, 246),
        vec![text(format!(
            "🔓 This Ask a Mod thread was reopened by **{actor_label}**."
        ))],
    )];
    let _ = ChannelId::new(tid_nz.get())
        .widen()
        .send_message(
            http,
            v2_channel_message(notice, CreateAllowedMentions::new()),
        )
        .await;
}

fn resolve_cached_thread_guild_id(
    cache: &serenity::Cache,
    channel_id: u64,
    state: &AppState,
) -> Option<u64> {
    cache.guilds().into_iter().find_map(|gid| {
        let raw = gid.get();
        if !state.is_guild_allowed(raw) {
            return None;
        }
        cache
            .guild(gid)
            .is_some_and(|g| g.threads.iter().any(|t| t.id.get() == channel_id))
            .then_some(raw)
    })
}

/// Live message sync: record human messages posted directly inside any tracked Ask a Mod thread.
pub async fn on_thread_message(ctx: &serenity::Context, msg: &Message, state: &AppState) {
    if msg.author.bot() {
        return;
    }
    if !matches!(msg.kind, MessageType::Regular | MessageType::InlineReply) {
        return;
    }
    let Some(guild_id) = msg.guild_id.map(|g| g.get()) else {
        return;
    };
    if !state.is_guild_allowed(guild_id) {
        return;
    }

    let tid = msg.channel_id.get();
    let gid = GuildId::new(guild_id);
    if is_known_non_thread_channel(&ctx.cache, gid, tid) {
        return;
    }

    let Ok(Some(inquiry)) = ask_mod::get_inquiry_by_thread(&state.pool, guild_id, tid).await else {
        return;
    };
    // Never ingest new messages into closed or GDPR-erased (`author_id == 0`) Ask-a-Mod threads (`CHAOS-06`).
    if inquiry.author_id <= 0 || inquiry.status == "closed" {
        return;
    }

    let uid = msg.author.id;
    let gcfg = state.guild_config(guild_id).await;
    let cached_member = ctx
        .cache
        .guild(gid)
        .and_then(|guild| guild.members.get(&uid).cloned());
    let resolved_member = match cached_member {
        Some(m) => Some(m),
        None => gid.member(&ctx.http, uid).await.ok(),
    };

    let (author_name, is_staff) = if let Some(member) = resolved_member {
        let staff = state.config.bot_owner_ids.contains(&uid.get())
            || member_is_staff_moderator(&ctx.cache, gid, &member, state, &gcfg);
        (member.display_name().to_string(), staff)
    } else {
        let partial_has_mod_role = msg.member.as_deref().is_some_and(|pm| {
            pm.roles
                .iter()
                .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
        });
        let staff = state.config.bot_owner_ids.contains(&uid.get()) || partial_has_mod_role;
        let name = msg
            .member
            .as_deref()
            .and_then(|pm| pm.nick.as_deref())
            .or(msg.author.global_name.as_deref())
            .map(str::to_string)
            .unwrap_or_else(|| msg.author.name.to_string());
        (name, staff)
    };

    let attachments: Vec<AskModAttachment> = msg
        .attachments
        .iter()
        .take(10)
        .map(|a| AskModAttachment {
            filename: truncate_chars(&a.filename, 120),
            url: a.url.to_string(),
        })
        .collect();

    if let Err(err) = ask_mod::record_message(
        &state.pool,
        &NewAskModMessage {
            inquiry_id: inquiry.id,
            guild_id,
            discord_message_id: Some(msg.id.get()),
            author_id: uid.get(),
            author_name: &author_name,
            is_staff,
            via_dashboard: false,
            content: &msg.content,
            attachments,
        },
    )
    .await
    {
        warn!(
            inquiry_id = inquiry.id,
            message_id = msg.id.get(),
            error = %err,
            "Failed to record Ask a Mod thread message"
        );
    }
}

/// Live message edit sync for tracked Ask a Mod thread messages.
pub async fn on_thread_message_update(ctx: &serenity::Context, msg: &Message, state: &AppState) {
    if msg.author.bot() {
        return;
    }
    let Some(guild_id) = msg
        .guild_id
        .map(|g| g.get())
        .or_else(|| resolve_cached_thread_guild_id(&ctx.cache, msg.channel_id.get(), state))
    else {
        return;
    };
    if !state.is_guild_allowed(guild_id) {
        return;
    }
    if is_known_non_thread_channel(&ctx.cache, GuildId::new(guild_id), msg.channel_id.get()) {
        return;
    }
    if let Ok(Some(inquiry)) =
        ask_mod::get_inquiry_by_thread(&state.pool, guild_id, msg.channel_id.get()).await
        && (inquiry.author_id <= 0 || inquiry.status == "closed")
    {
        return;
    }
    let _ =
        ask_mod::update_recorded_message(&state.pool, guild_id, msg.id.get(), &msg.content).await;
}

/// On Discord deletion retain only a marker in the staff transcript.
pub async fn on_thread_messages_deleted(
    ctx: &serenity::Context,
    guild_id: Option<GuildId>,
    channel_id: GenericChannelId,
    deleted_ids: &[MessageId],
    state: &AppState,
) {
    if deleted_ids.is_empty() {
        return;
    }
    let Some(gid) = guild_id
        .map(|g| g.get())
        .or_else(|| resolve_cached_thread_guild_id(&ctx.cache, channel_id.get(), state))
    else {
        return;
    };
    if !state.is_guild_allowed(gid) {
        return;
    }
    if is_known_non_thread_channel(&ctx.cache, GuildId::new(gid), channel_id.get()) {
        return;
    }
    let raw_ids: Vec<u64> = deleted_ids.iter().map(|id| id.get()).collect();
    // A failed deletion is a privacy issue. Retry the idempotent update, and
    // surface exhausted retries without including message bodies or identifiers.
    for delay in [Some(100), Some(500), None] {
        match ask_mod::mark_recorded_messages_deleted(&state.pool, gid, &raw_ids).await {
            Ok(_) => return,
            Err(err) => match delay {
                Some(ms) => tokio::time::sleep(std::time::Duration::from_millis(ms)).await,
                None => warn!(guild_id = gid, count = raw_ids.len(), error = %err,
                    "Unable to redact deleted Ask a Mod messages after retries"),
            },
        }
    }
}
