mod common;

use chrono::{Duration, Utc};
use regex::Regex;
use serde_json::Value;

use common::test_pool;
use wlm_discord_bot::bot::approval::{
    ApprovalPolicy, MemberOnboardingInput, MissedJoinAction, classify_member_for_reconciliation,
    evaluate_member_update_auto_approve_policy, validate_approval_eligibility,
};
use wlm_discord_bot::bot::levels::get_public_xp_gap_to_next_rank;
use wlm_discord_bot::bot::qa::cards::build_forum_question_card;
use wlm_discord_bot::config::DEFAULT_PRONOUN_REGEX;
use wlm_discord_bot::db;
use wlm_discord_bot::db::moderation_cases::{self, ReversalEligibility};
use wlm_discord_bot::db::qa::{QaQuestionRow, QaTagRow};
use wlm_discord_bot::db::tomato::TomatoStatField;
use wlm_discord_bot::db::xp_ledger::XpLeaderboardWindow;

const GUILD_ID: u64 = 777_000_000_000_000_001;
const TARGET_A: u64 = 777_000_000_000_000_101;
const TARGET_B: u64 = 777_000_000_000_000_102;
const TARGET_C: u64 = 777_000_000_000_000_103;
const MOD_ONE: u64 = 777_000_000_000_000_201;
const MOD_TWO: u64 = 777_000_000_000_000_202;

#[tokio::test]
async fn void_case_auto_closes_pending_appeal_and_prevents_timeout_auto_uphold() {
    let pool = test_pool().await;

    let case_id = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "ban",
        Some(TARGET_A),
        None,
        MOD_ONE,
        "Mistaken ban",
    )
    .await
    .unwrap();

    let appeal = moderation_cases::submit_appeal(
        &pool,
        GUILD_ID,
        case_id,
        TARGET_A,
        "I believe this ban was applied to the wrong user account.",
    )
    .await
    .unwrap();
    assert_eq!(appeal.status, "pending");

    let voided =
        moderation_cases::void_case(&pool, GUILD_ID, case_id, MOD_TWO, "Confirmed wrong user ID")
            .await
            .unwrap();
    assert!(voided.voided_at.is_some());

    // Pending appeal must be closed inside the same transaction with a valid CHECK status.
    let after = moderation_cases::get_appeal_by_case(&pool, GUILD_ID, case_id)
        .await
        .unwrap()
        .expect("appeal row should still exist for audit trail");
    assert_eq!(after.status, "overturned");
    assert_eq!(after.reviewer_id, Some(MOD_TWO as i64));
    assert!(after.resolved_at.is_some());
    assert!(
        after
            .reviewer_reason
            .as_deref()
            .unwrap_or("")
            .contains("took this penalty back: Confirmed wrong user ID"),
        "expected reviewer_reason to say why, got {:?}",
        after.reviewer_reason
    );

    let comments = moderation_cases::list_case_comments(&pool, GUILD_ID, case_id)
        .await
        .unwrap();
    assert!(
        comments.iter().any(|c| c
            .content
            .contains(&format!("Appeal #{}: Accepted.", appeal.id))),
        "expected a comment about the appeal"
    );

    // Even if timeout_at is in the past, expire_overdue_appeals must never auto-uphold it.
    let past = (Utc::now() - Duration::hours(96))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE moderation_appeals SET timeout_at = $1 WHERE id = $2")
        .bind(&past)
        .bind(appeal.id)
        .execute(&pool)
        .await
        .unwrap();

    // Also test defense-in-depth: a pre-existing orphaned pending appeal on an already-voided case
    // must be skipped by expire_overdue_appeals too.
    let case_id_2 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "timeout",
        Some(TARGET_B),
        None,
        MOD_ONE,
        "Old timeout",
    )
    .await
    .unwrap();
    let appeal_2 = moderation_cases::submit_appeal(
        &pool,
        GUILD_ID,
        case_id_2,
        TARGET_B,
        "Appealing a timeout that was already voided directly in DB.",
    )
    .await
    .unwrap();
    sqlx::query("UPDATE moderation_logs SET voided_at = utc_now_iso() WHERE id = $1")
        .bind(case_id_2)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE moderation_appeals SET timeout_at = $1 WHERE id = $2")
        .bind(&past)
        .bind(appeal_2.id)
        .execute(&pool)
        .await
        .unwrap();

    let expired = moderation_cases::expire_overdue_appeals(&pool, GUILD_ID)
        .await
        .unwrap();
    assert!(
        expired.is_empty(),
        "must never auto-uphold appeals on voided cases, got {expired:?}"
    );
}

#[tokio::test]
async fn active_case_reversal_guard_blocks_superseded_cases_and_allows_active_ones() {
    let pool = test_pool().await;

    // 1. Two bans for the same target: older ban must NOT trigger Discord unban while newer ban is active.
    let ban1 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "ban",
        Some(TARGET_A),
        None,
        MOD_ONE,
        "First ban",
    )
    .await
    .unwrap();
    let ban2 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "ban",
        Some(TARGET_A),
        None,
        MOD_ONE,
        "Second active ban",
    )
    .await
    .unwrap();

    // Voiding older ban1 must skip Discord reversal because ban2 supersedes it.
    moderation_cases::void_case(&pool, GUILD_ID, ban1, MOD_TWO, "Clearing old record")
        .await
        .unwrap();
    let elig_ban1 =
        moderation_cases::check_case_reversal_eligibility(&pool, GUILD_ID, ban1, "ban", TARGET_A)
            .await
            .unwrap();
    assert_eq!(
        elig_ban1,
        ReversalEligibility::Replaced { newer: Some(ban2) }
    );

    // Voiding latest ban2 IS allowed to reverse Discord ban (even right after void_case marks it voided).
    moderation_cases::void_case(&pool, GUILD_ID, ban2, MOD_TWO, "Overturned latest ban")
        .await
        .unwrap();
    let elig_ban2 =
        moderation_cases::check_case_reversal_eligibility(&pool, GUILD_ID, ban2, "ban", TARGET_A)
            .await
            .unwrap();
    assert_eq!(
        elig_ban2,
        ReversalEligibility::Allowed {
            active_temp_ban_id: None
        }
    );

    // 2. Temp-ban matching active `temp_bans.case_id` guard.
    let tb_case_1 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "tempban",
        Some(TARGET_B),
        None,
        MOD_ONE,
        "First tempban",
    )
    .await
    .unwrap();
    let _tb1 = moderation_cases::create_temp_ban(
        &pool,
        GUILD_ID,
        TARGET_B,
        Some(tb_case_1),
        MOD_ONE,
        "First tempban",
        60,
    )
    .await
    .unwrap();

    let tb_case_2 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "tempban",
        Some(TARGET_B),
        None,
        MOD_ONE,
        "Newer active tempban",
    )
    .await
    .unwrap();
    let tb2 = moderation_cases::create_temp_ban(
        &pool,
        GUILD_ID,
        TARGET_B,
        Some(tb_case_2),
        MOD_ONE,
        "Newer active tempban",
        120,
    )
    .await
    .unwrap();

    // Older tempban must be skipped.
    let elig_tb1 = moderation_cases::check_case_reversal_eligibility(
        &pool, GUILD_ID, tb_case_1, "tempban", TARGET_B,
    )
    .await
    .unwrap();
    assert_eq!(
        elig_tb1,
        ReversalEligibility::Replaced {
            newer: Some(tb_case_2)
        }
    );

    // Active tempban matching `temp_bans.case_id` must be allowed with its exact `temp_bans.id`.
    let elig_tb2 = moderation_cases::check_case_reversal_eligibility(
        &pool, GUILD_ID, tb_case_2, "tempban", TARGET_B,
    )
    .await
    .unwrap();
    assert_eq!(
        elig_tb2,
        ReversalEligibility::Allowed {
            active_temp_ban_id: Some(tb2.id)
        }
    );

    // Once lifted/expired, voiding tb_case_2 must skip Discord unban.
    moderation_cases::mark_temp_ban_lifted_by_id(&pool, GUILD_ID, tb2.id, "Expired")
        .await
        .unwrap();
    let elig_tb2_after_lift = moderation_cases::check_case_reversal_eligibility(
        &pool, GUILD_ID, tb_case_2, "tempban", TARGET_B,
    )
    .await
    .unwrap();
    assert_eq!(
        elig_tb2_after_lift,
        ReversalEligibility::Replaced { newer: None }
    );

    // 3. Timeouts: older timeout must not lift newer active timeout.
    let to1 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "timeout",
        Some(TARGET_C),
        None,
        MOD_ONE,
        "Old timeout",
    )
    .await
    .unwrap();
    let to2 = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "timeout",
        Some(TARGET_C),
        None,
        MOD_ONE,
        "Current timeout",
    )
    .await
    .unwrap();

    let elig_to1 = moderation_cases::check_case_reversal_eligibility(
        &pool, GUILD_ID, to1, "timeout", TARGET_C,
    )
    .await
    .unwrap();
    assert_eq!(elig_to1, ReversalEligibility::Replaced { newer: Some(to2) });

    moderation_cases::void_case(&pool, GUILD_ID, to2, MOD_TWO, "Lifting active timeout")
        .await
        .unwrap();
    let elig_to2 = moderation_cases::check_case_reversal_eligibility(
        &pool, GUILD_ID, to2, "timeout", TARGET_C,
    )
    .await
    .unwrap();
    assert_eq!(
        elig_to2,
        ReversalEligibility::Allowed {
            active_temp_ban_id: None
        }
    );

    // 4. Non-reversible actions skip cleanly.
    let warn_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        Some(TARGET_C),
        None,
        MOD_ONE,
        "Warning",
    )
    .await
    .unwrap();
    let elig_warn = moderation_cases::check_case_reversal_eligibility(
        &pool,
        GUILD_ID,
        warn_case,
        "warn_yellow",
        TARGET_C,
    )
    .await
    .unwrap();
    assert!(matches!(elig_warn, ReversalEligibility::Skip(_)));
}

#[test]
fn onboarding_reconcile_auto_approve_and_screening_policies_work_safely() {
    let re = Regex::new(DEFAULT_PRONOUN_REGEX).expect("valid pronoun regex");
    let now = Utc::now();
    let watermark = Some(now - Duration::minutes(10));

    // Newcomer who joined during downtime, picked Discord Server Onboarding roles, and has compliant pronouns.
    let onboarding_newcomer = MemberOnboardingInput {
        is_bot: false,
        is_owner: false,
        is_pending: false,
        is_guest: false,
        is_staff: false,
        above_or_equal_bot: false,
        has_member_role: false,
        has_unapproved_role: false,
        roles_empty: false,
        has_restricted_role_name: false,
        joined_at: Some(now - Duration::minutes(3)),
        server_nick: Some("Alex (they/them)"),
    };
    assert_eq!(
        classify_member_for_reconciliation(&onboarding_newcomer, &re, watermark, now),
        MissedJoinAction::AutoApprove
    );

    // Standard self-service policy still blocks accounts with non-waiting-room roles (prevents self-approve bypass).
    assert!(
        validate_approval_eligibility(
            false,
            false,
            false,
            false,
            false,
            false,
            ApprovalPolicy::Standard,
        )
        .is_err()
    );

    // Reconciliation / screening policy allows non-pending, non-guest, non-restricted newcomers with onboarding roles.
    assert!(
        validate_approval_eligibility(
            false,
            false,
            false,
            false,
            false,
            false,
            ApprovalPolicy::AllowOnboardingRoles,
        )
        .is_ok()
    );

    // Security invariants STILL hold under AllowOnboardingRoles: pending, guest, and restricted roles are blocked!
    assert!(
        validate_approval_eligibility(
            true,
            false,
            false,
            false,
            false,
            false,
            ApprovalPolicy::AllowOnboardingRoles,
        )
        .is_err()
    );
    assert!(
        validate_approval_eligibility(
            false,
            true,
            false,
            false,
            false,
            false,
            ApprovalPolicy::AllowOnboardingRoles,
        )
        .is_err()
    );
    assert!(
        validate_approval_eligibility(
            false,
            false,
            true,
            false,
            false,
            false,
            ApprovalPolicy::AllowOnboardingRoles,
        )
        .is_err()
    );

    // Membership Screening completion with unchanged server nick (compliant global_name) must NOT be stranded!
    assert_eq!(
        evaluate_member_update_auto_approve_policy(true, true, false, false, true),
        Some(ApprovalPolicy::Standard)
    );
    assert_eq!(
        evaluate_member_update_auto_approve_policy(true, true, false, false, false),
        Some(ApprovalPolicy::AllowOnboardingRoles)
    );
    // Restricted member completing screening is still blocked.
    assert_eq!(
        evaluate_member_update_auto_approve_policy(true, true, true, false, false),
        None
    );
    // Regular (non-screening) update with unchanged nick is skipped.
    assert_eq!(
        evaluate_member_update_auto_approve_policy(false, true, false, true, false),
        None
    );
    // Regular (non-screening) nick edit by a member with custom roles (no Unapproved) is blocked.
    assert_eq!(
        evaluate_member_update_auto_approve_policy(false, false, false, false, false),
        None
    );
}

fn sample_question(status: &str, moderated_at: Option<&str>) -> QaQuestionRow {
    QaQuestionRow {
        id: 42,
        guild_id: GUILD_ID as i64,
        category_id: 1,
        category_name: "General".to_string(),
        author_id: TARGET_A as i64,
        show_author_name: false,
        title: "SECRET_UNMODERATED_TITLE_999".to_string(),
        body: "SECRET_UNMODERATED_BODY_999".to_string(),
        status: status.to_string(),
        vote_score: 5,
        answer_count: 1,
        view_count: 12,
        accepted_answer_id: Some(99),
        escalation_level: 0,
        moderated_by: moderated_at.map(|_| MOD_ONE as i64),
        moderated_at: moderated_at.map(str::to_string),
        moderation_reason: None,
        closed_at: (status == "closed").then(|| "2026-01-02T00:00:00Z".to_string()),
        closed_by: (status == "closed").then_some(MOD_ONE as i64),
        close_reason: (status == "closed").then(|| "Answered elsewhere".to_string()),
        internal_close_note: None,
        mod_alert_channel_id: None,
        mod_alert_message_id: None,
        forum_channel_id: Some(111),
        forum_thread_id: Some(222),
        forum_starter_message_id: Some(222),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-02T00:00:00Z".to_string(),
    }
}

fn sample_tags() -> Vec<QaTagRow> {
    vec![QaTagRow {
        id: 7,
        guild_id: GUILD_ID as i64,
        name: "SECRET_EDITED_TAG".to_string(),
        slug: "secret-edited-tag".to_string(),
        question_count: 1,
        created_at: "2026-01-01T00:00:00Z".to_string(),
    }]
}

#[test]
fn qa_forum_card_redacts_pending_and_rejected_questions() {
    let tags = sample_tags();
    let accepted = Some(("Helper", "Accepted answer body text"));

    // Pending edit must NOT expose unreviewed title, body, or edited tags.
    let pending_q = sample_question("pending", None);
    let pending_json: Value = serde_json::to_value(build_forum_question_card(
        &pending_q,
        &tags,
        "Anonymous",
        accepted,
    ))
    .unwrap();
    let pending_str = pending_json.to_string();
    assert!(pending_str.contains("This question is currently under moderator review."));
    assert!(!pending_str.contains("SECRET_UNMODERATED_TITLE_999"));
    assert!(!pending_str.contains("SECRET_UNMODERATED_BODY_999"));
    assert!(!pending_str.contains("SECRET_EDITED_TAG"));
    assert!(!pending_str.contains("Accepted answer body text"));

    // Rejected edit must render unpublished placeholder and never expose rejected text.
    let rejected_q = sample_question("rejected", Some("2026-01-02T00:00:00Z"));
    let rejected_json: Value = serde_json::to_value(build_forum_question_card(
        &rejected_q,
        &tags,
        "Anonymous",
        accepted,
    ))
    .unwrap();
    let rejected_str = rejected_json.to_string();
    assert!(rejected_str.contains("This question is not currently published."));
    assert!(!rejected_str.contains("SECRET_UNMODERATED_TITLE_999"));
    assert!(!rejected_str.contains("SECRET_UNMODERATED_BODY_999"));
    assert!(!rejected_str.contains("SECRET_EDITED_TAG"));

    // Closed without ever being moderated (e.g. closed while pending after edit) stays redacted.
    let unmoderated_closed_q = sample_question("closed", None);
    let unmod_closed_str = serde_json::to_value(build_forum_question_card(
        &unmoderated_closed_q,
        &tags,
        "Anonymous",
        accepted,
    ))
    .unwrap()
    .to_string();
    assert!(unmod_closed_str.contains("This question is not currently published."));
    assert!(!unmod_closed_str.contains("SECRET_UNMODERATED_TITLE_999"));
    assert!(!unmod_closed_str.contains("SECRET_UNMODERATED_BODY_999"));

    // Approved question renders full title, body, tags, and accepted answer.
    let approved_q = sample_question("approved", Some("2026-01-01T00:00:00Z"));
    let approved_str = serde_json::to_value(build_forum_question_card(
        &approved_q,
        &tags,
        "Anonymous",
        accepted,
    ))
    .unwrap()
    .to_string();
    assert!(approved_str.contains("SECRET_UNMODERATED_TITLE_999"));
    assert!(approved_str.contains("SECRET_UNMODERATED_BODY_999"));
    assert!(approved_str.contains("SECRET_EDITED_TAG"));
    assert!(approved_str.contains("Accepted answer body text"));

    // Previously moderated closed question remains readable with its close reason.
    let moderated_closed_q = sample_question("closed", Some("2026-01-01T00:00:00Z"));
    let mod_closed_str = serde_json::to_value(build_forum_question_card(
        &moderated_closed_q,
        &tags,
        "Anonymous",
        accepted,
    ))
    .unwrap()
    .to_string();
    assert!(mod_closed_str.contains("SECRET_UNMODERATED_TITLE_999"));
    assert!(mod_closed_str.contains("SECRET_UNMODERATED_BODY_999"));
    assert!(mod_closed_str.contains("Answered elsewhere"));
}

#[tokio::test]
async fn gdpr_filtered_xp_rank_gap_and_leaderboards_exclude_restricted_members() {
    let pool = test_pool().await;
    let privacy_scope = format!("guild:{GUILD_ID}");
    let tomato_scope = format!("guild:{GUILD_ID}");
    let now = Utc::now();

    // Seed 3 XP users: TARGET_A has highest XP (1000), TARGET_B has 600, TARGET_C has 400.
    for (uid, xp) in [
        (TARGET_A, 1000_i64),
        (TARGET_B, 600_i64),
        (TARGET_C, 400_i64),
    ] {
        let lvl = db::levels::level_for_total_xp(xp);
        sqlx::query(
            "INSERT INTO users (user_id, guild_id, xp, level, is_approved) VALUES ($1, $2, $3, $4, TRUE)",
        )
        .bind(uid as i64)
        .bind(GUILD_ID as i64)
        .bind(xp)
        .bind(lvl)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Restrict TARGET_A's `xp_tracking` via GDPR processing_restrictions.
    db::privacy::add_restriction(
        &pool,
        &privacy_scope,
        TARGET_A,
        "xp_tracking",
        Some("GDPR opt-out"),
    )
    .await
    .unwrap();

    let count = db::xp_ledger::count_public_ranked_users_window(
        &pool,
        GUILD_ID,
        &privacy_scope,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .unwrap();
    assert_eq!(count, 2);

    let board = db::xp_ledger::get_public_leaderboard_window(
        &pool,
        GUILD_ID,
        &privacy_scope,
        XpLeaderboardWindow::AllTime,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(board.len(), 2);
    assert_eq!(board[0].user_id, TARGET_B as i64);
    assert_eq!(board[1].user_id, TARGET_C as i64);

    // TARGET_A has no public rank; TARGET_B is #1 (no gap); TARGET_C is #2 with 200 XP gap behind #1 (not 400 behind restricted TARGET_A).
    assert_eq!(
        db::xp_ledger::get_public_user_rank_window(
            &pool,
            TARGET_A,
            GUILD_ID,
            &privacy_scope,
            XpLeaderboardWindow::AllTime,
            now,
        )
        .await
        .unwrap(),
        None
    );
    let rank_b = db::xp_ledger::get_public_user_rank_window(
        &pool,
        TARGET_B,
        GUILD_ID,
        &privacy_scope,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .unwrap()
    .map(|(r, _)| r);
    assert_eq!(rank_b, Some(1));
    assert_eq!(
        get_public_xp_gap_to_next_rank(&pool, TARGET_B, GUILD_ID, &privacy_scope, 1, 600)
            .await
            .unwrap(),
        None
    );

    let rank_c = db::xp_ledger::get_public_user_rank_window(
        &pool,
        TARGET_C,
        GUILD_ID,
        &privacy_scope,
        XpLeaderboardWindow::AllTime,
        now,
    )
    .await
    .unwrap()
    .map(|(r, _)| r);
    assert_eq!(rank_c, Some(2));
    assert_eq!(
        get_public_xp_gap_to_next_rank(&pool, TARGET_C, GUILD_ID, &privacy_scope, 2, 400)
            .await
            .unwrap(),
        Some((1, 200))
    );

    // Tomato leaderboard excludes both GDPR `game_participation` restricted and `opted_out = TRUE` players.
    sqlx::query(
        "INSERT INTO tomato_stats (scope_key, user_id, tomatoes_landed, opted_out)
         VALUES ($1, $2, 50, FALSE), ($1, $3, 40, TRUE), ($1, $4, 25, FALSE)",
    )
    .bind(&tomato_scope)
    .bind(TARGET_A as i64)
    .bind(TARGET_B as i64)
    .bind(TARGET_C as i64)
    .execute(&pool)
    .await
    .unwrap();
    db::privacy::add_restriction(
        &pool,
        &privacy_scope,
        TARGET_A,
        "game_participation",
        Some("GDPR opt-out"),
    )
    .await
    .unwrap();

    let tomato_count = db::tomato::count_public_leaderboard_players(
        &pool,
        &tomato_scope,
        &privacy_scope,
        TomatoStatField::TomatoesLanded,
    )
    .await
    .unwrap();
    assert_eq!(tomato_count, 1);

    let tomato_board = db::tomato::get_public_leaderboard_page(
        &pool,
        &tomato_scope,
        &privacy_scope,
        TomatoStatField::TomatoesLanded,
        10,
        0,
    )
    .await
    .unwrap();
    assert_eq!(tomato_board.len(), 1);
    assert_eq!(tomato_board[0].user_id, TARGET_C as i64);

    assert_eq!(
        db::tomato::get_public_user_rank(
            &pool,
            &tomato_scope,
            &privacy_scope,
            TARGET_A,
            TomatoStatField::TomatoesLanded,
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        db::tomato::get_public_user_rank(
            &pool,
            &tomato_scope,
            &privacy_scope,
            TARGET_B,
            TomatoStatField::TomatoesLanded,
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        db::tomato::get_public_user_rank(
            &pool,
            &tomato_scope,
            &privacy_scope,
            TARGET_C,
            TomatoStatField::TomatoesLanded,
        )
        .await
        .unwrap(),
        Some((1, 25))
    );
}
