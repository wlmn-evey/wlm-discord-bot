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

enum ExportBind<'a> {
    None,
    GuildIds(&'a [i64]),
    ScopeKeys(&'a [String]),
}

async fn query_json_array_with_bind(
    tx: &mut Transaction<'_, Postgres>,
    sql: &str,
    user_id: i64,
    bind: ExportBind<'_>,
    section_name: &str,
    warnings: &mut Vec<String>,
) -> PrivacyResult<serde_json::Value> {
    sqlx::query("SAVEPOINT sp_privacy_export")
        .execute(&mut **tx)
        .await?;

    let res = match bind {
        ExportBind::GuildIds(gids) => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .bind(gids)
                .fetch_one(&mut **tx)
                .await
        }
        ExportBind::ScopeKeys(sks) => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .bind(sks)
                .fetch_one(&mut **tx)
                .await
        }
        ExportBind::None => {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(user_id)
                .fetch_one(&mut **tx)
                .await
        }
    };

    match res {
        Ok(raw) => {
            sqlx::query("RELEASE SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await?;
            match serde_json::from_str(&raw) {
                Ok(val) => Ok(val),
                Err(err) => {
                    error!(
                        section = section_name,
                        error = %err,
                        "Failed to parse JSON for privacy export section"
                    );
                    warnings.push(format!(
                        "Section `{section_name}` could not be formatted due to an internal error."
                    ));
                    Ok(serde_json::Value::Array(vec![]))
                }
            }
        }
        Err(err) => {
            sqlx::query("ROLLBACK TO SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await?;
            sqlx::query("RELEASE SAVEPOINT sp_privacy_export")
                .execute(&mut **tx)
                .await?;
            error!(
                section = section_name,
                error = %err,
                "Failed to read privacy export section"
            );
            warnings.push(format!(
                "Section `{section_name}` could not be read due to a temporary server error."
            ));
            Ok(serde_json::Value::Array(vec![]))
        }
    }
}

/// Export all personal data held about a Discord member across the platform (GDPR Art. 15 / Art. 20).
pub async fn export_member_data(pool: &PgPool, user_id: u64) -> PrivacyResult<MemberDataExport> {
    export_member_data_scoped(pool, user_id, &PrivacyScope::PlatformAll).await
}

/// Export personal data held about a Discord member under an explicit `PrivacyScope`
/// (`PlatformAll` for all servers, `Network` for a Community Network, or `Guild` for a single server).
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

    let guild_filter_vec = scope.guild_filter_i64();
    let guild_filter = guild_filter_vec.as_deref();
    let donation_filter_vec = scope.donation_guild_filter_i64();
    let donation_filter = donation_filter_vec.as_deref();
    let tomato_scopes_vec = scope.tomato_scope_keys();
    let tomato_scopes = tomato_scopes_vec.as_deref();
    let privacy_scopes_vec = scope.privacy_scope_keys();
    let privacy_scopes = privacy_scopes_vec.as_deref();

    // Per-guild tables: `(section_name, platform_sql, guilds_sql)`
    let guild_queries: &[(&str, &str, &str)] = &[
        (
            "levels_and_approval",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, xp, level, is_approved, last_xp_at, created_at, updated_at
                FROM users WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, xp, level, is_approved, last_xp_at, created_at, updated_at
                FROM users WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM level_coin_rewards_claimed WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY claimed_at DESC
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
                FROM activity WHERE user_id = $1 AND guild_id = ANY($2)
            ) t",
        ),
        (
            "graduation_queue",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, added_at FROM graduation_queue WHERE user_id = $1
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, added_at FROM graduation_queue WHERE user_id = $1 AND guild_id = ANY($2)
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
                FROM warnings WHERE user_id = $1 AND guild_id = ANY($2) AND deleted_at IS NULL ORDER BY created_at DESC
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
                FROM moderation_logs WHERE target_user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM moderation_appeals WHERE appellant_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM temp_bans WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
            ) t",
        ),
        // Member-facing safety flag restrictions only — omits staff actor IDs (`moderator_id`,
        // `lifted_by`) and internal staff heuristics (`trigger_summary`); `safety_flag_abuse_events`
        // is intentionally excluded as internal anti-abuse telemetry.
        (
            "safety_flag_restrictions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, source, reason, expires_at,
                       lifted_at, lifted_reason, created_at
                FROM safety_flag_restrictions WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, source, reason, expires_at,
                       lifted_at, lifted_reason, created_at
                FROM safety_flag_restrictions WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM tomato_splatted_states WHERE user_id = $1 AND guild_id = ANY($2)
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
                FROM goose_arsenal WHERE member_id = $1 AND guild_id = ANY($2) ORDER BY expires_at ASC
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
                FROM goose_activity WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY last_active_at DESC
            ) t",
        ),
        (
            "goose_rampages",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, goose_name, chaos_level,
                       (harvester_id = $1) AS was_summoner,
                       (nemesis_id = $1) AS was_nemesis,
                       (champion_id = $1) AS was_champion,
                       started_at, ended_at
                FROM goose_rampages
                WHERE harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1
                ORDER BY started_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, goose_name, chaos_level,
                       (harvester_id = $1) AS was_summoner,
                       (nemesis_id = $1) AS was_nemesis,
                       (champion_id = $1) AS was_champion,
                       started_at, ended_at
                FROM goose_rampages
                WHERE (harvester_id = $1 OR nemesis_id = $1 OR champion_id = $1) AND guild_id = ANY($2)
                ORDER BY started_at DESC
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
                WHERE (actor_id = $1 OR target_id = $1) AND guild_id = ANY($2)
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
                FROM qa_questions WHERE author_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM qa_answers WHERE author_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM qa_votes WHERE voter_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM qa_xp_awards WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM suggestions WHERE author_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM suggestion_votes WHERE voter_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM ask_mod_threads WHERE author_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM ask_mod_messages WHERE author_id = $1 AND guild_id = ANY($2) ORDER BY created_at ASC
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
                FROM data_subject_requests WHERE discord_user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM member_profiles WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY updated_at DESC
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
                FROM birthday_announcement_log WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY announced_date DESC
            ) t",
        ),
        (
            "scheduled_messages",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, channel_id::text AS channel_id, mention_mode,
                       scheduled_at, posted_at, failed_at, created_at
                FROM scheduled_messages WHERE created_by = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, channel_id::text AS channel_id, mention_mode,
                       scheduled_at, posted_at, failed_at, created_at
                FROM scheduled_messages WHERE created_by = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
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
                FROM xp_ledger WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC, id DESC
            ) t",
        ),
        (
            "onboarding_census_responses",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT r.guild_id::text AS guild_id, c.name AS category, o.label AS choice, r.selected_at
                FROM onboarding_census_responses r
                JOIN onboarding_census_categories c ON c.id = r.category_id
                JOIN onboarding_census_options o ON o.id = r.option_id
                WHERE r.user_id = $1
                ORDER BY r.selected_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT r.guild_id::text AS guild_id, c.name AS category, o.label AS choice, r.selected_at
                FROM onboarding_census_responses r
                JOIN onboarding_census_categories c ON c.id = r.category_id
                JOIN onboarding_census_options o ON o.id = r.option_id
                WHERE r.user_id = $1 AND r.guild_id = ANY($2)
                ORDER BY r.selected_at DESC
            ) t",
        ),
        (
            "welcome_queue",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, status, approved_at, engaged_at,
                       falling_off_flagged_at, updated_at
                FROM welcome_queue_items WHERE user_id = $1 ORDER BY approved_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, status, approved_at, engaged_at,
                       falling_off_flagged_at, updated_at
                FROM welcome_queue_items WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY approved_at DESC
            ) t",
        ),
        (
            "onboarding_checkin_dms",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, step_index, scheduled_for, status,
                       sent_at, member_response, responded_at, created_at
                FROM onboarding_checkin_dms WHERE user_id = $1 ORDER BY step_index ASC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, step_index, scheduled_for, status,
                       sent_at, member_response, responded_at, created_at
                FROM onboarding_checkin_dms WHERE user_id = $1 AND guild_id = ANY($2) ORDER BY step_index ASC
            ) t",
        ),
        (
            "xp_guild_reset_tokens",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, affected_users, total_xp, expires_at, used_at, created_at
                FROM xp_guild_reset_tokens WHERE requested_by = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT guild_id::text AS guild_id, affected_users, total_xp, expires_at, used_at, created_at
                FROM xp_guild_reset_tokens WHERE requested_by = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
            ) t",
        ),
        // Safe session metadata only — never exports hashed session tokens (`sessions.id`).
        (
            "sessions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT public_id, session_scope, username, display_name, avatar_url, user_agent,
                       created_at, last_seen_at, expires_at, revoked_at
                FROM sessions WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT s.public_id, s.session_scope, s.username, s.display_name, s.avatar_url, s.user_agent,
                       s.created_at, s.last_seen_at, s.expires_at, s.revoked_at
                FROM sessions s
                WHERE s.user_id = $1
                  AND (
                      EXISTS (
                          SELECT 1 FROM session_guild_access g
                          WHERE g.session_id = s.id AND g.guild_id = ANY($2)
                      )
                      OR NOT EXISTS (
                          SELECT 1 FROM session_guild_access any_g
                          WHERE any_g.session_id = s.id
                      )
                  )
                ORDER BY s.created_at DESC
            ) t",
        ),
    ];

    for &(name, sql_all, sql_guilds) in guild_queries {
        let (sql, bind) = match guild_filter {
            Some(gids) => (sql_guilds, ExportBind::GuildIds(gids)),
            None => (sql_all, ExportBind::None),
        };
        let value =
            query_json_array_with_bind(&mut tx, sql, uid, bind, name, &mut warnings).await?;
        sections.insert(name.to_string(), value);
    }

    // Givebutter donor tables: resolved via `donation_ledger_guild_id` so secondary networked
    // guilds export shared supporter records accurately (safe metadata only — never hashes/codes).
    let donation_queries: &[(&str, &str, &str)] = &[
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
                FROM donor_member_links WHERE member_id = $1 AND guild_id = ANY($2) ORDER BY updated_at DESC
            ) t",
        ),
        (
            "donation_records",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT d.id, d.guild_id::text AS guild_id, d.provider, d.external_transaction_id,
                       d.masked_email, d.amount_cents, d.refunded_cents, d.currency, d.status,
                       d.is_recurring, d.campaign_code, d.donated_at, d.refunded_at, d.source,
                       d.created_at, d.updated_at
                FROM donation_records d
                WHERE d.donor_email_hash IS NOT NULL
                  AND EXISTS (
                      SELECT 1 FROM donor_member_links l
                      WHERE l.member_id = $1
                        AND l.guild_id = d.guild_id
                        AND l.donor_email_hash = d.donor_email_hash
                        AND l.status = 'verified'
                  )
                ORDER BY d.donated_at DESC, d.id DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT d.id, d.guild_id::text AS guild_id, d.provider, d.external_transaction_id,
                       d.masked_email, d.amount_cents, d.refunded_cents, d.currency, d.status,
                       d.is_recurring, d.campaign_code, d.donated_at, d.refunded_at, d.source,
                       d.created_at, d.updated_at
                FROM donation_records d
                WHERE d.guild_id = ANY($2)
                  AND d.donor_email_hash IS NOT NULL
                  AND EXISTS (
                      SELECT 1 FROM donor_member_links l
                      WHERE l.member_id = $1
                        AND l.guild_id = d.guild_id
                        AND l.donor_email_hash = d.donor_email_hash
                        AND l.status = 'verified'
                  )
                ORDER BY d.donated_at DESC, d.id DESC
            ) t",
        ),
        (
            "donation_claim_challenges",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, masked_email, attempts_used, max_attempts,
                       expires_at, consumed_at, last_attempt_at, created_at
                FROM donation_claim_challenges WHERE member_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, masked_email, attempts_used, max_attempts,
                       expires_at, consumed_at, last_attempt_at, created_at
                FROM donation_claim_challenges WHERE member_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
            ) t",
        ),
        (
            "donation_claim_audit_events",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, event_type, created_at
                FROM donation_claim_audit_events WHERE member_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT id, guild_id::text AS guild_id, event_type, created_at
                FROM donation_claim_audit_events WHERE member_id = $1 AND guild_id = ANY($2) ORDER BY created_at DESC
            ) t",
        ),
    ];

    for &(name, sql_all, sql_guilds) in donation_queries {
        let (sql, bind) = match donation_filter {
            Some(gids) => (sql_guilds, ExportBind::GuildIds(gids)),
            None => (sql_all, ExportBind::None),
        };
        let value =
            query_json_array_with_bind(&mut tx, sql, uid, bind, name, &mut warnings).await?;
        sections.insert(name.to_string(), value);
    }

    // Scope-keyed tables (`tomato_stats`, `tomato_inventory`, `processing_restrictions`, `privacy_consents`)
    let scope_queries: &[(&str, &str, &str, Option<&[String]>)] = &[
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
                FROM tomato_stats WHERE user_id = $1 AND scope_key = ANY($2)
            ) t",
            tomato_scopes,
        ),
        (
            "tomato_game_inventory",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, item_name, quantity FROM tomato_inventory WHERE user_id = $1 ORDER BY scope_key ASC, item_name ASC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, item_name, quantity FROM tomato_inventory WHERE user_id = $1 AND scope_key = ANY($2) ORDER BY scope_key ASC, item_name ASC
            ) t",
            tomato_scopes,
        ),
        (
            "processing_restrictions",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, restriction_type, reason, created_at, lifted_at
                FROM processing_restrictions WHERE user_id = $1 ORDER BY created_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, restriction_type, reason, created_at, lifted_at
                FROM processing_restrictions WHERE user_id = $1 AND scope_key = ANY($2) ORDER BY created_at DESC
            ) t",
            privacy_scopes,
        ),
        (
            "privacy_consents",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, consent_type, source, granted_at, revoked_at
                FROM privacy_consents WHERE user_id = $1 ORDER BY granted_at DESC
            ) t",
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM (
                SELECT scope_key, consent_type, source, granted_at, revoked_at
                FROM privacy_consents WHERE user_id = $1 AND scope_key = ANY($2) ORDER BY granted_at DESC
            ) t",
            privacy_scopes,
        ),
    ];

    for &(name, sql_all, sql_scoped, sks) in scope_queries {
        let (sql, bind) = match sks {
            Some(keys) => (sql_scoped, ExportBind::ScopeKeys(keys)),
            None => (sql_all, ExportBind::None),
        };
        let value =
            query_json_array_with_bind(&mut tx, sql, uid, bind, name, &mut warnings).await?;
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
