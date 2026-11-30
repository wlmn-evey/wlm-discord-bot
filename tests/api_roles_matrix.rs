mod common;

use std::cmp::Reverse;
use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use poise::serenity_prelude::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::{
    compute_role_channel_access, validate_channel_overwrite_bits, validate_role_position_updates,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

#[test]
fn compute_role_channel_access_follows_discord_overwrite_precedence() {
    let everyone_base = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::ADD_REACTIONS
        | Permissions::CONNECT
        | Permissions::SPEAK;

    // 1. Administrator always bypasses explicit channel denies.
    let admin_cell = compute_role_channel_access(
        false,
        Permissions::ADMINISTRATOR,
        everyone_base,
        Some((
            Permissions::empty(),
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        )),
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        false,
    );
    assert_eq!(admin_cell.level, "admin");
    assert!(admin_cell.can_view);
    assert!(admin_cell.can_send);
    assert!(admin_cell.has_explicit_overwrite);

    // 2. Private staff channel: @everyone denied VIEW_CHANNEL, @Moderator explicitly allowed VIEW_CHANNEL.
    let everyone_hidden = compute_role_channel_access(
        true,
        everyone_base,
        everyone_base,
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        None,
        false,
    );
    assert_eq!(everyone_hidden.level, "none");
    assert!(!everyone_hidden.can_view);
    assert!(!everyone_hidden.can_send);
    assert!(everyone_hidden.has_explicit_overwrite);

    let mod_allowed = compute_role_channel_access(
        false,
        Permissions::MANAGE_MESSAGES,
        everyone_base,
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        Some((Permissions::VIEW_CHANNEL, Permissions::empty())),
        false,
    );
    assert_eq!(mod_allowed.level, "read_write");
    assert!(mod_allowed.can_view);
    assert!(mod_allowed.can_send);
    assert!(mod_allowed.can_manage);
    assert!(mod_allowed.has_explicit_overwrite);

    // 3. Read-only announcement channel: @everyone denied SEND_MESSAGES, no role overwrite.
    let member_ro = compute_role_channel_access(
        false,
        Permissions::empty(),
        everyone_base,
        Some((Permissions::empty(), Permissions::SEND_MESSAGES)),
        None,
        false,
    );
    assert_eq!(member_ro.level, "read_only");
    assert!(member_ro.can_view);
    assert!(!member_ro.can_send);
    assert!(member_ro.can_read_history);
    assert!(!member_ro.has_explicit_overwrite);

    // 4. Voice channel: listen-only when SPEAK is denied, full when CONNECT + SPEAK are active.
    let voice_listen_only = compute_role_channel_access(
        false,
        Permissions::empty(),
        everyone_base,
        Some((Permissions::empty(), Permissions::SPEAK)),
        None,
        true,
    );
    assert_eq!(voice_listen_only.level, "read_only");
    assert!(voice_listen_only.can_view);
    assert!(voice_listen_only.can_connect);
    assert!(!voice_listen_only.can_speak);

    let voice_full =
        compute_role_channel_access(false, Permissions::empty(), everyone_base, None, None, true);
    assert_eq!(voice_full.level, "read_write");
    assert!(voice_full.can_connect);
    assert!(voice_full.can_speak);
}

#[test]
fn role_position_and_overwrite_validators_enforce_hierarchy_and_safety() {
    let guild_id = 1_000u64;
    let roles_by_id = HashMap::from([
        (guild_id, 0i16),
        (10, 1i16),
        (20, 5i16),
        (30, 8i16),
        (40, 12i16), // bot top
        (50, 15i16), // admin
    ]);
    let bot_top = (12i16, Reverse(40u64));
    let actor_top = Some((10i16, Reverse(35u64)));

    // Valid reorder strictly below both bot (12) and actor (10).
    assert!(
        validate_role_position_updates(
            guild_id,
            &[(10, 8), (30, 1)],
            &roles_by_id,
            bot_top,
            actor_top
        )
        .is_ok()
    );

    // Rejects empty, duplicates, @everyone, position <= 0, and unknown roles.
    assert!(validate_role_position_updates(guild_id, &[], &roles_by_id, bot_top, None).is_err());
    assert!(
        validate_role_position_updates(guild_id, &[(10, 2), (10, 3)], &roles_by_id, bot_top, None)
            .is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(guild_id, 1)], &roles_by_id, bot_top, None)
            .is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(10, 0)], &roles_by_id, bot_top, None).is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(999, 2)], &roles_by_id, bot_top, None).is_err()
    );

    // Rejects moving a role at/above bot ceiling or targeting >= bot_top_pos.
    assert!(
        validate_role_position_updates(guild_id, &[(40, 2)], &roles_by_id, bot_top, None).is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(50, 2)], &roles_by_id, bot_top, None).is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(10, 12)], &roles_by_id, bot_top, None).is_err()
    );

    // Rejects non-owner admin moving a role to/above actor_top_pos (10), while owner (None) can move to 11.
    assert!(
        validate_role_position_updates(guild_id, &[(10, 10)], &roles_by_id, bot_top, actor_top)
            .is_err()
    );
    assert!(
        validate_role_position_updates(guild_id, &[(10, 11)], &roles_by_id, bot_top, None).is_ok()
    );

    // Overwrite bitfield validation.
    let view = Permissions::VIEW_CHANNEL.bits().to_string();
    let send = Permissions::SEND_MESSAGES.bits().to_string();
    assert!(validate_channel_overwrite_bits(&view, &send).is_ok());
    assert!(validate_channel_overwrite_bits("0", "0").is_ok());
    // Overlapping allow & deny rejected.
    assert!(validate_channel_overwrite_bits(&view, &view).is_err());
    // Guild-only permissions rejected in channel overwrites.
    assert!(
        validate_channel_overwrite_bits(&Permissions::ADMINISTRATOR.bits().to_string(), "0")
            .is_err()
    );
    assert!(
        validate_channel_overwrite_bits("0", &Permissions::BAN_MEMBERS.bits().to_string()).is_err()
    );
    assert!(validate_channel_overwrite_bits("not-a-number", "0").is_err());
}

#[tokio::test]
async fn roles_matrix_and_mutation_endpoints_enforce_rbac_validation_and_offline_handling() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289u64;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-roles-matrix-0123456789abcdef".into(),
    );
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());

    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-sess-roles", 2001, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "adm-sess-roles", 2002, true, true, true).await;
    let router = api::build_router(state);

    // 1. Unauthenticated access to /api/roles/matrix is rejected (401).
    let unauth = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/roles/matrix")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. Authenticated Moderator can read /api/roles/matrix (read-only: actor_can_edit = false).
    let mod_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/roles/matrix")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_resp.status(), StatusCode::OK);
    let mod_body = mod_resp.into_body().collect().await.unwrap().to_bytes();
    let mod_json: serde_json::Value = serde_json::from_slice(&mod_body).unwrap();
    assert_eq!(mod_json["bot_connected"], false);
    assert_eq!(mod_json["actor_can_edit"], false);

    // 3. Moderator cannot reorder role priorities or edit overwrites (403).
    let mod_put = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/roles/positions")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"positions":[{"id":"123456789012345678","position":2}]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_put.status(), StatusCode::FORBIDDEN);

    let mod_ow = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/roles/channels/123456789012345678/overwrites/123456789012345679")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"allow":"1024","deny":"0"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_ow.status(), StatusCode::FORBIDDEN);

    // 4. Admin gets 400 for empty positions or invalid/guild-only overwrite bits, and 503 when bot is offline.
    let bad_empty = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/roles/positions")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"positions":[]}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_empty.status(), StatusCode::BAD_REQUEST);

    let offline_pos = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/roles/positions")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"positions":[{"id":"123456789012345678","position":2}]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline_pos.status(), StatusCode::SERVICE_UNAVAILABLE);

    let bad_guild_perm = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/roles/channels/123456789012345678/overwrites/123456789012345679")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"allow":"8","deny":"0"}"#)) // 8 = ADMINISTRATOR
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_guild_perm.status(), StatusCode::BAD_REQUEST);

    let offline_del = router
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/roles/channels/123456789012345678/overwrites/123456789012345679")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline_del.status(), StatusCode::SERVICE_UNAVAILABLE);
}
