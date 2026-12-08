use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use chrono::Utc;
use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{Color, GuildId, UserId};
use tracing::info;

use super::audit_log::staff_audit_entry;
use super::flags::format_staff_actor;
use super::internal_db_error;
use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::levels::format_with_commas;
use crate::bot::moderation::{ModLogCard, send_mod_log_v2, send_tomato_gift_dm_v2};
use crate::bot::tomato_game::{
    SHOP_UMBRELLA_MAX, TomatoKind, apply_splatted_status, clear_splatted_across_tomato_network,
    clear_splatted_role_or_queue_retry, resolve_tomato_network_guild_ids, roll_unit,
};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::tomato::{
    ALL_TOMATO_ITEMS, CoinAdjustMode, GOLDEN_PITY_THRESHOLD, ITEM_FRESH_BASIL,
    ITEM_TOMATO_UMBRELLA, InventoryAdjustMode, MAX_ADMIN_ITEM_QUANTITY, MAX_TOMATO_COINS,
    TomatoPlayMode, normalize_tomato_item_name,
};
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct MemberTomatoItemDto {
    pub item_name: String,
    pub emoji: &'static str,
    pub quantity: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberTomatoDossierDto {
    pub coins: i64,
    pub play_mode: String,
    pub daily_streak: i64,
    pub effective_daily_streak: i64,
    pub best_daily_streak: i64,
    pub lootbox_pity: i64,
    pub golden_pity_threshold: i64,
    pub splatted_until: Option<String>,
    pub basil_buff_charges: i64,
    pub tomatoes_thrown: i64,
    pub tomatoes_landed: i64,
    pub tomatoes_dodged: i64,
    pub times_hit: i64,
    pub duels_won: i64,
    pub duels_lost: i64,
    pub inventory: Vec<MemberTomatoItemDto>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TomatoAdminAction {
    AdjustCoins {
        mode: String,
        amount: Option<i64>,
    },
    AdjustItem {
        item_name: String,
        mode: String,
        quantity: i64,
        #[serde(default)]
        bypass_cap: bool,
    },
    GrantLootboxes {
        count: i64,
    },
    SetSplatted {
        splatted: bool,
    },
    SetPlayMode {
        mode: String,
    },
    ResetDaily {
        restore_streak: Option<i64>,
    },
}

#[derive(Debug, Deserialize)]
pub struct TomatoAdminRequest {
    pub action: TomatoAdminAction,
    pub reason: Option<String>,
    #[serde(default)]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct TomatoAdminResponse {
    pub user_id: String,
    pub summary: String,
    pub dm_sent: bool,
    pub rolled_items: Vec<MemberTomatoItemDto>,
    pub tomato: MemberTomatoDossierDto,
}

pub(super) fn tomato_item_emoji(item_name: &str) -> &'static str {
    if item_name == ITEM_FRESH_BASIL {
        "🌿"
    } else if item_name == ITEM_TOMATO_UMBRELLA {
        "☂️"
    } else {
        TomatoKind::from_item_name(item_name)
            .map(|k| k.emoji())
            .unwrap_or("🍅")
    }
}

pub(super) async fn build_member_tomato_dossier(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
) -> Result<MemberTomatoDossierDto, ApiError> {
    let scope_key = state.tomato_scope_key(guild_id).await;
    let stats = db::tomato::get_stats(&state.pool, &scope_key, user_id)
        .await
        .map_err(|err| internal_db_error("get_tomato_stats", err))?;
    let inv_rows = db::tomato::get_inventory(&state.pool, &scope_key, user_id)
        .await
        .map_err(|err| internal_db_error("get_tomato_inventory", err))?;
    let splatted_raw = db::tomato::get_user_splatted_until(&state.pool, guild_id, user_id)
        .await
        .ok()
        .flatten();

    let inv_map: HashMap<&str, i64> = inv_rows
        .iter()
        .map(|row| (row.item_name.as_str(), row.quantity))
        .collect();
    let inventory: Vec<MemberTomatoItemDto> = ALL_TOMATO_ITEMS
        .iter()
        .map(|&name| MemberTomatoItemDto {
            item_name: name.to_string(),
            emoji: tomato_item_emoji(name),
            quantity: inv_map.get(name).copied().unwrap_or(0),
        })
        .collect();

    let now = Utc::now();
    let active_splat = splatted_raw
        .as_deref()
        .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .filter(|&until| until > now)
        .map(|dt| dt.to_rfc3339());
    let dto = match stats {
        Some(s) => {
            let play_mode = match s.play_mode() {
                TomatoPlayMode::Full => "full",
                TomatoPlayMode::BasilOnly => "basil_only",
                TomatoPlayMode::OptedOut => "opted_out",
            };
            let effective_daily_streak = s.effective_daily_streak(now);
            MemberTomatoDossierDto {
                coins: s.coins,
                play_mode: play_mode.to_string(),
                daily_streak: s.daily_streak,
                effective_daily_streak,
                best_daily_streak: s.best_daily_streak,
                lootbox_pity: s.lootbox_pity,
                golden_pity_threshold: GOLDEN_PITY_THRESHOLD,
                splatted_until: active_splat,
                basil_buff_charges: s.basil_buff_charges,
                tomatoes_thrown: s.tomatoes_thrown,
                tomatoes_landed: s.tomatoes_landed,
                tomatoes_dodged: s.tomatoes_dodged,
                times_hit: s.times_hit,
                duels_won: s.duels_won,
                duels_lost: s.duels_lost,
                inventory,
            }
        }
        None => MemberTomatoDossierDto {
            coins: 0,
            play_mode: "full".to_string(),
            daily_streak: 0,
            effective_daily_streak: 0,
            best_daily_streak: 0,
            lootbox_pity: 0,
            golden_pity_threshold: GOLDEN_PITY_THRESHOLD,
            splatted_until: active_splat,
            basil_buff_charges: 0,
            tomatoes_thrown: 0,
            tomatoes_landed: 0,
            tomatoes_dodged: 0,
            times_hit: 0,
            duels_won: 0,
            duels_lost: 0,
            inventory,
        },
    };
    Ok(dto)
}

/// Returns `true` for strictly clearing / privacy-respecting admin actions permitted even when a
/// member has an active GDPR `game_participation` restriction (`PRIV-10 / GAME-10`).
fn is_clearing_tomato_admin_action(action: &TomatoAdminAction) -> bool {
    match action {
        TomatoAdminAction::SetSplatted { splatted: false } => true,
        TomatoAdminAction::SetPlayMode { mode } => matches!(
            mode.trim().to_ascii_lowercase().as_str(),
            "opted_out" | "optout"
        ),
        _ => false,
    }
}

/// Admin endpoint to grant/adjust Tomato Coins, tomatoes/items, bonus lootboxes, splat status,
/// play mode, or daily streaks for an individual member.
pub async fn manage_member_tomato(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<TomatoAdminRequest>,
) -> Result<Json<TomatoAdminResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let gid = staff.require_guild_id()?;
    let scope_key = state.tomato_scope_key(gid).await;
    let uid = uid_nz.get();
    let is_clearing = is_clearing_tomato_admin_action(&payload.action);

    let handle = state.discord_handle().await;
    let mut target_label = format!("User {uid}");
    if let Some(ref h) = handle {
        // Verify live guild membership & non-bot status via cache + REST fallback BEFORE
        // mutating balances/inventory or sending DMs (`GAME-10`).
        let guild_id = GuildId::new(gid);
        let target_id = UserId::new(uid);
        let cached_member = h
            .cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&target_id).cloned());
        let member = match cached_member {
            Some(m) => {
                state.clear_member_not_found(gid, uid);
                m
            }
            None => {
                if state.is_member_negatively_cached(gid, uid) {
                    return Err(ApiError::new(
                        StatusCode::NOT_FOUND,
                        "That user is not currently a member of this server.",
                    ));
                }
                match guild_id.member(&h.http, target_id).await {
                    Ok(m) => {
                        state.clear_member_not_found(gid, uid);
                        m
                    }
                    Err(serenity::Error::Http(ref e))
                        if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                    {
                        state.record_member_not_found(gid, uid);
                        return Err(ApiError::new(
                            StatusCode::NOT_FOUND,
                            "That user is not currently a member of this server.",
                        ));
                    }
                    Err(_) => {
                        return Err(ApiError::new(
                            StatusCode::BAD_GATEWAY,
                            "Could not verify server membership from Discord right now. Please try again.",
                        ));
                    }
                }
            }
        };
        if member.user.bot() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Bots do not participate in the Tomato Game.",
            ));
        }
        target_label = member.display_name().to_string();
    } else if !is_clearing && state.config.discord_bot_token.is_some() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is currently offline; reconnect the bot before verifying server membership for Tomato Game updates.",
        ));
    }

    // Fail-closed GDPR Art. 21 check (`PRIV-10 / GAME-10`): block all non-clearing Tomato Game
    // admin mutations while the member has an active `game_participation` restriction.
    if !is_clearing
        && state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await
    {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "game_participation_restricted",
            "This member has opted out of game participation under their privacy settings. Only clearing actions (clearing Splatted or setting Opted Out) are permitted.",
        ));
    }

    let raw_note = payload
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let safe_reason = raw_note
        .map(|s| normalize_reason(s, 250))
        .unwrap_or_else(|| "Admin Tomato Game update via Dashboard".to_string());

    let mut rolled_items: Vec<MemberTomatoItemDto> = Vec::new();
    let (summary, dm_body, audit_detail) = match payload.action {
        TomatoAdminAction::AdjustCoins { mode, amount } => {
            let parsed_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "add" => CoinAdjustMode::Add,
                "set" => CoinAdjustMode::Set,
                "reset" => CoinAdjustMode::Reset,
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "mode must be 'add', 'set', or 'reset'.",
                    ));
                }
            };
            let val = match parsed_mode {
                CoinAdjustMode::Add => {
                    let amt = amount.ok_or_else(|| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Provide a coin amount to add or subtract.",
                        )
                    })?;
                    if amt == 0 || !(-1_000_000..=1_000_000).contains(&amt) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Coin delta must be non-zero and between -1,000,000 and 1,000,000.",
                        ));
                    }
                    amt
                }
                CoinAdjustMode::Set => {
                    let amt = amount.ok_or_else(|| {
                        ApiError::new(StatusCode::BAD_REQUEST, "Provide an exact coin balance.")
                    })?;
                    if !(0..=MAX_TOMATO_COINS).contains(&amt) {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            format!("Exact coin balance must be between 0 and {MAX_TOMATO_COINS}."),
                        ));
                    }
                    amt
                }
                CoinAdjustMode::Reset => 0,
            };

            let adj =
                db::tomato::admin_adjust_coins(&state.pool, &scope_key, uid, parsed_mode, val)
                    .await
                    .map_err(|err| internal_db_error("admin_adjust_coins", err))?;

            let summary = format!(
                "Tomato Coins updated: {}c → {}c",
                format_with_commas(adj.old_coins),
                format_with_commas(adj.new_coins)
            );
            let dm_body = format!(
                "🪙 **Tomato Coins:** `{}` → **`{}`**",
                format_with_commas(adj.old_coins),
                format_with_commas(adj.new_coins)
            );
            let detail = format!(
                "coins ({}) {} -> {} (Dashboard): {safe_reason}",
                mode.trim(),
                adj.old_coins,
                adj.new_coins
            );
            (summary, dm_body, detail)
        }
        TomatoAdminAction::AdjustItem {
            item_name,
            mode,
            quantity,
            bypass_cap,
        } => {
            let canonical = normalize_tomato_item_name(&item_name).ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Unknown Tomato Game item. Choose one of the 7 valid items.",
                )
            })?;
            let parsed_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "add" => InventoryAdjustMode::Add,
                "remove" => InventoryAdjustMode::Remove,
                "set" => InventoryAdjustMode::Set,
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "mode must be 'add', 'remove', or 'set'.",
                    ));
                }
            };
            let min_qty = if parsed_mode == InventoryAdjustMode::Set {
                0
            } else {
                1
            };
            if !(min_qty..=MAX_ADMIN_ITEM_QUANTITY).contains(&quantity) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Item quantity must be between {min_qty} and {MAX_ADMIN_ITEM_QUANTITY}."
                    ),
                ));
            }
            let cap = if canonical == ITEM_TOMATO_UMBRELLA && !bypass_cap {
                Some(SHOP_UMBRELLA_MAX)
            } else {
                None
            };
            let adj = db::tomato::admin_adjust_inventory_item(
                &state.pool,
                &scope_key,
                uid,
                canonical,
                parsed_mode,
                quantity,
                cap,
            )
            .await
            .map_err(|err| internal_db_error("admin_adjust_inventory_item", err))?;

            let emoji = tomato_item_emoji(canonical);
            let summary = format!(
                "{emoji} {canonical}: {} → {}",
                adj.old_quantity, adj.new_quantity
            );
            let dm_body = format!(
                "{emoji} **{canonical}:** `{}` → **`{}`**",
                adj.old_quantity, adj.new_quantity
            );
            let detail = format!(
                "item {canonical} ({} {quantity}) {} -> {} (Dashboard): {safe_reason}",
                mode.trim(),
                adj.old_quantity,
                adj.new_quantity
            );
            (summary, dm_body, detail)
        }
        TomatoAdminAction::GrantLootboxes { count } => {
            if !(1..=25).contains(&count) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Lootbox count must be between 1 and 25.",
                ));
            }
            let rolls: Vec<f64> = (0..count).map(|_| roll_unit()).collect();
            let grant =
                db::tomato::admin_grant_lootboxes_with_pity(&state.pool, &scope_key, uid, &rolls)
                    .await
                    .map_err(|err| internal_db_error("admin_grant_lootboxes_with_pity", err))?;

            rolled_items = grant
                .items
                .iter()
                .map(|&(name, qty)| MemberTomatoItemDto {
                    item_name: name.to_string(),
                    emoji: tomato_item_emoji(name),
                    quantity: qty,
                })
                .collect();

            let pulls_plain = grant
                .items
                .iter()
                .map(|&(name, qty)| format!("{} {}× {}", tomato_item_emoji(name), qty, name))
                .collect::<Vec<_>>()
                .join(", ");
            let summary = format!("Dropped {count} bonus lootbox(es): {pulls_plain}");
            let dm_body = format!("🎁 **{count} Bonus Lootbox(es)** opened:\n{pulls_plain}");
            let detail = format!("lootboxes x{count} ({pulls_plain}) (Dashboard): {safe_reason}");
            (summary, dm_body, detail)
        }
        TomatoAdminAction::SetSplatted { splatted } => {
            if splatted {
                let Some(ref h) = handle else {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Bot must be connected to Discord to apply the 🍅 Splatted role.",
                    ));
                };
                let applied = apply_splatted_status(
                    &h.http,
                    &h.cache,
                    &state,
                    GuildId::new(gid),
                    UserId::new(uid),
                )
                .await
                .map_err(|err| internal_db_error("apply_splatted_status", err))?;
                if applied.is_none() {
                    return Err(ApiError::with_code(
                        StatusCode::CONFLICT,
                        "cannot_splat_mode",
                        "Cannot apply Splatted because this member is in Basil-Only or Opted-Out mode.",
                    ));
                }
                let summary = "Applied 30m 🍅 Splatted status & role".to_string();
                let dm_body =
                    "🍅 Staff splashed you with **🍅 Splatted** for 30 minutes!".to_string();
                let detail = format!("splatted applied (Dashboard): {safe_reason}");
                (summary, dm_body, detail)
            } else {
                let _ = db::tomato::clear_user_splatted(&state.pool, gid, uid)
                    .await
                    .map_err(|err| internal_db_error("clear_user_splatted", err))?;
                if let Some(ref h) = handle {
                    clear_splatted_role_or_queue_retry(
                        &h.http,
                        &h.cache,
                        &state,
                        GuildId::new(gid),
                        UserId::new(uid),
                    )
                    .await;
                } else if let Err(err) =
                    db::tomato::mark_splatted_retry_pending(&state.pool, gid, uid).await
                {
                    tracing::warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Failed to queue offline splatted role removal retry"
                    );
                }
                let summary = "Cleared 🍅 Splatted status & role".to_string();
                let dm_body = "🧽 Staff wiped your **🍅 Splatted** status clean!".to_string();
                let detail = format!("splatted cleared (Dashboard): {safe_reason}");
                (summary, dm_body, detail)
            }
        }
        TomatoAdminAction::SetPlayMode { mode } => {
            let parsed_mode = match mode.trim().to_ascii_lowercase().as_str() {
                "full" => TomatoPlayMode::Full,
                "basil_only" | "basil" => TomatoPlayMode::BasilOnly,
                "opted_out" | "optout" => TomatoPlayMode::OptedOut,
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "mode must be 'full', 'basil_only', or 'opted_out'.",
                    ));
                }
            };
            let offline_splatted_guilds: Vec<u64> =
                if parsed_mode != TomatoPlayMode::Full && handle.is_none() {
                    let network_guilds = resolve_tomato_network_guild_ids(&state, gid).await;
                    let splatted_set: std::collections::HashSet<u64> =
                        db::tomato::list_user_splatted_guilds(&state.pool, uid)
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .collect();
                    network_guilds
                        .into_iter()
                        .filter(|peer_gid| splatted_set.contains(peer_gid))
                        .collect()
                } else {
                    Vec::new()
                };
            db::tomato::set_play_mode(&state.pool, &scope_key, gid, uid, parsed_mode)
                .await
                .map_err(|err| internal_db_error("set_play_mode", err))?;
            if parsed_mode != TomatoPlayMode::Full {
                if let Some(ref h) = handle {
                    clear_splatted_across_tomato_network(
                        &h.http,
                        &h.cache,
                        &state,
                        gid,
                        UserId::new(uid),
                    )
                    .await;
                } else {
                    for peer_gid in offline_splatted_guilds {
                        if let Err(err) =
                            db::tomato::mark_splatted_retry_pending(&state.pool, peer_gid, uid)
                                .await
                        {
                            tracing::warn!(
                                guild_id = peer_gid,
                                user_id = uid,
                                error = %err,
                                "Failed to queue offline cross-network splatted role retry"
                            );
                        }
                    }
                }
            }
            let summary = format!("Play mode set to {}", parsed_mode.label());
            let dm_body = format!(
                "⚙️ Staff updated your Tomato Game mode to **{}**.",
                parsed_mode.label()
            );
            let detail = format!(
                "play_mode -> {} (Dashboard): {safe_reason}",
                parsed_mode.label()
            );
            (summary, dm_body, detail)
        }
        TomatoAdminAction::ResetDaily { restore_streak } => {
            if let Some(s) = restore_streak
                && !(0..=3_650).contains(&s)
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Daily streak must be between 0 and 3,650.",
                ));
            }
            let (next_streak, next_best) =
                db::tomato::admin_reset_daily(&state.pool, &scope_key, uid, restore_streak)
                    .await
                    .map_err(|err| internal_db_error("admin_reset_daily", err))?;
            let summary = match restore_streak {
                Some(_) => {
                    format!("Reset daily cooldown & set streak to {next_streak} (best {next_best})")
                }
                None => format!("Reset daily cooldown (streak: {next_streak})"),
            };
            let dm_body = format!(
                "📅 Your `/daily` cooldown was reset by staff (current streak: **{next_streak}**)."
            );
            let detail = format!(
                "daily reset (streak={next_streak}, best={next_best}, Dashboard): {safe_reason}"
            );
            (summary, dm_body, detail)
        }
    };

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "tomato_adjust",
        Some(uid),
        None,
        staff_uid,
        &audit_detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Community,
            "community.tomato_adjusted",
            format!("Adjusted Tomato Game state: {summary}"),
        )
        .target_member(uid, target_label)
        .details(serde_json::json!({
            "reason": safe_reason,
            "dm_user": payload.dm_user,
        })),
    )
    .await;

    let mut dm_sent = false;
    if let Some(ref h) = handle {
        let guild_id = GuildId::new(gid);
        if payload.dm_user {
            let guild_name = h
                .cache
                .guild(guild_id)
                .map(|g| g.name.to_string())
                .unwrap_or_else(|| "the server".to_string());
            dm_sent =
                send_tomato_gift_dm_v2(&h.http, UserId::new(uid), &guild_name, &dm_body, raw_note)
                    .await;
        }
        let dm_status = if !payload.dm_user {
            "Skipped"
        } else if dm_sent {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        };
        let card = ModLogCard::new("🍅 Tomato Game Updated (Dashboard)", Color::GOLD)
            .field("Member", format!("<@{uid}>"))
            .field("Admin", format_staff_actor(&staff.display_name, staff_uid))
            .field("Update", &summary)
            .field("DM Notice", dm_status)
            .block("Reason", &safe_reason);
        send_mod_log_v2(&h.http, &state, guild_id, card).await;
    }

    let tomato = build_member_tomato_dossier(&state, gid, uid).await?;

    info!(
        user_id = uid,
        by = %staff.username,
        summary = %summary,
        "Updated member Tomato Game state via dashboard"
    );

    Ok(Json(TomatoAdminResponse {
        user_id: uid.to_string(),
        summary,
        dm_sent,
        rolled_items,
        tomato,
    }))
}
