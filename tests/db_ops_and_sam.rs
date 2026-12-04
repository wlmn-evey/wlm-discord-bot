mod common;

use chrono::{Duration, Utc};

use wlm_discord_bot::db;
use wlm_discord_bot::db::sam::{DEFAULT_HISTORY_RETENTION_DAYS, UpsertSamReport};
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::tomato::{LootboxPurchaseResult, TomatoStatField};
use wlm_discord_bot::db::warnings::FlagType;

use common::test_pool;

fn sample_sam_report(guild_id: u64, channel_id: u64, name: &str, score: i64) -> UpsertSamReport {
    UpsertSamReport {
        channel_id,
        guild_id,
        channel_name: name.into(),
        category_name: "Community".into(),
        has_topic: true,
        has_pinned_messages: true,
        naming_convention_ok: true,
        permissions_ok: true,
        last_message_at: Some(Utc::now().to_rfc3339()),
        message_count_14d: if score >= 80 { 85 } else { 5 },
        is_underutilized: score < 80,
        health_score: score,
        updated_at: Utc::now().to_rfc3339(),
    }
}

#[tokio::test]
async fn warnings_sam_reports_and_guild_settings_persist() {
    let pool = test_pool().await;
    let guild_id = 100;
    let channel_id = 200;

    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "heated debate",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "tos violation",
        FlagType::Red,
    )
    .await
    .unwrap();

    let count = db::warnings::count_channel_warnings_since(
        &pool,
        guild_id,
        channel_id,
        Utc::now() - Duration::days(14),
    )
    .await
    .unwrap();
    assert_eq!(count, 2);

    db::sam::upsert_report(
        &pool,
        &sample_sam_report(guild_id, channel_id, "general-chat", 80),
    )
    .await
    .unwrap();

    let reports = db::sam::list_reports(&pool, guild_id).await.unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].health_score, 80);

    let updated = db::settings::upsert_guild_settings(
        &pool,
        guild_id,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(75),
            welcome_wagon_report_channel_id: Some(999),
            pronoun_regex: Some(r"\(.+/.+\)".into()),
            mod_log_channel_id: Some(888),
            level_up_channel_id: Some(777),
            level_up_announcements: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.welcome_graduation_threshold, Some(75));
    assert_eq!(updated.mod_log_channel_id, Some(888));
    assert!(!updated.level_up_announcements);

    // update_sam_digest_settings maintains "sam_report_channel_id" in cleared_fields atomically.
    let sam_set = db::settings::update_sam_digest_settings(&pool, guild_id, Some(444), "daily")
        .await
        .unwrap();
    assert_eq!(sam_set.sam_report_channel_id, Some(444));
    assert!(!sam_set.is_field_cleared("sam_report_channel_id"));

    let sam_cleared = db::settings::update_sam_digest_settings(&pool, guild_id, None, "off")
        .await
        .unwrap();
    assert!(sam_cleared.sam_report_channel_id.is_none());
    assert!(sam_cleared.is_field_cleared("sam_report_channel_id"));
}

#[tokio::test]
async fn migration_0004_notes_jobs_bulk_lootbox_and_online_backup() {
    let pool = test_pool().await;
    let guild_id = 555_000_111_222u64;
    let user_id = 777_000_111_222u64;

    // 1. Member notes CRUD
    let n1 = db::notes::add_note(&pool, guild_id, user_id, 9001, "ModA", "Friendly newcomer")
        .await
        .unwrap();
    let n2 = db::notes::add_note(&pool, guild_id, user_id, 9002, "ModB", "Helped in #support")
        .await
        .unwrap();
    assert_eq!(
        db::notes::count_notes(&pool, guild_id, user_id)
            .await
            .unwrap(),
        2
    );
    let listed = db::notes::list_notes(&pool, guild_id, user_id, 10, 0)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, n2.id);
    assert_eq!(
        db::notes::get_note_by_id(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .unwrap()
            .content,
        "Friendly newcomer"
    );
    assert!(
        db::notes::delete_note(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::notes::delete_note(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db::notes::count_notes(&pool, guild_id, user_id)
            .await
            .unwrap(),
        1
    );

    // 2. Persistent scheduled job runs (including onboarding_reconcile downtime watermark)
    assert!(
        db::jobs::is_due(&pool, guild_id, "daily_sam", Duration::hours(24))
            .await
            .unwrap()
    );
    db::jobs::record_run(&pool, guild_id, "daily_sam")
        .await
        .unwrap();
    assert!(
        db::jobs::get_last_run(&pool, guild_id, "daily_sam")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !db::jobs::is_due(&pool, guild_id, "daily_sam", Duration::hours(24))
            .await
            .unwrap()
    );
    assert!(
        db::jobs::get_last_run(
            &pool,
            guild_id,
            wlm_discord_bot::bot::approval::JOB_ONBOARDING_RECONCILE
        )
        .await
        .unwrap()
        .is_none()
    );
    db::jobs::record_run(
        &pool,
        guild_id,
        wlm_discord_bot::bot::approval::JOB_ONBOARDING_RECONCILE,
    )
    .await
    .unwrap();
    assert!(
        db::jobs::get_last_run(
            &pool,
            guild_id,
            wlm_discord_bot::bot::approval::JOB_ONBOARDING_RECONCILE
        )
        .await
        .unwrap()
        .is_some()
    );

    // 3. Prior onboarding history check
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, user_id)
            .await
            .unwrap(),
        None
    );
    db::moderation::record_action(
        &pool,
        guild_id,
        "approve",
        Some(user_id),
        None,
        9001,
        "Approved via waiting room",
    )
    .await
    .unwrap();
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, user_id)
            .await
            .unwrap(),
        Some(true)
    );

    // 4. Bulk lootbox purchase atomicity + pagination
    let scope = format!("guild:{guild_id}");
    db::tomato::increment_stat(&pool, &scope, user_id, TomatoStatField::Coins, 250)
        .await
        .unwrap();
    let failed_bulk = db::tomato::purchase_lootboxes_bulk(
        &pool,
        &scope,
        user_id,
        300,
        &[("Regular Tomato", 2), ("Golden Tomato", 1)],
    )
    .await
    .unwrap();
    assert_eq!(
        failed_bulk,
        LootboxPurchaseResult::InsufficientFunds {
            current_balance: 250
        }
    );
    assert!(
        db::tomato::get_inventory(&pool, &scope, user_id)
            .await
            .unwrap()
            .is_empty()
    );

    let ok_bulk = db::tomato::purchase_lootboxes_bulk(
        &pool,
        &scope,
        user_id,
        200,
        &[("Regular Tomato", 1), ("Golden Tomato", 1)],
    )
    .await
    .unwrap();
    assert_eq!(
        ok_bulk,
        LootboxPurchaseResult::Purchased { new_balance: 50 }
    );
    assert_eq!(
        db::tomato::count_leaderboard_players(&pool, &scope, TomatoStatField::Coins)
            .await
            .unwrap(),
        1
    );

    // 5. Consistent read-only logical PostgreSQL JSON backup (sessions scrubbed).
    db::notes::add_note(&pool, guild_id, user_id, 9001, "ModA", "Persisted note")
        .await
        .unwrap();
    let backup_path = std::env::temp_dir().join(format!(
        "wlm-test-backup-{}-{:x}.json",
        std::process::id(),
        rand::random::<u32>()
    ));
    db::create_online_backup(&pool, &backup_path).await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&backup_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "online backup file must be created with 0o600 permissions"
        );
    }
    let raw = std::fs::read_to_string(&backup_path).unwrap();
    let _ = std::fs::remove_file(&backup_path);
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("backup should be JSON");
    assert_eq!(parsed["format"], "wlm-discord-bot-postgres-backup-v1");
    assert_eq!(parsed["sessions_excluded"], true);
    assert!(
        parsed["tables"]["member_notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["content"] == "Persisted note")
    );
    assert!(parsed["tables"].get("sessions").is_none());
}

#[tokio::test]
async fn migration_0005_sam_appraisal_history_deltas_and_pruning() {
    let pool = test_pool().await;
    let guild_id = 777_888_999u64;
    let ch_a = 100_000_001u64;
    let ch_b = 100_000_002u64;

    // Seed an expired run (>180 days old) + child history row to confirm cascade pruning.
    let stale_ts = (Utc::now() - Duration::days(200))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (stale_run_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO sam_appraisal_runs (guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at)
        VALUES ($1, 1, 50.0, 1, 'scheduled', $2)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&stale_ts)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO sam_report_history (
            run_id, guild_id, channel_id, channel_name, category_name,
            health_score, message_count_14d, moderation_actions_14d, is_underutilized, recorded_at
        )
        VALUES ($1, $2, $3, 'old-ch', 'Archive', 50, 1, 0, TRUE, $4)
        "#,
    )
    .bind(stale_run_id)
    .bind(guild_id as i64)
    .bind(ch_a as i64)
    .bind(&stale_ts)
    .execute(&pool)
    .await
    .unwrap();

    // Run 1: records snapshot AND prunes the 200-day-old run + cascaded history rows.
    let run1_rows = vec![
        sample_sam_report(guild_id, ch_a, "general", 70),
        sample_sam_report(guild_id, ch_b, "events", 90),
    ];
    let run1 = db::sam::record_appraisal_run(
        &pool,
        guild_id,
        "scheduled",
        &run1_rows,
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();
    assert_eq!(run1.channel_count, 2);
    assert_eq!(run1.avg_score, 80.0);
    assert_eq!(run1.underutilized_count, 1);

    // With only 1 retained run, previous_channel_scores is empty and stale run was pruned.
    assert_eq!(
        db::sam::count_appraisal_runs(&pool, guild_id)
            .await
            .unwrap(),
        1
    );
    assert!(
        db::sam::previous_channel_scores(&pool, guild_id)
            .await
            .unwrap()
            .is_empty()
    );
    let ch_a_after_run1 = db::sam::list_channel_history(&pool, guild_id, ch_a, 10)
        .await
        .unwrap();
    assert_eq!(ch_a_after_run1.len(), 1);
    assert_eq!(ch_a_after_run1[0].run_id, run1.id);

    // Run 2: scores shift (+15 on ch_a, -10 on ch_b).
    let run2_rows = vec![
        sample_sam_report(guild_id, ch_a, "general", 85),
        sample_sam_report(guild_id, ch_b, "events", 80),
    ];
    let run2 = db::sam::record_appraisal_run(
        &pool,
        guild_id,
        "dashboard:evey",
        &run2_rows,
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();
    assert!(run2.id > run1.id);
    assert_eq!(run2.triggered_by, "dashboard:evey");

    assert_eq!(
        db::sam::count_appraisal_runs(&pool, guild_id)
            .await
            .unwrap(),
        2
    );
    let runs = db::sam::list_appraisal_runs(&pool, guild_id, 10)
        .await
        .unwrap();
    assert_eq!(runs[0].id, run2.id);
    assert_eq!(runs[1].id, run1.id);

    let prev = db::sam::previous_channel_scores(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(prev.get(&ch_a), Some(&70));
    assert_eq!(prev.get(&ch_b), Some(&90));

    let ch_a_history = db::sam::list_channel_history(&pool, guild_id, ch_a, 10)
        .await
        .unwrap();
    assert_eq!(ch_a_history.len(), 2);
    assert_eq!(ch_a_history[0].health_score, 85);
    assert_eq!(ch_a_history[1].health_score, 70);

    // Atomic commit_appraisal_run: upserts, removes stale channels, sanitizes trigger, clamps retention
    let long_trigger = format!("  {}  ", "x".repeat(150));
    let (committed_reports, run3) = db::sam::commit_appraisal_run(
        &pool,
        guild_id,
        &long_trigger,
        &[sample_sam_report(guild_id, ch_a, "general", 95)],
        &[ch_a],
        i64::MAX,
    )
    .await
    .unwrap();
    assert_eq!(committed_reports.len(), 1);
    assert_eq!(committed_reports[0].channel_id as u64, ch_a);
    assert_eq!(run3.channel_count, 1);
    assert_eq!(run3.triggered_by.chars().count(), 100);

    // Excluding all channels (empty active_channel_ids) clears stale sam_reports and records 0-channel run
    let (empty_reports, run4) =
        db::sam::commit_appraisal_run(&pool, guild_id, "   ", &[], &[], 180)
            .await
            .unwrap();
    assert!(empty_reports.is_empty());
    assert!(
        db::sam::list_reports(&pool, guild_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(run4.channel_count, 0);
    assert_eq!(run4.triggered_by, "unknown");
}

#[tokio::test]
async fn member_channel_flag_daily_cap_and_yellow_dual_message_tracking() {
    let pool = test_pool().await;
    let guild_a = 910_000_000_001u64;
    let guild_b = 910_000_000_002u64;
    let member_id = 420_000_000_001u64;
    let other_user = 420_000_000_002u64;
    let ch_id = 520_000_000_001u64;

    // 1. Yellow channel flag supports BOTH #flag-alerts and #mod-log message tracking.
    let yellow_id = db::warnings::add_channel_warning(
        &pool,
        guild_a,
        ch_id,
        member_id,
        "Feeling uncomfortable with tone in chat",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::set_warning_alert_message(&pool, guild_a, yellow_id, 600_001, 700_001)
        .await
        .unwrap();
    db::warnings::set_warning_log_message(&pool, guild_a, yellow_id, 600_002, 700_002)
        .await
        .unwrap();

    let fetched = db::warnings::get_warning_by_id(&pool, guild_a, yellow_id)
        .await
        .unwrap()
        .expect("yellow flag row exists");
    assert!(fetched.user_id.is_none());
    assert_eq!(fetched.moderator_id as u64, member_id);
    assert_eq!(fetched.alert_channel_id, Some(600_001));
    assert_eq!(fetched.alert_message_id, Some(700_001));
    assert_eq!(fetched.log_channel_id, Some(600_002));
    assert_eq!(fetched.log_message_id, Some(700_002));

    // 2. Red channel flag by same member increments rolling 24h count.
    let red_id = db::warnings::add_channel_warning(
        &pool,
        guild_a,
        ch_id,
        member_id,
        "Escalated to urgent",
        FlagType::Red,
    )
    .await
    .unwrap();

    // 3. Soft-deleted channel flag MUST NOT count toward the daily cap.
    let deleted_id = db::warnings::add_channel_warning(
        &pool,
        guild_a,
        ch_id,
        member_id,
        "Accidental duplicate",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::soft_delete_warning(&pool, guild_a, deleted_id)
        .await
        .unwrap();

    // 4. Personal user warnings (user_id IS NOT NULL) and other guilds / users MUST NOT count.
    db::warnings::add_user_warning(
        &pool,
        guild_a,
        other_user,
        Some(ch_id),
        member_id,
        "Personal warning",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::add_channel_warning(
        &pool,
        guild_b,
        ch_id,
        member_id,
        "Flag in another server",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::add_channel_warning(
        &pool,
        guild_a,
        ch_id,
        other_user,
        "Flag by another member",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    let since_24h = Utc::now() - Duration::hours(24);
    assert_eq!(
        db::warnings::count_user_channel_flags_since(&pool, guild_a, member_id, since_24h)
            .await
            .unwrap(),
        2,
        "only non-deleted channel flags raised by member_id in guild_a within 24h count"
    );

    // 5. Backdating red_id beyond 24h removes it from the rolling 24h cap window.
    let old_ts = (Utc::now() - Duration::hours(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE warnings SET created_at = $1 WHERE id = $2")
        .bind(&old_ts)
        .bind(red_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        db::warnings::count_user_channel_flags_since(&pool, guild_a, member_id, since_24h)
            .await
            .unwrap(),
        1
    );
}
