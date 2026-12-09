use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::id::GuildId;
use tracing::{error, info};

use crate::api::auth::{ApiError, BotOwnerAuth};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::GuildWithNetworkRow;
use crate::db::networks::{
    CommunityNetworkRow, CreateNetworkInput, NetworkError, UpdateNetworkInput,
};
use crate::db::privacy::{ErasureSummary, PrivacyError};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::{ActionResultResponse, internal_db_error, parse_optional_snowflake};

#[derive(Debug, Serialize)]
pub struct OwnerGuildDto {
    pub guild_id: String,
    pub name: String,
    pub bot_nickname: Option<String>,
    pub icon_url: Option<String>,
    pub is_active: bool,
    pub is_primary: bool,
    pub connected: bool,
    pub member_count: Option<u64>,
    pub setup_completed: bool,
    pub setup_completed_at: Option<String>,
    pub network_id: Option<i64>,
    pub network_slug: Option<String>,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub joined_at: String,
    pub last_seen_at: String,
}

#[derive(Debug, Serialize)]
pub struct OwnerNetworkDto {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub guild_count: usize,
    pub guild_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct OwnerGuildsResponse {
    pub guilds: Vec<OwnerGuildDto>,
    pub networks: Vec<OwnerNetworkDto>,
    pub primary_guild_id: Option<String>,
    pub allowed_guild_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct OwnerNetworksResponse {
    pub networks: Vec<OwnerNetworkDto>,
}

#[derive(Debug, Serialize)]
pub struct SetPrimaryGuildResponse {
    pub ok: bool,
    pub primary_guild_id: String,
}

#[derive(Debug, Deserialize)]
pub struct SetGuildNetworkRequest {
    pub network_id: Option<i64>,
    #[serde(default)]
    pub merge_tomato_into_network: bool,
}

#[derive(Debug, Serialize)]
pub struct SetGuildNetworkResponse {
    pub ok: bool,
    pub guild_id: String,
    pub network_id: Option<i64>,
    pub merged_tomato_profiles: u64,
}

#[derive(Debug, Deserialize, Default)]
pub struct DeleteNetworkQuery {
    pub tomato_destination_guild_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeleteNetworkResponse {
    pub ok: bool,
    pub deleted: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct NetworkPrivacyEraseQuery {
    pub confirm: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct NetworkPrivacyEraseResponse {
    pub executed: bool,
    pub network_id: i64,
    pub user_id: String,
    pub guild_count: usize,
    pub summary: ErasureSummary,
}

fn map_network_error(err: NetworkError) -> ApiError {
    match err {
        NetworkError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        NetworkError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        NetworkError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        NetworkError::Database(msg) => internal_db_error("community_networks", msg),
    }
}

fn map_owner_privacy_error(err: PrivacyError) -> ApiError {
    match err {
        PrivacyError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        PrivacyError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        PrivacyError::Forbidden(msg) => ApiError::new(StatusCode::FORBIDDEN, msg),
        PrivacyError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        PrivacyError::Database(msg) => internal_db_error("owner_network_privacy", msg),
    }
}

fn guild_icon_url(guild_id: u64, icon_hash: Option<&str>) -> Option<String> {
    let hash = icon_hash.map(str::trim).filter(|s| !s.is_empty())?;
    let ext = if hash.starts_with("a_") { "gif" } else { "png" };
    Some(format!(
        "https://cdn.discordapp.com/icons/{guild_id}/{hash}.{ext}?size=128"
    ))
}

fn map_network_dtos(
    networks: Vec<CommunityNetworkRow>,
    guilds: &[GuildWithNetworkRow],
) -> Vec<OwnerNetworkDto> {
    let mut by_net: HashMap<i64, Vec<String>> = HashMap::new();
    for g in guilds {
        if let Some(nid) = g.network_id
            && let Some(gid) = from_db_id(g.guild_id)
        {
            by_net.entry(nid).or_default().push(gid.get().to_string());
        }
    }

    networks
        .into_iter()
        .map(|n| {
            let guild_ids = by_net.remove(&n.id).unwrap_or_default();
            let guild_count = guild_ids.len();
            OwnerNetworkDto {
                id: n.id,
                slug: n.slug,
                name: n.name,
                description: n.description,
                share_tomato_economy: n.share_tomato_economy,
                share_privacy_preferences: n.share_privacy_preferences,
                share_givebutter_supporters: n.share_givebutter_supporters,
                guild_count,
                guild_ids,
                created_at: n.created_at,
                updated_at: n.updated_at,
            }
        })
        .collect()
}

/// `GET /api/owner/guilds` — platform-wide server & Community Network overview (Bot Owner only).
pub async fn list_owner_guilds(
    _owner: BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Json<OwnerGuildsResponse>, ApiError> {
    let db_guilds = db::guilds::list_guilds(&state.pool, false)
        .await
        .map_err(|err| internal_db_error("list_guilds", err))?;
    let db_networks = db::networks::list_networks(&state.pool)
        .await
        .map_err(|err| internal_db_error("list_networks", err))?;
    let db_bot_nicks = db::settings::list_bot_nicknames(&state.pool)
        .await
        .unwrap_or_default();

    let handle = state.discord_handle().await;
    let bot_uid = handle.as_ref().map(|h| h.cache.current_user().id);
    let primary_guild_id = state.primary_guild_id().await.map(|id| id.to_string());

    let mut allowed_guild_ids: Vec<String> = state
        .config
        .allowed_guild_ids
        .iter()
        .map(|id| id.to_string())
        .collect();
    allowed_guild_ids.sort();

    let networks = map_network_dtos(db_networks, &db_guilds);
    let primary_network_id = db_guilds
        .iter()
        .find(|g| g.is_primary)
        .and_then(|g| g.network_id);
    let primary_setup_completed = match primary_guild_id
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
    {
        Some(pgid) => state.guild_config(pgid).await.is_setup_completed(),
        None => false,
    };

    let guilds = db_guilds
        .into_iter()
        .filter_map(|row| {
            let gid = from_db_id(row.guild_id)?.get();
            let live = handle
                .as_ref()
                .and_then(|h| h.cache.guild(GuildId::new(gid)))
                .map(|g| {
                    let live_name = g.name.to_string();
                    let live_icon = g.icon_url();
                    let member_count = u64::from(g.member_count.get());
                    let live_bot_nick = bot_uid.and_then(|uid| {
                        g.members.get(&uid).map(|m| {
                            m.nick
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        })
                    });
                    (live_name, live_icon, member_count, live_bot_nick)
                });
            let (connected, name, icon_url, member_count, bot_nickname) = match live {
                Some((live_name, live_icon, count, live_bot_nick)) => (
                    true,
                    if live_name.is_empty() {
                        row.name
                    } else {
                        live_name
                    },
                    live_icon.or_else(|| guild_icon_url(gid, row.icon_hash.as_deref())),
                    Some(count),
                    live_bot_nick.unwrap_or_else(|| db_bot_nicks.get(&gid).cloned()),
                ),
                None => (
                    false,
                    if row.name.is_empty() {
                        format!("Server {gid}")
                    } else {
                        row.name
                    },
                    guild_icon_url(gid, row.icon_hash.as_deref()),
                    None,
                    db_bot_nicks.get(&gid).cloned(),
                ),
            };
            let share_tomato_economy =
                row.network_id.is_some() && row.share_tomato_economy.unwrap_or(false);
            let share_privacy_preferences =
                row.network_id.is_some() && row.share_privacy_preferences.unwrap_or(false);
            let share_givebutter_supporters = row.is_primary
                || (row.network_id.is_some()
                    && primary_network_id.is_some()
                    && row.network_id == primary_network_id
                    && row.share_givebutter_supporters.unwrap_or(false));
            let setup_completed =
                row.setup_completed_at.is_some() || (row.is_primary && primary_setup_completed);

            Some(OwnerGuildDto {
                guild_id: gid.to_string(),
                name,
                bot_nickname,
                icon_url,
                is_active: row.is_active,
                is_primary: row.is_primary,
                connected,
                member_count,
                setup_completed,
                setup_completed_at: row.setup_completed_at,
                network_id: row.network_id,
                network_slug: row.network_slug,
                network_name: row.network_name,
                share_tomato_economy,
                share_privacy_preferences,
                share_givebutter_supporters,
                joined_at: row.joined_at,
                last_seen_at: row.last_seen_at,
            })
        })
        .collect();

    Ok(Json(OwnerGuildsResponse {
        guilds,
        networks,
        primary_guild_id,
        allowed_guild_ids,
    }))
}

/// `PUT /api/owner/guilds/{guild_id}/primary` — designate the primary server for public portal defaults.
pub async fn set_owner_primary_guild(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Path(guild_id_raw): Path<String>,
) -> Result<Json<SetPrimaryGuildResponse>, ApiError> {
    let gid = parse_snowflake(guild_id_raw.trim())
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("guild_id: {msg}")))?
        .get();
    if !state.is_guild_allowed(gid) {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "guild_not_allowed",
            "This Discord server is not in ALLOWED_GUILD_IDS.",
        ));
    }

    db::guilds::set_primary_guild(&state.pool, gid)
        .await
        .map_err(|err| match err {
            sqlx::Error::RowNotFound => ApiError::with_code(
                StatusCode::NOT_FOUND,
                "guild_not_found",
                "Discord server is not registered with this bot.",
            ),
            other => internal_db_error("set_primary_guild", other),
        })?;
    state.invalidate_all_guild_configs();

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            gid,
            AuditCategory::Owner,
            "owner.primary_guild_set",
            format!("Designated guild {gid} as primary server"),
        )
        .target(AuditTargetType::Guild, gid, format!("Guild {gid}")),
    )
    .await;

    info!(by = %owner.username, guild_id = gid, "Bot owner updated primary guild");
    Ok(Json(SetPrimaryGuildResponse {
        ok: true,
        primary_guild_id: gid.to_string(),
    }))
}

/// `PUT /api/owner/guilds/{guild_id}/network` — attach or detach a Discord server from a Community Network.
pub async fn set_owner_guild_network(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Path(guild_id_raw): Path<String>,
    Json(payload): Json<SetGuildNetworkRequest>,
) -> Result<Json<SetGuildNetworkResponse>, ApiError> {
    let gid = parse_snowflake(guild_id_raw.trim())
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("guild_id: {msg}")))?
        .get();
    if !state.is_guild_allowed(gid) {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "guild_not_allowed",
            "This Discord server is not in ALLOWED_GUILD_IDS.",
        ));
    }

    let (_updated, merged_tomato_profiles) = db::guilds::set_guild_network(
        &state.pool,
        gid,
        payload.network_id,
        payload.merge_tomato_into_network,
    )
    .await
    .map_err(|err| match err {
        sqlx::Error::RowNotFound => ApiError::with_code(
            StatusCode::NOT_FOUND,
            "guild_not_found",
            "Discord server or target Community Network was not found.",
        ),
        other => internal_db_error("set_guild_network", other),
    })?;
    state.invalidate_all_guild_configs();

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            gid,
            AuditCategory::Owner,
            "owner.guild_network_updated",
            match payload.network_id {
                Some(nid) => format!("Attached guild {gid} to Community Network #{nid}"),
                None => format!("Detached guild {gid} from its Community Network"),
            },
        )
        .target(AuditTargetType::Guild, gid, format!("Guild {gid}"))
        .details(serde_json::json!({
            "network_id": payload.network_id,
            "merged_tomato_profiles": merged_tomato_profiles,
        })),
    )
    .await;

    info!(
        by = %owner.username,
        guild_id = gid,
        network_id = ?payload.network_id,
        merged_tomato_profiles,
        "Bot owner updated guild Community Network assignment"
    );

    Ok(Json(SetGuildNetworkResponse {
        ok: true,
        guild_id: gid.to_string(),
        network_id: payload.network_id,
        merged_tomato_profiles,
    }))
}

/// `GET /api/owner/networks` — list all Community Networks and their attached guild IDs.
pub async fn list_owner_networks(
    _owner: BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Json<OwnerNetworksResponse>, ApiError> {
    let db_networks = db::networks::list_networks(&state.pool)
        .await
        .map_err(|err| internal_db_error("list_networks", err))?;
    let db_guilds = db::guilds::list_guilds(&state.pool, false)
        .await
        .map_err(|err| internal_db_error("list_guilds", err))?;
    Ok(Json(OwnerNetworksResponse {
        networks: map_network_dtos(db_networks, &db_guilds),
    }))
}

/// `POST /api/owner/networks` — create a new Community Network.
pub async fn create_owner_network(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateNetworkInput>,
) -> Result<(StatusCode, Json<OwnerNetworkDto>), ApiError> {
    let created_by = owner.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let row = db::networks::create_network(&state.pool, &payload, created_by)
        .await
        .map_err(map_network_error)?;
    state.invalidate_all_guild_configs();

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            0,
            AuditCategory::Owner,
            "owner.network_created",
            format!("Created Community Network \"{}\" (#{})", row.name, row.id),
        )
        .target(AuditTargetType::Network, row.id, &row.name)
        .details(serde_json::json!({
            "slug": row.slug,
            "share_tomato_economy": row.share_tomato_economy,
            "share_privacy_preferences": row.share_privacy_preferences,
            "share_givebutter_supporters": row.share_givebutter_supporters,
        })),
    )
    .await;

    info!(by = %owner.username, network_id = row.id, slug = %row.slug, "Bot owner created Community Network");
    Ok((
        StatusCode::CREATED,
        Json(OwnerNetworkDto {
            id: row.id,
            slug: row.slug,
            name: row.name,
            description: row.description,
            share_tomato_economy: row.share_tomato_economy,
            share_privacy_preferences: row.share_privacy_preferences,
            share_givebutter_supporters: row.share_givebutter_supporters,
            guild_count: 0,
            guild_ids: Vec::new(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }),
    ))
}

/// `PUT /api/owner/networks/{id}` — update a Community Network's name, slug, description, or sharing flags.
pub async fn update_owner_network(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(payload): Json<UpdateNetworkInput>,
) -> Result<Json<OwnerNetworkDto>, ApiError> {
    let row = db::networks::update_network(&state.pool, id, &payload)
        .await
        .map_err(map_network_error)?;
    state.invalidate_all_guild_configs();

    let guild_ids: Vec<String> = db::networks::list_network_guild_ids(&state.pool, id)
        .await
        .map_err(|err| internal_db_error("list_network_guild_ids", err))?
        .into_iter()
        .map(|g| g.to_string())
        .collect();
    let guild_count = guild_ids.len();

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            0,
            AuditCategory::Owner,
            "owner.network_updated",
            format!("Updated Community Network \"{}\" (#{})", row.name, row.id),
        )
        .target(AuditTargetType::Network, row.id, &row.name)
        .details(serde_json::json!({
            "slug": row.slug,
            "guild_count": guild_count,
            "share_tomato_economy": row.share_tomato_economy,
            "share_privacy_preferences": row.share_privacy_preferences,
            "share_givebutter_supporters": row.share_givebutter_supporters,
        })),
    )
    .await;

    info!(by = %owner.username, network_id = row.id, slug = %row.slug, "Bot owner updated Community Network");
    Ok(Json(OwnerNetworkDto {
        id: row.id,
        slug: row.slug,
        name: row.name,
        description: row.description,
        share_tomato_economy: row.share_tomato_economy,
        share_privacy_preferences: row.share_privacy_preferences,
        share_givebutter_supporters: row.share_givebutter_supporters,
        guild_count,
        guild_ids,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

/// `DELETE /api/owner/networks/{id}` — delete a Community Network (attached servers return to standalone).
pub async fn delete_owner_network(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<DeleteNetworkQuery>,
) -> Result<Json<DeleteNetworkResponse>, ApiError> {
    let dest_gid = parse_optional_snowflake(
        query.tomato_destination_guild_id.as_deref(),
        "tomato_destination_guild_id",
    )?;
    let deleted = db::networks::delete_network_with_tomato_destination(&state.pool, id, dest_gid)
        .await
        .map_err(map_network_error)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Community Network not found.",
        ));
    }
    state.invalidate_all_guild_configs();
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            0,
            AuditCategory::Owner,
            "owner.network_deleted",
            format!("Deleted Community Network #{id}"),
        )
        .target(AuditTargetType::Network, id, format!("Network #{id}"))
        .details(serde_json::json!({
            "tomato_destination_guild_id": dest_gid.map(|g| g.to_string()),
        })),
    )
    .await;
    info!(
        by = %owner.username,
        network_id = id,
        tomato_destination_guild_id = ?dest_gid,
        "Bot owner deleted Community Network"
    );
    Ok(Json(DeleteNetworkResponse { ok: true, deleted }))
}

/// `POST /api/owner/networks/{network_id}/privacy/erase/{user_id}` — preview (`?confirm=false`)
/// or execute (`?confirm=true`) network-wide GDPR right-to-erasure across all servers and shared
/// scopes belonging to `network_id` (Bot Owner only).
pub async fn execute_owner_network_privacy_erasure(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    Path((network_id, user_id_raw)): Path<(i64, String)>,
    Query(query): Query<NetworkPrivacyEraseQuery>,
) -> Result<Json<NetworkPrivacyEraseResponse>, ApiError> {
    let uid = parse_snowflake(user_id_raw.trim())
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("user_id: {msg}")))?
        .get();
    let confirm = query.confirm.unwrap_or(false);

    if !confirm {
        let summary = db::privacy::preview_network_member_erasure(&state.pool, network_id, uid)
            .await
            .map_err(map_owner_privacy_error)?;
        let guild_count = db::networks::list_network_guild_ids(&state.pool, network_id)
            .await
            .map_err(|err| internal_db_error("list_network_guild_ids", err))?
            .len();
        return Ok(Json(NetworkPrivacyEraseResponse {
            executed: false,
            network_id,
            user_id: uid.to_string(),
            guild_count,
            summary,
        }));
    }

    let actor_id = owner.user_id.parse::<u64>().unwrap_or(0);
    let network_guild_ids = db::networks::list_network_guild_ids(&state.pool, network_id)
        .await
        .map_err(|err| internal_db_error("list_network_guild_ids", err))?;
    let guild_count = network_guild_ids.len();
    let outcome =
        db::privacy::execute_network_member_erasure_outcome(&state.pool, network_id, uid, actor_id)
            .await
            .map_err(map_owner_privacy_error)?;
    let summary = outcome.summary;
    let verified_donor_guilds = outcome.verified_donor_guilds;
    let splatted_guilds = outcome.splatted_guilds;
    let closed_ask_mod_threads = outcome.closed_ask_mod_threads;

    for &gid in &network_guild_ids {
        crate::bot::levels::voice::evict_user_voice_state(&state, Some(gid), uid).await;
        state.invalidate_guild_config(gid);
    }

    // Best-effort lock & archive open Ask-a-Mod Discord threads closed during network erasure (`CHAOS-06`).
    crate::bot::privacy::lock_and_archive_erased_ask_mod_threads(&state, &closed_ask_mod_threads)
        .await;

    // Best-effort remove active Discord `🍅 Splatted` roles without recreating DB state (`CHAOS-05`).
    crate::bot::tomato_game::clear_splatted_for_erased_guilds(&state, &splatted_guilds, uid).await;

    super::privacy::revoke_erased_supporter_roles(
        &state,
        uid,
        &verified_donor_guilds,
        &format!("Bot Owner network #{network_id} GDPR data erasure"),
    )
    .await;

    // Note: `db::privacy::execute_network_member_erasure_outcome` already atomically writes the
    // canonical `privacy.network_erasure_executed` entry under `AuditCategory::Privacy`.

    info!(
        by = %owner.username,
        network_id,
        user_id = uid,
        deleted = summary.total_deleted,
        anonymized = summary.total_anonymized,
        exempt = summary.total_exempt,
        "Bot owner executed network-wide GDPR erasure"
    );

    Ok(Json(NetworkPrivacyEraseResponse {
        executed: true,
        network_id,
        user_id: uid.to_string(),
        guild_count,
        summary,
    }))
}

#[derive(Debug, Serialize)]
pub struct OwnerCommandDiffResponse {
    pub bot_connected: bool,
    pub compiled_count: usize,
    pub checked_at: String,
    pub notice: Option<String>,
    pub diff: Option<crate::bot::command_diff::CommandDiffReport>,
}

/// `GET /api/owner/commands/diff` — dry-run preview comparing compiled application commands
/// against Discord's live global command registry (Bot Owner only, zero Discord writes).
pub async fn get_owner_command_diff(
    _owner: BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Json<OwnerCommandDiffResponse>, ApiError> {
    let checked_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let compiled_commands = crate::bot::all_commands();
    let compiled_specs = crate::bot::command_diff::specs_from_poise_commands(&compiled_commands);
    let compiled_count = compiled_specs.len();

    let Some(handle) = state.discord_handle().await else {
        return Ok(Json(OwnerCommandDiffResponse {
            bot_connected: false,
            compiled_count,
            checked_at,
            notice: Some(
                "Discord bot is currently offline. Reconnect the bot to compare compiled commands against Discord's live global registry."
                    .to_string(),
            ),
            diff: None,
        }));
    };

    let live_commands = handle.http.get_global_commands().await.map_err(|err| {
        error!(error = %err, "Failed to fetch live global slash commands for diff preview");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Could not fetch live global slash commands from Discord right now.",
        )
    })?;

    let live_specs = crate::bot::command_diff::specs_from_live_commands(&live_commands);
    let report = crate::bot::command_diff::diff_command_specs(&compiled_specs, &live_specs);

    Ok(Json(OwnerCommandDiffResponse {
        bot_connected: true,
        compiled_count,
        checked_at,
        notice: None,
        diff: Some(report),
    }))
}

/// `POST /api/owner/sync-commands` — push global Discord application slash commands for all servers.
pub async fn action_owner_sync_commands(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let commands = crate::bot::all_commands();
    let count = commands.len();
    poise::builtins::register_globally(&handle.http, &commands)
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to sync global slash commands via owner API");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected global slash command registration.",
            )
        })?;

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &owner,
            0,
            AuditCategory::Owner,
            "owner.commands_synced_global",
            format!("Synced {count} global slash commands"),
        )
        .target(AuditTargetType::Guild, 0, "Global Application")
        .details(serde_json::json!({ "command_count": count })),
    )
    .await;

    info!(by = %owner.username, count, "Synced global slash commands via owner dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Synced {count} global slash commands across all Discord servers."),
    }))
}
