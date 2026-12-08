use chrono::{DateTime, Duration, Utc};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const MAX_AUTOMOD_RULES_PER_GUILD: i64 = 50;
pub const MAX_PENDING_PROPOSALS_PER_GUILD: i64 = 50;
pub const MAX_PROPOSALS_LIST_LIMIT: i64 = 200;
pub const MIN_PROPOSAL_RATIONALE_CHARS: usize = 5;
pub const MAX_PROPOSAL_RATIONALE_CHARS: usize = 500;
pub const MAX_PROPOSAL_REVIEW_NOTE_CHARS: usize = 500;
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
pub const VALID_PROPOSAL_KINDS: &[&str] = &["create_rule", "promote_rule"];
pub const VALID_PROPOSAL_STATUSES: &[&str] = &["pending", "approved", "rejected", "withdrawn"];

/// Return the rollout precedence of an automod rule tier (`shadow < soft < enforce`).
pub fn tier_rank(tier: &str) -> Option<u8> {
    match tier {
        "shadow" => Some(0),
        "soft" => Some(1),
        "enforce" => Some(2),
        _ => None,
    }
}

fn check_no_nul_bytes(value: &str, label: &str) -> AutomodResult<()> {
    if value.contains('\0') {
        return Err(AutomodError::Validation(format!(
            "{label} cannot contain NUL bytes."
        )));
    }
    Ok(())
}

fn check_json_no_nul_bytes(value: &serde_json::Value, label: &str) -> AutomodResult<()> {
    match value {
        serde_json::Value::String(s) => check_no_nul_bytes(s, label),
        serde_json::Value::Array(items) => {
            for item in items {
                check_json_no_nul_bytes(item, label)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                check_no_nul_bytes(k, label)?;
                check_json_no_nul_bytes(v, label)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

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
    check_no_nul_bytes(&input.name, "Rule name")?;
    check_no_nul_bytes(&input.rule_type, "Rule type")?;
    check_no_nul_bytes(&input.pattern, "Rule pattern")?;
    check_no_nul_bytes(&input.tier, "Rule tier")?;
    check_no_nul_bytes(&input.action, "Rule action")?;
    check_no_nul_bytes(&input.track, "Rule track")?;
    check_json_no_nul_bytes(&input.config_json, "Automod rule config")?;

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

/// Validate an [`AutomodRuleInput`] using the same rules as `create_rule` (including linear-time
/// regex compilation and config key allowlisting) and return a canonical JSON object suitable for
/// storing in `automod_rule_proposals.rule_payload_json`.
pub fn validate_and_canonicalize_rule_payload(
    input: &AutomodRuleInput,
) -> AutomodResult<serde_json::Value> {
    let v = validate_rule_input(input)?;
    let config: serde_json::Value =
        serde_json::from_str(&v.cfg_str).unwrap_or_else(|_| serde_json::json!({}));
    Ok(serde_json::json!({
        "name": v.name,
        "rule_type": v.rule_type,
        "pattern": v.pattern,
        "config": config,
        "tier": v.tier,
        "action": v.action,
        "action_duration_minutes": v.duration,
        "track": v.track,
        "exempt_channel_ids": input.exempt_channel_ids,
        "exempt_role_ids": input.exempt_role_ids,
        "enabled": input.enabled,
    }))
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
    update_rule_with_tier_guard(pool, guild_id, rule_id, input, None).await
}

/// Update an automod rule, optionally requiring its current DB tier to match `required_existing_tier`
/// atomically in the SQL `WHERE` clause (prevents TOCTOU tier races when non-admin mods edit shadow rules).
pub async fn update_rule_with_tier_guard(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
    input: &AutomodRuleInput,
    required_existing_tier: Option<&str>,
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
        WHERE guild_id = $1
          AND id = $2
          AND ($14::text IS NULL OR tier = $14)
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
    .bind(required_existing_tier)
    .fetch_optional(pool)
    .await?;

    if let Some(updated) = row {
        return Ok(updated);
    }

    if required_existing_tier.is_some() && get_rule(pool, guild_id, rule_id).await?.is_some() {
        return Err(AutomodError::Conflict(format!(
            "Automod rule #{rule_id} changed tier concurrently; please refresh and retry."
        )));
    }
    Err(AutomodError::NotFound(format!(
        "Automod rule #{rule_id} was not found."
    )))
}

pub async fn delete_rule(pool: &PgPool, guild_id: u64, rule_id: i64) -> AutomodResult<bool> {
    delete_rule_with_tier_guard(pool, guild_id, rule_id, None).await
}

/// Delete an automod rule, optionally requiring its current DB tier to match `required_existing_tier`
/// atomically in the SQL `WHERE` clause (prevents TOCTOU races when non-admin mods delete shadow rules).
pub async fn delete_rule_with_tier_guard(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
    required_existing_tier: Option<&str>,
) -> AutomodResult<bool> {
    let res = sqlx::query(
        r#"
        DELETE FROM automod_rules
        WHERE guild_id = $1
          AND id = $2
          AND ($3::text IS NULL OR tier = $3)
        "#,
    )
    .bind(guild_id as i64)
    .bind(rule_id)
    .bind(required_existing_tier)
    .execute(pool)
    .await?;
    if res.rows_affected() > 0 {
        return Ok(true);
    }
    if required_existing_tier.is_some() && get_rule(pool, guild_id, rule_id).await?.is_some() {
        return Err(AutomodError::Conflict(format!(
            "Automod rule #{rule_id} changed tier concurrently and cannot be deleted without Administrator permissions."
        )));
    }
    Ok(false)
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
    promote_rule_from_tier(pool, guild_id, rule_id, &existing.tier).await
}

/// Atomically promote a rule strictly from `expected_from_tier` to its next rollout tier
/// (`shadow -> soft` or `soft -> enforce`). Fails with `Conflict` if the rule's tier changed
/// concurrently between authorization verification and the SQL update.
pub async fn promote_rule_from_tier(
    pool: &PgPool,
    guild_id: u64,
    rule_id: i64,
    expected_from_tier: &str,
) -> AutomodResult<AutomodRuleRow> {
    let next_tier = match expected_from_tier {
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
    .bind(expected_from_tier)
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

#[derive(Debug, Clone)]
pub struct RaidModeDeactivation {
    pub row: RaidModeRow,
    pub was_active: bool,
    pub previous_slowmode_seconds: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct DeactivatedRaidModeSqlRow {
    guild_id: i64,
    active: bool,
    activated_by: Option<i64>,
    activated_at: Option<String>,
    expires_at: Option<String>,
    reason: Option<String>,
    slowmode_seconds: i64,
    alert_on_join: bool,
    updated_at: String,
    previous_slowmode_seconds: i64,
}

pub async fn deactivate_raid_mode(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<RaidModeDeactivation> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let updated: Option<DeactivatedRaidModeSqlRow> = sqlx::query_as(
        r#"
        WITH prev AS (
            SELECT guild_id, slowmode_seconds
            FROM raid_mode_state
            WHERE guild_id = $1 AND active = TRUE
        )
        UPDATE raid_mode_state r
        SET active = FALSE,
            expires_at = NULL,
            slowmode_seconds = 0,
            updated_at = $2
        FROM prev
        WHERE r.guild_id = prev.guild_id
          AND r.active = TRUE
        RETURNING r.guild_id, r.active, r.activated_by, r.activated_at, r.expires_at, r.reason,
                  r.slowmode_seconds, r.alert_on_join, r.updated_at,
                  prev.slowmode_seconds AS previous_slowmode_seconds
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_optional(pool)
    .await?;

    if let Some(d) = updated {
        return Ok(RaidModeDeactivation {
            row: RaidModeRow {
                guild_id: d.guild_id,
                active: d.active,
                activated_by: d.activated_by,
                activated_at: d.activated_at,
                expires_at: d.expires_at,
                reason: d.reason,
                slowmode_seconds: d.slowmode_seconds,
                alert_on_join: d.alert_on_join,
                updated_at: d.updated_at,
            },
            was_active: true,
            previous_slowmode_seconds: d.previous_slowmode_seconds,
        });
    }

    let row = get_raid_mode(pool, guild_id).await?;
    Ok(RaidModeDeactivation {
        row,
        was_active: false,
        previous_slowmode_seconds: 0,
    })
}

/// Atomically expire an active raid mode if its `expires_at` timestamp has passed.
/// Resets `slowmode_seconds = 0` in the database while returning the prior `slowmode_seconds`
/// on the returned [`RaidModeRow`] so callers can restore channel slowmode even after a restart.
pub async fn expire_raid_mode_if_due(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<Option<RaidModeRow>> {
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expired: Option<RaidModeRow> = sqlx::query_as(
        r#"
        WITH prev AS (
            SELECT guild_id, slowmode_seconds
            FROM raid_mode_state
            WHERE guild_id = $1
              AND active = TRUE
              AND expires_at IS NOT NULL
              AND expires_at <= $2
        )
        UPDATE raid_mode_state r
        SET active = FALSE,
            expires_at = NULL,
            slowmode_seconds = 0,
            updated_at = $2
        FROM prev
        WHERE r.guild_id = prev.guild_id
          AND r.active = TRUE
          AND r.expires_at IS NOT NULL
          AND r.expires_at <= $2
        RETURNING r.guild_id, r.active, r.activated_by, r.activated_at, r.expires_at, r.reason,
                  prev.slowmode_seconds AS slowmode_seconds, r.alert_on_join, r.updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .fetch_optional(pool)
    .await?;
    Ok(expired)
}

// ── Staff Automod Rule & Promotion Proposals Queue (Decision 6B) ────────────

const PROPOSAL_ADVISORY_LOCK_NS: i32 = 0x616d_7072; // "ampr"
const RULE_ADVISORY_LOCK_NS: i32 = 0x616d_726c; // "amrl"

fn guild_advisory_lock_key(guild_id: u64) -> i32 {
    (guild_id ^ (guild_id >> 32)) as i32
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomodProposalRow {
    pub id: i64,
    pub guild_id: i64,
    pub proposal_kind: String,
    pub target_rule_id: Option<i64>,
    pub target_rule_name: Option<String>,
    pub proposed_tier: String,
    pub rule_payload_json: Option<String>,
    pub rationale: String,
    pub status: String,
    pub proposed_by: i64,
    pub proposed_by_name: String,
    pub proposed_by_role: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_by_name: Option<String>,
    pub review_note: Option<String>,
    pub enacted_rule_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub reviewed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct LockedProposalRow {
    pub id: i64,
    pub guild_id: i64,
    pub proposal_kind: String,
    pub target_rule_id: Option<i64>,
    pub proposed_tier: String,
    pub rule_payload_json: Option<String>,
    pub rationale: String,
    pub status: String,
    pub proposed_by: i64,
    pub proposed_by_name: String,
    pub proposed_by_role: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_by_name: Option<String>,
    pub review_note: Option<String>,
    pub enacted_rule_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub reviewed_at: Option<DateTime<Utc>>,
}

impl LockedProposalRow {
    fn into_proposal_row(self, target_rule_name: Option<String>) -> AutomodProposalRow {
        AutomodProposalRow {
            id: self.id,
            guild_id: self.guild_id,
            proposal_kind: self.proposal_kind,
            target_rule_id: self.target_rule_id,
            target_rule_name,
            proposed_tier: self.proposed_tier,
            rule_payload_json: self.rule_payload_json,
            rationale: self.rationale,
            status: self.status,
            proposed_by: self.proposed_by,
            proposed_by_name: self.proposed_by_name,
            proposed_by_role: self.proposed_by_role,
            reviewed_by: self.reviewed_by,
            reviewed_by_name: self.reviewed_by_name,
            review_note: self.review_note,
            enacted_rule_id: self.enacted_rule_id,
            created_at: self.created_at,
            reviewed_at: self.reviewed_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AutomodEligibleRuleRow {
    pub id: i64,
    pub name: String,
    pub rule_type: String,
    pub tier: String,
    pub action: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct CreateAutomodProposalInput {
    pub proposal_kind: String,
    pub target_rule_id: Option<i64>,
    pub proposed_tier: String,
    pub rule_payload_json: Option<serde_json::Value>,
    pub rationale: String,
    pub proposed_by: u64,
    pub proposed_by_name: String,
    pub proposed_by_role: String,
}

pub enum ProposalEnactment<'a> {
    CreateRule {
        rule_input: &'a AutomodRuleInput,
    },
    PromoteRule {
        expected_target_rule_id: i64,
        expected_action: &'a str,
    },
}

fn validate_proposal_rationale(raw: &str) -> AutomodResult<String> {
    check_no_nul_bytes(raw, "Proposal rationale")?;
    let clean = sanitize_control_chars(raw);
    let len = clean.chars().count();
    if !(MIN_PROPOSAL_RATIONALE_CHARS..=MAX_PROPOSAL_RATIONALE_CHARS).contains(&len) {
        return Err(AutomodError::Validation(format!(
            "Proposal rationale must be between {MIN_PROPOSAL_RATIONALE_CHARS} and {MAX_PROPOSAL_RATIONALE_CHARS} characters."
        )));
    }
    Ok(clean)
}

pub fn validate_proposal_review_note(raw: Option<&str>) -> AutomodResult<Option<String>> {
    let Some(note) = raw else {
        return Ok(None);
    };
    check_no_nul_bytes(note, "Review note")?;
    let clean = sanitize_control_chars(note);
    if clean.is_empty() {
        return Ok(None);
    }
    if clean.chars().count() > MAX_PROPOSAL_REVIEW_NOTE_CHARS {
        return Err(AutomodError::Validation(format!(
            "Review note cannot exceed {MAX_PROPOSAL_REVIEW_NOTE_CHARS} characters."
        )));
    }
    Ok(Some(clean))
}

fn sanitize_actor_label(raw: &str, fallback: &str, max_chars: usize) -> AutomodResult<String> {
    check_no_nul_bytes(raw, "Staff display name")?;
    let clean = sanitize_control_chars(raw);
    if clean.is_empty() {
        Ok(fallback.to_string())
    } else {
        Ok(crate::serde_snowflake::truncate_chars(&clean, max_chars))
    }
}

pub async fn list_proposals(
    pool: &PgPool,
    guild_id: u64,
    status_filter: Option<&str>,
) -> AutomodResult<Vec<AutomodProposalRow>> {
    if let Some(status) = status_filter
        && !VALID_PROPOSAL_STATUSES.contains(&status)
    {
        return Err(AutomodError::Validation(
            "Status filter must be pending, approved, rejected, withdrawn, or all.".to_string(),
        ));
    }

    let rows: Vec<AutomodProposalRow> = sqlx::query_as(
        r#"
        SELECT p.id,
               p.guild_id,
               p.proposal_kind,
               p.target_rule_id,
               r.name AS target_rule_name,
               p.proposed_tier,
               p.rule_payload_json::text AS rule_payload_json,
               p.rationale,
               p.status,
               p.proposed_by,
               p.proposed_by_name,
               p.proposed_by_role,
               p.reviewed_by,
               p.reviewed_by_name,
               p.review_note,
               p.enacted_rule_id,
               p.created_at,
               p.reviewed_at
        FROM automod_rule_proposals p
        LEFT JOIN automod_rules r
          ON r.id = p.target_rule_id AND r.guild_id = p.guild_id
        WHERE p.guild_id = $1
          AND ($2::text IS NULL OR p.status = $2)
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(status_filter)
    .bind(MAX_PROPOSALS_LIST_LIMIT)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Safe read-only rule summaries for rules eligible for promotion (`shadow` or `soft`).
/// Exposes only non-sensitive metadata so Welcome Wagon staff can propose promotions without
/// needing `ModeratorAuth` access to moderation logs or raw rule patterns.
pub async fn list_eligible_rules_for_proposals(
    pool: &PgPool,
    guild_id: u64,
) -> AutomodResult<Vec<AutomodEligibleRuleRow>> {
    let rows: Vec<AutomodEligibleRuleRow> = sqlx::query_as(
        r#"
        SELECT id, name, rule_type, tier, action, enabled
        FROM automod_rules
        WHERE guild_id = $1
          AND tier IN ('shadow', 'soft')
        ORDER BY id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn get_proposal(
    pool: &PgPool,
    guild_id: u64,
    proposal_id: i64,
) -> AutomodResult<Option<AutomodProposalRow>> {
    let row: Option<AutomodProposalRow> = sqlx::query_as(
        r#"
        SELECT p.id,
               p.guild_id,
               p.proposal_kind,
               p.target_rule_id,
               r.name AS target_rule_name,
               p.proposed_tier,
               p.rule_payload_json::text AS rule_payload_json,
               p.rationale,
               p.status,
               p.proposed_by,
               p.proposed_by_name,
               p.proposed_by_role,
               p.reviewed_by,
               p.reviewed_by_name,
               p.review_note,
               p.enacted_rule_id,
               p.created_at,
               p.reviewed_at
        FROM automod_rule_proposals p
        LEFT JOIN automod_rules r
          ON r.id = p.target_rule_id AND r.guild_id = p.guild_id
        WHERE p.guild_id = $1 AND p.id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn create_proposal(
    pool: &PgPool,
    guild_id: u64,
    input: &CreateAutomodProposalInput,
) -> AutomodResult<AutomodProposalRow> {
    check_no_nul_bytes(&input.proposal_kind, "Proposal kind")?;
    check_no_nul_bytes(&input.proposed_tier, "Proposed tier")?;
    check_no_nul_bytes(&input.proposed_by_role, "Proposer role")?;

    let proposal_kind = input.proposal_kind.trim().to_ascii_lowercase();
    if !VALID_PROPOSAL_KINDS.contains(&proposal_kind.as_str()) {
        return Err(AutomodError::Validation(
            "Proposal kind must be `create_rule` or `promote_rule`.".to_string(),
        ));
    }

    let proposed_tier = input.proposed_tier.trim().to_ascii_lowercase();
    let Some(proposed_rank) = tier_rank(&proposed_tier) else {
        return Err(AutomodError::Validation(
            "Proposed tier must be shadow, soft, or enforce.".to_string(),
        ));
    };

    let rationale = validate_proposal_rationale(&input.rationale)?;
    let proposed_by_name = sanitize_actor_label(&input.proposed_by_name, "Staff", 100)?;
    let proposed_by_role = sanitize_actor_label(&input.proposed_by_role, "staff", 32)?;

    let payload_str = match proposal_kind.as_str() {
        "create_rule" => {
            if input.target_rule_id.is_some() {
                return Err(AutomodError::Validation(
                    "target_rule_id must not be set for `create_rule` proposals.".to_string(),
                ));
            }
            let Some(ref payload_val) = input.rule_payload_json else {
                return Err(AutomodError::Validation(
                    "rule_payload is required for `create_rule` proposals.".to_string(),
                ));
            };
            check_json_no_nul_bytes(payload_val, "rule_payload")?;
            let serialized = serde_json::to_string(payload_val).map_err(|err| {
                AutomodError::Validation(format!("Invalid rule_payload JSON: {err}"))
            })?;
            Some(serialized)
        }
        "promote_rule" => {
            if input.rule_payload_json.is_some() {
                return Err(AutomodError::Validation(
                    "rule_payload must not be set for `promote_rule` proposals.".to_string(),
                ));
            }
            match input.target_rule_id {
                Some(id) if id > 0 => None,
                _ => {
                    return Err(AutomodError::Validation(
                        "A valid target_rule_id is required for `promote_rule` proposals."
                            .to_string(),
                    ));
                }
            }
        }
        _ => unreachable!(),
    };

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1::integer, $2::integer)")
        .bind(PROPOSAL_ADVISORY_LOCK_NS)
        .bind(guild_advisory_lock_key(guild_id))
        .execute(&mut *tx)
        .await?;

    let (pending_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM automod_rule_proposals WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;
    if pending_count >= MAX_PENDING_PROPOSALS_PER_GUILD {
        return Err(AutomodError::Conflict(format!(
            "This server already has the maximum of {MAX_PENDING_PROPOSALS_PER_GUILD} pending automod proposals."
        )));
    }

    let mut target_rule_name: Option<String> = None;
    if proposal_kind == "promote_rule" {
        let target_id = input.target_rule_id.unwrap_or(0);
        let existing_target: Option<(String, String)> = sqlx::query_as(
            "SELECT name, tier FROM automod_rules WHERE guild_id = $1 AND id = $2 FOR SHARE",
        )
        .bind(guild_id as i64)
        .bind(target_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((name, current_tier)) = existing_target else {
            return Err(AutomodError::NotFound(format!(
                "Automod rule #{target_id} was not found."
            )));
        };
        let current_rank = tier_rank(&current_tier).unwrap_or(u8::MAX);
        if proposed_rank <= current_rank {
            return Err(AutomodError::Validation(format!(
                "Proposed tier `{proposed_tier}` must be strictly higher than rule #{target_id}'s current tier (`{current_tier}`)."
            )));
        }
        target_rule_name = Some(name);
    }

    let inserted: LockedProposalRow = sqlx::query_as(
        r#"
        INSERT INTO automod_rule_proposals (
            guild_id, proposal_kind, target_rule_id, proposed_tier,
            rule_payload_json, rationale, status,
            proposed_by, proposed_by_name, proposed_by_role
        )
        VALUES ($1, $2, $3, $4, $5::jsonb, $6, 'pending', $7, $8, $9)
        RETURNING id, guild_id, proposal_kind, target_rule_id, proposed_tier,
                  rule_payload_json::text AS rule_payload_json, rationale, status,
                  proposed_by, proposed_by_name, proposed_by_role,
                  reviewed_by, reviewed_by_name, review_note, enacted_rule_id,
                  created_at, reviewed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&proposal_kind)
    .bind(input.target_rule_id)
    .bind(&proposed_tier)
    .bind(&payload_str)
    .bind(&rationale)
    .bind(input.proposed_by as i64)
    .bind(&proposed_by_name)
    .bind(&proposed_by_role)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(inserted.into_proposal_row(target_rule_name))
}

/// Atomically enact a pending automod proposal (`create_rule` or `promote_rule`) and mark it
/// `approved` inside a single PostgreSQL transaction.
pub async fn approve_proposal(
    pool: &PgPool,
    guild_id: u64,
    proposal_id: i64,
    reviewed_by: u64,
    reviewed_by_name: &str,
    review_note: Option<&str>,
    enactment: ProposalEnactment<'_>,
) -> AutomodResult<(AutomodProposalRow, AutomodRuleRow)> {
    let clean_reviewer = sanitize_actor_label(reviewed_by_name, "Admin", 100)?;
    let clean_note = validate_proposal_review_note(review_note)?;

    let mut tx = pool.begin().await?;
    let locked: Option<LockedProposalRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, proposal_kind, target_rule_id, proposed_tier,
               rule_payload_json::text AS rule_payload_json, rationale, status,
               proposed_by, proposed_by_name, proposed_by_role,
               reviewed_by, reviewed_by_name, review_note, enacted_rule_id,
               created_at, reviewed_at
        FROM automod_rule_proposals
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(proposal) = locked else {
        return Err(AutomodError::NotFound(format!(
            "Automod proposal #{proposal_id} was not found."
        )));
    };
    if proposal.status != "pending" {
        return Err(AutomodError::Conflict(format!(
            "Automod proposal #{proposal_id} is already `{}` and cannot be approved.",
            proposal.status
        )));
    }

    let (enacted_rule, target_rule_name) = match (proposal.proposal_kind.as_str(), enactment) {
        ("create_rule", ProposalEnactment::CreateRule { rule_input }) => {
            let v = validate_rule_input(rule_input)?;
            if v.tier != proposal.proposed_tier {
                return Err(AutomodError::Validation(
                    "Rule payload tier does not match the proposal's proposed_tier.".to_string(),
                ));
            }
            sqlx::query("SELECT pg_advisory_xact_lock($1::integer, $2::integer)")
                .bind(RULE_ADVISORY_LOCK_NS)
                .bind(guild_advisory_lock_key(guild_id))
                .execute(&mut *tx)
                .await?;
            let (count,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM automod_rules WHERE guild_id = $1")
                    .bind(guild_id as i64)
                    .fetch_one(&mut *tx)
                    .await?;
            if count >= MAX_AUTOMOD_RULES_PER_GUILD {
                return Err(AutomodError::Conflict(format!(
                    "A server can have at most {MAX_AUTOMOD_RULES_PER_GUILD} automod rules."
                )));
            }
            let rule: AutomodRuleRow = sqlx::query_as(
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
            .bind(rule_input.enabled)
            .bind(reviewed_by as i64)
            .fetch_one(&mut *tx)
            .await?;
            (rule, None)
        }
        (
            "promote_rule",
            ProposalEnactment::PromoteRule {
                expected_target_rule_id,
                expected_action,
            },
        ) => {
            if proposal.target_rule_id != Some(expected_target_rule_id) {
                return Err(AutomodError::Conflict(
                    "The target automod rule reference changed concurrently; please retry."
                        .to_string(),
                ));
            }
            let target: Option<AutomodRuleRow> = sqlx::query_as(
                r#"
                SELECT id, guild_id, name, rule_type, pattern, config_json, tier, action,
                       action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                       enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
                FROM automod_rules
                WHERE guild_id = $1 AND id = $2
                FOR UPDATE
                "#,
            )
            .bind(guild_id as i64)
            .bind(expected_target_rule_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(target) = target else {
                return Err(AutomodError::Conflict(
                    "The target automod rule no longer exists.".to_string(),
                ));
            };
            if target.action != expected_action {
                return Err(AutomodError::Conflict(
                    "The target automod rule's action changed concurrently; please review and retry."
                        .to_string(),
                ));
            }
            let proposed_rank = tier_rank(&proposal.proposed_tier).unwrap_or(0);
            let current_rank = tier_rank(&target.tier).unwrap_or(u8::MAX);
            if proposed_rank <= current_rank {
                return Err(AutomodError::Conflict(format!(
                    "Rule #{} is already at `{}` tier (at or above `{}`).",
                    target.id, target.tier, proposal.proposed_tier
                )));
            }
            let updated: AutomodRuleRow = sqlx::query_as(
                r#"
                UPDATE automod_rules
                SET tier = $3, updated_at = utc_now_iso()
                WHERE guild_id = $1 AND id = $2
                RETURNING id, guild_id, name, rule_type, pattern, config_json, tier, action,
                          action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                          enabled, hit_count, last_triggered_at, created_by, created_at, updated_at
                "#,
            )
            .bind(guild_id as i64)
            .bind(expected_target_rule_id)
            .bind(&proposal.proposed_tier)
            .fetch_one(&mut *tx)
            .await?;
            let name = updated.name.clone();
            (updated, Some(name))
        }
        _ => {
            return Err(AutomodError::Conflict(
                "Proposal kind changed concurrently; please refresh and retry.".to_string(),
            ));
        }
    };

    let updated_proposal: LockedProposalRow = sqlx::query_as(
        r#"
        UPDATE automod_rule_proposals
        SET status = 'approved',
            reviewed_by = $3,
            reviewed_by_name = $4,
            review_note = $5,
            enacted_rule_id = $6,
            reviewed_at = NOW()
        WHERE guild_id = $1 AND id = $2 AND status = 'pending'
        RETURNING id, guild_id, proposal_kind, target_rule_id, proposed_tier,
                  rule_payload_json::text AS rule_payload_json, rationale, status,
                  proposed_by, proposed_by_name, proposed_by_role,
                  reviewed_by, reviewed_by_name, review_note, enacted_rule_id,
                  created_at, reviewed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .bind(reviewed_by as i64)
    .bind(&clean_reviewer)
    .bind(&clean_note)
    .bind(enacted_rule.id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok((
        updated_proposal.into_proposal_row(target_rule_name),
        enacted_rule,
    ))
}

pub async fn reject_proposal(
    pool: &PgPool,
    guild_id: u64,
    proposal_id: i64,
    reviewed_by: u64,
    reviewed_by_name: &str,
    review_note: Option<&str>,
) -> AutomodResult<AutomodProposalRow> {
    let clean_reviewer = sanitize_actor_label(reviewed_by_name, "Admin", 100)?;
    let clean_note = validate_proposal_review_note(review_note)?;

    let mut tx = pool.begin().await?;
    let locked: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT status, target_rule_id FROM automod_rule_proposals WHERE guild_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((status, target_rule_id)) = locked else {
        return Err(AutomodError::NotFound(format!(
            "Automod proposal #{proposal_id} was not found."
        )));
    };
    if status != "pending" {
        return Err(AutomodError::Conflict(format!(
            "Automod proposal #{proposal_id} is already `{status}` and cannot be rejected."
        )));
    }

    let updated: LockedProposalRow = sqlx::query_as(
        r#"
        UPDATE automod_rule_proposals
        SET status = 'rejected',
            reviewed_by = $3,
            reviewed_by_name = $4,
            review_note = $5,
            reviewed_at = NOW()
        WHERE guild_id = $1 AND id = $2 AND status = 'pending'
        RETURNING id, guild_id, proposal_kind, target_rule_id, proposed_tier,
                  rule_payload_json::text AS rule_payload_json, rationale, status,
                  proposed_by, proposed_by_name, proposed_by_role,
                  reviewed_by, reviewed_by_name, review_note, enacted_rule_id,
                  created_at, reviewed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .bind(reviewed_by as i64)
    .bind(&clean_reviewer)
    .bind(&clean_note)
    .fetch_one(&mut *tx)
    .await?;

    let target_rule_name = match target_rule_id {
        Some(tid) => {
            sqlx::query_scalar::<_, String>(
                "SELECT name FROM automod_rules WHERE guild_id = $1 AND id = $2",
            )
            .bind(guild_id as i64)
            .bind(tid)
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };

    tx.commit().await?;
    Ok(updated.into_proposal_row(target_rule_name))
}

pub async fn withdraw_proposal(
    pool: &PgPool,
    guild_id: u64,
    proposal_id: i64,
) -> AutomodResult<AutomodProposalRow> {
    let mut tx = pool.begin().await?;
    let locked: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT status, target_rule_id FROM automod_rule_proposals WHERE guild_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((status, target_rule_id)) = locked else {
        return Err(AutomodError::NotFound(format!(
            "Automod proposal #{proposal_id} was not found."
        )));
    };
    if status != "pending" {
        return Err(AutomodError::Conflict(format!(
            "Automod proposal #{proposal_id} is already `{status}` and cannot be withdrawn."
        )));
    }

    let updated: LockedProposalRow = sqlx::query_as(
        r#"
        UPDATE automod_rule_proposals
        SET status = 'withdrawn',
            reviewed_at = NOW()
        WHERE guild_id = $1 AND id = $2 AND status = 'pending'
        RETURNING id, guild_id, proposal_kind, target_rule_id, proposed_tier,
                  rule_payload_json::text AS rule_payload_json, rationale, status,
                  proposed_by, proposed_by_name, proposed_by_role,
                  reviewed_by, reviewed_by_name, review_note, enacted_rule_id,
                  created_at, reviewed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(proposal_id)
    .fetch_one(&mut *tx)
    .await?;

    let target_rule_name = match target_rule_id {
        Some(tid) => {
            sqlx::query_scalar::<_, String>(
                "SELECT name FROM automod_rules WHERE guild_id = $1 AND id = $2",
            )
            .bind(guild_id as i64)
            .bind(tid)
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };

    tx.commit().await?;
    Ok(updated.into_proposal_row(target_rule_name))
}
