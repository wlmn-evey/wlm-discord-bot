use chrono::{DateTime, Duration, Utc};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const MAX_AUTOMOD_RULES_PER_GUILD: i64 = 50;
pub const MAX_REGEX_PATTERN_LEN: usize = 200;
pub const MAX_ESCALATION_TIERS_PER_TRACK: i64 = 20;
pub const CONTENT_DECAY_WINDOW_DAYS: i64 = 90;
pub const CONDUCT_DECAY_WINDOW_DAYS: i64 = 180;
pub const FULL_WEIGHT_DAYS: i64 = 30;
pub const MIN_RAID_MODE_MINUTES: i64 = 5;
pub const MAX_RAID_MODE_MINUTES: i64 = 360;

pub const VALID_RULE_TYPES: &[&str] = &[
    "keyword",
    "regex",
    "spam_rate",
    "mention_limit",
    "link_filter",
];
pub const VALID_TIERS: &[&str] = &["shadow", "soft", "enforce"];
pub const VALID_ACTIONS: &[&str] = &["warn", "timeout", "kick", "ban"];
pub const VALID_TRACKS: &[&str] = &["content", "conduct"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomodError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    Database(String),
}

impl std::fmt::Display for AutomodError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Database(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for AutomodError {}

impl From<sqlx::Error> for AutomodError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type AutomodResult<T> = Result<T, AutomodError>;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AutomodRuleRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub rule_type: String,
    pub pattern: String,
    pub config_json: String,
    pub tier: String,
    pub action: String,
    pub action_duration_minutes: Option<i64>,
    pub track: String,
    pub exempt_channel_ids: String,
    pub exempt_role_ids: String,
    pub enabled: bool,
    pub hit_count: i64,
    pub last_triggered_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub created_by: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl AutomodRuleRow {
    pub fn parsed_exempt_channels(&self) -> Vec<u64> {
        serde_json::from_str::<Vec<String>>(&self.exempt_channel_ids)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect()
    }

    pub fn parsed_exempt_roles(&self) -> Vec<u64> {
        serde_json::from_str::<Vec<String>>(&self.exempt_role_ids)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect()
    }

    pub fn parsed_config(&self) -> serde_json::Value {
        serde_json::from_str(&self.config_json).unwrap_or_else(|_| serde_json::json!({}))
    }
}

#[derive(Debug, Clone)]
pub struct AutomodRuleInput {
    pub name: String,
    pub rule_type: String,
    pub pattern: String,
    pub config_json: serde_json::Value,
    pub tier: String,
    pub action: String,
    pub action_duration_minutes: Option<i64>,
    pub track: String,
    pub exempt_channel_ids: Vec<String>,
    pub exempt_role_ids: Vec<String>,
    pub enabled: bool,
}

/// Compile a guild automod regex with safe memory/DFA limits (linear-time Rust `regex` engine).
pub fn compile_safe_automod_regex(pattern: &str) -> Result<regex::Regex, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err("Regex pattern cannot be empty.".to_string());
    }
    if trimmed.chars().count() > MAX_REGEX_PATTERN_LEN {
        return Err(format!(
            "Regex pattern cannot exceed {MAX_REGEX_PATTERN_LEN} characters."
        ));
    }
    RegexBuilder::new(trimmed)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .map_err(|err| format!("Invalid regular expression: {err}"))
}

struct ValidatedRuleInput {
    name: String,
    rule_type: String,
    pattern: String,
    cfg_str: String,
    tier: String,
    action: String,
    duration: Option<i64>,
    track: String,
    exempt_ch: String,
    exempt_roles: String,
}

pub const MAX_AUTOMOD_CONFIG_BYTES: usize = 2_048;
pub const MAX_AUTOMOD_EXEMPT_IDS: usize = 100;

fn sanitize_rule_config(
    rule_type: &str,
    raw: &serde_json::Value,
) -> AutomodResult<serde_json::Value> {
    let obj = match raw {
        serde_json::Value::Null => None,
        serde_json::Value::Object(map) => Some(map),
        _ => {
            return Err(AutomodError::Validation(
                "Automod rule config must be a JSON object.".to_string(),
            ));
        }
    };
    let raw_bytes = serde_json::to_string(raw).map(|s| s.len()).unwrap_or(0);
    if raw_bytes > MAX_AUTOMOD_CONFIG_BYTES {
        return Err(AutomodError::Validation(format!(
            "Automod rule config cannot exceed {MAX_AUTOMOD_CONFIG_BYTES} bytes."
        )));
    }

    let allowed_keys: &[&str] = match rule_type {
        "link_filter" => &["mode"],
        "spam_rate" => &["max_messages", "window_seconds"],
        "mention_limit" => &["max_mentions"],
        _ => &[],
    };

    let mut clean = serde_json::Map::new();
    if let Some(map) = obj {
        for (k, v) in map {
            if !allowed_keys.contains(&k.as_str()) {
                return Err(AutomodError::Validation(format!(
                    "Unsupported config key `{k}` for `{rule_type}` automod rule."
                )));
            }
            clean.insert(k.clone(), v.clone());
        }
    }

    Ok(serde_json::Value::Object(clean))
}

fn validate_rule_input(input: &AutomodRuleInput) -> AutomodResult<ValidatedRuleInput> {
    let name = sanitize_control_chars(&input.name);
    let name_len = name.chars().count();
    if !(2..=80).contains(&name_len) {
        return Err(AutomodError::Validation(
            "Rule name must be between 2 and 80 characters.".to_string(),
        ));
    }

    let rule_type = input.rule_type.trim().to_ascii_lowercase();
    if !VALID_RULE_TYPES.contains(&rule_type.as_str()) {
        return Err(AutomodError::Validation(
            "Rule type must be keyword, regex, spam_rate, mention_limit, or link_filter."
                .to_string(),
        ));
    }

    let tier = input.tier.trim().to_ascii_lowercase();
    if !VALID_TIERS.contains(&tier.as_str()) {
        return Err(AutomodError::Validation(
            "Rule tier must be shadow, soft, or enforce.".to_string(),
        ));
    }

    let action = input.action.trim().to_ascii_lowercase();
    if !VALID_ACTIONS.contains(&action.as_str()) {
        return Err(AutomodError::Validation(
            "Rule action must be warn, timeout, kick, or ban.".to_string(),
        ));
    }

    let track = input.track.trim().to_ascii_lowercase();
    if !VALID_TRACKS.contains(&track.as_str()) {
        return Err(AutomodError::Validation(
            "Rule track must be content or conduct.".to_string(),
        ));
    }

    if input.exempt_channel_ids.len() > MAX_AUTOMOD_EXEMPT_IDS
        || input.exempt_role_ids.len() > MAX_AUTOMOD_EXEMPT_IDS
    {
        return Err(AutomodError::Validation(format!(
            "Automod rules can list at most {MAX_AUTOMOD_EXEMPT_IDS} exempt channels or roles."
        )));
    }

    let clean_cfg = sanitize_rule_config(&rule_type, &input.config_json)?;

    let pattern = input.pattern.trim().to_string();
    match rule_type.as_str() {
        "keyword" => {
            let terms: Vec<&str> = pattern
                .split([',', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if terms.is_empty() || pattern.chars().count() > 1_000 {
                return Err(AutomodError::Validation(
                    "Keyword rules require at least one keyword/phrase (max 1,000 chars total)."
                        .to_string(),
                ));
            }
        }
        "regex" => {
            compile_safe_automod_regex(&pattern).map_err(AutomodError::Validation)?;
        }
        "link_filter" => {
            let domains: Vec<&str> = pattern
                .split([',', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if domains.is_empty() || pattern.chars().count() > 1_000 {
                return Err(AutomodError::Validation(
                    "Link filter rules require at least one domain (max 1,000 chars total)."
                        .to_string(),
                ));
            }
            let mode = clean_cfg
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("blocklist");
            if !matches!(mode, "blocklist" | "allowlist") {
                return Err(AutomodError::Validation(
                    "Link filter mode must be `blocklist` or `allowlist`.".to_string(),
                ));
            }
        }
        "spam_rate" => {
            let max_msgs = clean_cfg
                .get("max_messages")
                .and_then(|v| v.as_i64())
                .unwrap_or(5);
            let window_secs = clean_cfg
                .get("window_seconds")
                .and_then(|v| v.as_i64())
                .unwrap_or(10);
            if !(2..=50).contains(&max_msgs) || !(2..=300).contains(&window_secs) {
                return Err(AutomodError::Validation(
                    "Spam rate requires max_messages (2–50) and window_seconds (2–300)."
                        .to_string(),
                ));
            }
        }
        "mention_limit" => {
            let max_mentions = clean_cfg
                .get("max_mentions")
                .and_then(|v| v.as_i64())
                .unwrap_or(5);
            if !(1..=50).contains(&max_mentions) {
                return Err(AutomodError::Validation(
                    "Mention limit requires max_mentions between 1 and 50.".to_string(),
                ));
            }
        }
        _ => {}
    }

    let duration = match input.action_duration_minutes {
        Some(m) if !(1..=40_320).contains(&m) => {
            return Err(AutomodError::Validation(
                "Action duration must be between 1 and 40,320 minutes (28 days).".to_string(),
            ));
        }
        other => other,
    };

    let cfg_str = serde_json::to_string(&clean_cfg).unwrap_or_else(|_| "{}".to_string());
    if cfg_str.len() > MAX_AUTOMOD_CONFIG_BYTES {
        return Err(AutomodError::Validation(format!(
            "Automod rule config cannot exceed {MAX_AUTOMOD_CONFIG_BYTES} bytes."
        )));
    }
    let exempt_ch =
        serde_json::to_string(&input.exempt_channel_ids).unwrap_or_else(|_| "[]".to_string());
    let exempt_roles =
        serde_json::to_string(&input.exempt_role_ids).unwrap_or_else(|_| "[]".to_string());

    Ok(ValidatedRuleInput {
        name,
        rule_type,
        pattern,
        cfg_str,
        tier,
        action,
        duration,
        track,
        exempt_ch,
        exempt_roles,
    })
}

pub async fn list_rules(pool: &PgPool, guild_id: u64) -> AutomodResult<Vec<AutomodRuleRow>> {
    let rows: Vec<AutomodRuleRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, name, rule_type, pattern, config_json, tier, action,
               action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
               enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        FROM automod_rules
        WHERE guild_id = $1
        ORDER BY id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn list_enabled_rules(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<Vec<AutomodRuleRow>> {
    let rows: Vec<AutomodRuleRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, name, rule_type, pattern, config_json, tier, action,
               action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
               enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        FROM automod_rules
        WHERE guild_id = $1 AND enabled = TRUE
        ORDER BY CASE tier WHEN 'enforce' THEN 0 WHEN 'soft' THEN 1 ELSE 2 END, id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn get_rule(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
) -> AutomodResult<Option<AutomodRuleRow>> {
    let row: Option<AutomodRuleRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, name, rule_type, pattern, config_json, tier, action,
               action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
               enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        FROM automod_rules
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(rule_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn create_rule(
    pool: &PgPool,
    guild_id: u64,
    created_by: u64,
    input: &AutomodRuleInput,
) -> AutomodResult<AutomodRuleRow> {
    let v = validate_rule_input(input)?;
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM automod_rules WHERE guild_id = $1")
        .bind(guild_id as i64)
        .fetch_one(pool)
        .await?;
    if count >= MAX_AUTOMOD_RULES_PER_GUILD {
        return Err(AutomodError::Conflict(format!(
            "A server can have at most {MAX_AUTOMOD_RULES_PER_GUILD} automod rules."
        )));
    }

    let row: AutomodRuleRow = sqlx::query_as(
        r#"
        INSERT INTO automod_rules (
            guild_id, name, rule_type, pattern, config_json, tier, action,
            action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
            enabled, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        RETURNING id, guild_id, name, rule_type, pattern, config_json, tier, action,
                  action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                  enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&v.name)
    .bind(&v.rule_type)
    .bind(&v.pattern)
    .bind(&v.cfg_str)
    .bind(&v.tier)
    .bind(&v.action)
    .bind(v.duration)
    .bind(&v.track)
    .bind(&v.exempt_ch)
    .bind(&v.exempt_roles)
    .bind(input.enabled)
    .bind(created_by as i64)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn update_rule(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
    input: &AutomodRuleInput,
) -> AutomodResult<AutomodRuleRow> {
    let v = validate_rule_input(input)?;
    let row: Option<AutomodRuleRow> = sqlx::query_as(
        r#"
        UPDATE automod_rules
        SET name = $3,
            rule_type = $4,
            pattern = $5,
            config_json = $6,
            tier = $7,
            action = $8,
            action_duration_minutes = $9,
            track = $10,
            exempt_channel_ids = $11,
            exempt_role_ids = $12,
            enabled = $13,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING id, guild_id, name, rule_type, pattern, config_json, tier, action,
                  action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                  enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(rule_id)
    .bind(&v.name)
    .bind(&v.rule_type)
    .bind(&v.pattern)
    .bind(&v.cfg_str)
    .bind(&v.tier)
    .bind(&v.action)
    .bind(v.duration)
    .bind(&v.track)
    .bind(&v.exempt_ch)
    .bind(&v.exempt_roles)
    .bind(input.enabled)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| AutomodError::NotFound(format!("Automod rule #{rule_id} was not found.")))
}

pub async fn delete_rule(pool: &PgPool, guild_id: u64, rule_id: i64) -> AutomodResult<bool> {
    let res = sqlx::query("DELETE FROM automod_rules WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(rule_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Promote a rule through staged rollout: `shadow -> soft -> enforce`.
/// Enforces an atomic `WHERE tier = $prev` guard so concurrent edits cannot downgrade or double-promote.
pub async fn promote_rule(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
) -> AutomodResult<AutomodRuleRow> {
    let existing = get_rule(pool, guild_id, rule_id)
        .await?
        .ok_or_else(|| AutomodError::NotFound(format!("Automod rule #{rule_id} was not found.")))?;
    let next_tier = match existing.tier.as_str() {
        "shadow" => "soft",
        "soft" => "enforce",
        _ => {
            return Err(AutomodError::Conflict(
                "This rule is already at the highest tier (`enforce`).".to_string(),
            ));
        }
    };

    let row: Option<AutomodRuleRow> = sqlx::query_as(
        r#"
        UPDATE automod_rules
        SET tier = $3, updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2 AND tier = $4
        RETURNING id, guild_id, name, rule_type, pattern, config_json, tier, action,
                  action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                  enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(rule_id)
    .bind(next_tier)
    .bind(&existing.tier)
    .fetch_optional(pool)
    .await?;
    row.ok_or_else(|| {
        AutomodError::Conflict(format!(
            "Automod rule #{rule_id} changed concurrently before promotion completed; please retry."
        ))
    })
}

pub async fn record_rule_hit(pool: &PgPool, rule_id: i64) -> AutomodResult<()> {
    sqlx::query(
        "UPDATE automod_rules SET hit_count = hit_count + 1, last_triggered_at = utc_now_iso() WHERE id = $1",
    )
    .bind(rule_id)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Advisory Escalation Ladder ──────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct EscalationTierRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub track: String,
    pub tier_order: i64,
    pub severity_threshold: f64,
    pub recommended_action: String,
    pub duration_minutes: Option<i64>,
    pub label: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct EscalationTierInput {
    pub track: String,
    pub tier_order: i64,
    pub severity_threshold: f64,
    pub recommended_action: String,
    pub duration_minutes: Option<i64>,
    pub label: String,
}

fn validate_escalation_input(
    input: &EscalationTierInput,
) -> AutomodResult<(String, i64, f64, String, Option<i64>, String)> {
    let track = input.track.trim().to_ascii_lowercase();
    if !VALID_TRACKS.contains(&track.as_str()) {
        return Err(AutomodError::Validation(
            "Track must be `content` or `conduct`.".to_string(),
        ));
    }
    if !(1..=50).contains(&input.tier_order) {
        return Err(AutomodError::Validation(
            "Tier order must be between 1 and 50.".to_string(),
        ));
    }
    if !input.severity_threshold.is_finite()
        || input.severity_threshold <= 0.0
        || input.severity_threshold > 1000.0
    {
        return Err(AutomodError::Validation(
            "Severity threshold must be between 0.5 and 1000.".to_string(),
        ));
    }
    let action = input.recommended_action.trim().to_ascii_lowercase();
    if !VALID_ACTIONS.contains(&action.as_str()) {
        return Err(AutomodError::Validation(
            "Recommended action must be warn, timeout, kick, or ban.".to_string(),
        ));
    }
    let dur = match input.duration_minutes {
        Some(m) if !(1..=525_600).contains(&m) => {
            return Err(AutomodError::Validation(
                "Duration minutes must be between 1 and 525,600.".to_string(),
            ));
        }
        other => other,
    };
    let label = sanitize_control_chars(&input.label);
    if label.is_empty() || label.chars().count() > 80 {
        return Err(AutomodError::Validation(
            "Tier label must be between 1 and 80 characters.".to_string(),
        ));
    }
    Ok((
        track,
        input.tier_order,
        input.severity_threshold,
        action,
        dur,
        label,
    ))
}

pub async fn list_escalation_tiers(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<Vec<EscalationTierRow>> {
    let rows: Vec<EscalationTierRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, track, tier_order, severity_threshold, recommended_action,
               duration_minutes, label, created_at, updated_at
        FROM escalation_tiers
        WHERE guild_id = $1
        ORDER BY track ASC, tier_order ASC, severity_threshold ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn create_escalation_tier(
    pool: &PgPool,
    guild_id: u64,
    input: &EscalationTierInput,
) -> AutomodResult<EscalationTierRow> {
    let (track, tier_order, threshold, action, dur, label) = validate_escalation_input(input)?;
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM escalation_tiers WHERE guild_id = $1 AND track = $2")
            .bind(guild_id as i64)
            .bind(&track)
            .fetch_one(pool)
            .await?;
    if count >= MAX_ESCALATION_TIERS_PER_TRACK {
        return Err(AutomodError::Conflict(format!(
            "At most {MAX_ESCALATION_TIERS_PER_TRACK} tiers are allowed per track."
        )));
    }

    let res: Result<EscalationTierRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO escalation_tiers (
            guild_id, track, tier_order, severity_threshold, recommended_action, duration_minutes, label
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, guild_id, track, tier_order, severity_threshold, recommended_action,
                  duration_minutes, label, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&track)
    .bind(tier_order)
    .bind(threshold)
    .bind(&action)
    .bind(dur)
    .bind(&label)
    .fetch_one(pool)
    .await;

    match res {
        Ok(row) => Ok(row),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            Err(AutomodError::Conflict(format!(
                "Tier order {tier_order} already exists on the `{track}` track."
            )))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn update_escalation_tier(
    pool: &PgPool,
    guild_id: u64,
    tier_id: i64,
    input: &EscalationTierInput,
) -> AutomodResult<EscalationTierRow> {
    let (track, tier_order, threshold, action, dur, label) = validate_escalation_input(input)?;
    let res: Result<Option<EscalationTierRow>, sqlx::Error> = sqlx::query_as(
        r#"
        UPDATE escalation_tiers
        SET track = $3,
            tier_order = $4,
            severity_threshold = $5,
            recommended_action = $6,
            duration_minutes = $7,
            label = $8,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING id, guild_id, track, tier_order, severity_threshold, recommended_action,
                  duration_minutes, label, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(tier_id)
    .bind(&track)
    .bind(tier_order)
    .bind(threshold)
    .bind(&action)
    .bind(dur)
    .bind(&label)
    .fetch_optional(pool)
    .await;

    match res {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(AutomodError::NotFound(format!(
            "Escalation tier #{tier_id} was not found."
        ))),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            Err(AutomodError::Conflict(format!(
                "Tier order {tier_order} already exists on the `{track}` track."
            )))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn delete_escalation_tier(
    pool: &PgPool,
    guild_id: u64,
    tier_id: i64,
) -> AutomodResult<bool> {
    let res = sqlx::query("DELETE FROM escalation_tiers WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(tier_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

#[derive(Debug, Clone, Serialize)]
pub struct EscalationTrackPreview {
    pub track: String,
    pub window_days: i64,
    pub score: f64,
    pub infraction_count: i64,
    pub matched_tier: Option<EscalationTierRow>,
    pub next_tier: Option<EscalationTierRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberEscalationSummary {
    pub user_id: String,
    pub content: EscalationTrackPreview,
    pub conduct: EscalationTrackPreview,
}

/// Time-decay multiplier: 0–30 days = 100%, 30–horizon = 50%, >horizon = 0%.
pub fn decay_multiplier_for_age_days(age_days: i64, horizon_days: i64) -> f64 {
    if age_days <= FULL_WEIGHT_DAYS {
        1.0
    } else if age_days <= horizon_days {
        0.5
    } else {
        0.0
    }
}

/// Compute a member's non-overriding advisory escalation preview for a track (`content` 90d or `conduct` 180d).
/// Voided cases are always excluded.
pub async fn compute_escalation_preview(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    track: &str,
) -> AutomodResult<EscalationTrackPreview> {
    let clean_track = if track == "content" {
        "content"
    } else {
        "conduct"
    };
    let horizon_days = if clean_track == "content" {
        CONTENT_DECAY_WINDOW_DAYS
    } else {
        CONDUCT_DECAY_WINDOW_DAYS
    };
    let now = Utc::now();
    let cutoff = (now - Duration::days(horizon_days))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let infractions: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT severity_weight, created_at
        FROM moderation_logs
        WHERE guild_id = $1
          AND target_user_id = $2
          AND track = $3
          AND voided_at IS NULL
          AND severity_weight > 0
          AND created_at >= $4
        ORDER BY created_at DESC
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(clean_track)
    .bind(&cutoff)
    .fetch_all(pool)
    .await?;

    let mut score = 0.0_f64;
    let mut infraction_count = 0_i64;
    for (weight, created_at) in infractions {
        let age_days = DateTime::parse_from_rfc3339(&created_at)
            .map(|dt| {
                now.signed_duration_since(dt.with_timezone(&Utc))
                    .num_days()
                    .max(0)
            })
            .unwrap_or(0);
        let mult = decay_multiplier_for_age_days(age_days, horizon_days);
        if mult > 0.0 {
            score += (weight as f64) * mult;
            infraction_count += 1;
        }
    }
    score = (score * 100.0).round() / 100.0;

    let tiers: Vec<EscalationTierRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, track, tier_order, severity_threshold, recommended_action,
               duration_minutes, label, created_at, updated_at
        FROM escalation_tiers
        WHERE guild_id = $1 AND track = $2
        ORDER BY severity_threshold ASC, tier_order ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_track)
    .fetch_all(pool)
    .await?;

    let mut matched_tier = None;
    let mut next_tier = None;
    for t in tiers {
        if score >= t.severity_threshold {
            matched_tier = Some(t);
        } else if next_tier.is_none() {
            next_tier = Some(t);
            break;
        }
    }

    Ok(EscalationTrackPreview {
        track: clean_track.to_string(),
        window_days: horizon_days,
        score,
        infraction_count,
        matched_tier,
        next_tier,
    })
}

pub async fn compute_member_escalation_summary(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> AutomodResult<MemberEscalationSummary> {
    let content = compute_escalation_preview(pool, guild_id, user_id, "content").await?;
    let conduct = compute_escalation_preview(pool, guild_id, user_id, "conduct").await?;
    Ok(MemberEscalationSummary {
        user_id: user_id.to_string(),
        content,
        conduct,
    })
}

// ── Raid Mode State ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RaidModeRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub active: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub activated_by: Option<i64>,
    pub activated_at: Option<String>,
    pub expires_at: Option<String>,
    pub reason: Option<String>,
    pub slowmode_seconds: i64,
    pub alert_on_join: bool,
    pub updated_at: String,
}

impl RaidModeRow {
    pub fn inactive_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            active: false,
            activated_by: None,
            activated_at: None,
            expires_at: None,
            reason: None,
            slowmode_seconds: 0,
            alert_on_join: true,
            updated_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }
}

pub async fn get_raid_mode(pool: &PgPool, guild_id: u64) -> AutomodResult<RaidModeRow> {
    let row: Option<RaidModeRow> = sqlx::query_as(
        r#"
        SELECT guild_id, active, activated_by, activated_at, expires_at, reason,
               slowmode_seconds, alert_on_join, updated_at
        FROM raid_mode_state
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.unwrap_or_else(|| RaidModeRow::inactive_for(guild_id)))
}

pub async fn activate_raid_mode(
    pool: &PgPool,
    guild_id: u64,
    actor_id: u64,
    duration_minutes: i64,
    reason: Option<&str>,
    slowmode_seconds: i64,
    alert_on_join: bool,
) -> AutomodResult<RaidModeRow> {
    if !(MIN_RAID_MODE_MINUTES..=MAX_RAID_MODE_MINUTES).contains(&duration_minutes) {
        return Err(AutomodError::Validation(format!(
            "Raid mode duration must be between {MIN_RAID_MODE_MINUTES} and {MAX_RAID_MODE_MINUTES} minutes."
        )));
    }
    if !(0..=21_600).contains(&slowmode_seconds) {
        return Err(AutomodError::Validation(
            "Slowmode seconds must be between 0 and 21,600 (6 hours).".to_string(),
        ));
    }
    let clean_reason = reason
        .map(sanitize_control_chars)
        .filter(|s| !s.is_empty())
        .map(|s| crate::serde_snowflake::truncate_chars(&s, 300))
        .unwrap_or_else(|| "Emergency raid protection activated".to_string());

    let now = Utc::now();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expires_iso = (now + Duration::minutes(duration_minutes))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let row: RaidModeRow = sqlx::query_as(
        r#"
        INSERT INTO raid_mode_state (
            guild_id, active, activated_by, activated_at, expires_at, reason,
            slowmode_seconds, alert_on_join, updated_at
        )
        VALUES ($1, TRUE, $2, $3, $4, $5, $6, $7, $3)
        ON CONFLICT (guild_id) DO UPDATE SET
            active = TRUE,
            activated_by = EXCLUDED.activated_by,
            activated_at = EXCLUDED.activated_at,
            expires_at = EXCLUDED.expires_at,
            reason = EXCLUDED.reason,
            slowmode_seconds = EXCLUDED.slowmode_seconds,
            alert_on_join = EXCLUDED.alert_on_join,
            updated_at = EXCLUDED.updated_at
        RETURNING guild_id, active, activated_by, activated_at, expires_at, reason,
                  slowmode_seconds, alert_on_join, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(actor_id as i64)
    .bind(&now_iso)
    .bind(&expires_iso)
    .bind(&clean_reason)
    .bind(slowmode_seconds)
    .bind(alert_on_join)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn deactivate_raid_mode(pool: &PgPool, guild_id: u64) -> AutomodResult<RaidModeRow> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let row: RaidModeRow = sqlx::query_as(
        r#"
        INSERT INTO raid_mode_state (guild_id, active, updated_at)
        VALUES ($1, FALSE, $2)
        ON CONFLICT (guild_id) DO UPDATE SET
            active = FALSE,
            expires_at = NULL,
            updated_at = EXCLUDED.updated_at
        RETURNING guild_id, active, activated_by, activated_at, expires_at, reason,
                  slowmode_seconds, alert_on_join, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Atomically expire an active raid mode if its `expires_at` timestamp has passed.
pub async fn expire_raid_mode_if_due(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<Option<RaidModeRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expired: Option<RaidModeRow> = sqlx::query_as(
        r#"
        UPDATE raid_mode_state
        SET active = FALSE,
            updated_at = $2
        WHERE guild_id = $1
          AND active = TRUE
          AND expires_at IS NOT NULL
          AND expires_at <= $2
        RETURNING guild_id, active, activated_by, activated_at, expires_at, reason,
                  slowmode_seconds, alert_on_join, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_optional(pool)
    .await?;
    Ok(expired)
}
