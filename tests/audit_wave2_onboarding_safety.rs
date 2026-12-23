mod common;

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude::{Color, CreateButton, ForumTagId, ReactionType};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::approval::census::render_member_census_picker;
use wlm_discord_bot::bot::approval::self_roles::{parse_discord_emoji, render_member_roles_picker};
use wlm_discord_bot::bot::ask_mod::cards as ask_mod_cards;
use wlm_discord_bot::bot::automod::engine::RuleMatch;
use wlm_discord_bot::bot::automod::{clamp_discord_audit_reason, select_highest_severity_hit};
use wlm_discord_bot::bot::moderation::ModLogCard;
use wlm_discord_bot::bot::privacy::retention_target_guild_ids;
use wlm_discord_bot::bot::resolve_ask_mod_thread_guild_id_from_parts;
use wlm_discord_bot::bot::suggestions::cards as sug_cards;
use wlm_discord_bot::bot::suggestions::merge_forum_status_tags;
use wlm_discord_bot::bot::welcome_wagon::checkins::{
    CheckinErrorDisposition, classify_checkin_http_error,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::ask_mod::AskModThreadRow;
use wlm_discord_bot::db::onboarding::census::{
    self, CensusCategoryRow, CensusCategoryWithOptions, CensusOptionRow, CensusSettingsRow,
};
use wlm_discord_bot::db::onboarding::self_roles::{
    self, SelfRoleGroupRow, SelfRoleGroupWithOptions, SelfRoleOptionRow,
};
use wlm_discord_bot::db::onboarding::{OnboardingError, checkins, welcome_queue};
use wlm_discord_bot::db::suggestions::{SuggestionRow, SuggestionSort};
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_400_200_300_400_500_601;
const INACTIVE_GUILD_ID: u64 = 1_400_200_300_400_500_602;

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("DISCORD_BOT_TOKEN".into(), "wave2-test-bot-token".into());
    env.insert("GUILD_ID".into(), TEST_GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave2-audit-test-secret-with-more-than-32-characters-for-sha512".into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

fn collect_v2_text_chars(val: &serde_json::Value) -> usize {
    match val {
        serde_json::Value::Object(map) => {
            let mut sum = 0usize;
            if map.get("type").and_then(|v| v.as_i64()) == Some(10)
                && let Some(content) = map.get("content").and_then(|v| v.as_str())
            {
                sum += content.chars().count();
            }
            for child in map.values() {
                sum += collect_v2_text_chars(child);
            }
            sum
        }
        serde_json::Value::Array(arr) => arr.iter().map(collect_v2_text_chars).sum(),
        _ => 0,
    }
}

fn collect_button_custom_ids(val: &serde_json::Value, out: &mut Vec<String>) {
    match val {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(|v| v.as_i64()) == Some(2)
                && let Some(cid) = map.get("custom_id").and_then(|v| v.as_str())
            {
                out.push(cid.to_string());
            }
            for child in map.values() {
                collect_button_custom_ids(child, out);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_button_custom_ids(item, out);
            }
        }
        _ => {}
    }
}

fn collect_action_row_button_counts(val: &serde_json::Value, out: &mut Vec<usize>) {
    match val {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(|v| v.as_i64()) == Some(1)
                && let Some(comps) = map.get("components").and_then(|v| v.as_array())
            {
                let btn_count = comps
                    .iter()
                    .filter(|c| c.get("type").and_then(|v| v.as_i64()) == Some(2))
                    .count();
                if btn_count > 0 {
                    out.push(btn_count);
                }
            }
            for child in map.values() {
                collect_action_row_button_counts(child, out);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_action_row_button_counts(item, out);
            }
        }
        _ => {}
    }
}

#[test]
fn ask_mod_edit_guard_resolves_partial_update_guild_from_cached_thread() {
    let g1 = 111_222_333_u64;
    let denied = 999_888_777_u64;
    let allow = |gid: u64| gid == g1;

    // Non-edit DM (guild_id=None, is_edit=false) never resolves.
    assert_eq!(
        resolve_ask_mod_thread_guild_id_from_parts(None, false, Some(g1), allow),
        None
    );
    // Partial MESSAGE_UPDATE inside a cached allowed-guild thread resolves guild_id.
    assert_eq!(
        resolve_ask_mod_thread_guild_id_from_parts(None, true, Some(g1), allow),
        Some(g1)
    );
    // Partial MESSAGE_UPDATE from a disallowed guild is rejected.
    assert_eq!(
        resolve_ask_mod_thread_guild_id_from_parts(None, true, Some(denied), allow),
        None
    );
    // Partial MESSAGE_UPDATE in a DM (no cached thread match) returns None.
    assert_eq!(
        resolve_ask_mod_thread_guild_id_from_parts(None, true, None, allow),
        None
    );
}

#[test]
fn automod_severity_ranking_and_audit_reason_clamping() {
    let mk_hit = |id: i64, tier: &str, action: &str, mins: Option<i64>| RuleMatch {
        rule_id: id,
        rule_name: format!("rule-{id}"),
        rule_type: "keyword".into(),
        tier: tier.into(),
        action: action.into(),
        action_duration_minutes: mins,
        track: "content".into(),
        matched_detail: "matched".into(),
    };

    // Enforce > soft > shadow, and ban > kick > timeout > warn regardless of rule_id order.
    let hits = vec![
        mk_hit(1, "shadow", "ban", None),
        mk_hit(2, "soft", "ban", None),
        mk_hit(3, "enforce", "warn", None),
        mk_hit(4, "enforce", "timeout", Some(10)),
        mk_hit(5, "enforce", "kick", None),
        mk_hit(6, "enforce", "ban", None),
    ];
    let best = select_highest_severity_hit(hits).expect("best hit");
    assert_eq!(best.rule_id, 6);
    assert_eq!(best.tier, "enforce");
    assert_eq!(best.action, "ban");

    // Longer timeout wins tie on same tier/action.
    let timeout_tie = vec![
        mk_hit(10, "enforce", "timeout", Some(5)),
        mk_hit(11, "enforce", "timeout", Some(60)),
    ];
    assert_eq!(
        select_highest_severity_hit(timeout_tie).unwrap().rule_id,
        11
    );

    // 512 URL-encoded byte clamp even under heavy 4-byte emoji + spaces/brackets.
    let heavy_unicode = format!(
        "Automod [🔥🚨]: {}\n{}",
        "🍅".repeat(120),
        "a b c ".repeat(100)
    );
    let clamped = clamp_discord_audit_reason(&heavy_unicode, 512);
    assert!(!clamped.contains('\n'));
    let conservative_encoded_bytes: usize = clamped
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                1
            } else {
                c.len_utf8() * 3
            }
        })
        .sum();
    assert!(
        conservative_encoded_bytes <= 512,
        "clamped audit reason encoded to {conservative_encoded_bytes} bytes (> 512)"
    );
}

#[test]
fn emoji_sanitization_parses_custom_and_unicode_and_omits_invalid_in_pickers() {
    // Custom static & animated Discord emojis parse into ReactionType::Custom.
    match parse_discord_emoji("<:party_blob:123456789012345678>") {
        Some(ReactionType::Custom { animated, id, name }) => {
            assert!(!animated);
            assert_eq!(id.get(), 123456789012345678);
            assert_eq!(name.as_deref(), Some("party_blob"));
        }
        other => panic!("expected static custom emoji, got {other:?}"),
    }
    match parse_discord_emoji("<a:spin_tomato:987654321098765432>") {
        Some(ReactionType::Custom { animated, id, name }) => {
            assert!(animated);
            assert_eq!(id.get(), 987654321098765432);
            assert_eq!(name.as_deref(), Some("spin_tomato"));
        }
        other => panic!("expected animated custom emoji, got {other:?}"),
    }

    // Valid Unicode emojis (single, variation selector, keycap, ZWJ family).
    assert!(matches!(
        parse_discord_emoji("🤝"),
        Some(ReactionType::Unicode(_))
    ));
    assert!(matches!(
        parse_discord_emoji("🏷️"),
        Some(ReactionType::Unicode(_))
    ));
    assert!(matches!(
        parse_discord_emoji("1️⃣"),
        Some(ReactionType::Unicode(_))
    ));
    assert!(matches!(
        parse_discord_emoji("👨‍👩‍👧‍👦"),
        Some(ReactionType::Unicode(_))
    ));

    // Invalid emoji strings are rejected cleanly -> None.
    for bad in [
        "",
        "   ",
        "hello",
        ":smile:",
        "123",
        "<:bad name:123456789012345678>",
        "<:bad:0>",
        "<:bad:notdigits>",
        "😀 extra",
        "\x07",
    ] {
        assert!(
            parse_discord_emoji(bad).is_none(),
            "expected `{bad:?}` to be rejected"
        );
    }

    // Self-roles & Census pickers serialize custom emoji with `id` and omit invalid emoji cleanly.
    let roles_group = SelfRoleGroupWithOptions {
        group: SelfRoleGroupRow {
            id: 1,
            guild_id: TEST_GUILD_ID as i64,
            name: "Interests".into(),
            description: String::new(),
            selection_mode: "multi".into(),
            max_selections: 3,
            sort_order: 0,
            is_enabled: true,
            created_by: None,
            created_at: String::new(),
            updated_at: String::new(),
        },
        options: vec![
            SelfRoleOptionRow {
                id: 10,
                guild_id: TEST_GUILD_ID as i64,
                group_id: 1,
                role_id: 9001,
                label: "Custom".into(),
                description: String::new(),
                emoji: Some("<:cozy:123456789012345678>".into()),
                sort_order: 0,
                created_at: String::new(),
            },
            SelfRoleOptionRow {
                id: 11,
                guild_id: TEST_GUILD_ID as i64,
                group_id: 1,
                role_id: 9002,
                label: "Legacy Bad Emoji".into(),
                description: String::new(),
                emoji: Some(":not_real:".into()),
                sort_order: 1,
                created_at: String::new(),
            },
        ],
    };
    let roles_json = serde_json::to_value(render_member_roles_picker(
        TEST_GUILD_ID,
        "Test Guild",
        &[roles_group],
        &HashSet::new(),
        1,
        None,
    ))
    .unwrap();
    let roles_str = roles_json.to_string();
    assert!(roles_str.contains("123456789012345678"));
    assert!(!roles_str.contains(":not_real:"));

    let mut census_settings = CensusSettingsRow::default_for(TEST_GUILD_ID);
    census_settings.enabled = true;
    let census_cat = CensusCategoryWithOptions {
        category: CensusCategoryRow {
            id: 2,
            guild_id: TEST_GUILD_ID as i64,
            name: "Vibe".into(),
            prompt: String::new(),
            selection_mode: "single".into(),
            max_selections: 1,
            sort_order: 0,
            is_enabled: true,
            created_by: None,
            created_at: String::new(),
            updated_at: String::new(),
        },
        options: vec![
            CensusOptionRow {
                id: 20,
                guild_id: TEST_GUILD_ID as i64,
                category_id: 2,
                label: "Animated".into(),
                description: String::new(),
                emoji: Some("<a:sparkle:223456789012345678>".into()),
                role_id: None,
                sort_order: 0,
                created_at: String::new(),
            },
            CensusOptionRow {
                id: 21,
                guild_id: TEST_GUILD_ID as i64,
                category_id: 2,
                label: "Plain Text".into(),
                description: String::new(),
                emoji: Some("plain_text".into()),
                role_id: None,
                sort_order: 1,
                created_at: String::new(),
            },
        ],
    };
    let census_json = serde_json::to_value(render_member_census_picker(
        TEST_GUILD_ID,
        "Test Guild",
        &census_settings,
        &[census_cat],
        &HashSet::new(),
        1,
        None,
    ))
    .unwrap();
    let census_str = census_json.to_string();
    assert!(census_str.contains("223456789012345678"));
    assert!(!census_str.contains("plain_text"));
}

#[test]
fn mod_log_card_enforces_v2_text_budget_and_chunks_buttons_at_five_per_row() {
    let mut card = ModLogCard::new("🚨 ".to_string() + &"T".repeat(300), Color::RED)
        .summary("S".repeat(900))
        .field("FieldA", "A".repeat(1_000))
        .field("FieldB", "B".repeat(1_000))
        .block("Reason", "R".repeat(2_000))
        .footer("F".repeat(400));

    for i in 1..=12 {
        card = card.button(CreateButton::new(format!("btn_{i}")).label(format!("Btn {i}")));
    }

    let comps = card.into_components();
    let json = serde_json::to_value(&comps).expect("serialize ModLogCard");

    let total_chars = collect_v2_text_chars(&json);
    assert!(
        total_chars <= 3_950,
        "ModLogCard exceeded 3,950 V2 text budget: got {total_chars} chars"
    );

    let mut row_counts = Vec::new();
    collect_action_row_button_counts(&json, &mut row_counts);
    assert_eq!(row_counts, vec![5, 5, 2]);
    assert!(row_counts.iter().all(|&n| n <= 5));
}

#[test]
fn pagination_clamps_out_of_range_pages_and_never_emits_duplicate_custom_ids() {
    let sample_ask = vec![AskModThreadRow {
        id: 1,
        guild_id: TEST_GUILD_ID as i64,
        author_id: 42,
        topic: "question".into(),
        subject: "Question".into(),
        initial_message: "Body".into(),
        parent_channel_id: 100,
        thread_id: 200,
        starter_message_id: None,
        staff_alert_channel_id: None,
        staff_alert_message_id: None,
        status: "open".into(),
        claimed_by: None,
        claimed_at: None,
        closed_by: None,
        closed_at: None,
        close_summary: None,
        internal_note: None,
        message_count: 1,
        last_message_at: "2026-12-01T12:00:00Z".into(),
        last_message_by: Some(42),
        last_staff_reply_at: None,
        sla_reminded_at: None,
        sla_delivery_status: "pending".into(),
        created_at: "2026-12-01T12:00:00Z".into(),
        updated_at: "2026-12-01T12:00:00Z".into(),
    }];

    let sample_sug = vec![SuggestionRow {
        id: 1,
        guild_id: TEST_GUILD_ID as i64,
        author_id: 42,
        category: "general".into(),
        title: "Idea".into(),
        body: "Description of idea".into(),
        status: "open".into(),
        show_author_name: false,
        upvotes: 3,
        downvotes: 1,
        vote_score: 2,
        board_channel_id: None,
        board_message_id: None,
        board_thread_id: None,
        mod_alert_channel_id: None,
        mod_alert_message_id: None,
        moderated_by: None,
        moderated_at: None,
        status_updated_by: None,
        status_updated_at: None,
        staff_response: None,
        internal_note: None,
        created_at: "2026-12-01T12:00:00Z".into(),
        updated_at: "2026-12-01T12:00:00Z".into(),
    }];

    // Test boundary AND out-of-range page numbers (0, 1, 2, 3, 99) when total = 10 (total_pages = 2).
    for page in [0, 1, 2, 3, 99] {
        let cards = [
            serde_json::to_value(ask_mod_cards::build_mine_card(
                &sample_ask,
                TEST_GUILD_ID,
                page,
                10,
            ))
            .unwrap(),
            serde_json::to_value(sug_cards::build_browse_card(
                "all",
                SuggestionSort::TopVoted,
                &sample_sug,
                page,
                10,
            ))
            .unwrap(),
            serde_json::to_value(sug_cards::build_mine_card(
                &sample_sug,
                page,
                10,
                true,
                None,
            ))
            .unwrap(),
        ];

        for card_json in cards {
            let mut ids = Vec::new();
            collect_button_custom_ids(&card_json, &mut ids);
            let unique: HashSet<&String> = ids.iter().collect();
            assert_eq!(
                ids.len(),
                unique.len(),
                "Duplicate custom_id emitted for page={page}: {ids:?}"
            );
            assert!(
                ids.iter().any(|id| id.contains(":prev:")),
                "Expected distinct :prev: pagination id for page={page}, got {ids:?}"
            );
            assert!(
                ids.iter().any(|id| id.contains(":next:")),
                "Expected distinct :next: pagination id for page={page}, got {ids:?}"
            );
        }
    }
}

#[test]
fn checkin_http_error_classifier_and_forum_tag_merge_behave_accurately() {
    use poise::serenity_prelude::http::StatusCode as SerenityStatus;

    assert_eq!(
        classify_checkin_http_error(SerenityStatus::FORBIDDEN, Some(50007)),
        CheckinErrorDisposition::DmClosed
    );
    assert_eq!(
        classify_checkin_http_error(SerenityStatus::TOO_MANY_REQUESTS, Some(0)),
        CheckinErrorDisposition::RetryTransient
    );
    assert_eq!(
        classify_checkin_http_error(SerenityStatus::SERVICE_UNAVAILABLE, Some(0)),
        CheckinErrorDisposition::RetryTransient
    );
    assert_eq!(
        classify_checkin_http_error(SerenityStatus::BAD_REQUEST, Some(50035)),
        CheckinErrorDisposition::PermanentFailure
    );

    // Forum status tag merge preserves non-status category/staff tags & replaces old status tag.
    let cat_tag = ForumTagId::new(101);
    let staff_tag = ForumTagId::new(102);
    let old_status = ForumTagId::new(201);
    let new_status = ForumTagId::new(202);
    let managed = HashSet::from([old_status, new_status]);

    let merged = merge_forum_status_tags(
        &[cat_tag, old_status, staff_tag],
        &managed,
        Some(new_status),
    );
    assert_eq!(merged, vec![cat_tag, staff_tag, new_status]);

    // Enforces Discord's 5-tag thread cap while preserving the new status tag.
    let five_custom = vec![
        ForumTagId::new(1),
        ForumTagId::new(2),
        ForumTagId::new(3),
        ForumTagId::new(4),
        ForumTagId::new(5),
    ];
    let capped = merge_forum_status_tags(&five_custom, &managed, Some(new_status));
    assert_eq!(capped.len(), 5);
    assert_eq!(capped[4], new_status);
}

#[tokio::test]
async fn onboarding_stale_claim_reaper_atomic_response_and_terminal_queue_guards() {
    let pool = test_pool().await;
    let uid: u64 = 9_100_000_000_000_111;
    let staff_uid: u64 = 9_100_000_000_000_222;

    // 1. Stale check-in claim reaper reclaims rows with claimed_at < now - 15m and leaves fresh claims alone.
    let past = Utc::now() - Duration::hours(48);
    checkins::schedule_member_checkins(&pool, TEST_GUILD_ID, uid, past, &[1, 24])
        .await
        .unwrap();
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let claimed = checkins::claim_due_checkins(&pool, TEST_GUILD_ID, &now_iso, 10)
        .await
        .unwrap();
    assert_eq!(claimed.len(), 2);

    // Backdate ONLY the first claimed row to 25 minutes ago.
    let stale_ts = (Utc::now() - Duration::minutes(25))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE onboarding_checkin_dms SET claimed_at = $2 WHERE id = $1")
        .bind(claimed[0].id)
        .bind(&stale_ts)
        .execute(&pool)
        .await
        .unwrap();

    let cutoff_15m = (Utc::now() - Duration::minutes(15))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let reaped = checkins::reap_stale_claimed_checkins(&pool, TEST_GUILD_ID, &cutoff_15m)
        .await
        .unwrap();
    assert_eq!(reaped, 1);

    // Only the reaped row is claimable again.
    let reclaimed = checkins::claim_due_checkins(&pool, TEST_GUILD_ID, &now_iso, 10)
        .await
        .unwrap();
    assert_eq!(reclaimed.len(), 1);
    assert_eq!(reclaimed[0].id, claimed[0].id);

    // 2. Atomic single-response check-in anti-spam: first response wins, second returns Ok(None).
    checkins::mark_checkin_sent(&pool, claimed[0].id)
        .await
        .unwrap();
    let first_resp =
        checkins::record_checkin_response(&pool, TEST_GUILD_ID, claimed[0].id, uid, "need_help")
            .await
            .unwrap();
    assert!(first_resp.is_some());
    assert_eq!(
        first_resp.unwrap().member_response.as_deref(),
        Some("need_help")
    );

    let duplicate_resp =
        checkins::record_checkin_response(&pool, TEST_GUILD_ID, claimed[0].id, uid, "need_help")
            .await
            .unwrap();
    assert!(
        duplicate_resp.is_none(),
        "Duplicate check-in button click must not overwrite or re-trigger alerts"
    );

    // 3. Terminal welcome-queue guards refuse overwriting graduated/departed, and rejoin resets fields.
    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, uid, None)
        .await
        .unwrap();
    welcome_queue::mark_welcome_engaged(&pool, TEST_GUILD_ID, uid, Some(staff_uid))
        .await
        .unwrap();
    welcome_queue::escalate_welcome_item(&pool, TEST_GUILD_ID, uid, Some(staff_uid), "Needs help")
        .await
        .unwrap();

    // Mark departed -> engage & escalate MUST fail with Conflict.
    welcome_queue::mark_welcome_departed(&pool, TEST_GUILD_ID, uid)
        .await
        .unwrap();
    assert!(matches!(
        welcome_queue::mark_welcome_engaged(&pool, TEST_GUILD_ID, uid, Some(staff_uid)).await,
        Err(OnboardingError::Conflict(_))
    ));
    assert!(matches!(
        welcome_queue::escalate_welcome_item(&pool, TEST_GUILD_ID, uid, Some(staff_uid), "Retry")
            .await,
        Err(OnboardingError::Conflict(_))
    ));

    // Rejoin resets engaged_* and escalated_* cleanly to NULL!
    let rejoined = welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, uid, None)
        .await
        .unwrap();
    assert_eq!(rejoined.status, "pending");
    assert_eq!(rejoined.engaged_by, None);
    assert_eq!(rejoined.engaged_at, None);
    assert_eq!(rejoined.escalated_by, None);
    assert_eq!(rejoined.escalated_at, None);
    assert_eq!(rejoined.escalation_reason, None);

    // Mark graduated -> engage & escalate MUST also fail with Conflict.
    welcome_queue::mark_welcome_graduated(&pool, TEST_GUILD_ID, uid)
        .await
        .unwrap();
    assert!(matches!(
        welcome_queue::mark_welcome_engaged(&pool, TEST_GUILD_ID, uid, Some(staff_uid)).await,
        Err(OnboardingError::Conflict(_))
    ));
    assert!(matches!(
        welcome_queue::escalate_welcome_item(&pool, TEST_GUILD_ID, uid, Some(staff_uid), "Retry")
            .await,
        Err(OnboardingError::Conflict(_))
    ));

    // 4. OnboardingError::Database sanitizes user_message() so raw SQL errors never leak.
    let db_err = OnboardingError::Database("pq: relation \"secret_table\" does not exist".into());
    let safe_msg = db_err.user_message();
    assert!(!safe_msg.contains("secret_table"));
    assert!(!safe_msg.contains("pq:"));
}

#[tokio::test]
async fn onboarding_disabled_checks_api_fail_closed_mine_filter_and_inactive_gdpr_retention() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-w2-admin", 6000, true, true, true).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-w2-ww", 6001, false, false, true).await;
    let router = api::build_router(state.clone());

    // 1. Disabled self-role group & census category validation + invalid emoji rejection in DB layer.
    let disabled_group = self_roles::create_group(
        &pool,
        TEST_GUILD_ID,
        Some(6000),
        &self_roles::UpsertSelfRoleGroupInput {
            name: "Disabled Group".into(),
            description: String::new(),
            selection_mode: "multi".into(),
            max_selections: 2,
            sort_order: 0,
            is_enabled: false,
        },
    )
    .await
    .unwrap();
    assert!(!disabled_group.is_enabled);
    assert!(matches!(
        self_roles::add_option(
            &pool,
            TEST_GUILD_ID,
            disabled_group.id,
            &self_roles::UpsertSelfRoleOptionInput {
                role_id: 9_200_000_000_000_001,
                label: "Bad Emoji".into(),
                description: String::new(),
                emoji: Some("not_an_emoji".into()),
                sort_order: 0,
            },
        )
        .await,
        Err(OnboardingError::Validation(_))
    ));

    let disabled_cat = census::create_category(
        &pool,
        TEST_GUILD_ID,
        Some(6000),
        &census::UpsertCensusCategoryInput {
            name: "Disabled Census Cat".into(),
            prompt: String::new(),
            selection_mode: "single".into(),
            max_selections: 1,
            sort_order: 0,
            is_enabled: false,
        },
    )
    .await
    .unwrap();
    let cat_opt = census::add_option(
        &pool,
        TEST_GUILD_ID,
        disabled_cat.id,
        &census::UpsertCensusOptionInput {
            label: "Opt A".into(),
            description: String::new(),
            emoji: Some("🤝".into()),
            role_id: None,
            sort_order: 0,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        census::replace_member_category_responses(
            &pool,
            TEST_GUILD_ID,
            7777,
            disabled_cat.id,
            &[cat_opt.id],
        )
        .await,
        Err(OnboardingError::Validation(_))
    ));

    // 2. API role & channel validation MUST fail closed offline with 503 SERVICE_UNAVAILABLE.
    let role_opt_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/onboarding/self-roles/groups/{}/options",
                    disabled_group.id
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "role_id": "9200000000000005",
                        "label": "Community Ping"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(role_opt_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    let checkin_ch_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/welcome-wagon/checkins/settings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "checkin_dms_enabled": true,
                        "checkin_delays_hours": [24, 72],
                        "checkin_templates": [],
                        "falling_off_enabled": true,
                        "falling_off_days": 7,
                        "falling_off_channel_id": "9300000000000009"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(checkin_ch_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 3. `?status=mine` aligns exactly with `counts.claimed_by_me` (excluding engaged items).
    db::settings::upsert_guild_settings(
        &pool,
        TEST_GUILD_ID,
        &db::settings::UpdateGuildSettings {
            welcome_wagon_enabled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(TEST_GUILD_ID);
    let u_claimed: u64 = 9_400_000_000_000_001;
    let u_engaged: u64 = 9_400_000_000_000_002;
    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, u_claimed, None)
        .await
        .unwrap();
    welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, u_claimed, 6001, false)
        .await
        .unwrap();
    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, u_engaged, None)
        .await
        .unwrap();
    welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, u_engaged, 6001, false)
        .await
        .unwrap();
    welcome_queue::mark_welcome_engaged(&pool, TEST_GUILD_ID, u_engaged, Some(6001))
        .await
        .unwrap();

    let mine_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/welcome-wagon/queue?status=mine")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mine_resp.status(), StatusCode::OK);
    let mine_json = json_body(mine_resp).await;
    let claimed_by_me_count = mine_json["counts"]["claimed_by_me"].as_u64().unwrap();
    let mine_items = mine_json["items"].as_array().unwrap();
    assert_eq!(claimed_by_me_count, 1);
    assert_eq!(mine_items.len() as u64, claimed_by_me_count);
    assert_eq!(mine_items[0]["user_id"], u_claimed.to_string());

    // 4. GDPR retention target guilds include inactive guilds persisted in PostgreSQL.
    db::guilds::upsert_guild(&pool, INACTIVE_GUILD_ID, "Departed Guild", None, false)
        .await
        .unwrap();
    db::guilds::mark_guild_inactive(&pool, INACTIVE_GUILD_ID)
        .await
        .unwrap();
    let retention_gids = retention_target_guild_ids(&state).await;
    assert!(
        retention_gids.contains(&INACTIVE_GUILD_ID),
        "Inactive guild must be included in GDPR retention cleanup targets: {retention_gids:?}"
    );
}
