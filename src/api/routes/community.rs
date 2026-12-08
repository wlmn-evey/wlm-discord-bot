use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, StaffAuth};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::db;
use crate::db::levels::MAX_USER_XP;
use crate::db::tomato::{TomatoEconomySummary, TomatoStatField};
use crate::db::xp_ledger::{XpError, XpLeaderboardWindow};
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

use super::entities::resolve_guild_entities;
use super::flags::format_staff_actor;
use super::internal_db_error;

#[derive(Debug, Deserialize, Default)]
pub struct CommunityQuery {
    pub xp_limit: Option<i64>,
    pub xp_offset: Option<i64>,
    pub xp_window: Option<String>,
    pub tomato_limit: Option<i64>,
    pub tomato_offset: Option<i64>,
    pub tomato_category: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LevelLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub level: i64,
    pub xp: i64,
    pub period_xp: i64,
    pub xp_into_level: i64,
    pub xp_for_next_level: i64,
}

#[derive(Debug, Serialize)]
pub struct TomatoLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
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
}

#[derive(Debug, Serialize)]
pub struct CommunityStatsResponse {
    pub selected_xp_window: String,
    pub total_ranked_users: i64,
    pub xp_leaderboard: Vec<LevelLeaderDto>,
    pub tomato_economy: TomatoEconomySummary,
    pub tomato_scope_shared: bool,
    pub tomato_network_name: Option<String>,
    pub selected_tomato_category: String,
    pub selected_tomato_total: i64,
    pub selected_tomato_board: Vec<TomatoLeaderDto>,
    pub top_throwers: Vec<TomatoLeaderDto>,
    pub top_dodgers: Vec<TomatoLeaderDto>,
    pub top_coins: Vec<TomatoLeaderDto>,
}

#[derive(Debug, Deserialize)]
pub struct AdjustXpRequest {
    pub action: String,
    pub amount: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AdjustXpResponse {
    pub user_id: String,
    pub old_xp: i64,
    pub new_xp: i64,
    pub old_level: i64,
    pub new_level: i64,
    pub unlocked_rewards: Vec<String>,
}

fn parse_tomato_category(raw: Option<&str>) -> (&'static str, TomatoStatField) {
    match raw
        .map(str::trim)
        .unwrap_or("thrown")
        .to_ascii_lowercase()
        .as_str()
    {
        "landed" => ("landed", TomatoStatField::TomatoesLanded),
        "dodged" => ("dodged", TomatoStatField::TomatoesDodged),
        "times_hit" | "hit" => ("times_hit", TomatoStatField::TimesHit),
        "coins" => ("coins", TomatoStatField::Coins),
        "perfect_catches" | "catches" => ("perfect_catches", TomatoStatField::PerfectCatches),
        "best_hit_streak" | "streak" => ("best_hit_streak", TomatoStatField::BestHitStreak),
        "duels_won" | "duels" => ("duels_won", TomatoStatField::DuelsWon),
        "fastest_reflex" | "reflex" => ("fastest_reflex", TomatoStatField::FastestReflex),
        "basil_given" | "basil" => ("basil_given", TomatoStatField::BasilGiven),
        "caprese_plated" | "caprese" => ("caprese_plated", TomatoStatField::CapresePlated),
        _ => ("thrown", TomatoStatField::TomatoesThrown),
    }
}

pub async fn get_community_stats(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<CommunityQuery>,
) -> Result<Json<CommunityStatsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();

    let xp_limit = query.xp_limit.unwrap_or(20).clamp(1, 100);
    let xp_offset = query.xp_offset.unwrap_or(0).clamp(0, 100_000);
    let xp_window = XpLeaderboardWindow::from_raw(query.xp_window.as_deref());
    let now = Utc::now();
    let tomato_limit = query.tomato_limit.unwrap_or(10).clamp(1, 100);
    let tomato_offset = query.tomato_offset.unwrap_or(0).clamp(0, 100_000);
    let (selected_key, selected_field) = parse_tomato_category(query.tomato_category.as_deref());

    let xp_rows = db::xp_ledger::get_leaderboard_window(
        &state.pool,
        gid,
        xp_window,
        xp_limit,
        xp_offset,
        now,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_window", err))?;
    let total_ranked_users =
        db::xp_ledger::count_ranked_users_window(&state.pool, gid, xp_window, now)
            .await
            .unwrap_or(xp_rows.len() as i64);

    let tomato_economy = db::tomato::get_economy_summary(&state.pool, scope_key)
        .await
        .map_err(|err| internal_db_error("get_economy_summary", err))?;

    let selected_rows = db::tomato::get_leaderboard_page(
        &state.pool,
        scope_key,
        selected_field,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_selected", err))?;
    let selected_total =
        db::tomato::count_leaderboard_players(&state.pool, scope_key, selected_field)
            .await
            .unwrap_or(selected_rows.len() as i64);

    let throwers = db::tomato::get_leaderboard_page(
        &state.pool,
        scope_key,
        TomatoStatField::TomatoesThrown,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_thrown", err))?;
    let dodgers = db::tomato::get_leaderboard_page(
        &state.pool,
        scope_key,
        TomatoStatField::TomatoesDodged,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_dodged", err))?;
    let coins_board = db::tomato::get_leaderboard_page(
        &state.pool,
        scope_key,
        TomatoStatField::Coins,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_coins", err))?;

    let needed_ids: HashSet<u64> = xp_rows
        .iter()
        .map(|r| r.user_id as u64)
        .chain(selected_rows.iter().map(|r| r.user_id as u64))
        .chain(throwers.iter().map(|r| r.user_id as u64))
        .chain(dodgers.iter().map(|r| r.user_id as u64))
        .chain(coins_board.iter().map(|r| r.user_id as u64))
        .filter(|&id| id > 0)
        .collect();

    let entities = resolve_guild_entities(&state, gid, &needed_ids, &HashSet::new()).await;

    let xp_leaderboard: Vec<LevelLeaderDto> = xp_rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let (level, into_level, needed) = db::levels::level_progress(row.total_xp);
            LevelLeaderDto {
                rank: (xp_offset as usize).saturating_add(i).saturating_add(1),
                user_id: row.user_id.to_string(),
                display_name: entities.user_name(row.user_id),
                avatar_url: entities.user_avatar(row.user_id),
                level,
                xp: row.total_xp,
                period_xp: row.period_xp,
                xp_into_level: into_level,
                xp_for_next_level: needed,
            }
        })
        .collect();

    let map_tomato = |rows: Vec<db::tomato::TomatoStats>| -> Vec<TomatoLeaderDto> {
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| TomatoLeaderDto {
                rank: (tomato_offset as usize).saturating_add(i).saturating_add(1),
                user_id: row.user_id.to_string(),
                display_name: entities.user_name(row.user_id),
                avatar_url: entities.user_avatar(row.user_id),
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
            })
            .collect()
    };

    Ok(Json(CommunityStatsResponse {
        selected_xp_window: xp_window.as_str().to_string(),
        total_ranked_users,
        xp_leaderboard,
        tomato_economy,
        tomato_scope_shared: gcfg.share_tomato_economy,
        tomato_network_name: gcfg
            .share_tomato_economy
            .then_some(gcfg.network_name.clone())
            .flatten(),
        selected_tomato_category: selected_key.to_string(),
        selected_tomato_total: selected_total,
        selected_tomato_board: map_tomato(selected_rows),
        top_throwers: map_tomato(throwers),
        top_dodgers: map_tomato(dodgers),
        top_coins: map_tomato(coins_board),
    }))
}

fn map_admin_xp_error(context: &str, err: XpError) -> ApiError {
    match err {
        XpError::DailyCapExceeded { .. } => ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            err.to_string(),
        ),
        XpError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        XpError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        XpError::Database(msg) => internal_db_error(context, msg),
    }
}

/// Admin endpoint to add, set, or reset a member's server XP with full audit logging.
pub async fn adjust_member_xp(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<AdjustXpRequest>,
) -> Result<Json<AdjustXpResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;

    if let Some(handle) = state.discord_handle().await {
        let is_bot = handle
            .cache
            .guild(GuildId::new(gid))
            .and_then(|g| {
                g.members
                    .get(&serenity::UserId::new(uid_nz.get()))
                    .map(|m| m.user.bot())
            })
            .unwrap_or(false);
        if is_bot {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Bots do not earn XP or levels.",
            ));
        }
    }

    let safe_reason = normalize_reason(payload.reason.as_deref().unwrap_or(""), 200);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let now = Utc::now();
    let action = payload.action.trim().to_ascii_lowercase();
    let (adj, action_label) = match action.as_str() {
        "add" => {
            let amt = payload.amount.ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Provide an XP amount to add or subtract.",
                )
            })?;
            if amt == 0 || !(-1_000_000..=1_000_000).contains(&amt) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "XP adjustment must be non-zero and between -1,000,000 and 1,000,000.",
                ));
            }
            if amt > 0
                && state
                    .is_privacy_restricted(gid, uid_nz.get(), "xp_tracking")
                    .await
            {
                return Err(ApiError::with_code(
                    StatusCode::CONFLICT,
                    "privacy_restricted",
                    "This member has an active xp_tracking privacy restriction. Only XP reductions or resets are permitted.",
                ));
            }
            let adj = db::xp_ledger::admin_adjust_xp_audited(
                &state.pool,
                gid,
                uid_nz.get(),
                staff_uid,
                amt,
                &safe_reason,
                now,
            )
            .await
            .map_err(|err| map_admin_xp_error("admin_adjust_xp_audited", err))?;
            let label = if amt > 0 {
                format!("add +{amt}")
            } else {
                format!("remove {}", amt.abs())
            };
            (adj, label)
        }
        "set" => {
            let amt = payload.amount.ok_or_else(|| {
                ApiError::new(StatusCode::BAD_REQUEST, "Provide an exact total XP amount.")
            })?;
            if !(0..=MAX_USER_XP).contains(&amt) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Total XP must be between 0 and {MAX_USER_XP}."),
                ));
            }
            let current_xp = db::levels::get_user(&state.pool, uid_nz.get(), gid)
                .await
                .map_err(|err| internal_db_error("get_user_before_xp_set", err))?
                .map(|u| u.xp)
                .unwrap_or(0);
            if amt > current_xp
                && state
                    .is_privacy_restricted(gid, uid_nz.get(), "xp_tracking")
                    .await
            {
                return Err(ApiError::with_code(
                    StatusCode::CONFLICT,
                    "privacy_restricted",
                    "This member has an active xp_tracking privacy restriction. Only XP reductions or resets are permitted.",
                ));
            }
            let adj = db::xp_ledger::admin_set_xp_audited(
                &state.pool,
                gid,
                uid_nz.get(),
                staff_uid,
                amt,
                &safe_reason,
                now,
            )
            .await
            .map_err(|err| map_admin_xp_error("admin_set_xp_audited", err))?;
            (adj, format!("set to {amt}"))
        }
        "reset" => {
            let adj = db::xp_ledger::admin_reset_user_xp_audited(
                &state.pool,
                gid,
                uid_nz.get(),
                staff_uid,
                &safe_reason,
                now,
            )
            .await
            .map_err(|err| map_admin_xp_error("admin_reset_user_xp_audited", err))?;
            (adj, "reset to 0".to_string())
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "action must be 'add', 'set', or 'reset'.",
            ));
        }
    };

    let discord_handle = state.discord_handle().await;
    let unlocked_rewards = if adj.new_level > adj.old_level {
        if let Some(handle) = discord_handle.as_ref() {
            crate::bot::levels::grant_level_rewards_with_handles(
                &handle.http,
                &handle.cache,
                GuildId::new(gid),
                serenity::UserId::new(uid_nz.get()),
                adj.old_level,
                adj.new_level,
                &state,
            )
            .await
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let detail = format!(
        "{action_label} (Dashboard): {} XP (Lv {}) -> {} XP (Lv {}) | {safe_reason}",
        adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "xp_adjust",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &detail,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Xp,
            "xp.member_adjusted",
            format!(
                "Adjusted XP ({action_label}): {} -> {} XP",
                adj.old_xp, adj.new_xp
            ),
        )
        .target_member(uid_nz.get(), format!("User {}", uid_nz.get()))
        .details(serde_json::json!({
            "action": action,
            "old_xp": adj.old_xp,
            "new_xp": adj.new_xp,
            "old_level": adj.old_level,
            "new_level": adj.new_level,
            "unlocked_rewards": &unlocked_rewards,
            "reason": safe_reason,
        })),
    )
    .await;

    if let Some(handle) = discord_handle.as_ref() {
        let mut card = ModLogCard::new("✨ XP Adjusted (Dashboard)", Color::from_rgb(99, 102, 241))
            .field("Member", format!("<@{}>", uid_nz.get()))
            .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
            .field("Action", action_label)
            .field(
                "XP / Level",
                format!(
                    "`{} XP` (Lv {}) → **`{} XP`** (Lv {})",
                    adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
                ),
            );
        if !unlocked_rewards.is_empty() {
            card = card.field("Rewards Granted", unlocked_rewards.join("\n"));
        }
        card = card.block("Reason", &safe_reason);
        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
    }

    info!(
        user_id = uid_nz.get(),
        old_xp = adj.old_xp,
        new_xp = adj.new_xp,
        rewards_granted = unlocked_rewards.len(),
        by = %staff.username,
        "Adjusted member XP via dashboard"
    );

    Ok(Json(AdjustXpResponse {
        user_id: uid_nz.get().to_string(),
        old_xp: adj.old_xp,
        new_xp: adj.new_xp,
        old_level: adj.old_level,
        new_level: adj.new_level,
        unlocked_rewards,
    }))
}
