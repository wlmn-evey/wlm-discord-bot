use std::collections::BTreeSet;

use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};

use crate::db::networks;
use crate::serde_snowflake::from_db_id;

use super::{PrivacyResult, erasure_action_label};

/// Controls whether a GDPR export or erasure operates platform-wide (all guilds & scopes)
/// or is strictly bounded to a single Discord guild (preventing cross-tenant data deletion).
#[derive(Debug, Clone)]
pub enum PrivacyScope {
    PlatformAll,
    Guild {
        guild_id: u64,
        tomato_scope_key: String,
        privacy_scope_key: String,
        /// True when `tomato_scope_key` belongs exclusively to this guild (not shared with another active guild).
        erase_tomato_scope: bool,
        /// True when `privacy_scope_key` belongs exclusively to this guild (not shared with another active guild).
        erase_privacy_scope: bool,
    },
}

impl PrivacyScope {
    /// Build a guild-bounded `PrivacyScope`, inspecting whether the guild shares Tomato or
    /// privacy tables with any other active server in its Community Network.
    pub async fn for_guild(pool: &PgPool, guild_id: u64) -> PrivacyResult<Self> {
        let row: Option<(Option<i64>, Option<bool>, Option<bool>)> = sqlx::query_as(
            r#"
            SELECT g.network_id, n.share_tomato_economy, n.share_privacy_preferences
            FROM guilds g
            LEFT JOIN community_networks n ON n.id = g.network_id
            WHERE g.guild_id = $1
            "#,
        )
        .bind(guild_id as i64)
        .fetch_optional(pool)
        .await?;

        let (network_id, share_tomato, share_privacy) = match row {
            Some((Some(nid), st, sp)) => (Some(nid), st.unwrap_or(false), sp.unwrap_or(false)),
            _ => (None, false, false),
        };

        let other_active_peers = if let Some(nid) = network_id {
            let (cnt,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM guilds WHERE network_id = $1 AND is_active = TRUE AND guild_id <> $2",
            )
            .bind(nid)
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;
            cnt > 0
        } else {
            false
        };

        let tomato_scope_key = match (network_id, share_tomato) {
            (Some(nid), true) => networks::network_scope_key(nid),
            _ => networks::guild_scope_key(guild_id),
        };
        let privacy_scope_key = match (network_id, share_privacy) {
            (Some(nid), true) => networks::network_scope_key(nid),
            _ => networks::guild_scope_key(guild_id),
        };

        Ok(Self::Guild {
            guild_id,
            tomato_scope_key,
            privacy_scope_key,
            erase_tomato_scope: !(share_tomato && other_active_peers),
            erase_privacy_scope: !(share_privacy && other_active_peers),
        })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::PlatformAll => "platform-wide",
            Self::Guild { .. } => "guild-scoped",
        }
    }
}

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

fn finalize_summary(
    scope: &'static str,
    preview: bool,
    steps: Vec<ErasureStepResult>,
) -> ErasureSummary {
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
        scope,
        preview,
        total_deleted,
        total_anonymized,
        total_exempt,
        steps,
    }
}

async fn count_guild_rows(
    pool: &PgPool,
    sql_all: &str,
    sql_guild: &str,
    uid: i64,
    guild_filter: Option<i64>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match guild_filter {
        Some(gid) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_guild))
                .bind(uid)
                .bind(gid)
                .fetch_one(pool)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(pool)
                .await?
        }
    };
    Ok(n)
}

async fn count_scope_rows(
    pool: &PgPool,
    sql_all: &str,
    sql_scoped: &str,
    uid: i64,
    scope_filter: Option<&str>,
) -> PrivacyResult<i64> {
    let (n,): (i64,) = match scope_filter {
        Some(sk) => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_scoped))
                .bind(uid)
                .bind(sk)
                .fetch_one(pool)
                .await?
        }
        None => {
            sqlx::query_as(sqlx::AssertSqlSafe(sql_all))
                .bind(uid)
                .fetch_one(pool)
                .await?
        }
    };
    Ok(n)
}

async fn exec_guild(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_guild: &str,
    uid: i64,
    guild_filter: Option<i64>,
) -> PrivacyResult<i64> {
    let affected = match guild_filter {
        Some(gid) => sqlx::query(sqlx::AssertSqlSafe(sql_guild))
            .bind(uid)
            .bind(gid)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
        None => sqlx::query(sqlx::AssertSqlSafe(sql_all))
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    };
    Ok(affected as i64)
}

async fn exec_scope(
    tx: &mut Transaction<'_, Postgres>,
    sql_all: &str,
    sql_scoped: &str,
    uid: i64,
    scope_filter: Option<&str>,
) -> PrivacyResult<i64> {
    let affected = match scope_filter {
        Some(sk) => sqlx::query(sqlx::AssertSqlSafe(sql_scoped))
            .bind(uid)
            .bind(sk)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
        None => sqlx::query(sqlx::AssertSqlSafe(sql_all))
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected(),
    };
    Ok(affected as i64)
}

/// Preview platform-wide row counts that `execute_member_erasure` will delete, anonymize, or keep.
pub async fn preview_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    preview_member_erasure_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Preview row counts for either platform-wide or single-guild right-to-erasure.
pub async fn preview_member_erasure_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<ErasureSummary> {
    let uid = user_id as i64;
    let guild_filter = match scope {
        PrivacyScope::PlatformAll => None,
        PrivacyScope::Guild { guild_id, .. } => Some(*guild_id as i64),
    };

    let (tomato_inv_cnt, tomato_stats_cnt) = match scope {
        PrivacyScope::PlatformAll => (
            count_scope_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
            count_scope_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
        ),
        PrivacyScope::Guild {
            tomato_scope_key,
            erase_tomato_scope: true,
            ..
        } => (
            count_scope_rows(
                pool,
                "",
                "SELECT COUNT(*) FROM tomato_inventory WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(tomato_scope_key.as_str()),
            )
            .await?,
            count_scope_rows(
                pool,
                "",
                "SELECT COUNT(*) FROM tomato_stats WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(tomato_scope_key.as_str()),
            )
            .await?,
        ),
        PrivacyScope::Guild {
            erase_tomato_scope: false,
            ..
        } => (0, 0),
    };

    let (restrictions_cnt, consents_cnt) = match scope {
        PrivacyScope::PlatformAll => (
            count_scope_rows(
                pool,
                "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
            count_scope_rows(
                pool,
                "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
        ),
        PrivacyScope::Guild {
            privacy_scope_key,
            erase_privacy_scope: true,
            ..
        } => (
            count_scope_rows(
                pool,
                "",
                "SELECT COUNT(*) FROM processing_restrictions WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(privacy_scope_key.as_str()),
            )
            .await?,
            count_scope_rows(
                pool,
                "",
                "SELECT COUNT(*) FROM privacy_consents WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(privacy_scope_key.as_str()),
            )
            .await?,
        ),
        PrivacyScope::Guild {
            erase_privacy_scope: false,
            ..
        } => (0, 0),
    };

    let sessions_cnt = match guild_filter {
        Some(gid) => {
            let (n,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*)
                FROM session_guild_access g
                JOIN sessions s ON s.id = g.session_id
                WHERE s.user_id = $1 AND g.guild_id = $2
                "#,
            )
            .bind(uid)
            .bind(gid)
            .fetch_one(pool)
            .await?;
            n
        }
        None => {
            let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions WHERE user_id = $1")
                .bind(uid)
                .fetch_one(pool)
                .await?;
            n
        }
    };

    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM users WHERE user_id = $1",
                "SELECT COUNT(*) FROM users WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "level_coin_rewards_claimed",
            "Level Milestone Bonus Coin Claims",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM level_coin_rewards_claimed WHERE user_id = $1",
                "SELECT COUNT(*) FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "xp_ledger",
            "XP Ledger History",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1",
                "SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "activity",
            "Message Activity Counts",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM activity WHERE user_id = $1",
                "SELECT COUNT(*) FROM activity WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "graduation_queue",
            "Welcome Wagon Graduation Queue",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM graduation_queue WHERE user_id = $1",
                "SELECT COUNT(*) FROM graduation_queue WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "tomato_inventory",
            "Tomato Game Bag Inventory",
            "hard_delete",
            tomato_inv_cnt,
            "Right to erasure",
        ),
        step(
            "tomato_stats",
            "Tomato Game Stats & Economy",
            "hard_delete",
            tomato_stats_cnt,
            "Right to erasure",
        ),
        step(
            "tomato_splatted_states",
            "Active Tomato Splat Status",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM tomato_splatted_states WHERE user_id = $1",
                "SELECT COUNT(*) FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "goose_arsenal",
            "Goose Chaos Special Ammo Arsenal",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM goose_arsenal WHERE member_id = $1",
                "SELECT COUNT(*) FROM goose_arsenal WHERE member_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "goose_activity",
            "Goose Chaos Recent Activity Tracker",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM goose_activity WHERE user_id = $1",
                "SELECT COUNT(*) FROM goose_activity WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_votes",
            "Community Q&A Votes",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM qa_votes WHERE voter_id = $1",
                "SELECT COUNT(*) FROM qa_votes WHERE voter_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_xp_awards",
            "Community Q&A XP Award Records",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM qa_xp_awards WHERE user_id = $1",
                "SELECT COUNT(*) FROM qa_xp_awards WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "member_notes",
            "Staff Member Notes",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM member_notes WHERE user_id = $1",
                "SELECT COUNT(*) FROM member_notes WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "suggestion_votes",
            "Suggestion Box Votes",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM suggestion_votes WHERE voter_id = $1",
                "SELECT COUNT(*) FROM suggestion_votes WHERE voter_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "processing_restrictions",
            "Privacy Opt-Out Records",
            "hard_delete",
            restrictions_cnt,
            "Right to erasure",
        ),
        step(
            "privacy_consents",
            "Consent Records",
            "hard_delete",
            consents_cnt,
            "Right to erasure",
        ),
        step(
            "sessions",
            "Active Web Sessions",
            "hard_delete",
            sessions_cnt,
            "Right to erasure",
        ),
        step(
            "donor_member_links",
            "Givebutter Supporter Donor Links",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1",
                "SELECT COUNT(*) FROM donor_member_links WHERE member_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "donation_claim_challenges",
            "Donation Claim Verification Challenges",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1",
                "SELECT COUNT(*) FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "member_profiles",
            "Member Profile & Birthday",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM member_profiles WHERE user_id = $1",
                "SELECT COUNT(*) FROM member_profiles WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "birthday_announcement_log",
            "Birthday Announcement History",
            "hard_delete",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM birthday_announcement_log WHERE user_id = $1",
                "SELECT COUNT(*) FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Right to erasure",
        ),
        step(
            "qa_questions",
            "Community Q&A Questions",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM qa_questions WHERE author_id = $1",
                "SELECT COUNT(*) FROM qa_questions WHERE author_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "qa_answers",
            "Community Q&A Answers",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM qa_answers WHERE author_id = $1",
                "SELECT COUNT(*) FROM qa_answers WHERE author_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed to preserve thread structure",
        ),
        step(
            "suggestions",
            "Suggestion Box Submissions",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM suggestions WHERE author_id = $1",
                "SELECT COUNT(*) FROM suggestions WHERE author_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_threads",
            "Ask a Mod Inquiries",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_threads WHERE author_id = $1",
                "SELECT COUNT(*) FROM ask_mod_threads WHERE author_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "ask_mod_messages",
            "Ask a Mod Messages",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM ask_mod_messages WHERE author_id = $1",
                "SELECT COUNT(*) FROM ask_mod_messages WHERE author_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Text redacted and author removed",
        ),
        step(
            "goose_rampages",
            "Goose Rampage Credits (Summoner, Nemesis, Champion)",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM goose_rampages WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1",
                "SELECT COUNT(*) FROM goose_rampages WHERE (harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1) AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "goose_actions",
            "Goose Rampage Action Log",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM goose_actions WHERE actor_id = $1 OR target_id = $1",
                "SELECT COUNT(*) FROM goose_actions WHERE (actor_id = $1 OR target_id = $1) AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Member IDs scrubbed while preserving aggregate server event history",
        ),
        step(
            "donation_claim_audit_events",
            "Donation Claim Audit Trail",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1",
                "SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Member ID and email hash scrubbed while retaining non-identifying compliance telemetry",
        ),
        step(
            "moderation_appeals",
            "Moderation Appeal Submissions",
            "anonymize",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM moderation_appeals WHERE appellant_id = $1",
                "SELECT COUNT(*) FROM moderation_appeals WHERE appellant_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Appeal reason redacted and appellant ID removed while preserving case outcome",
        ),
        step(
            "warnings",
            "Safety Flags & Warnings",
            "exempt",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM warnings WHERE user_id = $1",
                "SELECT COUNT(*) FROM warnings WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
        step(
            "moderation_logs",
            "Moderation Audit Trail",
            "exempt",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1",
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and legal accountability",
        ),
        step(
            "temp_bans",
            "Temporary Ban Records",
            "exempt",
            count_guild_rows(
                pool,
                "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1",
                "SELECT COUNT(*) FROM temp_bans WHERE user_id = $1 AND guild_id = $2",
                uid,
                guild_filter,
            )
            .await?,
            "Retained for community safety and active ban enforcement",
        ),
    ];

    Ok(finalize_summary(scope.label(), true, steps))
}

/// Atomically execute right-to-erasure inside an existing PostgreSQL transaction under `scope`.
pub(crate) async fn execute_member_erasure_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    let uid = user_id as i64;
    let guild_filter = match scope {
        PrivacyScope::PlatformAll => None,
        PrivacyScope::Guild { guild_id, .. } => Some(*guild_id as i64),
    };

    let del_users = exec_guild(
        tx,
        "DELETE FROM users WHERE user_id = $1",
        "DELETE FROM users WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_level_coin_claims = exec_guild(
        tx,
        "DELETE FROM level_coin_rewards_claimed WHERE user_id = $1",
        "DELETE FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'on'")
        .execute(&mut **tx)
        .await?;
    let del_xp_ledger = exec_guild(
        tx,
        "DELETE FROM xp_ledger WHERE user_id = $1",
        "DELETE FROM xp_ledger WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;
    sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'off'")
        .execute(&mut **tx)
        .await?;

    let del_activity = exec_guild(
        tx,
        "DELETE FROM activity WHERE user_id = $1",
        "DELETE FROM activity WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let _ = exec_guild(
        tx,
        "UPDATE graduation_queue SET requested_by = NULL WHERE requested_by = $1",
        "UPDATE graduation_queue SET requested_by = NULL WHERE requested_by = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_grad = exec_guild(
        tx,
        "DELETE FROM graduation_queue WHERE user_id = $1",
        "DELETE FROM graduation_queue WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let (del_tomato_inv, del_tomato_stats) = match scope {
        PrivacyScope::PlatformAll => (
            exec_scope(
                tx,
                "DELETE FROM tomato_inventory WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
            exec_scope(
                tx,
                "DELETE FROM tomato_stats WHERE user_id = $1",
                "",
                uid,
                None,
            )
            .await?,
        ),
        PrivacyScope::Guild {
            tomato_scope_key,
            erase_tomato_scope: true,
            ..
        } => (
            exec_scope(
                tx,
                "",
                "DELETE FROM tomato_inventory WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(tomato_scope_key.as_str()),
            )
            .await?,
            exec_scope(
                tx,
                "",
                "DELETE FROM tomato_stats WHERE user_id = $1 AND scope_key = $2",
                uid,
                Some(tomato_scope_key.as_str()),
            )
            .await?,
        ),
        PrivacyScope::Guild {
            erase_tomato_scope: false,
            ..
        } => (0, 0),
    };

    let del_splatted = exec_guild(
        tx,
        "DELETE FROM tomato_splatted_states WHERE user_id = $1",
        "DELETE FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_goose_arsenal = exec_guild(
        tx,
        "DELETE FROM goose_arsenal WHERE member_id = $1",
        "DELETE FROM goose_arsenal WHERE member_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_goose_activity = exec_guild(
        tx,
        "DELETE FROM goose_activity WHERE user_id = $1",
        "DELETE FROM goose_activity WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    // Delete Q&A votes and recompute cached vote_score on every affected question/answer in the same tx.
    let deleted_qa_votes: Vec<(String, i64)> = match guild_filter {
        Some(gid) => sqlx::query_as(
            "DELETE FROM qa_votes WHERE voter_id = $1 AND guild_id = $2 RETURNING target_type, target_id",
        )
        .bind(uid)
        .bind(gid)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM qa_votes WHERE voter_id = $1 RETURNING target_type, target_id",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_qa_votes = deleted_qa_votes.len() as i64;

    let mut affected_qa_questions = BTreeSet::new();
    let mut affected_qa_answers = BTreeSet::new();
    for (target_type, target_id) in deleted_qa_votes {
        match target_type.as_str() {
            "question" => {
                affected_qa_questions.insert(target_id);
            }
            "answer" => {
                affected_qa_answers.insert(target_id);
            }
            _ => {}
        }
    }
    if !affected_qa_questions.is_empty() {
        let q_ids: Vec<i64> = affected_qa_questions.into_iter().collect();
        sqlx::query(
            r#"
            UPDATE qa_questions q
            SET vote_score = COALESCE((
                SELECT SUM(v.value)::bigint
                FROM qa_votes v
                WHERE v.target_type = 'question' AND v.target_id = q.id
            ), 0)
            WHERE q.id = ANY($1)
            "#,
        )
        .bind(&q_ids)
        .execute(&mut **tx)
        .await?;
    }
    if !affected_qa_answers.is_empty() {
        let a_ids: Vec<i64> = affected_qa_answers.into_iter().collect();
        sqlx::query(
            r#"
            UPDATE qa_answers a
            SET vote_score = COALESCE((
                SELECT SUM(v.value)::bigint
                FROM qa_votes v
                WHERE v.target_type = 'answer' AND v.target_id = a.id
            ), 0)
            WHERE a.id = ANY($1)
            "#,
        )
        .bind(&a_ids)
        .execute(&mut **tx)
        .await?;
    }

    let del_qa_xp_awards = exec_guild(
        tx,
        "DELETE FROM qa_xp_awards WHERE user_id = $1",
        "DELETE FROM qa_xp_awards WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_member_notes = exec_guild(
        tx,
        "DELETE FROM member_notes WHERE user_id = $1",
        "DELETE FROM member_notes WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    // Delete Suggestion votes and recompute cached tallies in the same tx.
    let deleted_sug_votes: Vec<(i64,)> = match guild_filter {
        Some(gid) => sqlx::query_as(
            "DELETE FROM suggestion_votes WHERE voter_id = $1 AND guild_id = $2 RETURNING suggestion_id",
        )
        .bind(uid)
        .bind(gid)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM suggestion_votes WHERE voter_id = $1 RETURNING suggestion_id",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_sug_votes = deleted_sug_votes.len() as i64;

    if !deleted_sug_votes.is_empty() {
        let s_ids: Vec<i64> = deleted_sug_votes
            .into_iter()
            .map(|(id,)| id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        sqlx::query(
            r#"
            UPDATE suggestions s
            SET upvotes = COALESCE((
                    SELECT COUNT(*)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id AND v.value = 1
                ), 0),
                downvotes = COALESCE((
                    SELECT COUNT(*)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id AND v.value = -1
                ), 0),
                vote_score = COALESCE((
                    SELECT SUM(v.value)::bigint FROM suggestion_votes v
                    WHERE v.suggestion_id = s.id
                ), 0)
            WHERE s.id = ANY($1)
            "#,
        )
        .bind(&s_ids)
        .execute(&mut **tx)
        .await?;
    }

    let (del_restrictions, del_consents) = match scope {
        PrivacyScope::PlatformAll => {
            sqlx::query("UPDATE processing_restrictions SET lifted_by = NULL WHERE lifted_by = $1")
                .bind(uid)
                .execute(&mut **tx)
                .await?;
            (
                exec_scope(
                    tx,
                    "DELETE FROM processing_restrictions WHERE user_id = $1",
                    "",
                    uid,
                    None,
                )
                .await?,
                exec_scope(
                    tx,
                    "DELETE FROM privacy_consents WHERE user_id = $1",
                    "",
                    uid,
                    None,
                )
                .await?,
            )
        }
        PrivacyScope::Guild {
            privacy_scope_key,
            erase_privacy_scope: true,
            ..
        } => {
            sqlx::query(
                "UPDATE processing_restrictions SET lifted_by = NULL WHERE lifted_by = $1 AND scope_key = $2",
            )
            .bind(uid)
            .bind(privacy_scope_key)
            .execute(&mut **tx)
            .await?;
            (
                exec_scope(
                    tx,
                    "",
                    "DELETE FROM processing_restrictions WHERE user_id = $1 AND scope_key = $2",
                    uid,
                    Some(privacy_scope_key.as_str()),
                )
                .await?,
                exec_scope(
                    tx,
                    "",
                    "DELETE FROM privacy_consents WHERE user_id = $1 AND scope_key = $2",
                    uid,
                    Some(privacy_scope_key.as_str()),
                )
                .await?,
            )
        }
        PrivacyScope::Guild {
            erase_privacy_scope: false,
            ..
        } => (0, 0),
    };

    let del_sessions = match guild_filter {
        Some(gid) => sqlx::query(
            r#"
            DELETE FROM session_guild_access
            WHERE guild_id = $2
              AND session_id IN (SELECT id FROM sessions WHERE user_id = $1)
            "#,
        )
        .bind(uid)
        .bind(gid)
        .execute(&mut **tx)
        .await?
        .rows_affected() as i64,
        None => sqlx::query("DELETE FROM sessions WHERE user_id = $1")
            .bind(uid)
            .execute(&mut **tx)
            .await?
            .rows_affected() as i64,
    };

    let deleted_donor_links: Vec<(i64, String)> = match guild_filter {
        Some(gid) => sqlx::query_as(
            "DELETE FROM donor_member_links WHERE member_id = $1 AND guild_id = $2 RETURNING guild_id, status",
        )
        .bind(uid)
        .bind(gid)
        .fetch_all(&mut **tx)
        .await?,
        None => sqlx::query_as(
            "DELETE FROM donor_member_links WHERE member_id = $1 RETURNING guild_id, status",
        )
        .bind(uid)
        .fetch_all(&mut **tx)
        .await?,
    };
    let del_donor_links = deleted_donor_links.len() as i64;
    let verified_donor_guilds: Vec<u64> = deleted_donor_links
        .into_iter()
        .filter(|(_, status)| status == "verified")
        .filter_map(|(gid, _)| from_db_id(gid).map(|nz| nz.get()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let del_donation_challenges = exec_guild(
        tx,
        "DELETE FROM donation_claim_challenges WHERE member_id = $1",
        "DELETE FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_member_profiles = exec_guild(
        tx,
        "DELETE FROM member_profiles WHERE user_id = $1",
        "DELETE FROM member_profiles WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let del_birthday_logs = exec_guild(
        tx,
        "DELETE FROM birthday_announcement_log WHERE user_id = $1",
        "DELETE FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let _ = exec_guild(
        tx,
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1",
        "UPDATE scheduled_messages SET created_by = 0 WHERE created_by = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_q = exec_guild(
        tx,
        "UPDATE qa_questions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE qa_questions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_qa_a = exec_guild(
        tx,
        "UPDATE qa_answers SET body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE qa_answers SET body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_sug = exec_guild(
        tx,
        "UPDATE suggestions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE suggestions SET title = '[redacted]', body = '[redacted]', author_id = 0, show_author_name = FALSE, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_ask_threads = exec_guild(
        tx,
        "UPDATE ask_mod_threads SET subject = '[redacted]', initial_message = '[redacted]', close_summary = NULL, author_id = 0, last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END, updated_at = utc_now_iso() WHERE author_id = $1",
        "UPDATE ask_mod_threads SET subject = '[redacted]', initial_message = '[redacted]', close_summary = NULL, author_id = 0, last_message_by = CASE WHEN last_message_by = $1 THEN NULL ELSE last_message_by END, updated_at = utc_now_iso() WHERE author_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let _ = exec_guild(
        tx,
        "UPDATE ask_mod_threads SET last_message_by = NULL WHERE last_message_by = $1",
        "UPDATE ask_mod_threads SET last_message_by = NULL WHERE last_message_by = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_ask_msgs = exec_guild(
        tx,
        "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1",
        "UPDATE ask_mod_messages SET content = '[redacted]', attachments_json = '[]', author_id = 0, author_name = '[deleted]' WHERE author_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_goose_rampages = exec_guild(
        tx,
        "UPDATE goose_rampages SET harvester_id = CASE WHEN harvester_id = $1 THEN 0 ELSE harvester_id END, nemesis_id = CASE WHEN nemesis_id = $1 THEN NULL ELSE nemesis_id END, champion_id = CASE WHEN champion_id = $1 THEN NULL ELSE champion_id END, updated_at = utc_now_iso() WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1",
        "UPDATE goose_rampages SET harvester_id = CASE WHEN harvester_id = $1 THEN 0 ELSE harvester_id END, nemesis_id = CASE WHEN nemesis_id = $1 THEN NULL ELSE nemesis_id END, champion_id = CASE WHEN champion_id = $1 THEN NULL ELSE champion_id END, updated_at = utc_now_iso() WHERE (harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1) AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_goose_actions = exec_guild(
        tx,
        "UPDATE goose_actions SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END, target_id = CASE WHEN target_id = $1 THEN NULL ELSE target_id END WHERE actor_id = $1 OR target_id = $1",
        "UPDATE goose_actions SET actor_id = CASE WHEN actor_id = $1 THEN NULL ELSE actor_id END, target_id = CASE WHEN target_id = $1 THEN NULL ELSE target_id END WHERE (actor_id = $1 OR target_id = $1) AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_donation_audit = exec_guild(
        tx,
        "UPDATE donation_claim_audit_events SET member_id = NULL, email_hash = NULL WHERE member_id = $1",
        "UPDATE donation_claim_audit_events SET member_id = NULL, email_hash = NULL WHERE member_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    let anon_mod_appeals = exec_guild(
        tx,
        "UPDATE moderation_appeals SET reason = '[redacted]', appellant_id = 0, updated_at = utc_now_iso() WHERE appellant_id = $1",
        "UPDATE moderation_appeals SET reason = '[redacted]', appellant_id = 0, updated_at = utc_now_iso() WHERE appellant_id = $1 AND guild_id = $2",
        uid,
        guild_filter,
    )
    .await?;

    // Count legal-exempt moderation records (retained per GDPR Art. 17(3)(e))
    let (exempt_warnings,): (i64,) = match guild_filter {
        Some(gid) => {
            sqlx::query_as("SELECT COUNT(*) FROM warnings WHERE user_id = $1 AND guild_id = $2")
                .bind(uid)
                .bind(gid)
                .fetch_one(&mut **tx)
                .await?
        }
        None => {
            sqlx::query_as("SELECT COUNT(*) FROM warnings WHERE user_id = $1")
                .bind(uid)
                .fetch_one(&mut **tx)
                .await?
        }
    };
    let (exempt_mod_logs,): (i64,) =
        match guild_filter {
            Some(gid) => sqlx::query_as(
                "SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1 AND guild_id = $2",
            )
            .bind(uid)
            .bind(gid)
            .fetch_one(&mut **tx)
            .await?,
            None => {
                sqlx::query_as("SELECT COUNT(*) FROM moderation_logs WHERE target_user_id = $1")
                    .bind(uid)
                    .fetch_one(&mut **tx)
                    .await?
            }
        };
    let (exempt_temp_bans,): (i64,) = match guild_filter {
        Some(gid) => {
            sqlx::query_as("SELECT COUNT(*) FROM temp_bans WHERE user_id = $1 AND guild_id = $2")
                .bind(uid)
                .bind(gid)
                .fetch_one(&mut **tx)
                .await?
        }
        None => {
            sqlx::query_as("SELECT COUNT(*) FROM temp_bans WHERE user_id = $1")
                .bind(uid)
                .fetch_one(&mut **tx)
                .await?
        }
    };

    let steps = vec![
        step(
            "users",
            "XP, Levels & Approval State",
            "hard_delete",
            del_users,
            "Right to erasure",
        ),
        step(
            "level_coin_rewards_claimed",
            "Level Milestone Bonus Coin Claims",
            "hard_delete",
            del_level_coin_claims,
            "Right to erasure",
        ),
        step(
            "xp_ledger",
            "XP Ledger History",
            "hard_delete",
            del_xp_ledger,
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
            "tomato_splatted_states",
            "Active Tomato Splat Status",
            "hard_delete",
            del_splatted,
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
            "qa_xp_awards",
            "Community Q&A XP Award Records",
            "hard_delete",
            del_qa_xp_awards,
            "Right to erasure",
        ),
        step(
            "member_notes",
            "Staff Member Notes",
            "hard_delete",
            del_member_notes,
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
            "member_profiles",
            "Member Profile & Birthday",
            "hard_delete",
            del_member_profiles,
            "Right to erasure",
        ),
        step(
            "birthday_announcement_log",
            "Birthday Announcement History",
            "hard_delete",
            del_birthday_logs,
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
            "Member ID and email hash scrubbed while retaining non-identifying compliance telemetry",
        ),
        step(
            "moderation_appeals",
            "Moderation Appeal Submissions",
            "anonymize",
            anon_mod_appeals,
            "Appeal reason redacted and appellant ID removed while preserving case outcome",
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
        step(
            "temp_bans",
            "Temporary Ban Records",
            "exempt",
            exempt_temp_bans,
            "Retained for community safety and active ban enforcement",
        ),
    ];

    Ok((
        finalize_summary(scope.label(), false, steps),
        verified_donor_guilds,
    ))
}

/// Atomically execute right-to-erasure under an explicit `PrivacyScope`.
pub async fn execute_member_erasure_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    let mut tx = pool.begin().await?;
    let result = execute_member_erasure_in_tx(&mut tx, user_id, scope).await?;
    tx.commit().await?;
    Ok(result)
}

/// Atomically execute platform-wide right-to-erasure in a single PostgreSQL transaction,
/// returning both the summary and the guild IDs where active verified Supporter links were deleted.
pub async fn execute_member_erasure_returning_donor_guilds(
    pool: &PgPool,
    user_id: u64,
) -> PrivacyResult<(ErasureSummary, Vec<u64>)> {
    execute_member_erasure_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Atomically execute platform-wide right-to-erasure in a single PostgreSQL transaction.
pub async fn execute_member_erasure(pool: &PgPool, user_id: u64) -> PrivacyResult<ErasureSummary> {
    let (summary, _) = execute_member_erasure_returning_donor_guilds(pool, user_id).await?;
    Ok(summary)
}
