use std::collections::HashSet;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use crate::api::auth::{ApiError, StaffAuth};
use crate::db;
use crate::db::tomato::{TomatoEconomySummary, TomatoStatField};
use crate::state::AppState;

use super::entities::resolve_guild_entities;
use super::internal_db_error;

#[derive(Debug, Deserialize, Default)]
pub struct CommunityQuery {
    pub xp_limit: Option<i64>,
    pub xp_offset: Option<i64>,
    pub tomato_limit: Option<i64>,
    pub tomato_offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct LevelLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub level: i64,
    pub xp: i64,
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
}

#[derive(Debug, Serialize)]
pub struct CommunityStatsResponse {
    pub total_ranked_users: i64,
    pub xp_leaderboard: Vec<LevelLeaderDto>,
    pub tomato_economy: TomatoEconomySummary,
    pub top_throwers: Vec<TomatoLeaderDto>,
    pub top_dodgers: Vec<TomatoLeaderDto>,
    pub top_coins: Vec<TomatoLeaderDto>,
}

pub async fn get_community_stats(
    _auth: StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<CommunityQuery>,
) -> Result<Json<CommunityStatsResponse>, ApiError> {
    let xp_limit = query.xp_limit.unwrap_or(20).clamp(1, 100);
    let xp_offset = query.xp_offset.unwrap_or(0).clamp(0, 100_000);
    let tomato_limit = query.tomato_limit.unwrap_or(10).clamp(1, 100);
    let tomato_offset = query.tomato_offset.unwrap_or(0).clamp(0, 100_000);

    let (xp_rows, total_ranked_users) = if let Some(gid) = state.config.guild_id {
        let rows = db::levels::get_xp_leaderboard(&state.pool, gid, xp_limit, xp_offset)
            .await
            .map_err(|err| internal_db_error("get_xp_leaderboard", err))?;
        let total = db::levels::count_ranked_users(&state.pool, gid)
            .await
            .unwrap_or(rows.len() as i64);
        (rows, total)
    } else {
        (vec![], 0)
    };

    let tomato_economy = db::tomato::get_economy_summary(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_economy_summary", err))?;

    let throwers = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::TomatoesThrown,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_thrown", err))?;
    let dodgers = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::TomatoesDodged,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_dodged", err))?;
    let coins_board = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::Coins,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_coins", err))?;

    let needed_ids: HashSet<u64> = xp_rows
        .iter()
        .map(|r| r.user_id as u64)
        .chain(throwers.iter().map(|r| r.user_id as u64))
        .chain(dodgers.iter().map(|r| r.user_id as u64))
        .chain(coins_board.iter().map(|r| r.user_id as u64))
        .filter(|&id| id > 0)
        .collect();

    let entities = resolve_guild_entities(&state, &needed_ids, &HashSet::new()).await;

    let xp_leaderboard: Vec<LevelLeaderDto> = xp_rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let (level, into_level, needed) = db::levels::level_progress(row.xp);
            LevelLeaderDto {
                rank: (xp_offset as usize).saturating_add(i).saturating_add(1),
                user_id: row.user_id.to_string(),
                display_name: entities.user_name(row.user_id),
                avatar_url: entities.user_avatar(row.user_id),
                level,
                xp: row.xp,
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
            })
            .collect()
    };

    Ok(Json(CommunityStatsResponse {
        total_ranked_users,
        xp_leaderboard,
        tomato_economy,
        top_throwers: map_tomato(throwers),
        top_dodgers: map_tomato(dodgers),
        top_coins: map_tomato(coins_board),
    }))
}
