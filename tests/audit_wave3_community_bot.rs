mod common;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::Query;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;

use common::test_pool;
use wlm_discord_bot::bot::donations::givebutter::{
    fetch_givebutter_transactions_with_meta, parse_transaction_value, parse_webhook_payload,
};
use wlm_discord_bot::bot::donations::reconcile::finalize_failed_reconciliation_run;
use wlm_discord_bot::bot::goose::format_goose_reward_public_text;
use wlm_discord_bot::bot::levels::get_public_xp_gap_to_next_rank;
use wlm_discord_bot::bot::qa::cards::build_mine_answers_card;
use wlm_discord_bot::bot::qa::forum::forum_tag_patch_lock;
use wlm_discord_bot::bot::qa::interactions::{
    ToggleAnswerAttributionOutcome, load_forum_answer_ids, toggle_mine_answer_attribution,
};
use wlm_discord_bot::bot::qa::modals::merge_modal_edited_tag_ids;
use wlm_discord_bot::bot::tomato_game::{
    clear_user_splatted_across_guilds, filter_public_splatted_rows,
};
use wlm_discord_bot::db;
use wlm_discord_bot::db::announcements::AnnouncementError;
use wlm_discord_bot::db::donations::{
    UpsertDonationRecordInput, hash_donor_email, mask_email, normalize_email,
};
use wlm_discord_bot::db::goose::{GooseAmmoType, GooseSpawnSource, format_utc_iso};
use wlm_discord_bot::db::profiles::{
    ProfileError, UpsertMemberProfileInput, UpsertProfileModalInput,
};
use wlm_discord_bot::db::qa::QaTagRow;
use wlm_discord_bot::db::xp_ledger::XpLeaderboardWindow;

const GUILD_1: u64 = 988_000_000_000_000_001;
const GUILD_2: u64 = 988_000_000_000_000_002;
const USER_1: u64 = 988_000_000_000_000_101;
const USER_2: u64 = 988_000_000_000_000_102;
const USER_3: u64 = 988_000_000_000_000_103;
const ADMIN_1: u64 = 988_000_000_000_000_901;
const HASH_SECRET: &str = "wave3-test-donation-hash-secret-0123456789abcdef";

#[test]
fn givebutter_timestamp_precedence_respects_is_refund_event() {
    // 1. refund.* webhook: data.created_at is the refund timestamp; nested transaction holds original donated_at.
    let refund_webhook = br#"{
        "id": "evt_ref_ts_1",
        "event": "refund.created",
        "data": {
            "id": "ref_900",
            "transaction_id": "tx_orig_900",
            "amount": 35.0,
            "created_at": "2026-12-03T18:30:00Z",
            "transaction": {
                "id": "tx_orig_900",
                "amount": 35.0,
                "transacted_at": "2026-11-10T09:15:00Z",
                "email": "donor@example.org"
            }
        }
    }"#;
    let parsed_wh = parse_webhook_payload(refund_webhook).expect("parse refund webhook");
    let tx_wh = parsed_wh.transaction.expect("refund transaction");
    assert_eq!(tx_wh.status, "refunded");
    assert_eq!(tx_wh.donated_at, "2026-11-10T09:15:00Z");
    assert_eq!(
        tx_wh.refunded_at.as_deref(),
        Some("2026-12-03T18:30:00Z"),
        "refund.* webhook should read refund timestamp from data.created_at"
    );

    // 2. REST reconciliation of refunded tx WITHOUT refunded_at: data.created_at is original donation date, NOT refunded_at.
    let rest_with_updated = json!({
        "id": "tx_rest_1",
        "amount": 20.0,
        "status": "refunded",
        "refunded": true,
        "created_at": "2026-11-01T08:00:00Z",
        "updated_at": "2026-12-02T14:00:00Z",
        "contact": { "email": "rest@example.org" }
    });
    let tx_rest_1 = parse_transaction_value(&rest_with_updated, None).expect("parse REST tx");
    assert_eq!(tx_rest_1.donated_at, "2026-11-01T08:00:00Z");
    assert_eq!(
        tx_rest_1.refunded_at.as_deref(),
        Some("2026-12-02T14:00:00Z")
    );

    let rest_without_updated = json!({
        "id": "tx_rest_2",
        "amount": 20.0,
        "status": "refunded",
        "refunded": true,
        "created_at": "2026-11-01T08:00:00Z",
        "contact": { "email": "rest2@example.org" }
    });
    let tx_rest_2 = parse_transaction_value(&rest_without_updated, None).expect("parse REST tx 2");
    assert_eq!(tx_rest_2.donated_at, "2026-11-01T08:00:00Z");
    assert_ne!(
        tx_rest_2.refunded_at.as_deref(),
        Some("2026-11-01T08:00:00Z"),
        "REST reconciliation must never copy original donation created_at into refunded_at"
    );
}

#[tokio::test]
async fn givebutter_fetch_retries_429_with_retry_after_and_flags_truncation() {
    let page1_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&page1_hits);

    let mock_gb = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let hits = Arc::clone(&hits_clone);
            async move {
                let page = params.get("page").map(String::as_str).unwrap_or("1");
                if page == "1" {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let mut resp =
                            (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
                        resp.headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from_static("0"));
                        return resp;
                    }
                    return Json(json!({
                        "data": [{
                            "id": "gb_429_tx_1",
                            "amount": 10.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "created_at": "2026-12-01T10:00:00Z",
                            "contact": { "email": "p1@example.org" }
                        }],
                        "links": { "next": "http://mock/transactions?page=2" },
                        "meta": { "current_page": 1, "last_page": 3 }
                    }))
                    .into_response();
                }
                Json(json!({
                    "data": [{
                        "id": "gb_429_tx_2",
                        "amount": 15.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T11:00:00Z",
                        "contact": { "email": "p2@example.org" }
                    }],
                    "links": { "next": "http://mock/transactions?page=3" },
                    "meta": { "current_page": 2, "last_page": 3 }
                }))
                .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_gb).await;
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let result =
        fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 2)
            .await
            .expect("should recover from 429 and fetch up to cap");

    assert_eq!(
        page1_hits.load(Ordering::SeqCst),
        2,
        "page 1 retried once after 429"
    );
    assert_eq!(result.transactions.len(), 2);
    assert_eq!(result.pages_fetched, 2);
    assert!(
        result.truncated,
        "hitting page_cap=2 when last_page=3 must set truncated=true"
    );

    handle.abort();
}

#[tokio::test]
async fn givebutter_multi_guild_refund_revocation_pending_cleanup_and_failed_run_finalization() {
    let pool = test_pool().await;

    let norm = normalize_email("MultiGuild.Donor@Example.ORG").unwrap();
    let email_hash = hash_donor_email(&norm, HASH_SECRET).unwrap();

    // Seed a fully refunded transaction on primary ledger GUILD_1.
    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_1,
            provider: "givebutter".into(),
            external_transaction_id: "tx_multi_ref_1".into(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some(mask_email(&norm)),
            amount_cents: 5000,
            refunded_cents: 5000,
            currency: "USD".into(),
            status: "refunded".into(),
            is_recurring: false,
            campaign_code: Some("wlmn".into()),
            donated_at: "2026-11-20T10:00:00Z".into(),
            refunded_at: Some("2026-12-01T10:00:00Z".into()),
            source: "reconciliation".into(),
        },
    )
    .await
    .unwrap();

    // Link USER_1 on BOTH GUILD_1 and secondary GUILD_2, and USER_2 only on secondary GUILD_2.
    let link_u1_g1 = db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_1,
        USER_1,
        "MultiGuild.Donor@Example.ORG",
        ADMIN_1,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap()
    .link;
    let link_u1_g2 = db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_2,
        USER_1,
        "MultiGuild.Donor@Example.ORG",
        ADMIN_1,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap()
    .link;
    // Mark role_synced_at so we verify refund revocation clears it for Discord cleanup retry.
    db::donations::mark_link_role_synced(&pool, link_u1_g1.id)
        .await
        .unwrap();
    db::donations::mark_link_role_synced(&pool, link_u1_g2.id)
        .await
        .unwrap();

    let revoked = db::donations::revoke_links_for_refunded_email_across_guilds(
        &pool,
        GUILD_1,
        &[GUILD_1, GUILD_2],
        &email_hash,
        "Auto-revoked after full refund",
    )
    .await
    .unwrap();
    assert_eq!(
        revoked.len(),
        2,
        "must revoke links on both primary and secondary guilds"
    );
    for (row, still_verified) in &revoked {
        assert_eq!(row.status, "revoked");
        assert!(!still_verified);
        assert!(
            row.role_synced_at.is_none(),
            "revocation must clear role_synced_at until Discord confirms removal"
        );
    }

    // Pending cleanup queue retains USER_1 while Discord is offline.
    let pending =
        db::donations::list_revoked_members_needing_role_cleanup(&pool, &[GUILD_1, GUILD_2])
            .await
            .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].member_id, USER_1);
    assert!(pending[0].is_auto_refund);

    // Once Discord confirms role removal across participating guilds, marking synced clears the queue.
    let updated = db::donations::mark_revoked_links_role_synced_for_member(
        &pool,
        &[GUILD_1, GUILD_2],
        USER_1,
    )
    .await
    .unwrap();
    assert_eq!(updated, 2);
    let pending_after =
        db::donations::list_revoked_members_needing_role_cleanup(&pool, &[GUILD_1, GUILD_2])
            .await
            .unwrap();
    assert!(pending_after.is_empty());

    // Verify failed-run finalization closes the run cleanly instead of leaving an uncompleted row.
    let started = db::donations::create_reconciliation_run(&pool, GUILD_1, "manual", 1)
        .await
        .unwrap();
    assert!(started.completed_at.is_none());
    let failed =
        finalize_failed_reconciliation_run(&pool, started.id, 1, "Simulated get_settings failure")
            .await
            .unwrap();
    assert_eq!(failed.status, "failed");
    assert!(failed.completed_at.is_some());
    assert_eq!(
        failed.error_message.as_deref(),
        Some("Simulated get_settings failure")
    );
}

#[tokio::test]
async fn profile_edit_partial_upsert_preserves_timezone_and_avatar_and_sanitizes_db_errors() {
    let pool = test_pool().await;

    // Seed profile with timezone & Discord CDN avatar (as saved via web portal / `/profile timezone`).
    let initial = db::profiles::upsert_profile(
        &pool,
        GUILD_1,
        USER_1,
        &UpsertMemberProfileInput {
            display_name: "Original Name".into(),
            pronouns: Some("she/her".into()),
            bio: Some("Initial bio".into()),
            location: Some("Boston".into()),
            timezone: Some("America/New_York".into()),
            birthday_month: Some(4),
            birthday_day: Some(19),
            avatar_url: Some("https://cdn.discordapp.com/avatars/101/original.png".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(initial.timezone.as_deref(), Some("America/New_York"));
    assert_eq!(
        initial.avatar_url.as_deref(),
        Some("https://cdn.discordapp.com/avatars/101/original.png")
    );

    // Partial modal update MUST preserve timezone and avatar_url atomically!
    let updated = db::profiles::upsert_profile_modal_fields(
        &pool,
        GUILD_1,
        USER_1,
        &UpsertProfileModalInput {
            display_name: "Updated Name".into(),
            pronouns: Some("she/they".into()),
            bio: Some("Updated bio".into()),
            location: Some("Seattle".into()),
            birthday_month: Some(5),
            birthday_day: Some(21),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.display_name, "Updated Name");
    assert_eq!(updated.pronouns.as_deref(), Some("she/they"));
    assert_eq!(updated.birthday_month, Some(5));
    assert_eq!(updated.birthday_day, Some(21));
    assert_eq!(
        updated.timezone.as_deref(),
        Some("America/New_York"),
        "modal update must not wipe saved timezone"
    );
    assert_eq!(
        updated.avatar_url.as_deref(),
        Some("https://cdn.discordapp.com/avatars/101/original.png"),
        "modal update must not wipe saved avatar_url"
    );

    // Error sanitization: Database variant never leaks raw SQL/driver strings to Discord.
    let db_err = ProfileError::Database(
        "error returned from database: relation \"member_profiles\" does not exist".into(),
    );
    let safe_msg = db_err.user_message();
    assert!(!safe_msg.contains("member_profiles"));
    assert!(!safe_msg.contains("relation"));
    assert!(safe_msg.to_lowercase().contains("try again"));

    let val_err = ProfileError::Validation("Display name is required.".into());
    assert_eq!(val_err.user_message(), "Display name is required.");
}

#[tokio::test]
async fn birthday_wall_clock_fails_closed_on_db_error_and_claim_blocks_duplicates() {
    let pool = test_pool().await;
    let utc_sample = Utc.with_ymd_and_hms(2026, 12, 4, 15, 30, 0).unwrap();

    // Valid timezone resolves accurately (America/Los_Angeles is UTC-8 in December -> 07:30).
    let la_clock =
        db::announcements::resolve_local_wall_clock(&pool, "America/Los_Angeles", utc_sample)
            .await
            .expect("valid timezone resolves");
    assert_eq!(la_clock.timezone, "America/Los_Angeles");
    assert_eq!(la_clock.hour, 7);
    assert_eq!(la_clock.minute, 30);

    // Genuinely invalid timezone name falls back cleanly to UTC.
    let fallback_clock =
        db::announcements::resolve_local_wall_clock(&pool, "Invalid/Nowhere", utc_sample)
            .await
            .expect("invalid timezone string falls back to UTC");
    assert_eq!(fallback_clock.timezone, "UTC");
    assert_eq!(fallback_clock.hour, 15);

    // Transient DB error MUST return Err(Database), NEVER silently falling back to UTC!
    let unreachable_pool = PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://postgres@127.0.0.1:1/nonexistent")
        .unwrap();
    let db_err = db::announcements::resolve_local_wall_clock(
        &unreachable_pool,
        "America/Los_Angeles",
        utc_sample,
    )
    .await;
    assert!(
        matches!(db_err, Err(AnnouncementError::Database(_))),
        "DB outage must return Err(Database) instead of silently falling back to UTC: {db_err:?}"
    );

    // Claim-before-send prevents duplicate birthday announcements; unclaim restores retry on send failure.
    let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let first_claim =
        db::profiles::claim_birthdays_for_announcement(&pool, GUILD_1, &[USER_1, USER_2], today)
            .await
            .unwrap();
    assert_eq!(first_claim, vec![USER_1, USER_2]);

    let second_claim =
        db::profiles::claim_birthdays_for_announcement(&pool, GUILD_1, &[USER_1, USER_2], today)
            .await
            .unwrap();
    assert!(
        second_claim.is_empty(),
        "already-claimed celebrants must not be claimed a second time"
    );

    let released =
        db::profiles::unclaim_birthdays_for_announcement(&pool, GUILD_1, &[USER_1, USER_2], today)
            .await
            .unwrap();
    assert_eq!(released, 2);

    let reclaim =
        db::profiles::claim_birthdays_for_announcement(&pool, GUILD_1, &[USER_1, USER_2], today)
            .await
            .unwrap();
    assert_eq!(reclaim, vec![USER_1, USER_2]);
}

#[tokio::test]
async fn goose_ammo_refund_preserves_original_expires_at_and_webhooks_retained_until_deleted() {
    let pool = test_pool().await;
    let now = Utc::now();

    // Grant 1 Stealth Tomato that expires in 10 minutes (grant at now - 50m with 1h expiry).
    let grant_time = now - Duration::minutes(50);
    let granted = db::goose::grant_ammo(
        &pool,
        GUILD_1,
        USER_1,
        GooseAmmoType::StealthTomato,
        1,
        None,
        1,
        grant_time,
    )
    .await
    .unwrap();
    let expected_expiry = format_utc_iso(grant_time + Duration::hours(1));
    assert_eq!(granted.expires_at, expected_expiry);

    // Consume the final unit and purge quantity=0 rows (simulating cleanup running before refund).
    let consumed =
        db::goose::consume_ammo(&pool, GUILD_1, USER_1, GooseAmmoType::StealthTomato, now)
            .await
            .unwrap();
    assert_eq!(consumed.remaining_quantity, 0);
    assert_eq!(consumed.original_expires_at, expected_expiry);
    let _ = db::goose::cleanup_expired_arsenal(&pool, now)
        .await
        .unwrap();

    // Refund MUST restore quantity=1 with the original 10m expiry, NOT extend back to 72h!
    db::goose::refund_ammo(
        &pool,
        GUILD_1,
        USER_1,
        GooseAmmoType::StealthTomato,
        &consumed.original_expires_at,
        now,
    )
    .await
    .unwrap();
    let arsenal = db::goose::list_player_arsenal(&pool, GUILD_1, USER_1, now)
        .await
        .unwrap();
    assert_eq!(arsenal.len(), 1);
    assert_eq!(arsenal[0].quantity, 1);
    assert_eq!(
        arsenal[0].expires_at, expected_expiry,
        "refund_ammo must preserve original_expires_at instead of extending expiry"
    );

    // Refunding already-expired ammo must be a no-op (never resurrects expired ammo).
    let past_expiry = format_utc_iso(now - Duration::minutes(5));
    db::goose::refund_ammo(
        &pool,
        GUILD_1,
        USER_2,
        GooseAmmoType::StealthTomato,
        &past_expiry,
        now,
    )
    .await
    .unwrap();
    assert!(
        db::goose::list_player_arsenal(&pool, GUILD_1, USER_2, now)
            .await
            .unwrap()
            .is_empty()
    );

    // Goose webhook retention after finalize_rampage until explicit Discord deletion confirmation.
    let settings = db::goose::get_settings(&pool, GUILD_1).await.unwrap();
    let rampage = db::goose::create_rampage(
        &pool,
        GUILD_1,
        "Sir Honks-a-Lot",
        USER_1,
        GooseSpawnSource::AdminForce,
        Some(123_456_789),
        &settings,
        now,
        0.5,
    )
    .await
    .unwrap();
    db::goose::attach_broadcast_targets(
        &pool,
        rampage.id,
        123_456_789,
        Some(987_654_321),
        Some((555_666_777, "tok_secret_webhook".into())),
    )
    .await
    .unwrap();
    assert!(
        db::goose::get_rampage_webhook(&pool, rampage.id)
            .await
            .unwrap()
            .is_some()
    );

    let (_gazette, returned_wh) =
        db::goose::finalize_rampage(&pool, GUILD_1, "force_ended", now + Duration::minutes(10))
            .await
            .unwrap();
    assert!(returned_wh.is_some());
    // Active-rampage lookup returns None after finalization, while orphan sweep still sees it!
    assert!(
        db::goose::get_rampage_webhook(&pool, rampage.id)
            .await
            .unwrap()
            .is_none()
    );
    let orphans = db::goose::rampage::list_orphaned_ended_rampage_webhooks(&pool)
        .await
        .unwrap();
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].rampage_id, rampage.id);
    assert_eq!(orphans[0].webhook_id, 555_666_777);

    // After confirmed Discord deletion (204/404), deleting the DB row clears the orphan queue.
    db::goose::delete_rampage_webhook(&pool, rampage.id)
        .await
        .unwrap();
    assert!(
        db::goose::rampage::list_orphaned_ended_rampage_webhooks(&pool)
            .await
            .unwrap()
            .is_empty()
    );

    // Public Goose reward copy must never reveal XP vs Tomato Coins GDPR fallback.
    let pub_ok = format_goose_reward_public_text(false);
    assert!(!pub_ok.contains("Tomato Coins"));
    assert!(!pub_ok.contains("XP"));
    let pub_err = format_goose_reward_public_text(true);
    assert!(!pub_err.contains("coins"));
    assert!(!pub_err.contains("XP"));
}

#[tokio::test]
async fn qa_modal_tag_preservation_forum_mutex_and_forum_answer_anonymity_rejection() {
    let pool = test_pool().await;

    // 1. Modal edit tag preservation beyond index 25.
    let all_tags: Vec<QaTagRow> = (1..=30)
        .map(|i| QaTagRow {
            id: i,
            guild_id: GUILD_1 as i64,
            name: format!("Tag {i}"),
            slug: format!("tag-{i}"),
            question_count: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        })
        .collect();
    let existing_tags = vec![
        all_tags[1].clone(),
        all_tags[27].clone(),
        all_tags[29].clone(),
    ];
    // Modal could only render tags 1..=25; user kept tag 2 and added tag 5.
    let merged = merge_modal_edited_tag_ids(&all_tags, &existing_tags, &[2, 5]);
    assert_eq!(merged, vec![2, 5, 28, 30]);

    // When user picks 5 visible tags while 2 hidden tags exist, hidden tags beyond index 25 are preserved within the 5-tag cap.
    let merged_capped = merge_modal_edited_tag_ids(&all_tags, &existing_tags, &[1, 2, 3, 4, 5]);
    assert_eq!(merged_capped.len(), 5);
    assert!(merged_capped.contains(&28));
    assert!(merged_capped.contains(&30));

    // 2. Per-channel Forum tag patch mutex returns identical Arc per channel and distinct Arcs across channels.
    let lock_a1 = forum_tag_patch_lock(1001);
    let lock_a2 = forum_tag_patch_lock(1001);
    let lock_b = forum_tag_patch_lock(2002);
    assert!(Arc::ptr_eq(&lock_a1, &lock_a2));
    assert!(!Arc::ptr_eq(&lock_a1, &lock_b));
    let _held = lock_a1.lock().await;
    assert!(
        lock_a2.try_lock().is_err(),
        "same channel lock must serialize concurrent patchers"
    );
    assert!(
        lock_b.try_lock().is_ok(),
        "different channel lock must not block"
    );
    drop(_held);

    // 3. Q&A `My Answers` rejects anonymity toggle on direct Discord Forum messages (`source == "forum"`).
    let cat = db::qa::create_category(&pool, GUILD_1, "General", None, 0, None, ADMIN_1)
        .await
        .unwrap();
    let q = db::qa::ask_question(
        &pool,
        GUILD_1,
        USER_1,
        cat.id,
        "How does forum anonymity work?",
        "Checking whether direct forum messages can be hidden.",
        &[],
        true,
    )
    .await
    .unwrap();
    db::qa::moderate_question(&pool, GUILD_1, q.id, ADMIN_1, "approved", None)
        .await
        .unwrap();
    let discord_ans = db::qa::submit_answer(
        &pool,
        GUILD_1,
        q.id,
        USER_2,
        "This answer was submitted through the bot modal.",
        true,
    )
    .await
    .unwrap();
    let forum_ans = db::qa::record_forum_reply(
        &pool,
        GUILD_1,
        q.id,
        USER_2,
        777_888_999,
        "This reply was posted directly in Discord Forum.",
        None,
    )
    .await
    .unwrap()
    .expect("forum reply inserted");
    assert_eq!(forum_ans.source, "forum");

    let (user_answers, total) = db::qa::list_user_answers(&pool, GUILD_1, USER_2, 10, 0)
        .await
        .unwrap();
    assert_eq!(total, 2);
    let forum_ids = load_forum_answer_ids(&pool, GUILD_1, &user_answers).await;
    assert_eq!(forum_ids, HashSet::from([forum_ans.id]));

    let card = build_mine_answers_card(&user_answers, &forum_ids, 1, total, None);
    let card_json = serde_json::to_string(&card).unwrap();
    assert!(
        card_json.contains(&format!("Answer #{} — Hide my name", discord_ans.id)),
        "bot-submitted answer should be toggleable"
    );
    assert!(
        !card_json.contains(&format!("Answer #{} — Hide my name", forum_ans.id)),
        "direct Discord Forum answer must be excluded from Hide my name select"
    );
    assert!(
        card_json.contains("Direct Discord Forum replies remain attributed"),
        "card should explain why direct Forum replies stay attributed"
    );

    // Reject toggling attribution directly on forum-source answer, while allowing bot-submitted answer.
    let forum_outcome = toggle_mine_answer_attribution(&pool, GUILD_1, forum_ans.id, USER_2, false)
        .await
        .unwrap();
    assert_eq!(
        forum_outcome,
        ToggleAnswerAttributionOutcome::ForumMessageImmutable
    );
    let forum_reloaded = db::qa::get_answer(&pool, GUILD_1, forum_ans.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        forum_reloaded.show_author_name,
        "forum answer show_author_name must remain true"
    );

    let discord_outcome =
        toggle_mine_answer_attribution(&pool, GUILD_1, discord_ans.id, USER_2, false)
            .await
            .unwrap();
    assert_eq!(discord_outcome, ToggleAnswerAttributionOutcome::Updated);
    let discord_reloaded = db::qa::get_answer(&pool, GUILD_1, discord_ans.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!discord_reloaded.show_author_name);
}

#[tokio::test]
async fn splatted_and_xp_gdpr_filtering_and_multi_guild_splat_cleanup() {
    let pool = test_pool().await;
    let scope_key = format!("guild:{GUILD_1}");
    let now = Utc::now();
    let until_iso = (now + Duration::minutes(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    // 1. Splatted GDPR filtering + multi-guild splat cleanup.
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope_key, GUILD_1, USER_1, &until_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope_key, GUILD_1, USER_2, &until_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope_key, GUILD_2, USER_2, &until_iso)
            .await
            .unwrap()
    );

    // Restrict USER_1 from `game_participation` (GDPR Art. 21).
    db::privacy::add_restriction(
        &pool,
        &scope_key,
        USER_1,
        "game_participation",
        Some("opt-out"),
    )
    .await
    .unwrap();

    let raw_rows = db::tomato::list_active_splatted_users(
        &pool,
        GUILD_1,
        &now.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )
    .await
    .unwrap();
    assert_eq!(raw_rows.len(), 2);

    let filtered = filter_public_splatted_rows(&pool, &scope_key, raw_rows).await;
    assert_eq!(filtered.len(), 1);
    assert_eq!(
        filtered[0].0, USER_2,
        "restricted USER_1 must be filtered out of /splatted"
    );

    // Multi-guild splat cleanup clears USER_2 across both GUILD_1 and GUILD_2.
    let cleared = clear_user_splatted_across_guilds(&pool, &[GUILD_1, GUILD_2], USER_2).await;
    assert_eq!(cleared, 2);
    assert!(
        db::tomato::get_user_splatted_until(&pool, GUILD_1, USER_2)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::tomato::get_user_splatted_until(&pool, GUILD_2, USER_2)
            .await
            .unwrap()
            .is_none()
    );

    // 2. GDPR-filtered `/rank` rank + next-rank XP gap exclude `xp_tracking`-restricted users.
    db::xp_ledger::award_system_xp(&pool, GUILD_1, USER_1, 500, "seed", None)
        .await
        .unwrap();
    db::xp_ledger::award_system_xp(&pool, GUILD_1, USER_2, 300, "seed", None)
        .await
        .unwrap();
    db::xp_ledger::award_system_xp(&pool, GUILD_1, USER_3, 100, "seed", None)
        .await
        .unwrap();

    // Restrict USER_2 from `xp_tracking`.
    db::privacy::add_restriction(&pool, &scope_key, USER_2, "xp_tracking", Some("opt-out"))
        .await
        .unwrap();

    let public_count = db::xp_ledger::count_public_ranked_users_window(
        &pool,
        GUILD_1,
        &scope_key,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        public_count, 2,
        "restricted USER_2 excluded from public ranked count"
    );

    let (u3_rank, _) = db::xp_ledger::get_public_user_rank_window(
        &pool,
        USER_3,
        GUILD_1,
        &scope_key,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .unwrap()
    .expect("USER_3 should be ranked");
    assert_eq!(
        u3_rank, 2,
        "USER_3 is #2 publicly (behind USER_1, skipping restricted USER_2)"
    );

    let gap = get_public_xp_gap_to_next_rank(&pool, USER_3, GUILD_1, &scope_key, u3_rank, 100)
        .await
        .unwrap()
        .expect("gap to #1 should exist");
    assert_eq!(
        gap,
        (1, 400),
        "gap must be computed against public #1 USER_1 (500 XP), not restricted USER_2 (300 XP)"
    );
}
