use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, UserId};

use crate::api::auth::{AdminAuth, ApiError, OptionalMemberAuth, RequiredGuild};
use crate::api::{OptionalConnectInfo, extract_client_rate_limit_key};
use crate::bot::tomato_game::flavor::player_title;
use crate::db;
use crate::db::tomato::TomatoStatField;
use crate::db::xp_ledger::{PublicLeaderboardSettingsRow, XpLeaderboardWindow};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::internal_db_error;

const PUBLIC_LEADERBOARD_CACHE_TTL: Duration = Duration::from_secs(20);
const PUBLIC_LEADERBOARD_CACHE_MAX_ENTRIES: usize = 256;
const PUBLIC_LEADERBOARD_PRUNE_INTERVAL: Duration = Duration::from_secs(10);
const PUBLIC_LEADERBOARD_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_REQUESTS: usize = 60;
const PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_KEYS: usize = 2_048;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PublicLeaderboardCacheKey {
    Xp {
        state_scope: u64,
        guild_id: u64,
        privacy_scope: String,
        window: &'static str,
        limit: i64,
        offset: i64,
    },
    Tomato {
        state_scope: u64,
        guild_id: u64,
        tomato_scope: String,
        privacy_scopes_hash: u64,
        category: &'static str,
        limit: i64,
        offset: i64,
    },
}

impl PublicLeaderboardCacheKey {
    fn matches_guild(&self, target_scope: u64, target_guild: u64) -> bool {
        match self {
            Self::Xp {
                state_scope,
                guild_id,
                ..
            }
            | Self::Tomato {
                state_scope,
                guild_id,
                ..
            } => *state_scope == target_scope && *guild_id == target_guild,
        }
    }
}

#[derive(Debug, Clone)]
enum PublicLeaderboardCacheValue {
    Xp {
        total_ranked: i64,
        entries: Vec<(u64, PublicXpLeaderDto)>,
    },
    Tomato {
        tomato_scope_shared: bool,
        network_name: Option<String>,
        total_ranked: i64,
        entries: Vec<(u64, PublicTomatoLeaderDto)>,
    },
}

struct CachedLeaderboardEntry {
    inserted_at: Instant,
    value: PublicLeaderboardCacheValue,
}

struct PublicLeaderboardCacheStore {
    entries: DashMap<PublicLeaderboardCacheKey, CachedLeaderboardEntry>,
    last_prune: Mutex<Option<Instant>>,
}

struct PublicLeaderboardRateLimiter {
    buckets: DashMap<(u64, String), VecDeque<Instant>>,
    last_prune: Mutex<Option<Instant>>,
}

fn leaderboard_cache() -> &'static PublicLeaderboardCacheStore {
    static CACHE: OnceLock<PublicLeaderboardCacheStore> = OnceLock::new();
    CACHE.get_or_init(|| PublicLeaderboardCacheStore {
        entries: DashMap::new(),
        last_prune: Mutex::new(None),
    })
}

fn leaderboard_rate_limiter() -> &'static PublicLeaderboardRateLimiter {
    static LIMITER: OnceLock<PublicLeaderboardRateLimiter> = OnceLock::new();
    LIMITER.get_or_init(|| PublicLeaderboardRateLimiter {
        buckets: DashMap::new(),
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

fn hash_scope_list(scopes: &[String]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for s in scopes {
        s.hash(&mut hasher);
    }
    hasher.finish()
}

fn should_prune(last_prune: &Mutex<Option<Instant>>, now: Instant, min_interval: Duration) -> bool {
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

fn read_cache(key: &PublicLeaderboardCacheKey) -> Option<PublicLeaderboardCacheValue> {
    let store = leaderboard_cache();
    let now = Instant::now();
    if let Some(entry) = store.entries.get(key) {
        if now.saturating_duration_since(entry.inserted_at) < PUBLIC_LEADERBOARD_CACHE_TTL {
            return Some(entry.value.clone());
        }
        drop(entry);
        store.entries.remove(key);
    }
    None
}

// A page may predate an erasure or a privacy change made on another server,
// through Discord, or by a different process. Recheck just the cached IDs
// (at most 100) before reuse. Rebuild the page to keep ranks contiguous.
async fn get_cached_leaderboard(
    state: &AppState,
    key: &PublicLeaderboardCacheKey,
    privacy_scopes: &[String],
) -> Result<Option<PublicLeaderboardCacheValue>, ApiError> {
    let Some(page) = read_cache(key) else {
        return Ok(None);
    };
    let still_visible: bool = match (&page, key) {
        (PublicLeaderboardCacheValue::Xp { entries, .. }, PublicLeaderboardCacheKey::Xp { guild_id, .. }) => {
            let ids: Vec<_> = entries.iter().map(|(id, _)| *id as i64).collect();
            sqlx::query_scalar(
                "SELECT NOT EXISTS (
                    SELECT 1 FROM unnest($1::bigint[]) AS cached(id)
                    WHERE NOT EXISTS (SELECT 1 FROM users WHERE guild_id = $2 AND user_id = cached.id)
                       OR EXISTS (SELECT 1 FROM processing_restrictions
                          WHERE scope_key = ANY($3) AND user_id = cached.id
                            AND restriction_type = 'xp_tracking' AND lifted_at IS NULL)
                )",
            )
            .bind(&ids)
            .bind(*guild_id as i64)
            .bind(privacy_scopes)
            .fetch_one(&state.pool).await
        }
        (PublicLeaderboardCacheValue::Tomato { entries, .. }, PublicLeaderboardCacheKey::Tomato { tomato_scope, .. }) => {
            let ids: Vec<_> = entries.iter().map(|(id, _)| *id as i64).collect();
            sqlx::query_scalar(
                "SELECT NOT EXISTS (
                    SELECT 1 FROM unnest($1::bigint[]) AS cached(id)
                    WHERE NOT EXISTS (SELECT 1 FROM tomato_stats
                          WHERE scope_key = $2 AND user_id = cached.id AND opted_out = FALSE)
                       OR EXISTS (SELECT 1 FROM processing_restrictions
                          WHERE scope_key = ANY($3) AND user_id = cached.id
                            AND restriction_type = 'game_participation' AND lifted_at IS NULL)
                )",
            )
            .bind(&ids)
            .bind(tomato_scope)
            .bind(privacy_scopes)
            .fetch_one(&state.pool).await
        }
        _ => return Ok(None),
    }.map_err(|err| internal_db_error("validate_public_leaderboard_cache", err))?;

    if !still_visible {
        leaderboard_cache().entries.remove(key);
        return Ok(None);
    }
    Ok(Some(page))
}

fn insert_cached_leaderboard(key: PublicLeaderboardCacheKey, value: PublicLeaderboardCacheValue) {
    let store = leaderboard_cache();
    let now = Instant::now();

    if !store.entries.contains_key(&key)
        && store.entries.len() >= PUBLIC_LEADERBOARD_CACHE_MAX_ENTRIES
    {
        if should_prune(&store.last_prune, now, PUBLIC_LEADERBOARD_PRUNE_INTERVAL) {
            store.entries.retain(|_, v| {
                now.saturating_duration_since(v.inserted_at) < PUBLIC_LEADERBOARD_CACHE_TTL
            });
        }
        if store.entries.len() >= PUBLIC_LEADERBOARD_CACHE_MAX_ENTRIES {
            let target_len = (PUBLIC_LEADERBOARD_CACHE_MAX_ENTRIES * 3) / 4;
            let to_evict = store.entries.len().saturating_sub(target_len).max(1);
            let mut oldest: Vec<(Instant, PublicLeaderboardCacheKey)> = store
                .entries
                .iter()
                .map(|e| (e.value().inserted_at, e.key().clone()))
                .collect();
            oldest.sort_by_key(|(ts, _)| *ts);
            for (_, evict_key) in oldest.into_iter().take(to_evict) {
                store.entries.remove(&evict_key);
            }
        }
    }

    store.entries.insert(
        key,
        CachedLeaderboardEntry {
            inserted_at: now,
            value,
        },
    );
}

/// Purge cached public leaderboard pages for `guild_id` in this `AppState` (called when settings
/// change so disabling or toggling a board takes effect immediately).
pub fn invalidate_public_leaderboard_cache_for_guild(state: &AppState, guild_id: u64) {
    let scope = state_cache_scope(state);
    leaderboard_cache()
        .entries
        .retain(|k, _| !k.matches_guild(scope, guild_id));
}

fn check_unauthenticated_leaderboard_rate_limit(
    state: &AppState,
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
) -> Result<(), ApiError> {
    let limiter = leaderboard_rate_limiter();
    let now = Instant::now();
    let scope = state_cache_scope(state);
    let client_key = extract_client_rate_limit_key(headers, peer_addr, &state.config);
    let bucket_key = (scope, client_key);

    if !limiter.buckets.contains_key(&bucket_key)
        && limiter.buckets.len() >= PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_KEYS
    {
        if should_prune(&limiter.last_prune, now, PUBLIC_LEADERBOARD_PRUNE_INTERVAL) {
            limiter.buckets.retain(|_, q| {
                q.back().is_some_and(|ts| {
                    now.saturating_duration_since(*ts) < PUBLIC_LEADERBOARD_RATE_LIMIT_WINDOW
                })
            });
        }
        if limiter.buckets.len() >= PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_KEYS {
            let target_len = (PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_KEYS * 3) / 4;
            let to_evict = limiter.buckets.len().saturating_sub(target_len).max(1);
            let mut candidates: Vec<(bool, Instant, (u64, String))> = limiter
                .buckets
                .iter()
                .map(|e| {
                    let q = e.value();
                    let last = q.back().copied().unwrap_or(now);
                    let active_offender = q.len() >= PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_REQUESTS;
                    (active_offender, last, e.key().clone())
                })
                .collect();
            candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (_, _, evict_key) in candidates.into_iter().take(to_evict) {
                limiter.buckets.remove(&evict_key);
            }
        }
    }

    let mut entry = limiter.buckets.entry(bucket_key).or_default();
    while entry.front().is_some_and(|ts| {
        now.saturating_duration_since(*ts) >= PUBLIC_LEADERBOARD_RATE_LIMIT_WINDOW
    }) {
        entry.pop_front();
    }
    if entry.len() >= PUBLIC_LEADERBOARD_RATE_LIMIT_MAX_REQUESTS {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many public leaderboard requests from your IP. Please try again in a minute.",
        ));
    }
    entry.push_back(now);
    Ok(())
}

/// Resolve peer guild IDs and ALL privacy scope keys that must suppress a member from the public
/// Tomato leaderboard (`COMM-01`).
///
/// When a Community Network shares the Tomato economy (`share_tomato_economy = true`) while
/// keeping privacy preferences per-guild (`share_privacy_preferences = false`), a member who
/// opted out of `game_participation` in Guild B (stored under `guild:<B>`) must be excluded
/// everywhere the shared Tomato ledger is publicly displayed — including Guild A's leaderboard.
async fn resolve_tomato_network_privacy_scopes(
    state: &AppState,
    gid: u64,
    gcfg: &db::guilds::ResolvedGuildConfig,
) -> Result<(Vec<u64>, Vec<String>), ApiError> {
    let peer_gids: Vec<u64> = if gcfg.share_tomato_economy
        && let Some(nid) = gcfg.network_id
    {
        db::networks::list_network_guild_ids(&state.pool, nid)
            .await
            .map_err(|err| internal_db_error("resolve_leaderboard_peers", err))?
    } else {
        Vec::new()
    };

    let mut scopes: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_unique = |scope: String| {
        if seen.insert(scope.clone()) {
            scopes.push(scope);
        }
    };

    push_unique(gcfg.privacy_scope_key.clone());
    if gcfg.share_tomato_economy && !gcfg.share_privacy_preferences {
        if let Some(nid) = gcfg.network_id {
            push_unique(db::networks::network_scope_key(nid));
        }
        push_unique(db::networks::guild_scope_key(gid));
        for &pgid in &peer_gids {
            push_unique(db::networks::guild_scope_key(pgid));
        }
    }

    Ok((peer_gids, scopes))
}

fn attach_public_cache_headers(mut resp: Response, private: bool) -> Response {
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Cookie, X-WLM-Guild-Id"),
    );
    let cc = if private {
        HeaderValue::from_static("private, no-store")
    } else {
        HeaderValue::from_static("public, max-age=30")
    };
    resp.headers_mut().insert(header::CACHE_CONTROL, cc);
    resp
}

fn guild_icon_url(guild_id: u64, icon_hash: Option<&str>) -> Option<String> {
    let hash = icon_hash.map(str::trim).filter(|s| !s.is_empty())?;
    let ext = if hash.starts_with("a_") { "gif" } else { "png" };
    Some(format!(
        "https://cdn.discordapp.com/icons/{guild_id}/{hash}.{ext}?size=128"
    ))
}

fn parse_public_tomato_category(
    raw: Option<&str>,
) -> (&'static str, TomatoStatField, &'static str) {
    match raw
        .map(str::trim)
        .unwrap_or("thrown")
        .to_ascii_lowercase()
        .as_str()
    {
        "landed" => ("landed", TomatoStatField::TomatoesLanded, "landed"),
        "dodged" => ("dodged", TomatoStatField::TomatoesDodged, "dodged"),
        "times_hit" | "hit" => ("times_hit", TomatoStatField::TimesHit, "hits"),
        "coins" => ("coins", TomatoStatField::Coins, "coins"),
        "perfect_catches" | "catches" => (
            "perfect_catches",
            TomatoStatField::PerfectCatches,
            "catches",
        ),
        "best_hit_streak" | "streak" => {
            ("best_hit_streak", TomatoStatField::BestHitStreak, "streak")
        }
        "duels_won" | "duels" => ("duels_won", TomatoStatField::DuelsWon, "wins"),
        "fastest_reflex" | "reflex" => ("fastest_reflex", TomatoStatField::FastestReflex, "ms"),
        "basil_given" | "basil" => ("basil_given", TomatoStatField::BasilGiven, "basil"),
        "caprese_plated" | "caprese" => {
            ("caprese_plated", TomatoStatField::CapresePlated, "caprese")
        }
        _ => ("thrown", TomatoStatField::TomatoesThrown, "thrown"),
    }
}

/// Strip any avatar URL that exposes a Discord user snowflake (such as
/// `cdn.discordapp.com/avatars/<USER_ID>/...` or `.../guilds/.../users/<USER_ID>/...`).
/// Only snowflake-free URLs (e.g. `cdn.discordapp.com/embed/avatars/<n>.png`) may pass through
/// to unauthenticated public leaderboard DTOs; `PublicLeaderboard.jsx` renders crisp initial
/// `AvatarBadge`s whenever `avatar_url` is `None`.
fn sanitize_public_avatar_url(raw: Option<&str>, user_id: u64) -> Option<String> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty())?;
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }

    let mut digit_run = 0usize;
    for b in trimmed.bytes() {
        if b.is_ascii_digit() {
            digit_run += 1;
            if digit_run >= 15 {
                return None;
            }
        } else {
            digit_run = 0;
        }
    }

    let uid_str = user_id.to_string();
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|seg| !seg.is_empty()).collect())
        .unwrap_or_default();

    let mut prev = "";
    for &seg in &segments {
        let lower = seg.to_ascii_lowercase();
        if lower == "users"
            || lower == "banners"
            || (lower == "avatars" && !prev.eq_ignore_ascii_case("embed"))
        {
            return None;
        }
        if user_id > 0 && seg == uid_str {
            return None;
        }
        prev = seg;
    }

    Some(trimmed.to_string())
}

/// Resolve display name and avatar URL for public leaderboard rows WITHOUT EVER leaking a raw
/// Discord snowflake ID. Falls back strictly to `("Community Member", None)`.
async fn resolve_public_member_identities(
    state: &AppState,
    guild_id: u64,
    peer_guild_ids: &[u64],
    user_ids: &HashSet<u64>,
) -> HashMap<u64, (String, Option<String>)> {
    let mut out: HashMap<u64, (String, Option<String>)> = HashMap::with_capacity(user_ids.len());
    if user_ids.is_empty() {
        return out;
    }

    if let Some(handle) = state.discord_handle().await {
        if let Some(guild) = handle.cache.guild(GuildId::new(guild_id)) {
            for &uid in user_ids {
                if let Some(member) = guild.members.get(&UserId::new(uid)) {
                    out.insert(
                        uid,
                        (
                            member.display_name().to_string(),
                            sanitize_public_avatar_url(Some(&member.face()), uid),
                        ),
                    );
                }
            }
        }
        // For shared Community Network Tomato boards, check peer guild caches for any unresolved IDs.
        if out.len() < user_ids.len() {
            for &peer_gid in peer_guild_ids {
                if peer_gid == guild_id {
                    continue;
                }
                if let Some(peer_guild) = handle.cache.guild(GuildId::new(peer_gid)) {
                    for &uid in user_ids {
                        if !out.contains_key(&uid)
                            && let Some(member) = peer_guild.members.get(&UserId::new(uid))
                        {
                            out.insert(
                                uid,
                                (
                                    member.display_name().to_string(),
                                    sanitize_public_avatar_url(Some(&member.face()), uid),
                                ),
                            );
                        }
                    }
                }
            }
        }
    }

    // Saving an optional community profile does not authorize publishing
    // its name or avatar. The caller uses "Community Member" on cache misses.
    out
}

#[derive(Debug, Serialize)]
pub struct PublicLeaderboardGuildDto {
    pub guild_id: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub is_primary: bool,
    pub network_name: Option<String>,
    pub show_xp: bool,
    pub show_tomato: bool,
    pub share_tomato_economy: bool,
}

#[derive(Debug, Serialize)]
pub struct PublicLeaderboardGuildsResponse {
    pub guilds: Vec<PublicLeaderboardGuildDto>,
    pub primary_guild_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicLeaderboardMetaResponse {
    pub guild_id: String,
    pub guild_name: String,
    pub icon_url: Option<String>,
    pub enabled: bool,
    pub show_xp: bool,
    pub show_tomato: bool,
    pub tomato_scope_shared: bool,
    pub network_name: Option<String>,
    pub xp_ranked_count: i64,
    pub tomato_ranked_count: i64,
    pub signed_in: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct PublicXpLeaderboardQuery {
    pub window: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicXpLeaderDto {
    pub rank: usize,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub level: i64,
    pub total_xp: i64,
    pub period_xp: i64,
    pub xp_into_level: i64,
    pub xp_for_next_level: i64,
    pub is_self: bool,
}

#[derive(Debug, Serialize)]
pub struct PublicXpMyStandingDto {
    pub rank: i64,
    pub period_xp: i64,
    pub total_xp: i64,
    pub level: i64,
}

#[derive(Debug, Serialize)]
pub struct PublicXpLeaderboardResponse {
    pub guild_id: String,
    pub window: String,
    pub total_ranked: i64,
    pub limit: i64,
    pub offset: i64,
    pub entries: Vec<PublicXpLeaderDto>,
    pub my_standing: Option<PublicXpMyStandingDto>,
    pub my_opted_out: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct PublicTomatoLeaderboardQuery {
    pub category: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicTomatoLeaderDto {
    pub rank: usize,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub title: &'static str,
    pub metric_value: i64,
    pub metric_unit: &'static str,
    pub thrown: i64,
    pub landed: i64,
    pub dodged: i64,
    pub times_hit: i64,
    pub coins: i64,
    pub perfect_catches: i64,
    pub best_hit_streak: i64,
    pub duels_won: i64,
    pub duels_lost: i64,
    pub fastest_dodge_ms: Option<i64>,
    pub basil_given: i64,
    pub caprese_plated: i64,
    pub is_self: bool,
}

#[derive(Debug, Serialize)]
pub struct PublicTomatoMyStandingDto {
    pub rank: i64,
    pub metric_value: i64,
    pub metric_unit: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PublicTomatoLeaderboardResponse {
    pub guild_id: String,
    pub category: String,
    pub tomato_scope_shared: bool,
    pub network_name: Option<String>,
    pub total_ranked: i64,
    pub limit: i64,
    pub offset: i64,
    pub entries: Vec<PublicTomatoLeaderDto>,
    pub my_standing: Option<PublicTomatoMyStandingDto>,
    pub my_opted_out: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePublicLeaderboardSettingsRequest {
    pub enabled: bool,
    pub show_xp: bool,
    pub show_tomato: bool,
}

/// Unauthenticated list of active servers that opted into Public Web Leaderboards.
pub async fn list_public_leaderboard_guilds(
    headers: HeaderMap,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    if member.is_none() {
        check_unauthenticated_leaderboard_rate_limit(&state, &headers, peer_addr)?;
    }
    let active_ids: HashSet<u64> = state.active_guild_ids().await.into_iter().collect();
    let primary_gid = state.primary_guild_id().await;
    let enabled_rows = db::xp_ledger::list_public_leaderboard_enabled_settings(&state.pool)
        .await
        .map_err(|err| internal_db_error("list_public_leaderboard_enabled_settings", err))?;
    let handle = state.discord_handle().await;

    let mut guilds = Vec::new();
    for row in enabled_rows {
        let Some(gid) = from_db_id(row.guild_id).map(|n| n.get()) else {
            continue;
        };
        if !state.is_guild_allowed(gid) || (!active_ids.is_empty() && !active_ids.contains(&gid)) {
            continue;
        }
        let gcfg = state.guild_config(gid).await;
        let (live_name, live_icon) = handle
            .as_ref()
            .and_then(|h| {
                h.cache
                    .guild(GuildId::new(gid))
                    .map(|g| (Some(g.name.to_string()), g.icon_url()))
            })
            .unwrap_or((None, None));
        let name = live_name
            .or_else(|| gcfg.guild_name.clone())
            .unwrap_or_else(|| "Community Server".to_string());
        let icon_url = live_icon.or_else(|| guild_icon_url(gid, gcfg.icon_hash.as_deref()));

        guilds.push(PublicLeaderboardGuildDto {
            guild_id: gid.to_string(),
            name,
            icon_url,
            is_primary: gcfg.is_primary || primary_gid == Some(gid),
            network_name: gcfg.network_name.clone(),
            show_xp: row.show_xp,
            show_tomato: row.show_tomato,
            share_tomato_economy: gcfg.share_tomato_economy,
        });
    }

    guilds.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.name.cmp(&b.name))
    });
    let payload = PublicLeaderboardGuildsResponse {
        guilds,
        primary_guild_id: primary_gid.map(|g| g.to_string()),
    };
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        false,
    ))
}

pub async fn get_public_leaderboard_meta(
    headers: HeaderMap,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    if member.is_none() {
        check_unauthenticated_leaderboard_rate_limit(&state, &headers, peer_addr)?;
    }
    let settings = db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))?;
    let signed_in = member.is_some();

    // When public leaderboards are disabled, return minimal metadata without disclosing
    // private server name, icon, network membership, or economy-sharing configuration.
    if !settings.enabled {
        let payload = PublicLeaderboardMetaResponse {
            guild_id: gid.to_string(),
            guild_name: "Community Server".to_string(),
            icon_url: None,
            enabled: false,
            show_xp: false,
            show_tomato: false,
            tomato_scope_shared: false,
            network_name: None,
            xp_ranked_count: 0,
            tomato_ranked_count: 0,
            signed_in,
        };
        return Ok(attach_public_cache_headers(
            Json(payload).into_response(),
            signed_in,
        ));
    }

    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("resolve_leaderboard_scopes", err))?;
    let handle = state.discord_handle().await;
    let (live_name, live_icon) = handle
        .as_ref()
        .and_then(|h| {
            h.cache
                .guild(GuildId::new(gid))
                .map(|g| (Some(g.name.to_string()), g.icon_url()))
        })
        .unwrap_or((None, None));
    let guild_name = live_name
        .or_else(|| gcfg.guild_name.clone())
        .unwrap_or_else(|| "Community Server".to_string());
    let icon_url = live_icon.or_else(|| guild_icon_url(gid, gcfg.icon_hash.as_deref()));

    let now = Utc::now();
    let xp_ranked_count = if settings.show_xp {
        db::xp_ledger::count_public_ranked_users_window(
            &state.pool,
            gid,
            &gcfg.privacy_scope_key,
            XpLeaderboardWindow::AllTime,
            now,
        )
        .await
        .unwrap_or(0)
    } else {
        0
    };
    let tomato_ranked_count = if settings.show_tomato {
        let (_, tomato_privacy_scopes) =
            resolve_tomato_network_privacy_scopes(&state, gid, &gcfg).await?;
        db::tomato::count_public_leaderboard_players_for_scopes(
            &state.pool,
            &gcfg.tomato_scope_key,
            &tomato_privacy_scopes,
            TomatoStatField::TomatoesThrown,
        )
        .await
        .unwrap_or(0)
    } else {
        0
    };

    let payload = PublicLeaderboardMetaResponse {
        guild_id: gid.to_string(),
        guild_name,
        icon_url,
        enabled: settings.enabled,
        show_xp: settings.show_xp,
        show_tomato: settings.show_tomato,
        tomato_scope_shared: gcfg.share_tomato_economy,
        network_name: gcfg.network_name.clone(),
        xp_ranked_count,
        tomato_ranked_count,
        signed_in,
    };
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        signed_in,
    ))
}

pub async fn get_public_xp_leaderboard(
    headers: HeaderMap,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
    Query(query): Query<PublicXpLeaderboardQuery>,
) -> Result<Response, ApiError> {
    if member.is_none() {
        check_unauthenticated_leaderboard_rate_limit(&state, &headers, peer_addr)?;
    }

    let settings = db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))?;
    if !settings.enabled || !settings.show_xp {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "leaderboard_disabled",
            "Public XP leaderboards are not enabled for this server.",
        ));
    }

    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("resolve_leaderboard_scopes", err))?;
    let window = XpLeaderboardWindow::from_raw(query.window.as_deref());
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);
    let now = Utc::now();

    let cache_key = PublicLeaderboardCacheKey::Xp {
        state_scope: state_cache_scope(&state),
        guild_id: gid,
        privacy_scope: gcfg.privacy_scope_key.clone(),
        window: window.as_str(),
        limit,
        offset,
    };

    let (total_ranked, cached_entries) = match get_cached_leaderboard(
        &state,
        &cache_key,
        std::slice::from_ref(&gcfg.privacy_scope_key),
    )
    .await?
    {
        Some(PublicLeaderboardCacheValue::Xp {
            total_ranked,
            entries,
        }) => (total_ranked, entries),
        _ => {
            let rows = db::xp_ledger::get_public_leaderboard_window(
                &state.pool,
                gid,
                &gcfg.privacy_scope_key,
                window,
                limit,
                offset,
                now,
            )
            .await
            .map_err(|err| internal_db_error("get_public_leaderboard_window", err))?;
            let total_ranked = db::xp_ledger::count_public_ranked_users_window(
                &state.pool,
                gid,
                &gcfg.privacy_scope_key,
                window,
                now,
            )
            .await
            .map_err(|err| internal_db_error("count_public_ranked_users_window", err))?;

            let user_ids: HashSet<u64> = rows
                .iter()
                .filter_map(|r| from_db_id(r.user_id).map(|n| n.get()))
                .collect();
            let identities = resolve_public_member_identities(&state, gid, &[], &user_ids).await;

            let entries: Vec<(u64, PublicXpLeaderDto)> = rows
                .into_iter()
                .enumerate()
                .map(|(i, row)| {
                    let uid = from_db_id(row.user_id).map(|n| n.get()).unwrap_or(0);
                    let (display_name, avatar_url) = identities
                        .get(&uid)
                        .cloned()
                        .unwrap_or_else(|| ("Community Member".to_string(), None));
                    let (level, xp_into_level, xp_for_next_level) =
                        db::levels::level_progress(row.total_xp);
                    (
                        uid,
                        PublicXpLeaderDto {
                            rank: (offset as usize).saturating_add(i).saturating_add(1),
                            display_name,
                            avatar_url,
                            level,
                            total_xp: row.total_xp,
                            period_xp: row.period_xp,
                            xp_into_level,
                            xp_for_next_level,
                            is_self: false,
                        },
                    )
                })
                .collect();

            insert_cached_leaderboard(
                cache_key,
                PublicLeaderboardCacheValue::Xp {
                    total_ranked,
                    entries: entries.clone(),
                },
            );
            (total_ranked, entries)
        }
    };

    let caller_uid = member
        .as_ref()
        .and_then(|m| m.user_id.parse::<u64>().ok())
        .filter(|&id| id > 0);

    // Personalize `is_self` per caller without ever storing caller-specific state in the cache.
    let entries: Vec<PublicXpLeaderDto> = cached_entries
        .into_iter()
        .map(|(uid, mut dto)| {
            dto.is_self = caller_uid.is_some() && caller_uid == Some(uid);
            dto
        })
        .collect();

    let mut my_opted_out = false;
    let my_standing = if let Some(uid) = caller_uid {
        if state.is_privacy_restricted(gid, uid, "xp_tracking").await {
            my_opted_out = true;
            None
        } else if let Ok(Some((rank, period_xp))) = db::xp_ledger::get_public_user_rank_window(
            &state.pool,
            uid,
            gid,
            &gcfg.privacy_scope_key,
            window,
            now,
        )
        .await
        {
            let total_xp = db::levels::get_user(&state.pool, uid, gid)
                .await
                .ok()
                .flatten()
                .map(|u| u.xp)
                .unwrap_or(period_xp);
            let (level, _, _) = db::levels::level_progress(total_xp);
            Some(PublicXpMyStandingDto {
                rank,
                period_xp,
                total_xp,
                level,
            })
        } else {
            None
        }
    } else {
        None
    };

    let payload = PublicXpLeaderboardResponse {
        guild_id: gid.to_string(),
        window: window.as_str().to_string(),
        total_ranked,
        limit,
        offset,
        entries,
        my_standing,
        my_opted_out,
    };
    // A browser or proxy cannot recheck the live privacy state.
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        true,
    ))
}

pub async fn get_public_tomato_leaderboard(
    headers: HeaderMap,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
    Query(query): Query<PublicTomatoLeaderboardQuery>,
) -> Result<Response, ApiError> {
    if member.is_none() {
        check_unauthenticated_leaderboard_rate_limit(&state, &headers, peer_addr)?;
    }

    let settings = db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))?;
    if !settings.enabled || !settings.show_tomato {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "leaderboard_disabled",
            "Public Tomato leaderboards are not enabled for this server.",
        ));
    }

    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("resolve_leaderboard_scopes", err))?;
    let (cat_key, field, unit) = parse_public_tomato_category(query.category.as_deref());
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);

    let (peer_gids, privacy_scopes) =
        resolve_tomato_network_privacy_scopes(&state, gid, &gcfg).await?;

    let cache_key = PublicLeaderboardCacheKey::Tomato {
        state_scope: state_cache_scope(&state),
        guild_id: gid,
        tomato_scope: gcfg.tomato_scope_key.clone(),
        privacy_scopes_hash: hash_scope_list(&privacy_scopes),
        category: cat_key,
        limit,
        offset,
    };

    let (tomato_scope_shared, network_name, total_ranked, cached_entries) =
        match get_cached_leaderboard(&state, &cache_key, &privacy_scopes).await? {
            Some(PublicLeaderboardCacheValue::Tomato {
                tomato_scope_shared,
                network_name,
                total_ranked,
                entries,
            }) => (tomato_scope_shared, network_name, total_ranked, entries),
            _ => {
                let rows = db::tomato::get_public_leaderboard_page_for_scopes(
                    &state.pool,
                    &gcfg.tomato_scope_key,
                    &privacy_scopes,
                    field,
                    limit,
                    offset,
                )
                .await
                .map_err(|err| internal_db_error("get_public_tomato_leaderboard", err))?;
                let total_ranked = db::tomato::count_public_leaderboard_players_for_scopes(
                    &state.pool,
                    &gcfg.tomato_scope_key,
                    &privacy_scopes,
                    field,
                )
                .await
                .map_err(|err| internal_db_error("count_public_tomato_players", err))?;

                let user_ids: HashSet<u64> = rows
                    .iter()
                    .filter_map(|r| from_db_id(r.user_id).map(|n| n.get()))
                    .collect();
                let identities =
                    resolve_public_member_identities(&state, gid, &peer_gids, &user_ids).await;

                let entries: Vec<(u64, PublicTomatoLeaderDto)> = rows
                    .into_iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let uid = from_db_id(row.user_id).map(|n| n.get()).unwrap_or(0);
                        let (display_name, avatar_url) = identities
                            .get(&uid)
                            .cloned()
                            .unwrap_or_else(|| ("Community Member".to_string(), None));
                        let title = player_title(&row);
                        let metric_value = field.value_of(&row);
                        (
                            uid,
                            PublicTomatoLeaderDto {
                                rank: (offset as usize).saturating_add(i).saturating_add(1),
                                display_name,
                                avatar_url,
                                title,
                                metric_value,
                                metric_unit: unit,
                                thrown: row.tomatoes_thrown,
                                landed: row.tomatoes_landed,
                                dodged: row.tomatoes_dodged,
                                times_hit: row.times_hit,
                                coins: row.coins,
                                perfect_catches: row.perfect_catches,
                                best_hit_streak: row.best_hit_streak,
                                duels_won: row.duels_won,
                                duels_lost: row.duels_lost,
                                fastest_dodge_ms: row.fastest_dodge_ms,
                                basil_given: row.basil_given,
                                caprese_plated: row.caprese_plated,
                                is_self: false,
                            },
                        )
                    })
                    .collect();

                let tomato_scope_shared = gcfg.share_tomato_economy;
                let network_name = gcfg
                    .share_tomato_economy
                    .then_some(gcfg.network_name.clone())
                    .flatten();

                insert_cached_leaderboard(
                    cache_key,
                    PublicLeaderboardCacheValue::Tomato {
                        tomato_scope_shared,
                        network_name: network_name.clone(),
                        total_ranked,
                        entries: entries.clone(),
                    },
                );
                (tomato_scope_shared, network_name, total_ranked, entries)
            }
        };

    let caller_uid = member
        .as_ref()
        .and_then(|m| m.user_id.parse::<u64>().ok())
        .filter(|&id| id > 0);

    // Personalize `is_self` per caller without ever storing caller-specific state in the cache.
    let entries: Vec<PublicTomatoLeaderDto> = cached_entries
        .into_iter()
        .map(|(uid, mut dto)| {
            dto.is_self = caller_uid.is_some() && caller_uid == Some(uid);
            dto
        })
        .collect();

    let mut my_opted_out = false;
    let my_standing = if let Some(uid) = caller_uid {
        let privacy_opt = db::tomato::is_game_participation_restricted_any_scope(
            &state.pool,
            &privacy_scopes,
            uid,
        )
        .await
        .map_err(|err| internal_db_error("check_game_participation", err))?;
        let game_opt = db::tomato::get_stats(&state.pool, &gcfg.tomato_scope_key, uid)
            .await
            .map_err(|err| internal_db_error("check_tomato_opt_out", err))?
            .is_some_and(|s| s.opted_out);
        if privacy_opt || game_opt {
            my_opted_out = true;
            None
        } else {
            db::tomato::get_public_user_rank_for_scopes(
                &state.pool,
                &gcfg.tomato_scope_key,
                &privacy_scopes,
                uid,
                field,
            )
            .await
            .ok()
            .flatten()
            .map(|(rank, metric_value)| PublicTomatoMyStandingDto {
                rank,
                metric_value,
                metric_unit: unit,
            })
        }
    } else {
        None
    };

    let payload = PublicTomatoLeaderboardResponse {
        guild_id: gid.to_string(),
        category: cat_key.to_string(),
        tomato_scope_shared,
        network_name,
        total_ranked,
        limit,
        offset,
        entries,
        my_standing,
        my_opted_out,
    };
    // A browser or proxy cannot recheck the live privacy state.
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        true,
    ))
}

// ── Admin Public Leaderboard Settings (Staff Tier 2) ────────────────────────

pub async fn get_public_leaderboard_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<PublicLeaderboardSettingsRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let row = db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))?;
    Ok(Json(row))
}

pub async fn update_public_leaderboard_settings_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdatePublicLeaderboardSettingsRequest>,
) -> Result<Json<PublicLeaderboardSettingsRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let row = db::xp_ledger::upsert_public_leaderboard_settings(
        &state.pool,
        gid,
        payload.enabled,
        payload.show_xp,
        payload.show_tomato,
    )
    .await
    .map_err(|err| internal_db_error("upsert_public_leaderboard_settings", err))?;
    invalidate_public_leaderboard_cache_for_guild(&state, gid);
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Config,
            "config.public_leaderboard_updated",
            format!(
                "Updated public leaderboard settings (enabled={})",
                row.enabled
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            gid,
            "Public Leaderboards",
        )
        .details(serde_json::json!({
            "enabled": row.enabled,
            "show_xp": row.show_xp,
            "show_tomato": row.show_tomato,
        })),
    )
    .await;
    Ok(Json(row))
}

#[cfg(test)]
mod tests {
    use super::sanitize_public_avatar_url;

    #[test]
    fn sanitize_public_avatar_url_strips_all_discord_user_snowflakes() {
        let uid = 990_000_000_000_000_001u64;
        assert_eq!(
            sanitize_public_avatar_url(
                Some("https://cdn.discordapp.com/avatars/990000000000000001/abc123.png"),
                uid
            ),
            None
        );
        assert_eq!(
            sanitize_public_avatar_url(
                Some(
                    "https://cdn.discordapp.com/guilds/111111111111111111/users/990000000000000001/avatars/abc123.webp"
                ),
                uid
            ),
            None
        );
        assert_eq!(
            sanitize_public_avatar_url(
                Some("https://media.discordapp.net/avatars/42/hash.png"),
                42
            ),
            None
        );
        assert_eq!(
            sanitize_public_avatar_url(
                Some("https://cdn.discordapp.com/banners/990000000000000001/banner.png"),
                uid
            ),
            None
        );
        assert_eq!(
            sanitize_public_avatar_url(Some("https://cdn.discordapp.com/embed/avatars/3.png"), uid),
            Some("https://cdn.discordapp.com/embed/avatars/3.png".to_string())
        );
    }
}
