//! Portable per-guild JSON configuration export, dry-run diff preview, and transactional import.
//!
//! Format: `wlm-guild-config-v1`.
//! Strictly excludes ALL secrets, sessions, webhooks, API keys, member PII (including
//! `flag_notify_user_ids` and `created_by` actor snowflakes), runtime rehearsal state, and
//! user-generated records. Never mutates Discord channels, roles, or messages directly.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serenity::model::channel::ChannelType;
use serenity::model::id::GuildId;
use serenity::model::permissions::Permissions;
use sqlx::{Postgres, Transaction};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, StaffSession};
use crate::api::routes::audit_log::staff_audit_entry;
use crate::api::routes::internal_db_error;
use crate::api::routes::public_leaderboard::invalidate_public_leaderboard_cache_for_guild;
use crate::bot::approval::is_restricted_role;
use crate::bot::approval::self_roles::{
    SelfAssignableRoleCheckInput, resolve_reserved_extra_roles, validate_self_assignable_role_attrs,
};
use crate::bot::levels::validate_level_reward_role_attrs;
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::announcements::{BIRTHDAY_TEMPLATE_MAX_LEN, DEFAULT_BIRTHDAY_TEMPLATE};
use crate::db::ask_mod::WELCOME_MSG_MAX_LEN;
use crate::db::automod::{
    AutomodRuleInput, MAX_AUTOMOD_RULES_PER_GUILD, MAX_ESCALATION_TIERS_PER_TRACK, VALID_ACTIONS,
    VALID_TRACKS, validate_and_canonicalize_rule_payload,
};
use crate::db::flag_abuse::SafetyFlagSettingsInput;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::levels::MAX_ACHIEVABLE_LEVEL;
use crate::db::onboarding::census::{
    DEFAULT_CENSUS_INTRO, MAX_CENSUS_CATEGORIES_PER_GUILD, MAX_CENSUS_OPTIONS_PER_CATEGORY,
};
use crate::db::onboarding::self_roles::{
    MAX_SELF_ROLE_GROUPS_PER_GUILD, MAX_SELF_ROLE_OPTIONS_PER_GROUP,
};
use crate::db::privacy::sanitize_control_chars;
use crate::db::xp_ledger::{MAX_MULTIPLIER, MAX_SOURCE_DAILY_CAP, MIN_MULTIPLIER};
use crate::serde_snowflake::{from_db_id, parse_snowflake, truncate_chars};
use crate::state::AppState;

pub const PORTABLE_CONFIG_FORMAT: &str = "wlm-guild-config-v1";
const MAX_SNOWFLAKE_LIST: usize = 200;
const MAX_XP_LEVEL_REWARDS: usize = 100;
const MAX_XP_ROLE_MULTIPLIERS: usize = 100;

/// Policy controlling how missing or incompatible target Discord channel/role/category IDs are
/// handled when applying a portable guild config import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingRefPolicy {
    #[default]
    SkipMissing,
    Reject,
}

impl MissingRefPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SkipMissing => "skip_missing",
            Self::Reject => "reject",
        }
    }
}

/// Non-authoritative ID -> display name lookup map exported alongside a guild config so admins
/// reviewing an export can see what each Discord snowflake referred to on the source server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordReferenceNames {
    #[serde(default)]
    pub channels: BTreeMap<String, String>,
    #[serde(default)]
    pub categories: BTreeMap<String, String>,
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableGuildConfigV1 {
    pub format: String,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub source_guild_name: String,
    #[serde(default)]
    pub discord_reference_names: DiscordReferenceNames,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_settings: Option<PortableGuildSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xp: Option<PortableXpSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa: Option<PortableQaSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<PortableSuggestionSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_mod: Option<PortableAskModSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automod: Option<PortableAutomodSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_flags: Option<PortableSafetyFlagSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goose: Option<PortableGooseSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_leaderboard: Option<PortablePublicLeaderboardSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkins: Option<PortableCheckinSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birthdays: Option<PortableBirthdaySettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_roles: Option<Vec<PortableSelfRoleGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub census: Option<PortableCensusSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableGuildSettings {
    #[serde(default)]
    pub organization_name: Option<String>,
    #[serde(default = "default_onboarding_mode")]
    pub onboarding_mode: String,
    #[serde(default)]
    pub approval_enabled: bool,
    #[serde(default = "default_existing_member_policy")]
    pub approval_existing_member_policy: String,
    #[serde(default)]
    pub approval_waiting_room_channel_id: Option<String>,
    #[serde(default)]
    pub approval_unapproved_role_id: Option<String>,
    #[serde(default)]
    pub approval_member_role_id: Option<String>,
    pub pronoun_regex: String,
    #[serde(default)]
    pub pronoun_format_hint: Option<String>,
    #[serde(default)]
    pub welcome_wagon_enabled: bool,
    pub welcome_graduation_threshold: i64,
    #[serde(default)]
    pub welcome_wagon_role_id: Option<String>,
    #[serde(default)]
    pub welcome_new_in_town_role_id: Option<String>,
    #[serde(default)]
    pub welcome_wagon_report_channel_id: Option<String>,
    #[serde(default)]
    pub welcome_celebration_channel_id: Option<String>,
    #[serde(default)]
    pub mod_log_channel_id: Option<String>,
    #[serde(default)]
    pub flag_alert_channel_id: Option<String>,
    #[serde(default)]
    pub flag_moderator_role_ids: Vec<String>,
    #[serde(default)]
    pub restricted_role_ids: Vec<String>,
    #[serde(default)]
    pub level_up_channel_id: Option<String>,
    #[serde(default)]
    pub level_up_announcements: bool,
    #[serde(default)]
    pub level_up_overflow_only: bool,
    #[serde(default)]
    pub xp_excluded_channel_ids: Vec<String>,
    #[serde(default)]
    pub xp_excluded_category_ids: Vec<String>,
    #[serde(default)]
    pub sam_enabled: bool,
    #[serde(default)]
    pub sam_report_channel_id: Option<String>,
    #[serde(default = "default_sam_cadence")]
    pub sam_digest_cadence: String,
    #[serde(default)]
    pub sam_excluded_channel_ids: Vec<String>,
    #[serde(default)]
    pub sam_excluded_category_ids: Vec<String>,
    #[serde(default)]
    pub tomato_enabled: bool,
    #[serde(default)]
    pub tomato_splatted_role_id: Option<String>,
    #[serde(default)]
    pub tomato_splatted_role_enabled: bool,
    #[serde(default)]
    pub tomato_chat_drops_enabled: bool,
    #[serde(default = "default_busy_mode")]
    pub busy_mode: String,
    #[serde(default)]
    pub busy_exempt_channel_ids: Vec<String>,
    #[serde(default)]
    pub busy_exempt_category_ids: Vec<String>,
}

fn default_onboarding_mode() -> String {
    "existing_server".to_string()
}

fn default_existing_member_policy() -> String {
    "new_joins_only".to_string()
}

fn default_sam_cadence() -> String {
    "off".to_string()
}

fn default_busy_mode() -> String {
    "balanced".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableXpSection {
    pub settings: PortableXpSettings,
    #[serde(default)]
    pub level_rewards: Vec<PortableLevelReward>,
    #[serde(default)]
    pub role_multipliers: Vec<PortableRoleMultiplier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableXpSettings {
    pub message_xp_enabled: bool,
    pub message_xp_min: i64,
    pub message_xp_max: i64,
    pub message_cooldown_seconds: i64,
    pub message_min_length: i64,
    pub message_daily_cap: i64,
    pub voice_xp_enabled: bool,
    pub voice_xp_per_interval: i64,
    pub voice_interval_minutes: i64,
    pub voice_daily_cap: i64,
    pub voice_min_channel_members: i64,
    pub reaction_xp_enabled: bool,
    pub reaction_xp_min: i64,
    pub reaction_xp_max: i64,
    pub reaction_cooldown_seconds: i64,
    pub reaction_daily_cap: i64,
    pub admin_daily_award_cap: i64,
    #[serde(default)]
    pub excluded_role_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableLevelReward {
    pub level: i64,
    pub role_id: String,
    #[serde(default)]
    pub bonus_coins: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableRoleMultiplier {
    pub role_id: String,
    pub multiplier: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableQaSettings {
    pub enabled: bool,
    pub public_web_enabled: bool,
    #[serde(default)]
    pub mod_alert_channel_id: Option<String>,
    #[serde(default)]
    pub helper_channel_id: Option<String>,
    #[serde(default)]
    pub helper_role_id: Option<String>,
    #[serde(default)]
    pub default_forum_channel_id: Option<String>,
    pub forum_sync_enabled: bool,
    pub forum_auto_archive_on_close: bool,
    pub escalation_enabled: bool,
    pub xp_awards_enabled: bool,
    pub xp_accepted_answer: i64,
    pub xp_highly_voted_question: i64,
    pub xp_highly_voted_answer: i64,
    pub highly_voted_question_threshold: i64,
    pub highly_voted_answer_threshold: i64,
    pub questions_per_day: i64,
    pub answers_per_day: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableSuggestionSettings {
    pub enabled: bool,
    pub require_approval: bool,
    #[serde(default)]
    pub board_channel_id: Option<String>,
    #[serde(default)]
    pub mod_alert_channel_id: Option<String>,
    pub auto_create_discussion_thread: bool,
    pub allow_anonymous: bool,
    pub suggestions_per_day: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableAskModSettings {
    pub enabled: bool,
    #[serde(default)]
    pub parent_channel_id: Option<String>,
    #[serde(default)]
    pub staff_alert_channel_id: Option<String>,
    #[serde(default)]
    pub ping_role_ids: Vec<String>,
    pub max_open_per_user: i64,
    pub cooldown_minutes: i64,
    pub auto_archive_minutes: i64,
    #[serde(default)]
    pub welcome_message: Option<String>,
    pub dm_on_close: bool,
    #[serde(default)]
    pub sla_reminder_enabled: bool,
    #[serde(default = "default_ask_mod_sla_minutes")]
    pub sla_minutes: i32,
    #[serde(default)]
    pub sla_alert_channel_id: Option<String>,
    #[serde(default)]
    pub sla_alert_role_id: Option<String>,
}

fn default_ask_mod_sla_minutes() -> i32 {
    db::ask_mod::DEFAULT_SLA_MINUTES
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableAutomodSection {
    #[serde(default)]
    pub rules: Vec<PortableAutomodRule>,
    #[serde(default)]
    pub escalation_tiers: Vec<PortableEscalationTier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableAutomodRule {
    pub name: String,
    pub rule_type: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default = "default_empty_json_obj")]
    pub config_json: Value,
    pub tier: String,
    pub action: String,
    #[serde(default)]
    pub action_duration_minutes: Option<i64>,
    pub track: String,
    #[serde(default)]
    pub exempt_channel_ids: Vec<String>,
    #[serde(default)]
    pub exempt_role_ids: Vec<String>,
    pub enabled: bool,
}

fn default_empty_json_obj() -> Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableEscalationTier {
    pub track: String,
    pub tier_order: i64,
    pub severity_threshold: f64,
    pub recommended_action: String,
    #[serde(default)]
    pub duration_minutes: Option<i64>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableSafetyFlagSettings {
    pub daily_flag_cap: i64,
    pub velocity_escalation_enabled: bool,
    pub velocity_window_minutes: i64,
    pub velocity_threshold: i64,
    pub velocity_distinct_reporters_min: i64,
    pub velocity_cooldown_minutes: i64,
    pub repeat_pattern_enabled: bool,
    pub burst_window_minutes: i64,
    pub burst_threshold: i64,
    pub cross_channel_window_minutes: i64,
    pub cross_channel_threshold: i64,
    pub false_alarm_window_days: i64,
    pub false_alarm_threshold: i64,
    pub pattern_alert_cooldown_minutes: i64,
    pub auto_restrict_enabled: bool,
    pub auto_restrict_false_alarm_threshold: i64,
    pub auto_restrict_burst_threshold: i64,
    pub auto_restrict_duration_hours: i64,
    pub default_manual_restriction_hours: i64,
    pub dm_on_restriction_change: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortableGooseSettings {
    pub enabled: bool,
    #[serde(default)]
    pub channel_id: Option<String>,
    pub spawn_chance: f64,
    pub base_duration_minutes: i64,
    pub max_duration_minutes: i64,
    pub feed_cooldown_seconds: i64,
    pub action_interval_min_minutes: i64,
    pub action_interval_max_minutes: i64,
    pub ammo_expiry_hours: i64,
    pub footprints_enabled: bool,
    pub new_member_bonus_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortablePublicLeaderboardSettings {
    pub enabled: bool,
    pub show_xp: bool,
    pub show_tomato: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableCheckinSettings {
    pub checkin_dms_enabled: bool,
    pub checkin_delays_hours: Vec<i32>,
    #[serde(default)]
    pub checkin_templates: Vec<String>,
    pub falling_off_enabled: bool,
    pub falling_off_days: i32,
    #[serde(default)]
    pub falling_off_channel_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBirthdaySettings {
    pub scheduled_announcements_enabled: bool,
    pub birthday_announcements_enabled: bool,
    #[serde(default)]
    pub birthday_channel_id: Option<String>,
    pub guild_timezone: String,
    pub birthday_announce_hour: i64,
    pub birthday_message_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableSelfRoleOption {
    pub role_id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub emoji: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableSelfRoleGroup {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub selection_mode: String,
    pub max_selections: i32,
    #[serde(default)]
    pub sort_order: i32,
    pub is_enabled: bool,
    #[serde(default)]
    pub options: Vec<PortableSelfRoleOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableCensusSettings {
    pub enabled: bool,
    pub prompt_in_welcome_dm: bool,
    pub intro_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableCensusOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub emoji: Option<String>,
    #[serde(default)]
    pub role_id: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableCensusCategory {
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    pub selection_mode: String,
    pub max_selections: i32,
    #[serde(default)]
    pub sort_order: i32,
    pub is_enabled: bool,
    #[serde(default)]
    pub options: Vec<PortableCensusOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableCensusSection {
    pub settings: PortableCensusSettings,
    #[serde(default)]
    pub categories: Vec<PortableCensusCategory>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigFieldChange {
    pub section: String,
    pub field: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingDiscordRef {
    pub section: String,
    pub field: String,
    pub kind: String,
    pub id: String,
    pub expected_name: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigImportPreviewResponse {
    pub valid: bool,
    pub format: String,
    pub source_guild_name: Option<String>,
    pub missing_ref_policy: MissingRefPolicy,
    pub discord_cache_available: bool,
    pub rehearsal_mode: bool,
    pub sections_included: Vec<String>,
    pub changes: Vec<ConfigFieldChange>,
    pub missing_discord_refs: Vec<MissingDiscordRef>,
    pub warnings: Vec<String>,
    pub can_apply: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfigImportApplyResponse {
    pub ok: bool,
    pub format: String,
    pub missing_ref_policy: MissingRefPolicy,
    pub rehearsal_mode: bool,
    pub sections_applied: Vec<String>,
    pub changes_applied: usize,
    pub skipped_discord_refs: Vec<MissingDiscordRef>,
    pub warnings: Vec<String>,
}

// ── Live Discord Cache Snapshot ──────────────────────────────────────────────

struct LiveChannelInfo {
    name: String,
    kind: ChannelType,
}

struct LiveRoleInfo {
    name: String,
    managed: bool,
    permissions: Permissions,
    position: i16,
}

struct LiveGuildCacheSnapshot {
    guild_name: String,
    channels: HashMap<u64, LiveChannelInfo>,
    obfuscated_channels: HashSet<u64>,
    roles: HashMap<u64, LiveRoleInfo>,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedChannelKind {
    TextOnly,
    TextOrNews,
    TextNewsOrForum,
    ForumOnly,
    AnyNonCategory,
    CategoryOnly,
}

impl ExpectedChannelKind {
    fn matches(self, kind: ChannelType) -> bool {
        match self {
            Self::TextOnly => matches!(kind, ChannelType::Text),
            Self::TextOrNews => matches!(kind, ChannelType::Text | ChannelType::News),
            Self::TextNewsOrForum => {
                matches!(
                    kind,
                    ChannelType::Text | ChannelType::News | ChannelType::Forum
                )
            }
            Self::ForumOnly => matches!(kind, ChannelType::Forum),
            Self::AnyNonCategory => !matches!(kind, ChannelType::Category),
            Self::CategoryOnly => matches!(kind, ChannelType::Category),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::TextOnly => {
                "a standard Text channel (Announcement channels do not support private threads)"
            }
            Self::TextOrNews => "a Text or Announcement channel",
            Self::TextNewsOrForum => "a Text, Announcement, or Forum channel",
            Self::ForumOnly => "a Forum channel",
            Self::AnyNonCategory => "a non-category server channel",
            Self::CategoryOnly => "a channel Category",
        }
    }

    fn ref_kind(self) -> &'static str {
        match self {
            Self::CategoryOnly => "category",
            _ => "channel",
        }
    }
}

async fn snapshot_live_guild(state: &AppState, guild_id: u64) -> Option<LiveGuildCacheSnapshot> {
    let handle = state.discord_handle().await?;
    let bot_uid = handle.cache.current_user().id;
    handle.cache.guild(GuildId::new(guild_id)).map(|guild| {
        let mut channels = HashMap::with_capacity(guild.viewable_channels.len());
        for ch in guild.viewable_channels.iter() {
            channels.insert(
                ch.id.get(),
                LiveChannelInfo {
                    name: ch.base.name.to_string(),
                    kind: ch.base.kind,
                },
            );
        }
        let obfuscated_channels: HashSet<u64> = guild
            .obfuscated_channels
            .iter()
            .map(|c| c.id.get())
            .collect();
        let mut roles = HashMap::with_capacity(guild.roles.len());
        for r in guild.roles.iter() {
            if r.id.get() != guild_id {
                roles.insert(
                    r.id.get(),
                    LiveRoleInfo {
                        name: r.name.to_string(),
                        managed: r.managed(),
                        permissions: r.permissions,
                        position: r.position,
                    },
                );
            }
        }
        let bot_top_rank = guild.members.get(&bot_uid).and_then(|bm| {
            bm.roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|rl| (rl.position, Reverse(rl.id.get())))
                })
                .max()
        });
        LiveGuildCacheSnapshot {
            guild_name: guild.name.to_string(),
            channels,
            obfuscated_channels,
            roles,
            bot_top_rank,
        }
    })
}

fn channel_type_label(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Text => "Text",
        ChannelType::News => "Announcement",
        ChannelType::Forum => "Forum",
        ChannelType::Voice => "Voice",
        ChannelType::Stage => "Stage",
        ChannelType::Category => "Category",
        _ => "Other",
    }
}

fn slugify_filename_part(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "server".to_string()
    } else {
        trimmed
    }
}

fn opt_db_id_str(raw: Option<i64>) -> Option<String> {
    raw.and_then(from_db_id).map(|n| n.get().to_string())
}

fn sorted_u64_strings(iter: impl IntoIterator<Item = u64>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for id in iter {
        set.insert(id.to_string());
    }
    set.into_iter().collect()
}

fn sorted_parsed_id_json(raw: &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    if let Ok(list) = serde_json::from_str::<Vec<String>>(raw) {
        for item in list {
            if let Ok(nz) = parse_snowflake(item.trim()) {
                set.insert(nz.get().to_string());
            }
        }
    }
    set.into_iter().collect()
}

fn collect_ref_names_from_config(
    cfg: &PortableGuildConfigV1,
    live: Option<&LiveGuildCacheSnapshot>,
) -> DiscordReferenceNames {
    let mut names = DiscordReferenceNames::default();
    let Some(live) = live else {
        return names;
    };

    let mut ch_ids: BTreeSet<u64> = BTreeSet::new();
    let mut cat_ids: BTreeSet<u64> = BTreeSet::new();
    let mut role_ids: BTreeSet<u64> = BTreeSet::new();

    let push_opt = |set: &mut BTreeSet<u64>, s: &Option<String>| {
        if let Some(raw) = s
            && let Ok(nz) = parse_snowflake(raw.trim())
        {
            set.insert(nz.get());
        }
    };
    let push_list = |set: &mut BTreeSet<u64>, list: &[String]| {
        for raw in list {
            if let Ok(nz) = parse_snowflake(raw.trim()) {
                set.insert(nz.get());
            }
        }
    };

    if let Some(ref gs) = cfg.guild_settings {
        push_opt(&mut ch_ids, &gs.approval_waiting_room_channel_id);
        push_opt(&mut ch_ids, &gs.welcome_wagon_report_channel_id);
        push_opt(&mut ch_ids, &gs.welcome_celebration_channel_id);
        push_opt(&mut ch_ids, &gs.mod_log_channel_id);
        push_opt(&mut ch_ids, &gs.flag_alert_channel_id);
        push_opt(&mut ch_ids, &gs.level_up_channel_id);
        push_opt(&mut ch_ids, &gs.sam_report_channel_id);
        push_list(&mut ch_ids, &gs.xp_excluded_channel_ids);
        push_list(&mut ch_ids, &gs.sam_excluded_channel_ids);
        push_list(&mut ch_ids, &gs.busy_exempt_channel_ids);

        push_list(&mut cat_ids, &gs.xp_excluded_category_ids);
        push_list(&mut cat_ids, &gs.sam_excluded_category_ids);
        push_list(&mut cat_ids, &gs.busy_exempt_category_ids);

        push_opt(&mut role_ids, &gs.approval_unapproved_role_id);
        push_opt(&mut role_ids, &gs.approval_member_role_id);
        push_opt(&mut role_ids, &gs.welcome_wagon_role_id);
        push_opt(&mut role_ids, &gs.welcome_new_in_town_role_id);
        push_opt(&mut role_ids, &gs.tomato_splatted_role_id);
        push_list(&mut role_ids, &gs.flag_moderator_role_ids);
        push_list(&mut role_ids, &gs.restricted_role_ids);
    }
    if let Some(ref xp) = cfg.xp {
        push_list(&mut role_ids, &xp.settings.excluded_role_ids);
        for r in &xp.level_rewards {
            if let Ok(nz) = parse_snowflake(r.role_id.trim()) {
                role_ids.insert(nz.get());
            }
        }
        for m in &xp.role_multipliers {
            if let Ok(nz) = parse_snowflake(m.role_id.trim()) {
                role_ids.insert(nz.get());
            }
        }
    }
    if let Some(ref qa) = cfg.qa {
        push_opt(&mut ch_ids, &qa.mod_alert_channel_id);
        push_opt(&mut ch_ids, &qa.helper_channel_id);
        push_opt(&mut ch_ids, &qa.default_forum_channel_id);
        push_opt(&mut role_ids, &qa.helper_role_id);
    }
    if let Some(ref sug) = cfg.suggestions {
        push_opt(&mut ch_ids, &sug.board_channel_id);
        push_opt(&mut ch_ids, &sug.mod_alert_channel_id);
    }
    if let Some(ref am) = cfg.ask_mod {
        push_opt(&mut ch_ids, &am.parent_channel_id);
        push_opt(&mut ch_ids, &am.staff_alert_channel_id);
        push_opt(&mut ch_ids, &am.sla_alert_channel_id);
        push_list(&mut role_ids, &am.ping_role_ids);
        push_opt(&mut role_ids, &am.sla_alert_role_id);
    }
    if let Some(ref auto) = cfg.automod {
        for r in &auto.rules {
            push_list(&mut ch_ids, &r.exempt_channel_ids);
            push_list(&mut role_ids, &r.exempt_role_ids);
        }
    }
    if let Some(ref goose) = cfg.goose {
        push_opt(&mut ch_ids, &goose.channel_id);
    }
    if let Some(ref checkins) = cfg.checkins {
        push_opt(&mut ch_ids, &checkins.falling_off_channel_id);
    }
    if let Some(ref bdays) = cfg.birthdays {
        push_opt(&mut ch_ids, &bdays.birthday_channel_id);
    }
    if let Some(ref groups) = cfg.self_roles {
        for g in groups {
            for o in &g.options {
                if let Ok(nz) = parse_snowflake(o.role_id.trim()) {
                    role_ids.insert(nz.get());
                }
            }
        }
    }
    if let Some(ref census) = cfg.census {
        for c in &census.categories {
            for o in &c.options {
                push_opt(&mut role_ids, &o.role_id);
            }
        }
    }

    for cid in ch_ids {
        if let Some(info) = live.channels.get(&cid) {
            names
                .channels
                .insert(cid.to_string(), format!("#{}", info.name));
        }
    }
    for cat_id in cat_ids {
        if let Some(info) = live.channels.get(&cat_id) {
            names
                .categories
                .insert(cat_id.to_string(), info.name.clone());
        }
    }
    for rid in role_ids {
        if let Some(info) = live.roles.get(&rid) {
            names
                .roles
                .insert(rid.to_string(), format!("@{}", info.name));
        }
    }

    names
}

/// Load a complete, sanitized [`PortableGuildConfigV1`] snapshot for `gid`.
async fn build_current_portable_config(
    state: &AppState,
    gid: u64,
    live: Option<&LiveGuildCacheSnapshot>,
) -> Result<PortableGuildConfigV1, ApiError> {
    let gcfg = state.guild_config(gid).await;

    let source_guild_name = if let Some(snap) = live {
        if !snap.guild_name.trim().is_empty() {
            snap.guild_name.clone()
        } else {
            "Discord Server".to_string()
        }
    } else {
        db::guilds::get_guild(&state.pool, gid)
            .await
            .ok()
            .flatten()
            .map(|r| r.name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Discord Server".to_string())
    };

    let guild_settings = PortableGuildSettings {
        organization_name: gcfg.organization_name.clone(),
        onboarding_mode: gcfg.onboarding_mode.clone(),
        approval_enabled: gcfg.approval_enabled,
        approval_existing_member_policy: gcfg.approval_existing_member_policy.clone(),
        approval_waiting_room_channel_id: gcfg
            .approval_waiting_room_channel_id
            .map(|id| id.to_string()),
        approval_unapproved_role_id: gcfg.approval_unapproved_role_id.map(|id| id.to_string()),
        approval_member_role_id: gcfg.approval_member_role_id.map(|id| id.to_string()),
        pronoun_regex: gcfg.pronoun_regex.clone(),
        pronoun_format_hint: gcfg.pronoun_format_hint.clone(),
        welcome_wagon_enabled: gcfg.welcome_wagon_enabled,
        welcome_graduation_threshold: gcfg.welcome_graduation_threshold,
        welcome_wagon_role_id: gcfg.welcome_wagon_role_id.map(|id| id.to_string()),
        welcome_new_in_town_role_id: gcfg.welcome_new_in_town_role_id.map(|id| id.to_string()),
        welcome_wagon_report_channel_id: gcfg
            .welcome_wagon_report_channel_id
            .map(|id| id.to_string()),
        welcome_celebration_channel_id: gcfg
            .welcome_celebration_channel_id
            .map(|id| id.to_string()),
        mod_log_channel_id: gcfg.mod_log_channel_id.map(|id| id.to_string()),
        flag_alert_channel_id: gcfg.flag_alert_channel_id.map(|id| id.to_string()),
        flag_moderator_role_ids: sorted_u64_strings(gcfg.flag_moderator_role_ids.iter().copied()),
        restricted_role_ids: sorted_u64_strings(gcfg.restricted_role_ids.iter().copied()),
        level_up_channel_id: gcfg.level_up_channel_id.map(|id| id.to_string()),
        level_up_announcements: gcfg.level_up_announcements,
        level_up_overflow_only: gcfg.level_up_overflow_only,
        xp_excluded_channel_ids: sorted_u64_strings(gcfg.xp_excluded_channel_ids.iter().copied()),
        xp_excluded_category_ids: sorted_u64_strings(gcfg.xp_excluded_category_ids.iter().copied()),
        sam_enabled: gcfg.sam_enabled,
        sam_report_channel_id: gcfg.sam_report_channel_id.map(|id| id.to_string()),
        sam_digest_cadence: gcfg.sam_digest_cadence.clone(),
        sam_excluded_channel_ids: sorted_u64_strings(gcfg.sam_excluded_channel_ids.iter().copied()),
        sam_excluded_category_ids: sorted_u64_strings(
            gcfg.sam_excluded_category_ids.iter().copied(),
        ),
        tomato_enabled: gcfg.tomato_enabled,
        tomato_splatted_role_id: if gcfg.tomato_splatted_role_disabled {
            None
        } else {
            gcfg.tomato_splatted_role_id.map(|id| id.to_string())
        },
        tomato_splatted_role_enabled: gcfg.tomato_splatted_role_enabled,
        tomato_chat_drops_enabled: gcfg.tomato_chat_drops_enabled,
        busy_mode: gcfg.busy_mode.clone(),
        busy_exempt_channel_ids: sorted_u64_strings(gcfg.busy_exempt_channel_ids.iter().copied()),
        busy_exempt_category_ids: sorted_u64_strings(gcfg.busy_exempt_category_ids.iter().copied()),
    };

    let xp_row = db::xp_ledger::get_xp_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_xp_settings", err))?;
    let level_rewards: Vec<PortableLevelReward> =
        db::levels::list_level_role_rewards(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_level_role_rewards", err))?
            .into_iter()
            .filter_map(|r| {
                let rid = from_db_id(r.role_id)?.get().to_string();
                Some(PortableLevelReward {
                    level: r.level,
                    role_id: rid,
                    bonus_coins: r.bonus_coins,
                })
            })
            .collect();
    let role_multipliers: Vec<PortableRoleMultiplier> =
        db::xp_ledger::list_role_multipliers(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_role_multipliers", err))?
            .into_iter()
            .filter_map(|m| {
                let rid = from_db_id(m.role_id)?.get().to_string();
                Some(PortableRoleMultiplier {
                    role_id: rid,
                    multiplier: (m.multiplier * 100.0).round() / 100.0,
                })
            })
            .collect();
    let xp = PortableXpSection {
        settings: PortableXpSettings {
            message_xp_enabled: xp_row.message_xp_enabled,
            message_xp_min: xp_row.message_xp_min,
            message_xp_max: xp_row.message_xp_max,
            message_cooldown_seconds: xp_row.message_cooldown_seconds,
            message_min_length: xp_row.message_min_length,
            message_daily_cap: xp_row.message_daily_cap,
            voice_xp_enabled: xp_row.voice_xp_enabled,
            voice_xp_per_interval: xp_row.voice_xp_per_interval,
            voice_interval_minutes: xp_row.voice_interval_minutes,
            voice_daily_cap: xp_row.voice_daily_cap,
            voice_min_channel_members: xp_row.voice_min_channel_members,
            reaction_xp_enabled: xp_row.reaction_xp_enabled,
            reaction_xp_min: xp_row.reaction_xp_min,
            reaction_xp_max: xp_row.reaction_xp_max,
            reaction_cooldown_seconds: xp_row.reaction_cooldown_seconds,
            reaction_daily_cap: xp_row.reaction_daily_cap,
            admin_daily_award_cap: xp_row.admin_daily_award_cap,
            excluded_role_ids: sorted_parsed_id_json(&xp_row.excluded_role_ids),
        },
        level_rewards,
        role_multipliers,
    };

    let qa_row = db::qa::settings::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_qa_settings", err))?;
    let qa = PortableQaSettings {
        enabled: qa_row.enabled,
        public_web_enabled: qa_row.public_web_enabled,
        mod_alert_channel_id: opt_db_id_str(qa_row.mod_alert_channel_id),
        helper_channel_id: opt_db_id_str(qa_row.helper_channel_id),
        helper_role_id: opt_db_id_str(qa_row.helper_role_id),
        default_forum_channel_id: opt_db_id_str(qa_row.default_forum_channel_id),
        forum_sync_enabled: qa_row.forum_sync_enabled,
        forum_auto_archive_on_close: qa_row.forum_auto_archive_on_close,
        escalation_enabled: qa_row.escalation_enabled,
        xp_awards_enabled: qa_row.xp_awards_enabled,
        xp_accepted_answer: qa_row.xp_accepted_answer,
        xp_highly_voted_question: qa_row.xp_highly_voted_question,
        xp_highly_voted_answer: qa_row.xp_highly_voted_answer,
        highly_voted_question_threshold: qa_row.highly_voted_question_threshold,
        highly_voted_answer_threshold: qa_row.highly_voted_answer_threshold,
        questions_per_day: qa_row.questions_per_day,
        answers_per_day: qa_row.answers_per_day,
    };

    let sug_row = db::suggestions::settings::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_suggestion_settings", err))?;
    let suggestions = PortableSuggestionSettings {
        enabled: sug_row.enabled,
        require_approval: sug_row.require_approval,
        board_channel_id: opt_db_id_str(sug_row.board_channel_id),
        mod_alert_channel_id: opt_db_id_str(sug_row.mod_alert_channel_id),
        auto_create_discussion_thread: sug_row.auto_create_discussion_thread,
        allow_anonymous: sug_row.allow_anonymous,
        suggestions_per_day: sug_row.suggestions_per_day,
    };

    let am_row = db::ask_mod::settings::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_ask_mod_settings", err))?;
    let ask_mod = PortableAskModSettings {
        enabled: am_row.enabled,
        parent_channel_id: opt_db_id_str(am_row.parent_channel_id),
        staff_alert_channel_id: opt_db_id_str(am_row.staff_alert_channel_id),
        ping_role_ids: sorted_parsed_id_json(&am_row.ping_role_ids),
        max_open_per_user: am_row.max_open_per_user,
        cooldown_minutes: am_row.cooldown_minutes,
        auto_archive_minutes: am_row.auto_archive_minutes,
        welcome_message: am_row.welcome_message,
        dm_on_close: am_row.dm_on_close,
        sla_reminder_enabled: am_row.sla_reminder_enabled,
        sla_minutes: am_row.sla_minutes,
        sla_alert_channel_id: opt_db_id_str(am_row.sla_alert_channel_id),
        sla_alert_role_id: opt_db_id_str(am_row.sla_alert_role_id),
    };

    let automod_rules: Vec<PortableAutomodRule> = db::automod::list_rules(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("list_automod_rules", err))?
        .into_iter()
        .map(|r| PortableAutomodRule {
            name: r.name,
            rule_type: r.rule_type,
            pattern: r.pattern,
            config_json: serde_json::from_str(&r.config_json)
                .unwrap_or_else(|_| serde_json::json!({})),
            tier: r.tier,
            action: r.action,
            action_duration_minutes: r.action_duration_minutes,
            track: r.track,
            exempt_channel_ids: sorted_parsed_id_json(&r.exempt_channel_ids),
            exempt_role_ids: sorted_parsed_id_json(&r.exempt_role_ids),
            enabled: r.enabled,
        })
        .collect();
    let escalation_tiers: Vec<PortableEscalationTier> =
        db::automod::list_escalation_tiers(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_escalation_tiers", err))?
            .into_iter()
            .map(|t| PortableEscalationTier {
                track: t.track,
                tier_order: t.tier_order,
                severity_threshold: t.severity_threshold,
                recommended_action: t.recommended_action,
                duration_minutes: t.duration_minutes,
                label: t.label,
            })
            .collect();
    let automod = PortableAutomodSection {
        rules: automod_rules,
        escalation_tiers,
    };

    let sf_row = db::flag_abuse::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_safety_flag_settings", err))?;
    let safety_flags = PortableSafetyFlagSettings {
        daily_flag_cap: sf_row.daily_flag_cap,
        velocity_escalation_enabled: sf_row.velocity_escalation_enabled,
        velocity_window_minutes: sf_row.velocity_window_minutes,
        velocity_threshold: sf_row.velocity_threshold,
        velocity_distinct_reporters_min: sf_row.velocity_distinct_reporters_min,
        velocity_cooldown_minutes: sf_row.velocity_cooldown_minutes,
        repeat_pattern_enabled: sf_row.repeat_pattern_enabled,
        burst_window_minutes: sf_row.burst_window_minutes,
        burst_threshold: sf_row.burst_threshold,
        cross_channel_window_minutes: sf_row.cross_channel_window_minutes,
        cross_channel_threshold: sf_row.cross_channel_threshold,
        false_alarm_window_days: sf_row.false_alarm_window_days,
        false_alarm_threshold: sf_row.false_alarm_threshold,
        pattern_alert_cooldown_minutes: sf_row.pattern_alert_cooldown_minutes,
        auto_restrict_enabled: sf_row.auto_restrict_enabled,
        auto_restrict_false_alarm_threshold: sf_row.auto_restrict_false_alarm_threshold,
        auto_restrict_burst_threshold: sf_row.auto_restrict_burst_threshold,
        auto_restrict_duration_hours: sf_row.auto_restrict_duration_hours,
        default_manual_restriction_hours: sf_row.default_manual_restriction_hours,
        dm_on_restriction_change: sf_row.dm_on_restriction_change,
    };

    let goose_row = db::goose::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_goose_settings", err))?;
    let goose = PortableGooseSettings {
        enabled: goose_row.enabled,
        channel_id: opt_db_id_str(goose_row.channel_id),
        spawn_chance: goose_row.spawn_chance,
        base_duration_minutes: goose_row.base_duration_minutes,
        max_duration_minutes: goose_row.max_duration_minutes,
        feed_cooldown_seconds: goose_row.feed_cooldown_seconds,
        action_interval_min_minutes: goose_row.action_interval_min_minutes,
        action_interval_max_minutes: goose_row.action_interval_max_minutes,
        ammo_expiry_hours: goose_row.ammo_expiry_hours,
        footprints_enabled: goose_row.footprints_enabled,
        new_member_bonus_enabled: goose_row.new_member_bonus_enabled,
    };

    let plb_row = db::xp_ledger::get_public_leaderboard_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_public_leaderboard_settings", err))?;
    let public_leaderboard = PortablePublicLeaderboardSettings {
        enabled: plb_row.enabled,
        show_xp: plb_row.show_xp,
        show_tomato: plb_row.show_tomato,
    };

    let ci_row = db::onboarding::checkins::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_checkin_settings", err))?;
    let checkins = PortableCheckinSettings {
        checkin_dms_enabled: ci_row.checkin_dms_enabled,
        checkin_delays_hours: ci_row.checkin_delays_hours,
        checkin_templates: ci_row.checkin_templates,
        falling_off_enabled: ci_row.falling_off_enabled,
        falling_off_days: ci_row.falling_off_days,
        falling_off_channel_id: opt_db_id_str(ci_row.falling_off_channel_id),
    };

    let bd_row = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_birthday_settings", err))?;
    let birthdays = PortableBirthdaySettings {
        scheduled_announcements_enabled: bd_row.scheduled_announcements_enabled,
        birthday_announcements_enabled: bd_row.birthday_announcements_enabled,
        birthday_channel_id: opt_db_id_str(bd_row.birthday_channel_id),
        guild_timezone: bd_row.guild_timezone,
        birthday_announce_hour: bd_row.birthday_announce_hour,
        birthday_message_template: bd_row.birthday_message_template,
    };

    let self_roles: Vec<PortableSelfRoleGroup> =
        db::onboarding::self_roles::list_groups_with_options(&state.pool, gid, false)
            .await
            .map_err(|err| internal_db_error("list_self_role_groups", err))?
            .into_iter()
            .map(|g| PortableSelfRoleGroup {
                name: g.group.name,
                description: g.group.description,
                selection_mode: g.group.selection_mode,
                max_selections: g.group.max_selections,
                sort_order: g.group.sort_order,
                is_enabled: g.group.is_enabled,
                options: g
                    .options
                    .into_iter()
                    .filter_map(|o| {
                        let rid = from_db_id(o.role_id)?.get().to_string();
                        Some(PortableSelfRoleOption {
                            role_id: rid,
                            label: o.label,
                            description: o.description,
                            emoji: o.emoji,
                            sort_order: o.sort_order,
                        })
                    })
                    .collect(),
            })
            .collect();

    let census_settings_row = db::onboarding::census::get_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_census_settings", err))?;
    let census_categories: Vec<PortableCensusCategory> =
        db::onboarding::census::list_categories_with_options(&state.pool, gid, false)
            .await
            .map_err(|err| internal_db_error("list_census_categories", err))?
            .into_iter()
            .map(|c| PortableCensusCategory {
                name: c.category.name,
                prompt: c.category.prompt,
                selection_mode: c.category.selection_mode,
                max_selections: c.category.max_selections,
                sort_order: c.category.sort_order,
                is_enabled: c.category.is_enabled,
                options: c
                    .options
                    .into_iter()
                    .map(|o| PortableCensusOption {
                        label: o.label,
                        description: o.description,
                        emoji: o.emoji,
                        role_id: opt_db_id_str(o.role_id),
                        sort_order: o.sort_order,
                    })
                    .collect(),
            })
            .collect();
    let census = PortableCensusSection {
        settings: PortableCensusSettings {
            enabled: census_settings_row.enabled,
            prompt_in_welcome_dm: census_settings_row.prompt_in_welcome_dm,
            intro_text: census_settings_row.intro_text,
        },
        categories: census_categories,
    };

    let mut export = PortableGuildConfigV1 {
        format: PORTABLE_CONFIG_FORMAT.to_string(),
        exported_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        source_guild_name,
        discord_reference_names: DiscordReferenceNames::default(),
        guild_settings: Some(guild_settings),
        xp: Some(xp),
        qa: Some(qa),
        suggestions: Some(suggestions),
        ask_mod: Some(ask_mod),
        automod: Some(automod),
        safety_flags: Some(safety_flags),
        goose: Some(goose),
        public_leaderboard: Some(public_leaderboard),
        checkins: Some(checkins),
        birthdays: Some(birthdays),
        self_roles: Some(self_roles),
        census: Some(census),
    };
    export.discord_reference_names = collect_ref_names_from_config(&export, live);
    Ok(export)
}

// ── Export Endpoint ──────────────────────────────────────────────────────────

/// `GET /api/config/export` — export a portable, sanitized per-guild JSON configuration
/// (`format: "wlm-guild-config-v1"`). Strictly excludes secrets, sessions, webhooks, API keys,
/// member PII, and user-generated records.
pub async fn export_guild_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let gid = staff.require_guild_id()?;
    let live = snapshot_live_guild(&state, gid).await;
    let export = build_current_portable_config(&state, gid, live.as_ref()).await?;
    let slug = slugify_filename_part(&export.source_guild_name);
    let date_tag = chrono::Utc::now().format("%Y-%m-%d");
    let filename = format!("wlm-guild-config-{slug}-{date_tag}.json");

    let body = serde_json::to_vec_pretty(&export)
        .map_err(|err| internal_db_error("serialize_portable_config", err))?;

    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        resp.headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    Ok(resp)
}

// ── Import Parsing, Validation, Reference Resolution & Diff Engine ───────────

struct ParsedImportEnvelope {
    config: PortableGuildConfigV1,
    missing_ref_policy: MissingRefPolicy,
}

fn parse_import_envelope(raw: Value) -> Result<ParsedImportEnvelope, ApiError> {
    let Some(obj) = raw.as_object() else {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "invalid_config_payload",
            "Expected a JSON object containing a portable guild config.",
        ));
    };

    let policy = match obj.get("missing_ref_policy") {
        None | Some(Value::Null) => MissingRefPolicy::SkipMissing,
        Some(Value::String(s)) => match s.trim() {
            "skip_missing" => MissingRefPolicy::SkipMissing,
            "reject" => MissingRefPolicy::Reject,
            _ => {
                return Err(ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "invalid_missing_ref_policy",
                    "missing_ref_policy must be 'skip_missing' or 'reject'.",
                ));
            }
        },
        Some(_) => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "invalid_missing_ref_policy",
                "missing_ref_policy must be 'skip_missing' or 'reject'.",
            ));
        }
    };

    let config_val = if let Some(inner) = obj.get("config") {
        inner.clone()
    } else {
        raw
    };

    let Some(cfg_obj) = config_val.as_object() else {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "invalid_config_payload",
            "Expected a JSON object with format 'wlm-guild-config-v1'.",
        ));
    };

    let fmt = cfg_obj
        .get("format")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if fmt != PORTABLE_CONFIG_FORMAT {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "invalid_config_format",
            format!(
                "Unsupported config format '{}': expected '{PORTABLE_CONFIG_FORMAT}'.",
                if fmt.is_empty() { "(missing)" } else { fmt }
            ),
        ));
    }

    let config: PortableGuildConfigV1 = serde_json::from_value(config_val).map_err(|err| {
        ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "invalid_config_schema",
            format!("Invalid portable config schema: {err}"),
        )
    })?;

    Ok(ParsedImportEnvelope {
        config,
        missing_ref_policy: policy,
    })
}

fn bad_req(msg: impl Into<String>) -> ApiError {
    ApiError::with_code(StatusCode::BAD_REQUEST, "invalid_config_value", msg.into())
}

struct RefChecker<'a> {
    guild_id: u64,
    live: Option<&'a LiveGuildCacheSnapshot>,
    source_names: &'a DiscordReferenceNames,
    policy: MissingRefPolicy,
    missing_refs: Vec<MissingDiscordRef>,
    has_any_discord_refs: bool,
}

impl<'a> RefChecker<'a> {
    fn check_opt_channel(
        &mut self,
        section: &str,
        field: &str,
        raw: &Option<String>,
        expected: ExpectedChannelKind,
    ) -> Result<Option<String>, ApiError> {
        let Some(trimmed) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let nz =
            parse_snowflake(trimmed).map_err(|msg| bad_req(format!("{section}.{field}: {msg}")))?;
        let id = nz.get();
        let id_str = id.to_string();
        self.has_any_discord_refs = true;

        let Some(live) = self.live else {
            return Ok(Some(id_str));
        };

        let expected_name = match expected {
            ExpectedChannelKind::CategoryOnly => self.source_names.categories.get(&id_str).cloned(),
            _ => self.source_names.channels.get(&id_str).cloned(),
        };

        if let Some(info) = live.channels.get(&id) {
            if expected.matches(info.kind) {
                return Ok(Some(id_str));
            }
            self.missing_refs.push(MissingDiscordRef {
                section: section.to_string(),
                field: field.to_string(),
                kind: expected.ref_kind().to_string(),
                id: id_str.clone(),
                expected_name,
                reason: format!(
                    "Channel #{} is a {} channel, expected {}.",
                    info.name,
                    channel_type_label(info.kind),
                    expected.label()
                ),
            });
            return Ok(match self.policy {
                MissingRefPolicy::SkipMissing => None,
                MissingRefPolicy::Reject => Some(id_str),
            });
        }

        let reason = if live.obfuscated_channels.contains(&id) {
            "Channel exists on the target server, but the bot cannot view it (missing View Channel permission)."
                .to_string()
        } else if expected == ExpectedChannelKind::CategoryOnly {
            "Category was not found on the target Discord server.".to_string()
        } else {
            "Channel was not found on the target Discord server.".to_string()
        };
        self.missing_refs.push(MissingDiscordRef {
            section: section.to_string(),
            field: field.to_string(),
            kind: expected.ref_kind().to_string(),
            id: id_str.clone(),
            expected_name,
            reason,
        });
        Ok(match self.policy {
            MissingRefPolicy::SkipMissing => None,
            MissingRefPolicy::Reject => Some(id_str),
        })
    }

    fn check_channel_list(
        &mut self,
        section: &str,
        field: &str,
        list: &[String],
        expected: ExpectedChannelKind,
        max_len: usize,
    ) -> Result<Vec<String>, ApiError> {
        if list.len() > max_len {
            return Err(bad_req(format!(
                "{section}.{field}: at most {max_len} IDs are allowed."
            )));
        }
        let mut out = BTreeSet::new();
        for raw in list {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(valid) =
                self.check_opt_channel(section, field, &Some(trimmed.to_string()), expected)?
            {
                out.insert(valid);
            }
        }
        Ok(out.into_iter().collect())
    }

    fn check_opt_role(
        &mut self,
        section: &str,
        field: &str,
        raw: &Option<String>,
        require_cosmetic: bool,
    ) -> Result<Option<String>, ApiError> {
        let Some(trimmed) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let nz =
            parse_snowflake(trimmed).map_err(|msg| bad_req(format!("{section}.{field}: {msg}")))?;
        let id = nz.get();
        if id == self.guild_id {
            return Err(bad_req(format!(
                "{section}.{field} cannot be the @everyone role."
            )));
        }
        let id_str = id.to_string();
        self.has_any_discord_refs = true;

        let Some(live) = self.live else {
            return Ok(Some(id_str));
        };

        let expected_name = self.source_names.roles.get(&id_str).cloned();
        let Some(info) = live.roles.get(&id) else {
            self.missing_refs.push(MissingDiscordRef {
                section: section.to_string(),
                field: field.to_string(),
                kind: "role".to_string(),
                id: id_str.clone(),
                expected_name,
                reason: "Role was not found on the target Discord server.".to_string(),
            });
            return Ok(match self.policy {
                MissingRefPolicy::SkipMissing => None,
                MissingRefPolicy::Reject => Some(id_str),
            });
        };

        if require_cosmetic {
            let elevated = Permissions::ADMINISTRATOR
                | Permissions::MANAGE_GUILD
                | Permissions::MANAGE_ROLES
                | Permissions::MANAGE_CHANNELS
                | Permissions::BAN_MEMBERS
                | Permissions::KICK_MEMBERS
                | Permissions::MODERATE_MEMBERS
                | Permissions::MANAGE_MESSAGES;
            if info.managed || info.permissions.intersects(elevated) {
                self.missing_refs.push(MissingDiscordRef {
                    section: section.to_string(),
                    field: field.to_string(),
                    kind: "role".to_string(),
                    id: id_str.clone(),
                    expected_name: Some(format!("@{}", info.name)),
                    reason: format!(
                        "Role @{} is managed or has elevated staff permissions and cannot be used as the cosmetic Splatted role.",
                        info.name
                    ),
                });
                return Ok(match self.policy {
                    MissingRefPolicy::SkipMissing => None,
                    MissingRefPolicy::Reject => Some(id_str),
                });
            }
        }

        Ok(Some(id_str))
    }

    fn check_role_list(
        &mut self,
        section: &str,
        field: &str,
        list: &[String],
        max_len: usize,
    ) -> Result<Vec<String>, ApiError> {
        if list.len() > max_len {
            return Err(bad_req(format!(
                "{section}.{field}: at most {max_len} role IDs are allowed."
            )));
        }
        let mut out = BTreeSet::new();
        for raw in list {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(valid) =
                self.check_opt_role(section, field, &Some(trimmed.to_string()), false)?
            {
                out.insert(valid);
            }
        }
        Ok(out.into_iter().collect())
    }

    fn flag_role_ref(
        &mut self,
        section: &str,
        field: &str,
        id_str: String,
        expected_name: Option<String>,
        reason: String,
    ) -> Option<String> {
        self.missing_refs.push(MissingDiscordRef {
            section: section.to_string(),
            field: field.to_string(),
            kind: "role".to_string(),
            id: id_str.clone(),
            expected_name,
            reason,
        });
        match self.policy {
            MissingRefPolicy::SkipMissing => None,
            MissingRefPolicy::Reject => Some(id_str),
        }
    }

    /// Validate a candidate XP level reward role using the same safety guardrails as
    /// `src/api/routes/xp_admin.rs` (`is_restricted_role` + `validate_level_reward_role_attrs`).
    fn check_level_reward_role(
        &mut self,
        section: &str,
        field: &str,
        raw: &str,
        effective_gcfg: &ResolvedGuildConfig,
        supporter_role_id: Option<u64>,
    ) -> Result<Option<String>, ApiError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(bad_req(format!("{section}.{field} cannot be empty.")));
        }
        let nz =
            parse_snowflake(trimmed).map_err(|msg| bad_req(format!("{section}.{field}: {msg}")))?;
        let id = nz.get();
        if id == self.guild_id {
            return Err(bad_req(format!(
                "{section}.{field} cannot be the @everyone role."
            )));
        }
        let id_str = id.to_string();
        self.has_any_discord_refs = true;

        let Some(live) = self.live else {
            let expected_name = self.source_names.roles.get(&id_str).cloned();
            if effective_gcfg.is_system_role(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "Staff and onboarding system roles cannot be configured as automatic XP level rewards."
                        .to_string(),
                ));
            }
            if supporter_role_id == Some(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "The Givebutter Supporter role cannot be configured as an automatic XP level reward."
                        .to_string(),
                ));
            }
            if effective_gcfg.tomato_splatted_role_id == Some(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "The cosmetic Tomato Splatted role cannot be configured as an automatic XP level reward."
                        .to_string(),
                ));
            }
            if effective_gcfg.restricted_role_ids.contains(&id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "Moderation restriction roles cannot be self-assigned or granted as automatic rewards."
                        .to_string(),
                ));
            }
            return Ok(Some(id_str));
        };

        let expected_name = self.source_names.roles.get(&id_str).cloned();
        let Some(info) = live.roles.get(&id) else {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                expected_name,
                "Role was not found on the target Discord server.".to_string(),
            ));
        };

        if is_restricted_role(id, Some(&info.name), effective_gcfg) {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                Some(format!("@{}", info.name)),
                format!(
                    "Role @{}: Moderation restriction roles (such as Muted, Quarantine, or Jailed) cannot be self-assigned or granted as automatic rewards.",
                    info.name
                ),
            ));
        }

        if let Err(reason) = validate_level_reward_role_attrs(
            self.guild_id,
            id,
            info.managed,
            info.permissions,
            info.position,
            live.bot_top_rank,
            effective_gcfg,
            supporter_role_id,
        ) {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                Some(format!("@{}", info.name)),
                format!("Role @{}: {reason}", info.name),
            ));
        }

        Ok(Some(id_str))
    }

    /// Validate a candidate self-assignable (`/roles`) or Onboarding Census role using the same
    /// guardrails as `src/api/routes/onboarding.rs` (`validate_self_assignable_role_attrs`,
    /// `is_restricted_role`, and non-overlap with XP level milestone rewards).
    #[allow(clippy::too_many_arguments)]
    fn check_self_assignable_role(
        &mut self,
        section: &str,
        field: &str,
        raw: &Option<String>,
        effective_gcfg: &ResolvedGuildConfig,
        supporter_role_id: Option<u64>,
        effective_level_reward_role_ids: &HashSet<u64>,
    ) -> Result<Option<String>, ApiError> {
        let Some(trimmed) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let nz =
            parse_snowflake(trimmed).map_err(|msg| bad_req(format!("{section}.{field}: {msg}")))?;
        let id = nz.get();
        if id == self.guild_id {
            return Err(bad_req(format!(
                "{section}.{field} cannot be the @everyone role."
            )));
        }
        let id_str = id.to_string();
        self.has_any_discord_refs = true;

        let Some(live) = self.live else {
            let expected_name = self.source_names.roles.get(&id_str).cloned();
            if effective_level_reward_role_ids.contains(&id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "XP level milestone reward roles cannot also be configured as self-assignable or census roles."
                        .to_string(),
                ));
            }
            if effective_gcfg.is_system_role(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "System, staff, and onboarding access roles cannot be made self-assignable."
                        .to_string(),
                ));
            }
            if effective_gcfg.restricted_role_ids.contains(&id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "Moderation restriction roles cannot be self-assigned or granted as automatic rewards."
                        .to_string(),
                ));
            }
            if supporter_role_id == Some(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "The Givebutter Supporter role is managed automatically and cannot be self-assigned."
                        .to_string(),
                ));
            }
            if effective_gcfg.tomato_splatted_role_id == Some(id) {
                return Ok(self.flag_role_ref(
                    section,
                    field,
                    id_str,
                    expected_name,
                    "The cosmetic Splatted role is managed by Tomato Game and cannot be self-assigned."
                        .to_string(),
                ));
            }
            return Ok(Some(id_str));
        };

        let expected_name = self.source_names.roles.get(&id_str).cloned();
        let Some(info) = live.roles.get(&id) else {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                expected_name,
                "Role was not found on the target Discord server.".to_string(),
            ));
        };

        if effective_level_reward_role_ids.contains(&id) {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                Some(format!("@{}", info.name)),
                format!(
                    "Role @{}: XP level milestone reward roles cannot also be configured as self-assignable or census roles.",
                    info.name
                ),
            ));
        }

        if is_restricted_role(id, Some(&info.name), effective_gcfg) {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                Some(format!("@{}", info.name)),
                format!(
                    "Role @{}: Moderation restriction roles (such as Muted, Quarantine, or Jailed) cannot be self-assigned or granted as automatic rewards.",
                    info.name
                ),
            ));
        }

        if let Err(reason) = validate_self_assignable_role_attrs(
            &SelfAssignableRoleCheckInput {
                guild_id: self.guild_id,
                role_id: id,
                managed: info.managed,
                permissions: info.permissions,
                role_position: info.position,
                bot_top_rank: live.bot_top_rank,
                supporter_role_id,
                splatted_role_id: effective_gcfg.tomato_splatted_role_id,
            },
            effective_gcfg,
        ) {
            return Ok(self.flag_role_ref(
                section,
                field,
                id_str,
                Some(format!("@{}", info.name)),
                format!("Role @{}: {reason}", info.name),
            ));
        }

        Ok(Some(id_str))
    }
}

fn opt_str_to_u64(s: &Option<String>) -> Option<u64> {
    s.as_deref()
        .and_then(|raw| parse_snowflake(raw.trim()).ok())
        .map(|nz| nz.get())
}

fn parse_u64_set(list: &[String]) -> HashSet<u64> {
    list.iter()
        .filter_map(|raw| parse_snowflake(raw.trim()).ok().map(|nz| nz.get()))
        .collect()
}

fn is_destructive_enforce_rule(rule: &PortableAutomodRule) -> bool {
    rule.tier == "enforce" && matches!(rule.action.as_str(), "timeout" | "kick" | "ban")
}

/// Collect every destructive (`timeout`/`kick`/`ban`) `enforce`-tier automod action that would be
/// added, modified, or deleted by applying `incoming_rules` over `current_rules`.
fn collect_required_enforce_actions(
    current_rules: &[PortableAutomodRule],
    incoming_rules: &[PortableAutomodRule],
) -> Vec<String> {
    let mut cur_by_key: HashMap<(String, String), Vec<&PortableAutomodRule>> = HashMap::new();
    for rule in current_rules {
        cur_by_key
            .entry((rule.name.to_ascii_lowercase(), rule.rule_type.clone()))
            .or_default()
            .push(rule);
    }
    let new_by_key: HashMap<(String, String), &PortableAutomodRule> = incoming_rules
        .iter()
        .map(|r| ((r.name.to_ascii_lowercase(), r.rule_type.clone()), r))
        .collect();

    let mut actions = BTreeSet::new();
    for (key, new_rule) in &new_by_key {
        match cur_by_key.get(key) {
            None => {
                if is_destructive_enforce_rule(new_rule) {
                    actions.insert(new_rule.action.clone());
                }
            }
            Some(cur_list) => {
                // `apply_automod_in_tx` updates the first matching row and deletes any extra rows
                // sharing the same `(lowercase_name, rule_type)` key.
                let primary = cur_list[0];
                if *primary != **new_rule {
                    if is_destructive_enforce_rule(new_rule) {
                        actions.insert(new_rule.action.clone());
                    }
                    if is_destructive_enforce_rule(primary) {
                        actions.insert(primary.action.clone());
                    }
                }
                for extra in cur_list.iter().skip(1) {
                    if is_destructive_enforce_rule(extra) {
                        actions.insert(extra.action.clone());
                    }
                }
            }
        }
    }
    for (key, cur_list) in &cur_by_key {
        if !new_by_key.contains_key(key) {
            for cur_rule in cur_list {
                if is_destructive_enforce_rule(cur_rule) {
                    actions.insert(cur_rule.action.clone());
                }
            }
        }
    }

    actions.into_iter().collect()
}

struct PreparedImport {
    resolved: PortableGuildConfigV1,
    sections_included: Vec<String>,
    missing_refs: Vec<MissingDiscordRef>,
    warnings: Vec<String>,
    changes: Vec<ConfigFieldChange>,
    discord_cache_available: bool,
    has_any_discord_refs: bool,
    rehearsal_mode: bool,
    source_guild_name: Option<String>,
    required_automod_enforce_actions: Vec<String>,
}

impl PreparedImport {
    fn requires_discord_connection(&self, state: &AppState) -> bool {
        let has_onboarding_grants = self
            .resolved
            .guild_settings
            .as_ref()
            .is_some_and(|settings| {
                settings.approval_unapproved_role_id.is_some()
                    || settings.approval_member_role_id.is_some()
                    || settings.welcome_new_in_town_role_id.is_some()
            });
        !self.discord_cache_available
            && (has_onboarding_grants
                || self.has_any_discord_refs && state.config.discord_bot_token.is_some())
    }
}

fn diff_json_object_section(
    section: &str,
    before_val: Value,
    after_val: Value,
    out: &mut Vec<ConfigFieldChange>,
) {
    let (Some(before_map), Some(after_map)) = (before_val.as_object(), after_val.as_object())
    else {
        if before_val != after_val {
            out.push(ConfigFieldChange {
                section: section.to_string(),
                field: "*".to_string(),
                before: before_val,
                after: after_val,
            });
        }
        return;
    };
    let keys: BTreeSet<&String> = before_map.keys().chain(after_map.keys()).collect();
    for key in keys {
        let b = before_map.get(key).cloned().unwrap_or(Value::Null);
        let a = after_map.get(key).cloned().unwrap_or(Value::Null);
        if b != a {
            out.push(ConfigFieldChange {
                section: section.to_string(),
                field: key.clone(),
                before: b,
                after: a,
            });
        }
    }
}

fn diff_keyed_collection<T: Serialize, F: Fn(&T) -> String>(
    section: &str,
    before: &[T],
    after: &[T],
    key_fn: F,
    out: &mut Vec<ConfigFieldChange>,
) {
    let before_map: BTreeMap<String, Value> = before
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok().map(|v| (key_fn(item), v)))
        .collect();
    let after_map: BTreeMap<String, Value> = after
        .iter()
        .filter_map(|item| serde_json::to_value(item).ok().map(|v| (key_fn(item), v)))
        .collect();
    let keys: BTreeSet<&String> = before_map.keys().chain(after_map.keys()).collect();
    for key in keys {
        let b = before_map.get(key).cloned().unwrap_or(Value::Null);
        let a = after_map.get(key).cloned().unwrap_or(Value::Null);
        if b != a {
            out.push(ConfigFieldChange {
                section: section.to_string(),
                field: key.clone(),
                before: b,
                after: a,
            });
        }
    }
}

async fn validate_and_prepare_import(
    state: &AppState,
    gid: u64,
    staff: &StaffSession,
    incoming: PortableGuildConfigV1,
    policy: MissingRefPolicy,
) -> Result<PreparedImport, ApiError> {
    let live = snapshot_live_guild(state, gid).await;
    let current = build_current_portable_config(state, gid, live.as_ref()).await?;
    let current_gcfg = state.guild_config(gid).await;
    let rehearsal_mode = current_gcfg.rehearsal_mode;

    let mut checker = RefChecker {
        guild_id: gid,
        live: live.as_ref(),
        source_names: &incoming.discord_reference_names,
        policy,
        missing_refs: Vec::new(),
        has_any_discord_refs: false,
    };

    let mut warnings: Vec<String> = Vec::new();
    let mut sections_included: Vec<String> = Vec::new();
    let mut changes: Vec<ConfigFieldChange> = Vec::new();

    if rehearsal_mode {
        warnings.push(
            "Rehearsal Mode is active on this server. Importing updates saved configuration only and never mutates Discord channels or roles."
                .to_string(),
        );
    }

    // 1. Guild Settings
    let resolved_guild_settings = if let Some(mut gs) = incoming.guild_settings {
        sections_included.push("guild_settings".to_string());
        if !(1..=10_000).contains(&gs.welcome_graduation_threshold) {
            return Err(bad_req(
                "guild_settings.welcome_graduation_threshold must be between 1 and 10,000.",
            ));
        }
        let trimmed_regex = gs.pronoun_regex.trim();
        if trimmed_regex.is_empty()
            || trimmed_regex.len() > 256
            || RegexBuilder::new(trimmed_regex)
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20)
                .build()
                .is_err()
        {
            return Err(bad_req(
                "guild_settings.pronoun_regex is invalid or exceeds the 256-character limit.",
            ));
        }
        gs.pronoun_regex = trimmed_regex.to_string();
        gs.pronoun_format_hint = gs
            .pronoun_format_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&sanitize_control_chars(s), 150));
        gs.organization_name = gs
            .organization_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&sanitize_control_chars(s), 120));

        let ob_mode = gs.onboarding_mode.trim();
        if !matches!(ob_mode, "existing_server" | "new_server") {
            return Err(bad_req(
                "guild_settings.onboarding_mode must be 'existing_server' or 'new_server'.",
            ));
        }
        gs.onboarding_mode = ob_mode.to_string();

        let emp = gs.approval_existing_member_policy.trim();
        if !matches!(emp, "new_joins_only" | "audit_only" | "enforce_all") {
            return Err(bad_req(
                "guild_settings.approval_existing_member_policy must be 'new_joins_only', 'audit_only', or 'enforce_all'.",
            ));
        }
        gs.approval_existing_member_policy = emp.to_string();

        let sam_cad = gs.sam_digest_cadence.trim();
        if !matches!(sam_cad, "off" | "daily" | "weekly" | "alerts_only") {
            return Err(bad_req(
                "guild_settings.sam_digest_cadence must be 'off', 'daily', 'weekly', or 'alerts_only'.",
            ));
        }
        gs.sam_digest_cadence = sam_cad.to_string();

        let busy = gs.busy_mode.trim();
        if !matches!(busy, "off" | "gentle" | "balanced" | "strict") {
            return Err(bad_req(
                "guild_settings.busy_mode must be 'off', 'gentle', 'balanced', or 'strict'.",
            ));
        }
        gs.busy_mode = busy.to_string();

        let had_sam_channel_in_input = gs
            .sam_report_channel_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if gs.sam_digest_cadence != "off" && !had_sam_channel_in_input {
            return Err(bad_req(
                "guild_settings.sam_report_channel_id is required when sam_digest_cadence is not 'off'.",
            ));
        }

        // Check Discord channel & category refs
        gs.approval_waiting_room_channel_id = checker.check_opt_channel(
            "guild_settings",
            "approval_waiting_room_channel_id",
            &gs.approval_waiting_room_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.welcome_wagon_report_channel_id = checker.check_opt_channel(
            "guild_settings",
            "welcome_wagon_report_channel_id",
            &gs.welcome_wagon_report_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.welcome_celebration_channel_id = checker.check_opt_channel(
            "guild_settings",
            "welcome_celebration_channel_id",
            &gs.welcome_celebration_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.mod_log_channel_id = checker.check_opt_channel(
            "guild_settings",
            "mod_log_channel_id",
            &gs.mod_log_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.flag_alert_channel_id = checker.check_opt_channel(
            "guild_settings",
            "flag_alert_channel_id",
            &gs.flag_alert_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.level_up_channel_id = checker.check_opt_channel(
            "guild_settings",
            "level_up_channel_id",
            &gs.level_up_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        gs.sam_report_channel_id = checker.check_opt_channel(
            "guild_settings",
            "sam_report_channel_id",
            &gs.sam_report_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        if gs.sam_digest_cadence != "off" && gs.sam_report_channel_id.is_none() {
            gs.sam_digest_cadence = "off".to_string();
            warnings.push(
                "SAM digest cadence was reset to 'off' because sam_report_channel_id was missing on this server."
                    .to_string(),
            );
        }

        gs.xp_excluded_channel_ids = checker.check_channel_list(
            "guild_settings",
            "xp_excluded_channel_ids",
            &gs.xp_excluded_channel_ids,
            ExpectedChannelKind::AnyNonCategory,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.xp_excluded_category_ids = checker.check_channel_list(
            "guild_settings",
            "xp_excluded_category_ids",
            &gs.xp_excluded_category_ids,
            ExpectedChannelKind::CategoryOnly,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.sam_excluded_channel_ids = checker.check_channel_list(
            "guild_settings",
            "sam_excluded_channel_ids",
            &gs.sam_excluded_channel_ids,
            ExpectedChannelKind::AnyNonCategory,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.sam_excluded_category_ids = checker.check_channel_list(
            "guild_settings",
            "sam_excluded_category_ids",
            &gs.sam_excluded_category_ids,
            ExpectedChannelKind::CategoryOnly,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.busy_exempt_channel_ids = checker.check_channel_list(
            "guild_settings",
            "busy_exempt_channel_ids",
            &gs.busy_exempt_channel_ids,
            ExpectedChannelKind::AnyNonCategory,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.busy_exempt_category_ids = checker.check_channel_list(
            "guild_settings",
            "busy_exempt_category_ids",
            &gs.busy_exempt_category_ids,
            ExpectedChannelKind::CategoryOnly,
            MAX_SNOWFLAKE_LIST,
        )?;

        // Check Discord role refs
        gs.approval_unapproved_role_id = checker.check_opt_role(
            "guild_settings",
            "approval_unapproved_role_id",
            &gs.approval_unapproved_role_id,
            false,
        )?;
        gs.approval_member_role_id = checker.check_opt_role(
            "guild_settings",
            "approval_member_role_id",
            &gs.approval_member_role_id,
            false,
        )?;
        gs.welcome_wagon_role_id = checker.check_opt_role(
            "guild_settings",
            "welcome_wagon_role_id",
            &gs.welcome_wagon_role_id,
            false,
        )?;
        gs.welcome_new_in_town_role_id = checker.check_opt_role(
            "guild_settings",
            "welcome_new_in_town_role_id",
            &gs.welcome_new_in_town_role_id,
            false,
        )?;
        gs.flag_moderator_role_ids = checker.check_role_list(
            "guild_settings",
            "flag_moderator_role_ids",
            &gs.flag_moderator_role_ids,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.restricted_role_ids = checker.check_role_list(
            "guild_settings",
            "restricted_role_ids",
            &gs.restricted_role_ids,
            MAX_SNOWFLAKE_LIST,
        )?;
        gs.tomato_splatted_role_id = if gs.tomato_splatted_role_enabled {
            checker.check_opt_role(
                "guild_settings",
                "tomato_splatted_role_id",
                &gs.tomato_splatted_role_id,
                true,
            )?
        } else {
            None
        };

        // Guard against core onboarding/staff role collisions
        let pairs: [(&str, &Option<String>, &str, &Option<String>); 5] = [
            (
                "approval_unapproved_role_id",
                &gs.approval_unapproved_role_id,
                "approval_member_role_id",
                &gs.approval_member_role_id,
            ),
            (
                "approval_unapproved_role_id",
                &gs.approval_unapproved_role_id,
                "welcome_new_in_town_role_id",
                &gs.welcome_new_in_town_role_id,
            ),
            (
                "approval_unapproved_role_id",
                &gs.approval_unapproved_role_id,
                "welcome_wagon_role_id",
                &gs.welcome_wagon_role_id,
            ),
            (
                "welcome_wagon_role_id",
                &gs.welcome_wagon_role_id,
                "welcome_new_in_town_role_id",
                &gs.welcome_new_in_town_role_id,
            ),
            (
                "approval_member_role_id",
                &gs.approval_member_role_id,
                "welcome_new_in_town_role_id",
                &gs.welcome_new_in_town_role_id,
            ),
        ];
        for (a_name, a_val, b_name, b_val) in pairs {
            if a_val.is_some() && a_val == b_val {
                return Err(bad_req(format!(
                    "guild_settings.{a_name} and guild_settings.{b_name} cannot reference the same role."
                )));
            }
        }
        if let Some(ref splatted) = gs.tomato_splatted_role_id {
            let reserved = [
                gs.approval_unapproved_role_id.as_deref(),
                gs.approval_member_role_id.as_deref(),
                gs.welcome_wagon_role_id.as_deref(),
                gs.welcome_new_in_town_role_id.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|r| r == splatted)
                || gs.flag_moderator_role_ids.iter().any(|r| r == splatted)
                || gs.restricted_role_ids.iter().any(|r| r == splatted);
            if reserved {
                return Err(bad_req(
                    "guild_settings.tomato_splatted_role_id cannot reuse a staff, restricted, or onboarding role.",
                ));
            }
        }

        if let Some(ref cur_gs) = current.guild_settings {
            diff_json_object_section(
                "guild_settings",
                serde_json::to_value(cur_gs).unwrap_or(Value::Null),
                serde_json::to_value(&gs).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(gs)
    } else {
        None
    };

    // Build effective GuildConfig reflecting any imported `guild_settings` role bindings so
    // downstream XP level reward, self-role, and census role safety checks catch collisions
    // both against existing config and within the same portable import payload.
    let mut effective_gcfg = (*current_gcfg).clone();
    if let Some(ref gs) = resolved_guild_settings {
        effective_gcfg.approval_unapproved_role_id =
            opt_str_to_u64(&gs.approval_unapproved_role_id);
        effective_gcfg.approval_member_role_id = opt_str_to_u64(&gs.approval_member_role_id);
        effective_gcfg.welcome_wagon_role_id = opt_str_to_u64(&gs.welcome_wagon_role_id);
        effective_gcfg.welcome_new_in_town_role_id =
            opt_str_to_u64(&gs.welcome_new_in_town_role_id);
        effective_gcfg.tomato_splatted_role_id = opt_str_to_u64(&gs.tomato_splatted_role_id);
        effective_gcfg.flag_moderator_role_ids = parse_u64_set(&gs.flag_moderator_role_ids);
        effective_gcfg.restricted_role_ids = parse_u64_set(&gs.restricted_role_ids);
        // RefChecker reports missing IDs in preview; evaluate assignability for the roles that actually exist.
        let role_ids: Vec<_> = [
            effective_gcfg.approval_unapproved_role_id,
            effective_gcfg.approval_member_role_id,
            effective_gcfg.welcome_new_in_town_role_id,
        ]
        .into_iter()
        .flatten()
        .filter(|id| {
            live.as_ref()
                .is_some_and(|snap| snap.roles.contains_key(id))
        })
        .collect();
        super::validate_onboarding_bindings(state, gid, staff, &effective_gcfg, &role_ids).await?;
    }
    let (supporter_role_id, _) = resolve_reserved_extra_roles(state, gid).await;

    // 2. XP Settings, Level Rewards & Role Multipliers
    let resolved_xp = if let Some(mut xp) = incoming.xp {
        sections_included.push("xp".to_string());
        let s = &mut xp.settings;
        if !(0..=1000).contains(&s.message_xp_min)
            || !(0..=1000).contains(&s.message_xp_max)
            || s.message_xp_max < s.message_xp_min
        {
            return Err(bad_req(
                "xp.settings: message_xp_min/max must be between 0 and 1000 with max >= min.",
            ));
        }
        if !(5..=3600).contains(&s.message_cooldown_seconds) {
            return Err(bad_req(
                "xp.settings.message_cooldown_seconds must be between 5 and 3600.",
            ));
        }
        if !(0..=500).contains(&s.message_min_length) {
            return Err(bad_req(
                "xp.settings.message_min_length must be between 0 and 500.",
            ));
        }
        if !(0..=MAX_SOURCE_DAILY_CAP).contains(&s.message_daily_cap)
            || !(0..=MAX_SOURCE_DAILY_CAP).contains(&s.voice_daily_cap)
            || !(0..=MAX_SOURCE_DAILY_CAP).contains(&s.reaction_daily_cap)
        {
            return Err(bad_req(format!(
                "xp.settings daily caps must be between 0 and {MAX_SOURCE_DAILY_CAP}."
            )));
        }
        if !(0..=1000).contains(&s.voice_xp_per_interval) {
            return Err(bad_req(
                "xp.settings.voice_xp_per_interval must be between 0 and 1000.",
            ));
        }
        if !(1..=60).contains(&s.voice_interval_minutes) {
            return Err(bad_req(
                "xp.settings.voice_interval_minutes must be between 1 and 60.",
            ));
        }
        if !(1..=50).contains(&s.voice_min_channel_members) {
            return Err(bad_req(
                "xp.settings.voice_min_channel_members must be between 1 and 50.",
            ));
        }
        if !(0..=500).contains(&s.reaction_xp_min)
            || !(0..=500).contains(&s.reaction_xp_max)
            || s.reaction_xp_max < s.reaction_xp_min
        {
            return Err(bad_req(
                "xp.settings: reaction_xp_min/max must be between 0 and 500 with max >= min.",
            ));
        }
        if !(5..=3600).contains(&s.reaction_cooldown_seconds) {
            return Err(bad_req(
                "xp.settings.reaction_cooldown_seconds must be between 5 and 3600.",
            ));
        }
        if !(100..=1_000_000).contains(&s.admin_daily_award_cap) {
            return Err(bad_req(
                "xp.settings.admin_daily_award_cap must be between 100 and 1,000,000.",
            ));
        }
        s.excluded_role_ids = checker.check_role_list(
            "xp.settings",
            "excluded_role_ids",
            &s.excluded_role_ids,
            100,
        )?;

        if xp.level_rewards.len() > MAX_XP_LEVEL_REWARDS {
            return Err(bad_req(format!(
                "xp.level_rewards cannot exceed {MAX_XP_LEVEL_REWARDS} entries."
            )));
        }
        let mut seen_levels = HashSet::new();
        let mut clean_rewards = Vec::new();
        for reward in xp.level_rewards {
            if !(2..=MAX_ACHIEVABLE_LEVEL).contains(&reward.level) {
                return Err(bad_req(format!(
                    "xp.level_rewards level must be between 2 and {MAX_ACHIEVABLE_LEVEL}."
                )));
            }
            if !(0..=100_000).contains(&reward.bonus_coins) {
                return Err(bad_req(
                    "xp.level_rewards.bonus_coins must be between 0 and 100,000.",
                ));
            }
            if !seen_levels.insert(reward.level) {
                return Err(bad_req(format!(
                    "xp.level_rewards contains duplicate level {}.",
                    reward.level
                )));
            }
            let field = format!("level_{}.role_id", reward.level);
            if let Some(valid_role) = checker.check_level_reward_role(
                "xp.level_rewards",
                &field,
                &reward.role_id,
                &effective_gcfg,
                supporter_role_id,
            )? {
                clean_rewards.push(PortableLevelReward {
                    level: reward.level,
                    role_id: valid_role,
                    bonus_coins: reward.bonus_coins,
                });
            }
        }
        clean_rewards.sort_by_key(|r| r.level);
        xp.level_rewards = clean_rewards;

        if xp.role_multipliers.len() > MAX_XP_ROLE_MULTIPLIERS {
            return Err(bad_req(format!(
                "xp.role_multipliers cannot exceed {MAX_XP_ROLE_MULTIPLIERS} entries."
            )));
        }
        let mut seen_mult_roles = HashSet::new();
        let mut clean_mults = Vec::new();
        for mult in xp.role_multipliers {
            if !mult.multiplier.is_finite()
                || !(MIN_MULTIPLIER..=MAX_MULTIPLIER).contains(&mult.multiplier)
            {
                return Err(bad_req(format!(
                    "xp.role_multipliers.multiplier must be between {MIN_MULTIPLIER} and {MAX_MULTIPLIER}."
                )));
            }
            let rounded = (mult.multiplier * 100.0).round() / 100.0;
            let trimmed_rid = mult.role_id.trim().to_string();
            let parsed_nz = parse_snowflake(&trimmed_rid)
                .map_err(|msg| bad_req(format!("xp.role_multipliers.role_id: {msg}")))?;
            if !seen_mult_roles.insert(parsed_nz.get()) {
                return Err(bad_req(format!(
                    "xp.role_multipliers contains duplicate role_id '{}'.",
                    parsed_nz.get()
                )));
            }
            if let Some(valid_role) = checker.check_opt_role(
                "xp.role_multipliers",
                "role_id",
                &Some(trimmed_rid),
                false,
            )? {
                clean_mults.push(PortableRoleMultiplier {
                    role_id: valid_role,
                    multiplier: rounded,
                });
            }
        }
        clean_mults.sort_by(|a, b| {
            b.multiplier
                .total_cmp(&a.multiplier)
                .then_with(|| a.role_id.cmp(&b.role_id))
        });
        xp.role_multipliers = clean_mults;

        if let Some(ref cur_xp) = current.xp {
            diff_json_object_section(
                "xp.settings",
                serde_json::to_value(&cur_xp.settings).unwrap_or(Value::Null),
                serde_json::to_value(&xp.settings).unwrap_or(Value::Null),
                &mut changes,
            );
            diff_keyed_collection(
                "xp.level_rewards",
                &cur_xp.level_rewards,
                &xp.level_rewards,
                |r| format!("level_{}", r.level),
                &mut changes,
            );
            diff_keyed_collection(
                "xp.role_multipliers",
                &cur_xp.role_multipliers,
                &xp.role_multipliers,
                |m| format!("role_{}", m.role_id),
                &mut changes,
            );
        }
        Some(xp)
    } else {
        None
    };

    // Effective XP level reward role IDs after this import (used to block self-role/census overlap).
    let effective_level_reward_role_ids: HashSet<u64> = if let Some(ref xp) = resolved_xp {
        xp.level_rewards
            .iter()
            .filter_map(|r| parse_snowflake(r.role_id.trim()).ok().map(|nz| nz.get()))
            .collect()
    } else {
        current
            .xp
            .as_ref()
            .map(|xp| {
                xp.level_rewards
                    .iter()
                    .filter_map(|r| parse_snowflake(r.role_id.trim()).ok().map(|nz| nz.get()))
                    .collect()
            })
            .unwrap_or_default()
    };

    // 3. Q&A Settings
    let resolved_qa = if let Some(mut qa) = incoming.qa {
        sections_included.push("qa".to_string());
        let check_update = db::qa::settings::QaSettingsUpdate {
            enabled: qa.enabled,
            public_web_enabled: qa.public_web_enabled,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: qa.forum_sync_enabled,
            forum_auto_archive_on_close: qa.forum_auto_archive_on_close,
            escalation_enabled: qa.escalation_enabled,
            xp_awards_enabled: qa.xp_awards_enabled,
            xp_accepted_answer: qa.xp_accepted_answer,
            xp_highly_voted_question: qa.xp_highly_voted_question,
            xp_highly_voted_answer: qa.xp_highly_voted_answer,
            highly_voted_question_threshold: qa.highly_voted_question_threshold,
            highly_voted_answer_threshold: qa.highly_voted_answer_threshold,
            questions_per_day: qa.questions_per_day,
            answers_per_day: qa.answers_per_day,
        };
        check_update
            .validate()
            .map_err(|e| bad_req(format!("qa: {e}")))?;

        qa.mod_alert_channel_id = checker.check_opt_channel(
            "qa",
            "mod_alert_channel_id",
            &qa.mod_alert_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        qa.helper_channel_id = checker.check_opt_channel(
            "qa",
            "helper_channel_id",
            &qa.helper_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        qa.default_forum_channel_id = checker.check_opt_channel(
            "qa",
            "default_forum_channel_id",
            &qa.default_forum_channel_id,
            ExpectedChannelKind::ForumOnly,
        )?;
        qa.helper_role_id =
            checker.check_opt_role("qa", "helper_role_id", &qa.helper_role_id, false)?;

        if let Some(ref cur_qa) = current.qa {
            diff_json_object_section(
                "qa",
                serde_json::to_value(cur_qa).unwrap_or(Value::Null),
                serde_json::to_value(&qa).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(qa)
    } else {
        None
    };

    // 4. Suggestion Settings
    let resolved_suggestions = if let Some(mut sug) = incoming.suggestions {
        sections_included.push("suggestions".to_string());
        let check_update = db::suggestions::settings::SuggestionSettingsUpdate {
            enabled: sug.enabled,
            require_approval: sug.require_approval,
            board_channel_id: None,
            mod_alert_channel_id: None,
            auto_create_discussion_thread: sug.auto_create_discussion_thread,
            allow_anonymous: sug.allow_anonymous,
            suggestions_per_day: sug.suggestions_per_day,
        };
        check_update
            .validate()
            .map_err(|e| bad_req(format!("suggestions: {e}")))?;

        sug.board_channel_id = checker.check_opt_channel(
            "suggestions",
            "board_channel_id",
            &sug.board_channel_id,
            ExpectedChannelKind::TextNewsOrForum,
        )?;
        sug.mod_alert_channel_id = checker.check_opt_channel(
            "suggestions",
            "mod_alert_channel_id",
            &sug.mod_alert_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;

        if let Some(ref cur_sug) = current.suggestions {
            diff_json_object_section(
                "suggestions",
                serde_json::to_value(cur_sug).unwrap_or(Value::Null),
                serde_json::to_value(&sug).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(sug)
    } else {
        None
    };

    // 5. Ask-a-Mod Settings
    let resolved_ask_mod = if let Some(mut am) = incoming.ask_mod {
        sections_included.push("ask_mod".to_string());
        am.welcome_message = am
            .welcome_message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&sanitize_control_chars(s), WELCOME_MSG_MAX_LEN));
        let check_update = db::ask_mod::settings::AskModSettingsUpdate {
            enabled: am.enabled,
            parent_channel_id: None,
            staff_alert_channel_id: None,
            ping_role_ids: am.ping_role_ids.clone(),
            max_open_per_user: am.max_open_per_user,
            cooldown_minutes: am.cooldown_minutes,
            auto_archive_minutes: am.auto_archive_minutes,
            welcome_message: am.welcome_message.clone(),
            dm_on_close: am.dm_on_close,
        };
        check_update
            .validate()
            .map_err(|e| bad_req(format!("ask_mod: {e}")))?;

        let check_sla = db::ask_mod::settings::AskModSlaSettingsUpdate {
            sla_reminder_enabled: am.sla_reminder_enabled,
            sla_minutes: am.sla_minutes,
            sla_alert_channel_id: None,
            sla_alert_role_id: None,
        };
        check_sla
            .validate()
            .map_err(|e| bad_req(format!("ask_mod: {e}")))?;

        am.parent_channel_id = checker.check_opt_channel(
            "ask_mod",
            "parent_channel_id",
            &am.parent_channel_id,
            ExpectedChannelKind::TextOnly,
        )?;
        am.staff_alert_channel_id = checker.check_opt_channel(
            "ask_mod",
            "staff_alert_channel_id",
            &am.staff_alert_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        am.ping_role_ids =
            checker.check_role_list("ask_mod", "ping_role_ids", &am.ping_role_ids, 20)?;
        am.sla_alert_channel_id = checker.check_opt_channel(
            "ask_mod",
            "sla_alert_channel_id",
            &am.sla_alert_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        am.sla_alert_role_id =
            checker.check_opt_role("ask_mod", "sla_alert_role_id", &am.sla_alert_role_id, false)?;

        if let Some(ref cur_am) = current.ask_mod {
            diff_json_object_section(
                "ask_mod",
                serde_json::to_value(cur_am).unwrap_or(Value::Null),
                serde_json::to_value(&am).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(am)
    } else {
        None
    };

    // 6. Automod Rules & Escalation Tiers
    let mut required_automod_enforce_actions: Vec<String> = Vec::new();
    let resolved_automod = if let Some(auto) = incoming.automod {
        sections_included.push("automod".to_string());
        if auto.rules.len() as i64 > MAX_AUTOMOD_RULES_PER_GUILD {
            return Err(bad_req(format!(
                "automod.rules cannot exceed {MAX_AUTOMOD_RULES_PER_GUILD} rules per server."
            )));
        }
        let mut clean_rules = Vec::with_capacity(auto.rules.len());
        let mut seen_rule_keys = HashSet::new();
        for mut rule in auto.rules {
            let rule_label = sanitize_control_chars(&rule.name);
            let ch_field = format!("{rule_label}.exempt_channel_ids");
            let role_field = format!("{rule_label}.exempt_role_ids");
            rule.exempt_channel_ids = checker.check_channel_list(
                "automod.rules",
                &ch_field,
                &rule.exempt_channel_ids,
                ExpectedChannelKind::AnyNonCategory,
                100,
            )?;
            rule.exempt_role_ids = checker.check_role_list(
                "automod.rules",
                &role_field,
                &rule.exempt_role_ids,
                100,
            )?;
            let input = AutomodRuleInput {
                name: rule.name.clone(),
                rule_type: rule.rule_type.clone(),
                pattern: rule.pattern.clone(),
                config_json: rule.config_json.clone(),
                tier: rule.tier.clone(),
                action: rule.action.clone(),
                action_duration_minutes: rule.action_duration_minutes,
                track: rule.track.clone(),
                exempt_channel_ids: rule.exempt_channel_ids.clone(),
                exempt_role_ids: rule.exempt_role_ids.clone(),
                enabled: rule.enabled,
            };
            let canonical = validate_and_canonicalize_rule_payload(&input)
                .map_err(|e| bad_req(format!("automod.rules: {e}")))?;
            let clean_name = canonical["name"].as_str().unwrap_or(&rule.name).to_string();
            let clean_type = canonical["rule_type"]
                .as_str()
                .unwrap_or(&rule.rule_type)
                .to_string();
            let dedup_key = (clean_name.to_ascii_lowercase(), clean_type.clone());
            if !seen_rule_keys.insert(dedup_key) {
                return Err(bad_req(format!(
                    "automod.rules contains duplicate rule '{clean_name}' ({clean_type})."
                )));
            }
            clean_rules.push(PortableAutomodRule {
                name: clean_name,
                rule_type: clean_type,
                pattern: canonical["pattern"].as_str().unwrap_or("").to_string(),
                config_json: canonical["config"].clone(),
                tier: canonical["tier"].as_str().unwrap_or("shadow").to_string(),
                action: canonical["action"].as_str().unwrap_or("warn").to_string(),
                action_duration_minutes: canonical["action_duration_minutes"].as_i64(),
                track: canonical["track"].as_str().unwrap_or("content").to_string(),
                exempt_channel_ids: rule.exempt_channel_ids,
                exempt_role_ids: rule.exempt_role_ids,
                enabled: rule.enabled,
            });
        }

        let mut track_counts: HashMap<String, i64> = HashMap::new();
        let mut seen_tier_keys = HashSet::new();
        let mut clean_tiers = Vec::with_capacity(auto.escalation_tiers.len());
        for tier in auto.escalation_tiers {
            let track = tier.track.trim().to_ascii_lowercase();
            if !VALID_TRACKS.contains(&track.as_str()) {
                return Err(bad_req(
                    "automod.escalation_tiers.track must be 'content' or 'conduct'.",
                ));
            }
            let count = track_counts.entry(track.clone()).or_insert(0);
            *count += 1;
            if *count > MAX_ESCALATION_TIERS_PER_TRACK {
                return Err(bad_req(format!(
                    "automod.escalation_tiers cannot exceed {MAX_ESCALATION_TIERS_PER_TRACK} tiers per track."
                )));
            }
            if !(1..=50).contains(&tier.tier_order) {
                return Err(bad_req(
                    "automod.escalation_tiers.tier_order must be between 1 and 50.",
                ));
            }
            if !seen_tier_keys.insert((track.clone(), tier.tier_order)) {
                return Err(bad_req(format!(
                    "automod.escalation_tiers contains duplicate tier_order {} on track '{track}'.",
                    tier.tier_order
                )));
            }
            if !tier.severity_threshold.is_finite()
                || tier.severity_threshold <= 0.0
                || tier.severity_threshold > 1000.0
            {
                return Err(bad_req(
                    "automod.escalation_tiers.severity_threshold must be between 0.5 and 1000.",
                ));
            }
            let action = tier.recommended_action.trim().to_ascii_lowercase();
            if !VALID_ACTIONS.contains(&action.as_str()) {
                return Err(bad_req(
                    "automod.escalation_tiers.recommended_action must be warn, timeout, kick, or ban.",
                ));
            }
            if let Some(m) = tier.duration_minutes
                && !(1..=525_600).contains(&m)
            {
                return Err(bad_req(
                    "automod.escalation_tiers.duration_minutes must be between 1 and 525,600.",
                ));
            }
            let label = sanitize_control_chars(&tier.label);
            if label.is_empty() || label.chars().count() > 80 {
                return Err(bad_req(
                    "automod.escalation_tiers.label must be between 1 and 80 characters.",
                ));
            }
            clean_tiers.push(PortableEscalationTier {
                track,
                tier_order: tier.tier_order,
                severity_threshold: tier.severity_threshold,
                recommended_action: action,
                duration_minutes: tier.duration_minutes,
                label,
            });
        }
        clean_tiers.sort_by(|a, b| {
            a.track
                .cmp(&b.track)
                .then_with(|| a.tier_order.cmp(&b.tier_order))
        });

        let resolved = PortableAutomodSection {
            rules: clean_rules,
            escalation_tiers: clean_tiers,
        };
        let current_rules = current
            .automod
            .as_ref()
            .map(|a| a.rules.as_slice())
            .unwrap_or(&[]);
        required_automod_enforce_actions =
            collect_required_enforce_actions(current_rules, &resolved.rules);
        if let Some(ref cur_auto) = current.automod {
            diff_keyed_collection(
                "automod.rules",
                &cur_auto.rules,
                &resolved.rules,
                |r| format!("{} ({})", r.name, r.rule_type),
                &mut changes,
            );
            diff_keyed_collection(
                "automod.escalation_tiers",
                &cur_auto.escalation_tiers,
                &resolved.escalation_tiers,
                |t| format!("{}:tier_{}", t.track, t.tier_order),
                &mut changes,
            );
        }
        Some(resolved)
    } else {
        None
    };

    // 7. Safety Flag Settings
    let resolved_safety_flags = if let Some(sf) = incoming.safety_flags {
        sections_included.push("safety_flags".to_string());
        let check_input = SafetyFlagSettingsInput {
            daily_flag_cap: sf.daily_flag_cap,
            velocity_escalation_enabled: sf.velocity_escalation_enabled,
            velocity_window_minutes: sf.velocity_window_minutes,
            velocity_threshold: sf.velocity_threshold,
            velocity_distinct_reporters_min: sf.velocity_distinct_reporters_min,
            velocity_cooldown_minutes: sf.velocity_cooldown_minutes,
            repeat_pattern_enabled: sf.repeat_pattern_enabled,
            burst_window_minutes: sf.burst_window_minutes,
            burst_threshold: sf.burst_threshold,
            cross_channel_window_minutes: sf.cross_channel_window_minutes,
            cross_channel_threshold: sf.cross_channel_threshold,
            false_alarm_window_days: sf.false_alarm_window_days,
            false_alarm_threshold: sf.false_alarm_threshold,
            pattern_alert_cooldown_minutes: sf.pattern_alert_cooldown_minutes,
            auto_restrict_enabled: sf.auto_restrict_enabled,
            auto_restrict_false_alarm_threshold: sf.auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold: sf.auto_restrict_burst_threshold,
            auto_restrict_duration_hours: sf.auto_restrict_duration_hours,
            default_manual_restriction_hours: sf.default_manual_restriction_hours,
            dm_on_restriction_change: sf.dm_on_restriction_change,
        };
        db::flag_abuse::validate_settings_input(&check_input)
            .map_err(|e| bad_req(format!("safety_flags: {e}")))?;

        if let Some(ref cur_sf) = current.safety_flags {
            diff_json_object_section(
                "safety_flags",
                serde_json::to_value(cur_sf).unwrap_or(Value::Null),
                serde_json::to_value(&sf).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(sf)
    } else {
        None
    };

    // 8. Goose Settings
    let resolved_goose = if let Some(mut goose) = incoming.goose {
        sections_included.push("goose".to_string());
        if !goose.spawn_chance.is_finite() || !(0.0..=1.0).contains(&goose.spawn_chance) {
            return Err(bad_req("goose.spawn_chance must be between 0.0 and 1.0."));
        }
        if !(15..=360).contains(&goose.base_duration_minutes) {
            return Err(bad_req(
                "goose.base_duration_minutes must be between 15 and 360.",
            ));
        }
        if goose.max_duration_minutes < goose.base_duration_minutes
            || goose.max_duration_minutes > 720
        {
            return Err(bad_req(
                "goose.max_duration_minutes must be between base_duration_minutes and 720.",
            ));
        }
        if !(30..=3600).contains(&goose.feed_cooldown_seconds) {
            return Err(bad_req(
                "goose.feed_cooldown_seconds must be between 30 and 3600.",
            ));
        }
        if !(1..=60).contains(&goose.action_interval_min_minutes) {
            return Err(bad_req(
                "goose.action_interval_min_minutes must be between 1 and 60.",
            ));
        }
        if goose.action_interval_max_minutes < goose.action_interval_min_minutes
            || goose.action_interval_max_minutes > 120
        {
            return Err(bad_req(
                "goose.action_interval_max_minutes must be between action_interval_min_minutes and 120.",
            ));
        }
        if !(1..=720).contains(&goose.ammo_expiry_hours) {
            return Err(bad_req(
                "goose.ammo_expiry_hours must be between 1 and 720.",
            ));
        }
        goose.channel_id = checker.check_opt_channel(
            "goose",
            "channel_id",
            &goose.channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;

        if let Some(ref cur_goose) = current.goose {
            diff_json_object_section(
                "goose",
                serde_json::to_value(cur_goose).unwrap_or(Value::Null),
                serde_json::to_value(&goose).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(goose)
    } else {
        None
    };

    // 9. Public Leaderboard Settings
    let resolved_public_leaderboard = if let Some(plb) = incoming.public_leaderboard {
        sections_included.push("public_leaderboard".to_string());
        if let Some(ref cur_plb) = current.public_leaderboard {
            diff_json_object_section(
                "public_leaderboard",
                serde_json::to_value(cur_plb).unwrap_or(Value::Null),
                serde_json::to_value(&plb).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(plb)
    } else {
        None
    };

    // 10a. Check-in & Falling-Off Settings
    let resolved_checkins = if let Some(mut ci) = incoming.checkins {
        sections_included.push("checkins".to_string());
        if ci.checkin_delays_hours.is_empty() || ci.checkin_delays_hours.len() > 3 {
            return Err(bad_req(
                "checkins.checkin_delays_hours must contain between 1 and 3 intervals.",
            ));
        }
        let mut prev = 0i32;
        for &h in &ci.checkin_delays_hours {
            if !(1..=720).contains(&h) || h <= prev {
                return Err(bad_req(
                    "checkins.checkin_delays_hours must be strictly increasing values between 1 and 720.",
                ));
            }
            prev = h;
        }
        if ci.checkin_templates.len() > 3 {
            return Err(bad_req(
                "checkins.checkin_templates can contain at most 3 templates.",
            ));
        }
        let cleaned_tpls: Vec<String> = ci
            .checkin_templates
            .iter()
            .map(|s| s.trim().to_string())
            .collect();
        for tpl in &cleaned_tpls {
            if tpl.chars().count() > 1000 {
                return Err(bad_req(
                    "Each checkins.checkin_templates entry must be 1,000 characters or fewer.",
                ));
            }
        }
        ci.checkin_templates = cleaned_tpls;
        if !(1..=60).contains(&ci.falling_off_days) {
            return Err(bad_req(
                "checkins.falling_off_days must be between 1 and 60.",
            ));
        }
        ci.falling_off_channel_id = checker.check_opt_channel(
            "checkins",
            "falling_off_channel_id",
            &ci.falling_off_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;

        if let Some(ref cur_ci) = current.checkins {
            diff_json_object_section(
                "checkins",
                serde_json::to_value(cur_ci).unwrap_or(Value::Null),
                serde_json::to_value(&ci).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(ci)
    } else {
        None
    };

    // 10b. Birthday & Scheduled Announcement Settings
    let resolved_birthdays = if let Some(mut bd) = incoming.birthdays {
        sections_included.push("birthdays".to_string());
        let canonical_tz =
            db::announcements::validate_iana_timezone_db(&state.pool, &bd.guild_timezone)
                .await
                .map_err(|e| bad_req(format!("birthdays.guild_timezone: {e}")))?;
        bd.guild_timezone = canonical_tz;
        if !(0..=23).contains(&bd.birthday_announce_hour) {
            return Err(bad_req(
                "birthdays.birthday_announce_hour must be between 0 and 23.",
            ));
        }
        let clean_tpl = sanitize_control_chars(&bd.birthday_message_template);
        if clean_tpl.chars().count() > BIRTHDAY_TEMPLATE_MAX_LEN {
            return Err(bad_req(format!(
                "birthdays.birthday_message_template cannot exceed {BIRTHDAY_TEMPLATE_MAX_LEN} characters."
            )));
        }
        bd.birthday_message_template = if clean_tpl.is_empty() {
            DEFAULT_BIRTHDAY_TEMPLATE.to_string()
        } else {
            clean_tpl
        };
        let had_bday_channel = bd
            .birthday_channel_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if bd.birthday_announcements_enabled && !had_bday_channel {
            return Err(bad_req(
                "birthdays.birthday_channel_id is required when birthday_announcements_enabled is true.",
            ));
        }
        bd.birthday_channel_id = checker.check_opt_channel(
            "birthdays",
            "birthday_channel_id",
            &bd.birthday_channel_id,
            ExpectedChannelKind::TextOrNews,
        )?;
        if bd.birthday_announcements_enabled && bd.birthday_channel_id.is_none() {
            bd.birthday_announcements_enabled = false;
            warnings.push(
                "Birthday announcements were disabled because birthday_channel_id was missing on this server."
                    .to_string(),
            );
        }

        if let Some(ref cur_bd) = current.birthdays {
            diff_json_object_section(
                "birthdays",
                serde_json::to_value(cur_bd).unwrap_or(Value::Null),
                serde_json::to_value(&bd).unwrap_or(Value::Null),
                &mut changes,
            );
        }
        Some(bd)
    } else {
        None
    };

    // 11a. Self-Role Groups & Options
    let resolved_self_roles = if let Some(groups) = incoming.self_roles {
        sections_included.push("self_roles".to_string());
        if groups.len() as i64 > MAX_SELF_ROLE_GROUPS_PER_GUILD {
            return Err(bad_req(format!(
                "self_roles cannot exceed {MAX_SELF_ROLE_GROUPS_PER_GUILD} groups per server."
            )));
        }
        let mut seen_group_names = HashSet::new();
        let mut clean_groups = Vec::with_capacity(groups.len());
        for g in groups {
            let name = g.name.trim().to_string();
            if name.is_empty() || name.chars().count() > 80 {
                return Err(bad_req(
                    "self_roles group name must be between 1 and 80 characters.",
                ));
            }
            if !seen_group_names.insert(name.to_ascii_lowercase()) {
                return Err(bad_req(format!(
                    "self_roles contains duplicate group name '{name}'."
                )));
            }
            let description = g.description.trim().to_string();
            if description.chars().count() > 300 {
                return Err(bad_req(
                    "self_roles group description cannot exceed 300 characters.",
                ));
            }
            let (mode, max_sel) =
                db::onboarding::validate_selection_mode(&g.selection_mode, g.max_selections)
                    .map_err(|e| bad_req(format!("self_roles.{name}: {e}")))?;

            if g.options.len() as i64 > MAX_SELF_ROLE_OPTIONS_PER_GROUP {
                return Err(bad_req(format!(
                    "self_roles.{name} cannot exceed {MAX_SELF_ROLE_OPTIONS_PER_GROUP} options."
                )));
            }
            let mut seen_role_ids = HashSet::new();
            let mut clean_opts = Vec::with_capacity(g.options.len());
            for o in g.options {
                let label = o.label.trim().to_string();
                if label.is_empty() || label.chars().count() > 80 {
                    return Err(bad_req(format!(
                        "self_roles.{name} option label must be between 1 and 80 characters."
                    )));
                }
                let opt_desc = o.description.trim().to_string();
                if opt_desc.chars().count() > 100 {
                    return Err(bad_req(format!(
                        "self_roles.{name}.{label} description cannot exceed 100 characters."
                    )));
                }
                let emoji = db::onboarding::clean_optional_emoji(o.emoji.as_deref())
                    .map_err(|e| bad_req(format!("self_roles.{name}.{label}: {e}")))?;
                let parsed_nz = parse_snowflake(o.role_id.trim())
                    .map_err(|msg| bad_req(format!("self_roles.{name}.{label}.role_id: {msg}")))?;
                if !seen_role_ids.insert(parsed_nz.get()) {
                    return Err(bad_req(format!(
                        "self_roles.{name} contains duplicate role_id '{}'.",
                        parsed_nz.get()
                    )));
                }
                let field_path = format!("{name}.{label}.role_id");
                if let Some(valid_rid) = checker.check_self_assignable_role(
                    "self_roles",
                    &field_path,
                    &Some(o.role_id),
                    &effective_gcfg,
                    supporter_role_id,
                    &effective_level_reward_role_ids,
                )? {
                    clean_opts.push(PortableSelfRoleOption {
                        role_id: valid_rid,
                        label,
                        description: opt_desc,
                        emoji,
                        sort_order: o.sort_order,
                    });
                }
            }
            clean_groups.push(PortableSelfRoleGroup {
                name,
                description,
                selection_mode: mode,
                max_selections: max_sel,
                sort_order: g.sort_order,
                is_enabled: g.is_enabled,
                options: clean_opts,
            });
        }

        if let Some(ref cur_sr) = current.self_roles {
            diff_keyed_collection(
                "self_roles",
                cur_sr,
                &clean_groups,
                |g| g.name.to_ascii_lowercase(),
                &mut changes,
            );
        }
        Some(clean_groups)
    } else {
        None
    };

    // 11b. Onboarding Census Settings, Categories & Options
    let resolved_census = if let Some(census) = incoming.census {
        sections_included.push("census".to_string());
        let intro = census.settings.intro_text.trim().to_string();
        if intro.chars().count() > 500 {
            return Err(bad_req(
                "census.settings.intro_text cannot exceed 500 characters.",
            ));
        }
        let clean_settings = PortableCensusSettings {
            enabled: census.settings.enabled,
            prompt_in_welcome_dm: census.settings.prompt_in_welcome_dm,
            intro_text: if intro.is_empty() {
                DEFAULT_CENSUS_INTRO.to_string()
            } else {
                intro
            },
        };
        if census.categories.len() as i64 > MAX_CENSUS_CATEGORIES_PER_GUILD {
            return Err(bad_req(format!(
                "census.categories cannot exceed {MAX_CENSUS_CATEGORIES_PER_GUILD} categories per server."
            )));
        }
        let mut seen_cat_names = HashSet::new();
        let mut clean_cats = Vec::with_capacity(census.categories.len());
        for cat in census.categories {
            let name = cat.name.trim().to_string();
            if name.is_empty() || name.chars().count() > 80 {
                return Err(bad_req(
                    "census category name must be between 1 and 80 characters.",
                ));
            }
            if !seen_cat_names.insert(name.to_ascii_lowercase()) {
                return Err(bad_req(format!(
                    "census.categories contains duplicate category name '{name}'."
                )));
            }
            let prompt = cat.prompt.trim().to_string();
            if prompt.chars().count() > 200 {
                return Err(bad_req(
                    "census category prompt cannot exceed 200 characters.",
                ));
            }
            let (mode, max_sel) =
                db::onboarding::validate_selection_mode(&cat.selection_mode, cat.max_selections)
                    .map_err(|e| bad_req(format!("census.{name}: {e}")))?;

            if cat.options.len() as i64 > MAX_CENSUS_OPTIONS_PER_CATEGORY {
                return Err(bad_req(format!(
                    "census.{name} cannot exceed {MAX_CENSUS_OPTIONS_PER_CATEGORY} options."
                )));
            }
            let mut clean_opts = Vec::with_capacity(cat.options.len());
            for opt in cat.options {
                let label = opt.label.trim().to_string();
                if label.is_empty() || label.chars().count() > 80 {
                    return Err(bad_req(format!(
                        "census.{name} option label must be between 1 and 80 characters."
                    )));
                }
                let opt_desc = opt.description.trim().to_string();
                if opt_desc.chars().count() > 100 {
                    return Err(bad_req(format!(
                        "census.{name}.{label} description cannot exceed 100 characters."
                    )));
                }
                let emoji = db::onboarding::clean_optional_emoji(opt.emoji.as_deref())
                    .map_err(|e| bad_req(format!("census.{name}.{label}: {e}")))?;
                let field_path = format!("{name}.{label}.role_id");
                let role_id = checker.check_self_assignable_role(
                    "census",
                    &field_path,
                    &opt.role_id,
                    &effective_gcfg,
                    supporter_role_id,
                    &effective_level_reward_role_ids,
                )?;
                clean_opts.push(PortableCensusOption {
                    label,
                    description: opt_desc,
                    emoji,
                    role_id,
                    sort_order: opt.sort_order,
                });
            }
            clean_cats.push(PortableCensusCategory {
                name,
                prompt,
                selection_mode: mode,
                max_selections: max_sel,
                sort_order: cat.sort_order,
                is_enabled: cat.is_enabled,
                options: clean_opts,
            });
        }

        let resolved_sec = PortableCensusSection {
            settings: clean_settings,
            categories: clean_cats,
        };
        if let Some(ref cur_census) = current.census {
            diff_json_object_section(
                "census.settings",
                serde_json::to_value(&cur_census.settings).unwrap_or(Value::Null),
                serde_json::to_value(&resolved_sec.settings).unwrap_or(Value::Null),
                &mut changes,
            );
            diff_keyed_collection(
                "census.categories",
                &cur_census.categories,
                &resolved_sec.categories,
                |c| c.name.to_ascii_lowercase(),
                &mut changes,
            );
            // Warn if any existing census category will be removed (cascades stored member responses)
            let incoming_names: HashSet<String> = resolved_sec
                .categories
                .iter()
                .map(|c| c.name.to_ascii_lowercase())
                .collect();
            let removed_cats: Vec<&str> = cur_census
                .categories
                .iter()
                .filter(|c| !incoming_names.contains(&c.name.to_ascii_lowercase()))
                .map(|c| c.name.as_str())
                .collect();
            if !removed_cats.is_empty() {
                warnings.push(format!(
                    "Removing existing census categories ({}) will also remove stored member census answers for those categories.",
                    removed_cats.join(", ")
                ));
            }
        }
        Some(resolved_sec)
    } else {
        None
    };

    if sections_included.is_empty() {
        return Err(bad_req(
            "Portable config contains no recognized configuration sections to import.",
        ));
    }

    let discord_cache_available = live.is_some();
    if !discord_cache_available && checker.has_any_discord_refs {
        warnings.push(
            "Discord bot cache is not currently connected; referenced channel, category, and role IDs could not be verified against live server metadata."
                .to_string(),
        );
    }
    if !checker.missing_refs.is_empty() {
        match policy {
            MissingRefPolicy::SkipMissing => warnings.push(format!(
                "{} Discord channel, category, or role reference(s) do not exist on this server and will be skipped/cleared under skip_missing.",
                checker.missing_refs.len()
            )),
            MissingRefPolicy::Reject => warnings.push(format!(
                "{} Discord channel, category, or role reference(s) do not exist on this server. Import is blocked while missing_ref_policy is 'reject'.",
                checker.missing_refs.len()
            )),
        }
    }

    let source_guild_name = {
        let trimmed = incoming.source_guild_name.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(truncate_chars(&sanitize_control_chars(trimmed), 120))
        }
    };

    let RefChecker {
        missing_refs,
        has_any_discord_refs,
        ..
    } = checker;

    let resolved = PortableGuildConfigV1 {
        format: PORTABLE_CONFIG_FORMAT.to_string(),
        exported_at: incoming.exported_at,
        source_guild_name: source_guild_name.clone().unwrap_or_default(),
        discord_reference_names: incoming.discord_reference_names,
        guild_settings: resolved_guild_settings,
        xp: resolved_xp,
        qa: resolved_qa,
        suggestions: resolved_suggestions,
        ask_mod: resolved_ask_mod,
        automod: resolved_automod,
        safety_flags: resolved_safety_flags,
        goose: resolved_goose,
        public_leaderboard: resolved_public_leaderboard,
        checkins: resolved_checkins,
        birthdays: resolved_birthdays,
        self_roles: resolved_self_roles,
        census: resolved_census,
    };

    Ok(PreparedImport {
        resolved,
        sections_included,
        missing_refs,
        warnings,
        changes,
        discord_cache_available,
        has_any_discord_refs,
        rehearsal_mode,
        source_guild_name,
        required_automod_enforce_actions,
    })
}

// ── Preview Endpoint (Zero DB / Discord Writes) ──────────────────────────────

/// `POST /api/config/import/preview` — validate schema/bounds, check referenced Discord IDs
/// against live target guild cache, and return a dry-run diff with zero DB or Discord writes.
pub async fn preview_guild_config_import(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(raw): Json<Value>,
) -> Result<Json<ConfigImportPreviewResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let env = parse_import_envelope(raw)?;
    let prepared =
        validate_and_prepare_import(&state, gid, &staff, env.config, env.missing_ref_policy)
            .await?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let mut blocked_by_enforce_auth = false;
    let blocked_by_offline = prepared.requires_discord_connection(&state);
    let mut warnings = prepared.warnings;
    for action in &prepared.required_automod_enforce_actions {
        if let Err(err) = crate::api::routes::automod::verify_automod_enforce_authority(
            &state, gid, &staff, staff_uid, action,
        )
        .await
        {
            blocked_by_enforce_auth = true;
            warnings.push(err.message);
        }
    }

    let blocked_by_policy =
        env.missing_ref_policy == MissingRefPolicy::Reject && !prepared.missing_refs.is_empty();
    let can_apply = !blocked_by_offline && !blocked_by_policy && !blocked_by_enforce_auth;

    Ok(Json(ConfigImportPreviewResponse {
        valid: true,
        format: PORTABLE_CONFIG_FORMAT.to_string(),
        source_guild_name: prepared.source_guild_name,
        missing_ref_policy: env.missing_ref_policy,
        discord_cache_available: prepared.discord_cache_available,
        rehearsal_mode: prepared.rehearsal_mode,
        sections_included: prepared.sections_included,
        changes: prepared.changes,
        missing_discord_refs: prepared.missing_refs,
        warnings,
        can_apply,
    }))
}

// ── Transactional Apply Helpers ──────────────────────────────────────────────

fn opt_str_to_i64(s: &Option<String>) -> Option<i64> {
    s.as_deref()
        .and_then(|raw| parse_snowflake(raw.trim()).ok())
        .map(|nz| nz.get() as i64)
}

async fn apply_guild_settings_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    gs: &PortableGuildSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(gid as i64)
    .execute(&mut **tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
            .bind(gid as i64)
            .fetch_one(&mut **tx)
            .await?;

    let mut cleared: BTreeSet<String> = raw_cleared
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();

    let mut sync_cleared = |key: &str, is_cleared: bool| {
        if is_cleared {
            cleared.insert(key.to_string());
        } else {
            cleared.remove(key);
        }
    };
    sync_cleared("approval_enabled", !gs.approval_enabled);
    sync_cleared("welcome_wagon_enabled", !gs.welcome_wagon_enabled);
    sync_cleared(
        "approval_waiting_room_channel_id",
        gs.approval_waiting_room_channel_id.is_none(),
    );
    sync_cleared(
        "approval_unapproved_role_id",
        gs.approval_unapproved_role_id.is_none(),
    );
    sync_cleared(
        "approval_member_role_id",
        gs.approval_member_role_id.is_none(),
    );
    sync_cleared("welcome_wagon_role_id", gs.welcome_wagon_role_id.is_none());
    sync_cleared(
        "welcome_new_in_town_role_id",
        gs.welcome_new_in_town_role_id.is_none(),
    );
    sync_cleared(
        "welcome_wagon_report_channel_id",
        gs.welcome_wagon_report_channel_id.is_none(),
    );
    sync_cleared(
        "welcome_celebration_channel_id",
        gs.welcome_celebration_channel_id.is_none(),
    );
    sync_cleared("mod_log_channel_id", gs.mod_log_channel_id.is_none());
    sync_cleared("flag_alert_channel_id", gs.flag_alert_channel_id.is_none());
    sync_cleared("level_up_channel_id", gs.level_up_channel_id.is_none());
    sync_cleared("sam_report_channel_id", gs.sam_report_channel_id.is_none());
    sync_cleared(
        "flag_moderator_role_ids",
        gs.flag_moderator_role_ids.is_empty(),
    );
    sync_cleared("tomato_splatted_role_id", !gs.tomato_splatted_role_enabled);

    let cleared_json = serde_json::to_string(&cleared.into_iter().collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".to_string());
    let flag_mod_json =
        serde_json::to_string(&gs.flag_moderator_role_ids).unwrap_or_else(|_| "[]".to_string());
    let restricted_json =
        serde_json::to_string(&gs.restricted_role_ids).unwrap_or_else(|_| "[]".to_string());
    let xp_excl_ch_json =
        serde_json::to_string(&gs.xp_excluded_channel_ids).unwrap_or_else(|_| "[]".to_string());
    let xp_excl_cat_json =
        serde_json::to_string(&gs.xp_excluded_category_ids).unwrap_or_else(|_| "[]".to_string());
    let sam_excl_ch_json =
        serde_json::to_string(&gs.sam_excluded_channel_ids).unwrap_or_else(|_| "[]".to_string());
    let sam_excl_cat_json =
        serde_json::to_string(&gs.sam_excluded_category_ids).unwrap_or_else(|_| "[]".to_string());
    let busy_ch_json =
        serde_json::to_string(&gs.busy_exempt_channel_ids).unwrap_or_else(|_| "[]".to_string());
    let busy_cat_json =
        serde_json::to_string(&gs.busy_exempt_category_ids).unwrap_or_else(|_| "[]".to_string());

    // Preserves bot_nickname, flag_notify_user_ids, approval_grandfathered_before, and
    // rehearsal_mode / rehearsal_started_at / rehearsal_ended_at untouched.
    sqlx::query(
        r#"
        UPDATE guild_settings SET
            organization_name = $2,
            onboarding_mode = $3,
            approval_enabled = $4,
            approval_existing_member_policy = $5,
            approval_waiting_room_channel_id = $6,
            approval_unapproved_role_id = $7,
            approval_member_role_id = $8,
            pronoun_regex = $9,
            pronoun_format_hint = $10,
            welcome_wagon_enabled = $11,
            welcome_graduation_threshold = $12,
            welcome_wagon_role_id = $13,
            welcome_new_in_town_role_id = $14,
            welcome_wagon_report_channel_id = $15,
            welcome_celebration_channel_id = $16,
            mod_log_channel_id = $17,
            flag_alert_channel_id = $18,
            flag_moderator_role_ids = $19,
            restricted_role_ids = $20,
            level_up_channel_id = $21,
            level_up_announcements = $22,
            level_up_overflow_only = $23,
            xp_excluded_channel_ids = $24,
            xp_excluded_category_ids = $25,
            sam_enabled = $26,
            sam_report_channel_id = $27,
            sam_digest_cadence = $28,
            sam_excluded_channel_ids = $29,
            sam_excluded_category_ids = $30,
            tomato_enabled = $31,
            tomato_splatted_role_id = $32,
            tomato_splatted_role_enabled = $33,
            tomato_chat_drops_enabled = $34,
            busy_mode = $35,
            busy_exempt_channel_ids = $36,
            busy_exempt_category_ids = $37,
            cleared_fields = $38,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
        "#,
    )
    .bind(gid as i64)
    .bind(gs.organization_name.as_deref())
    .bind(&gs.onboarding_mode)
    .bind(gs.approval_enabled)
    .bind(&gs.approval_existing_member_policy)
    .bind(opt_str_to_i64(&gs.approval_waiting_room_channel_id))
    .bind(opt_str_to_i64(&gs.approval_unapproved_role_id))
    .bind(opt_str_to_i64(&gs.approval_member_role_id))
    .bind(&gs.pronoun_regex)
    .bind(gs.pronoun_format_hint.as_deref())
    .bind(gs.welcome_wagon_enabled)
    .bind(gs.welcome_graduation_threshold)
    .bind(opt_str_to_i64(&gs.welcome_wagon_role_id))
    .bind(opt_str_to_i64(&gs.welcome_new_in_town_role_id))
    .bind(opt_str_to_i64(&gs.welcome_wagon_report_channel_id))
    .bind(opt_str_to_i64(&gs.welcome_celebration_channel_id))
    .bind(opt_str_to_i64(&gs.mod_log_channel_id))
    .bind(opt_str_to_i64(&gs.flag_alert_channel_id))
    .bind(&flag_mod_json)
    .bind(&restricted_json)
    .bind(opt_str_to_i64(&gs.level_up_channel_id))
    .bind(gs.level_up_announcements)
    .bind(gs.level_up_overflow_only)
    .bind(&xp_excl_ch_json)
    .bind(&xp_excl_cat_json)
    .bind(gs.sam_enabled)
    .bind(opt_str_to_i64(&gs.sam_report_channel_id))
    .bind(&gs.sam_digest_cadence)
    .bind(&sam_excl_ch_json)
    .bind(&sam_excl_cat_json)
    .bind(gs.tomato_enabled)
    .bind(opt_str_to_i64(&gs.tomato_splatted_role_id))
    .bind(gs.tomato_splatted_role_enabled)
    .bind(gs.tomato_chat_drops_enabled)
    .bind(&gs.busy_mode)
    .bind(&busy_ch_json)
    .bind(&busy_cat_json)
    .bind(&cleared_json)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn apply_xp_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    xp: &PortableXpSection,
) -> sqlx::Result<()> {
    let s = &xp.settings;
    let excluded_json =
        serde_json::to_string(&s.excluded_role_ids).unwrap_or_else(|_| "[]".to_string());
    sqlx::query(
        r#"
        INSERT INTO xp_settings (
            guild_id, message_xp_enabled, message_xp_min, message_xp_max,
            message_cooldown_seconds, message_min_length, message_daily_cap,
            voice_xp_enabled, voice_xp_per_interval, voice_interval_minutes,
            voice_daily_cap, voice_min_channel_members,
            reaction_xp_enabled, reaction_xp_min, reaction_xp_max,
            reaction_cooldown_seconds, reaction_daily_cap,
            admin_daily_award_cap, excluded_role_ids, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7,
            $8, $9, $10, $11, $12,
            $13, $14, $15, $16, $17,
            $18, $19, utc_now_iso()
        )
        ON CONFLICT (guild_id) DO UPDATE SET
            message_xp_enabled = EXCLUDED.message_xp_enabled,
            message_xp_min = EXCLUDED.message_xp_min,
            message_xp_max = EXCLUDED.message_xp_max,
            message_cooldown_seconds = EXCLUDED.message_cooldown_seconds,
            message_min_length = EXCLUDED.message_min_length,
            message_daily_cap = EXCLUDED.message_daily_cap,
            voice_xp_enabled = EXCLUDED.voice_xp_enabled,
            voice_xp_per_interval = EXCLUDED.voice_xp_per_interval,
            voice_interval_minutes = EXCLUDED.voice_interval_minutes,
            voice_daily_cap = EXCLUDED.voice_daily_cap,
            voice_min_channel_members = EXCLUDED.voice_min_channel_members,
            reaction_xp_enabled = EXCLUDED.reaction_xp_enabled,
            reaction_xp_min = EXCLUDED.reaction_xp_min,
            reaction_xp_max = EXCLUDED.reaction_xp_max,
            reaction_cooldown_seconds = EXCLUDED.reaction_cooldown_seconds,
            reaction_daily_cap = EXCLUDED.reaction_daily_cap,
            admin_daily_award_cap = EXCLUDED.admin_daily_award_cap,
            excluded_role_ids = EXCLUDED.excluded_role_ids,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(s.message_xp_enabled)
    .bind(s.message_xp_min)
    .bind(s.message_xp_max)
    .bind(s.message_cooldown_seconds)
    .bind(s.message_min_length)
    .bind(s.message_daily_cap)
    .bind(s.voice_xp_enabled)
    .bind(s.voice_xp_per_interval)
    .bind(s.voice_interval_minutes)
    .bind(s.voice_daily_cap)
    .bind(s.voice_min_channel_members)
    .bind(s.reaction_xp_enabled)
    .bind(s.reaction_xp_min)
    .bind(s.reaction_xp_max)
    .bind(s.reaction_cooldown_seconds)
    .bind(s.reaction_daily_cap)
    .bind(s.admin_daily_award_cap)
    .bind(&excluded_json)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM level_role_rewards WHERE guild_id = $1")
        .bind(gid as i64)
        .execute(&mut **tx)
        .await?;
    for reward in &xp.level_rewards {
        if let Ok(nz) = parse_snowflake(reward.role_id.trim()) {
            sqlx::query(
                r#"
                INSERT INTO level_role_rewards (guild_id, level, role_id, bonus_coins)
                VALUES ($1, $2, $3, $4)
                "#,
            )
            .bind(gid as i64)
            .bind(reward.level)
            .bind(nz.get() as i64)
            .bind(reward.bonus_coins)
            .execute(&mut **tx)
            .await?;
        }
    }

    sqlx::query("DELETE FROM xp_role_multipliers WHERE guild_id = $1")
        .bind(gid as i64)
        .execute(&mut **tx)
        .await?;
    for mult in &xp.role_multipliers {
        if let Ok(nz) = parse_snowflake(mult.role_id.trim()) {
            sqlx::query(
                r#"
                INSERT INTO xp_role_multipliers (guild_id, role_id, multiplier, updated_at)
                VALUES ($1, $2, $3, utc_now_iso())
                "#,
            )
            .bind(gid as i64)
            .bind(nz.get() as i64)
            .bind(mult.multiplier)
            .execute(&mut **tx)
            .await?;
        }
    }

    Ok(())
}

async fn apply_qa_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    qa: &PortableQaSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO qa_settings (
            guild_id, enabled, public_web_enabled, mod_alert_channel_id,
            helper_channel_id, helper_role_id, default_forum_channel_id,
            forum_sync_enabled, forum_auto_archive_on_close, escalation_enabled,
            xp_awards_enabled, xp_accepted_answer, xp_highly_voted_question,
            xp_highly_voted_answer, highly_voted_question_threshold,
            highly_voted_answer_threshold, questions_per_day, answers_per_day, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            public_web_enabled = EXCLUDED.public_web_enabled,
            mod_alert_channel_id = EXCLUDED.mod_alert_channel_id,
            helper_channel_id = EXCLUDED.helper_channel_id,
            helper_role_id = EXCLUDED.helper_role_id,
            default_forum_channel_id = EXCLUDED.default_forum_channel_id,
            forum_sync_enabled = EXCLUDED.forum_sync_enabled,
            forum_auto_archive_on_close = EXCLUDED.forum_auto_archive_on_close,
            escalation_enabled = EXCLUDED.escalation_enabled,
            xp_awards_enabled = EXCLUDED.xp_awards_enabled,
            xp_accepted_answer = EXCLUDED.xp_accepted_answer,
            xp_highly_voted_question = EXCLUDED.xp_highly_voted_question,
            xp_highly_voted_answer = EXCLUDED.xp_highly_voted_answer,
            highly_voted_question_threshold = EXCLUDED.highly_voted_question_threshold,
            highly_voted_answer_threshold = EXCLUDED.highly_voted_answer_threshold,
            questions_per_day = EXCLUDED.questions_per_day,
            answers_per_day = EXCLUDED.answers_per_day,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(qa.enabled)
    .bind(qa.public_web_enabled)
    .bind(opt_str_to_i64(&qa.mod_alert_channel_id))
    .bind(opt_str_to_i64(&qa.helper_channel_id))
    .bind(opt_str_to_i64(&qa.helper_role_id))
    .bind(opt_str_to_i64(&qa.default_forum_channel_id))
    .bind(qa.forum_sync_enabled)
    .bind(qa.forum_auto_archive_on_close)
    .bind(qa.escalation_enabled)
    .bind(qa.xp_awards_enabled)
    .bind(qa.xp_accepted_answer)
    .bind(qa.xp_highly_voted_question)
    .bind(qa.xp_highly_voted_answer)
    .bind(qa.highly_voted_question_threshold)
    .bind(qa.highly_voted_answer_threshold)
    .bind(qa.questions_per_day)
    .bind(qa.answers_per_day)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_suggestions_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    sug: &PortableSuggestionSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO suggestion_settings (
            guild_id, enabled, require_approval, board_channel_id, mod_alert_channel_id,
            auto_create_discussion_thread, allow_anonymous, suggestions_per_day, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            require_approval = EXCLUDED.require_approval,
            board_channel_id = EXCLUDED.board_channel_id,
            mod_alert_channel_id = EXCLUDED.mod_alert_channel_id,
            auto_create_discussion_thread = EXCLUDED.auto_create_discussion_thread,
            allow_anonymous = EXCLUDED.allow_anonymous,
            suggestions_per_day = EXCLUDED.suggestions_per_day,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(sug.enabled)
    .bind(sug.require_approval)
    .bind(opt_str_to_i64(&sug.board_channel_id))
    .bind(opt_str_to_i64(&sug.mod_alert_channel_id))
    .bind(sug.auto_create_discussion_thread)
    .bind(sug.allow_anonymous)
    .bind(sug.suggestions_per_day)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_ask_mod_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    am: &PortableAskModSettings,
) -> sqlx::Result<()> {
    let roles_json = serde_json::to_string(&am.ping_role_ids).unwrap_or_else(|_| "[]".to_string());
    sqlx::query(
        r#"
        INSERT INTO ask_mod_settings (
            guild_id, enabled, parent_channel_id, staff_alert_channel_id,
            ping_role_ids, max_open_per_user, cooldown_minutes,
            auto_archive_minutes, welcome_message, dm_on_close,
            sla_reminder_enabled, sla_minutes, sla_alert_channel_id,
            sla_alert_role_id, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            parent_channel_id = EXCLUDED.parent_channel_id,
            staff_alert_channel_id = EXCLUDED.staff_alert_channel_id,
            ping_role_ids = EXCLUDED.ping_role_ids,
            max_open_per_user = EXCLUDED.max_open_per_user,
            cooldown_minutes = EXCLUDED.cooldown_minutes,
            auto_archive_minutes = EXCLUDED.auto_archive_minutes,
            welcome_message = EXCLUDED.welcome_message,
            dm_on_close = EXCLUDED.dm_on_close,
            sla_reminder_enabled = EXCLUDED.sla_reminder_enabled,
            sla_minutes = EXCLUDED.sla_minutes,
            sla_alert_channel_id = EXCLUDED.sla_alert_channel_id,
            sla_alert_role_id = EXCLUDED.sla_alert_role_id,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(am.enabled)
    .bind(opt_str_to_i64(&am.parent_channel_id))
    .bind(opt_str_to_i64(&am.staff_alert_channel_id))
    .bind(&roles_json)
    .bind(am.max_open_per_user)
    .bind(am.cooldown_minutes)
    .bind(am.auto_archive_minutes)
    .bind(am.welcome_message.as_deref())
    .bind(am.dm_on_close)
    .bind(am.sla_reminder_enabled)
    .bind(am.sla_minutes)
    .bind(opt_str_to_i64(&am.sla_alert_channel_id))
    .bind(opt_str_to_i64(&am.sla_alert_role_id))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_automod_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    staff_uid: u64,
    auto: &PortableAutomodSection,
) -> sqlx::Result<()> {
    let existing_rules: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, name, rule_type FROM automod_rules WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid as i64)
    .fetch_all(&mut **tx)
    .await?;

    let mut existing_by_key: HashMap<(String, String), i64> = HashMap::new();
    for (id, name, rtype) in existing_rules {
        existing_by_key
            .entry((name.to_ascii_lowercase(), rtype))
            .or_insert(id);
    }

    let mut kept_ids: Vec<i64> = Vec::with_capacity(auto.rules.len());
    for rule in &auto.rules {
        let cfg_str = serde_json::to_string(&rule.config_json).unwrap_or_else(|_| "{}".to_string());
        let ex_ch =
            serde_json::to_string(&rule.exempt_channel_ids).unwrap_or_else(|_| "[]".to_string());
        let ex_roles =
            serde_json::to_string(&rule.exempt_role_ids).unwrap_or_else(|_| "[]".to_string());
        let key = (rule.name.to_ascii_lowercase(), rule.rule_type.clone());

        if let Some(existing_id) = existing_by_key.remove(&key) {
            sqlx::query(
                r#"
                UPDATE automod_rules SET
                    name = $3,
                    pattern = $4,
                    config_json = $5,
                    tier = $6,
                    action = $7,
                    action_duration_minutes = $8,
                    track = $9,
                    exempt_channel_ids = $10,
                    exempt_role_ids = $11,
                    enabled = $12,
                    updated_at = utc_now_iso()
                WHERE guild_id = $1 AND id = $2
                "#,
            )
            .bind(gid as i64)
            .bind(existing_id)
            .bind(&rule.name)
            .bind(&rule.pattern)
            .bind(&cfg_str)
            .bind(&rule.tier)
            .bind(&rule.action)
            .bind(rule.action_duration_minutes)
            .bind(&rule.track)
            .bind(&ex_ch)
            .bind(&ex_roles)
            .bind(rule.enabled)
            .execute(&mut **tx)
            .await?;
            kept_ids.push(existing_id);
        } else {
            let (new_id,): (i64,) = sqlx::query_as(
                r#"
                INSERT INTO automod_rules (
                    guild_id, name, rule_type, pattern, config_json, tier, action,
                    action_duration_minutes, track, exempt_channel_ids, exempt_role_ids,
                    enabled, created_by
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                RETURNING id
                "#,
            )
            .bind(gid as i64)
            .bind(&rule.name)
            .bind(&rule.rule_type)
            .bind(&rule.pattern)
            .bind(&cfg_str)
            .bind(&rule.tier)
            .bind(&rule.action)
            .bind(rule.action_duration_minutes)
            .bind(&rule.track)
            .bind(&ex_ch)
            .bind(&ex_roles)
            .bind(rule.enabled)
            .bind(staff_uid as i64)
            .fetch_one(&mut **tx)
            .await?;
            kept_ids.push(new_id);
        }
    }

    if kept_ids.is_empty() {
        sqlx::query("DELETE FROM automod_rules WHERE guild_id = $1")
            .bind(gid as i64)
            .execute(&mut **tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM automod_rules WHERE guild_id = $1 AND NOT (id = ANY($2))")
            .bind(gid as i64)
            .bind(&kept_ids)
            .execute(&mut **tx)
            .await?;
    }

    sqlx::query("DELETE FROM escalation_tiers WHERE guild_id = $1")
        .bind(gid as i64)
        .execute(&mut **tx)
        .await?;
    for tier in &auto.escalation_tiers {
        sqlx::query(
            r#"
            INSERT INTO escalation_tiers (
                guild_id, track, tier_order, severity_threshold,
                recommended_action, duration_minutes, label
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(gid as i64)
        .bind(&tier.track)
        .bind(tier.tier_order)
        .bind(tier.severity_threshold)
        .bind(&tier.recommended_action)
        .bind(tier.duration_minutes)
        .bind(&tier.label)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

async fn apply_safety_flags_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    sf: &PortableSafetyFlagSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO safety_flag_settings (
            guild_id, daily_flag_cap, velocity_escalation_enabled, velocity_window_minutes,
            velocity_threshold, velocity_distinct_reporters_min, velocity_cooldown_minutes,
            repeat_pattern_enabled, burst_window_minutes, burst_threshold,
            cross_channel_window_minutes, cross_channel_threshold,
            false_alarm_window_days, false_alarm_threshold, pattern_alert_cooldown_minutes,
            auto_restrict_enabled, auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold, auto_restrict_duration_hours,
            default_manual_restriction_hours, dm_on_restriction_change, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
            $13, $14, $15, $16, $17, $18, $19, $20, $21, utc_now_iso()
        )
        ON CONFLICT (guild_id) DO UPDATE SET
            daily_flag_cap = EXCLUDED.daily_flag_cap,
            velocity_escalation_enabled = EXCLUDED.velocity_escalation_enabled,
            velocity_window_minutes = EXCLUDED.velocity_window_minutes,
            velocity_threshold = EXCLUDED.velocity_threshold,
            velocity_distinct_reporters_min = EXCLUDED.velocity_distinct_reporters_min,
            velocity_cooldown_minutes = EXCLUDED.velocity_cooldown_minutes,
            repeat_pattern_enabled = EXCLUDED.repeat_pattern_enabled,
            burst_window_minutes = EXCLUDED.burst_window_minutes,
            burst_threshold = EXCLUDED.burst_threshold,
            cross_channel_window_minutes = EXCLUDED.cross_channel_window_minutes,
            cross_channel_threshold = EXCLUDED.cross_channel_threshold,
            false_alarm_window_days = EXCLUDED.false_alarm_window_days,
            false_alarm_threshold = EXCLUDED.false_alarm_threshold,
            pattern_alert_cooldown_minutes = EXCLUDED.pattern_alert_cooldown_minutes,
            auto_restrict_enabled = EXCLUDED.auto_restrict_enabled,
            auto_restrict_false_alarm_threshold = EXCLUDED.auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold = EXCLUDED.auto_restrict_burst_threshold,
            auto_restrict_duration_hours = EXCLUDED.auto_restrict_duration_hours,
            default_manual_restriction_hours = EXCLUDED.default_manual_restriction_hours,
            dm_on_restriction_change = EXCLUDED.dm_on_restriction_change,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(sf.daily_flag_cap)
    .bind(sf.velocity_escalation_enabled)
    .bind(sf.velocity_window_minutes)
    .bind(sf.velocity_threshold)
    .bind(sf.velocity_distinct_reporters_min)
    .bind(sf.velocity_cooldown_minutes)
    .bind(sf.repeat_pattern_enabled)
    .bind(sf.burst_window_minutes)
    .bind(sf.burst_threshold)
    .bind(sf.cross_channel_window_minutes)
    .bind(sf.cross_channel_threshold)
    .bind(sf.false_alarm_window_days)
    .bind(sf.false_alarm_threshold)
    .bind(sf.pattern_alert_cooldown_minutes)
    .bind(sf.auto_restrict_enabled)
    .bind(sf.auto_restrict_false_alarm_threshold)
    .bind(sf.auto_restrict_burst_threshold)
    .bind(sf.auto_restrict_duration_hours)
    .bind(sf.default_manual_restriction_hours)
    .bind(sf.dm_on_restriction_change)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_goose_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    g: &PortableGooseSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO goose_settings (
            guild_id, enabled, channel_id, spawn_chance,
            base_duration_minutes, max_duration_minutes,
            feed_cooldown_seconds, action_interval_min_minutes,
            action_interval_max_minutes, ammo_expiry_hours,
            footprints_enabled, new_member_bonus_enabled, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            channel_id = EXCLUDED.channel_id,
            spawn_chance = EXCLUDED.spawn_chance,
            base_duration_minutes = EXCLUDED.base_duration_minutes,
            max_duration_minutes = EXCLUDED.max_duration_minutes,
            feed_cooldown_seconds = EXCLUDED.feed_cooldown_seconds,
            action_interval_min_minutes = EXCLUDED.action_interval_min_minutes,
            action_interval_max_minutes = EXCLUDED.action_interval_max_minutes,
            ammo_expiry_hours = EXCLUDED.ammo_expiry_hours,
            footprints_enabled = EXCLUDED.footprints_enabled,
            new_member_bonus_enabled = EXCLUDED.new_member_bonus_enabled,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(g.enabled)
    .bind(opt_str_to_i64(&g.channel_id))
    .bind(g.spawn_chance)
    .bind(g.base_duration_minutes)
    .bind(g.max_duration_minutes)
    .bind(g.feed_cooldown_seconds)
    .bind(g.action_interval_min_minutes)
    .bind(g.action_interval_max_minutes)
    .bind(g.ammo_expiry_hours)
    .bind(g.footprints_enabled)
    .bind(g.new_member_bonus_enabled)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_public_leaderboard_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    plb: &PortablePublicLeaderboardSettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO public_leaderboard_settings (guild_id, enabled, show_xp, show_tomato, updated_at)
        VALUES ($1, $2, $3, $4, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            show_xp = EXCLUDED.show_xp,
            show_tomato = EXCLUDED.show_tomato,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(plb.enabled)
    .bind(plb.show_xp)
    .bind(plb.show_tomato)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_checkins_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    ci: &PortableCheckinSettings,
) -> sqlx::Result<()> {
    let delays_json = serde_json::to_string(&ci.checkin_delays_hours)
        .unwrap_or_else(|_| "[24,72,168]".to_string());
    let templates_json =
        serde_json::to_string(&ci.checkin_templates).unwrap_or_else(|_| "[]".to_string());
    sqlx::query(
        r#"
        INSERT INTO onboarding_checkin_settings (
            guild_id, checkin_dms_enabled, checkin_delays_hours, checkin_templates,
            falling_off_enabled, falling_off_days, falling_off_channel_id, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            checkin_dms_enabled = EXCLUDED.checkin_dms_enabled,
            checkin_delays_hours = EXCLUDED.checkin_delays_hours,
            checkin_templates = EXCLUDED.checkin_templates,
            falling_off_enabled = EXCLUDED.falling_off_enabled,
            falling_off_days = EXCLUDED.falling_off_days,
            falling_off_channel_id = EXCLUDED.falling_off_channel_id,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(ci.checkin_dms_enabled)
    .bind(&delays_json)
    .bind(&templates_json)
    .bind(ci.falling_off_enabled)
    .bind(ci.falling_off_days)
    .bind(opt_str_to_i64(&ci.falling_off_channel_id))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_birthdays_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    bd: &PortableBirthdaySettings,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO profile_birthday_settings (
            guild_id, scheduled_announcements_enabled, birthday_announcements_enabled,
            birthday_channel_id, guild_timezone, birthday_announce_hour,
            birthday_message_template, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            scheduled_announcements_enabled = EXCLUDED.scheduled_announcements_enabled,
            birthday_announcements_enabled = EXCLUDED.birthday_announcements_enabled,
            birthday_channel_id = EXCLUDED.birthday_channel_id,
            guild_timezone = EXCLUDED.guild_timezone,
            birthday_announce_hour = EXCLUDED.birthday_announce_hour,
            birthday_message_template = EXCLUDED.birthday_message_template,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(bd.scheduled_announcements_enabled)
    .bind(bd.birthday_announcements_enabled)
    .bind(opt_str_to_i64(&bd.birthday_channel_id))
    .bind(&bd.guild_timezone)
    .bind(bd.birthday_announce_hour)
    .bind(&bd.birthday_message_template)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_self_roles_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    staff_uid: u64,
    groups: &[PortableSelfRoleGroup],
) -> sqlx::Result<()> {
    let existing: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM self_role_groups WHERE guild_id = $1 FOR UPDATE")
            .bind(gid as i64)
            .fetch_all(&mut **tx)
            .await?;
    let mut existing_by_name: HashMap<String, i64> = existing
        .into_iter()
        .map(|(id, name)| (name.to_ascii_lowercase(), id))
        .collect();

    let mut kept_group_ids = Vec::with_capacity(groups.len());
    for g in groups {
        let group_id = if let Some(id) = existing_by_name.remove(&g.name.to_ascii_lowercase()) {
            sqlx::query(
                r#"
                UPDATE self_role_groups SET
                    name = $3,
                    description = $4,
                    selection_mode = $5,
                    max_selections = $6,
                    sort_order = $7,
                    is_enabled = $8,
                    updated_at = utc_now_iso()
                WHERE guild_id = $1 AND id = $2
                "#,
            )
            .bind(gid as i64)
            .bind(id)
            .bind(&g.name)
            .bind(&g.description)
            .bind(&g.selection_mode)
            .bind(g.max_selections)
            .bind(g.sort_order)
            .bind(g.is_enabled)
            .execute(&mut **tx)
            .await?;
            id
        } else {
            let (id,): (i64,) = sqlx::query_as(
                r#"
                INSERT INTO self_role_groups (
                    guild_id, name, description, selection_mode, max_selections,
                    sort_order, is_enabled, created_by
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                RETURNING id
                "#,
            )
            .bind(gid as i64)
            .bind(&g.name)
            .bind(&g.description)
            .bind(&g.selection_mode)
            .bind(g.max_selections)
            .bind(g.sort_order)
            .bind(g.is_enabled)
            .bind(staff_uid as i64)
            .fetch_one(&mut **tx)
            .await?;
            id
        };
        kept_group_ids.push(group_id);

        sqlx::query("DELETE FROM self_role_options WHERE guild_id = $1 AND group_id = $2")
            .bind(gid as i64)
            .bind(group_id)
            .execute(&mut **tx)
            .await?;
        for opt in &g.options {
            if let Ok(nz) = parse_snowflake(opt.role_id.trim()) {
                sqlx::query(
                    r#"
                    INSERT INTO self_role_options (
                        guild_id, group_id, role_id, label, description, emoji, sort_order
                    )
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    "#,
                )
                .bind(gid as i64)
                .bind(group_id)
                .bind(nz.get() as i64)
                .bind(&opt.label)
                .bind(&opt.description)
                .bind(opt.emoji.as_deref())
                .bind(opt.sort_order)
                .execute(&mut **tx)
                .await?;
            }
        }
    }

    if kept_group_ids.is_empty() {
        sqlx::query("DELETE FROM self_role_groups WHERE guild_id = $1")
            .bind(gid as i64)
            .execute(&mut **tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM self_role_groups WHERE guild_id = $1 AND NOT (id = ANY($2))")
            .bind(gid as i64)
            .bind(&kept_group_ids)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn apply_census_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    gid: u64,
    staff_uid: u64,
    census: &PortableCensusSection,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO onboarding_census_settings (
            guild_id, enabled, prompt_in_welcome_dm, intro_text, updated_at
        )
        VALUES ($1, $2, $3, $4, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            prompt_in_welcome_dm = EXCLUDED.prompt_in_welcome_dm,
            intro_text = EXCLUDED.intro_text,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(gid as i64)
    .bind(census.settings.enabled)
    .bind(census.settings.prompt_in_welcome_dm)
    .bind(&census.settings.intro_text)
    .execute(&mut **tx)
    .await?;

    let existing_cats: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, name FROM onboarding_census_categories WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid as i64)
    .fetch_all(&mut **tx)
    .await?;
    let mut existing_cat_by_name: HashMap<String, i64> = existing_cats
        .into_iter()
        .map(|(id, name)| (name.to_ascii_lowercase(), id))
        .collect();

    let mut kept_cat_ids = Vec::with_capacity(census.categories.len());
    for cat in &census.categories {
        let cat_id = if let Some(id) = existing_cat_by_name.remove(&cat.name.to_ascii_lowercase()) {
            sqlx::query(
                r#"
                UPDATE onboarding_census_categories SET
                    name = $3,
                    prompt = $4,
                    selection_mode = $5,
                    max_selections = $6,
                    sort_order = $7,
                    is_enabled = $8,
                    updated_at = utc_now_iso()
                WHERE guild_id = $1 AND id = $2
                "#,
            )
            .bind(gid as i64)
            .bind(id)
            .bind(&cat.name)
            .bind(&cat.prompt)
            .bind(&cat.selection_mode)
            .bind(cat.max_selections)
            .bind(cat.sort_order)
            .bind(cat.is_enabled)
            .execute(&mut **tx)
            .await?;
            id
        } else {
            let (id,): (i64,) = sqlx::query_as(
                r#"
                INSERT INTO onboarding_census_categories (
                    guild_id, name, prompt, selection_mode, max_selections,
                    sort_order, is_enabled, created_by
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                RETURNING id
                "#,
            )
            .bind(gid as i64)
            .bind(&cat.name)
            .bind(&cat.prompt)
            .bind(&cat.selection_mode)
            .bind(cat.max_selections)
            .bind(cat.sort_order)
            .bind(cat.is_enabled)
            .bind(staff_uid as i64)
            .fetch_one(&mut **tx)
            .await?;
            id
        };
        kept_cat_ids.push(cat_id);

        // Preserve existing option IDs matched by LOWER(label) so stored member responses stay intact.
        let existing_opts: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, label FROM onboarding_census_options WHERE guild_id = $1 AND category_id = $2 FOR UPDATE",
        )
        .bind(gid as i64)
        .bind(cat_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut existing_opt_by_label: HashMap<String, i64> = HashMap::new();
        for (oid, label) in existing_opts {
            existing_opt_by_label
                .entry(label.to_ascii_lowercase())
                .or_insert(oid);
        }

        let mut kept_opt_ids = Vec::with_capacity(cat.options.len());
        for opt in &cat.options {
            if let Some(oid) = existing_opt_by_label.remove(&opt.label.to_ascii_lowercase()) {
                sqlx::query(
                    r#"
                    UPDATE onboarding_census_options SET
                        label = $3,
                        description = $4,
                        emoji = $5,
                        role_id = $6,
                        sort_order = $7
                    WHERE guild_id = $1 AND id = $2
                    "#,
                )
                .bind(gid as i64)
                .bind(oid)
                .bind(&opt.label)
                .bind(&opt.description)
                .bind(opt.emoji.as_deref())
                .bind(opt_str_to_i64(&opt.role_id))
                .bind(opt.sort_order)
                .execute(&mut **tx)
                .await?;
                kept_opt_ids.push(oid);
            } else {
                let (oid,): (i64,) = sqlx::query_as(
                    r#"
                    INSERT INTO onboarding_census_options (
                        guild_id, category_id, label, description, emoji, role_id, sort_order
                    )
                    VALUES ($1, $2, $3, $4, $5, $6, $7)
                    RETURNING id
                    "#,
                )
                .bind(gid as i64)
                .bind(cat_id)
                .bind(&opt.label)
                .bind(&opt.description)
                .bind(opt.emoji.as_deref())
                .bind(opt_str_to_i64(&opt.role_id))
                .bind(opt.sort_order)
                .fetch_one(&mut **tx)
                .await?;
                kept_opt_ids.push(oid);
            }
        }

        if kept_opt_ids.is_empty() {
            sqlx::query(
                "DELETE FROM onboarding_census_options WHERE guild_id = $1 AND category_id = $2",
            )
            .bind(gid as i64)
            .bind(cat_id)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                "DELETE FROM onboarding_census_options WHERE guild_id = $1 AND category_id = $2 AND NOT (id = ANY($3))",
            )
            .bind(gid as i64)
            .bind(cat_id)
            .bind(&kept_opt_ids)
            .execute(&mut **tx)
            .await?;
        }
    }

    if kept_cat_ids.is_empty() {
        sqlx::query("DELETE FROM onboarding_census_categories WHERE guild_id = $1")
            .bind(gid as i64)
            .execute(&mut **tx)
            .await?;
    } else {
        sqlx::query(
            "DELETE FROM onboarding_census_categories WHERE guild_id = $1 AND NOT (id = ANY($2))",
        )
        .bind(gid as i64)
        .bind(&kept_cat_ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

// ── Apply Endpoint (Transactional, Cache-Invalidating, Audit-Logged) ─────────

/// `POST /api/config/import` — apply a validated portable guild config atomically inside a single
/// PostgreSQL transaction with explicit `missing_ref_policy` (`skip_missing` default or `reject`),
/// invalidate guild caches, respect Rehearsal Mode (zero Discord writes), and log an audit entry.
pub async fn apply_guild_config_import(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(raw): Json<Value>,
) -> Result<Json<ConfigImportApplyResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let env = parse_import_envelope(raw)?;
    let prepared =
        validate_and_prepare_import(&state, gid, &staff, env.config, env.missing_ref_policy)
            .await?;

    if prepared.requires_discord_connection(&state) {
        return Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot_offline",
            "Discord bot is currently offline. Reconnect the bot before importing channel, category, or role IDs.",
        ));
    }

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    for action in &prepared.required_automod_enforce_actions {
        crate::api::routes::automod::verify_automod_enforce_authority(
            &state, gid, &staff, staff_uid, action,
        )
        .await?;
    }

    if env.missing_ref_policy == MissingRefPolicy::Reject && !prepared.missing_refs.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "missing_discord_refs",
            format!(
                "Import rejected because {} referenced Discord channel, category, or role ID(s) were missing or not permitted on this server. Preview the diff or switch missing_ref_policy to 'skip_missing'.",
                prepared.missing_refs.len()
            ),
        ));
    }

    let resolved = &prepared.resolved;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|err| internal_db_error("begin_config_import_tx", err))?;

    if let Some(ref gs) = resolved.guild_settings {
        apply_guild_settings_in_tx(&mut tx, gid, gs)
            .await
            .map_err(|err| internal_db_error("apply_guild_settings_in_tx", err))?;
    }
    if let Some(ref xp) = resolved.xp {
        apply_xp_in_tx(&mut tx, gid, xp)
            .await
            .map_err(|err| internal_db_error("apply_xp_in_tx", err))?;
    }
    if let Some(ref qa) = resolved.qa {
        apply_qa_in_tx(&mut tx, gid, qa)
            .await
            .map_err(|err| internal_db_error("apply_qa_in_tx", err))?;
    }
    if let Some(ref sug) = resolved.suggestions {
        apply_suggestions_in_tx(&mut tx, gid, sug)
            .await
            .map_err(|err| internal_db_error("apply_suggestions_in_tx", err))?;
    }
    if let Some(ref am) = resolved.ask_mod {
        apply_ask_mod_in_tx(&mut tx, gid, am)
            .await
            .map_err(|err| internal_db_error("apply_ask_mod_in_tx", err))?;
    }
    if let Some(ref auto) = resolved.automod {
        apply_automod_in_tx(&mut tx, gid, staff_uid, auto)
            .await
            .map_err(|err| internal_db_error("apply_automod_in_tx", err))?;
    }
    if let Some(ref sf) = resolved.safety_flags {
        apply_safety_flags_in_tx(&mut tx, gid, sf)
            .await
            .map_err(|err| internal_db_error("apply_safety_flags_in_tx", err))?;
    }
    if let Some(ref goose) = resolved.goose {
        apply_goose_in_tx(&mut tx, gid, goose)
            .await
            .map_err(|err| internal_db_error("apply_goose_in_tx", err))?;
    }
    if let Some(ref plb) = resolved.public_leaderboard {
        apply_public_leaderboard_in_tx(&mut tx, gid, plb)
            .await
            .map_err(|err| internal_db_error("apply_public_leaderboard_in_tx", err))?;
    }
    if let Some(ref ci) = resolved.checkins {
        apply_checkins_in_tx(&mut tx, gid, ci)
            .await
            .map_err(|err| internal_db_error("apply_checkins_in_tx", err))?;
    }
    if let Some(ref bd) = resolved.birthdays {
        apply_birthdays_in_tx(&mut tx, gid, bd)
            .await
            .map_err(|err| internal_db_error("apply_birthdays_in_tx", err))?;
    }
    if let Some(ref sr) = resolved.self_roles {
        apply_self_roles_in_tx(&mut tx, gid, staff_uid, sr)
            .await
            .map_err(|err| internal_db_error("apply_self_roles_in_tx", err))?;
    }
    if let Some(ref census) = resolved.census {
        apply_census_in_tx(&mut tx, gid, staff_uid, census)
            .await
            .map_err(|err| internal_db_error("apply_census_in_tx", err))?;
    }

    tx.commit()
        .await
        .map_err(|err| internal_db_error("commit_config_import_tx", err))?;

    // Invalidate all per-guild config caches after transactional commit
    state.invalidate_guild_config(gid);
    if resolved.automod.is_some() {
        crate::bot::automod::invalidate_automod_rules_cache(gid);
    }
    state.invalidate_xp_settings(gid);
    state.invalidate_xp_role_multipliers(gid);
    state.invalidate_goose_settings(gid);
    invalidate_public_leaderboard_cache_for_guild(&state, gid);

    let changes_applied = prepared.changes.len();
    let skipped_count = prepared.missing_refs.len();
    let sections_summary = prepared.sections_included.join(", ");
    let audit_summary = format!(
        "Imported portable guild configuration ({} section(s), {} change(s), {} skipped ref(s), policy: {})",
        prepared.sections_included.len(),
        changes_applied,
        skipped_count,
        env.missing_ref_policy.as_str()
    );

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Config,
            "config.portable_imported",
            &audit_summary,
        )
        .target(AuditTargetType::Settings, gid, "Portable Guild Config")
        .details(serde_json::json!({
            "format": PORTABLE_CONFIG_FORMAT,
            "missing_ref_policy": env.missing_ref_policy.as_str(),
            "sections_applied": prepared.sections_included,
            "changes_applied": changes_applied,
            "skipped_refs_count": skipped_count,
            "rehearsal_mode": prepared.rehearsal_mode,
            "source_guild_name": prepared.source_guild_name,
        })),
    )
    .await;

    info!(
        by = %staff.username,
        guild_id = gid,
        sections = %sections_summary,
        changes = changes_applied,
        skipped_refs = skipped_count,
        policy = env.missing_ref_policy.as_str(),
        "Applied portable guild JSON configuration import"
    );

    Ok(Json(ConfigImportApplyResponse {
        ok: true,
        format: PORTABLE_CONFIG_FORMAT.to_string(),
        missing_ref_policy: env.missing_ref_policy,
        rehearsal_mode: prepared.rehearsal_mode,
        sections_applied: prepared.sections_included,
        changes_applied,
        skipped_discord_refs: prepared.missing_refs,
        warnings: prepared.warnings,
    }))
}
