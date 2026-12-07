use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, UserId};

use crate::api::auth::{AdminAuth, ApiError, OptionalMemberAuth, RequiredGuild};
use crate::bot::tomato_game::flavor::player_title;
use crate::db;
use crate::db::tomato::TomatoStatField;
use crate::db::xp_ledger::{PublicLeaderboardSettingsRow, XpLeaderboardWindow};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::internal_db_error;

fn attach_public_cache_headers(mut resp: Response, is_authenticated: bool) -> Response {
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static("Cookie, X-WLM-Guild-Id"),
    );
    let cc = if is_authenticated {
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

    // Enrich remaining uncached users from opt-in `member_profiles` (never raw IDs).
    let missing: Vec<i64> = user_ids
        .iter()
        .copied()
        .filter(|uid| !out.contains_key(uid))
        .map(|uid| uid as i64)
        .collect();
    if !missing.is_empty() {
        let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT user_id, display_name, avatar_url
             FROM member_profiles
             WHERE guild_id = $1 AND user_id = ANY($2)",
        )
        .bind(guild_id as i64)
        .bind(&missing)
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
        for (uid_raw, name, avatar) in rows {
            if let Some(uid) = from_db_id(uid_raw).map(|n| n.get()) {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    let safe_avatar = sanitize_public_avatar_url(avatar.as_deref(), uid);
                    out.entry(uid).or_insert((trimmed.to_string(), safe_avatar));
                }
            }
        }
    }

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

#[derive(Debug, Serialize)]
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

#[derive(Debug, Serialize)]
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
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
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
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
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

    let gcfg = state.guild_config(gid).await;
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
        db::tomato::count_public_leaderboard_players(
            &state.pool,
            &gcfg.tomato_scope_key,
            &gcfg.privacy_scope_key,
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
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
    Query(query): Query<PublicXpLeaderboardQuery>,
) -> Result<Response, ApiError> {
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

    let gcfg = state.guild_config(gid).await;
    let window = XpLeaderboardWindow::from_raw(query.window.as_deref());
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);
    let now = Utc::now();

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

    let caller_uid = member
        .as_ref()
        .and_then(|m| m.user_id.parse::<u64>().ok())
        .filter(|&id| id > 0);
    let user_ids: HashSet<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.user_id).map(|n| n.get()))
        .collect();
    let identities = resolve_public_member_identities(&state, gid, &[], &user_ids).await;

    let entries: Vec<PublicXpLeaderDto> = rows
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
            PublicXpLeaderDto {
                rank: (offset as usize).saturating_add(i).saturating_add(1),
                display_name,
                avatar_url,
                level,
                total_xp: row.total_xp,
                period_xp: row.period_xp,
                xp_into_level,
                xp_for_next_level,
                is_self: caller_uid.is_some() && caller_uid == Some(uid),
            }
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
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        member.is_some(),
    ))
}

pub async fn get_public_tomato_leaderboard(
    RequiredGuild(gid): RequiredGuild,
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
    Query(query): Query<PublicTomatoLeaderboardQuery>,
) -> Result<Response, ApiError> {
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

    let gcfg = state.guild_config(gid).await;
    let (cat_key, field, unit) = parse_public_tomato_category(query.category.as_deref());
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);

    let rows = db::tomato::get_public_leaderboard_page(
        &state.pool,
        &gcfg.tomato_scope_key,
        &gcfg.privacy_scope_key,
        field,
        limit,
        offset,
    )
    .await
    .map_err(|err| internal_db_error("get_public_tomato_leaderboard", err))?;
    let total_ranked = db::tomato::count_public_leaderboard_players(
        &state.pool,
        &gcfg.tomato_scope_key,
        &gcfg.privacy_scope_key,
        field,
    )
    .await
    .map_err(|err| internal_db_error("count_public_tomato_players", err))?;

    let peer_gids: Vec<u64> = if gcfg.share_tomato_economy
        && let Some(nid) = gcfg.network_id
    {
        db::networks::list_network_guild_ids(&state.pool, nid)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let caller_uid = member
        .as_ref()
        .and_then(|m| m.user_id.parse::<u64>().ok())
        .filter(|&id| id > 0);
    let user_ids: HashSet<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.user_id).map(|n| n.get()))
        .collect();
    let identities = resolve_public_member_identities(&state, gid, &peer_gids, &user_ids).await;

    let entries: Vec<PublicTomatoLeaderDto> = rows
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
                is_self: caller_uid.is_some() && caller_uid == Some(uid),
            }
        })
        .collect();

    let mut my_opted_out = false;
    let my_standing = if let Some(uid) = caller_uid {
        let privacy_opt = state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await;
        let game_opt = db::tomato::get_stats(&state.pool, &gcfg.tomato_scope_key, uid)
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out);
        if privacy_opt || game_opt {
            my_opted_out = true;
            None
        } else {
            db::tomato::get_public_user_rank(
                &state.pool,
                &gcfg.tomato_scope_key,
                &gcfg.privacy_scope_key,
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
        tomato_scope_shared: gcfg.share_tomato_economy,
        network_name: gcfg
            .share_tomato_economy
            .then_some(gcfg.network_name.clone())
            .flatten(),
        total_ranked,
        limit,
        offset,
        entries,
        my_standing,
        my_opted_out,
    };
    Ok(attach_public_cache_headers(
        Json(payload).into_response(),
        member.is_some(),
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
