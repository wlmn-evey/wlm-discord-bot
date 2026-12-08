use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::model::guild::GuildMemberFlags;
use serenity::model::id::{GuildId, RoleId};

use crate::api::auth::AdminAuth;
use crate::bot::approval::matches_pronoun_policy;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct TestPronounRegexRequest {
    #[serde(alias = "pronoun_regex")]
    pub pattern: String,
    #[serde(default)]
    pub sample_nicknames: Vec<String>,
    #[serde(default)]
    pub dry_run_guild: bool,
    /// Optional unsaved candidate Approved Member role ID to preview coverage against.
    #[serde(default)]
    pub candidate_member_role_id: Option<String>,
    /// Optional dry-run scope: `"member_role"` (default) or `"all_non_staff"`.
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SampleRegexCheck {
    pub input: String,
    pub matches: bool,
}

#[derive(Debug, Serialize)]
pub struct TestPronounRegexResponse {
    pub valid: bool,
    pub error: Option<String>,
    pub sample_results: Vec<SampleRegexCheck>,
    pub guild_checked: usize,
    pub guild_would_fail_count: usize,
    pub sample_failing_members: Vec<String>,
    pub total_non_staff_humans: usize,
    pub holding_member_role: usize,
    pub missing_member_role: usize,
    pub grandfathered_count: usize,
}

fn empty_invalid_response(error: String) -> Json<TestPronounRegexResponse> {
    Json(TestPronounRegexResponse {
        valid: false,
        error: Some(error),
        sample_results: vec![],
        guild_checked: 0,
        guild_would_fail_count: 0,
        sample_failing_members: vec![],
        total_non_staff_humans: 0,
        holding_member_role: 0,
        missing_member_role: 0,
        grandfathered_count: 0,
    })
}

/// Pre-save safety tester for `pronoun_regex`, including live guild dry-run check.
pub async fn test_pronoun_regex(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestPronounRegexRequest>,
) -> Json<TestPronounRegexResponse> {
    let pattern = payload.pattern.trim();
    if pattern.is_empty() || pattern.len() > 256 {
        return empty_invalid_response("Pronoun pattern must be 1–256 characters.".into());
    }
    let re = match RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(_) => {
            return empty_invalid_response(
                "That pronoun pattern isn't valid. Check for unclosed parentheses or brackets."
                    .into(),
            );
        }
    };

    const MAX_SAMPLE_NICKNAME_CHARS: usize = 128;

    let samples: Vec<String> = if payload.sample_nicknames.is_empty() {
        vec![
            "Alex (they/them)".to_string(),
            "Evey (she/her)".to_string(),
            "Kai (she/her, they/them)".to_string(),
            "Riley (he/him) (they/them)".to_string(),
            "Sam (any)".to_string(),
            "Jo (none)".to_string(),
            "NoPronouns".to_string(),
        ]
    } else {
        let capped: Vec<String> = payload.sample_nicknames.into_iter().take(20).collect();
        if capped
            .iter()
            .any(|s| s.chars().count() > MAX_SAMPLE_NICKNAME_CHARS)
        {
            return empty_invalid_response(format!(
                "Each sample nickname must be {MAX_SAMPLE_NICKNAME_CHARS} characters or fewer."
            ));
        }
        capped
    };

    let sample_results: Vec<SampleRegexCheck> = samples
        .into_iter()
        .map(|s| {
            let matches = matches_pronoun_policy(&s, &re);
            SampleRegexCheck { input: s, matches }
        })
        .collect();

    let mut guild_checked = 0usize;
    let mut guild_would_fail_count = 0usize;
    let mut sample_failing_members = Vec::new();
    let mut total_non_staff_humans = 0usize;
    let mut holding_member_role = 0usize;
    let mut missing_member_role = 0usize;
    let mut grandfathered_count = 0usize;

    let scope_all_non_staff = payload
        .scope
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| s.eq_ignore_ascii_case("all_non_staff"));

    let candidate_role_override = payload
        .candidate_member_role_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| parse_snowflake(s).ok().map(|nz| nz.get()));

    if payload.dry_run_guild
        && let (Some(gid), Some(handle)) = (staff.guild_id_u64, state.discord_handle().await)
    {
        let gcfg = state.guild_config(gid).await;
        let effective_member_role = candidate_role_override
            .or(gcfg.approval_member_role_id)
            .map(RoleId::new);
        let grandfather_cutoff = gcfg
            .approval_grandfathered_before
            .as_deref()
            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&Utc));

        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            for m in guild.members.iter() {
                if m.user.bot()
                    || m.user.id == guild.owner_id
                    || m.pending()
                    || m.flags.contains(GuildMemberFlags::IS_GUEST)
                {
                    continue;
                }
                let is_staff = crate::bot::approval::is_staff_member(
                    &state.config,
                    &gcfg,
                    m.user.id.get(),
                    &m.roles,
                    guild.member_permissions(m),
                );
                if is_staff {
                    continue;
                }

                total_non_staff_humans += 1;

                let has_member_role = effective_member_role.is_some_and(|r| m.roles.contains(&r));
                if has_member_role {
                    holding_member_role += 1;
                } else {
                    missing_member_role += 1;
                }

                if let Some(cutoff) = grandfather_cutoff
                    && let Some(joined) = m.joined_at
                    && let Some(joined_dt) = DateTime::from_timestamp(joined.unix_timestamp(), 0)
                    && joined_dt <= cutoff
                {
                    grandfathered_count += 1;
                }

                let should_check = if scope_all_non_staff {
                    true
                } else {
                    has_member_role
                };
                if !should_check {
                    continue;
                }

                guild_checked += 1;
                let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
                if !effective.is_some_and(|n| matches_pronoun_policy(n, &re)) {
                    guild_would_fail_count += 1;
                    if sample_failing_members.len() < 10 {
                        sample_failing_members.push(m.display_name().to_string());
                    }
                }
            }
        }
    }

    Json(TestPronounRegexResponse {
        valid: true,
        error: None,
        sample_results,
        guild_checked,
        guild_would_fail_count,
        sample_failing_members,
        total_non_staff_humans,
        holding_member_role,
        missing_member_role,
        grandfathered_count,
    })
}
