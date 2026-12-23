use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, Utc};
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{GuildId, OnlineStatus, Permissions};

use super::{internal_db_error, resolve_graduation_threshold};
use crate::api::auth::{ApiError, StaffAuth, StaffCapabilities, StaffSession};
use crate::bot::approval::{WaitingRule, matches_pronoun_policy, resolve_pronoun_config};
use crate::bot::moderation::role_guard::is_privileged_or_staff_role;
use crate::db;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::{AppState, DiscordHandle};

const MAX_DIRECTORY_LIMIT: usize = 100;
const MAX_CSV_EXPORT_ROWS: usize = 10_000;
const DIRECTORY_SNAPSHOT_CACHE_TTL: StdDuration = StdDuration::from_secs(10);
const DIRECTORY_SNAPSHOT_CACHE_MAX_ENTRIES: usize = 32;
const DIRECTORY_SNAPSHOT_PRUNE_INTERVAL: StdDuration = StdDuration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DirectorySnapshotCacheKey {
    state_scope: u64,
    guild_id: u64,
    include_moderation_counts: bool,
}

struct CachedDirectorySnapshot {
    inserted_at: Instant,
    bundle: Arc<GuildSnapshotBundle>,
}

struct DirectorySnapshotCacheStore {
    entries: DashMap<DirectorySnapshotCacheKey, CachedDirectorySnapshot>,
    last_prune: Mutex<Option<Instant>>,
}

fn directory_snapshot_cache() -> &'static DirectorySnapshotCacheStore {
    static CACHE: OnceLock<DirectorySnapshotCacheStore> = OnceLock::new();
    CACHE.get_or_init(|| DirectorySnapshotCacheStore {
        entries: DashMap::new(),
        last_prune: Mutex::new(None),
    })
}

fn state_cache_scope(state: &AppState) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (Arc::as_ptr(&state.runtime) as usize).hash(&mut hasher);
    if let Some(db_name) = state.pool.connect_options().get_database() {
        db_name.hash(&mut hasher);
    }
    hasher.finish()
}

fn should_prune_directory_cache(
    last_prune: &Mutex<Option<Instant>>,
    now: Instant,
    min_interval: StdDuration,
) -> bool {
    let Ok(mut guard) = last_prune.try_lock() else {
        return false;
    };
    if guard.is_none_or(|prev| now.saturating_duration_since(prev) >= min_interval) {
        *guard = Some(now);
        true
    } else {
        false
    }
}

fn get_cached_directory_snapshot(
    key: &DirectorySnapshotCacheKey,
) -> Option<Arc<GuildSnapshotBundle>> {
    let store = directory_snapshot_cache();
    let now = Instant::now();
    if let Some(entry) = store.entries.get(key) {
        if now.saturating_duration_since(entry.inserted_at) < DIRECTORY_SNAPSHOT_CACHE_TTL {
            return Some(Arc::clone(&entry.bundle));
        }
        drop(entry);
        store.entries.remove(key);
    }
    None
}

fn insert_cached_directory_snapshot(
    key: DirectorySnapshotCacheKey,
    bundle: Arc<GuildSnapshotBundle>,
) {
    let store = directory_snapshot_cache();
    let now = Instant::now();

    if !store.entries.contains_key(&key)
        && store.entries.len() >= DIRECTORY_SNAPSHOT_CACHE_MAX_ENTRIES
    {
        if should_prune_directory_cache(&store.last_prune, now, DIRECTORY_SNAPSHOT_PRUNE_INTERVAL) {
            store.entries.retain(|_, v| {
                now.saturating_duration_since(v.inserted_at) < DIRECTORY_SNAPSHOT_CACHE_TTL
            });
        }
        if store.entries.len() >= DIRECTORY_SNAPSHOT_CACHE_MAX_ENTRIES {
            let target_len = (DIRECTORY_SNAPSHOT_CACHE_MAX_ENTRIES * 3) / 4;
            let to_evict = store.entries.len().saturating_sub(target_len).max(1);
            let mut oldest: Vec<(Instant, DirectorySnapshotCacheKey)> = store
                .entries
                .iter()
                .map(|e| (e.value().inserted_at, *e.key()))
                .collect();
            oldest.sort_by_key(|(ts, _)| *ts);
            for (_, evict_key) in oldest.into_iter().take(to_evict) {
                store.entries.remove(&evict_key);
            }
        }
    }

    store.entries.insert(
        key,
        CachedDirectorySnapshot {
            inserted_at: now,
            bundle,
        },
    );
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct MemberDirectoryQuery {
    pub q: Option<String>,
    /// Role snowflake ID, or `"none"` to match members with no assigned roles (`@everyone` only).
    pub role_id: Option<String>,
    /// Smart status filter (`all`, `online`, `staff`, `waiting_room`, `new_in_town`,
    /// `ready_to_graduate`, `approved`, `boosters`, `timed_out`, `warned`, `noted`,
    /// `pronoun_missing`, `inactive_30d`, `activity_unknown`, `silent`, `new_joins_7d`, `new_accounts_14d`,
    /// `splatted`, `bots`).
    pub status: Option<String>,
    /// Live presence filter (`all`, `online`, `idle`, `dnd`, `offline`).
    pub presence: Option<String>,
    /// Whether to include bot accounts in the directory (default `false`; auto-enabled when `status=bots`).
    #[serde(default)]
    pub include_bots: bool,
    /// Optional minimum XP level filter.
    pub min_level: Option<i64>,
    /// Optional filter for members who joined within the last N days.
    pub joined_within_days: Option<i64>,
    /// Sort column (`display_name`, `joined_at`, `account_created_at`, `xp`, `messages`,
    /// `last_active`, `warnings`, `roles_count`, `coins`).
    pub sort: Option<String>,
    /// Sort direction (`asc` or `desc`).
    pub dir: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberDirectoryEntryDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub nick: Option<String>,
    pub avatar_url: String,
    pub is_bot: bool,
    pub is_owner: bool,
    pub presence: String,
    pub joined_at: Option<String>,
    pub account_created_at: String,
    pub account_age_days: i64,
    pub premium_since: Option<String>,
    pub communication_disabled_until: Option<String>,
    pub role_ids: Vec<String>,
    pub highest_role_color: u32,
    pub staff_tier: Option<String>,
    pub onboarding_status: String,
    pub ready_for_graduation: bool,
    pub graduation_queued: bool,
    pub pronoun_compliant: Option<bool>,
    pub xp: i64,
    pub level: i64,
    pub message_count: i64,
    pub last_active_at: Option<String>,
    pub tomato_coins: i64,
    pub tomato_play_mode: String,
    pub is_splatted: bool,
    pub active_warnings: Option<i64>,
    pub total_warnings: Option<i64>,
    pub active_red_warnings: Option<i64>,
    pub note_count: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct MemberDirectoryResponse {
    pub bot_connected: bool,
    pub guild_name: Option<String>,
    pub total_guild_members: u64,
    pub cached_members: usize,
    pub filtered_count: usize,
    pub csv_row_limit: usize,
    pub limit: usize,
    pub offset: usize,
    pub graduation_threshold: i64,
    pub can_moderate: bool,
    pub can_manage_welcome_wagon: bool,
    pub can_admin: bool,
    pub members: Vec<MemberDirectoryEntryDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PresenceBreakdownDto {
    pub online: usize,
    pub idle: usize,
    pub dnd: usize,
    pub offline: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StaffBreakdownDto {
    pub total: usize,
    pub admins: usize,
    pub moderators: usize,
    pub welcome_wagon: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnboardingBreakdownDto {
    pub approved: usize,
    pub waiting_room: usize,
    pub new_in_town: usize,
    pub ready_for_graduation: usize,
    pub boosters: usize,
    pub pronoun_compliant: usize,
    pub pronoun_missing: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngagementBreakdownDto {
    pub active_7d: usize,
    pub active_30d: usize,
    pub inactive_30d: usize,
    pub activity_unknown: usize,
    pub silent_members: usize,
    pub joined_7d: usize,
    pub joined_30d: usize,
    pub new_accounts_14d: usize,
    pub total_messages: i64,
    pub total_xp: i64,
    pub avg_level: f64,
    pub median_level: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberModerationStatsDto {
    pub timed_out: usize,
    pub members_with_active_warnings: usize,
    pub total_active_warnings: i64,
    pub members_with_notes: usize,
    pub splatted: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatBucketDto {
    pub key: String,
    pub label: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopRoleStatDto {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub member_count: usize,
    pub percentage: f64,
    pub is_staff: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberStatsResponse {
    pub bot_connected: bool,
    pub guild_name: Option<String>,
    pub total_members: u64,
    pub cached_members: usize,
    pub human_members: usize,
    pub bot_count: usize,
    pub graduation_threshold: i64,
    pub presence: PresenceBreakdownDto,
    pub staff: StaffBreakdownDto,
    pub onboarding: OnboardingBreakdownDto,
    pub engagement: EngagementBreakdownDto,
    pub moderation: Option<MemberModerationStatsDto>,
    pub join_timeline: Vec<StatBucketDto>,
    pub tenure_buckets: Vec<StatBucketDto>,
    pub level_buckets: Vec<StatBucketDto>,
    pub top_roles: Vec<TopRoleStatDto>,
}

/// Internal snapshot of a guild role used for search matching, sorting, and top-role stats.
#[derive(Debug, Clone)]
pub(crate) struct RoleSnapshot {
    pub id: u64,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub is_staff: bool,
}

/// Internal unified member record combining live Discord state with bulk-loaded DB state.
#[derive(Debug, Clone)]
pub(crate) struct MemberSnapshot {
    pub user_id: u64,
    pub username: String,
    pub display_name: String,
    pub nick: Option<String>,
    pub avatar_url: String,
    pub is_bot: bool,
    pub is_owner: bool,
    pub presence: String,
    pub joined_at: Option<DateTime<Utc>>,
    pub account_created_at: DateTime<Utc>,
    pub premium_since: Option<DateTime<Utc>>,
    pub communication_disabled_until: Option<DateTime<Utc>>,
    /// Assigned role IDs sorted by role position descending.
    pub role_ids: Vec<u64>,
    pub highest_role_color: u32,
    pub is_admin_member: bool,
    pub is_moderator_member: bool,
    pub is_welcome_wagon_member: bool,
    pub staff_tier: Option<String>,
    pub onboarding_status: String,
    pub is_approved: bool,
    pub is_waiting_room: bool,
    pub is_new_in_town: bool,
    pub ready_for_graduation: bool,
    pub graduation_queued: bool,
    pub pronoun_compliant: Option<bool>,
    pub xp: i64,
    pub level: i64,
    pub message_count: i64,
    pub last_active_at: Option<DateTime<Utc>>,
    pub tomato_coins: i64,
    pub tomato_play_mode: String,
    pub is_splatted: bool,
    pub active_warnings: i64,
    pub total_warnings: i64,
    pub active_red_warnings: i64,
    pub note_count: i64,
}

pub(crate) struct GuildSnapshotBundle {
    pub bot_connected: bool,
    pub guild_name: Option<String>,
    pub owner_id: Option<u64>,
    pub total_guild_members: u64,
    pub cached_members: usize,
    pub graduation_threshold: i64,
    pub roles: HashMap<u64, RoleSnapshot>,
    pub members: Vec<MemberSnapshot>,
}

/// Lightweight projection of a guild member extracted quickly while holding Serenity's
/// `cache.guild()` shard read guard, so sorting, regex checks, and DB joins run lock-free.
struct RawCachedMember {
    user_id: u64,
    username: String,
    display_name: String,
    nick: Option<String>,
    global_name: Option<String>,
    avatar_url: String,
    is_bot: bool,
    is_owner: bool,
    is_waiting_room: bool,
    perms: Permissions,
    role_ids: Vec<u64>,
    joined_at_unix: Option<i64>,
    account_created_unix: i64,
    premium_since_unix: Option<i64>,
    communication_disabled_until_unix: Option<i64>,
}

struct RawCachedGuild {
    guild_name: String,
    owner_id: u64,
    total_guild_members: u64,
    cached_members: usize,
    roles: HashMap<u64, RoleSnapshot>,
    presences: HashMap<u64, &'static str>,
    members: Vec<RawCachedMember>,
}

/// Minimal `users` projection for the Member Directory that intentionally omits legacy
/// `users.notes` free-text bodies.
#[derive(sqlx::FromRow)]
struct DirectoryUserProfileRow {
    user_id: i64,
    xp: i64,
    level: i64,
    is_approved: bool,
    last_xp_at: Option<String>,
}

fn capabilities_from_projection(
    uid: u64,
    is_owner: bool,
    perms: Permissions,
    role_ids: &[u64],
    config: &crate::config::AppConfig,
    gcfg: &db::guilds::ResolvedGuildConfig,
) -> StaffCapabilities {
    if config.bot_owner_ids.contains(&uid) {
        return StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        };
    }

    let is_admin = is_owner || perms.administrator() || perms.contains(Permissions::MANAGE_GUILD);
    let is_moderator = is_admin
        || perms.contains(Permissions::MODERATE_MEMBERS)
        || role_ids
            .iter()
            .any(|r| gcfg.flag_moderator_role_ids.contains(r));
    let is_welcome_wagon = is_admin
        || gcfg
            .welcome_wagon_role_id
            .is_some_and(|ww| role_ids.contains(&ww));
    StaffCapabilities {
        is_admin,
        is_moderator,
        is_welcome_wagon,
    }
}

/// Pure snapshot-based confidentiality check matching `super::members::should_hide_dossier_notes`:
/// non-admin moderators may not observe private staff note counts on themselves or equal/higher
/// ranked staff members (or the server owner).
pub(crate) fn should_hide_directory_note_count(
    roles: &HashMap<u64, RoleSnapshot>,
    members: &[MemberSnapshot],
    owner_id: Option<u64>,
    bot_owner_ids: &HashSet<u64>,
    staff: &StaffSession,
    staff_uid: u64,
    target: &MemberSnapshot,
) -> bool {
    if staff_uid == 0 || staff.capabilities.is_admin || bot_owner_ids.contains(&staff_uid) {
        return false;
    }
    if staff_uid == target.user_id {
        return true;
    }
    if owner_id == Some(staff_uid) {
        return false;
    }
    if target.is_owner || owner_id == Some(target.user_id) {
        return true;
    }
    if target.is_bot {
        return false;
    }

    let top_rank = |role_ids: &[u64]| -> (i16, std::cmp::Reverse<u64>) {
        role_ids
            .iter()
            .filter_map(|rid| {
                roles
                    .get(rid)
                    .map(|r| (r.position, std::cmp::Reverse(r.id)))
            })
            .max()
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
    };

    let Some(actor_member) = members.iter().find(|m| m.user_id == staff_uid) else {
        return true;
    };
    top_rank(&actor_member.role_ids) <= top_rank(&target.role_ids)
}

/// Apply per-viewer `[COMM-05]` private staff note count redaction (setting `note_count = 0`)
/// against an immutable cached `GuildSnapshotBundle` BEFORE `status=noted` filtering,
/// `members_with_notes` stats, pagination, and CSV export.
///
/// Admins and Bot Owners receive a zero-copy borrowed slice. Non-admin moderators receive a
/// viewer-redacted copy cross-checked with `super::members::should_hide_dossier_notes(...)` so
/// cached snapshots never leak private note presence across viewers.
fn redact_members_for_viewer<'a>(
    bundle: &'a GuildSnapshotBundle,
    state: &AppState,
    handle: Option<&DiscordHandle>,
    gid: Option<u64>,
    staff: &StaffSession,
    can_moderate: bool,
) -> Cow<'a, [MemberSnapshot]> {
    if !can_moderate {
        return Cow::Borrowed(&bundle.members);
    }
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    if staff_uid == 0
        || staff.capabilities.is_admin
        || state.config.bot_owner_ids.contains(&staff_uid)
    {
        return Cow::Borrowed(&bundle.members);
    }

    let mut redacted = bundle.members.clone();
    for m in &mut redacted {
        if m.note_count <= 0 {
            continue;
        }
        let hide_from_snapshot = should_hide_directory_note_count(
            &bundle.roles,
            &bundle.members,
            bundle.owner_id,
            &state.config.bot_owner_ids,
            staff,
            staff_uid,
            m,
        );
        let hide_from_live = gid.is_some_and(|g| {
            super::members::should_hide_dossier_notes(state, handle, g, staff, staff_uid, m.user_id)
        });
        if hide_from_snapshot || hide_from_live {
            m.note_count = 0;
        }
    }
    Cow::Owned(redacted)
}

fn parse_rfc3339_utc(raw: Option<&str>) -> Option<DateTime<Utc>> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    // Fallback for SQLite-migrated "YYYY-MM-DD HH:MM:SS" UTC strings
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(naive.and_utc());
    }
    None
}

/// Align Member Directory staff classification and badges with Dashboard RBAC (`src/api/auth/discord.rs`):
/// - Admins include Server Owner, Bot Owners, `ADMINISTRATOR`, and `MANAGE_GUILD` (`caps.is_admin`).
/// - Moderators include `MODERATE_MEMBERS` and configured `flag_moderator_role_ids`.
/// - Welcome Wagon includes the configured `welcome_wagon_role_id`.
/// - Bots are never classified as staff.
pub fn classify_directory_staff_membership(
    is_bot: bool,
    is_owner: bool,
    caps: crate::api::auth::StaffCapabilities,
    perms: Permissions,
    has_flag_moderator_role: bool,
    has_welcome_wagon_role: bool,
) -> (bool, bool, bool, Option<String>) {
    if is_bot {
        return (false, false, false, None);
    }
    let is_admin_member = caps.is_admin;
    let is_moderator_member =
        perms.contains(Permissions::MODERATE_MEMBERS) || has_flag_moderator_role;
    let is_welcome_wagon_member = has_welcome_wagon_role;
    let staff_tier = if is_owner {
        Some("owner".to_string())
    } else if is_admin_member {
        Some("admin".to_string())
    } else if is_moderator_member {
        Some("moderator".to_string())
    } else if is_welcome_wagon_member {
        Some("welcome_wagon".to_string())
    } else {
        None
    };
    (
        is_admin_member,
        is_moderator_member,
        is_welcome_wagon_member,
        staff_tier,
    )
}

async fn load_guild_snapshot(
    state: &AppState,
    guild_id_opt: Option<u64>,
    include_moderation_counts: bool,
    now: DateTime<Utc>,
) -> Result<(Arc<GuildSnapshotBundle>, Option<DiscordHandle>), ApiError> {
    let Some(gid) = guild_id_opt else {
        return Ok((
            Arc::new(GuildSnapshotBundle {
                bot_connected: false,
                guild_name: None,
                owner_id: None,
                total_guild_members: 0,
                cached_members: 0,
                graduation_threshold: state.config.welcome_graduation_threshold,
                roles: HashMap::new(),
                members: vec![],
            }),
            None,
        ));
    };

    let handle = state.discord_handle().await;
    let cache_key = DirectorySnapshotCacheKey {
        state_scope: state_cache_scope(state),
        guild_id: gid,
        include_moderation_counts,
    };
    if let Some(cached) = get_cached_directory_snapshot(&cache_key) {
        return Ok((cached, handle));
    }

    let gcfg = state.guild_config(gid).await;
    let threshold = resolve_graduation_threshold(state, gid).await;
    let Some(ref discord_handle) = handle else {
        return Ok((
            Arc::new(GuildSnapshotBundle {
                bot_connected: false,
                guild_name: gcfg.guild_name.clone(),
                owner_id: None,
                total_guild_members: 0,
                cached_members: 0,
                graduation_threshold: threshold,
                roles: HashMap::new(),
                members: vec![],
            }),
            None,
        ));
    };

    let guild_id = GuildId::new(gid);
    let waiting_rule = WaitingRule::load(state, guild_id).await;

    // Phase 1: Acquire Serenity's `cache.guild()` shard read guard ONLY long enough to extract
    // minimal lightweight projections (calling `member_permissions(m)` strictly once per member),
    // then drop the guard BEFORE running DB queries, role sorting, regex checks, or timestamp parsing.
    let raw_guild = discord_handle.cache.guild(guild_id).map(|g| {
        let mut roles_map: HashMap<u64, RoleSnapshot> = HashMap::with_capacity(g.roles.len());
        for r in g.roles.iter() {
            if r.id.get() == gid {
                continue;
            }
            roles_map.insert(
                r.id.get(),
                RoleSnapshot {
                    id: r.id.get(),
                    name: r.name.to_string(),
                    color: r.colour.0,
                    position: r.position,
                    is_staff: is_privileged_or_staff_role(r.id.get(), r.permissions, &gcfg),
                },
            );
        }

        let mut presence_map: HashMap<u64, &'static str> =
            HashMap::with_capacity(g.presences.len());
        for p in g.presences.iter() {
            let status_str = match p.status {
                OnlineStatus::Online => "online",
                OnlineStatus::Idle => "idle",
                OnlineStatus::DoNotDisturb => "dnd",
                _ => "offline",
            };
            presence_map.insert(p.user.id.get(), status_str);
        }

        let owner_id = g.owner_id.get();
        let mut raw_members = Vec::with_capacity(g.members.len());
        for m in g.members.iter() {
            let uid = m.user.id.get();
            raw_members.push(RawCachedMember {
                user_id: uid,
                username: m.user.name.to_string(),
                display_name: m.display_name().to_string(),
                nick: m.nick.as_ref().map(|n| n.to_string()),
                global_name: m.user.global_name.as_ref().map(|gn| gn.to_string()),
                avatar_url: m.face(),
                is_bot: m.user.bot(),
                is_owner: uid == owner_id,
                is_waiting_room: waiting_rule.check(&g, m).is_ok(),
                perms: g.member_permissions(m),
                role_ids: m.roles.iter().map(|r| r.get()).collect(),
                joined_at_unix: m.joined_at.map(|ts| ts.unix_timestamp()),
                account_created_unix: m.user.id.created_at().unix_timestamp(),
                premium_since_unix: m.premium_since.map(|ts| ts.unix_timestamp()),
                communication_disabled_until_unix: m
                    .communication_disabled_until
                    .map(|ts| ts.unix_timestamp()),
            });
        }

        RawCachedGuild {
            guild_name: g.name.to_string(),
            owner_id,
            total_guild_members: u64::from(g.member_count.get()),
            cached_members: g.members.len(),
            roles: roles_map,
            presences: presence_map,
            members: raw_members,
        }
    });

    let Some(raw) = raw_guild else {
        return Ok((
            Arc::new(GuildSnapshotBundle {
                bot_connected: false,
                guild_name: None,
                owner_id: None,
                total_guild_members: 0,
                cached_members: 0,
                graduation_threshold: threshold,
                roles: HashMap::new(),
                members: vec![],
            }),
            handle,
        ));
    };

    // Phase 2: All DB enrichments, role sorting, regex checks, and DTO joins run completely
    // outside Serenity's guild cache lock.
    let (pronoun_re, _) = resolve_pronoun_config(state, guild_id).await;

    // Fetch minimal `users` columns (intentionally excluding legacy `users.notes` text bodies).
    let profile_rows: Vec<DirectoryUserProfileRow> = sqlx::query_as(
        "SELECT user_id, xp, level, is_approved, last_xp_at FROM users WHERE guild_id = $1",
    )
    .bind(gid as i64)
    .fetch_all(&state.pool)
    .await
    .map_err(|err| internal_db_error("directory_user_profiles", err))?;
    let profiles: HashMap<u64, DirectoryUserProfileRow> = profile_rows
        .into_iter()
        .filter_map(|r| Some((from_db_id(r.user_id)?.get(), r)))
        .collect();

    // Missing XP observations are not evidence of inactivity. Do not disclose why
    // the timestamp is unavailable, including when a pause was lifted recently.
    let privacy_scope = db::networks::resolve_privacy_scope_key(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("directory_privacy_scope", err))?;
    let gaps: HashSet<i64> = sqlx::query_scalar(
        "SELECT DISTINCT user_id FROM processing_restrictions
         WHERE scope_key = $1 AND restriction_type = 'xp_tracking'
           AND (lifted_at IS NULL OR lifted_at >= $2)",
    )
    .bind(privacy_scope)
    .bind(
        (now - Duration::days(30))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
    )
    .fetch_all(&state.pool)
    .await
    .map_err(|err| internal_db_error("directory_activity_coverage", err))?
    .into_iter()
    .collect();
    let activity = db::activity::get_all_activity_snapshots(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_all_activity_snapshots", err))?;
    let tomato = db::tomato::get_all_member_tomato_briefs(&state.pool, &gcfg.tomato_scope_key, gid)
        .await
        .map_err(|err| internal_db_error("get_all_member_tomato_briefs", err))?;
    let queued_set: HashSet<u64> = match db::graduations::list_pending_graduations(&state.pool, gid)
        .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|q| from_db_id(q.user_id).map(|nz| nz.get()))
            .collect(),
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "Failed to load pending graduations for member directory");
            HashSet::new()
        }
    };

    let (warning_counts, note_counts) = if include_moderation_counts {
        let warns = db::warnings::get_user_warning_counts(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("get_user_warning_counts", err))?;
        let notes = db::notes::get_user_note_counts(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("get_user_note_counts", err))?;
        (warns, notes)
    } else {
        (HashMap::new(), HashMap::new())
    };

    let now_unix = now.timestamp();
    let unapproved_role = gcfg.approval_unapproved_role_id;
    let member_role = gcfg.approval_member_role_id;
    let new_in_town_role = gcfg.welcome_new_in_town_role_id;
    let ww_role = gcfg.welcome_wagon_role_id;

    let mut snapshots = Vec::with_capacity(raw.members.len());
    for m in raw.members {
        let uid = m.user_id;
        let is_bot = m.is_bot;
        let is_owner = m.is_owner;

        // Sort member's role IDs by Discord role hierarchy (highest position first, lower ID tiebreak).
        let mut sorted_roles: Vec<(i16, u64, u32)> = m
            .role_ids
            .iter()
            .filter_map(|rid| {
                let role = raw.roles.get(rid)?;
                Some((role.position, role.id, role.color))
            })
            .collect();
        sorted_roles.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let highest_role_color = sorted_roles
            .iter()
            .find(|(_, _, color)| *color != 0)
            .map(|(_, _, color)| *color)
            .unwrap_or(0);
        let role_ids: Vec<u64> = sorted_roles.into_iter().map(|(_, id, _)| id).collect();

        let caps =
            capabilities_from_projection(uid, is_owner, m.perms, &m.role_ids, &state.config, &gcfg);
        let (is_admin_member, is_moderator_member, is_welcome_wagon_member, staff_tier) =
            classify_directory_staff_membership(
                is_bot,
                is_owner,
                caps,
                m.perms,
                m.role_ids
                    .iter()
                    .any(|r| gcfg.flag_moderator_role_ids.contains(r)),
                ww_role.is_some_and(|wr| m.role_ids.contains(&wr)),
            );

        let profile = profiles.get(&uid);
        let xp = profile.map(|p| p.xp).unwrap_or(0);
        let level = if xp > 0 {
            db::levels::level_for_total_xp(xp)
        } else {
            profile.map(|p| p.level.max(1)).unwrap_or(1)
        };
        let db_approved = profile.is_some_and(|p| p.is_approved);

        let act = activity.get(&uid);
        let message_count = act.map(|a| a.message_count).unwrap_or(0);
        let act_dt = act.and_then(|a| parse_rfc3339_utc(a.updated_at.as_deref()));
        let xp_dt = profile.and_then(|p| parse_rfc3339_utc(p.last_xp_at.as_deref()));
        let last_active_at = match (act_dt, xp_dt) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
        .filter(|ts| {
            !gaps.contains(&(uid as i64))
                && m.joined_at_unix
                    .is_none_or(|joined| ts.timestamp() >= joined)
        });

        let is_waiting_room = m.is_waiting_room;
        let is_new_in_town = !is_bot && new_in_town_role.is_some_and(|nr| m.role_ids.contains(&nr));
        let is_approved = if is_bot {
            false
        } else if let (Some(mr), Some(ur)) = (member_role, unapproved_role) {
            m.role_ids.contains(&mr) && !m.role_ids.contains(&ur)
        } else if let Some(mr) = member_role {
            m.role_ids.contains(&mr)
        } else {
            db_approved
        };
        let ready_for_graduation = is_new_in_town && message_count >= threshold;
        let onboarding_status = if is_bot {
            "bot"
        } else if is_waiting_room {
            "waiting_room"
        } else if ready_for_graduation {
            "ready_to_graduate"
        } else if is_new_in_town {
            "new_in_town"
        } else if is_approved {
            "member"
        } else {
            "unassigned"
        }
        .to_string();

        let pronoun_compliant = if is_bot {
            None
        } else {
            let enforceable = m
                .nick
                .as_deref()
                .or(m.global_name.as_deref())
                .unwrap_or(&m.display_name);
            Some(matches_pronoun_policy(enforceable, &pronoun_re))
        };

        let joined_at = m
            .joined_at_unix
            .and_then(|ts| DateTime::from_timestamp(ts, 0));
        let account_created_at = DateTime::from_timestamp(m.account_created_unix, 0).unwrap_or(now);
        let premium_since = m
            .premium_since_unix
            .and_then(|ts| DateTime::from_timestamp(ts, 0));
        let communication_disabled_until = m
            .communication_disabled_until_unix
            .filter(|&ts| ts > now_unix)
            .and_then(|ts| DateTime::from_timestamp(ts, 0));

        let tom = tomato.get(&uid);
        let tomato_coins = tom.map(|t| t.coins).unwrap_or(0);
        let tomato_play_mode = match tom {
            Some(t) if t.opted_out => "opted_out",
            Some(t) if t.basil_only => "basil_only",
            _ => "full",
        }
        .to_string();
        let is_splatted = tom
            .and_then(|t| parse_rfc3339_utc(t.splatted_until.as_deref()))
            .is_some_and(|until| until > now);

        let warns = warning_counts.get(&uid).copied().unwrap_or_default();
        let notes = note_counts.get(&uid).copied().unwrap_or(0);

        snapshots.push(MemberSnapshot {
            user_id: uid,
            username: m.username,
            display_name: m.display_name,
            nick: m.nick,
            avatar_url: m.avatar_url,
            is_bot,
            is_owner,
            presence: raw
                .presences
                .get(&uid)
                .copied()
                .unwrap_or("offline")
                .to_string(),
            joined_at,
            account_created_at,
            premium_since,
            communication_disabled_until,
            role_ids,
            highest_role_color,
            is_admin_member,
            is_moderator_member,
            is_welcome_wagon_member,
            staff_tier,
            onboarding_status,
            is_approved,
            is_waiting_room,
            is_new_in_town,
            ready_for_graduation,
            graduation_queued: queued_set.contains(&uid),
            pronoun_compliant,
            xp,
            level,
            message_count,
            last_active_at,
            tomato_coins,
            tomato_play_mode,
            is_splatted,
            active_warnings: warns.active,
            total_warnings: warns.total,
            active_red_warnings: warns.active_red,
            note_count: notes,
        });
    }

    let bundle = Arc::new(GuildSnapshotBundle {
        bot_connected: true,
        guild_name: Some(raw.guild_name),
        owner_id: Some(raw.owner_id),
        total_guild_members: raw.total_guild_members,
        cached_members: raw.cached_members,
        graduation_threshold: threshold,
        roles: raw.roles,
        members: snapshots,
    });
    insert_cached_directory_snapshot(cache_key, Arc::clone(&bundle));

    Ok((bundle, handle))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoleFilter {
    Any,
    NoRoles,
    Specific(u64),
}

fn validate_directory_query(
    query: &MemberDirectoryQuery,
    can_moderate: bool,
) -> Result<(RoleFilter, String, String, String, bool), ApiError> {
    let status = query
        .status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "all".to_string());

    let valid_statuses = [
        "all",
        "online",
        "staff",
        "waiting_room",
        "new_in_town",
        "ready_to_graduate",
        "approved",
        "boosters",
        "timed_out",
        "warned",
        "noted",
        "pronoun_missing",
        "inactive_30d",
        "activity_unknown",
        "silent",
        "new_joins_7d",
        "new_accounts_14d",
        "splatted",
        "bots",
    ];
    if !valid_statuses.contains(&status.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Unknown member status filter: '{status}'."),
        ));
    }

    if !can_moderate && matches!(status.as_str(), "warned" | "noted" | "timed_out") {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "insufficient_permissions",
            "Moderator or Administrator role required to filter by warnings, timeouts, or staff notes.",
        ));
    }

    let presence = query
        .presence
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "all".to_string());
    if !matches!(
        presence.as_str(),
        "all" | "online" | "idle" | "dnd" | "offline"
    ) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid presence filter: '{presence}'."),
        ));
    }

    let role_filter = match query
        .role_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => RoleFilter::Any,
        Some(raw) if raw.eq_ignore_ascii_case("none") => RoleFilter::NoRoles,
        Some(raw) => {
            let nz = parse_snowflake(raw)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("role_id: {msg}")))?;
            RoleFilter::Specific(nz.get())
        }
    };

    let sort = query
        .sort
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "display_name".to_string());
    let valid_sorts = [
        "display_name",
        "joined_at",
        "account_created_at",
        "xp",
        "messages",
        "last_active",
        "warnings",
        "roles_count",
        "coins",
    ];
    if !valid_sorts.contains(&sort.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid sort column: '{sort}'."),
        ));
    }
    if !can_moderate && sort == "warnings" {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "insufficient_permissions",
            "Moderator or Administrator role required to sort by warnings.",
        ));
    }

    let desc = match query
        .dir
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("desc") => true,
        Some("asc") => false,
        None => !matches!(sort.as_str(), "display_name"),
        Some(other) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Invalid sort direction '{other}': must be 'asc' or 'desc'."),
            ));
        }
    };

    Ok((role_filter, status, presence, sort, desc))
}

// Shared by the directory, its CSV export, and the engagement counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityWindow {
    Active,
    Inactive,
    Unknown,
}

fn activity_window(m: &MemberSnapshot, cutoff: DateTime<Utc>) -> ActivityWindow {
    match m.last_active_at {
        Some(last) if last >= cutoff => ActivityWindow::Active,
        Some(last) if m.joined_at.is_some_and(|joined| joined <= last) => ActivityWindow::Inactive,
        _ => ActivityWindow::Unknown,
    }
}

pub(crate) fn filter_and_sort_members<'a>(
    members: &'a [MemberSnapshot],
    roles: &HashMap<u64, RoleSnapshot>,
    query: &MemberDirectoryQuery,
    can_moderate: bool,
    now: DateTime<Utc>,
) -> Result<Vec<&'a MemberSnapshot>, ApiError> {
    let (role_filter, status, presence, sort, desc) =
        validate_directory_query(query, can_moderate)?;

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());

    let include_bots = query.include_bots || status == "bots";
    let cutoff_7d = now - Duration::days(7);
    let cutoff_14d = now - Duration::days(14);
    let cutoff_30d = now - Duration::days(30);
    let joined_within_cutoff = query
        .joined_within_days
        .filter(|&d| d > 0)
        .map(|d| now - Duration::days(d.min(3650)));

    let mut filtered: Vec<&MemberSnapshot> = members
        .iter()
        .filter(|m| {
            if !include_bots && m.is_bot {
                return false;
            }
            match role_filter {
                RoleFilter::Any => {}
                RoleFilter::NoRoles => {
                    if !m.role_ids.is_empty() {
                        return false;
                    }
                }
                RoleFilter::Specific(rid) => {
                    if !m.role_ids.contains(&rid) {
                        return false;
                    }
                }
            }

            if presence != "all" && m.presence != presence {
                return false;
            }

            if let Some(min_lvl) = query.min_level
                && m.level < min_lvl
            {
                return false;
            }

            if let Some(cutoff) = joined_within_cutoff
                && m.joined_at.is_none_or(|j| j < cutoff)
            {
                return false;
            }

            let status_ok = match status.as_str() {
                "all" => true,
                "online" => matches!(m.presence.as_str(), "online" | "idle" | "dnd"),
                "staff" => m.staff_tier.is_some(),
                "waiting_room" => m.is_waiting_room,
                "new_in_town" => m.is_new_in_town,
                "ready_to_graduate" => m.ready_for_graduation,
                "approved" => m.is_approved,
                "boosters" => m.premium_since.is_some(),
                "timed_out" => m.communication_disabled_until.is_some(),
                "warned" => m.active_warnings > 0,
                "noted" => m.note_count > 0,
                "pronoun_missing" => !m.is_bot && m.pronoun_compliant == Some(false),
                "inactive_30d" => {
                    !m.is_bot && activity_window(m, cutoff_30d) == ActivityWindow::Inactive
                }
                "activity_unknown" => {
                    !m.is_bot && activity_window(m, cutoff_30d) == ActivityWindow::Unknown
                }
                "silent" => !m.is_bot && m.message_count == 0 && m.xp == 0,
                "new_joins_7d" => !m.is_bot && m.joined_at.is_some_and(|j| j >= cutoff_7d),
                "new_accounts_14d" => !m.is_bot && m.account_created_at >= cutoff_14d,
                "splatted" => m.is_splatted,
                "bots" => m.is_bot,
                _ => true,
            };
            if !status_ok {
                return false;
            }

            if let Some(ref q) = needle {
                let name_hit = m.display_name.to_lowercase().contains(q)
                    || m.username.to_lowercase().contains(q)
                    || m.nick
                        .as_deref()
                        .is_some_and(|n| n.to_lowercase().contains(q))
                    || m.user_id.to_string().contains(q);
                let role_hit = m.role_ids.iter().any(|rid| {
                    roles
                        .get(rid)
                        .is_some_and(|r| r.name.to_lowercase().contains(q))
                });
                if !name_hit && !role_hit {
                    return false;
                }
            }

            true
        })
        .collect();

    filtered.sort_by(|a, b| {
        let ord = match sort.as_str() {
            "joined_at" => {
                let ka = a.joined_at.map(|d| d.timestamp()).unwrap_or(0);
                let kb = b.joined_at.map(|d| d.timestamp()).unwrap_or(0);
                ka.cmp(&kb)
            }
            "account_created_at" => a
                .account_created_at
                .timestamp()
                .cmp(&b.account_created_at.timestamp()),
            "xp" => a.xp.cmp(&b.xp),
            "messages" => a.message_count.cmp(&b.message_count),
            "last_active" => {
                let ka = a.last_active_at.map(|d| d.timestamp()).unwrap_or(0);
                let kb = b.last_active_at.map(|d| d.timestamp()).unwrap_or(0);
                ka.cmp(&kb)
            }
            "warnings" => a
                .active_warnings
                .cmp(&b.active_warnings)
                .then_with(|| a.total_warnings.cmp(&b.total_warnings)),
            "roles_count" => a.role_ids.len().cmp(&b.role_ids.len()),
            "coins" => a.tomato_coins.cmp(&b.tomato_coins),
            _ => a
                .display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase()),
        };
        let directed = if desc { ord.reverse() } else { ord };
        directed
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
            .then_with(|| a.user_id.cmp(&b.user_id))
    });

    Ok(filtered)
}

fn snapshot_to_dto(
    m: &MemberSnapshot,
    can_moderate: bool,
    now: DateTime<Utc>,
) -> MemberDirectoryEntryDto {
    let account_age_days = now
        .signed_duration_since(m.account_created_at)
        .num_days()
        .max(0);
    MemberDirectoryEntryDto {
        id: m.user_id.to_string(),
        username: m.username.clone(),
        display_name: m.display_name.clone(),
        nick: m.nick.clone(),
        avatar_url: m.avatar_url.clone(),
        is_bot: m.is_bot,
        is_owner: m.is_owner,
        presence: m.presence.clone(),
        joined_at: m.joined_at.map(|d| d.to_rfc3339()),
        account_created_at: m.account_created_at.to_rfc3339(),
        account_age_days,
        premium_since: m.premium_since.map(|d| d.to_rfc3339()),
        communication_disabled_until: can_moderate
            .then(|| m.communication_disabled_until.map(|d| d.to_rfc3339()))
            .flatten(),
        role_ids: m.role_ids.iter().map(|id| id.to_string()).collect(),
        highest_role_color: m.highest_role_color,
        staff_tier: m.staff_tier.clone(),
        onboarding_status: m.onboarding_status.clone(),
        ready_for_graduation: m.ready_for_graduation,
        graduation_queued: m.graduation_queued,
        pronoun_compliant: m.pronoun_compliant,
        xp: m.xp,
        level: m.level,
        message_count: m.message_count,
        last_active_at: m.last_active_at.map(|d| d.to_rfc3339()),
        tomato_coins: m.tomato_coins,
        tomato_play_mode: m.tomato_play_mode.clone(),
        is_splatted: m.is_splatted,
        active_warnings: can_moderate.then_some(m.active_warnings),
        total_warnings: can_moderate.then_some(m.total_warnings),
        active_red_warnings: can_moderate.then_some(m.active_red_warnings),
        note_count: can_moderate.then_some(m.note_count),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_member_stats(
    bundle: &GuildSnapshotBundle,
    can_moderate: bool,
    now: DateTime<Utc>,
) -> MemberStatsResponse {
    compute_member_stats_with_members(bundle, &bundle.members, can_moderate, now)
}

fn compute_member_stats_with_members(
    bundle: &GuildSnapshotBundle,
    members: &[MemberSnapshot],
    can_moderate: bool,
    now: DateTime<Utc>,
) -> MemberStatsResponse {
    let roles = &bundle.roles;
    let bot_connected = bundle.bot_connected;
    let guild_name = bundle.guild_name.clone();
    let total_members = bundle.total_guild_members;
    let cached_members = bundle.cached_members;
    let graduation_threshold = bundle.graduation_threshold;

    let humans: Vec<&MemberSnapshot> = members.iter().filter(|m| !m.is_bot).collect();
    let human_count = humans.len();
    let bot_count = members.len().saturating_sub(human_count);

    let mut online = 0usize;
    let mut idle = 0usize;
    let mut dnd = 0usize;
    let mut offline = 0usize;

    let mut staff_total = 0usize;
    let mut staff_admins = 0usize;
    let mut staff_mods = 0usize;
    let mut staff_ww = 0usize;

    let mut approved = 0usize;
    let mut waiting_room = 0usize;
    let mut new_in_town = 0usize;
    let mut ready_for_graduation = 0usize;
    let mut boosters = 0usize;
    let mut pronoun_compliant = 0usize;
    let mut pronoun_missing = 0usize;

    let cutoff_7d = now - Duration::days(7);
    let cutoff_14d = now - Duration::days(14);
    let cutoff_30d = now - Duration::days(30);

    let mut active_7d = 0usize;
    let mut active_30d = 0usize;
    let mut inactive_30d = 0usize;
    let mut activity_unknown = 0usize;
    let mut silent_members = 0usize;
    let mut joined_7d = 0usize;
    let mut joined_30d = 0usize;
    let mut new_accounts_14d = 0usize;
    let mut total_messages = 0i64;
    let mut total_xp = 0i64;
    let mut levels: Vec<i64> = Vec::with_capacity(human_count);

    let mut timed_out = 0usize;
    let mut members_with_active_warnings = 0usize;
    let mut total_active_warnings = 0i64;
    let mut members_with_notes = 0usize;
    let mut splatted = 0usize;

    // 12-month rolling join timeline ending in the current UTC month
    let current_month_start =
        NaiveDate::from_ymd_opt(now.year(), now.month(), 1).unwrap_or_else(|| now.date_naive());
    let mut timeline_keys: Vec<(String, String)> = Vec::with_capacity(12);
    for back in (0..12u32).rev() {
        let month_date = current_month_start
            .checked_sub_months(Months::new(back))
            .unwrap_or(current_month_start);
        let key = month_date.format("%Y-%m").to_string();
        let label = month_date.format("%b '%y").to_string();
        timeline_keys.push((key, label));
    }
    let mut join_month_counts: HashMap<String, usize> = HashMap::new();

    let mut tenure_lt_7d = 0usize;
    let mut tenure_7_30d = 0usize;
    let mut tenure_1_6m = 0usize;
    let mut tenure_6_12m = 0usize;
    let mut tenure_1y_plus = 0usize;

    let mut lvl_zero_xp = 0usize;
    let mut lvl_1_4 = 0usize;
    let mut lvl_5_9 = 0usize;
    let mut lvl_10_19 = 0usize;
    let mut lvl_20_plus = 0usize;

    let mut role_counts: HashMap<u64, usize> = HashMap::new();

    for m in &humans {
        match m.presence.as_str() {
            "online" => online += 1,
            "idle" => idle += 1,
            "dnd" => dnd += 1,
            _ => offline += 1,
        }

        if m.staff_tier.is_some() {
            staff_total += 1;
        }
        if m.is_admin_member {
            staff_admins += 1;
        }
        if m.is_moderator_member {
            staff_mods += 1;
        }
        if m.is_welcome_wagon_member {
            staff_ww += 1;
        }

        if m.is_approved {
            approved += 1;
        }
        if m.is_waiting_room {
            waiting_room += 1;
        }
        if m.is_new_in_town {
            new_in_town += 1;
        }
        if m.ready_for_graduation {
            ready_for_graduation += 1;
        }
        if m.premium_since.is_some() {
            boosters += 1;
        }
        match m.pronoun_compliant {
            Some(true) => pronoun_compliant += 1,
            Some(false) => pronoun_missing += 1,
            None => {}
        }

        if m.last_active_at.is_some_and(|last| last >= cutoff_7d) {
            active_7d += 1;
        }
        match activity_window(m, cutoff_30d) {
            ActivityWindow::Active => active_30d += 1,
            ActivityWindow::Inactive => inactive_30d += 1,
            ActivityWindow::Unknown => activity_unknown += 1,
        }
        if m.message_count == 0 && m.xp == 0 {
            silent_members += 1;
        }

        if let Some(joined) = m.joined_at {
            if joined >= cutoff_7d {
                joined_7d += 1;
            }
            if joined >= cutoff_30d {
                joined_30d += 1;
            }
            let month_key = joined.format("%Y-%m").to_string();
            *join_month_counts.entry(month_key).or_insert(0) += 1;

            let days = now.signed_duration_since(joined).num_days().max(0);
            if days < 7 {
                tenure_lt_7d += 1;
            } else if days < 30 {
                tenure_7_30d += 1;
            } else if days < 180 {
                tenure_1_6m += 1;
            } else if days < 365 {
                tenure_6_12m += 1;
            } else {
                tenure_1y_plus += 1;
            }
        }

        if m.account_created_at >= cutoff_14d {
            new_accounts_14d += 1;
        }

        total_messages = total_messages.saturating_add(m.message_count);
        total_xp = total_xp.saturating_add(m.xp);
        levels.push(m.level);

        if m.xp == 0 {
            lvl_zero_xp += 1;
        } else if m.level < 5 {
            lvl_1_4 += 1;
        } else if m.level < 10 {
            lvl_5_9 += 1;
        } else if m.level < 20 {
            lvl_10_19 += 1;
        } else {
            lvl_20_plus += 1;
        }

        if m.communication_disabled_until.is_some() {
            timed_out += 1;
        }
        if m.active_warnings > 0 {
            members_with_active_warnings += 1;
            total_active_warnings = total_active_warnings.saturating_add(m.active_warnings);
        }
        if m.note_count > 0 {
            members_with_notes += 1;
        }
        if m.is_splatted {
            splatted += 1;
        }

        for &rid in &m.role_ids {
            *role_counts.entry(rid).or_insert(0) += 1;
        }
    }

    let avg_level = if levels.is_empty() {
        0.0
    } else {
        let sum: i64 = levels.iter().sum();
        ((sum as f64 / levels.len() as f64) * 10.0).round() / 10.0
    };
    levels.sort_unstable();
    let median_level = if levels.is_empty() {
        0
    } else {
        levels[levels.len() / 2]
    };

    let join_timeline = timeline_keys
        .into_iter()
        .map(|(key, label)| {
            let count = join_month_counts.get(&key).copied().unwrap_or(0);
            StatBucketDto { key, label, count }
        })
        .collect();

    let tenure_buckets = vec![
        StatBucketDto {
            key: "lt_7d".into(),
            label: "< 7 days".into(),
            count: tenure_lt_7d,
        },
        StatBucketDto {
            key: "7_30d".into(),
            label: "7–30 days".into(),
            count: tenure_7_30d,
        },
        StatBucketDto {
            key: "1_6m".into(),
            label: "1–6 months".into(),
            count: tenure_1_6m,
        },
        StatBucketDto {
            key: "6_12m".into(),
            label: "6–12 months".into(),
            count: tenure_6_12m,
        },
        StatBucketDto {
            key: "1y_plus".into(),
            label: "1+ year".into(),
            count: tenure_1y_plus,
        },
    ];

    let level_buckets = vec![
        StatBucketDto {
            key: "zero_xp".into(),
            label: "Unranked (0 XP)".into(),
            count: lvl_zero_xp,
        },
        StatBucketDto {
            key: "lv_1_4".into(),
            label: "Levels 1–4".into(),
            count: lvl_1_4,
        },
        StatBucketDto {
            key: "lv_5_9".into(),
            label: "Levels 5–9".into(),
            count: lvl_5_9,
        },
        StatBucketDto {
            key: "lv_10_19".into(),
            label: "Levels 10–19".into(),
            count: lvl_10_19,
        },
        StatBucketDto {
            key: "lv_20_plus".into(),
            label: "Level 20+".into(),
            count: lvl_20_plus,
        },
    ];

    let mut top_roles: Vec<TopRoleStatDto> = role_counts
        .into_iter()
        .filter_map(|(rid, count)| {
            let role = roles.get(&rid)?;
            let pct = if human_count == 0 {
                0.0
            } else {
                ((count as f64 / human_count as f64) * 1000.0).round() / 10.0
            };
            Some(TopRoleStatDto {
                id: rid.to_string(),
                name: role.name.clone(),
                color: role.color,
                member_count: count,
                percentage: pct,
                is_staff: role.is_staff,
            })
        })
        .collect();
    top_roles.sort_by(|a, b| {
        b.member_count
            .cmp(&a.member_count)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    top_roles.truncate(12);

    MemberStatsResponse {
        bot_connected,
        guild_name,
        total_members,
        cached_members,
        human_members: human_count,
        bot_count,
        graduation_threshold,
        presence: PresenceBreakdownDto {
            online,
            idle,
            dnd,
            offline,
        },
        staff: StaffBreakdownDto {
            total: staff_total,
            admins: staff_admins,
            moderators: staff_mods,
            welcome_wagon: staff_ww,
        },
        onboarding: OnboardingBreakdownDto {
            approved,
            waiting_room,
            new_in_town,
            ready_for_graduation,
            boosters,
            pronoun_compliant,
            pronoun_missing,
        },
        engagement: EngagementBreakdownDto {
            active_7d,
            active_30d,
            inactive_30d,
            activity_unknown,
            silent_members,
            joined_7d,
            joined_30d,
            new_accounts_14d,
            total_messages,
            total_xp,
            avg_level,
            median_level,
        },
        moderation: can_moderate.then_some(MemberModerationStatsDto {
            timed_out,
            members_with_active_warnings,
            total_active_warnings,
            members_with_notes,
            splatted,
        }),
        join_timeline,
        tenure_buckets,
        level_buckets,
        top_roles,
    }
}

pub(crate) fn render_directory_csv(
    members: &[&MemberSnapshot],
    roles: &HashMap<u64, RoleSnapshot>,
    can_moderate: bool,
) -> String {
    // UTF-8 BOM ensures Excel preserves Unicode/emoji display names cleanly.
    let mut csv = String::from("\u{FEFF}");
    if can_moderate {
        csv.push_str(
            "User ID,Display Name,Username,Presence,Status,Pronouns OK,Staff Tier,Level,XP,Messages,Last Active,Tomato Coins,Joined At,Account Created At,Booster,Timed Out Until,Active Warnings,Total Warnings,Staff Notes,Roles\r\n",
        );
    } else {
        csv.push_str(
            "User ID,Display Name,Username,Presence,Status,Pronouns OK,Staff Tier,Level,XP,Messages,Last Active,Tomato Coins,Joined At,Account Created At,Booster,Roles\r\n",
        );
    }

    for m in members.iter().take(MAX_CSV_EXPORT_ROWS) {
        let role_names = m
            .role_ids
            .iter()
            .filter_map(|rid| roles.get(rid).map(|r| r.name.as_str()))
            .collect::<Vec<_>>()
            .join("; ");
        let pronouns_str = match m.pronoun_compliant {
            Some(true) => "Yes",
            Some(false) => "Missing",
            None => "N/A",
        };
        let joined_str = m.joined_at.map(|d| d.to_rfc3339()).unwrap_or_default();
        let created_str = m.account_created_at.to_rfc3339();
        let last_active_str = m.last_active_at.map(|d| d.to_rfc3339()).unwrap_or_default();
        let booster_str = if m.premium_since.is_some() {
            "Yes"
        } else {
            "No"
        };
        let staff_str = m.staff_tier.as_deref().unwrap_or("");

        let mut cells = vec![
            // Quote-prefix protects 19-digit Discord snowflakes from Excel float rounding.
            escape_csv_cell(&format!("'{}", m.user_id)),
            escape_csv_cell(&m.display_name),
            escape_csv_cell(&m.username),
            escape_csv_cell(&m.presence),
            escape_csv_cell(&m.onboarding_status),
            escape_csv_cell(pronouns_str),
            escape_csv_cell(staff_str),
            escape_csv_cell(&m.level.to_string()),
            escape_csv_cell(&m.xp.to_string()),
            escape_csv_cell(&m.message_count.to_string()),
            escape_csv_cell(&last_active_str),
            escape_csv_cell(&m.tomato_coins.to_string()),
            escape_csv_cell(&joined_str),
            escape_csv_cell(&created_str),
            escape_csv_cell(booster_str),
        ];

        if can_moderate {
            let timeout_str = m
                .communication_disabled_until
                .map(|d| d.to_rfc3339())
                .unwrap_or_default();
            cells.push(escape_csv_cell(&timeout_str));
            cells.push(escape_csv_cell(&m.active_warnings.to_string()));
            cells.push(escape_csv_cell(&m.total_warnings.to_string()));
            cells.push(escape_csv_cell(&m.note_count.to_string()));
        }
        cells.push(escape_csv_cell(&role_names));

        csv.push_str(&cells.join(","));
        csv.push_str("\r\n");
    }

    csv
}

fn escape_csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '\t' | '\r' | '\n'));
    let starts_formula = raw
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '|'));
    let guarded = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = guarded.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

/// Paginated, searchable, sortable directory of all guild members with live Discord & DB enrichment.
pub async fn get_member_directory(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<MemberDirectoryQuery>,
) -> Result<Json<MemberDirectoryResponse>, ApiError> {
    let can_moderate = staff.capabilities.can_moderate();
    // Validate query & RBAC even when offline so bad params / forbidden filters return 400/403 immediately.
    let _ = validate_directory_query(&query, can_moderate)?;

    let now = Utc::now();
    let (bundle, handle) =
        load_guild_snapshot(&state, staff.guild_id_u64, can_moderate, now).await?;
    let members = redact_members_for_viewer(
        &bundle,
        &state,
        handle.as_ref(),
        staff.guild_id_u64,
        &staff,
        can_moderate,
    );

    let limit = query.limit.unwrap_or(25).clamp(1, MAX_DIRECTORY_LIMIT);
    let offset = query.offset.unwrap_or(0);

    let filtered = filter_and_sort_members(&members, &bundle.roles, &query, can_moderate, now)?;
    let filtered_count = filtered.len();
    let page: Vec<MemberDirectoryEntryDto> = filtered
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|m| snapshot_to_dto(m, can_moderate, now))
        .collect();

    Ok(Json(MemberDirectoryResponse {
        bot_connected: bundle.bot_connected,
        guild_name: bundle.guild_name.clone(),
        total_guild_members: bundle.total_guild_members,
        cached_members: bundle.cached_members,
        filtered_count,
        csv_row_limit: MAX_CSV_EXPORT_ROWS,
        limit,
        offset,
        graduation_threshold: bundle.graduation_threshold,
        can_moderate,
        can_manage_welcome_wagon: staff.capabilities.can_manage_welcome_wagon(),
        can_admin: staff.capabilities.can_admin(),
        members: page,
    }))
}

/// Comprehensive server member analytics and community management statistics.
pub async fn get_member_stats(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberStatsResponse>, ApiError> {
    let can_moderate = staff.capabilities.can_moderate();
    let now = Utc::now();
    let (bundle, handle) =
        load_guild_snapshot(&state, staff.guild_id_u64, can_moderate, now).await?;
    let members = redact_members_for_viewer(
        &bundle,
        &state,
        handle.as_ref(),
        staff.guild_id_u64,
        &staff,
        can_moderate,
    );

    let stats = compute_member_stats_with_members(&bundle, &members, can_moderate, now);
    Ok(Json(stats))
}

/// Export the currently filtered member directory view as an Excel-safe UTF-8 CSV spreadsheet.
pub async fn export_member_directory_csv(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<MemberDirectoryQuery>,
) -> Result<Response, ApiError> {
    let can_moderate = staff.capabilities.can_moderate();
    let _ = validate_directory_query(&query, can_moderate)?;

    let now = Utc::now();
    let (bundle, handle) =
        load_guild_snapshot(&state, staff.guild_id_u64, can_moderate, now).await?;
    let members = redact_members_for_viewer(
        &bundle,
        &state,
        handle.as_ref(),
        staff.guild_id_u64,
        &staff,
        can_moderate,
    );
    let filtered = filter_and_sort_members(&members, &bundle.roles, &query, can_moderate, now)?;

    let partial = !bundle.bot_connected
        || (bundle.cached_members as u64) < bundle.total_guild_members
        || filtered.len() > MAX_CSV_EXPORT_ROWS;
    let csv = render_directory_csv(&filtered, &bundle.roles, can_moderate);
    let mut resp = (StatusCode::OK, csv).into_response();
    if partial {
        resp.headers_mut()
            .insert("x-wlm-truncated", HeaderValue::from_static("true"));
    }
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(if partial {
            "attachment; filename=\"wlm-members-directory-partial.csv\""
        } else {
            "attachment; filename=\"wlm-members-directory.csv\""
        }),
    );
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_roles() -> HashMap<u64, RoleSnapshot> {
        let mut map = HashMap::new();
        map.insert(
            10,
            RoleSnapshot {
                id: 10,
                name: "Moderator".into(),
                color: 0x3b82f6,
                position: 50,
                is_staff: true,
            },
        );
        map.insert(
            20,
            RoleSnapshot {
                id: 20,
                name: "Member".into(),
                color: 0x10b981,
                position: 20,
                is_staff: false,
            },
        );
        map.insert(
            30,
            RoleSnapshot {
                id: 30,
                name: "New In Town".into(),
                color: 0xf59e0b,
                position: 10,
                is_staff: false,
            },
        );
        map
    }

    fn sample_members(now: DateTime<Utc>) -> Vec<MemberSnapshot> {
        vec![
            MemberSnapshot {
                user_id: 1001,
                username: "alice".into(),
                display_name: "Alice (she/her)".into(),
                nick: Some("Alice (she/her)".into()),
                avatar_url: "https://cdn.discordapp.com/a.png".into(),
                is_bot: false,
                is_owner: false,
                presence: "online".into(),
                joined_at: Some(now - Duration::days(400)),
                account_created_at: now - Duration::days(900),
                premium_since: Some(now - Duration::days(100)),
                communication_disabled_until: None,
                role_ids: vec![10, 20],
                highest_role_color: 0x3b82f6,
                is_admin_member: false,
                is_moderator_member: true,
                is_welcome_wagon_member: false,
                staff_tier: Some("moderator".into()),
                onboarding_status: "member".into(),
                is_approved: true,
                is_waiting_room: false,
                is_new_in_town: false,
                ready_for_graduation: false,
                graduation_queued: false,
                pronoun_compliant: Some(true),
                xp: 5200,
                level: 10,
                message_count: 340,
                last_active_at: Some(now - Duration::days(1)),
                tomato_coins: 450,
                tomato_play_mode: "full".into(),
                is_splatted: false,
                active_warnings: 0,
                total_warnings: 0,
                active_red_warnings: 0,
                note_count: 1,
            },
            MemberSnapshot {
                user_id: 1002,
                username: "bob".into(),
                display_name: "=Bob".into(),
                nick: None,
                avatar_url: "https://cdn.discordapp.com/b.png".into(),
                is_bot: false,
                is_owner: false,
                presence: "offline".into(),
                joined_at: Some(now - Duration::days(3)),
                account_created_at: now - Duration::days(5),
                premium_since: None,
                communication_disabled_until: Some(now + Duration::hours(2)),
                role_ids: vec![20, 30],
                highest_role_color: 0x10b981,
                is_admin_member: false,
                is_moderator_member: false,
                is_welcome_wagon_member: false,
                staff_tier: None,
                onboarding_status: "ready_to_graduate".into(),
                is_approved: true,
                is_waiting_room: false,
                is_new_in_town: true,
                ready_for_graduation: true,
                graduation_queued: false,
                pronoun_compliant: Some(false),
                xp: 800,
                level: 4,
                message_count: 65,
                last_active_at: Some(now - Duration::days(2)),
                tomato_coins: 50,
                tomato_play_mode: "basil_only".into(),
                is_splatted: true,
                active_warnings: 2,
                total_warnings: 3,
                active_red_warnings: 1,
                note_count: 0,
            },
            MemberSnapshot {
                user_id: 1003,
                username: "lurker".into(),
                display_name: "Lurker (they/them)".into(),
                nick: None,
                avatar_url: "https://cdn.discordapp.com/c.png".into(),
                is_bot: false,
                is_owner: false,
                presence: "idle".into(),
                joined_at: Some(now - Duration::days(90)),
                account_created_at: now - Duration::days(300),
                premium_since: None,
                communication_disabled_until: None,
                role_ids: vec![],
                highest_role_color: 0,
                is_admin_member: false,
                is_moderator_member: false,
                is_welcome_wagon_member: false,
                staff_tier: None,
                onboarding_status: "unassigned".into(),
                is_approved: false,
                is_waiting_room: false,
                is_new_in_town: false,
                ready_for_graduation: false,
                graduation_queued: false,
                pronoun_compliant: Some(true),
                xp: 0,
                level: 1,
                message_count: 0,
                last_active_at: None,
                tomato_coins: 0,
                tomato_play_mode: "opted_out".into(),
                is_splatted: false,
                active_warnings: 0,
                total_warnings: 0,
                active_red_warnings: 0,
                note_count: 0,
            },
            MemberSnapshot {
                user_id: 9001,
                username: "helperbot".into(),
                display_name: "HelperBot".into(),
                nick: None,
                avatar_url: "https://cdn.discordapp.com/bot.png".into(),
                is_bot: true,
                is_owner: false,
                presence: "online".into(),
                joined_at: Some(now - Duration::days(500)),
                account_created_at: now - Duration::days(1000),
                premium_since: None,
                communication_disabled_until: None,
                role_ids: vec![],
                highest_role_color: 0,
                is_admin_member: false,
                is_moderator_member: false,
                is_welcome_wagon_member: false,
                staff_tier: None,
                onboarding_status: "bot".into(),
                is_approved: false,
                is_waiting_room: false,
                is_new_in_town: false,
                ready_for_graduation: false,
                graduation_queued: false,
                pronoun_compliant: None,
                xp: 0,
                level: 1,
                message_count: 0,
                last_active_at: None,
                tomato_coins: 0,
                tomato_play_mode: "full".into(),
                is_splatted: false,
                active_warnings: 0,
                total_warnings: 0,
                active_red_warnings: 0,
                note_count: 0,
            },
        ]
    }

    #[test]
    fn filtering_sorting_and_rbac_guards_work() {
        let now = Utc::now();
        let roles = sample_roles();
        let members = sample_members(now);

        // Default excludes bots
        let all_humans = filter_and_sort_members(
            &members,
            &roles,
            &MemberDirectoryQuery::default(),
            true,
            now,
        )
        .unwrap();
        assert_eq!(all_humans.len(), 3);

        // Search matches role name ("moderator") as well as username/id
        let role_search = filter_and_sort_members(
            &members,
            &roles,
            &MemberDirectoryQuery {
                q: Some("moderator".into()),
                ..Default::default()
            },
            true,
            now,
        )
        .unwrap();
        assert_eq!(role_search.len(), 1);
        assert_eq!(role_search[0].user_id, 1001);

        // role_id=none finds @everyone-only human members
        let no_roles = filter_and_sort_members(
            &members,
            &roles,
            &MemberDirectoryQuery {
                role_id: Some("none".into()),
                ..Default::default()
            },
            true,
            now,
        )
        .unwrap();
        assert_eq!(no_roles.len(), 1);
        assert_eq!(no_roles[0].user_id, 1003);

        // Status=bots includes bot accounts automatically
        let bots = filter_and_sort_members(
            &members,
            &roles,
            &MemberDirectoryQuery {
                status: Some("bots".into()),
                ..Default::default()
            },
            true,
            now,
        )
        .unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].user_id, 9001);

        // Status=new_accounts_14d catches brand-new Discord accounts
        let new_accts = filter_and_sort_members(
            &members,
            &roles,
            &MemberDirectoryQuery {
                status: Some("new_accounts_14d".into()),
                ..Default::default()
            },
            true,
            now,
        )
        .unwrap();
        assert_eq!(new_accts.len(), 1);
        assert_eq!(new_accts[0].user_id, 1002);

        // Non-moderators are blocked from warning/note filters and warning sort
        for bad_q in [
            MemberDirectoryQuery {
                status: Some("warned".into()),
                ..Default::default()
            },
            MemberDirectoryQuery {
                status: Some("noted".into()),
                ..Default::default()
            },
            MemberDirectoryQuery {
                sort: Some("warnings".into()),
                ..Default::default()
            },
        ] {
            let res = filter_and_sort_members(&members, &roles, &bad_q, false, now);
            assert!(res.is_err(), "expected non-mod query to be forbidden");
        }
    }

    #[test]
    fn directory_activity_requires_an_observed_window() {
        let now = Utc::now();
        let mut members = sample_members(now);
        members[0].last_active_at = Some(now - Duration::days(30) - Duration::seconds(1));
        members[1].last_active_at = None;
        members[2].last_active_at = Some(now - Duration::days(30));
        let bundle = GuildSnapshotBundle {
            bot_connected: true,
            guild_name: None,
            owner_id: None,
            total_guild_members: 4,
            cached_members: 4,
            graduation_threshold: 50,
            roles: sample_roles(),
            members,
        };
        let stats = compute_member_stats(&bundle, true, now).engagement;
        assert_eq!(
            (stats.inactive_30d, stats.activity_unknown, stats.active_30d),
            (1, 1, 1)
        );
        for (status, index) in [("inactive_30d", 0), ("activity_unknown", 1)] {
            let q = MemberDirectoryQuery {
                status: Some(status.into()),
                ..Default::default()
            };
            let hits =
                filter_and_sort_members(&bundle.members, &bundle.roles, &q, true, now).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].user_id, bundle.members[index].user_id);
            let csv = render_directory_csv(&hits, &bundle.roles, true);
            assert_eq!(csv.lines().count(), 2);
        }
    }

    #[test]
    fn stats_aggregation_and_csv_sanitization_are_accurate() {
        let now = Utc::now();
        let roles = sample_roles();
        let members = sample_members(now);

        let bundle = GuildSnapshotBundle {
            bot_connected: true,
            guild_name: Some("WLM Test".into()),
            owner_id: None,
            total_guild_members: 4,
            cached_members: 4,
            graduation_threshold: 50,
            roles: roles.clone(),
            members: members.clone(),
        };
        let mod_stats = compute_member_stats(&bundle, true, now);
        assert_eq!(mod_stats.human_members, 3);
        assert_eq!(mod_stats.bot_count, 1);
        assert_eq!(mod_stats.presence.online, 1);
        assert_eq!(mod_stats.presence.idle, 1);
        assert_eq!(mod_stats.presence.offline, 1);
        assert_eq!(mod_stats.staff.moderators, 1);
        assert_eq!(mod_stats.onboarding.boosters, 1);
        assert_eq!(mod_stats.onboarding.ready_for_graduation, 1);
        assert_eq!(mod_stats.onboarding.pronoun_compliant, 2);
        assert_eq!(mod_stats.onboarding.pronoun_missing, 1);
        assert_eq!(mod_stats.engagement.active_7d, 2);
        assert_eq!(mod_stats.engagement.silent_members, 1);
        assert_eq!(mod_stats.engagement.new_accounts_14d, 1);
        assert_eq!(mod_stats.join_timeline.len(), 12);
        let mstats = mod_stats.moderation.as_ref().unwrap();
        assert_eq!(mstats.timed_out, 1);
        assert_eq!(mstats.members_with_active_warnings, 1);
        assert_eq!(mstats.total_active_warnings, 2);
        assert_eq!(mstats.members_with_notes, 1);
        assert_eq!(mstats.splatted, 1);

        // Non-mod stats redact moderation section
        let ww_stats = compute_member_stats(&bundle, false, now);
        assert!(ww_stats.moderation.is_none());

        // CSV neutralizes formula injection (=Bob -> '=Bob) and omits mod columns for non-mods
        let refs: Vec<&MemberSnapshot> = members.iter().filter(|m| !m.is_bot).collect();
        let mod_csv = render_directory_csv(&refs, &roles, true);
        assert!(mod_csv.contains("Active Warnings,Total Warnings,Staff Notes"));
        assert!(mod_csv.contains("\"'=Bob\""));
        assert!(mod_csv.contains("\"'1002\""));

        let ww_csv = render_directory_csv(&refs, &roles, false);
        assert!(!ww_csv.contains("Active Warnings"));
        assert!(!ww_csv.contains("Staff Notes"));
    }
}
