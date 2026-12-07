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
    AuditContext, MatrixChannelDto, MatrixRoleDto, MemberAuditContext, MemberChannelAuditInput,
    MemberPermissionsProfileDto, audit_roles_and_permissions, compute_member_channel_cascade,
    compute_multi_role_channel_cascade, compute_role_channel_access, evaluate_and_audit_member,
    summarize_member_role_combos, validate_channel_overwrite_bits, validate_role_position_updates,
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
    assert_eq!(mod_json["conflicts"], serde_json::json!([]));
    assert_eq!(mod_json["role_combos"], serde_json::json!([]));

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

#[test]
fn multi_role_cascade_models_discord_allow_beats_deny_and_prerequisites() {
    let everyone_base = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::ATTACH_FILES
        | Permissions::CONNECT
        | Permissions::SPEAK;

    // 1. Peer roles clash: Muted denies SEND_MESSAGES, Member explicitly ALLOWS SEND_MESSAGES.
    //    Discord evaluates all role denies first, then all role allows — Allow wins!
    let clash = compute_multi_role_channel_cascade(
        everyone_base,
        &[Permissions::empty(), Permissions::empty()],
        None,
        &[
            (Permissions::empty(), Permissions::SEND_MESSAGES),
            (Permissions::SEND_MESSAGES, Permissions::empty()),
        ],
        false,
    );
    assert!(!clash.admin_bypass);
    assert!(clash.can_view);
    assert!(clash.can_send);
    assert!(clash.overridden_denies.contains(Permissions::SEND_MESSAGES));
    assert_eq!(clash.level, "read_write");

    // 2. When Member uses Inherit instead of Allow, Muted's Deny works!
    let fixed = compute_multi_role_channel_cascade(
        everyone_base,
        &[Permissions::empty(), Permissions::empty()],
        None,
        &[
            (Permissions::empty(), Permissions::SEND_MESSAGES),
            (Permissions::empty(), Permissions::empty()),
        ],
        false,
    );
    assert!(fixed.can_view);
    assert!(!fixed.can_send);
    assert!(
        !fixed
            .effective_permissions
            .contains(Permissions::ATTACH_FILES)
    );
    assert!(fixed.overridden_denies.is_empty());
    assert_eq!(fixed.level, "read_only");

    // 3. Missing VIEW_CHANNEL nullifies SEND_MESSAGES even when explicitly allowed.
    let no_view = compute_multi_role_channel_cascade(
        everyone_base,
        &[Permissions::empty()],
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        &[(Permissions::SEND_MESSAGES, Permissions::empty())],
        false,
    );
    assert!(!no_view.can_view);
    assert!(!no_view.can_send);
    assert_eq!(no_view.level, "none");

    // 4. Voice channel missing CONNECT nullifies SPEAK.
    let no_connect = compute_multi_role_channel_cascade(
        everyone_base,
        &[Permissions::empty()],
        Some((Permissions::empty(), Permissions::CONNECT)),
        &[(Permissions::SPEAK, Permissions::empty())],
        true,
    );
    assert!(no_connect.can_view);
    assert!(!no_connect.can_connect);
    assert!(!no_connect.can_speak);
    assert_eq!(no_connect.level, "read_only");

    // 5. Administrator bypasses all channel denies.
    let admin = compute_multi_role_channel_cascade(
        everyone_base,
        &[Permissions::ADMINISTRATOR],
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        &[(
            Permissions::empty(),
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        )],
        false,
    );
    assert!(admin.admin_bypass);
    assert!(admin.can_view);
    assert!(admin.can_send);
    assert_eq!(admin.level, "admin");
}

#[allow(clippy::too_many_arguments)]
fn make_test_role(
    id: &str,
    name: &str,
    position: i16,
    color: u32,
    perms: Permissions,
    role_kind: &str,
    badges: &[&str],
    member_count: usize,
) -> MatrixRoleDto {
    MatrixRoleDto {
        id: id.to_string(),
        name: name.to_string(),
        color,
        position,
        managed: false,
        hoist: false,
        mentionable: false,
        is_everyone: role_kind == "everyone",
        is_bot_top_role: role_kind == "bot",
        member_count,
        permissions: perms.bits().to_string(),
        permission_tags: vec![],
        role_kind: role_kind.to_string(),
        bot_badges: badges.iter().map(|s| (*s).to_string()).collect(),
        can_reorder: role_kind != "everyone",
        reorder_blocked_reason: None,
        is_position_tied: false,
        viewable_channels_count: 0,
        writable_channels_count: 0,
        permission_count: perms.bits().count_ones() as usize,
        permission_groups: vec![],
        dangerous_perms: vec![],
        channel_overwrite_count: 0,
        bot_usages: vec![],
        managed_source: None,
        editable_by_bot: false,
        editable_by_actor: false,
        edit_blocked_reason: None,
        deletable: false,
        delete_blocked_reason: None,
        cloneable: false,
        clone_blocked_reason: None,
    }
}

#[test]
fn audit_detects_conflicts_and_produces_actionable_fixes() {
    let everyone_base = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::CONNECT
        | Permissions::SPEAK;

    let r_admin = make_test_role(
        "10",
        "Admin",
        10,
        0x9933ff,
        Permissions::ADMINISTRATOR,
        "staff",
        &[],
        2,
    );
    let r_bot = make_test_role(
        "20",
        "WLM Bot",
        7,
        0x5865f2,
        Permissions::MANAGE_ROLES | Permissions::MANAGE_CHANNELS,
        "bot",
        &["Bot Top Role"],
        1,
    );
    let r_cosmetic_high = make_test_role(
        "25",
        "VIP Gold",
        8, // Above bot (7) and above Mod (6) -> cosmetic_above_staff!
        0xffcc00,
        Permissions::empty(),
        "cosmetic",
        &[],
        5,
    );
    let r_mod = make_test_role(
        "30",
        "Moderator",
        6,
        0x3498db,
        Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
        "staff",
        &["Flag Mod"],
        4,
    );
    let r_splatted = make_test_role(
        "35",
        "🍅 Splatted",
        3,
        0xe74c3c,
        Permissions::empty(),
        "splatted",
        &["🍅 Splatted"],
        1,
    );
    let r_waiting = make_test_role(
        "40",
        "Waiting Room",
        8, // Above bot (7) -> bot_ceiling error!
        0x95a5a6,
        Permissions::empty(),
        "onboarding",
        &["Waiting Room"],
        3,
    );
    let r_member = make_test_role(
        "50",
        "Member",
        4,
        0x2ecc71,
        Permissions::empty(),
        "onboarding",
        &["Member Role"],
        50,
    );
    let r_everyone = make_test_role("1", "@everyone", 0, 0, everyone_base, "everyone", &[], 60);

    let roles = vec![
        r_admin,
        r_cosmetic_high,
        r_waiting,
        r_bot,
        r_mod,
        r_member,
        r_splatted,
        r_everyone,
    ];

    let build_access = |ev_ow: Option<(Permissions, Permissions)>,
                        per_role: HashMap<&str, (Permissions, Permissions)>,
                        is_voice: bool| {
        let mut map = HashMap::new();
        for role in &roles {
            let role_perms = Permissions::from_bits_truncate(role.permissions.parse().unwrap());
            let row = per_role.get(role.id.as_str()).copied();
            let cell = compute_role_channel_access(
                role.is_everyone,
                role_perms,
                everyone_base,
                ev_ow,
                row,
                is_voice,
            );
            map.insert(role.id.clone(), cell);
        }
        map
    };

    // Category: locked (@everyone denies VIEW_CHANNEL)
    let cat_locked = MatrixChannelDto {
        id: "100".to_string(),
        name: "Private Category".to_string(),
        kind: "category".to_string(),
        position: 0,
        parent_id: None,
        parent_name: None,
        nsfw: false,
        bot_can_manage: true,
        synced_with_parent: None,
        member_overwrite_count: 0,
        access: build_access(
            Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
            HashMap::new(),
            false,
        ),
    };

    // Channel 1: #general (unsynced under locked category, exposes @everyone VIEW_CHANNEL -> category_drift;
    // Waiting Room denies SEND_MESSAGES, Member explicitly allows SEND_MESSAGES -> overwrite_clash + redundant;
    // Admin has explicit deny VIEW_CHANNEL -> admin_bypass)
    let ch_general = MatrixChannelDto {
        id: "101".to_string(),
        name: "general".to_string(),
        kind: "text".to_string(),
        position: 1,
        parent_id: Some("100".to_string()),
        parent_name: Some("Private Category".to_string()),
        nsfw: false,
        bot_can_manage: true,
        synced_with_parent: Some(false),
        member_overwrite_count: 0,
        access: build_access(
            None,
            HashMap::from([
                ("40", (Permissions::empty(), Permissions::SEND_MESSAGES)),
                ("50", (Permissions::SEND_MESSAGES, Permissions::empty())),
                ("10", (Permissions::empty(), Permissions::VIEW_CHANNEL)),
            ]),
            false,
        ),
    };

    // Channel 2: #mod-log (sensitive channel exposed to @everyone -> sensitive_channel_exposure;
    // Member allows SEND_MESSAGES without VIEW_CHANNEL in #secret below)
    let ch_mod_log = MatrixChannelDto {
        id: "102".to_string(),
        name: "mod-log".to_string(),
        kind: "text".to_string(),
        position: 2,
        parent_id: None,
        parent_name: None,
        nsfw: false,
        bot_can_manage: true,
        synced_with_parent: None,
        member_overwrite_count: 0,
        access: build_access(None, HashMap::new(), false),
    };

    // Channel 3: #waiting-room (Waiting Room denied VIEW_CHANNEL -> waiting_room locked_out;
    // Member explicitly allows SEND_MESSAGES while VIEW_CHANNEL is denied -> prerequisite_blocked)
    let ch_waiting = MatrixChannelDto {
        id: "103".to_string(),
        name: "waiting-room".to_string(),
        kind: "text".to_string(),
        position: 3,
        parent_id: None,
        parent_name: None,
        nsfw: false,
        bot_can_manage: true,
        synced_with_parent: None,
        member_overwrite_count: 0,
        access: build_access(
            Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
            HashMap::from([("50", (Permissions::SEND_MESSAGES, Permissions::empty()))]),
            false,
        ),
    };

    let channels = vec![cat_locked, ch_general, ch_mod_log, ch_waiting];
    let role_pair_counts = HashMap::from([(("40".to_string(), "50".to_string()), 2usize)]);

    let ctx = AuditContext {
        roles: &roles,
        channels: &channels,
        bot_top_role_id: Some("20"),
        bot_top_position: Some(7),
        bot_is_admin: true,
        bot_can_manage_roles: true,
        splatted_role_id: Some("35"),
        recommended_splatted_position: Some(5),
        waiting_room_role_id: Some("40"),
        waiting_room_channel_id: Some("103"),
        member_role_id: Some("50"),
        sensitive_channel_ids: vec![("102".to_string(), "Mod Log channel".to_string())],
        role_pair_counts: &role_pair_counts,
    };

    let conflicts = audit_roles_and_permissions(&ctx);
    let ids: Vec<&str> = conflicts.iter().map(|c| c.id.as_str()).collect();

    assert!(
        ids.contains(&"hierarchy:bot_ceiling:40"),
        "missing bot ceiling conflict: {ids:?}"
    );
    let ceiling_issue = conflicts
        .iter()
        .find(|c| c.id == "hierarchy:bot_ceiling:40")
        .unwrap();
    assert!(
        ceiling_issue
            .why_discord_does_this
            .contains("Administrator"),
        "expected admin hierarchy explanation: {}",
        ceiling_issue.why_discord_does_this
    );
    assert!(
        ceiling_issue.summary.contains("@WLM Bot (pos #7)"),
        "expected detected bot top role & position in summary: {}",
        ceiling_issue.summary
    );

    // Tied-position Discord snowflake tie-breaker: smaller snowflake ID sits higher.
    // Bot (id=100, pos=5) CAN manage RewardBelow (id=200, pos=5), but CANNOT manage RewardAbove (id=50, pos=5).
    let tie_roles = vec![
        make_test_role(
            "50",
            "RewardAbove",
            5,
            0,
            Permissions::empty(),
            "reward",
            &["Level 5 Reward"],
            1,
        ),
        make_test_role(
            "100",
            "WLM Bot",
            5,
            0,
            Permissions::ADMINISTRATOR,
            "bot",
            &["Bot Top Role"],
            1,
        ),
        make_test_role(
            "200",
            "RewardBelow",
            5,
            0,
            Permissions::empty(),
            "reward",
            &["Level 10 Reward"],
            1,
        ),
    ];
    let tie_ctx = AuditContext {
        roles: &tie_roles,
        channels: &[],
        bot_top_role_id: Some("100"),
        bot_top_position: Some(5),
        bot_is_admin: true,
        bot_can_manage_roles: true,
        splatted_role_id: None,
        recommended_splatted_position: None,
        waiting_room_role_id: None,
        waiting_room_channel_id: None,
        member_role_id: None,
        sensitive_channel_ids: vec![],
        role_pair_counts: &HashMap::new(),
    };
    let tie_conflicts = audit_roles_and_permissions(&tie_ctx);
    let tie_ids: Vec<&str> = tie_conflicts.iter().map(|c| c.id.as_str()).collect();
    assert!(tie_ids.contains(&"hierarchy:bot_ceiling:50"));
    assert!(
        !tie_ids.contains(&"hierarchy:bot_ceiling:200"),
        "smaller bot snowflake ID outranks larger snowflake ID at equal position: {tie_ids:?}"
    );
    assert!(
        ids.contains(&"hierarchy:cosmetic_above_staff:25"),
        "missing cosmetic above staff: {ids:?}"
    );
    assert!(
        ids.contains(&"hierarchy:splatted_color:35"),
        "missing splatted color warning: {ids:?}"
    );
    assert!(
        ids.contains(&"waiting_room:dual_roles:40:50"),
        "missing dual role overlap: {ids:?}"
    );
    assert!(
        ids.contains(&"waiting_room:locked_out:103:40"),
        "missing waiting room lockout: {ids:?}"
    );
    assert!(
        ids.contains(&"sensitive:exposed:102"),
        "missing mod-log exposure: {ids:?}"
    );
    assert!(
        ids.contains(&"category_drift:expanded:101"),
        "missing category drift: {ids:?}"
    );
    assert!(
        ids.contains(&"admin_bypass:101:10"),
        "missing admin bypass: {ids:?}"
    );
    assert!(
        ids.contains(&"prereq:no_view:103:50"),
        "missing prerequisite block: {ids:?}"
    );
    assert!(
        ids.contains(&"clash:101:40:50"),
        "missing allow-beats-deny clash: {ids:?}"
    );
    assert!(
        ids.contains(&"redundant:allow:101:50"),
        "missing redundant allow: {ids:?}"
    );

    // Verify clash conflict includes suggested overwrite fix clearing SEND_MESSAGES on @Member
    let clash = conflicts
        .iter()
        .find(|c| c.id == "clash:101:40:50")
        .unwrap();
    assert_eq!(clash.severity, "error");
    assert_eq!(clash.affected_member_count, Some(2));
    let ow_fix = clash
        .fixes
        .iter()
        .find(|f| f.action_kind == "open_overwrite")
        .unwrap();
    assert_eq!(ow_fix.role_id.as_deref(), Some("50"));
    assert_eq!(ow_fix.suggested_allow.as_deref(), Some("0"));

    // Verify role combo summarizer
    let combos = summarize_member_role_combos(
        &[
            vec!["50".into()],
            vec!["50".into(), "35".into()],
            vec!["35".into(), "50".into()],
            vec!["40".into(), "50".into()],
        ],
        5,
    );
    assert_eq!(combos.len(), 2);
    assert_eq!(combos[0].member_count, 2);
    assert_eq!(combos[0].role_ids, vec!["35".to_string(), "50".to_string()]);
}

#[test]
fn member_cascade_models_direct_member_overwrites_timeout_and_owner_bypass() {
    let everyone_base = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::ADD_REACTIONS
        | Permissions::CONNECT
        | Permissions::SPEAK;

    // 1. Direct per-member overwrite overrides ALL role overwrites (Stage 5 beats Stage 3 & 4).
    let member_denied = compute_member_channel_cascade(
        false,
        false,
        everyone_base,
        &[Permissions::empty()],
        None,
        &[(Permissions::SEND_MESSAGES, Permissions::empty())],
        Some((Permissions::empty(), Permissions::SEND_MESSAGES)),
        false,
    );
    assert!(member_denied.has_member_overwrite);
    assert!(member_denied.can_view);
    assert!(!member_denied.can_send);
    assert_eq!(member_denied.level, "read_only");

    // Direct per-member Allow overrides role Deny.
    let member_allowed = compute_member_channel_cascade(
        false,
        false,
        everyone_base,
        &[Permissions::empty()],
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        &[(Permissions::empty(), Permissions::VIEW_CHANNEL)],
        Some((Permissions::VIEW_CHANNEL, Permissions::empty())),
        false,
    );
    assert!(member_allowed.can_view);
    assert!(member_allowed.can_send);
    assert_eq!(member_allowed.level, "read_write");

    // 2. Active Discord Timeout strips SEND_MESSAGES, ADD_REACTIONS, CONNECT, SPEAK while keeping VIEW_CHANNEL.
    let timed_out = compute_member_channel_cascade(
        false,
        true,
        everyone_base,
        &[Permissions::empty()],
        None,
        &[],
        None,
        false,
    );
    assert!(timed_out.timeout_applied);
    assert!(timed_out.can_view);
    assert!(timed_out.can_read_history);
    assert!(!timed_out.can_send);
    assert!(!timed_out.can_react);
    assert_eq!(timed_out.level, "timed_out");

    // 3. Server Owner bypasses timeouts and all denies.
    let owner = compute_member_channel_cascade(
        true,
        true,
        everyone_base,
        &[],
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        &[],
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        false,
    );
    assert!(owner.owner_or_admin_bypass);
    assert!(!owner.timeout_applied);
    assert!(owner.can_view);
    assert!(owner.can_send);
    assert_eq!(owner.level, "owner");
}

#[test]
fn evaluate_and_audit_member_flags_timeout_dual_roles_clashes_and_direct_overwrites() {
    let everyone_base =
        Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::READ_MESSAGE_HISTORY;

    let r_waiting = make_test_role(
        "40",
        "Waiting Room",
        5,
        0x95a5a6,
        Permissions::empty(),
        "onboarding",
        &["Waiting Room"],
        2,
    );
    let r_member = make_test_role(
        "50",
        "Member",
        4,
        0x2ecc71,
        Permissions::empty(),
        "onboarding",
        &["Member Role"],
        50,
    );
    let r_splatted = make_test_role(
        "35",
        "🍅 Splatted",
        3,
        0xe74c3c,
        Permissions::empty(),
        "splatted",
        &["🍅 Splatted"],
        1,
    );
    let roles_by_id = HashMap::from([
        (r_waiting.id.clone(), r_waiting),
        (r_member.id.clone(), r_member),
        (r_splatted.id.clone(), r_splatted),
    ]);

    let profile = MemberPermissionsProfileDto {
        id: "777".to_string(),
        username: "alex".to_string(),
        display_name: "Alex (they/them)".to_string(),
        avatar_url: String::new(),
        is_bot: false,
        is_guild_owner: false,
        is_administrator: false,
        joined_at: None,
        is_timed_out: true,
        communication_disabled_until: Some("2026-12-01T00:00:00Z".to_string()),
        role_ids: vec!["40".to_string(), "50".to_string(), "35".to_string()],
        top_role_id: Some("40".to_string()),
        top_role_position: 5,
        color_winner_role_id: Some("40".to_string()),
        shadowed_colored_role_ids: vec!["50".to_string(), "35".to_string()],
        hoist_winner_role_id: None,
        bot_can_manage_member: false,
        unmanageable_role_ids: vec!["40".to_string()],
        base_permissions: everyone_base.bits().to_string(),
        permission_tags: vec![],
    };

    let channels = vec![
        MemberChannelAuditInput {
            id: "101".to_string(),
            name: "general".to_string(),
            kind: "text".to_string(),
            parent_id: None,
            parent_name: None,
            synced_with_parent: None,
            everyone_ow: None,
            member_role_ows: vec![
                (
                    "40".to_string(),
                    Permissions::empty(),
                    Permissions::SEND_MESSAGES,
                ),
                (
                    "50".to_string(),
                    Permissions::SEND_MESSAGES,
                    Permissions::empty(),
                ),
            ],
            member_ow: Some((Permissions::empty(), Permissions::ADD_REACTIONS)),
        },
        MemberChannelAuditInput {
            id: "102".to_string(),
            name: "vip".to_string(),
            kind: "text".to_string(),
            parent_id: None,
            parent_name: None,
            synced_with_parent: None,
            everyone_ow: Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
            member_role_ows: vec![(
                "50".to_string(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            )],
            member_ow: None,
        },
    ];

    let ctx = MemberAuditContext {
        profile: &profile,
        everyone_base,
        roles_by_id: &roles_by_id,
        channels: &channels,
        waiting_room_role_id: Some("40"),
        waiting_room_channel_id: Some("103"),
        member_role_id: Some("50"),
        splatted_role_id: Some("35"),
    };

    let report = evaluate_and_audit_member(&ctx);
    assert_eq!(report.channels.len(), 2);
    assert_eq!(report.channels[0].level, "timed_out");
    assert!(report.channels[0].has_member_overwrite);
    assert_eq!(report.channels[1].level, "none");
    assert_eq!(report.viewable_channels_count, 1);
    assert_eq!(report.writable_channels_count, 0);
    assert_eq!(report.read_only_channels_count, 1);
    assert_eq!(report.hidden_channels_count, 1);
    assert_eq!(report.member_overwrite_channel_count, 1);
    assert_eq!(report.clash_channel_count, 1);

    let ids: Vec<&str> = report.issues.iter().map(|i| i.id.as_str()).collect();
    assert!(
        ids.contains(&"member:timeout:777"),
        "missing timeout issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:dual_onboarding:777"),
        "missing dual onboarding issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:bot_ceiling:777"),
        "missing bot ceiling issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:color_shadow:777"),
        "missing color shadow issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:direct_ow:101:777"),
        "missing direct overwrite issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:role_clash:101:40:50"),
        "missing role clash issue: {ids:?}"
    );
    assert!(
        ids.contains(&"member:prereq_no_view:102:777"),
        "missing prereq issue: {ids:?}"
    );
}

#[tokio::test]
async fn roles_member_endpoints_enforce_staff_auth_and_validation() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289u64;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-roles-members-0123456789abcdef".into(),
    );
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());

    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    // Welcome Wagon (non-moderator, non-admin staff) should still have read-only access via StaffAuth!
    let ww_cookie =
        create_signed_session_cookie(&state, "ww-sess-roles", 2003, false, false, true).await;
    let router = api::build_router(state);

    // 1. Unauthenticated blocked (401)
    let unauth = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/roles/members")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. StaffAuth search returns empty list cleanly when offline
    let search_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/roles/members?q=alex")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(search_resp.status(), StatusCode::OK);
    let body = search_resp.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["members"], serde_json::json!([]));

    // 3. Invalid snowflake rejected (400)
    let bad_uid = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/roles/members/not-a-snowflake/permissions")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_uid.status(), StatusCode::BAD_REQUEST);

    // 4. Valid snowflake while bot is offline returns bot_connected = false
    let offline_member = router
        .oneshot(
            Request::builder()
                .uri("/api/roles/members/123456789012345678/permissions")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline_member.status(), StatusCode::OK);
    let m_body = offline_member
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let m_json: serde_json::Value = serde_json::from_slice(&m_body).unwrap();
    assert_eq!(m_json["bot_connected"], false);
    assert!(m_json["member"].is_null());
}

#[test]
fn audit_detects_tied_pos1_bot_ceiling_staff_outranking_and_splatted_shadow() {
    // Exact model of a server where every role was created via API and sits tied at pos #1.
    // Lower snowflake ID ranks higher in Discord's tie-breaker:
    // WLMN Bot (100) > Member (200) > Moderator (300) > Splatted (400) > @everyone (pos 0).
    let roles = vec![
        make_test_role(
            "100",
            "WLMN Bot",
            1,
            0,
            Permissions::ADMINISTRATOR,
            "bot",
            &["Bot Top Role"],
            1,
        ),
        make_test_role(
            "200",
            "Member",
            1,
            0x2ecc71,
            Permissions::empty(),
            "onboarding",
            &["Member Role"],
            12,
        ),
        make_test_role(
            "300",
            "Moderator",
            1,
            0xe74c3c,
            Permissions::empty(),
            "staff",
            &["Flag Mod"],
            2,
        ),
        make_test_role(
            "400",
            "🍅 Splatted",
            1,
            0xef4444,
            Permissions::empty(),
            "splatted",
            &["🍅 Splatted"],
            0,
        ),
        make_test_role(
            "1",
            "@everyone",
            0,
            0,
            Permissions::VIEW_CHANNEL,
            "everyone",
            &[],
            15,
        ),
    ];

    let ctx = AuditContext {
        roles: &roles,
        channels: &[],
        bot_top_role_id: Some("100"),
        bot_top_position: Some(1),
        bot_is_admin: true,
        bot_can_manage_roles: true,
        splatted_role_id: Some("400"),
        recommended_splatted_position: None,
        waiting_room_role_id: None,
        waiting_room_channel_id: None,
        member_role_id: Some("200"),
        sensitive_channel_ids: vec![],
        role_pair_counts: &HashMap::new(),
    };

    let conflicts = audit_roles_and_permissions(&ctx);
    let ids: Vec<&str> = conflicts.iter().map(|c| c.id.as_str()).collect();
    assert!(
        ids.contains(&"hierarchy:bot_ceiling_compressed"),
        "expected compressed bot ceiling error at pos #1: {ids:?}"
    );
    assert!(
        ids.contains(&"hierarchy:cosmetic_above_staff:200"),
        "expected @Member outranking @Moderator via pos #1 tie-breaker: {ids:?}"
    );
    assert!(
        ids.contains(&"hierarchy:splatted_color:400"),
        "expected @🍅 Splatted color shadow warning even when recommended_splatted_position is None: {ids:?}"
    );

    // Also verify validate_role_position_updates surfaces the tied-at-pos-1 error clearly.
    let roles_map = HashMap::from([(1u64, 0i16), (100, 1), (200, 1), (300, 1)]);
    let err = validate_role_position_updates(1, &[(300, 1)], &roles_map, (1, Reverse(100)), None)
        .unwrap_err();
    assert!(
        err.contains("position #1"),
        "expected pos #1 explanation, got: {err}"
    );

    // Once the bot is dragged up to pos #10 while roles below it remain tied at pos #1,
    // bot_ceiling_compressed clears and hierarchy:tied_positions warns with normalization guidance.
    let mut raised = roles;
    raised[0].position = 10;
    let raised_ctx = AuditContext {
        roles: &raised,
        channels: &[],
        bot_top_role_id: Some("100"),
        bot_top_position: Some(10),
        bot_is_admin: true,
        bot_can_manage_roles: true,
        splatted_role_id: Some("400"),
        recommended_splatted_position: None,
        waiting_room_role_id: None,
        waiting_room_channel_id: None,
        member_role_id: Some("200"),
        sensitive_channel_ids: vec![],
        role_pair_counts: &HashMap::new(),
    };
    let raised_conflicts = audit_roles_and_permissions(&raised_ctx);
    let raised_ids: Vec<&str> = raised_conflicts.iter().map(|c| c.id.as_str()).collect();
    assert!(!raised_ids.contains(&"hierarchy:bot_ceiling_compressed"));
    assert!(
        raised_ids.contains(&"hierarchy:tied_positions"),
        "expected tied positions warning when roles below bot share pos #1: {raised_ids:?}"
    );
}
