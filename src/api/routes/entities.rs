use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serenity::model::id::{ChannelId, GuildId, UserId};

use crate::db::moderation::ModerationLogRow;
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

#[derive(Default)]
pub(super) struct ResolvedEntities {
    pub(super) users: HashMap<u64, (String, Option<String>)>,
    pub(super) channels: HashMap<u64, String>,
}

impl ResolvedEntities {
    pub(super) fn user_name(&self, raw_id: i64) -> String {
        if raw_id == 0 {
            return "System / Local Dev".to_string();
        }
        let Some(uid) = from_db_id(raw_id) else {
            return format!("User {raw_id}");
        };
        self.users
            .get(&uid.get())
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| format!("User {}", uid.get()))
    }

    pub(super) fn user_avatar(&self, raw_id: i64) -> Option<String> {
        let uid = from_db_id(raw_id)?;
        self.users.get(&uid.get()).and_then(|(_, av)| av.clone())
    }

    pub(super) fn channel_name(&self, raw_id: i64) -> String {
        let Some(cid) = from_db_id(raw_id) else {
            return format!("#{raw_id}");
        };
        self.channels
            .get(&cid.get())
            .map(|name| format!("#{name}"))
            .unwrap_or_else(|| format!("#{}", cid.get()))
    }
}

pub(super) async fn resolve_guild_entities(
    state: &AppState,
    guild_id: u64,
    user_ids: &HashSet<u64>,
    channel_ids: &HashSet<u64>,
) -> ResolvedEntities {
    let Some(handle) = state.discord_handle().await else {
        return ResolvedEntities::default();
    };

    handle
        .cache
        .guild(GuildId::new(guild_id))
        .map(|g| {
            let mut users = HashMap::new();
            for &uid in user_ids {
                if let Some(nz) = std::num::NonZeroU64::new(uid)
                    && let Some(m) = g.members.get(&UserId::new(nz.get()))
                {
                    users.insert(uid, (m.display_name().to_string(), Some(m.face())));
                }
            }
            let mut channels = HashMap::new();
            for &cid in channel_ids {
                if let Some(nz) = std::num::NonZeroU64::new(cid) {
                    let ch_id = ChannelId::new(nz.get());
                    if let Some(c) = g.viewable_channels.get(&ch_id) {
                        channels.insert(cid, c.base.name.to_string());
                    } else if let Some(t) = g.threads.iter().find(|t| t.id.get() == cid) {
                        channels.insert(cid, t.base.name.to_string());
                    }
                }
            }
            ResolvedEntities { users, channels }
        })
        .unwrap_or_default()
}

#[derive(Debug, Serialize)]
pub struct WarningDto {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub user_avatar_url: Option<String>,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub warning_type: String,
    pub is_active: bool,
    pub created_at: String,
    pub resolved_by: Option<String>,
    pub resolved_by_name: Option<String>,
    pub resolved_at: Option<String>,
    pub resolution_note: Option<String>,
    pub resolution_outcome: Option<String>,
}

fn enrich_warnings(rows: Vec<WarningRow>, entities: &ResolvedEntities) -> Vec<WarningDto> {
    rows.into_iter()
        .map(|w| WarningDto {
            id: w.id,
            guild_id: w.guild_id.to_string(),
            channel_name: w.channel_id.map(|cid| entities.channel_name(cid)),
            channel_id: w.channel_id.map(|cid| cid.to_string()),
            user_name: w.user_id.map(|uid| entities.user_name(uid)),
            user_avatar_url: w.user_id.and_then(|uid| entities.user_avatar(uid)),
            user_id: w.user_id.map(|uid| uid.to_string()),
            moderator_name: entities.user_name(w.moderator_id),
            moderator_id: w.moderator_id.to_string(),
            reason: w.reason,
            warning_type: w.warning_type,
            is_active: w.is_active,
            created_at: w.created_at,
            resolved_by_name: w.resolved_by.map(|rid| entities.user_name(rid)),
            resolved_by: w.resolved_by.map(|rid| rid.to_string()),
            resolved_at: w.resolved_at,
            resolution_note: w.resolution_note,
            resolution_outcome: w.resolution_outcome,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct ModerationLogDto {
    pub id: i64,
    pub guild_id: String,
    pub action: String,
    pub target_user_id: Option<String>,
    pub target_user_name: Option<String>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub voided_at: Option<String>,
    pub voided_by: Option<String>,
    pub voided_by_name: Option<String>,
    pub void_reason: Option<String>,
    pub track: String,
    pub severity_weight: i64,
    pub duration_minutes: Option<i64>,
    pub created_at: String,
}

fn enrich_mod_logs(
    rows: Vec<ModerationLogRow>,
    entities: &ResolvedEntities,
) -> Vec<ModerationLogDto> {
    rows.into_iter()
        .map(|r| ModerationLogDto {
            id: r.id,
            guild_id: r.guild_id.to_string(),
            action: r.action,
            target_user_name: r.target_user_id.map(|uid| entities.user_name(uid)),
            target_user_id: r.target_user_id.map(|uid| uid.to_string()),
            channel_name: r.channel_id.map(|cid| entities.channel_name(cid)),
            channel_id: r.channel_id.map(|cid| cid.to_string()),
            moderator_name: entities.user_name(r.moderator_id),
            moderator_id: r.moderator_id.to_string(),
            reason: r.reason,
            voided_at: r.voided_at,
            voided_by_name: r.voided_by.map(|uid| entities.user_name(uid)),
            voided_by: r.voided_by.map(|uid| uid.to_string()),
            void_reason: r.void_reason,
            track: r.track,
            severity_weight: r.severity_weight,
            duration_minutes: r.duration_minutes,
            created_at: r.created_at,
        })
        .collect()
}

pub(super) async fn enrich_warning_rows(
    state: &AppState,
    guild_id: u64,
    rows: Vec<WarningRow>,
) -> Vec<WarningDto> {
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for w in &rows {
        if let Some(uid) = w.user_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if let Some(mid) = from_db_id(w.moderator_id) {
            user_ids.insert(mid.get());
        }
        if let Some(rid) = w.resolved_by.and_then(from_db_id) {
            user_ids.insert(rid.get());
        }
        if let Some(cid) = w.channel_id.and_then(from_db_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &channel_ids).await;
    enrich_warnings(rows, &entities)
}

pub(super) async fn enrich_mod_log_rows(
    state: &AppState,
    guild_id: u64,
    rows: Vec<ModerationLogRow>,
) -> Vec<ModerationLogDto> {
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for r in &rows {
        if let Some(uid) = r.target_user_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if let Some(mid) = from_db_id(r.moderator_id) {
            user_ids.insert(mid.get());
        }
        if let Some(vid) = r.voided_by.and_then(from_db_id) {
            user_ids.insert(vid.get());
        }
        if let Some(cid) = r.channel_id.and_then(from_db_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &channel_ids).await;
    enrich_mod_logs(rows, &entities)
}
