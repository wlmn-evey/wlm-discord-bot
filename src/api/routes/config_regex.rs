use axum::Json;
use axum::extract::State;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId};

use crate::api::auth::AdminAuth;
use crate::bot::approval::matches_pronoun_policy;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct TestPronounRegexRequest {
    pub pattern: String,
    #[serde(default)]
    pub sample_nicknames: Vec<String>,
    #[serde(default)]
    pub dry_run_guild: bool,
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
}

/// Pre-save safety tester for `pronoun_regex`, including live guild dry-run check.
pub async fn test_pronoun_regex(
    _auth: AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestPronounRegexRequest>,
) -> Json<TestPronounRegexResponse> {
    let pattern = payload.pattern.trim();
    if pattern.is_empty() || pattern.len() > 256 {
        return Json(TestPronounRegexResponse {
            valid: false,
            error: Some("Pronoun pattern must be 1–256 characters.".into()),
            sample_results: vec![],
            guild_checked: 0,
            guild_would_fail_count: 0,
            sample_failing_members: vec![],
        });
    }
    let re = match RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(_) => {
            return Json(TestPronounRegexResponse {
                valid: false,
                error: Some(
                    "That pronoun pattern isn't valid. Check for unclosed parentheses or brackets."
                        .into(),
                ),
                sample_results: vec![],
                guild_checked: 0,
                guild_would_fail_count: 0,
                sample_failing_members: vec![],
            });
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
            return Json(TestPronounRegexResponse {
                valid: false,
                error: Some(format!(
                    "Each sample nickname must be {MAX_SAMPLE_NICKNAME_CHARS} characters or fewer."
                )),
                sample_results: vec![],
                guild_checked: 0,
                guild_would_fail_count: 0,
                sample_failing_members: vec![],
            });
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

    if payload.dry_run_guild
        && let (Some(gid), Some(member_role_id), Some(handle)) = (
            state.config.guild_id,
            state.config.approval_member_role_id,
            state.discord_handle().await,
        )
    {
        let member_role = RoleId::new(member_role_id);
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            for m in guild.members.iter() {
                if m.user.bot() || m.user.id == guild.owner_id || !m.roles.contains(&member_role) {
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
    })
}
