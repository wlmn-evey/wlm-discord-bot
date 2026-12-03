use chrono::Utc;
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use tracing::error;

use super::{PrivacyResult, PrivacyScope};

#[derive(Debug, Clone, Serialize)]
pub struct MemberDataExport {
    pub exported_at: String,
    pub discord_user_id: String,
    pub scope: String,
    pub sections: serde_json::Map<String, serde_json::Value>,
    pub warnings: Vec<String>,
}

async fn query_json_array_with_bind(
    tx: &mut Transaction<'_, Postgres>,
    sql: &str,
    user_id: i64,
    extra_i64: Option<i64>,
    extra_str: Option<&str>,
    section_name: &str,
    warnings: &mut Vec<String>,
) -> serde_json::Value {
    if let Err(err) = sqlx::query("SAVEPOINT sp_privacy_export")
        .execute(&mut **tx)
        .await
    {
        error!(
            section = section_name,
            error = %err,
            "Failed to create savepoint for privacy export section"
        );
        warnings.push(format!(
            "Section `{section_name}` could not be read due to a temporary server error."
        ));
        return serde_json::Value::Array(vec![]);
    }

    let res = match (extra_i64, extra_str) {
        (Some(gid), None) => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .bind(gid)
                .fetch_one(&mut **tx)
                .await
        }
        (None, Some(sk)) => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .bind(sk)
                .fetch_one(&mut **tx)
                .await
        }
        _ => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .fetch_one(&mut **tx)
                .await
        }
    };

    match res {
        Ok(raw) => {
            let _ = sqlx::query("RELEASE SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await;
            match serde_json::from_str(&raw) {
                Ok(val) => val,
                Err(err) => {
                    error!(
                        section = section_name,
                        error = %err,
                        "Failed to parse JSON for privacy export section"
                    );
                    warnings.push(format!(
                        "Section `{section_name}` could not be formatted due to an internal error."
                    ));
                    serde_json::Value::Array(vec![])
                }
            }
        }
        Err(err) => {
            let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await;
            let _ = sqlx::query("RELEASE SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await;
            error!(
                section = section_name,
                error = %err,
                "Failed to read privacy export section"
            );
            warnings.push(format!(
                "Section `{section_name}` could not be read due to a temporary server error."
            ));
            serde_json::Value::Array(vec![])
        }
    }
}

/// Export all personal data held about a Discord member across the platform (GDPR Art. 15 / Art. 20).
pub async fn export_member_data(pool: &PgPool, user_id: u64) -> PrivacyResult<MemberDataExport> {
    export_member_data_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Export personal data held about a Discord member under an explicit `PrivacyScope`
/// (`PlatformAll` for member self-service across all servers, or `Guild` for single-guild DSRs).
pub async fn export_member_data_scoped(
    pool: &PgPool,
    user_id: u64,
    scope: &PrivacyScope,
) -> PrivacyResult<MemberDataExport> {
    let uid = user_id as i64;
    let mut sections = serde_json::Map::new();
    let mut warnings = Vec::new();

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;

    let guild_filter = match scope {
        PrivacyScope::PlatformAll => None,
        PrivacyScope::Guild { guild_id, .. } => Some(*guild_id as i64),
    };
    let (tomato_scope_filter, privacy_scope_filter) = match scope {
        PrivacyScope::PlatformAll => (None, None),
        PrivacyScope::Guild {
            tomato_scope_key,
            privacy_scope_key,
            ..
        } => (
            Some(tomato_scope_key.as_str()),
            Some(privacy_scope_key.as_str()),
        ),
    };

    // Per-guild tables: `(section_name, platform_sql, guild_sql)`
    let guild_queries: &[(&str, &str, &str)] = &[
        (
            "levels_and_approval",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, xp, level, is_approved, last_xp_at, created_at, updated_at
                FROM users WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, xp, level, is_approved, last_xp_at, created_at, updated_at
                FROM users WHERE user_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "level_coin_rewards_claimed",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, level, coins_awarded, claimed_at
                FROM level_coin_rewards_claimed WHERE user_id = $1 ORDER BY claimed_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, level, coins_awarded, claimed_at
                FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = $2 ORDER BY claimed_at DESC
            ) t",
        ),
        (
            "activity",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, message_count, created_at, updated_at
                FROM activity WHERE user_id = $1
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, message_count, created_at, updated_at
                FROM activity WHERE user_id = $1 AND guild_id = $2
            ) t",
        ),
        (
            "graduation_queue",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, added_at FROM graduation_queue WHERE user_id = $1
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, added_at FROM graduation_queue WHERE user_id = $1 AND guild_id = $2
            ) t",
        ),
        (
            "warnings",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, warning_type, reason, is_active, resolved_at, created_at
                FROM warnings WHERE user_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, warning_type, reason, is_active, resolved_at, created_at
                FROM warnings WHERE user_id = $1 AND guild_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC
            ) t",
        ),
        (
            "moderation_history",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, action, reason, voided_at, void_reason, created_at
                FROM moderation_logs WHERE target_user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, action, reason, voided_at, void_reason, created_at
                FROM moderation_logs WHERE target_user_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "moderation_appeals",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, case_id, action, reason, status,
                       reviewer_reason, timeout_at, resolved_at, created_at
                FROM moderation_appeals WHERE appellant_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, case_id, action, reason, status,
                       reviewer_reason, timeout_at, resolved_at, created_at
                FROM moderation_appeals WHERE appellant_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "temp_bans",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, case_id, reason, expires_at,
                       lifted_at, lifted_reason, created_at
                FROM temp_bans WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, case_id, reason, expires_at,
                       lifted_at, lifted_reason, created_at
                FROM temp_bans WHERE user_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "tomato_splatted_states",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, splatted_until, updated_at
                FROM tomato_splatted_states WHERE user_id = $1
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, splatted_until, updated_at
                FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = $2
            ) t",
        ),
        (
            "goose_arsenal",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, ammo_type, quantity, remaining_uses,
                       expires_at, source_rampage_id, created_at, updated_at
                FROM goose_arsenal WHERE member_id = $1 ORDER BY expires_at ASC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, ammo_type, quantity, remaining_uses,
                       expires_at, source_rampage_id, created_at, updated_at
                FROM goose_arsenal WHERE member_id = $1 AND guild_id = $2 ORDER BY expires_at ASC
            ) t",
        ),
        (
            "goose_activity",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, last_active_at, counted_for_recharge
                FROM goose_activity WHERE user_id = $1 ORDER BY last_active_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, last_active_at, counted_for_recharge
                FROM goose_activity WHERE user_id = $1 AND guild_id = $2 ORDER BY last_active_at DESC
            ) t",
        ),
        (
            "goose_events",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, rampage_id, guild_id::text AS guild_id, action_type,
                       CASE WHEN actor_id = $1 THEN 'actor' ELSE 'target' END AS role,
                       detail_json, created_at
                FROM goose_actions
                WHERE actor_id = $1 OR target_id = $1
                ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, rampage_id, guild_id::text AS guild_id, action_type,
                       CASE WHEN actor_id = $1 THEN 'actor' ELSE 'target' END AS role,
                       detail_json, created_at
                FROM goose_actions
                WHERE (actor_id = $1 OR target_id = $1) AND guild_id = $2
                ORDER BY created_at DESC
            ) t",
        ),
        (
            "qa_questions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, title, body, status, show_author_name,
                       vote_score, answer_count, view_count, moderation_reason, close_reason,
                       created_at, updated_at
                FROM qa_questions WHERE author_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, title, body, status, show_author_name,
                       vote_score, answer_count, view_count, moderation_reason, close_reason,
                       created_at, updated_at
                FROM qa_questions WHERE author_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "qa_answers",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, question_id, guild_id::text AS guild_id, body, status, show_author_name,
                       is_accepted, vote_score, source, moderation_reason, created_at, updated_at
                FROM qa_answers WHERE author_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, question_id, guild_id::text AS guild_id, body, status, show_author_name,
                       is_accepted, vote_score, source, moderation_reason, created_at, updated_at
                FROM qa_answers WHERE author_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "qa_votes",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, target_type, target_id, value, created_at
                FROM qa_votes WHERE voter_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, target_type, target_id, value, created_at
                FROM qa_votes WHERE voter_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "qa_xp_awards",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, award_kind, target_id, xp_amount, created_at
                FROM qa_xp_awards WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, award_kind, target_id, xp_amount, created_at
                FROM qa_xp_awards WHERE user_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "suggestions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, category, title, body, status, show_author_name,
                       vote_score, staff_response, created_at, updated_at
                FROM suggestions WHERE author_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, category, title, body, status, show_author_name,
                       vote_score, staff_response, created_at, updated_at
                FROM suggestions WHERE author_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "suggestion_votes",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, suggestion_id, value, created_at
                FROM suggestion_votes WHERE voter_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, suggestion_id, value, created_at
                FROM suggestion_votes WHERE voter_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "ask_a_mod_threads",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, topic, subject, initial_message, status,
                       close_summary, created_at, updated_at
                FROM ask_mod_threads WHERE author_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, topic, subject, initial_message, status,
                       close_summary, created_at, updated_at
                FROM ask_mod_threads WHERE author_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "ask_a_mod_messages",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, inquiry_id, content, created_at, edited_at, deleted_at
                FROM ask_mod_messages WHERE author_id = $1 ORDER BY created_at ASC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, inquiry_id, content, created_at, edited_at, deleted_at
                FROM ask_mod_messages WHERE author_id = $1 AND guild_id = $2 ORDER BY created_at ASC
            ) t",
        ),
        (
            "data_subject_requests",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, request_type, status, identity_verified, requester_notes,
                       completed_at, created_at, updated_at
                FROM data_subject_requests WHERE discord_user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, request_type, status, identity_verified, requester_notes,
                       completed_at, created_at, updated_at
                FROM data_subject_requests WHERE discord_user_id = $1 AND guild_id = $2 ORDER BY created_at DESC
            ) t",
        ),
        (
            "donor_links",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, masked_email, status, verification_method,
                       linked_at, verified_at, revoked_at, revocation_reason, updated_at
                FROM donor_member_links WHERE member_id = $1 ORDER BY updated_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, masked_email, status, verification_method,
                       linked_at, verified_at, revoked_at, revocation_reason, updated_at
                FROM donor_member_links WHERE member_id = $1 AND guild_id = $2 ORDER BY updated_at DESC
            ) t",
        ),
        (
            "member_profiles",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, display_name, pronouns, bio, location,
                       timezone, birthday_month, birthday_day, avatar_url, created_at, updated_at
                FROM member_profiles WHERE user_id = $1 ORDER BY updated_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, display_name, pronouns, bio, location,
                       timezone, birthday_month, birthday_day, avatar_url, created_at, updated_at
                FROM member_profiles WHERE user_id = $1 AND guild_id = $2 ORDER BY updated_at DESC
            ) t",
        ),
        (
            "birthday_announcements",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, announced_date, announced_at
                FROM birthday_announcement_log WHERE user_id = $1 ORDER BY announced_date DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, announced_date, announced_at
                FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = $2 ORDER BY announced_date DESC
            ) t",
        ),
        (
            "xp_ledger",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, amount, source, reason, created_at
                FROM xp_ledger WHERE user_id = $1 ORDER BY created_at DESC, id DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, amount, source, reason, created_at
                FROM xp_ledger WHERE user_id = $1 AND guild_id = $2 ORDER BY created_at DESC, id DESC
            ) t",
        ),
    ];

    for &(name, sql_all, sql_guild) in guild_queries {
        let sql = if guild_filter.is_some() {
            sql_guild
        } else {
            sql_all
        };
        let value =
            query_json_array_with_bind(&mut tx, sql, uid, guild_filter, None, name, &mut warnings)
                .await;
        sections.insert(name.to_string(), value);
    }

    // Scope-keyed tables (`tomato_stats`, `tomato_inventory`, `processing_restrictions`, `privacy_consents`)
    let scope_queries: &[(&str, &str, &str, Option<&str>)] = &[
        (
            "tomato_game_stats",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, coins,
                       daily_streak, best_daily_streak, duels_won, duels_lost, opted_out,
                       basil_only, basil_given, basil_received, caprese_plated, created_at, updated_at
                FROM tomato_stats WHERE user_id = $1
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit, coins,
                       daily_streak, best_daily_streak, duels_won, duels_lost, opted_out,
                       basil_only, basil_given, basil_received, caprese_plated, created_at, updated_at
                FROM tomato_stats WHERE user_id = $1 AND scope_key = $2
            ) t",
            tomato_scope_filter,
        ),
        (
            "tomato_game_inventory",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, item_name, quantity FROM tomato_inventory WHERE user_id = $1 ORDER BY scope_key ASC, item_name ASC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, item_name, quantity FROM tomato_inventory WHERE user_id = $1 AND scope_key = $2 ORDER BY item_name ASC
            ) t",
            tomato_scope_filter,
        ),
        (
            "processing_restrictions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, restriction_type, reason, created_at, lifted_at
                FROM processing_restrictions WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, restriction_type, reason, created_at, lifted_at
                FROM processing_restrictions WHERE user_id = $1 AND scope_key = $2 ORDER BY created_at DESC
            ) t",
            privacy_scope_filter,
        ),
        (
            "privacy_consents",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, consent_type, source, granted_at, revoked_at
                FROM privacy_consents WHERE user_id = $1 ORDER BY granted_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, consent_type, source, granted_at, revoked_at
                FROM privacy_consents WHERE user_id = $1 AND scope_key = $2 ORDER BY granted_at DESC
            ) t",
            privacy_scope_filter,
        ),
    ];

    for &(name, sql_all, sql_scoped, sk) in scope_queries {
        let sql = if sk.is_some() { sql_scoped } else { sql_all };
        let value =
            query_json_array_with_bind(&mut tx, sql, uid, None, sk, name, &mut warnings).await;
        sections.insert(name.to_string(), value);
    }

    tx.commit().await?;

    Ok(MemberDataExport {
        exported_at: Utc::now().to_rfc3339(),
        discord_user_id: user_id.to_string(),
        scope: scope.label().to_string(),
        sections,
        warnings,
    })
}

fn csv_escape_cell(raw: &str) -> String {
    let trimmed = raw.trim_start();
    let formula_safe = if trimmed.starts_with(['=', '+', '-', '@']) {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = formula_safe.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

/// Flatten a `MemberDataExport` into a human-readable, spreadsheet-safe CSV
/// (`section,record_index,field,value`) with per-cell CSV formula neutralization.
pub fn render_member_export_csv(export: &MemberDataExport) -> String {
    let mut lines = vec!["section,record_index,field,value".to_string()];
    for (section, val) in &export.sections {
        if let Some(arr) = val.as_array() {
            for (idx, item) in arr.iter().enumerate() {
                if let Some(obj) = item.as_object() {
                    let mut keys: Vec<&String> = obj.keys().collect();
                    keys.sort();
                    for key in keys {
                        let rendered = match &obj[key] {
                            serde_json::Value::Null => String::new(),
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        lines.push(format!(
                            "{},{},{},{}",
                            csv_escape_cell(section),
                            idx + 1,
                            csv_escape_cell(key),
                            csv_escape_cell(&rendered),
                        ));
                    }
                } else {
                    let rendered = match item {
                        serde_json::Value::Null => String::new(),
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    lines.push(format!(
                        "{},{},{},{}",
                        csv_escape_cell(section),
                        idx + 1,
                        csv_escape_cell("value"),
                        csv_escape_cell(&rendered),
                    ));
                }
            }
        }
    }
    lines.join("\r\n")
}
