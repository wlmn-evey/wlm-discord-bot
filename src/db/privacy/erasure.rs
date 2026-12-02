use serde::Serialize;
use sqlx::PgPool;

use super::{PrivacyResult, erasure_action_label};

#[derive(Debug, Clone, Serialize)]
pub struct ErasureStepResult {
    pub category: &'static str,
    pub label: &'static str,
    pub action: &'static str,
    pub action_label: &'static str,
    pub row_count: i64,
    pub legal_basis: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErasureSummary {
    pub scope: &'static str,
    pub preview: bool,
    pub total_deleted: i64,
    pub total_anonymized: i64,
    pub total_exempt: i64,
    pub steps: Vec<ErasureStepResult>,
}

fn step(
    category: &'static str,
    label: &'static str,
    action: &'static str,
    row_count: i64,
    legal_basis: &'static str,
) -> ErasureStepResult {
    ErasureStepResult {
        category,
        label,
        action,
        action_label: erasure_action_label(action),
        row_count,
        legal_basis,
    }
}

fn finalize_summary(preview: bool, steps: Vec<ErasureStepResult>) -> ErasureSummary {
    let mut total_deleted = 0;
    let mut total_anonymized = 0;
    let mut total_exempt = 0;
    for s in &steps {
        match s.action {
            "hard_delete" => total_deleted += s.row_count,
            "anonymize" | "sentinel" => total_anonymized += s.row_count,
            "exempt" => total_exempt += s.row_count,
            _ => {}
        }
    }
    ErasureSummary {
        scope: "platform-wide",
        preview,
        total_deleted,
        total_anonymized,
        total_exempt,
        steps,
    }
}

async fn count_rows(pool: &PgPool, sql: &str, uid: i64) -> PrivacyResult<i64> {
    let (n,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(uid)
        .fetch_one(pool)
        .await?;
    Ok(n)
}

/// Preview platform-wide row counts that `execute_member_erasure` will delete, anonymize, or keep.
pub async fn preview_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    let uid = user_id as i64;
    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            count_rows(pool, "SELECT COUNT(*) FROM users WHERE user_id = $1", uid).await?,
            "Right to erasure",
        ),
        step(
            "activity",
            "Message Activity Counts",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM activity WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "graduation_queue",
            "Welcome Wagon Graduation Queue",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM graduation_queue WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "tomato_inventory",
            "Tomato Game Bag Inventory",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "tomato_stats",
            "Tomato Game Stats & Economy",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "goose_arsenal",
            "Goose Chaos Special Ammo Arsenal",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM goose_arsenal WHERE member_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "goose_activity",
            "Goose Chaos Recent Activity Tracker",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM goose_activity WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_votes",
            "Community Q&A Votes",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM qa_votes WHERE voter_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "suggestion_votes",
            "Suggestion Box Votes",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM suggestion_votes WHERE voter_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "processing_restrictions",
            "Privacy Opt-Out Records",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "privacy_consents",
            "Consent Records",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "sessions",
            "Active Web Sessions",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM sessions WHERE user_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "donor_member_links",
            "Givebutter Supporter Donor Links",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "donation_claim_challenges",
            "Donation Claim Verification Challenges",
            "hard_delete",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1",
                uid,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_questions",
            "Community Q&A Questions",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM qa_questions WHERE author_id = $1",
                uid,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "qa_answers",
            "Community Q&A Answers",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM qa_answers WHERE author_id = $1",
                uid,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "suggestions",
            "Suggestion Box Submissions",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM suggestions WHERE author_id = $1",
                uid,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_threads",
            "Ask a Mod Inquiries",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_threads WHERE author_id = $1",
                uid,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_messages",
            "Ask a Mod Messages",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_messages WHERE author_id = $1",
                uid,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "goose_rampages",
            "Goose Rampage Credits (Summoner, Nemesis, Champion)",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM goose_rampages WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1",
                uid,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "goose_actions",
            "Goose Rampage Action Log",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM goose_actions WHERE actor_id = $1 OR target_id = $1",
                uid,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "donation_claim_audit_events",
            "Donation Claim Audit Trail",
            "anonymize",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1",
                uid,
            )
            .await?,
            "Member ID removed while retaining hash-only compliance telemetry",
        ),
        step(
            "warnings",
            "Safety Flags & Warnings",
            "exempt",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM warnings WHERE user_id = $1",
                uid,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
        step(
            "moderation_logs",
            "Moderation Audit Trail",
            "exempt",
            count_rows(
                pool,
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1",
                uid,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
    ];

    Ok(finalize_summary(true, steps))
}

/// Atomically execute platform-wide right-to-erasure in a single PostgreSQL transaction:
/// hard-deletes personal tables, redacts + anonymizes community submissions, revokes all sessions,
/// and leaves safety/legal-exempt moderation audit records intact.
pub async fn execute_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    let uid = user_id as i64;
    let mut tx = pool.begin().await?;

    let del_users = sqlx::query("DELETE FROM users WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_activity = sqlx::query("DELETE FROM activity WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_grad = sqlx::query("DELETE FROM graduation_queue WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_tomato_inv = sqlx::query("DELETE FROM tomato_inventory WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_tomato_stats = sqlx::query("DELETE FROM tomato_stats WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_goose_arsenal = sqlx::query("DELETE FROM goose_arsenal WHERE member_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_goose_activity = sqlx::query("DELETE FROM goose_activity WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_qa_votes = sqlx::query("DELETE FROM qa_votes WHERE voter_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_sug_votes = sqlx::query("DELETE FROM suggestion_votes WHERE voter_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    // Anonymize lifted_by references where this user acted as the lifter before deleting their own rows
    sqlx::query("UPDATE processing_restrictions SET lifted_by = NULL WHERE lifted_by = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?;

    let del_restrictions = sqlx::query("DELETE FROM processing_restrictions WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_consents = sqlx::query("DELETE FROM privacy_consents WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_sessions = sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_donor_links = sqlx::query("DELETE FROM donor_member_links WHERE member_id = $1")
        .bind(uid)
        .execute(&mut *tx)
        .await?
        .rows_affected() as i64;

    let del_donation_challenges =
        sqlx::query("DELETE FROM donation_claim_challenges WHERE member_id = $1")
            .bind(uid)
            .execute(&mut *tx)
            .await?
            .rows_affected() as i64;

    // Redact & anonymize community submissions so thread structure / foreign keys remain intact
    let anon_qa_q = sqlx::query(
        r#"
        UPDATE qa_questions
        SET title = '[redacted]',
            body = '[redacted]',
            author_id = 0,
            show_author_name = FALSE,
            updated_at = utc_now_iso()
        WHERE author_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_qa_a = sqlx::query(
        r#"
        UPDATE qa_answers
        SET body = '[redacted]',
            author_id = 0,
            show_author_name = FALSE,
            updated_at = utc_now_iso()
        WHERE author_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_sug = sqlx::query(
        r#"
        UPDATE suggestions
        SET title = '[redacted]',
            body = '[redacted]',
            author_id = 0,
            show_author_name = FALSE,
            updated_at = utc_now_iso()
        WHERE author_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_ask_threads = sqlx::query(
        r#"
        UPDATE ask_mod_threads
        SET subject = '[redacted]',
            initial_message = '[redacted]',
            author_id = 0,
            updated_at = utc_now_iso()
        WHERE author_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_ask_msgs = sqlx::query(
        r#"
        UPDATE ask_mod_messages
        SET content = '[redacted]',
            attachments_json = '[]',
            author_id = 0,
            author_name = '[deleted]'
        WHERE author_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_goose_rampages = sqlx::query(
        r#"
        UPDATE goose_rampages
        SET harvester_id = CASE WHEN harvester_id = $1 THEN 0 ELSE harvester_id END,
            nemesis_id = CASE WHEN nemesis_id = $1 THEN NULL ELSE nemesis_id END,
            champion_id = CASE WHEN champion_id = $1 THEN NULL ELSE champion_id END,
            updated_at = utc_now_iso()
        WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_goose_actions = sqlx::query(
        r#"
        UPDATE goose_actions
        SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END,
            target_id = CASE WHEN target_id = $1 THEN NULL ELSE target_id END
        WHERE actor_id = $1 OR target_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    let anon_donation_audit = sqlx::query(
        r#"
        UPDATE donation_claim_audit_events
        SET member_id = NULL
        WHERE member_id = $1
        "#,
    )
    .bind(uid)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;

    // Count legal-exempt moderation records (retained per GDPR Art. 17(3)(e))
    let (exempt_warnings,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM warnings WHERE user_id = $1")
            .bind(uid)
            .fetch_one(&mut *tx)
            .await?;
    let (exempt_mod_logs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1")
            .bind(uid)
            .fetch_one(&mut *tx)
            .await?;

    tx.commit().await?;

    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            del_users,
            "Right to erasure",
        ),
        step(
            "activity",
            "Message Activity Counts",
            "hard_delete",
            del_activity,
            "Right to erasure",
        ),
        step(
            "graduation_queue",
            "Welcome Wagon Graduation Queue",
            "hard_delete",
            del_grad,
            "Right to erasure",
        ),
        step(
            "tomato_inventory",
            "Tomato Game Bag Inventory",
            "hard_delete",
            del_tomato_inv,
            "Right to erasure",
        ),
        step(
            "tomato_stats",
            "Tomato Game Stats & Economy",
            "hard_delete",
            del_tomato_stats,
            "Right to erasure",
        ),
        step(
            "goose_arsenal",
            "Goose Chaos Special Ammo Arsenal",
            "hard_delete",
            del_goose_arsenal,
            "Right to erasure",
        ),
        step(
            "goose_activity",
            "Goose Chaos Recent Activity Tracker",
            "hard_delete",
            del_goose_activity,
            "Right to erasure",
        ),
        step(
            "qa_votes",
            "Community Q&A Votes",
            "hard_delete",
            del_qa_votes,
            "Right to erasure",
        ),
        step(
            "suggestion_votes",
            "Suggestion Box Votes",
            "hard_delete",
            del_sug_votes,
            "Right to erasure",
        ),
        step(
            "processing_restrictions",
            "Privacy Opt-Out Records",
            "hard_delete",
            del_restrictions,
            "Right to erasure",
        ),
        step(
            "privacy_consents",
            "Consent Records",
            "hard_delete",
            del_consents,
            "Right to erasure",
        ),
        step(
            "sessions",
            "Active Web Sessions",
            "hard_delete",
            del_sessions,
            "Right to erasure",
        ),
        step(
            "donor_member_links",
            "Givebutter Supporter Donor Links",
            "hard_delete",
            del_donor_links,
            "Right to erasure",
        ),
        step(
            "donation_claim_challenges",
            "Donation Claim Verification Challenges",
            "hard_delete",
            del_donation_challenges,
            "Right to erasure",
        ),
        step(
            "qa_questions",
            "Community Q&A Questions",
            "anonymize",
            anon_qa_q,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "qa_answers",
            "Community Q&A Answers",
            "anonymize",
            anon_qa_a,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "suggestions",
            "Suggestion Box Submissions",
            "anonymize",
            anon_sug,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_threads",
            "Ask a Mod Inquiries",
            "anonymize",
            anon_ask_threads,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_messages",
            "Ask a Mod Messages",
            "anonymize",
            anon_ask_msgs,
            "Text redacted and author removed",
        ),
        step(
            "goose_rampages",
            "Goose Rampage Credits (Summoner, Nemesis, Champion)",
            "anonymize",
            anon_goose_rampages,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "goose_actions",
            "Goose Rampage Action Log",
            "anonymize",
            anon_goose_actions,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "donation_claim_audit_events",
            "Donation Claim Audit Trail",
            "anonymize",
            anon_donation_audit,
            "Member ID removed while retaining hash-only compliance telemetry",
        ),
        step(
            "warnings",
            "Safety Flags & Warnings",
            "exempt",
            exempt_warnings,
            "Retained for community safety and legal accountability",
        ),
        step(
            "moderation_logs",
            "Moderation Audit Trail",
            "exempt",
            exempt_mod_logs,
            "Retained for community safety and legal accountability",
        ),
    ];

    Ok(finalize_summary(false, steps))
}
