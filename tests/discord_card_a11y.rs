use std::collections::HashMap;

use poise::serenity_prelude::{Color, CreateComponent, UserId};
use serde_json::Value;

use wlm_discord_bot::bot::approval::build_waiting_room_card;
use wlm_discord_bot::bot::approval::census::{build_census_panel_v2, render_member_census_picker};
use wlm_discord_bot::bot::approval::self_roles::build_roles_panel_v2;
use wlm_discord_bot::bot::ask_mod::cards as ask_mod_cards;
use wlm_discord_bot::bot::flag_abuse::{
    build_restriction_imposed_dm_components, build_restriction_restored_dm_components,
};
use wlm_discord_bot::bot::goose::effects::{render_spawn_alert_card, render_status_card};
use wlm_discord_bot::bot::moderation::ModLogCard;
use wlm_discord_bot::bot::qa::cards as qa_cards;
use wlm_discord_bot::bot::sam::{render_sam_digest_card, score_color, score_status_badge};
use wlm_discord_bot::bot::suggestions::cards as suggestion_cards;
use wlm_discord_bot::bot::ui::{
    SemanticTone, has_leading_status_glyph, is_status_glyph_char, prefix_semantic_glyph,
    revoked_access_card, semantic_card,
};
use wlm_discord_bot::bot::welcome_wagon::checkins::build_checkin_dm_card;
use wlm_discord_bot::bot::welcome_wagon::{
    build_batch_graduation_celebration_v2, build_graduation_celebration_v2,
};
use wlm_discord_bot::db::flag_abuse::FlagRestrictionRow;
use wlm_discord_bot::db::goose::{GooseRampageRow, GooseSpawnSource};
use wlm_discord_bot::db::onboarding::census::CensusSettingsRow;
use wlm_discord_bot::db::qa::{QaAnswerRow, QaQuestionRow};
use wlm_discord_bot::db::sam::SamChannelReport;
use wlm_discord_bot::db::suggestions::SuggestionRow;

/// Extract the first visible text block from a serialized Components V2 Container.
fn extract_first_container_text(components: &[CreateComponent<'_>]) -> (u32, String) {
    let json = serde_json::to_value(components).expect("V2 components should serialize");
    let arr = json.as_array().expect("top-level components array");
    let container = arr
        .iter()
        .find(|c| c["type"] == 17)
        .expect("expected a Components V2 Container (type 17)");
    let accent = container["accent_color"]
        .as_u64()
        .expect("expected accent_color on Container") as u32;
    let children = container["components"]
        .as_array()
        .expect("container components array");

    for child in children {
        match child["type"].as_u64() {
            Some(10) => {
                if let Some(content) = child["content"].as_str() {
                    return (accent, content.to_string());
                }
            }
            Some(9) => {
                if let Some(sec_children) = child["components"].as_array() {
                    for sc in sec_children {
                        if sc["type"] == 10
                            && let Some(content) = sc["content"].as_str()
                        {
                            return (accent, content.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    panic!("Container had no opening TextDisplay or Section text: {container}");
}

/// Assert that a semantic V2 Discord card has the expected accent color, begins with an
/// unmistakable non-color glyph, and includes plain-text words so state is never conveyed by
/// color alone (WCAG 1.4.1).
fn assert_accessible_card(
    label: &str,
    components: &[CreateComponent<'_>],
    expected_accent: Color,
    expected_substrings: &[&str],
) {
    let (accent, opening_text) = extract_first_container_text(components);
    assert_eq!(
        accent, expected_accent.0,
        "[{label}] unexpected container accent color"
    );
    assert!(
        has_leading_status_glyph(&opening_text),
        "[{label}] opening card text must begin with a non-color status glyph, got: {opening_text:?}"
    );
    assert!(
        opening_text.chars().any(|c| c.is_ascii_alphabetic()),
        "[{label}] opening card text must include plain-text heading/status words, got: {opening_text:?}"
    );
    for needle in expected_substrings {
        assert!(
            opening_text.contains(needle),
            "[{label}] expected opening text to contain {needle:?}, got: {opening_text:?}"
        );
    }
}

fn sample_question(status: &str) -> QaQuestionRow {
    QaQuestionRow {
        id: 42,
        guild_id: 1001,
        category_id: 1,
        category_name: "General".into(),
        author_id: 2002,
        show_author_name: false,
        title: "How do I update my pronouns?".into(),
        body: "Looking for the slash command to set my pronouns.".into(),
        status: status.into(),
        vote_score: 3,
        answer_count: 1,
        view_count: 12,
        accepted_answer_id: None,
        escalation_level: 0,
        moderated_by: None,
        moderated_at: None,
        moderation_reason: None,
        closed_at: None,
        closed_by: None,
        close_reason: None,
        internal_close_note: None,
        mod_alert_channel_id: None,
        mod_alert_message_id: None,
        forum_channel_id: None,
        forum_thread_id: None,
        forum_starter_message_id: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn sample_answer(status: &str, is_accepted: bool) -> QaAnswerRow {
    QaAnswerRow {
        id: 77,
        question_id: 42,
        guild_id: 1001,
        author_id: 3003,
        show_author_name: true,
        body: "Run /pronouns anywhere in the server.".into(),
        status: status.into(),
        is_accepted,
        vote_score: 5,
        moderated_by: None,
        moderated_at: None,
        moderation_reason: None,
        mod_alert_channel_id: None,
        mod_alert_message_id: None,
        source: "discord".into(),
        forum_message_id: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn sample_suggestion(status: &str) -> SuggestionRow {
    SuggestionRow {
        id: 19,
        guild_id: 1001,
        author_id: 2002,
        show_author_name: false,
        category: "community".into(),
        title: "Host weekly study hall threads".into(),
        body: "A quiet body-doubling thread on Wednesdays would help folks focus.".into(),
        status: status.into(),
        upvotes: 8,
        downvotes: 1,
        vote_score: 7,
        staff_response: None,
        internal_note: None,
        moderated_by: None,
        moderated_at: None,
        status_updated_by: None,
        status_updated_at: None,
        board_channel_id: None,
        board_message_id: None,
        board_thread_id: None,
        mod_alert_channel_id: None,
        mod_alert_message_id: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn sample_sam_report(channel_id: i64, health_score: i64) -> SamChannelReport {
    SamChannelReport {
        channel_id,
        guild_id: 1001,
        channel_name: format!("ch-{channel_id}"),
        category_name: "Community".into(),
        has_topic: health_score >= 80,
        has_pinned_messages: true,
        naming_convention_ok: true,
        permissions_ok: true,
        last_message_at: Some("2026-01-01T00:00:00Z".into()),
        message_count_14d: if health_score >= 80 { 42 } else { 3 },
        is_underutilized: health_score < 50,
        health_score,
        updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn semantic_card_and_revoked_access_helpers_include_non_color_glyphs() {
    for (tone, expected_glyph) in [
        (SemanticTone::Danger, "❌"),
        (SemanticTone::Warning, "⚠️"),
        (SemanticTone::Success, "✅"),
        (SemanticTone::Info, "ℹ️"),
        (SemanticTone::Neutral, "ℹ️"),
    ] {
        let card = semantic_card(tone, "State Heading", "Clear explanation of the state.");
        assert_accessible_card(
            tone.label(),
            &card,
            tone.accent_color(),
            &[expected_glyph, "State Heading"],
        );
    }

    // Never double-prefix titles that already carry a glyph.
    let pre = prefix_semantic_glyph(Color::RED, "🚨 Urgent Escalation");
    assert_eq!(pre, "🚨 Urgent Escalation");

    let revoked = revoked_access_card("Your moderator permissions changed.");
    assert_accessible_card(
        "revoked_access_card",
        &revoked,
        Color::DARK_GREY,
        &["🔒", "moderator permissions"],
    );
}

#[test]
fn mod_log_card_always_includes_non_color_state_glyph() {
    let cases = [
        (
            "explicit danger glyph",
            "🚨 Raid Mode Activated",
            Color::DARK_RED,
            "🚨",
        ),
        (
            "auto danger glyph fallback",
            "Action Blocked",
            Color::RED,
            "❌",
        ),
        (
            "auto warning glyph fallback",
            "Permissions Changed",
            Color::ORANGE,
            "⚠️",
        ),
        (
            "auto success glyph fallback",
            "Member Approved",
            Color::DARK_GREEN,
            "✅",
        ),
        (
            "auto info glyph fallback",
            "Settings Updated",
            Color::BLURPLE,
            "ℹ️",
        ),
    ];

    for (label, title, color, glyph) in cases {
        let comps = ModLogCard::new(title, color)
            .field("Actor", "<@123>")
            .into_components();
        assert_accessible_card(label, &comps, color, &[glyph, title]);
    }
}

#[test]
fn ask_mod_cards_include_non_color_state_glyphs_across_tones() {
    assert_accessible_card(
        "ask_mod danger info card",
        &ask_mod_cards::build_info_card(
            Color::RED,
            "Admin Permission Required",
            "Only server admins can post this panel.",
        ),
        Color::RED,
        &["❌", "Admin Permission Required"],
    );
    assert_accessible_card(
        "ask_mod warning info card",
        &ask_mod_cards::build_info_card(
            Color::GOLD,
            "Can't Open Thread Right Now",
            "Please try again shortly.",
        ),
        Color::GOLD,
        &["⚠️", "Can't Open Thread Right Now"],
    );
    assert_accessible_card(
        "ask_mod success info card",
        &ask_mod_cards::build_info_card(Color::DARK_GREEN, "Claim Updated", "You claimed #1."),
        Color::DARK_GREEN,
        &["✅", "Claim Updated"],
    );
    assert_accessible_card(
        "ask_mod info card",
        &ask_mod_cards::build_info_card(Color::BLURPLE, "Already Claimed", "Already yours."),
        Color::BLURPLE,
        &["ℹ️", "Already Claimed"],
    );
    assert_accessible_card(
        "ask_mod neutral info card",
        &ask_mod_cards::build_info_card(Color::DARK_GREY, "Cancelled", "Thread remains open."),
        Color::DARK_GREY,
        &["ℹ️", "Cancelled"],
    );
    assert_accessible_card(
        "ask_mod hub panel",
        &ask_mod_cards::build_hub_panel_components(None),
        Color::from_rgb(59, 130, 246),
        &["🛡️", "Ask a Mod"],
    );
    assert_accessible_card(
        "ask_mod close confirm",
        &ask_mod_cards::build_author_close_confirm_card(12, "Question about rules"),
        Color::GOLD,
        &["🔒", "Resolved"],
    );

    for status in ["open", "claimed", "resolved", "closed"] {
        let emoji = ask_mod_cards::status_emoji(status);
        assert!(
            emoji.chars().next().is_some_and(is_status_glyph_char),
            "ask_mod status {status} must map to a non-color glyph, got {emoji:?}"
        );
    }
}

#[test]
fn qa_cards_include_non_color_state_glyphs_for_info_and_moderation_states() {
    assert_accessible_card(
        "qa danger info card",
        &qa_cards::build_info_card(Color::RED, "Rejection Failed", "Could not save."),
        Color::RED,
        &["❌", "Rejection Failed"],
    );
    assert_accessible_card(
        "qa warning info card",
        &qa_cards::build_info_card(Color::GOLD, "Not Yet Available", "Approve first."),
        Color::GOLD,
        &["⚠️", "Not Yet Available"],
    );
    assert_accessible_card(
        "qa neutral info card",
        &qa_cards::build_info_card(Color::DARK_GREY, "Q&A Unavailable", "Paused by staff."),
        Color::DARK_GREY,
        &["ℹ️", "Q&A Unavailable"],
    );
    assert_accessible_card(
        "qa hub panel",
        &qa_cards::build_hub_panel_components(12, 3),
        Color::BLURPLE,
        &["💬", "Community Q&A Hub"],
    );

    let q_pending = sample_question("pending");
    assert_accessible_card(
        "qa submitted card",
        &qa_cards::build_question_submitted_card(&q_pending, &[], false),
        Color::DARK_GREEN,
        &["✅", "Question Submitted"],
    );
    assert_accessible_card(
        "qa pending mod alert",
        &qa_cards::build_mod_alert_question(&q_pending, &[], "Member", false),
        Color::GOLD,
        &["Pending Q&A Question"],
    );

    for (status, expected_color, expected_glyph, expected_word) in [
        ("approved", Color::DARK_GREEN, "✅", "Approved"),
        ("rejected", Color::RED, "❌", "Rejected"),
        ("closed", Color::DARK_GREY, "🔒", "Closed"),
        ("unexpected", Color::GOLD, "⚠️", "Updated"),
    ] {
        let q = sample_question(status);
        assert_accessible_card(
            &format!("qa question resolved ({status})"),
            &qa_cards::build_mod_alert_question_resolved(&q, &[], "Author", "Mod"),
            expected_color,
            &[expected_glyph, expected_word],
        );
    }

    for (status, expected_color, expected_glyph, expected_word) in [
        ("approved", Color::DARK_GREEN, "✅", "Approved"),
        ("rejected", Color::RED, "❌", "Rejected"),
        ("unexpected", Color::GOLD, "⚠️", "Updated"),
    ] {
        let q = sample_question("approved");
        let a = sample_answer(status, false);
        assert_accessible_card(
            &format!("qa answer resolved ({status})"),
            &qa_cards::build_mod_alert_answer_resolved(&q, &a, "Author", "Mod"),
            expected_color,
            &[expected_glyph, expected_word],
        );
    }

    let q_ok = sample_question("approved");
    let a_acc = sample_answer("approved", true);
    let a_std = sample_answer("approved", false);
    assert_accessible_card(
        "qa forum accepted answer",
        &qa_cards::build_forum_answer_card(&q_ok, &a_acc, "Helper"),
        Color::DARK_GREEN,
        &["✅", "Accepted Official Answer"],
    );
    assert_accessible_card(
        "qa forum standard answer",
        &qa_cards::build_forum_answer_card(&q_ok, &a_std, "Helper"),
        Color::BLURPLE,
        &["💡", "Official Answer"],
    );
}

#[test]
fn suggestions_cards_include_non_color_state_glyphs_across_statuses() {
    assert_accessible_card(
        "suggestions danger info card",
        &suggestion_cards::build_info_card(
            Color::RED,
            "Moderator Permission Required",
            "Only moderators can review suggestions.",
        ),
        Color::RED,
        &["❌", "Moderator Permission Required"],
    );
    assert_accessible_card(
        "suggestions warning info card",
        &suggestion_cards::build_info_card(Color::ORANGE, "Suggestion Rejected", "Rejected #19."),
        Color::ORANGE,
        &["⚠️", "Suggestion Rejected"],
    );
    assert_accessible_card(
        "suggestions success info card",
        &suggestion_cards::build_info_card(Color::DARK_GREEN, "Vote Recorded", "Upvoted #19."),
        Color::DARK_GREEN,
        &["✅", "Vote Recorded"],
    );
    assert_accessible_card(
        "suggestions hub panel",
        &suggestion_cards::build_hub_panel_components(4, true, true),
        Color::from_rgb(99, 102, 241),
        &["💡", "Server Suggestion Box"],
    );

    let s_pending = sample_suggestion("pending");
    assert_accessible_card(
        "suggestions pending mod alert",
        &suggestion_cards::build_mod_alert_card(&s_pending, "Author"),
        Color::GOLD,
        &["💡", "Pending Approval"],
    );
    assert_accessible_card(
        "suggestions submitted pending",
        &suggestion_cards::build_submitted_card(&s_pending, None),
        Color::GOLD,
        &["✅", "Submitted for Review"],
    );

    let s_open = sample_suggestion("open");
    assert_accessible_card(
        "suggestions submitted published",
        &suggestion_cards::build_submitted_card(&s_open, None),
        Color::DARK_GREEN,
        &["💡", "Published"],
    );

    for status in [
        "pending",
        "open",
        "under_review",
        "planned",
        "implemented",
        "declined",
        "rejected",
    ] {
        let emoji = suggestion_cards::status_emoji(status);
        assert!(
            emoji.chars().next().is_some_and(is_status_glyph_char),
            "suggestion status {status} must map to a non-color glyph, got {emoji:?}"
        );
        let row = sample_suggestion(status);
        let resolved = suggestion_cards::build_mod_alert_resolved_card(&row, "Author", "Mod", None);
        let expected_color = if status == "rejected" {
            Color::DARK_RED
        } else {
            suggestion_cards::status_color(status)
        };
        assert_accessible_card(
            &format!("suggestion resolved card ({status})"),
            &resolved,
            expected_color,
            &["Suggestion #19"],
        );
    }
}

#[test]
fn flag_abuse_sam_welcome_approval_and_goose_cards_pair_accents_with_glyphs() {
    let restriction = FlagRestrictionRow {
        id: 1,
        guild_id: 1001,
        user_id: 2002,
        source: "manual".into(),
        moderator_id: 3003,
        reason: "Repeated false alarms".into(),
        trigger_summary: None,
        case_id: Some(9),
        expires_at: "2026-01-02T00:00:00Z".into(),
        lifted_at: None,
        lifted_by: None,
        lifted_reason: None,
        restore_notified: false,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    assert_accessible_card(
        "flag restriction imposed DM",
        &build_restriction_imposed_dm_components("WLMN", &restriction),
        Color::RED,
        &["⏸️", "Channel Flag Access Paused"],
    );
    assert_accessible_card(
        "flag restriction restored DM",
        &build_restriction_restored_dm_components("WLMN", false, Some("Cooldown complete")),
        Color::DARK_GREEN,
        &["✅", "Channel Flag Access Restored"],
    );

    // SAM score badges & digest cards convey healthy vs warning/critical without color alone.
    assert_eq!(score_color(92), Color::DARK_GREEN);
    assert!(score_status_badge(92).contains("✅"));
    assert!(score_status_badge(92).contains("Healthy"));
    assert_eq!(score_color(65), Color::GOLD);
    assert!(score_status_badge(65).contains("⚠️"));
    assert!(score_status_badge(65).contains("Needs Attention"));
    assert_eq!(score_color(30), Color::RED);
    assert!(score_status_badge(30).contains("🚨"));
    assert!(score_status_badge(30).contains("Critical"));

    let healthy_reports = vec![sample_sam_report(10, 90), sample_sam_report(11, 85)];
    let (healthy_digest, has_alert_ok) =
        render_sam_digest_card(&healthy_reports, &HashMap::new(), "Weekly");
    assert!(!has_alert_ok);
    assert_accessible_card(
        "sam healthy digest",
        &healthy_digest,
        Color::TEAL,
        &["📊", "✅ All Steady"],
    );

    let alert_reports = vec![sample_sam_report(10, 90), sample_sam_report(12, 35)];
    let (alert_digest, has_alert_warn) =
        render_sam_digest_card(&alert_reports, &HashMap::new(), "Weekly");
    assert!(has_alert_warn);
    assert_accessible_card(
        "sam alert digest",
        &alert_digest,
        Color::ORANGE,
        &["📊", "⚠️ Attention Needed"],
    );

    // Welcome Wagon & Approval cards
    assert_accessible_card(
        "welcome graduation card",
        &build_graduation_celebration_v2(
            UserId::new(2002),
            "Alex",
            "https://example.com/avatar.png".into(),
            None,
        ),
        Color::GOLD,
        &["🎓", "Congrats"],
    );
    assert_accessible_card(
        "welcome batch graduation card",
        &build_batch_graduation_celebration_v2(
            &[(UserId::new(2002), "Alex".into())],
            Some("Welcome!"),
        ),
        Color::GOLD,
        &["🎓", "Graduate"],
    );
    assert_accessible_card(
        "welcome checkin DM",
        &build_checkin_dm_card(1001, "WLMN", 5, 1, "How is your first week going?", None),
        Color::from_rgb(15, 118, 129),
        &["👋", "Check-In #1"],
    );
    assert_accessible_card(
        "waiting room card",
        &[build_waiting_room_card("WLMN", None)],
        Color::from_rgb(88, 101, 242),
        &["👋", "Welcome to WLMN"],
    );
    assert_accessible_card(
        "self roles panel",
        &build_roles_panel_v2(1001, "WLMN", None, None, &[]),
        Color::from_rgb(15, 118, 129),
        &["🏷️", "Pick Your Roles"],
    );
    let census_settings = CensusSettingsRow::default_for(1001);
    assert_accessible_card(
        "census panel",
        &build_census_panel_v2(1001, "WLMN", &census_settings, &[]),
        Color::from_rgb(15, 118, 129),
        &["📋", "Community Onboarding Census"],
    );
    assert_accessible_card(
        "census disabled picker",
        &render_member_census_picker(
            1001,
            "WLMN",
            &census_settings,
            &[],
            &std::collections::HashSet::new(),
            1,
            None,
        ),
        Color::LIGHT_GREY,
        &["📋", "Onboarding Census"],
    );

    // Goose event cards
    let rampage = GooseRampageRow {
        id: 7,
        guild_id: 1001,
        goose_name: "Sir Honks-a-Lot".into(),
        chaos_level: "energized".into(),
        harvester_id: 2002,
        spawn_source: "tomato".into(),
        total_feedings: 4,
        total_actions: 2,
        nemesis_id: None,
        champion_id: None,
        channel_id: Some(5001),
        watch_thread_id: None,
        started_at: "2026-01-01T00:00:00Z".into(),
        expires_at: "2026-01-01T04:00:00Z".into(),
        last_action_at: None,
        next_action_at: "2026-01-01T00:10:00Z".into(),
        ended_at: None,
        end_reason: None,
        end_failure_count: 0,
        gazette_channel_id: None,
        gazette_message_id: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    let spawn_card =
        render_spawn_alert_card(&rampage, GooseSpawnSource::TomatoThrow, 180, 72, false);
    let spawn_json: Value = serde_json::to_value(&spawn_card).expect("serialize goose spawn card");
    assert_eq!(spawn_json[0]["type"], 17);
    let (_, spawn_text) = extract_first_container_text(&spawn_card);
    assert!(has_leading_status_glyph(&spawn_text));
    assert!(spawn_text.contains("Sir Honks-a-Lot"));

    let status_card = render_status_card(&rampage, 120, 72);
    let (_, status_text) = extract_first_container_text(&status_card);
    assert!(has_leading_status_glyph(&status_text));
    assert!(status_text.contains("Active Goose"));
}
