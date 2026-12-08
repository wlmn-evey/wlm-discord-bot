mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::extract::{Path as AxumPath, Query, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::{ChannelType, GuildChannel, Message};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ChannelId, GuildId, MessageId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    AbortOnDrop, create_signed_member_session_cookie, create_signed_session_cookie, test_pool,
};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::approval::{ApprovalOutcome, approve_member_with_handle};
use wlm_discord_bot::bot::donations::reconcile::run_donation_reconciliation;
use wlm_discord_bot::bot::donations::roles::{
    grant_supporter_role_across_participating_guilds, grant_supporter_role_and_notify,
    resync_supporter_role_for_approved_member,
    revoke_supporter_role_across_participating_guilds_checked,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::donations::records::upsert_donation_records_batch;
use wlm_discord_bot::db::donations::{
    DonationSettingsUpdate, UpsertDonationRecordInput, hash_donor_email, mask_email,
};
use wlm_discord_bot::db::moderation::ModerationLogFilter;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::serde_snowflake::{normalize_reason, strip_nul_bytes};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_756_950;
const BOT_UID: u64 = 1_420_000_000_000_000_001;
const GUILD_OWNER_UID: u64 = 1_420_000_000_000_000_002;
const ADMIN_UID: u64 = 1_420_000_000_000_000_003;
const UNAPPROVED_DONOR_UID: u64 = 1_420_000_000_000_000_010;
const ROLELESS_DONOR_UID: u64 = 1_420_000_000_000_000_011;
const APPROVED_DONOR_UID: u64 = 1_420_000_000_000_000_012;
const REFUNDED_DONOR_UID: u64 = 1_420_000_000_000_000_013;
const TARGET_BAN_UID: u64 = 1_420_000_000_000_000_014;

const ROLE_BOT_TOP: u64 = 1_520_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_520_000_000_000_000_040;
const ROLE_SUPPORTER: u64 = 1_520_000_000_000_000_020;
const ROLE_MEMBER: u64 = 1_520_000_000_000_000_010;
const ROLE_UNAPPROVED: u64 = 1_520_000_000_000_000_005;

const CH_WAITING_ROOM: u64 = 1_620_000_000_000_000_001;
const CH_MOD_LOG: u64 = 1_620_000_000_000_000_002;

const HASH_SECRET: &str = "wave-b-donation-claim-hash-secret-0123456789abcdef";
const WEBHOOK_SECRET: &str = "whsec_wave_b_givebutter_signing_secret_0123456789";

#[derive(Clone)]
struct MockDiscordState {
    members: Arc<RwLock<HashMap<u64, Member>>>,
    roles_added: Arc<RwLock<Vec<(u64, u64)>>>,
    roles_removed: Arc<RwLock<Vec<(u64, u64)>>>,
    bans_issued: Arc<AtomicUsize>,
    channel_messages: Arc<AtomicUsize>,
    channels: HashMap<u64, GuildChannel>,
}

fn make_role(id: u64, name: &str, position: i16, permissions: Permissions) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(GUILD_ID);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    role
}

fn make_member(user_id: u64, username: &str, roles: &[u64]) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut member = Member::default();
    member.guild_id = GuildId::new(GUILD_ID);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(json!(role_ids)).unwrap();
    member
}

fn make_channel(id: u64, name: &str) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(GUILD_ID);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch
}

fn update_guild_cache(
    cache: &Cache,
    roles: &[Role],
    members: &[Member],
    channels: &[GuildChannel],
) {
    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD_ID);
    guild.name = "Wave B Chaos Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);
    for r in roles {
        guild.roles.insert(r.clone());
    }
    for m in members {
        guild.members.insert(m.clone());
    }
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(channels).unwrap();
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);
}

async fn attach_mock_discord(
    state: &AppState,
    roles: Vec<Role>,
    members: Vec<Member>,
) -> (MockDiscordState, Arc<Cache>, AbortOnDrop) {
    let ch_wr = make_channel(CH_WAITING_ROOM, "waiting-room");
    let ch_mod = make_channel(CH_MOD_LOG, "mod-log");
    let channels_vec = vec![ch_wr.clone(), ch_mod.clone()];
    let mut channels = HashMap::new();
    channels.insert(CH_WAITING_ROOM, ch_wr);
    channels.insert(CH_MOD_LOG, ch_mod);

    let member_map: HashMap<u64, Member> = members
        .iter()
        .map(|m| (m.user.id.get(), m.clone()))
        .collect();

    let mock_state = MockDiscordState {
        members: Arc::new(RwLock::new(member_map)),
        roles_added: Arc::new(RwLock::new(Vec::new())),
        roles_removed: Arc::new(RwLock::new(Vec::new())),
        bans_issued: Arc::new(AtomicUsize::new(0)),
        channel_messages: Arc::new(AtomicUsize::new(0)),
        channels,
    };

    let mock_app = Router::new()
        .route(
            "/api/v10/guilds/{gid}/members/{uid}",
            get(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((_gid, uid)): AxumPath<(u64, u64)>| async move {
                    let map = ms.members.read().await;
                    match map.get(&uid) {
                        Some(m) => (StatusCode::OK, Json(serde_json::to_value(m).unwrap())),
                        None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10007, "message": "Unknown Member" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/api/v10/guilds/{gid}/members/{uid}/roles/{rid}",
            put(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((_gid, uid, rid)): AxumPath<(u64, u64, u64)>| async move {
                    ms.roles_added.write().await.push((uid, rid));
                    if let Some(m) = ms.members.write().await.get_mut(&uid) {
                        let role_id = RoleId::new(rid);
                        if !m.roles.contains(&role_id) {
                            let mut roles_vec: Vec<String> =
                                m.roles.iter().map(|r| r.get().to_string()).collect();
                            roles_vec.push(rid.to_string());
                            m.roles = serde_json::from_value(json!(roles_vec)).unwrap();
                        }
                    }
                    StatusCode::NO_CONTENT
                },
            )
            .delete(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((_gid, uid, rid)): AxumPath<(u64, u64, u64)>| async move {
                    ms.roles_removed.write().await.push((uid, rid));
                    if let Some(m) = ms.members.write().await.get_mut(&uid) {
                        let roles_vec: Vec<String> = m
                            .roles
                            .iter()
                            .filter(|r| r.get() != rid)
                            .map(|r| r.get().to_string())
                            .collect();
                        m.roles = serde_json::from_value(json!(roles_vec)).unwrap();
                    }
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/api/v10/guilds/{gid}/bans/{uid}",
            put(|AxumState(ms): AxumState<MockDiscordState>| async move {
                ms.bans_issued.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/api/v10/users/@me/channels",
            post(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                )
            }),
        )
        .route(
            "/api/v10/channels/{cid}",
            get(
                |AxumState(ms): AxumState<MockDiscordState>, AxumPath(cid): AxumPath<u64>| async move {
                    match ms.channels.get(&cid) {
                        Some(ch) => (StatusCode::OK, Json(serde_json::to_value(ch).unwrap())),
                        None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10003, "message": "Unknown Channel" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/api/v10/channels/{cid}/messages",
            post(
                |AxumState(ms): AxumState<MockDiscordState>, AxumPath(cid): AxumPath<u64>| async move {
                    ms.channel_messages.fetch_add(1, Ordering::SeqCst);
                    let mut msg = Message::default();
                    msg.id = MessageId::new(1_720_000_000_000_000_001);
                    msg.channel_id = ChannelId::new(cid).into();
                    (StatusCode::OK, Json(serde_json::to_value(&msg).unwrap()))
                },
            ),
        )
        .with_state(mock_state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    }));

    let token: serenity::Token = "Bot.wave-b-test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .client(client)
            .proxy(format!("http://{addr}"))
            .ratelimiter_disabled(true)
            .build(),
    );

    let cache = Arc::new(Cache::default());
    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-wave-b-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);
    update_guild_cache(&cache, &roles, &members, &channels_vec);

    state
        .mark_bot_ready(
            "wlm-wave-b-bot".to_string(),
            BOT_UID,
            DiscordHandle {
                http,
                cache: cache.clone(),
            },
        )
        .await;

    (mock_state, cache, server)
}

async fn test_state_with_env(extra: HashMap<String, String>) -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-b-test-session-secret-0123456789abcdef0123456789".into(),
    );
    env.insert("DONATION_CLAIM_HASH_SECRET".into(), HASH_SECRET.into());
    env.insert("GIVEBUTTER_WEBHOOK_SECRET".into(), WEBHOOK_SECRET.into());
    env.extend(extra);
    let config = AppConfig::from_map(&env);
    let mut state = AppState::new(pool, config, vec![], CancellationToken::new());
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let _ = db::guilds::upsert_guild(&state.pool, GUILD_ID, "Wave B Chaos Guild", None, true).await;
    let _ = db::guilds::set_primary_guild(&state.pool, GUILD_ID).await;
    state
}

async fn send_raw_request(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    content_type: Option<&str>,
    raw_body: Option<Vec<u8>>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = match raw_body {
        Some(bytes) => builder.body(Body::from(bytes)).unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body_bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&body_bytes).into_owned())
}

#[tokio::test]
async fn chaos_02_waiting_room_blocks_supporter_role_until_approval_then_grants_automatically() {
    let state = test_state_with_env(HashMap::new()).await;

    // Configure Waiting Room (`approval_ready() == true`) and Supporter role.
    db::settings::upsert_guild_settings(
        &state.pool,
        GUILD_ID,
        &UpdateGuildSettings {
            approval_enabled: Some(true),
            approval_waiting_room_channel_id: Some(CH_WAITING_ROOM),
            approval_unapproved_role_id: Some(ROLE_UNAPPROVED),
            approval_member_role_id: Some(ROLE_MEMBER),
            mod_log_channel_id: Some(CH_MOD_LOG),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(GUILD_ID);
    assert!(state.guild_config(GUILD_ID).await.approval_ready());

    let settings = db::donations::upsert_settings(
        &state.pool,
        GUILD_ID,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: state.config.givebutter_donation_url.clone(),
            supporter_role_id: Some(ROLE_SUPPORTER),
            alert_channel_id: Some(CH_MOD_LOG),
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: false,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();

    let roles = vec![
        make_role(GUILD_ID, "@everyone", 0, Permissions::empty()),
        make_role(ROLE_UNAPPROVED, "Waiting Room", 1, Permissions::empty()),
        make_role(ROLE_MEMBER, "Member", 2, Permissions::empty()),
        make_role(ROLE_SUPPORTER, "Supporter", 5, Permissions::empty()),
        make_role(ROLE_ADMIN, "Admin", 30, Permissions::ADMINISTRATOR),
        make_role(ROLE_BOT_TOP, "Bot", 50, Permissions::ADMINISTRATOR),
    ];
    let members = vec![
        make_member(BOT_UID, "wlm-wave-b-bot", &[ROLE_BOT_TOP]),
        make_member(ADMIN_UID, "staff-admin", &[ROLE_ADMIN]),
        make_member(UNAPPROVED_DONOR_UID, "waiting-donor", &[ROLE_UNAPPROVED]),
        make_member(ROLELESS_DONOR_UID, "fresh-join-donor", &[]),
        make_member(APPROVED_DONOR_UID, "approved-donor", &[ROLE_MEMBER]),
    ];

    let (mock, _cache, _server) = attach_mock_discord(&state, roles, members).await;

    // Create verified donor links for all three users.
    let mut link_ids = HashMap::new();
    for (uid, email) in [
        (UNAPPROVED_DONOR_UID, "waiting.donor@example.org"),
        (ROLELESS_DONOR_UID, "roleless.donor@example.org"),
        (APPROVED_DONOR_UID, "approved.donor@example.org"),
    ] {
        let res = db::donations::create_or_reactivate_admin_link(
            &state.pool,
            GUILD_ID,
            uid,
            email,
            ADMIN_UID,
            true,
            HASH_SECRET,
        )
        .await
        .unwrap();
        link_ids.insert(uid, res.link.id);
    }

    // 1. Unapproved member in Waiting Room must NOT receive `@Supporter` via direct grant,
    //    cross-guild grant, or join/approval resync.
    assert!(
        !grant_supporter_role_and_notify(
            &state,
            GUILD_ID,
            UNAPPROVED_DONOR_UID,
            link_ids[&UNAPPROVED_DONOR_UID],
            &settings,
            "Self-service claim while unapproved",
        )
        .await
    );
    assert_eq!(
        grant_supporter_role_across_participating_guilds(
            &state,
            UNAPPROVED_DONOR_UID,
            "Cross-guild claim while unapproved",
        )
        .await,
        0
    );
    let handle = state.discord_handle().await.unwrap();
    assert!(
        !resync_supporter_role_for_approved_member(
            &handle.http,
            &handle.cache,
            GuildId::new(GUILD_ID),
            UserId::new(UNAPPROVED_DONOR_UID),
            &[RoleId::new(ROLE_UNAPPROVED)],
            &state,
        )
        .await
    );

    // 2. Roleless newcomer (fresh join before Unapproved arrives) must also be deferred.
    assert!(
        !grant_supporter_role_and_notify(
            &state,
            GUILD_ID,
            ROLELESS_DONOR_UID,
            link_ids[&ROLELESS_DONOR_UID],
            &settings,
            "Join resync while missing Member role",
        )
        .await
    );
    assert!(
        !resync_supporter_role_for_approved_member(
            &handle.http,
            &handle.cache,
            GuildId::new(GUILD_ID),
            UserId::new(ROLELESS_DONOR_UID),
            &[],
            &state,
        )
        .await
    );

    // Confirm ZERO Supporter role grants were sent for either unapproved/roleless donor.
    {
        let added = mock.roles_added.read().await;
        assert!(
            !added.iter().any(|(uid, rid)| (*uid == UNAPPROVED_DONOR_UID
                || *uid == ROLELESS_DONOR_UID)
                && *rid == ROLE_SUPPORTER),
            "unapproved donors must never receive Supporter role before approval: {added:?}"
        );
    }

    // 3. Already-approved donor receives `@Supporter` cleanly.
    assert!(
        grant_supporter_role_and_notify(
            &state,
            GUILD_ID,
            APPROVED_DONOR_UID,
            link_ids[&APPROVED_DONOR_UID],
            &settings,
            "Approved member claim",
        )
        .await
    );
    assert!(
        mock.roles_added
            .read()
            .await
            .contains(&(APPROVED_DONOR_UID, ROLE_SUPPORTER))
    );

    // 4. Staff approves `UNAPPROVED_DONOR_UID` -> approval finalization MUST automatically
    //    grant `@Supporter` and stamp `role_synced_at`!
    let approval_outcome = approve_member_with_handle(
        &handle.http,
        &handle.cache,
        GuildId::new(GUILD_ID),
        UserId::new(UNAPPROVED_DONOR_UID),
        &[RoleId::new(ROLE_UNAPPROVED)],
        Some(ADMIN_UID),
        Some("Staff Admin"),
        &state,
    )
    .await
    .unwrap();
    assert!(matches!(approval_outcome, ApprovalOutcome::Approved { .. }));

    let added_after_approval = mock.roles_added.read().await.clone();
    let removed_after_approval = mock.roles_removed.read().await.clone();
    assert!(
        added_after_approval.contains(&(UNAPPROVED_DONOR_UID, ROLE_MEMBER)),
        "expected Member role grant on approval: {added_after_approval:?}"
    );
    assert!(
        removed_after_approval.contains(&(UNAPPROVED_DONOR_UID, ROLE_UNAPPROVED)),
        "expected Unapproved role removal on approval: {removed_after_approval:?}"
    );
    assert!(
        added_after_approval.contains(&(UNAPPROVED_DONOR_UID, ROLE_SUPPORTER)),
        "verified donor MUST automatically receive Supporter role upon approval: {added_after_approval:?}"
    );

    let synced_link =
        db::donations::get_link_by_id(&state.pool, GUILD_ID, link_ids[&UNAPPROVED_DONOR_UID])
            .await
            .unwrap()
            .unwrap();
    assert!(
        synced_link.role_synced_at.is_some(),
        "role_synced_at should be stamped once post-approval Supporter sync succeeds"
    );
}

#[tokio::test]
async fn chaos_04_unmanageable_supporter_role_stays_unsynced_and_retries_after_fix() {
    let state = test_state_with_env(HashMap::new()).await;

    db::donations::upsert_settings(
        &state.pool,
        GUILD_ID,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: state.config.givebutter_donation_url.clone(),
            supporter_role_id: Some(ROLE_SUPPORTER),
            alert_channel_id: Some(CH_MOD_LOG),
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: false,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();

    // Start with an UNSAFE Supporter role carrying a dangerous moderation permission.
    let unsafe_roles = vec![
        make_role(GUILD_ID, "@everyone", 0, Permissions::empty()),
        make_role(ROLE_MEMBER, "Member", 2, Permissions::empty()),
        make_role(ROLE_SUPPORTER, "Supporter", 5, Permissions::MANAGE_MESSAGES),
        make_role(ROLE_BOT_TOP, "Bot", 50, Permissions::ADMINISTRATOR),
    ];
    let members = vec![
        make_member(BOT_UID, "wlm-wave-b-bot", &[ROLE_BOT_TOP]),
        make_member(
            REFUNDED_DONOR_UID,
            "refunded-donor",
            &[ROLE_MEMBER, ROLE_SUPPORTER],
        ),
    ];
    let channels_vec = vec![
        make_channel(CH_WAITING_ROOM, "waiting-room"),
        make_channel(CH_MOD_LOG, "mod-log"),
    ];

    let (mock, cache, _server) = attach_mock_discord(&state, unsafe_roles, members.clone()).await;

    let created = db::donations::create_or_reactivate_admin_link(
        &state.pool,
        GUILD_ID,
        REFUNDED_DONOR_UID,
        "refunded.donor@example.org",
        ADMIN_UID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();
    // Revoke the link (simulating full refund); `role_synced_at` is NULL until Discord confirms removal.
    let (revoked_link, _) = db::donations::revoke_link_by_id(
        &state.pool,
        GUILD_ID,
        created.link.id,
        ADMIN_UID,
        Some("Automatically revoked after full Givebutter refund/chargeback"),
    )
    .await
    .unwrap();
    assert!(revoked_link.role_synced_at.is_none());

    // 1. With dangerous permission on `@Supporter`, revocation MUST report `all_guilds_confirmed = false`
    //    and MUST NOT stamp `role_synced_at`!
    let outcome_unsafe = revoke_supporter_role_across_participating_guilds_checked(
        &state,
        REFUNDED_DONOR_UID,
        "Auto-revoked after full refund",
    )
    .await;
    assert_eq!(outcome_unsafe.removed_count, 0);
    assert!(
        !outcome_unsafe.all_guilds_confirmed,
        "unmanageable Supporter role must set all_guilds_confirmed = false so reconciler keeps retrying"
    );
    assert!(mock.roles_removed.read().await.is_empty());

    // 2. With Supporter role positioned ABOVE the bot's highest role, it MUST also remain unconfirmed.
    let above_bot_roles = vec![
        make_role(GUILD_ID, "@everyone", 0, Permissions::empty()),
        make_role(ROLE_MEMBER, "Member", 2, Permissions::empty()),
        make_role(ROLE_BOT_TOP, "Bot", 20, Permissions::ADMINISTRATOR),
        make_role(ROLE_SUPPORTER, "Supporter", 40, Permissions::empty()),
    ];
    update_guild_cache(&cache, &above_bot_roles, &members, &channels_vec);
    let outcome_hierarchy = revoke_supporter_role_across_participating_guilds_checked(
        &state,
        REFUNDED_DONOR_UID,
        "Auto-revoked after full refund",
    )
    .await;
    assert_eq!(outcome_hierarchy.removed_count, 0);
    assert!(
        !outcome_hierarchy.all_guilds_confirmed,
        "Supporter role above bot hierarchy must set all_guilds_confirmed = false"
    );

    // Pending cleanup queue still contains the refunded donor.
    let still_pending =
        db::donations::list_revoked_members_needing_role_cleanup(&state.pool, &[GUILD_ID])
            .await
            .unwrap();
    assert_eq!(still_pending.len(), 1);
    assert_eq!(still_pending[0].member_id, REFUNDED_DONOR_UID);

    // 3. Once staff fixes `@Supporter` back to a safe cosmetic role below the bot, retry succeeds!
    let fixed_roles = vec![
        make_role(GUILD_ID, "@everyone", 0, Permissions::empty()),
        make_role(ROLE_MEMBER, "Member", 2, Permissions::empty()),
        make_role(ROLE_SUPPORTER, "Supporter", 5, Permissions::empty()),
        make_role(ROLE_BOT_TOP, "Bot", 50, Permissions::ADMINISTRATOR),
    ];
    update_guild_cache(&cache, &fixed_roles, &members, &channels_vec);

    let outcome_fixed = revoke_supporter_role_across_participating_guilds_checked(
        &state,
        REFUNDED_DONOR_UID,
        "Auto-revoked after full refund",
    )
    .await;
    assert_eq!(outcome_fixed.removed_count, 1);
    assert!(outcome_fixed.all_guilds_confirmed);
    assert!(
        mock.roles_removed
            .read()
            .await
            .contains(&(REFUNDED_DONOR_UID, ROLE_SUPPORTER))
    );

    db::donations::mark_revoked_links_role_synced_for_member(
        &state.pool,
        &[GUILD_ID],
        REFUNDED_DONOR_UID,
    )
    .await
    .unwrap();
    let after_cleanup =
        db::donations::list_revoked_members_needing_role_cleanup(&state.pool, &[GUILD_ID])
            .await
            .unwrap();
    assert!(after_cleanup.is_empty());
}

#[tokio::test]
async fn perf_07_batched_givebutter_page_upsert_streaming_and_shutdown_cancellation() {
    // Part A: Direct `upsert_donation_records_batch` across multiple 100-row chunks + intra-batch dedup.
    let batch_state = test_state_with_env(HashMap::new()).await;
    let mut batch_inputs: Vec<UpsertDonationRecordInput> = (1..=225)
        .map(|i| {
            let email = format!("donor{i}@example.org");
            UpsertDonationRecordInput {
                guild_id: GUILD_ID,
                provider: "givebutter".to_string(),
                external_transaction_id: format!("tx_batch_{i:04}"),
                donor_email_hash: Some(hash_donor_email(&email, HASH_SECRET).unwrap()),
                masked_email: Some(mask_email(&email)),
                amount_cents: 2_500,
                refunded_cents: 0,
                currency: "USD".to_string(),
                status: "succeeded".to_string(),
                is_recurring: i % 5 == 0,
                campaign_code: Some("wlmn".to_string()),
                donated_at: "2026-12-01T12:00:00Z".to_string(),
                refunded_at: None,
                source: "reconciliation".to_string(),
            }
        })
        .collect();
    // Duplicate key inside the same batch with a full refund update must merge monotonically
    // instead of failing PostgreSQL with SQLSTATE 21000.
    batch_inputs.push(UpsertDonationRecordInput {
        guild_id: GUILD_ID,
        provider: "givebutter".to_string(),
        external_transaction_id: "tx_batch_0001".to_string(),
        donor_email_hash: batch_inputs[0].donor_email_hash.clone(),
        masked_email: batch_inputs[0].masked_email.clone(),
        amount_cents: 2_500,
        refunded_cents: 2_500,
        currency: "USD".to_string(),
        status: "refunded".to_string(),
        is_recurring: false,
        campaign_code: None,
        donated_at: "2026-12-01T12:00:00Z".to_string(),
        refunded_at: Some("2026-12-02T00:00:00Z".to_string()),
        source: "reconciliation".to_string(),
    });

    let first_batch = upsert_donation_records_batch(&batch_state.pool, &batch_inputs)
        .await
        .unwrap();
    assert_eq!(first_batch.records_upserted, 225);
    assert_eq!(first_batch.inserted_count, 225);
    assert_eq!(first_batch.drift_count, 225);
    assert_eq!(first_batch.refunds_processed, 1);
    assert_eq!(first_batch.refunded_email_hashes.len(), 1);
    assert_eq!(
        db::donations::count_ledger_records(&batch_state.pool, GUILD_ID)
            .await
            .unwrap(),
        225
    );

    // Idempotent re-run reports zero drift and zero new refund transitions.
    let second_batch = upsert_donation_records_batch(&batch_state.pool, &batch_inputs)
        .await
        .unwrap();
    assert_eq!(second_batch.records_upserted, 225);
    assert_eq!(second_batch.inserted_count, 0);
    assert_eq!(second_batch.drift_count, 0);
    assert_eq!(second_batch.refunds_processed, 0);

    // Transition 3 additional transactions to refunded and verify exact transition counts.
    let refund_updates: Vec<UpsertDonationRecordInput> = (2..=4)
        .map(|i| {
            let mut row = batch_inputs[i - 1].clone();
            row.refunded_cents = 2_500;
            row.status = "refunded".to_string();
            row.refunded_at = Some("2026-12-03T12:00:00Z".to_string());
            row
        })
        .collect();
    let refund_batch = upsert_donation_records_batch(&batch_state.pool, &refund_updates)
        .await
        .unwrap();
    assert_eq!(refund_batch.drift_count, 3);
    assert_eq!(refund_batch.refunds_processed, 3);
    assert_eq!(refund_batch.refunded_email_hashes.len(), 3);

    // Part B: Multi-page streaming reconciliation (4 pages x 60 rows, including cross-page dedup & refunds).
    let stream_pages_hit = Arc::new(AtomicUsize::new(0));
    let stream_pages_hit_clone = stream_pages_hit.clone();
    let stream_app = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let hits = stream_pages_hit_clone.clone();
            async move {
                let page: usize = params
                    .get("page")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);
                hits.fetch_add(1, Ordering::SeqCst);
                let mut data = Vec::new();
                if page == 2 {
                    // Inject a cross-page duplicate of page 1's first transaction; must be deduplicated!
                    data.push(json!({
                        "id": "gb_stream_p1_001",
                        "amount": 15.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T10:00:00Z",
                        "contact": { "email": "stream1_1@example.org" }
                    }));
                }
                for idx in 1..=60usize {
                    let is_refund = page == 3 && idx <= 2;
                    data.push(json!({
                        "id": format!("gb_stream_p{page}_{idx:03}"),
                        "amount": 15.0,
                        "refunded_amount": if is_refund { 15.0 } else { 0.0 },
                        "currency": "USD",
                        "status": if is_refund { "refunded" } else { "succeeded" },
                        "created_at": "2026-12-01T10:00:00Z",
                        "contact": { "email": format!("stream{page}_{idx}@example.org") }
                    }));
                }
                Json(json!({
                    "data": data,
                    "meta": { "current_page": page, "last_page": 4, "total": 240 },
                    "links": { "next": if page < 4 { json!(format!("?page={}", page + 1)) } else { Value::Null } }
                }))
            }
        }),
    );
    let stream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stream_addr = stream_listener.local_addr().unwrap();
    let _stream_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(stream_listener, stream_app).await;
    }));

    let mut env = HashMap::new();
    env.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    env.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{stream_addr}"),
    );
    let stream_state = test_state_with_env(env).await;

    let run1 = run_donation_reconciliation(&stream_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(stream_pages_hit.load(Ordering::SeqCst), 4);
    assert_eq!(run1.status, "drift_detected");
    assert_eq!(run1.provider_count, 240);
    assert_eq!(run1.records_upserted, 240);
    assert_eq!(run1.drift_count, 240);
    assert_eq!(run1.refunds_processed, 2);
    assert_eq!(run1.ledger_count, 240);
    assert!(run1.error_message.is_none());

    // Second run against the exact same 4 pages finds zero drift.
    let run2 = run_donation_reconciliation(&stream_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(run2.status, "ok");
    assert_eq!(run2.drift_count, 0);
    assert_eq!(run2.refunds_processed, 0);
    assert_eq!(run2.records_upserted, 240);

    // Part C: Graceful shutdown cancellation stops streaming immediately between pages without
    // fetching remaining pages or spamming `#mod-log`.
    let shutdown_pages_hit = Arc::new(AtomicUsize::new(0));
    let shutdown_token = CancellationToken::new();
    let shutdown_for_mock = shutdown_token.clone();
    let shutdown_hits_clone = shutdown_pages_hit.clone();
    let cancel_app = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let hits = shutdown_hits_clone.clone();
            let cancel = shutdown_for_mock.clone();
            async move {
                let page: usize = params
                    .get("page")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);
                hits.fetch_add(1, Ordering::SeqCst);
                if page == 2 {
                    // Simulate SIGTERM arriving while page 2 is served!
                    cancel.cancel();
                }
                let data: Vec<Value> = (1..=25usize)
                    .map(|idx| {
                        json!({
                            "id": format!("gb_cancel_p{page}_{idx:03}"),
                            "amount": 10.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "created_at": "2026-12-01T10:00:00Z",
                            "contact": { "email": format!("cancel{page}_{idx}@example.org") }
                        })
                    })
                    .collect();
                Json(json!({
                    "data": data,
                    "meta": { "current_page": page, "last_page": 10, "total": 250 },
                    "links": { "next": if page < 10 { json!(format!("?page={}", page + 1)) } else { Value::Null } }
                }))
            }
        }),
    );
    let cancel_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cancel_addr = cancel_listener.local_addr().unwrap();
    let _cancel_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(cancel_listener, cancel_app).await;
    }));

    let cancel_pool = test_pool().await;
    let mut cancel_env = HashMap::new();
    cancel_env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    cancel_env.insert(
        "SESSION_SECRET".into(),
        "wave-b-cancel-session-secret-0123456789abcdef0123456".into(),
    );
    cancel_env.insert("DONATION_CLAIM_HASH_SECRET".into(), HASH_SECRET.into());
    cancel_env.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    cancel_env.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{cancel_addr}"),
    );
    let mut cancel_state = AppState::new(
        cancel_pool,
        AppConfig::from_map(&cancel_env),
        vec![],
        shutdown_token,
    );
    cancel_state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let _ = db::guilds::upsert_guild(
        &cancel_state.pool,
        GUILD_ID,
        "Wave B Cancel Guild",
        None,
        true,
    )
    .await;
    let _ = db::guilds::set_primary_guild(&cancel_state.pool, GUILD_ID).await;
    db::donations::upsert_settings(
        &cancel_state.pool,
        GUILD_ID,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: cancel_state.config.givebutter_donation_url.clone(),
            supporter_role_id: Some(ROLE_SUPPORTER),
            alert_channel_id: Some(CH_MOD_LOG),
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: false,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();
    let (cancel_mock_discord, _cache, _disc_srv) = attach_mock_discord(
        &cancel_state,
        vec![make_role(
            ROLE_BOT_TOP,
            "Bot",
            50,
            Permissions::ADMINISTRATOR,
        )],
        vec![make_member(BOT_UID, "wlm-wave-b-bot", &[ROLE_BOT_TOP])],
    )
    .await;

    let cancelled_run = run_donation_reconciliation(&cancel_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(
        shutdown_pages_hit.load(Ordering::SeqCst),
        2,
        "reconciliation MUST stop between pages after shutdown cancellation and never fetch pages 3..=10"
    );
    assert_eq!(cancelled_run.status, "failed");
    assert!(cancelled_run.completed_at.is_some());
    assert!(
        cancelled_run
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("graceful shutdown")),
        "expected graceful shutdown note, got {:?}",
        cancelled_run.error_message
    );
    // Page 1 (25 records) was committed before page 2 triggered cancellation; page 2 may either
    // cancel right before JSON parse or commit before page 3 check — in both cases <= 50 rows and >= 25 rows.
    let saved_count = db::donations::count_ledger_records(&cancel_state.pool, GUILD_ID)
        .await
        .unwrap();
    assert!(
        (25..=50).contains(&saved_count),
        "expected partial page commits (25..=50 rows), got {saved_count}"
    );
    assert_eq!(
        cancel_mock_discord.channel_messages.load(Ordering::SeqCst),
        0,
        "graceful shutdown must not spam #mod-log with reconciliation failure cards"
    );
}

#[tokio::test]
async fn chaos_09_nul_byte_sanitization_and_http_400_middleware_preserves_givebutter_webhooks() {
    // 1. Pure helpers strip embedded NULs cleanly.
    assert_eq!(strip_nul_bytes("Spam\0paste\0!"), "Spampaste!");
    assert_eq!(normalize_reason("Spam\0paste", 450), "Spampaste");
    assert_eq!(normalize_reason("  \0\0\t\0  ", 450), "No reason provided");

    let state = test_state_with_env(HashMap::new()).await;
    let (mock_discord, _cache, _disc_srv) = attach_mock_discord(
        &state,
        vec![
            make_role(GUILD_ID, "@everyone", 0, Permissions::empty()),
            make_role(ROLE_MEMBER, "Member", 2, Permissions::empty()),
            make_role(ROLE_ADMIN, "Admin", 30, Permissions::ADMINISTRATOR),
            make_role(ROLE_BOT_TOP, "Bot", 50, Permissions::ADMINISTRATOR),
        ],
        vec![
            make_member(BOT_UID, "wlm-wave-b-bot", &[ROLE_BOT_TOP]),
            make_member(ADMIN_UID, "admin", &[ROLE_ADMIN]),
            make_member(APPROVED_DONOR_UID, "qa-member", &[ROLE_MEMBER]),
            make_member(TARGET_BAN_UID, "target-user", &[ROLE_MEMBER]),
        ],
    )
    .await;

    // 2. Direct DB moderation writes strip `\0` instead of failing with PostgreSQL SQLSTATE 22021.
    let reserved_id = db::moderation::reserve_case_id(&state.pool).await.unwrap();
    let case_id = db::moderation::record_case_with_id(
        &state.pool,
        reserved_id,
        GUILD_ID,
        "temp\0ban",
        Some(TARGET_BAN_UID),
        None,
        ADMIN_UID,
        "Spam\0paste (Dashboard)",
        "conduct",
        5,
        Some(60),
    )
    .await
    .unwrap();
    assert_eq!(case_id, reserved_id);

    let case2_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "kick",
        Some(TARGET_BAN_UID),
        None,
        ADMIN_UID,
        "Bad\0behavior",
    )
    .await
    .unwrap();
    assert!(case2_id > 0);

    let (logs, total) = db::moderation::list_actions_filtered(
        &state.pool,
        GUILD_ID,
        &ModerationLogFilter {
            search: Some("Spam\0paste"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(logs[0].action, "tempban");
    assert_eq!(logs[0].reason, "Spampaste (Dashboard)");
    assert!(!logs[0].reason.contains('\0'));

    // 3. Seed a Q&A category so Public Q&A routes exercise real DB queries end-to-end.
    let cat = db::qa::create_category(
        &state.pool,
        GUILD_ID,
        "General Questions",
        Some("Community Q&A"),
        1,
        None,
        ADMIN_UID,
    )
    .await
    .unwrap();

    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-wave-b-admin", ADMIN_UID, true, true, true)
            .await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-wave-b-member", APPROVED_DONOR_UID, true)
            .await;

    // 4. Query-string `%00` is rejected cleanly with 400 (`invalid_input`) across both direct
    //    and `/api/guilds/{id}/...` routes (instead of PostgreSQL 500!).
    for uri in [
        "/api/public/qa/questions?q=%00".to_string(),
        "/api/public/qa/questions?q=hello%00world".to_string(),
        format!("/api/guilds/{GUILD_ID}/public/qa/questions?q=%00"),
    ] {
        let (status, body) = send_raw_request(&app, Method::GET, &uri, None, None, None, &[]).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "expected 400 for NUL query URI {uri}, got {status}: {body}"
        );
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["code"], "invalid_input");
    }

    // Literal double-encoded `%2500` decodes to ASCII `"%00"` (NOT a NUL byte) -> allowed!
    let (status_ok, _) = send_raw_request(
        &app,
        Method::GET,
        "/api/public/qa/questions?q=%2500",
        None,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status_ok, StatusCode::OK);

    // 5. JSON `\u0000` in Public Q&A POST returns 400 (`invalid_input`) instead of 500.
    let (qa_nul_status, qa_nul_body) = send_raw_request(
        &app,
        Method::POST,
        "/api/public/qa/questions",
        Some(&member_cookie),
        Some("application/json"),
        Some(
            format!(
                r#"{{"category_id":{},"title":"Broken\u0000title","body":"Valid question body text"}}"#,
                cat.id
            )
            .into_bytes(),
        ),
        &[("x-requested-with", "fetch")],
    )
    .await;
    assert_eq!(qa_nul_status, StatusCode::BAD_REQUEST, "{qa_nul_body}");
    let qa_nul_json: Value = serde_json::from_str(&qa_nul_body).unwrap();
    assert_eq!(qa_nul_json["code"], "invalid_input");

    // 6. JSON `\u0000` in `POST /api/members/{uid}/ban` is rejected with 400 BEFORE Discord ban runs!
    let (ban_nul_status, ban_nul_body) = send_raw_request(
        &app,
        Method::POST,
        &format!("/api/members/{TARGET_BAN_UID}/ban"),
        Some(&admin_cookie),
        Some("application/json"),
        Some(br#"{"reason":"Spam\u0000paste","duration_minutes":60}"#.to_vec()),
        &[("x-requested-with", "fetch")],
    )
    .await;
    assert_eq!(ban_nul_status, StatusCode::BAD_REQUEST, "{ban_nul_body}");
    let ban_nul_json: Value = serde_json::from_str(&ban_nul_body).unwrap();
    assert_eq!(ban_nul_json["code"], "invalid_input");
    assert_eq!(
        mock_discord.bans_issued.load(Ordering::SeqCst),
        0,
        "Discord ban MUST NOT be executed when request contains NUL bytes"
    );

    // 7. Escaped literal `\\u0000` in JSON text (talking ABOUT `\u0000`, not an actual NUL char)
    //    is NOT falsely rejected.
    let (escaped_status, escaped_body) = send_raw_request(
        &app,
        Method::POST,
        "/api/public/qa/questions",
        Some(&member_cookie),
        Some("application/json"),
        Some(
            format!(
                r#"{{"category_id":{},"title":"How to avoid \\u0000 in SQL","body":"Escaped \\u0000 should be accepted cleanly."}}"#,
                cat.id
            )
            .into_bytes(),
        ),
        &[("x-requested-with", "fetch")],
    )
    .await;
    assert_eq!(
        escaped_status,
        StatusCode::CREATED,
        "escaped literal \\\\u0000 must not false-positive: {escaped_body}"
    );

    // 8. `POST /api/webhooks/givebutter` bypasses the NUL middleware completely so raw bytes and
    //    signing-secret verification remain 100% untouched.
    let webhook_payload = json!({
        "id": "evt_wave_b_wh_1",
        "event": "transaction.succeeded",
        "data": {
            "id": "tx_wave_b_wh_1",
            "amount": 25.0,
            "currency": "USD",
            "status": "succeeded",
            "created_at": "2026-12-07T12:00:00Z",
            "contact": { "email": "webhook.donor@example.org" }
        }
    })
    .to_string();

    // Missing/bad signature still returns 401.
    let (wh_unauth, _) = send_raw_request(
        &app,
        Method::POST,
        "/api/webhooks/givebutter",
        None,
        Some("application/json"),
        Some(webhook_payload.as_bytes().to_vec()),
        &[("Signature", "wrong-secret")],
    )
    .await;
    assert_eq!(wh_unauth, StatusCode::UNAUTHORIZED);

    // Valid signature returns 200 OK and persists the donation.
    let (wh_ok, wh_ok_body) = send_raw_request(
        &app,
        Method::POST,
        "/api/webhooks/givebutter",
        None,
        Some("application/json"),
        Some(webhook_payload.as_bytes().to_vec()),
        &[("Signature", WEBHOOK_SECRET)],
    )
    .await;
    assert_eq!(wh_ok, StatusCode::OK, "{wh_ok_body}");

    // Even a signed Givebutter webhook containing `\u0000` inside an ignored/custom JSON field
    // passes through untouched to webhook verification (NEVER rejected with 400 by the NUL layer!).
    let webhook_with_nul_note = br#"{"id":"evt_wave_b_wh_2","event":"contact.updated","data":{"id":99,"note":"hello\u0000world"}}"#;
    let (wh_nul_ok, wh_nul_body) = send_raw_request(
        &app,
        Method::POST,
        "/api/webhooks/givebutter",
        None,
        Some("application/json"),
        Some(webhook_with_nul_note.to_vec()),
        &[("Signature", WEBHOOK_SECRET)],
    )
    .await;
    assert_eq!(
        wh_nul_ok,
        StatusCode::OK,
        "Givebutter webhook raw bytes & signature verification must remain 100% untouched: {wh_nul_body}"
    );
}
