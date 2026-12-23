use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::Utc;
use serde::Serialize;
use serenity::model::id::{GuildId, RoleId, UserId};

use crate::api::auth::{ApiError, MemberAuth};
use crate::bot::tomato_game::flavor::player_title;
use crate::db;
use crate::db::privacy::restriction_label;
use crate::db::tomato::{ALL_TOMATO_ITEMS, TomatoStats};
use crate::db::xp_ledger::{UserDailyXpBucket, XpLeaderboardWindow};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::internal_db_error;

fn item_emoji(item_name: &str) -> &'static str {
    match item_name {
        "Regular Tomato" => "🍅",
        "Rotten Tomato" => "🤢",
        "Spicy Tomato" => "🌶️",
        "Mystery Tomato" => "🎁",
        "Golden Tomato" => "✨",
        "Fresh Basil" => "🌿",
        "Tomato Umbrella" => "☂️",
        _ => "🍅",
    }
}

#[derive(Debug, Serialize)]
pub struct PortalNextRewardDto {
    pub level: i64,
    pub role_name: String,
}

#[derive(Debug, Serialize)]
pub struct PortalXpSummaryDto {
    pub xp_opted_out: bool,
    pub total_xp: i64,
    pub level: i64,
    pub xp_into_level: i64,
    pub xp_for_next_level: i64,
    pub all_time_rank: Option<i64>,
    pub rank_7d: Option<i64>,
    pub xp_7d: i64,
    pub rank_30d: Option<i64>,
    pub xp_30d: i64,
    pub xp_to_next_rank: Option<i64>,
    pub effective_multiplier: f64,
    pub next_role_reward: Option<PortalNextRewardDto>,
    pub daily_xp_14d: Vec<UserDailyXpBucket>,
}

#[derive(Debug, Serialize)]
pub struct PortalInventoryItemDto {
    pub name: String,
    pub emoji: &'static str,
    pub quantity: i64,
}

#[derive(Debug, Serialize)]
pub struct PortalGooseAmmoDto {
    pub ammo_type: String,
    pub quantity: i64,
    pub remaining_uses: Option<i64>,
    pub expires_at: String,
}

#[derive(Debug, Serialize)]
pub struct PortalTomatoSummaryDto {
    pub game_opted_out: bool,
    pub play_mode: &'static str,
    pub player_title: &'static str,
    pub shared_across_network: bool,
    pub coins: i64,
    pub daily_streak: i64,
    pub best_daily_streak: i64,
    pub tomatoes_thrown: i64,
    pub tomatoes_landed: i64,
    pub tomatoes_dodged: i64,
    pub times_hit: i64,
    pub perfect_catches: i64,
    pub best_hit_streak: i64,
    pub fastest_dodge_ms: Option<i64>,
    pub duels_won: i64,
    pub duels_lost: i64,
    pub basil_given: i64,
    pub basil_received: i64,
    pub basil_buff_charges: i64,
    pub caprese_plated: i64,
    pub splatted_until: Option<String>,
    pub inventory: Vec<PortalInventoryItemDto>,
    pub goose_arsenal: Vec<PortalGooseAmmoDto>,
}

#[derive(Debug, Serialize)]
pub struct PortalQaRecentQuestionDto {
    pub id: i64,
    pub title: String,
    pub status: String,
    pub answer_count: i64,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct PortalQaSummaryDto {
    pub qa_enabled: bool,
    pub qa_opted_out: bool,
    pub total_questions: i64,
    pub approved_questions: i64,
    pub pending_questions: i64,
    pub total_answers: i64,
    pub recent_questions: Vec<PortalQaRecentQuestionDto>,
}

#[derive(Debug, Serialize)]
pub struct PortalProfileSummaryDto {
    pub paused: bool,
    pub has_profile: bool,
    pub display_name: Option<String>,
    pub pronouns: Option<String>,
    pub timezone: Option<String>,
    pub birthday_set: bool,
    pub birthday_opted_out: bool,
    pub bio_preview: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PortalAppealCaseBriefDto {
    pub id: i64,
    pub action: String,
    pub reason: String,
    pub created_at: String,
    pub appeal_status: Option<String>,
    pub appeal_result: Option<db::moderation_cases::AppealResult>,
}

#[derive(Debug, Serialize)]
pub struct PortalAppealsSummaryDto {
    pub total_appealable_cases: usize,
    pub active_appeals_count: usize,
    pub recent_cases: Vec<PortalAppealCaseBriefDto>,
}

#[derive(Debug, Serialize)]
pub struct PortalSupporterPrivacyDto {
    pub donations_enabled: bool,
    pub has_supporter_link: bool,
    pub active_restrictions_count: usize,
    pub active_restriction_labels: Vec<String>,
    pub active_consents_count: usize,
}

#[derive(Debug, Serialize)]
pub struct MemberPortalOverviewResponse {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub guild_id: String,
    pub guild_name: String,
    pub is_guild_member: bool,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub public_leaderboard_enabled: bool,
    pub xp: PortalXpSummaryDto,
    pub tomato: PortalTomatoSummaryDto,
    pub qa: PortalQaSummaryDto,
    pub profile: PortalProfileSummaryDto,
    pub appeals: PortalAppealsSummaryDto,
    pub supporter_privacy: PortalSupporterPrivacyDto,
}

pub async fn get_member_portal(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberPortalOverviewResponse>, ApiError> {
    let gid = member.require_guild_id()?;
    let uid = member.user_id.parse::<u64>().unwrap_or(0);
    if uid == 0 {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "member_identity_required",
            "Sign in with a Discord account to view your personal Member Hub.",
        ));
    }

    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| internal_db_error("portal_guild_config", err))?;
    let now = Utc::now();
    let is_member = member.is_guild_member;
    let handle = state.discord_handle().await;
    // Gate guild-level metadata (`guild_name`, `network_name`, sharing flags, feature flags,
    // milestone role names) strictly on verified current guild membership (`SEC-06`) so non-members
    // probing arbitrary guild IDs only receive their own personal DSR/appeals shell.
    let guild_name = if is_member {
        handle
            .as_ref()
            .and_then(|h| h.cache.guild(GuildId::new(gid)).map(|g| g.name.to_string()))
            .or_else(|| gcfg.guild_name.clone())
            .unwrap_or_else(|| "Community Server".to_string())
    } else {
        "Community Server".to_string()
    };

    let donations_enabled = is_member && gcfg.share_givebutter_supporters;
    let ledger_gid_opt = if donations_enabled {
        Some(state.primary_guild_id().await.unwrap_or(gid))
    } else {
        None
    };

    // Execute portal DB queries in bounded stages (<= 4 concurrent queries per stage) so a single
    // request never saturates the shared PgPool, while propagating critical DB errors rather than
    // swallowing them.

    // Stage 1 (<= 4 queries): Guild feature flags (current members only) & member privacy preferences.
    let (public_leaderboard_enabled, restrictions, consents, qa_enabled) = tokio::try_join!(
        async {
            if !is_member {
                return Ok(false);
            }
            db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
                .await
                .map(|s| s.enabled)
                .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))
        },
        async {
            db::privacy::restrictions::list_active_restrictions(
                &state.pool,
                &gcfg.privacy_scope_key,
                uid,
            )
            .await
            .map_err(|err| internal_db_error("list_active_restrictions", err))
        },
        async {
            db::privacy::consents::list_active_consents(&state.pool, &gcfg.privacy_scope_key, uid)
                .await
                .map_err(|err| internal_db_error("list_active_consents", err))
        },
        async {
            if !is_member {
                return Ok(false);
            }
            db::qa::get_settings(&state.pool, gid)
                .await
                .map(|s| s.enabled)
                .map_err(|err| internal_db_error("get_qa_settings", err))
        },
    )?;

    // 1. Privacy restrictions & consents
    let has_restriction = |key: &str| restrictions.iter().any(|r| r.restriction_type == key);
    let xp_opted_out = has_restriction("xp_tracking");
    let game_opted_out = has_restriction("game_participation");
    let qa_opted_out = has_restriction("qa_participation");

    let active_restriction_labels: Vec<String> = restrictions
        .iter()
        .map(|r| {
            restriction_label(&r.restriction_type)
                .unwrap_or(r.restriction_type.as_str())
                .to_string()
        })
        .collect();

    // Stage 2 (<= 4 queries): Consolidated all-time XP/rank/next-rank-gap, rolling 7d/30d ranks,
    // and 14-day daily XP buckets (skipped when XP tracking is opted out).
    let ((total_xp, all_time_rank, ahead_xp_opt), rank_7d_opt, rank_30d_opt, daily_xp_14d_raw) = tokio::try_join!(
        async {
            sqlx::query_as::<_, (i64, Option<i64>, Option<i64>)>(
                    "WITH me AS (
                        SELECT xp
                        FROM users
                        WHERE guild_id = $1 AND user_id = $2
                    )
                    SELECT
                        COALESCE((SELECT xp FROM me), 0)::bigint AS total_xp,
                        CASE
                            WHEN COALESCE((SELECT xp FROM me), 0) > 0 THEN (
                                SELECT COUNT(*)::bigint + 1
                                FROM users
                                WHERE guild_id = $1
                                  AND xp > 0
                                  AND (xp > (SELECT xp FROM me) OR (xp = (SELECT xp FROM me) AND user_id < $2))
                            )
                            ELSE NULL
                        END AS all_time_rank,
                        CASE
                            WHEN COALESCE((SELECT xp FROM me), 0) > 0 THEN (
                                SELECT xp
                                FROM users
                                WHERE guild_id = $1
                                  AND xp > 0
                                  AND (xp > (SELECT xp FROM me) OR (xp = (SELECT xp FROM me) AND user_id < $2))
                                ORDER BY xp ASC, user_id DESC
                                LIMIT 1
                            )
                            ELSE NULL
                        END AS ahead_xp",
                )
                .bind(gid as i64)
                .bind(uid as i64)
                .fetch_one(&state.pool)
                .await
                .map_err(|err| internal_db_error("portal_xp_all_time_and_gap", err))
        },
        async {
            db::xp_ledger::get_user_rank_window(
                &state.pool,
                uid,
                gid,
                XpLeaderboardWindow::Days7,
                now,
            )
            .await
            .map_err(|err| internal_db_error("get_user_rank_window_7d", err))
        },
        async {
            db::xp_ledger::get_user_rank_window(
                &state.pool,
                uid,
                gid,
                XpLeaderboardWindow::Days30,
                now,
            )
            .await
            .map_err(|err| internal_db_error("get_user_rank_window_30d", err))
        },
        async {
            if xp_opted_out {
                Ok(Vec::new())
            } else {
                db::xp_ledger::list_user_daily_xp_buckets(&state.pool, uid, gid, 14, now)
                    .await
                    .map_err(|err| internal_db_error("list_user_daily_xp_buckets", err))
            }
        },
    )?;

    // Stage 3 (<= 4 queries): XP multipliers/rewards (current members only) & Tomato stats/inventory.
    let (role_multipliers, rewards, stats_opt, inv_map) = tokio::try_join!(
        async {
            if !is_member {
                return Ok(Vec::new());
            }
            db::xp_ledger::list_role_multipliers(&state.pool, gid)
                .await
                .map_err(|err| internal_db_error("list_role_multipliers", err))
        },
        async {
            if !is_member {
                return Ok(Vec::new());
            }
            db::levels::list_level_role_rewards(&state.pool, gid)
                .await
                .map_err(|err| internal_db_error("list_level_role_rewards", err))
        },
        async {
            db::tomato::get_stats(&state.pool, &gcfg.tomato_scope_key, uid)
                .await
                .map_err(|err| internal_db_error("get_tomato_stats", err))
        },
        async {
            db::tomato::get_inventory(&state.pool, &gcfg.tomato_scope_key, uid)
                .await
                .map_err(|err| internal_db_error("get_tomato_inventory", err))
        },
    )?;

    // Stage 4 (4 queries): Splatted state, Goose arsenal & consolidated Q&A summary/recent.
    let (splatted_until, goose_rows, qa_counts, recent_q_rows) = tokio::try_join!(
        async {
            db::tomato::get_user_splatted_until(&state.pool, gid, uid)
                .await
                .map_err(|err| internal_db_error("get_user_splatted_until", err))
        },
        async {
            db::goose::list_player_arsenal(&state.pool, gid, uid, now)
                .await
                .map_err(|err| internal_db_error("list_player_arsenal", err))
        },
        async {
            sqlx::query_as::<_, (i64, i64, i64, i64)>(
                "WITH q AS (
                    SELECT
                        COUNT(*)::bigint AS total_q,
                        COUNT(*) FILTER (WHERE status = 'approved')::bigint AS approved_q,
                        COUNT(*) FILTER (WHERE status = 'pending')::bigint AS pending_q
                    FROM qa_questions
                    WHERE guild_id = $1 AND author_id = $2
                )
                SELECT
                    q.total_q,
                    q.approved_q,
                    q.pending_q,
                    (SELECT COUNT(*)::bigint FROM qa_answers WHERE guild_id = $1 AND author_id = $2) AS total_answers
                FROM q",
            )
            .bind(gid as i64)
            .bind(uid as i64)
            .fetch_one(&state.pool)
            .await
            .map_err(|err| internal_db_error("portal_qa_counts", err))
        },
        async {
            sqlx::query_as::<_, (i64, String, String, i64, String)>(
                "SELECT id, title, status, answer_count, created_at
                 FROM qa_questions
                 WHERE guild_id = $1 AND author_id = $2
                 ORDER BY created_at DESC, id DESC
                 LIMIT 5",
            )
            .bind(gid as i64)
            .bind(uid as i64)
            .fetch_all(&state.pool)
            .await
            .map_err(|err| internal_db_error("portal_qa_recent_questions", err))
        },
    )?;

    // Stage 5 (<= 4 queries): Community profile, moderation appeals & supporter links.
    let (owner_profile, cases_rows, appeal_rows, supporter_links) = tokio::try_join!(
        async {
            db::profiles::get_owner_profile(&state.pool, gid, uid)
                .await
                .map_err(|err| internal_db_error("get_profile", err))
        },
        async {
            db::moderation_cases::list_user_appealable_cases(&state.pool, gid, uid)
                .await
                .map_err(|err| internal_db_error("list_user_appealable_cases", err))
        },
        async {
            db::moderation_cases::list_user_appeals(&state.pool, gid, uid)
                .await
                .map_err(|err| internal_db_error("list_user_appeals", err))
        },
        async {
            if let Some(ledger_gid) = ledger_gid_opt {
                db::donations::list_links_for_member(&state.pool, ledger_gid, uid)
                    .await
                    .map_err(|err| internal_db_error("list_links_for_member", err))
            } else {
                Ok(Vec::new())
            }
        },
    )?;

    // 2. XP & Level summary
    let (level, xp_into_level, xp_for_next_level) = db::levels::level_progress(total_xp);
    let (rank_7d, xp_7d) = rank_7d_opt.map(|(r, x)| (Some(r), x)).unwrap_or((None, 0));
    let (rank_30d, xp_30d) = rank_30d_opt.map(|(r, x)| (Some(r), x)).unwrap_or((None, 0));
    let xp_to_next_rank = match (all_time_rank, ahead_xp_opt) {
        (Some(rank), Some(ahead_xp)) if rank > 1 => Some((ahead_xp - total_xp).max(1)),
        _ => None,
    };

    let member_role_ids: Vec<u64> = handle
        .as_ref()
        .and_then(|h| {
            h.cache.guild(GuildId::new(gid)).and_then(|g| {
                g.members
                    .get(&UserId::new(uid))
                    .map(|m| m.roles.iter().map(|r| r.get()).collect())
            })
        })
        .unwrap_or_default();
    let effective_multiplier =
        db::xp_ledger::effective_multiplier_for_roles(&role_multipliers, &member_role_ids);

    let next_role_reward = if is_member {
        rewards.into_iter().find(|r| r.level > level).map(|r| {
            let role_name = from_db_id(r.role_id)
                .and_then(|rid| {
                    handle.as_ref().and_then(|h| {
                        h.cache.guild(GuildId::new(gid)).and_then(|g| {
                            g.roles
                                .get(&RoleId::new(rid.get()))
                                .map(|role| role.name.to_string())
                        })
                    })
                })
                .unwrap_or_else(|| "Milestone Role".to_string());
            PortalNextRewardDto {
                level: r.level,
                role_name,
            }
        })
    } else {
        None
    };

    // 3. Tomato Game 2.0 + Goose Arsenal summary
    let tomato_stats = stats_opt.unwrap_or(TomatoStats {
        user_id: uid as i64,
        tomatoes_thrown: 0,
        tomatoes_landed: 0,
        tomatoes_dodged: 0,
        times_hit: 0,
        claimed_starter: false,
        coins: 0,
        last_daily_claim: None,
        message_count: 0,
        next_milestone: Some(25),
        daily_streak: 0,
        best_daily_streak: 0,
        lootbox_pity: 0,
        current_hit_streak: 0,
        best_hit_streak: 0,
        current_dodge_streak: 0,
        best_dodge_streak: 0,
        perfect_catches: 0,
        fastest_dodge_ms: None,
        duels_won: 0,
        duels_lost: 0,
        opted_out: false,
        basil_only: false,
        basil_given: 0,
        basil_received: 0,
        basil_buff_charges: 0,
        caprese_plated: 0,
        splatted_until: None,
    });
    let play_mode = if tomato_stats.opted_out || game_opted_out {
        "opted_out"
    } else if tomato_stats.basil_only {
        "basil_only"
    } else {
        "full"
    };
    let effective_streak = tomato_stats.effective_daily_streak(now);
    let inventory: Vec<PortalInventoryItemDto> = ALL_TOMATO_ITEMS
        .iter()
        .map(|&name| PortalInventoryItemDto {
            name: name.to_string(),
            emoji: item_emoji(name),
            quantity: inv_map
                .iter()
                .find(|item| item.item_name == name)
                .map(|item| item.quantity)
                .unwrap_or(0),
        })
        .collect();
    let goose_arsenal: Vec<PortalGooseAmmoDto> = goose_rows
        .into_iter()
        .map(|row| PortalGooseAmmoDto {
            ammo_type: row.ammo_type,
            quantity: row.quantity,
            remaining_uses: row.remaining_uses,
            expires_at: row.expires_at,
        })
        .collect();

    // 4. Community Q&A summary
    let (total_q, approved_q, pending_q, total_answers) = qa_counts;
    let recent_questions = recent_q_rows
        .into_iter()
        .map(
            |(id, title, status, answer_count, created_at)| PortalQaRecentQuestionDto {
                id,
                title,
                status,
                answer_count,
                created_at,
            },
        )
        .collect();

    // 5. Community Profile & Birthday summary
    let birthday_opted_out = owner_profile.birthday_opted_out;
    let profile = match owner_profile.profile {
        Some(p) => PortalProfileSummaryDto {
            paused: false,
            has_profile: true,
            display_name: Some(p.display_name),
            pronouns: p.pronouns,
            timezone: p.timezone,
            birthday_set: p.birthday_month.is_some() && p.birthday_day.is_some(),
            birthday_opted_out,
            bio_preview: p
                .bio
                .map(|b| crate::serde_snowflake::truncate_chars(&b, 160)),
        },
        None => PortalProfileSummaryDto {
            paused: owner_profile.paused,
            has_profile: false,
            display_name: None,
            pronouns: None,
            timezone: None,
            birthday_set: false,
            birthday_opted_out,
            bio_preview: None,
        },
    };

    // 6. Moderation History & Appeals summary (accessible even if kicked/banned!)
    let active_appeals_count = appeal_rows.iter().filter(|a| a.status == "pending").count();
    let recent_cases = cases_rows
        .iter()
        .take(5)
        .map(|c| {
            let appeal = appeal_rows.iter().find(|a| a.case_id == c.id);
            PortalAppealCaseBriefDto {
                id: c.id,
                action: c.action.clone(),
                reason: c.reason.clone(),
                created_at: c.created_at.clone(),
                appeal_status: appeal.map(|a| a.status.clone()),
                appeal_result: appeal.map(|a| a.result()),
            }
        })
        .collect();

    // 7. Supporter donation link status
    let has_supporter_link =
        donations_enabled && supporter_links.iter().any(|l| l.status == "verified");

    Ok(Json(MemberPortalOverviewResponse {
        user_id: member.user_id,
        username: member.username,
        display_name: member.display_name,
        avatar_url: member.avatar_url,
        guild_id: gid.to_string(),
        guild_name,
        is_guild_member: is_member,
        network_name: is_member.then_some(gcfg.network_name.clone()).flatten(),
        share_tomato_economy: is_member && gcfg.share_tomato_economy,
        share_privacy_preferences: is_member && gcfg.share_privacy_preferences,
        share_givebutter_supporters: is_member && gcfg.share_givebutter_supporters,
        public_leaderboard_enabled,
        xp: PortalXpSummaryDto {
            xp_opted_out,
            total_xp,
            level,
            xp_into_level,
            xp_for_next_level,
            all_time_rank,
            rank_7d,
            xp_7d,
            rank_30d,
            xp_30d,
            xp_to_next_rank,
            effective_multiplier,
            next_role_reward,
            daily_xp_14d: if xp_opted_out {
                Vec::new()
            } else {
                daily_xp_14d_raw
            },
        },
        tomato: PortalTomatoSummaryDto {
            game_opted_out: game_opted_out || tomato_stats.opted_out,
            play_mode,
            player_title: player_title(&tomato_stats),
            shared_across_network: is_member && gcfg.share_tomato_economy,
            coins: tomato_stats.coins,
            daily_streak: effective_streak,
            best_daily_streak: tomato_stats.best_daily_streak,
            tomatoes_thrown: tomato_stats.tomatoes_thrown,
            tomatoes_landed: tomato_stats.tomatoes_landed,
            tomatoes_dodged: tomato_stats.tomatoes_dodged,
            times_hit: tomato_stats.times_hit,
            perfect_catches: tomato_stats.perfect_catches,
            best_hit_streak: tomato_stats.best_hit_streak,
            fastest_dodge_ms: tomato_stats.fastest_dodge_ms,
            duels_won: tomato_stats.duels_won,
            duels_lost: tomato_stats.duels_lost,
            basil_given: tomato_stats.basil_given,
            basil_received: tomato_stats.basil_received,
            basil_buff_charges: tomato_stats.basil_buff_charges,
            caprese_plated: tomato_stats.caprese_plated,
            splatted_until,
            inventory,
            goose_arsenal,
        },
        qa: PortalQaSummaryDto {
            qa_enabled,
            qa_opted_out,
            total_questions: total_q,
            approved_questions: approved_q,
            pending_questions: pending_q,
            total_answers,
            recent_questions,
        },
        profile,
        appeals: PortalAppealsSummaryDto {
            total_appealable_cases: cases_rows.len(),
            active_appeals_count,
            recent_cases,
        },
        supporter_privacy: PortalSupporterPrivacyDto {
            donations_enabled,
            has_supporter_link,
            active_restrictions_count: restrictions.len(),
            active_restriction_labels,
            active_consents_count: consents.len(),
        },
    }))
}
