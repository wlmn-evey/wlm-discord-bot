use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::builder::{CreateChannel, CreateForumTag, EditRole};
use serenity::model::Colour;
use serenity::model::channel::{
    ChannelType, GuildChannel, PermissionOverwrite, PermissionOverwriteType, ReactionType,
};
use serenity::model::guild::{GuildMemberFlags, Role};
use serenity::model::id::{ChannelId, EmojiId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::small_fixed_array::FixedString;
use tracing::{info, warn};

use crate::api::auth::{
    AdminAuth, ApiError, RECOMMENDED_BOT_PERMISSIONS_FLAGS, StaffSession, build_bot_invite_url,
};
use crate::bot::approval::{
    is_staff_member, matches_pronoun_policy, post_census_panel, post_roles_panel,
    post_waiting_room_panel,
};
use crate::bot::ask_mod::commands::post_ask_mod_hub_panel;
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::qa::commands::post_qa_hub_panel;
use crate::bot::suggestions::commands::post_suggestion_hub_panel;
use crate::bot::tomato_game::{GuildRoleRankInfo, compute_target_splatted_role_position};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::announcements::UpdateProfileBirthdaySettings;
use crate::db::ask_mod::settings::AskModSettingsUpdate;
use crate::db::donations::DonationSettingsUpdate;
use crate::db::goose::UpdateGooseSettings;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::onboarding::OnboardingError;
use crate::db::onboarding::backfill::{
    self, BackfillTarget, GrantOutcome, NewBackfillJob, OnboardingBackfillJobRow,
};
use crate::db::onboarding::checkins::UpdateCheckinSettingsInput;
use crate::db::qa::settings::QaSettingsUpdate;
use crate::db::suggestions::settings::SuggestionSettingsUpdate;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::channels_studio::{
    MAX_CATEGORY_CHILDREN, MAX_FORUM_TOPIC_CHARS, MAX_GUILD_CHANNELS, MAX_TEXT_TOPIC_CHARS,
    StudioForumTagDto, compute_overwrite_diff_bits, evaluate_channel_studio_actor_access,
    validate_channel_name, validate_forum_tags,
};
use super::overview::{
    BotPermissionsMeta, GuildChannelMeta, GuildRoleMeta, build_channel_meta, build_role_meta,
    compute_bot_ceiling_compressed, compute_bot_top_role, compute_guild_permissions_for_roles,
};
use super::roles_studio::{
    CreateRoleRequest, evaluate_actor_role_access, validate_create_role_guard, validate_role_color,
    validate_role_name,
};
use super::{internal_db_error, parse_optional_snowflake};

// ── Shared Types ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum BindSettingParam {
    Bool(bool),
    Key(String),
}

impl BindSettingParam {
    pub fn resolve<'a>(&'a self, purpose_default: Option<&'a str>) -> Option<&'a str> {
        match self {
            Self::Bool(true) => purpose_default,
            Self::Bool(false) => None,
            Self::Key(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
        }
    }
}

// ── Discovery Types ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct OnboardingPreflightDto {
    pub guild_size_class: String,
    pub total_members: u64,
    pub human_members: usize,
    pub cached_members: usize,
    pub staff_members: usize,
    pub has_community: bool,
    pub has_news_feature: bool,
    pub bot_top_role_position: i64,
    pub bot_top_role_id: Option<String>,
    pub bot_ceiling_compressed: bool,
    pub roles_above_bot_count: usize,
    pub roles_above_bot_sample: Vec<String>,
    pub permissions: BotPermissionsMeta,
    pub missing_permissions: Vec<String>,
    pub reinvite_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SuggestionCandidate {
    pub id: String,
    pub name: String,
    pub confidence: String,
    pub score: i32,
    pub reason: String,
    pub manageable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuggestionSlot {
    pub entity_type: &'static str,
    pub multi: bool,
    pub current_id: Option<String>,
    pub current_ids: Vec<String>,
    pub status: String,
    pub top_suggestion: Option<SuggestionCandidate>,
    pub candidates: Vec<SuggestionCandidate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberImpactDto {
    pub candidate_member_role_id: Option<String>,
    pub candidate_member_role_name: Option<String>,
    pub holding_member_role: usize,
    pub missing_member_role_non_staff: usize,
    pub matching_pronoun_regex: usize,
    pub missing_pronoun_regex: usize,
    pub approval_grandfathered_before: Option<String>,
    pub approval_existing_member_policy: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnboardingModuleReadinessDto {
    pub key: String,
    pub label: String,
    pub enabled: bool,
    pub configured: bool,
    pub ready: bool,
    pub issues: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct OnboardingDiscoveryResponse {
    pub guild_id: String,
    pub guild_name: String,
    pub setup_completed: bool,
    pub onboarding_mode: String,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub preflight: OnboardingPreflightDto,
    pub suggestions: HashMap<String, SuggestionSlot>,
    pub member_impact: MemberImpactDto,
    pub modules: Vec<OnboardingModuleReadinessDto>,
}

// ── Provisioning Types ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct CreateParentCategorySpec {
    pub name: String,
    #[serde(default)]
    pub private_to_staff: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProvisionChannelRequest {
    #[serde(default)]
    pub purpose: String,
    pub name: String,
    #[serde(default = "default_text_kind")]
    pub kind: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub create_parent_category: Option<CreateParentCategorySpec>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub privacy_preset: Option<String>,
    #[serde(default)]
    pub staff_role_ids: Option<Vec<String>>,
    #[serde(default)]
    pub unapproved_role_id: Option<String>,
    #[serde(default)]
    pub member_role_id: Option<String>,
    #[serde(default)]
    pub forum_tags: Option<Vec<StudioForumTagDto>>,
    #[serde(default)]
    pub allow_duplicate: bool,
    #[serde(default)]
    pub bind_to_setting: Option<BindSettingParam>,
    #[serde(default)]
    pub post_initial_panel: bool,
}

fn default_text_kind() -> String {
    "text".to_string()
}

#[derive(Debug, Serialize)]
pub struct ProvisionChannelResponse {
    pub ok: bool,
    pub channel: GuildChannelMeta,
    pub created_category: Option<GuildChannelMeta>,
    pub bound_setting: Option<String>,
    pub panel_posted: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProvisionRoleRequest {
    #[serde(default)]
    pub purpose: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<u32>,
    #[serde(default)]
    pub hoist: Option<bool>,
    #[serde(default)]
    pub mentionable: Option<bool>,
    #[serde(default)]
    pub allow_duplicate: bool,
    #[serde(default)]
    pub bind_to_setting: Option<BindSettingParam>,
}

#[derive(Debug, Serialize)]
pub struct ProvisionRoleResponse {
    pub ok: bool,
    pub role: GuildRoleMeta,
    pub bound_setting: Option<String>,
    pub position_warning: Option<String>,
}

// ── Grandfather & Completion Types ────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct GrandfatherPreviewRequest {
    #[serde(default, alias = "strategy")]
    pub mode: Option<String>,
    #[serde(default, alias = "member_role_id")]
    pub target_role_id: Option<String>,
    #[serde(default)]
    pub unapproved_role_id: Option<String>,
    #[serde(default)]
    pub cutoff_before: Option<String>,
    #[serde(default = "default_true", alias = "exclude_unapproved_role")]
    pub exclude_unapproved: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct GrandfatherSampleMemberDto {
    pub user_id: String,
    pub display_name: String,
    pub joined_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GrandfatherPreviewResponse {
    pub mode: String,
    pub strategy: String,
    pub cutoff_before: String,
    pub target_role_id: Option<String>,
    pub target_role_name: Option<String>,
    pub affected_members: usize,
    pub already_have_role: usize,
    pub skipped_unapproved: usize,
    pub skipped_staff: usize,
    pub estimated_duration_seconds: u64,
    pub hierarchy_ok: bool,
    pub hierarchy_warning: Option<String>,
    pub sample_members: Vec<GrandfatherSampleMemberDto>,
    pub active_job: Option<OnboardingBackfillJobRow>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GrandfatherExecuteRequest {
    #[serde(alias = "strategy")]
    pub mode: String,
    #[serde(default, alias = "member_role_id")]
    pub target_role_id: Option<String>,
    #[serde(default)]
    pub unapproved_role_id: Option<String>,
    #[serde(default)]
    pub cutoff_before: Option<String>,
    #[serde(default = "default_true", alias = "exclude_unapproved_role")]
    pub exclude_unapproved: bool,
    #[serde(default)]
    pub policy: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GrandfatherExecuteResponse {
    pub ok: bool,
    pub mode: String,
    pub strategy: String,
    pub cutoff_before: String,
    pub policy: String,
    pub marked_approved_count: u64,
    pub job: Option<OnboardingBackfillJobRow>,
}

#[derive(Debug, Serialize)]
pub struct CancelGrandfatherJobResponse {
    pub ok: bool,
    pub cancelled: bool,
    pub job: OnboardingBackfillJobRow,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CompleteOnboardingRequest {
    #[serde(default)]
    pub onboarding_mode: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CompleteOnboardingResponse {
    pub ok: bool,
    pub setup_completed: bool,
    pub setup_completed_at: Option<String>,
    pub onboarding_mode: String,
}

// ── Pure Discovery & Heuristics Engine ────────────────────────────────────────

/// Normalize a Discord channel or role name for smart matching:
/// strips leading/trailing emojis and decorative symbols, converts whitespace/underscores/separators
/// into single ASCII hyphens, and lowercases ASCII.
pub fn normalize_entity_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_hyphen = true;

    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        } else if ch.is_alphanumeric() && !ch.is_ascii() {
            // Preserve non-ASCII letters/digits (e.g. accented characters) lowercased.
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_hyphen = false;
        } else if matches!(
            ch,
            '-' | '_'
                | ' '
                | '/'
                | '|'
                | '│'
                | '┃'
                | '・'
                | '•'
                | '·'
                | '»'
                | '«'
                | ':'
                | '.'
                | '—'
                | '–'
        ) && !prev_hyphen
        {
            out.push('-');
            prev_hyphen = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Classify a Discord guild's size into a friendly onboarding tier.
pub fn classify_guild_size(total_members: u64) -> &'static str {
    if total_members < 25 {
        "new"
    } else if total_members < 150 {
        "small"
    } else if total_members < 1_000 {
        "medium"
    } else {
        "large"
    }
}

/// Compute human-readable missing recommended permission labels from a bot's effective guild permissions.
pub fn compute_missing_recommended_permissions(bot_guild_perms: Permissions) -> Vec<String> {
    if bot_guild_perms.administrator() {
        return Vec::new();
    }
    let checks: &[(Permissions, &str)] = &[
        (Permissions::MANAGE_ROLES, "Manage Roles"),
        (Permissions::MANAGE_CHANNELS, "Manage Channels"),
        (Permissions::MANAGE_NICKNAMES, "Manage Nicknames"),
        (Permissions::MANAGE_MESSAGES, "Manage Messages"),
        (Permissions::MANAGE_THREADS, "Manage Threads"),
        (Permissions::CREATE_PUBLIC_THREADS, "Create Public Threads"),
        (
            Permissions::CREATE_PRIVATE_THREADS,
            "Create Private Threads",
        ),
        (
            Permissions::SEND_MESSAGES_IN_THREADS,
            "Send Messages in Threads",
        ),
        (Permissions::MODERATE_MEMBERS, "Timeout / Moderate Members"),
        (Permissions::KICK_MEMBERS, "Kick Members"),
        (Permissions::BAN_MEMBERS, "Ban Members"),
        (Permissions::VIEW_AUDIT_LOG, "View Audit Log"),
        (Permissions::EMBED_LINKS, "Embed Links"),
        (Permissions::ATTACH_FILES, "Attach Files"),
        (Permissions::ADD_REACTIONS, "Add Reactions"),
        (Permissions::READ_MESSAGE_HISTORY, "Read Message History"),
        (Permissions::MANAGE_WEBHOOKS, "Manage Webhooks"),
        (Permissions::CHANGE_NICKNAME, "Change Nickname"),
    ];
    checks
        .iter()
        .filter(|(flag, _)| {
            RECOMMENDED_BOT_PERMISSIONS_FLAGS.contains(*flag) && !bot_guild_perms.contains(*flag)
        })
        .map(|(_, label)| (*label).to_string())
        .collect()
}

#[derive(Debug, Clone)]
pub struct DiscoveryChannelInput {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_name: Option<String>,
    pub topic: Option<String>,
    pub is_private: bool,
    pub bot_can_view: bool,
    pub bot_can_send: bool,
    pub bot_can_create_private_threads: bool,
}

#[derive(Debug, Clone)]
pub struct DiscoveryRoleInput {
    pub id: String,
    pub name: String,
    pub managed: bool,
    pub bot_can_manage: bool,
    pub member_count: u64,
    pub is_staff: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CurrentSettingBindings {
    pub single: HashMap<String, String>,
    pub multi: HashMap<String, Vec<String>>,
}

struct ChannelRule {
    key: &'static str,
    exact_slugs: &'static [&'static str],
    contains_tokens: &'static [&'static str],
    allowed_kinds: &'static [&'static str],
    preferred_kind: Option<&'static str>,
    expect_private: Option<bool>,
    require_private_threads: bool,
}

struct RoleRule {
    key: &'static str,
    multi: bool,
    exact_slugs: &'static [&'static str],
    contains_tokens: &'static [&'static str],
    prefer_staff: Option<bool>,
    prefer_high_coverage: bool,
    penalize_high_coverage: bool,
}

const CHANNEL_DISCOVERY_RULES: &[ChannelRule] = &[
    ChannelRule {
        key: "approval_waiting_room_channel_id",
        exact_slugs: &[
            "waiting-room",
            "waitingroom",
            "lobby",
            "entry",
            "verify",
            "verification",
            "gate",
            "check-in",
            "pronouns",
        ],
        contains_tokens: &["waiting", "verify", "verification", "lobby", "pronoun"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: None,
        require_private_threads: false,
    },
    ChannelRule {
        key: "welcome_wagon_report_channel_id",
        exact_slugs: &[
            "welcome-wagon",
            "welcome-wagon-reports",
            "welcome-reports",
            "welcomers",
            "welcome-team",
            "welcome-staff",
        ],
        contains_tokens: &[
            "welcome-wagon",
            "welcomer",
            "welcome-team",
            "onboarding-log",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "welcome_celebration_channel_id",
        exact_slugs: &[
            "welcome",
            "welcomes",
            "introductions",
            "intros",
            "celebrations",
            "milestones",
            "new-members",
            "general",
        ],
        contains_tokens: &["welcome", "intro", "celebrat", "graduat"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "mod_log_channel_id",
        exact_slugs: &[
            "mod-log",
            "mod-logs",
            "modlog",
            "modlogs",
            "audit-log",
            "audit-logs",
            "moderation-log",
            "staff-log",
            "staff-logs",
            "bot-logs",
        ],
        contains_tokens: &[
            "mod-log",
            "modlog",
            "audit-log",
            "staff-log",
            "moderation-log",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "flag_alert_channel_id",
        exact_slugs: &[
            "flag-alerts",
            "safety-alerts",
            "mod-alerts",
            "reports",
            "flags",
            "alerts",
            "staff-alerts",
            "mod-chat",
        ],
        contains_tokens: &["flag", "alert", "report", "safety", "mod-chat"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "level_up_channel_id",
        exact_slugs: &[
            "level-ups",
            "level-up",
            "levelups",
            "levels",
            "xp",
            "rank",
            "bot-spam",
            "bot-commands",
        ],
        contains_tokens: &["level-up", "levelup", "levels", "xp", "bot-command"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "sam_report_channel_id",
        exact_slugs: &[
            "sam-reports",
            "sam-digest",
            "channel-health",
            "staff-digest",
            "analytics",
            "mod-digest",
            "admin-chat",
        ],
        contains_tokens: &[
            "sam",
            "digest",
            "health",
            "analytics",
            "admin-chat",
            "staff-chat",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "qa_default_forum_channel_id",
        exact_slugs: &[
            "community-qa",
            "qa",
            "q-and-a",
            "questions",
            "ask-the-community",
            "help-forum",
            "help",
            "support",
        ],
        contains_tokens: &["qa", "q-and-a", "question", "help", "support", "ask"],
        allowed_kinds: &["forum", "text"],
        preferred_kind: Some("forum"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "qa_mod_alert_channel_id",
        exact_slugs: &[
            "qa-alerts",
            "qa-mod",
            "qa-moderation",
            "mod-alerts",
            "mod-queue",
            "staff-alerts",
        ],
        contains_tokens: &[
            "qa-mod",
            "qa-alert",
            "mod-queue",
            "mod-alert",
            "staff-alert",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "qa_helper_channel_id",
        exact_slugs: &[
            "qa-helpers",
            "helpers",
            "helper-chat",
            "mentors",
            "guides",
            "support-team",
        ],
        contains_tokens: &["helper", "mentor", "guide", "qa-team", "support-team"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "suggestion_board_channel_id",
        exact_slugs: &[
            "suggestions",
            "suggestion-box",
            "feedback",
            "ideas",
            "server-suggestions",
            "feature-requests",
        ],
        contains_tokens: &["suggest", "feedback", "idea"],
        allowed_kinds: &["forum", "text", "news"],
        preferred_kind: Some("forum"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "suggestion_mod_alert_channel_id",
        exact_slugs: &[
            "suggestion-alerts",
            "suggestion-review",
            "mod-alerts",
            "mod-queue",
            "staff-review",
        ],
        contains_tokens: &[
            "suggestion-alert",
            "suggestion-mod",
            "mod-queue",
            "mod-alert",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "ask_mod_parent_channel_id",
        exact_slugs: &[
            "ask-a-mod",
            "ask-mod",
            "contact-staff",
            "modmail",
            "mod-mail",
            "support-desk",
            "tickets",
            "help-desk",
        ],
        contains_tokens: &["ask-a-mod", "ask-mod", "modmail", "contact-staff", "ticket"],
        allowed_kinds: &["text"],
        preferred_kind: Some("text"),
        expect_private: Some(false),
        require_private_threads: true,
    },
    ChannelRule {
        key: "ask_mod_staff_alert_channel_id",
        exact_slugs: &[
            "ask-mod-alerts",
            "modmail-alerts",
            "mod-alerts",
            "staff-alerts",
            "mod-chat",
            "tickets-log",
        ],
        contains_tokens: &[
            "ask-mod-alert",
            "modmail",
            "mod-alert",
            "staff-alert",
            "mod-chat",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "donation_alert_channel_id",
        exact_slugs: &[
            "donation-alerts",
            "donations-log",
            "donors",
            "supporters",
            "admin-alerts",
            "staff-alerts",
        ],
        contains_tokens: &["donat", "donor", "supporter", "givebutter", "admin-alert"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
    ChannelRule {
        key: "goose_channel_id",
        exact_slugs: &[
            "goose",
            "goose-watch",
            "bot-games",
            "games",
            "chaos",
            "general",
            "lounge",
        ],
        contains_tokens: &["goose", "games", "chaos", "bot-game", "fun"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "birthday_channel_id",
        exact_slugs: &[
            "birthdays",
            "birthday",
            "celebrations",
            "announcements",
            "community-chat",
            "general",
        ],
        contains_tokens: &["birthday", "bday", "celebrat"],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(false),
        require_private_threads: false,
    },
    ChannelRule {
        key: "falling_off_channel_id",
        exact_slugs: &[
            "welcome-wagon",
            "welcome-reports",
            "falling-off",
            "onboarding-alerts",
            "welcomers",
        ],
        contains_tokens: &[
            "falling-off",
            "welcome-wagon",
            "welcomer",
            "onboarding-alert",
        ],
        allowed_kinds: &["text", "news"],
        preferred_kind: Some("text"),
        expect_private: Some(true),
        require_private_threads: false,
    },
];

const ROLE_DISCOVERY_RULES: &[RoleRule] = &[
    RoleRule {
        key: "approval_unapproved_role_id",
        multi: false,
        exact_slugs: &[
            "unapproved",
            "waiting-room",
            "waiting",
            "unverified",
            "pending",
            "lobby",
            "new-arrival",
            "visitor",
        ],
        contains_tokens: &["unapproved", "waiting", "unverified", "pending"],
        prefer_staff: Some(false),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "approval_member_role_id",
        multi: false,
        exact_slugs: &[
            "member",
            "members",
            "approved",
            "approved-member",
            "verified",
            "verified-member",
            "community-member",
            "community",
            "resident",
            "learner",
        ],
        contains_tokens: &["member", "approved", "verified", "community"],
        prefer_staff: Some(false),
        prefer_high_coverage: true,
        penalize_high_coverage: false,
    },
    RoleRule {
        key: "welcome_wagon_role_id",
        multi: false,
        exact_slugs: &[
            "welcome-wagon",
            "welcomer",
            "welcomers",
            "greeter",
            "greeters",
            "ambassador",
            "ambassadors",
            "welcome-team",
            "host",
        ],
        contains_tokens: &[
            "welcome-wagon",
            "welcomer",
            "greeter",
            "ambassador",
            "welcome-team",
        ],
        prefer_staff: None,
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "welcome_new_in_town_role_id",
        multi: false,
        exact_slugs: &[
            "new-in-town",
            "newcomer",
            "newcomers",
            "new-member",
            "new-members",
            "fresh-face",
            "rookie",
            "newbie",
        ],
        contains_tokens: &["new-in-town", "newcomer", "new-member", "fresh", "newbie"],
        prefer_staff: Some(false),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "flag_moderator_role_ids",
        multi: true,
        exact_slugs: &[
            "moderator",
            "moderators",
            "mod",
            "mods",
            "staff",
            "admin",
            "admins",
            "administrator",
            "safety-team",
            "guardian",
        ],
        contains_tokens: &["mod", "staff", "admin", "safety", "guardian"],
        prefer_staff: Some(true),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "tomato_splatted_role_id",
        multi: false,
        exact_slugs: &["splatted", "tomato-splatted", "splat", "tomatoed"],
        contains_tokens: &["splatted", "splat", "tomato"],
        prefer_staff: Some(false),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "qa_helper_role_id",
        multi: false,
        exact_slugs: &[
            "qa-helper",
            "helper",
            "helpers",
            "mentor",
            "mentors",
            "guide",
            "guides",
            "tutor",
            "support",
        ],
        contains_tokens: &["helper", "mentor", "guide", "tutor", "qa"],
        prefer_staff: None,
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "donation_supporter_role_id",
        multi: false,
        exact_slugs: &[
            "supporter",
            "supporters",
            "donor",
            "donors",
            "patron",
            "patrons",
            "sponsor",
            "backer",
            "vip",
        ],
        contains_tokens: &["supporter", "donor", "patron", "sponsor", "backer"],
        prefer_staff: Some(false),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
    RoleRule {
        key: "restricted_role_ids",
        multi: true,
        exact_slugs: &[
            "muted",
            "mute",
            "restricted",
            "timeout",
            "timed-out",
            "jailed",
            "jail",
            "quarantine",
            "silenced",
            "penalty",
        ],
        contains_tokens: &[
            "muted",
            "restricted",
            "quarantine",
            "jailed",
            "silenced",
            "timeout",
        ],
        prefer_staff: Some(false),
        prefer_high_coverage: false,
        penalize_high_coverage: true,
    },
];

fn confidence_label(score: i32) -> &'static str {
    if score >= 85 {
        "high"
    } else if score >= 55 {
        "medium"
    } else {
        "low"
    }
}

/// Pure discovery scoring engine across all 27 channel & role settings.
pub fn compute_discovery_suggestions(
    channels: &[DiscoveryChannelInput],
    roles: &[DiscoveryRoleInput],
    human_members: usize,
    current: &CurrentSettingBindings,
) -> HashMap<String, SuggestionSlot> {
    let mut out =
        HashMap::with_capacity(CHANNEL_DISCOVERY_RULES.len() + ROLE_DISCOVERY_RULES.len());

    // 1. Channel suggestions
    for rule in CHANNEL_DISCOVERY_RULES {
        let mut candidates: Vec<SuggestionCandidate> = Vec::new();

        for ch in channels {
            if !rule.allowed_kinds.contains(&ch.kind.as_str()) {
                continue;
            }
            let slug = normalize_entity_slug(&ch.name);
            if slug.is_empty() {
                continue;
            }

            let mut score = 0i32;
            let mut reasons: Vec<String> = Vec::new();

            if let Some(exact) = rule.exact_slugs.iter().find(|&&s| s == slug) {
                score += 95;
                reasons.push(format!("matches '{exact}'"));
            } else if let Some(tok) = rule
                .contains_tokens
                .iter()
                .find(|&&t| slug.contains(t) || slug.split('-').any(|seg| seg == t))
            {
                score += 62;
                reasons.push(format!("name contains '{tok}'"));
            } else if let Some(ref topic) = ch.topic {
                let topic_slug = normalize_entity_slug(topic);
                if let Some(tok) = rule
                    .contains_tokens
                    .iter()
                    .find(|&&t| topic_slug.contains(t))
                {
                    score += 36;
                    reasons.push(format!("topic mentions '{tok}'"));
                }
            }

            if score == 0 {
                continue;
            }

            if let Some(pref_kind) = rule.preferred_kind {
                if ch.kind == pref_kind {
                    score += 15;
                    if pref_kind == "forum" {
                        reasons.push("forum channel".to_string());
                    }
                } else {
                    score -= 10;
                }
            }

            if let Some(want_private) = rule.expect_private {
                if ch.is_private == want_private {
                    score += if want_private { 18 } else { 8 };
                    reasons.push(if want_private {
                        "private to staff".to_string()
                    } else {
                        "public channel".to_string()
                    });
                } else if want_private {
                    score -= 15;
                }
            }

            if let Some(ref parent) = ch.parent_name {
                let parent_slug = normalize_entity_slug(parent);
                if rule.expect_private == Some(true)
                    && (parent_slug.contains("staff")
                        || parent_slug.contains("mod")
                        || parent_slug.contains("admin")
                        || parent_slug.contains("log"))
                {
                    score += 8;
                }
            }

            let manageable = if rule.require_private_threads {
                ch.bot_can_view && ch.bot_can_create_private_threads
            } else {
                ch.bot_can_view && (ch.kind == "forum" || ch.bot_can_send)
            };
            if manageable {
                score += 5;
            } else {
                score -= 12;
                reasons.push("missing bot channel permissions".to_string());
            }

            if score >= 35 {
                candidates.push(SuggestionCandidate {
                    id: ch.id.clone(),
                    name: ch.name.clone(),
                    confidence: confidence_label(score).to_string(),
                    score,
                    reason: reasons.join(", "),
                    manageable,
                    kind: Some(ch.kind.clone()),
                    member_count: None,
                });
            }
        }

        candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        candidates.truncate(3);

        let current_id = current.single.get(rule.key).cloned();
        let top_suggestion = candidates.first().cloned();
        let status = if current_id.is_some() {
            "already_bound"
        } else if top_suggestion.is_some() {
            "suggested"
        } else {
            "missing"
        }
        .to_string();

        out.insert(
            rule.key.to_string(),
            SuggestionSlot {
                entity_type: "channel",
                multi: false,
                current_id,
                current_ids: Vec::new(),
                status,
                top_suggestion,
                candidates,
            },
        );
    }

    // 2. Role suggestions
    for rule in ROLE_DISCOVERY_RULES {
        let mut candidates: Vec<SuggestionCandidate> = Vec::new();

        for role in roles {
            if role.managed {
                continue;
            }
            let slug = normalize_entity_slug(&role.name);
            if slug.is_empty() {
                continue;
            }

            let mut score = 0i32;
            let mut reasons: Vec<String> = Vec::new();

            if let Some(exact) = rule.exact_slugs.iter().find(|&&s| s == slug) {
                score += 92;
                reasons.push(format!("matches '@{exact}'"));
            } else if let Some(tok) = rule
                .contains_tokens
                .iter()
                .find(|&&t| slug == t || slug.split('-').any(|seg| seg == t) || slug.contains(t))
            {
                score += 58;
                reasons.push(format!("name contains '{tok}'"));
            }

            if score == 0 {
                // For flag_moderator_role_ids, also consider staff-permission roles even with creative names
                if rule.key == "flag_moderator_role_ids" && role.is_staff {
                    score += 48;
                    reasons.push("has Discord moderation permissions".to_string());
                } else {
                    continue;
                }
            }

            if let Some(want_staff) = rule.prefer_staff {
                if role.is_staff == want_staff {
                    score += if want_staff { 25 } else { 8 };
                    if want_staff {
                        reasons.push("has moderation permissions".to_string());
                    }
                } else if !want_staff && role.is_staff {
                    // Never recommend a staff role for member/unapproved/splatted/restricted slots.
                    score -= 55;
                }
            }

            if human_members >= 10 {
                let coverage = role.member_count as f64 / human_members as f64;
                if rule.prefer_high_coverage && coverage >= 0.30 {
                    score += 28;
                    reasons.push(format!(
                        "held by {} members ({:.0}%)",
                        role.member_count,
                        coverage * 100.0
                    ));
                } else if rule.penalize_high_coverage && coverage >= 0.50 {
                    score -= 30;
                }
            }

            if role.bot_can_manage {
                score += 6;
            } else if rule.key != "flag_moderator_role_ids" {
                reasons.push("currently above bot role".to_string());
            }

            if score >= 35 {
                candidates.push(SuggestionCandidate {
                    id: role.id.clone(),
                    name: role.name.clone(),
                    confidence: confidence_label(score).to_string(),
                    score,
                    reason: reasons.join(", "),
                    manageable: role.bot_can_manage,
                    kind: None,
                    member_count: Some(role.member_count),
                });
            }
        }

        candidates.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        candidates.truncate(if rule.multi { 5 } else { 3 });

        let (current_id, current_ids) = if rule.multi {
            (
                None,
                current.multi.get(rule.key).cloned().unwrap_or_default(),
            )
        } else {
            (current.single.get(rule.key).cloned(), Vec::new())
        };
        let is_bound = current_id.is_some() || !current_ids.is_empty();
        let top_suggestion = candidates.first().cloned();
        let status = if is_bound {
            "already_bound"
        } else if top_suggestion.is_some() {
            "suggested"
        } else {
            "missing"
        }
        .to_string();

        out.insert(
            rule.key.to_string(),
            SuggestionSlot {
                entity_type: "role",
                multi: rule.multi,
                current_id,
                current_ids,
                status,
                top_suggestion,
                candidates,
            },
        );
    }

    out
}

// ── Pure Provisioning Helpers ─────────────────────────────────────────────────

pub fn default_channel_setting_for_purpose(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "waiting_room" | "approval_waiting_room_channel_id" => {
            Some("approval_waiting_room_channel_id")
        }
        "welcome_report" | "welcome_wagon_report_channel_id" => {
            Some("welcome_wagon_report_channel_id")
        }
        "welcome_celebration" | "welcome_celebration_channel_id" => {
            Some("welcome_celebration_channel_id")
        }
        "mod_log" | "mod_log_channel_id" => Some("mod_log_channel_id"),
        "flag_alert" | "flag_alert_channel_id" => Some("flag_alert_channel_id"),
        "level_up" | "level_up_channel_id" => Some("level_up_channel_id"),
        "sam_digest" | "sam_report_channel_id" => Some("sam_report_channel_id"),
        "qa_forum" | "qa_default_forum_channel_id" => Some("qa_default_forum_channel_id"),
        "qa_mod_alert" | "qa_mod_alert_channel_id" => Some("qa_mod_alert_channel_id"),
        "qa_helper" | "qa_helper_channel_id" => Some("qa_helper_channel_id"),
        "suggestion_board" | "suggestion_board_channel_id" => Some("suggestion_board_channel_id"),
        "suggestion_mod_alert" | "suggestion_mod_alert_channel_id" => {
            Some("suggestion_mod_alert_channel_id")
        }
        "ask_mod_parent" | "ask_mod_parent_channel_id" => Some("ask_mod_parent_channel_id"),
        "ask_mod_alert" | "ask_mod_staff_alert_channel_id" => {
            Some("ask_mod_staff_alert_channel_id")
        }
        "donation_alert" | "donation_alert_channel_id" => Some("donation_alert_channel_id"),
        "goose_channel" | "goose_channel_id" => Some("goose_channel_id"),
        "birthday_channel" | "birthday_channel_id" => Some("birthday_channel_id"),
        "falling_off_report" | "falling_off_channel_id" => Some("falling_off_channel_id"),
        _ => None,
    }
}

pub fn default_role_setting_for_purpose(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "approval_unapproved" | "approval_unapproved_role_id" => {
            Some("approval_unapproved_role_id")
        }
        "approval_member" | "approval_member_role_id" => Some("approval_member_role_id"),
        "welcome_wagon" | "welcome_wagon_role_id" => Some("welcome_wagon_role_id"),
        "welcome_new_in_town" | "welcome_new_in_town_role_id" => {
            Some("welcome_new_in_town_role_id")
        }
        "flag_moderator" | "flag_moderator_role_ids" => Some("flag_moderator_role_ids"),
        "restricted" | "restricted_role_ids" => Some("restricted_role_ids"),
        "tomato_splatted" | "tomato_splatted_role_id" => Some("tomato_splatted_role_id"),
        "supporter" | "donation_supporter_role_id" => Some("donation_supporter_role_id"),
        "qa_helper" | "qa_helper_role_id" => Some("qa_helper_role_id"),
        _ => None,
    }
}

pub fn default_privacy_preset_for_purpose(purpose: &str) -> &'static str {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "waiting_room" | "approval_waiting_room_channel_id" => "waiting_room_gated",
        "mod_log"
        | "mod_log_channel_id"
        | "flag_alert"
        | "flag_alert_channel_id"
        | "welcome_report"
        | "welcome_wagon_report_channel_id"
        | "sam_digest"
        | "sam_report_channel_id"
        | "qa_mod_alert"
        | "qa_mod_alert_channel_id"
        | "qa_helper"
        | "qa_helper_channel_id"
        | "suggestion_mod_alert"
        | "suggestion_mod_alert_channel_id"
        | "ask_mod_alert"
        | "ask_mod_staff_alert_channel_id"
        | "donation_alert"
        | "donation_alert_channel_id"
        | "falling_off_report"
        | "falling_off_channel_id" => "staff_only",
        "ask_mod_parent" | "ask_mod_parent_channel_id" => "public_readonly",
        "qa_forum"
        | "qa_default_forum_channel_id"
        | "suggestion_board"
        | "suggestion_board_channel_id"
        | "welcome_celebration"
        | "welcome_celebration_channel_id"
        | "level_up"
        | "level_up_channel_id"
        | "goose_channel"
        | "goose_channel_id"
        | "birthday_channel"
        | "birthday_channel_id" => "public_chat",
        _ => "inherit_category",
    }
}

pub fn default_topic_for_purpose(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "waiting_room" | "approval_waiting_room_channel_id" => Some(
            "New member check-in room. Add your pronouns using the panel below to unlock the server.",
        ),
        "mod_log" | "mod_log_channel_id" => {
            Some("Automated moderation, onboarding, and configuration audit log for staff.")
        }
        "flag_alert" | "flag_alert_channel_id" => {
            Some("Member-reported safety flags and urgent moderator alerts.")
        }
        "ask_mod_parent" | "ask_mod_parent_channel_id" => Some(
            "Need help from the mod team? Click the button below to open a private Ask a Mod thread.",
        ),
        "qa_forum" | "qa_default_forum_channel_id" => {
            Some("Community questions and answers. Browse existing threads or ask a new question.")
        }
        "suggestion_board" | "suggestion_board_channel_id" => {
            Some("Share ideas and vote on community suggestions.")
        }
        _ => None,
    }
}

pub fn default_role_color_for_purpose(purpose: &str) -> u32 {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "approval_member" | "approval_member_role_id" => 0x2E_CC_71,
        "approval_unapproved" | "approval_unapproved_role_id" => 0xE6_7E_22,
        "welcome_wagon" | "welcome_wagon_role_id" => 0x34_98_DB,
        "welcome_new_in_town" | "welcome_new_in_town_role_id" => 0x1A_BC_9C,
        "flag_moderator" | "flag_moderator_role_ids" => 0x9B_59_B6,
        "tomato_splatted" | "tomato_splatted_role_id" => 0xE7_4C_3C,
        "supporter" | "donation_supporter_role_id" => 0xF1_C4_0F,
        "qa_helper" | "qa_helper_role_id" => 0x58_65_F2,
        _ => 0x00_00_00,
    }
}

pub fn parse_provision_channel_kind(raw: &str) -> Result<ChannelType, &'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "text" | "" => Ok(ChannelType::Text),
        "forum" => Ok(ChannelType::Forum),
        "news" | "announcement" => Ok(ChannelType::News),
        "category" => Ok(ChannelType::Category),
        _ => Err("Channel kind must be 'text', 'forum', 'news', or 'category'."),
    }
}

/// Pure, unit-tested atomic overwrite builder for channel provisioning.
/// Guarantees the bot receives an explicit allow overwrite so it can NEVER lock itself out
/// of a private or read-only channel it just created.
#[allow(clippy::too_many_arguments)]
pub fn build_channel_provision_overwrites(
    guild_id: u64,
    bot_uid: u64,
    purpose: &str,
    kind: ChannelType,
    privacy_preset: &str,
    staff_role_ids: &[u64],
    unapproved_role_id: Option<u64>,
    member_role_id: Option<u64>,
    parent_overwrites: Option<&[PermissionOverwrite]>,
    bot_effective_perms: Permissions,
) -> Result<Vec<PermissionOverwrite>, &'static str> {
    let everyone = RoleId::new(guild_id);
    let bot_member = UserId::new(bot_uid);

    // Compute desired bot explicit allow permissions (clamped to what bot actually holds unless admin).
    let mut desired_bot_allow = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::EMBED_LINKS
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::ATTACH_FILES
        | Permissions::ADD_REACTIONS;
    if purpose.eq_ignore_ascii_case("ask_mod_parent")
        || purpose.eq_ignore_ascii_case("ask_mod_parent_channel_id")
    {
        desired_bot_allow |= Permissions::CREATE_PRIVATE_THREADS
            | Permissions::SEND_MESSAGES_IN_THREADS
            | Permissions::MANAGE_THREADS;
    }
    if kind == ChannelType::Forum {
        desired_bot_allow |= Permissions::SEND_MESSAGES_IN_THREADS | Permissions::MANAGE_THREADS;
    }
    let bot_allow = if bot_effective_perms.administrator() {
        desired_bot_allow
    } else {
        desired_bot_allow & bot_effective_perms
    };
    let bot_allow_ow = PermissionOverwrite {
        allow: bot_allow | Permissions::VIEW_CHANNEL,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(bot_member),
    };

    let staff_allow =
        Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::READ_MESSAGE_HISTORY;

    let mut overwrites: Vec<PermissionOverwrite> = Vec::new();
    let mut seen_roles: HashSet<u64> = HashSet::new();

    match privacy_preset.trim().to_ascii_lowercase().as_str() {
        "staff_only" => {
            overwrites.push(PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
                kind: PermissionOverwriteType::Role(everyone),
            });
            for &rid in staff_role_ids {
                if rid != guild_id && seen_roles.insert(rid) {
                    overwrites.push(PermissionOverwrite {
                        allow: staff_allow,
                        deny: Permissions::empty(),
                        kind: PermissionOverwriteType::Role(RoleId::new(rid)),
                    });
                }
            }
            overwrites.push(bot_allow_ow);
        }
        "waiting_room_gated" => {
            overwrites.push(PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
                kind: PermissionOverwriteType::Role(everyone),
            });
            if let Some(unapp_rid) = unapproved_role_id
                && unapp_rid != guild_id
                && seen_roles.insert(unapp_rid)
            {
                overwrites.push(PermissionOverwrite {
                    allow: Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY,
                    deny: Permissions::SEND_MESSAGES
                        | Permissions::ADD_REACTIONS
                        | Permissions::CREATE_PUBLIC_THREADS
                        | Permissions::CREATE_PRIVATE_THREADS,
                    kind: PermissionOverwriteType::Role(RoleId::new(unapp_rid)),
                });
            }
            if let Some(mem_rid) = member_role_id
                && mem_rid != guild_id
                && seen_roles.insert(mem_rid)
            {
                overwrites.push(PermissionOverwrite {
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                    kind: PermissionOverwriteType::Role(RoleId::new(mem_rid)),
                });
            }
            for &rid in staff_role_ids {
                if rid != guild_id && seen_roles.insert(rid) {
                    overwrites.push(PermissionOverwrite {
                        allow: staff_allow,
                        deny: Permissions::empty(),
                        kind: PermissionOverwriteType::Role(RoleId::new(rid)),
                    });
                }
            }
            overwrites.push(bot_allow_ow);
        }
        "public_readonly" => {
            overwrites.push(PermissionOverwrite {
                allow: Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY,
                deny: Permissions::SEND_MESSAGES
                    | Permissions::ADD_REACTIONS
                    | Permissions::CREATE_PUBLIC_THREADS
                    | Permissions::CREATE_PRIVATE_THREADS,
                kind: PermissionOverwriteType::Role(everyone),
            });
            for &rid in staff_role_ids {
                if rid != guild_id && seen_roles.insert(rid) {
                    overwrites.push(PermissionOverwrite {
                        allow: staff_allow,
                        deny: Permissions::empty(),
                        kind: PermissionOverwriteType::Role(RoleId::new(rid)),
                    });
                }
            }
            overwrites.push(bot_allow_ow);
        }
        "public_chat" => {
            overwrites.push(bot_allow_ow);
        }
        "inherit_category" | "" => {
            if let Some(parent_ows) = parent_overwrites {
                overwrites.extend(parent_ows.iter().cloned());
                let denies_everyone = parent_ows.iter().any(|ow| {
                    ow.kind == PermissionOverwriteType::Role(everyone)
                        && ow.deny.contains(Permissions::VIEW_CHANNEL)
                });
                let has_bot_ow = parent_ows
                    .iter()
                    .any(|ow| ow.kind == PermissionOverwriteType::Member(bot_member));
                if denies_everyone && !has_bot_ow {
                    overwrites.push(bot_allow_ow);
                }
            }
        }
        _ => {
            return Err(
                "privacy_preset must be 'staff_only', 'waiting_room_gated', 'public_readonly', 'public_chat', or 'inherit_category'.",
            );
        }
    }

    Ok(overwrites)
}

// ── Setting Binding Helpers ───────────────────────────────────────────────────

pub(crate) async fn bind_channel_to_setting(
    state: &AppState,
    guild_id: u64,
    setting_key: &str,
    channel_id: u64,
) -> Result<bool, ApiError> {
    // 1. Core `guild_settings` channel bindings
    if db::settings::bind_guild_setting_channel(&state.pool, guild_id, setting_key, channel_id)
        .await
        .map_err(|err| internal_db_error("bind_guild_setting_channel", err))?
    {
        state.invalidate_guild_config(guild_id);
        return Ok(true);
    }

    // 2. Feature-specific table bindings
    match setting_key {
        "qa_default_forum_channel_id" | "qa_mod_alert_channel_id" | "qa_helper_channel_id" => {
            let cur = db::qa::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("qa::get_settings", err))?;
            let mut update = QaSettingsUpdate {
                enabled: cur.enabled,
                public_web_enabled: cur.public_web_enabled,
                mod_alert_channel_id: cur
                    .mod_alert_channel_id
                    .and_then(from_db_id)
                    .map(|n| n.get()),
                helper_channel_id: cur.helper_channel_id.and_then(from_db_id).map(|n| n.get()),
                helper_role_id: cur.helper_role_id.and_then(from_db_id).map(|n| n.get()),
                default_forum_channel_id: cur
                    .default_forum_channel_id
                    .and_then(from_db_id)
                    .map(|n| n.get()),
                forum_sync_enabled: cur.forum_sync_enabled,
                forum_auto_archive_on_close: cur.forum_auto_archive_on_close,
                escalation_enabled: cur.escalation_enabled,
                xp_awards_enabled: cur.xp_awards_enabled,
                xp_accepted_answer: cur.xp_accepted_answer,
                xp_highly_voted_question: cur.xp_highly_voted_question,
                xp_highly_voted_answer: cur.xp_highly_voted_answer,
                highly_voted_question_threshold: cur.highly_voted_question_threshold,
                highly_voted_answer_threshold: cur.highly_voted_answer_threshold,
                questions_per_day: cur.questions_per_day,
                answers_per_day: cur.answers_per_day,
            };
            match setting_key {
                "qa_default_forum_channel_id" => update.default_forum_channel_id = Some(channel_id),
                "qa_mod_alert_channel_id" => update.mod_alert_channel_id = Some(channel_id),
                "qa_helper_channel_id" => update.helper_channel_id = Some(channel_id),
                _ => {}
            }
            db::qa::upsert_settings(&state.pool, guild_id, &update)
                .await
                .map_err(|err| internal_db_error("qa::upsert_settings", err))?;
            Ok(true)
        }
        "suggestion_board_channel_id" | "suggestion_mod_alert_channel_id" => {
            let cur = db::suggestions::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("suggestions::get_settings", err))?;
            let mut update = SuggestionSettingsUpdate {
                enabled: cur.enabled,
                require_approval: cur.require_approval,
                board_channel_id: cur.board_channel_id.and_then(from_db_id).map(|n| n.get()),
                mod_alert_channel_id: cur
                    .mod_alert_channel_id
                    .and_then(from_db_id)
                    .map(|n| n.get()),
                auto_create_discussion_thread: cur.auto_create_discussion_thread,
                allow_anonymous: cur.allow_anonymous,
                suggestions_per_day: cur.suggestions_per_day,
            };
            if setting_key == "suggestion_board_channel_id" {
                update.board_channel_id = Some(channel_id);
            } else {
                update.mod_alert_channel_id = Some(channel_id);
            }
            db::suggestions::upsert_settings(&state.pool, guild_id, &update)
                .await
                .map_err(|err| internal_db_error("suggestions::upsert_settings", err))?;
            Ok(true)
        }
        "ask_mod_parent_channel_id" | "ask_mod_staff_alert_channel_id" => {
            let cur = db::ask_mod::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("ask_mod::get_settings", err))?;
            let ping_roles: Vec<String> = cur
                .parsed_ping_role_ids()
                .into_iter()
                .map(|id| id.to_string())
                .collect();
            let mut update = AskModSettingsUpdate {
                enabled: cur.enabled,
                parent_channel_id: cur.parent_channel_id.and_then(from_db_id).map(|n| n.get()),
                staff_alert_channel_id: cur
                    .staff_alert_channel_id
                    .and_then(from_db_id)
                    .map(|n| n.get()),
                ping_role_ids: ping_roles,
                max_open_per_user: cur.max_open_per_user,
                cooldown_minutes: cur.cooldown_minutes,
                auto_archive_minutes: cur.auto_archive_minutes,
                welcome_message: cur.welcome_message,
                dm_on_close: cur.dm_on_close,
            };
            if setting_key == "ask_mod_parent_channel_id" {
                update.parent_channel_id = Some(channel_id);
            } else {
                update.staff_alert_channel_id = Some(channel_id);
            }
            db::ask_mod::upsert_settings(&state.pool, guild_id, &update)
                .await
                .map_err(|err| internal_db_error("ask_mod::upsert_settings", err))?;
            Ok(true)
        }
        "donation_alert_channel_id" => {
            let gcfg = state.guild_config(guild_id).await;
            let fallback_supporter = gcfg
                .is_primary
                .then_some(state.config.supporter_role_id)
                .flatten();
            let cur = db::donations::get_settings(
                &state.pool,
                guild_id,
                &state.config.givebutter_donation_url,
                fallback_supporter,
            )
            .await
            .map_err(|err| internal_db_error("donations::get_settings", err))?;
            db::donations::upsert_settings(
                &state.pool,
                guild_id,
                &DonationSettingsUpdate {
                    enabled: Some(cur.enabled),
                    donation_url: cur.donation_url,
                    supporter_role_id: cur.supporter_role_id.and_then(from_db_id).map(|n| n.get()),
                    alert_channel_id: Some(channel_id),
                    self_service_claim_enabled: cur.self_service_claim_enabled,
                    auto_revoke_on_refund: cur.auto_revoke_on_refund,
                    send_confirmation_dm: cur.send_confirmation_dm,
                    code_ttl_minutes: cur.code_ttl_minutes,
                    max_verify_attempts: cur.max_verify_attempts,
                },
            )
            .await
            .map_err(|err| internal_db_error("donations::upsert_settings", err))?;
            Ok(true)
        }
        "goose_channel_id" => {
            db::goose::upsert_settings(
                &state.pool,
                guild_id,
                &UpdateGooseSettings {
                    enabled: None,
                    channel_id: Some(Some(channel_id)),
                    spawn_chance: None,
                    base_duration_minutes: None,
                    max_duration_minutes: None,
                    feed_cooldown_seconds: None,
                    action_interval_min_minutes: None,
                    action_interval_max_minutes: None,
                    ammo_expiry_hours: None,
                    footprints_enabled: None,
                    new_member_bonus_enabled: None,
                },
            )
            .await
            .map_err(|err| internal_db_error("goose::upsert_settings", err))?;
            Ok(true)
        }
        "birthday_channel_id" => {
            let cur = db::announcements::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("announcements::get_settings", err))?;
            db::announcements::upsert_settings(
                &state.pool,
                guild_id,
                &UpdateProfileBirthdaySettings {
                    scheduled_announcements_enabled: cur.scheduled_announcements_enabled,
                    birthday_announcements_enabled: cur.birthday_announcements_enabled,
                    birthday_channel_id: Some(channel_id),
                    guild_timezone: cur.guild_timezone,
                    birthday_announce_hour: cur.birthday_announce_hour,
                    birthday_message_template: cur.birthday_message_template,
                },
            )
            .await
            .map_err(|err| internal_db_error("announcements::upsert_settings", err))?;
            Ok(true)
        }
        "falling_off_channel_id" => {
            let cur = db::onboarding::checkins::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("checkins::get_settings", err))?;
            db::onboarding::checkins::upsert_settings(
                &state.pool,
                guild_id,
                &UpdateCheckinSettingsInput {
                    checkin_dms_enabled: cur.checkin_dms_enabled,
                    checkin_delays_hours: cur.checkin_delays_hours,
                    checkin_templates: cur.checkin_templates,
                    falling_off_enabled: cur.falling_off_enabled,
                    falling_off_days: cur.falling_off_days,
                    falling_off_channel_id: Some(channel_id),
                },
            )
            .await
            .map_err(|err| internal_db_error("checkins::upsert_settings", err))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(crate) async fn bind_role_to_setting(
    state: &AppState,
    guild_id: u64,
    setting_key: &str,
    role_id: u64,
) -> Result<bool, ApiError> {
    if db::settings::bind_guild_setting_role(&state.pool, guild_id, setting_key, role_id)
        .await
        .map_err(|err| internal_db_error("bind_guild_setting_role", err))?
    {
        state.invalidate_guild_config(guild_id);
        return Ok(true);
    }

    match setting_key {
        "qa_helper_role_id" => {
            let cur = db::qa::get_settings(&state.pool, guild_id)
                .await
                .map_err(|err| internal_db_error("qa::get_settings", err))?;
            db::qa::upsert_settings(
                &state.pool,
                guild_id,
                &QaSettingsUpdate {
                    enabled: cur.enabled,
                    public_web_enabled: cur.public_web_enabled,
                    mod_alert_channel_id: cur
                        .mod_alert_channel_id
                        .and_then(from_db_id)
                        .map(|n| n.get()),
                    helper_channel_id: cur.helper_channel_id.and_then(from_db_id).map(|n| n.get()),
                    helper_role_id: Some(role_id),
                    default_forum_channel_id: cur
                        .default_forum_channel_id
                        .and_then(from_db_id)
                        .map(|n| n.get()),
                    forum_sync_enabled: cur.forum_sync_enabled,
                    forum_auto_archive_on_close: cur.forum_auto_archive_on_close,
                    escalation_enabled: cur.escalation_enabled,
                    xp_awards_enabled: cur.xp_awards_enabled,
                    xp_accepted_answer: cur.xp_accepted_answer,
                    xp_highly_voted_question: cur.xp_highly_voted_question,
                    xp_highly_voted_answer: cur.xp_highly_voted_answer,
                    highly_voted_question_threshold: cur.highly_voted_question_threshold,
                    highly_voted_answer_threshold: cur.highly_voted_answer_threshold,
                    questions_per_day: cur.questions_per_day,
                    answers_per_day: cur.answers_per_day,
                },
            )
            .await
            .map_err(|err| internal_db_error("qa::upsert_settings", err))?;
            Ok(true)
        }
        "donation_supporter_role_id" => {
            let gcfg = state.guild_config(guild_id).await;
            let fallback_supporter = gcfg
                .is_primary
                .then_some(state.config.supporter_role_id)
                .flatten();
            let cur = db::donations::get_settings(
                &state.pool,
                guild_id,
                &state.config.givebutter_donation_url,
                fallback_supporter,
            )
            .await
            .map_err(|err| internal_db_error("donations::get_settings", err))?;
            db::donations::upsert_settings(
                &state.pool,
                guild_id,
                &DonationSettingsUpdate {
                    enabled: Some(cur.enabled),
                    donation_url: cur.donation_url,
                    supporter_role_id: Some(role_id),
                    alert_channel_id: cur.alert_channel_id.and_then(from_db_id).map(|n| n.get()),
                    self_service_claim_enabled: cur.self_service_claim_enabled,
                    auto_revoke_on_refund: cur.auto_revoke_on_refund,
                    send_confirmation_dm: cur.send_confirmation_dm,
                    code_ttl_minutes: cur.code_ttl_minutes,
                    max_verify_attempts: cur.max_verify_attempts,
                },
            )
            .await
            .map_err(|err| internal_db_error("donations::upsert_settings", err))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

// ── Live Discord Guild Context Helper ─────────────────────────────────────────

pub(crate) struct LiveOnboardingGuildContext {
    pub(crate) handle: crate::state::DiscordHandle,
    pub(crate) guild_id: GuildId,
    pub(crate) guild_name: String,
    pub(crate) owner_id: UserId,
    pub(crate) has_community: bool,
    pub(crate) has_news_feature: bool,
    pub(crate) bot_uid: UserId,
    pub(crate) bot_roles: Vec<RoleId>,
    pub(crate) bot_guild_perms: Permissions,
    pub(crate) bot_top_rank: Option<(i16, Reverse<u64>)>,
    pub(crate) bot_top_pos: i64,
    pub(crate) actor_is_local_bypass: bool,
    pub(crate) actor_is_bot_owner: bool,
    pub(crate) actor_is_guild_owner: bool,
    pub(crate) actor_guild_perms: Option<Permissions>,
    pub(crate) actor_top_rank: Option<(i16, Reverse<u64>)>,
    pub(crate) channels: HashMap<ChannelId, GuildChannel>,
    pub(crate) roles: HashMap<RoleId, Role>,
    pub(crate) role_member_counts: HashMap<u64, u64>,
}

/// Validate a role before binding it to a slot that can grant it automatically.
pub(crate) fn validate_onboarding_role_binding(
    ctx: &LiveOnboardingGuildContext,
    role: &Role,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), ApiError> {
    crate::bot::approval::validate_onboarding_role_attrs(
        ctx.guild_id.get(),
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        ctx.bot_top_rank,
        gcfg,
    )
    .map_err(|reason| ApiError::new(StatusCode::BAD_REQUEST, reason))?;

    if !ctx
        .bot_guild_perms
        .intersects(Permissions::ADMINISTRATOR | Permissions::MANAGE_ROLES)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs Manage Roles to assign onboarding roles.",
        ));
    }
    if ctx.actor_is_guild_owner || ctx.actor_is_bot_owner || ctx.actor_is_local_bypass {
        return Ok(());
    }
    let perms = ctx.actor_guild_perms.unwrap_or_else(Permissions::empty);
    if !perms.intersects(Permissions::ADMINISTRATOR | Permissions::MANAGE_ROLES)
        || (!perms.administrator() && !perms.contains(role.permissions))
        || ctx
            .actor_top_rank
            .is_none_or(|rank| rank <= (role.position, Reverse(role.id.get())))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You need Manage Roles and authority over this role to bind it for automatic assignment.",
        ));
    }
    Ok(())
}

pub(crate) async fn load_live_onboarding_context(
    state: &AppState,
    gid: u64,
    actor: &StaffSession,
) -> Result<LiveOnboardingGuildContext, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is not connected right now. Reconnect the bot and try again.",
        ));
    };

    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;
    let actor_is_local_bypass =
        actor.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid = actor
        .user_id
        .parse::<u64>()
        .ok()
        .filter(|&id| id > 0)
        .map(UserId::new);

    let (live_channels_res, live_roles_res, live_bot_res, live_actor_res) = tokio::join!(
        guild_id.channels(&handle.http),
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        async {
            if actor_is_local_bypass || actor.is_bot_owner {
                return None;
            }
            match actor_uid {
                Some(uid) => Some(guild_id.member(&handle.http, uid).await),
                None => None,
            }
        },
    );

    let live_channels: HashMap<ChannelId, GuildChannel> = live_channels_res
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Failed to fetch live guild channels for onboarding");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Could not load live server channels from Discord. Please try again.",
            )
        })?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();

    let live_roles: HashMap<RoleId, Role> = live_roles_res
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles for onboarding");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Could not load live server roles from Discord. Please try again.",
            )
        })?
        .into_iter()
        .map(|r| (r.id, r))
        .collect();

    let cached_meta = handle.cache.guild(guild_id).map(|g| {
        let mut counts: HashMap<u64, u64> = HashMap::new();
        for m in g.members.iter() {
            for rid in &m.roles {
                *counts.entry(rid.get()).or_insert(0) += 1;
            }
        }
        (
            g.name.to_string(),
            g.owner_id,
            g.features.iter().any(|f| f.as_str() == "COMMUNITY"),
            g.features.iter().any(|f| f.as_str() == "NEWS"),
            g.members.get(&bot_uid).map(|m| m.roles.to_vec()),
            actor_uid.and_then(|uid| g.members.get(&uid).map(|m| m.roles.to_vec())),
            counts,
        )
    });

    let Some((
        guild_name,
        owner_id,
        has_community,
        has_news_feature,
        cached_bot_roles,
        cached_actor_roles,
        role_member_counts,
    )) = cached_meta
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server cache is not ready yet. Try again in a moment.",
        ));
    };

    let bot_roles = live_bot_res
        .ok()
        .map(|m| m.roles.to_vec())
        .or(cached_bot_roles)
        .unwrap_or_default();
    let bot_guild_perms =
        compute_guild_permissions_for_roles(gid, owner_id, bot_uid, &bot_roles, &live_roles);
    let (bot_top_rank, bot_top_pos, _) = compute_bot_top_role(gid, &bot_roles, &live_roles);

    let actor_is_guild_owner = actor_uid == Some(owner_id);
    let actor_roles = match live_actor_res {
        Some(Ok(m)) => Some(m.roles.to_vec()),
        Some(Err(_)) => cached_actor_roles,
        None => cached_actor_roles,
    };
    let actor_guild_perms = match (actor_uid, actor_roles.as_deref()) {
        (Some(uid), Some(rids)) => Some(compute_guild_permissions_for_roles(
            gid,
            owner_id,
            uid,
            rids,
            &live_roles,
        )),
        _ => None,
    };
    let actor_top_rank = actor_roles
        .as_deref()
        .and_then(|rids| compute_bot_top_role(gid, rids, &live_roles).0);

    Ok(LiveOnboardingGuildContext {
        handle,
        guild_id,
        guild_name,
        owner_id,
        has_community,
        has_news_feature,
        bot_uid,
        bot_roles,
        bot_guild_perms,
        bot_top_rank,
        bot_top_pos,
        actor_is_local_bypass,
        actor_is_bot_owner: actor.is_bot_owner,
        actor_is_guild_owner,
        actor_guild_perms,
        actor_top_rank,
        channels: live_channels,
        roles: live_roles,
        role_member_counts,
    })
}

// ── Route 1: GET /api/onboarding/discovery ────────────────────────────────────

pub async fn get_onboarding_discovery(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<OnboardingDiscoveryResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;

    // Load feature settings in parallel to build current bindings + module readiness.
    let fallback_supporter = gcfg
        .is_primary
        .then_some(state.config.supporter_role_id)
        .flatten();
    let (qa_res, sug_res, ask_res, don_res, goose_res, ann_res, checkin_res, xp_res) = tokio::join!(
        db::qa::get_settings(&state.pool, gid),
        db::suggestions::get_settings(&state.pool, gid),
        db::ask_mod::get_settings(&state.pool, gid),
        db::donations::get_settings(
            &state.pool,
            gid,
            &state.config.givebutter_donation_url,
            fallback_supporter,
        ),
        db::goose::get_settings(&state.pool, gid),
        db::announcements::get_settings(&state.pool, gid),
        db::onboarding::checkins::get_settings(&state.pool, gid),
        db::xp_ledger::get_xp_settings(&state.pool, gid),
    );

    let mut current = CurrentSettingBindings::default();
    let mut put_opt = |key: &str, val: Option<u64>| {
        if let Some(id) = val {
            current.single.insert(key.to_string(), id.to_string());
        }
    };
    put_opt(
        "approval_waiting_room_channel_id",
        gcfg.approval_waiting_room_channel_id,
    );
    put_opt(
        "approval_unapproved_role_id",
        gcfg.approval_unapproved_role_id,
    );
    put_opt("approval_member_role_id", gcfg.approval_member_role_id);
    put_opt("welcome_wagon_role_id", gcfg.welcome_wagon_role_id);
    put_opt(
        "welcome_new_in_town_role_id",
        gcfg.welcome_new_in_town_role_id,
    );
    put_opt(
        "welcome_wagon_report_channel_id",
        gcfg.welcome_wagon_report_channel_id,
    );
    put_opt(
        "welcome_celebration_channel_id",
        gcfg.welcome_celebration_channel_id,
    );
    put_opt("mod_log_channel_id", gcfg.mod_log_channel_id);
    put_opt("flag_alert_channel_id", gcfg.flag_alert_channel_id);
    put_opt("level_up_channel_id", gcfg.level_up_channel_id);
    put_opt("sam_report_channel_id", gcfg.sam_report_channel_id);
    put_opt("tomato_splatted_role_id", gcfg.tomato_splatted_role_id);

    if !gcfg.flag_moderator_role_ids.is_empty() {
        let mut ids: Vec<String> = gcfg
            .flag_moderator_role_ids
            .iter()
            .map(|id| id.to_string())
            .collect();
        ids.sort();
        current
            .multi
            .insert("flag_moderator_role_ids".to_string(), ids);
    }
    if !gcfg.restricted_role_ids.is_empty() {
        let mut ids: Vec<String> = gcfg
            .restricted_role_ids
            .iter()
            .map(|id| id.to_string())
            .collect();
        ids.sort();
        current.multi.insert("restricted_role_ids".to_string(), ids);
    }

    if let Ok(ref qa) = qa_res {
        put_opt(
            "qa_default_forum_channel_id",
            qa.default_forum_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
        put_opt(
            "qa_mod_alert_channel_id",
            qa.mod_alert_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
        put_opt(
            "qa_helper_channel_id",
            qa.helper_channel_id.and_then(from_db_id).map(|n| n.get()),
        );
        put_opt(
            "qa_helper_role_id",
            qa.helper_role_id.and_then(from_db_id).map(|n| n.get()),
        );
    }
    if let Ok(ref sug) = sug_res {
        put_opt(
            "suggestion_board_channel_id",
            sug.board_channel_id.and_then(from_db_id).map(|n| n.get()),
        );
        put_opt(
            "suggestion_mod_alert_channel_id",
            sug.mod_alert_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
    }
    if let Ok(ref ask) = ask_res {
        put_opt(
            "ask_mod_parent_channel_id",
            ask.parent_channel_id.and_then(from_db_id).map(|n| n.get()),
        );
        put_opt(
            "ask_mod_staff_alert_channel_id",
            ask.staff_alert_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
    }
    if let Ok(ref don) = don_res {
        put_opt(
            "donation_supporter_role_id",
            don.supporter_role_id.and_then(from_db_id).map(|n| n.get()),
        );
        put_opt(
            "donation_alert_channel_id",
            don.alert_channel_id.and_then(from_db_id).map(|n| n.get()),
        );
    }
    if let Ok(ref goose) = goose_res {
        put_opt(
            "goose_channel_id",
            goose.channel_id.and_then(from_db_id).map(|n| n.get()),
        );
    }
    if let Ok(ref ann) = ann_res {
        put_opt(
            "birthday_channel_id",
            ann.birthday_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
    }
    if let Ok(ref ck) = checkin_res {
        put_opt(
            "falling_off_channel_id",
            ck.falling_off_channel_id
                .and_then(from_db_id)
                .map(|n| n.get()),
        );
    }

    // Gather Discord live/cached data (degrading gracefully if bot is offline).
    let mut guild_name = gcfg
        .guild_name
        .clone()
        .unwrap_or_else(|| format!("Server {gid}"));
    let mut total_members = 0u64;
    let mut cached_members = 0usize;
    let mut human_members = 0usize;
    let mut staff_members = 0usize;
    let mut has_community = false;
    let mut has_news_feature = false;
    let mut bot_top_role_position = 0i64;
    let mut bot_top_role_id: Option<String> = None;
    let mut bot_ceiling_compressed = false;
    let mut roles_above_bot_count = 0usize;
    let mut roles_above_bot_sample: Vec<String> = Vec::new();
    let mut bot_guild_perms = Permissions::empty();
    let mut disc_channels: Vec<DiscoveryChannelInput> = Vec::new();
    let mut disc_roles: Vec<DiscoveryRoleInput> = Vec::new();
    let mut role_names_by_id: HashMap<String, String> = HashMap::new();

    struct MemberImpactRow {
        roles: Vec<RoleId>,
        effective_name: Option<String>,
        is_staff: bool,
    }
    let mut cached_human_rows: Vec<MemberImpactRow> = Vec::new();

    if let Some(handle) = state.discord_handle().await {
        let guild_id = GuildId::new(gid);
        let bot_uid = handle.cache.current_user().id;

        let cached_snap = handle.cache.guild(guild_id).map(|g| {
            let mut role_counts: HashMap<u64, u64> = HashMap::new();
            let mut humans = Vec::new();
            let mut staff_ct = 0usize;
            for m in g.members.iter() {
                for rid in &m.roles {
                    *role_counts.entry(rid.get()).or_insert(0) += 1;
                }
                if m.user.bot() || m.pending() || m.flags.contains(GuildMemberFlags::IS_GUEST) {
                    continue;
                }
                let is_owner = m.user.id == g.owner_id;
                let staff_flag = is_owner
                    || is_staff_member(
                        &state.config,
                        &gcfg,
                        m.user.id.get(),
                        &m.roles,
                        g.member_permissions(m),
                    );
                if staff_flag {
                    staff_ct += 1;
                }
                humans.push(MemberImpactRow {
                    roles: m.roles.to_vec(),
                    effective_name: m
                        .nick
                        .as_deref()
                        .or(m.user.global_name.as_deref())
                        .map(str::to_string),
                    is_staff: staff_flag,
                });
            }
            let channels: HashMap<ChannelId, GuildChannel> = g
                .viewable_channels
                .iter()
                .map(|c| (c.id, c.clone()))
                .collect();
            let roles: HashMap<RoleId, Role> = g.roles.iter().map(|r| (r.id, r.clone())).collect();
            (
                g.name.to_string(),
                g.owner_id,
                u64::from(g.member_count.get()),
                g.members.len(),
                g.features.iter().any(|f| f.as_str() == "COMMUNITY"),
                g.features.iter().any(|f| f.as_str() == "NEWS"),
                g.members.get(&bot_uid).map(|bm| bm.roles.to_vec()),
                channels,
                roles,
                role_counts,
                humans,
                staff_ct,
            )
        });

        if let Some((
            name,
            owner_id,
            tot_mem,
            cached_mem,
            comm,
            news,
            mut bot_roles_opt,
            mut channels_map,
            mut roles_map,
            role_counts,
            humans,
            staff_ct,
        )) = cached_snap
        {
            guild_name = name;
            total_members = tot_mem;
            cached_members = cached_mem;
            has_community = comm;
            has_news_feature = news;
            human_members = humans.len();
            staff_members = staff_ct;
            cached_human_rows = humans;

            // Refresh channels/roles/bot member via REST with graceful fallback to cache.
            let (live_ch, live_rl, live_bm) = tokio::join!(
                guild_id.channels(&handle.http),
                guild_id.roles(&handle.http),
                guild_id.member(&handle.http, bot_uid),
            );
            if let Ok(chs) = live_ch {
                channels_map = chs.into_iter().map(|c| (c.id, c)).collect();
            }
            if let Ok(rls) = live_rl {
                roles_map = rls.into_iter().map(|r| (r.id, r)).collect();
            }
            if let Ok(bm) = live_bm {
                bot_roles_opt = Some(bm.roles.to_vec());
            }

            let bot_roles_slice = bot_roles_opt.as_deref();
            bot_guild_perms = bot_roles_slice
                .map(|br| {
                    compute_guild_permissions_for_roles(gid, owner_id, bot_uid, br, &roles_map)
                })
                .unwrap_or_else(Permissions::empty);
            let bot_perms_meta = BotPermissionsMeta::from_permissions(bot_guild_perms);
            let (bot_top_rank, top_pos, top_id) = bot_roles_slice
                .map(|br| compute_bot_top_role(gid, br, &roles_map))
                .unwrap_or((None, 0, None));
            bot_top_role_position = top_pos;
            bot_top_role_id = top_id;
            bot_ceiling_compressed = compute_bot_ceiling_compressed(gid, bot_top_rank, &roles_map);

            let mut above: Vec<(i16, String)> = roles_map
                .values()
                .filter(|r| {
                    r.id.get() != gid
                        && !r.managed()
                        && !bot_roles_slice.is_some_and(|br| br.contains(&r.id))
                        && !bot_top_rank.is_some_and(|top| (r.position, Reverse(r.id.get())) < top)
                })
                .map(|r| (r.position, r.name.to_string()))
                .collect();
            above.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            roles_above_bot_count = above.len();
            roles_above_bot_sample = above.into_iter().take(10).map(|(_, n)| n).collect();

            for ch in channels_map.values() {
                let meta = build_channel_meta(
                    gid,
                    owner_id,
                    bot_uid,
                    bot_roles_slice,
                    &roles_map,
                    ch,
                    &channels_map,
                );
                disc_channels.push(DiscoveryChannelInput {
                    id: meta.id,
                    name: meta.name,
                    kind: meta.kind,
                    parent_name: meta.parent_name,
                    topic: meta.topic,
                    is_private: meta.is_private,
                    bot_can_view: meta.bot_can_view,
                    bot_can_send: meta.bot_can_send,
                    bot_can_create_private_threads: meta.bot_can_create_private_threads,
                });
            }

            for role in roles_map.values().filter(|r| r.id.get() != gid) {
                let member_count = role_counts.get(&role.id.get()).copied().unwrap_or(0);
                let meta = build_role_meta(
                    gid,
                    role,
                    bot_top_rank,
                    bot_perms_meta.manage_roles,
                    member_count,
                    &gcfg,
                );
                role_names_by_id.insert(meta.id.clone(), meta.name.clone());
                disc_roles.push(DiscoveryRoleInput {
                    id: meta.id,
                    name: meta.name,
                    managed: meta.managed,
                    bot_can_manage: meta.bot_can_manage,
                    member_count: meta.member_count,
                    is_staff: meta.is_staff,
                });
            }
        }
    }

    let suggestions =
        compute_discovery_suggestions(&disc_channels, &disc_roles, human_members, &current);

    // Compute member impact against saved `approval_member_role_id` or top discovered candidate.
    let candidate_member_role_id = gcfg
        .approval_member_role_id
        .map(|id| id.to_string())
        .or_else(|| {
            suggestions
                .get("approval_member_role_id")
                .and_then(|slot| slot.top_suggestion.as_ref())
                .map(|c| c.id.clone())
        });
    let candidate_member_role_name = candidate_member_role_id
        .as_ref()
        .and_then(|id| role_names_by_id.get(id).cloned());
    let candidate_member_rid = candidate_member_role_id
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
        .map(RoleId::new);

    let pronoun_re = RegexBuilder::new(&gcfg.pronoun_regex)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .ok();

    let mut holding_member_role = 0usize;
    let mut missing_member_role_non_staff = 0usize;
    let mut matching_pronoun_regex = 0usize;
    let mut missing_pronoun_regex = 0usize;

    for row in &cached_human_rows {
        if row.is_staff {
            continue;
        }
        let has_role = candidate_member_rid.is_some_and(|rid| row.roles.contains(&rid));
        if has_role {
            holding_member_role += 1;
        } else {
            missing_member_role_non_staff += 1;
        }
        if let Some(ref re) = pronoun_re {
            if row
                .effective_name
                .as_deref()
                .is_some_and(|n| matches_pronoun_policy(n, re))
            {
                matching_pronoun_regex += 1;
            } else {
                missing_pronoun_regex += 1;
            }
        }
    }

    let permissions = BotPermissionsMeta::from_permissions(bot_guild_perms);
    let missing_permissions = compute_missing_recommended_permissions(bot_guild_perms);
    let reinvite_url = build_bot_invite_url(state.config.discord_client_id.as_deref(), gid);

    // Module readiness summary
    let mut modules: Vec<OnboardingModuleReadinessDto> = Vec::new();

    let mut approval_issues = Vec::new();
    if gcfg.approval_waiting_room_channel_id.is_none() {
        approval_issues.push("Waiting room channel not selected".to_string());
    }
    if gcfg.approval_unapproved_role_id.is_none() {
        approval_issues.push("Unapproved role not selected".to_string());
    }
    if gcfg.approval_member_role_id.is_none() {
        approval_issues.push("Approved Member role not selected".to_string());
    }
    modules.push(OnboardingModuleReadinessDto {
        key: "approval".to_string(),
        label: "Member Approval & Pronouns".to_string(),
        enabled: gcfg.approval_enabled,
        configured: approval_issues.is_empty(),
        ready: gcfg.approval_ready(),
        issues: approval_issues,
    });

    let mut ww_issues = Vec::new();
    if gcfg.welcome_wagon_role_id.is_none() {
        ww_issues.push("Welcome Wagon staff role not selected".to_string());
    }
    if gcfg.welcome_new_in_town_role_id.is_none() {
        ww_issues.push("New In Town role not selected".to_string());
    }
    modules.push(OnboardingModuleReadinessDto {
        key: "welcome_wagon".to_string(),
        label: "Welcome Wagon".to_string(),
        enabled: gcfg.welcome_wagon_enabled,
        configured: ww_issues.is_empty(),
        ready: gcfg.welcome_wagon_ready(),
        issues: ww_issues,
    });

    let mut mod_issues = Vec::new();
    if gcfg.mod_log_channel_id.is_none() {
        mod_issues.push("Moderation log channel not selected".to_string());
    }
    if gcfg.flag_moderator_role_ids.is_empty() {
        mod_issues.push("Moderator role(s) not selected".to_string());
    }
    modules.push(OnboardingModuleReadinessDto {
        key: "moderation".to_string(),
        label: "Moderation & Safety Flags".to_string(),
        enabled: true,
        configured: mod_issues.is_empty(),
        ready: mod_issues.is_empty(),
        issues: mod_issues,
    });

    if let Ok(xp) = xp_res {
        let xp_enabled = xp.message_xp_enabled || xp.voice_xp_enabled || xp.reaction_xp_enabled;
        modules.push(OnboardingModuleReadinessDto {
            key: "xp".to_string(),
            label: "XP & Leveling".to_string(),
            enabled: xp_enabled,
            configured: true,
            ready: xp_enabled,
            issues: Vec::new(),
        });
    }

    modules.push(OnboardingModuleReadinessDto {
        key: "sam".to_string(),
        label: "SAM Channel Health".to_string(),
        enabled: gcfg.sam_enabled,
        configured: gcfg.sam_report_channel_id.is_some(),
        ready: gcfg.sam_enabled,
        issues: if gcfg.sam_digest_cadence != "off" && gcfg.sam_report_channel_id.is_none() {
            vec!["SAM digest channel not selected".to_string()]
        } else {
            Vec::new()
        },
    });

    if let Ok(qa) = qa_res {
        let configured = qa.default_forum_channel_id.is_some();
        modules.push(OnboardingModuleReadinessDto {
            key: "qa".to_string(),
            label: "Community Q&A".to_string(),
            enabled: qa.enabled,
            configured,
            ready: qa.enabled && configured,
            issues: if qa.enabled && !configured {
                vec!["Default Q&A Forum channel not selected".to_string()]
            } else {
                Vec::new()
            },
        });
    }

    if let Ok(sug) = sug_res {
        let configured = sug.board_channel_id.is_some();
        modules.push(OnboardingModuleReadinessDto {
            key: "suggestions".to_string(),
            label: "Suggestion Box".to_string(),
            enabled: sug.enabled,
            configured,
            ready: sug.enabled && configured,
            issues: if sug.enabled && !configured {
                vec!["Suggestion board channel not selected".to_string()]
            } else {
                Vec::new()
            },
        });
    }

    if let Ok(ask) = ask_res {
        let configured = ask.parent_channel_id.is_some();
        let mut issues = Vec::new();
        if ask.enabled && !configured {
            issues.push("Ask a Mod parent channel not selected".to_string());
        }
        if ask.enabled && !permissions.create_private_threads {
            issues.push("Bot is missing Create Private Threads permission".to_string());
        }
        modules.push(OnboardingModuleReadinessDto {
            key: "ask_mod".to_string(),
            label: "Ask a Mod".to_string(),
            enabled: ask.enabled,
            configured,
            ready: ask.enabled && issues.is_empty(),
            issues,
        });
    }

    if let Ok(don) = don_res {
        let configured = don.supporter_role_id.is_some();
        modules.push(OnboardingModuleReadinessDto {
            key: "donations".to_string(),
            label: "Givebutter Donations".to_string(),
            enabled: don.enabled,
            configured,
            ready: don.enabled && configured,
            issues: if don.enabled && !configured {
                vec!["Supporter role not selected".to_string()]
            } else {
                Vec::new()
            },
        });
    }

    modules.push(OnboardingModuleReadinessDto {
        key: "tomato".to_string(),
        label: "Tomato Game".to_string(),
        enabled: gcfg.tomato_enabled,
        configured: true,
        ready: gcfg.tomato_enabled,
        issues: Vec::new(),
    });

    if let Ok(goose) = goose_res {
        let configured = goose.channel_id.is_some();
        modules.push(OnboardingModuleReadinessDto {
            key: "goose".to_string(),
            label: "Goose Chaos Events".to_string(),
            enabled: goose.enabled,
            configured,
            ready: goose.enabled && configured,
            issues: if goose.enabled && !configured {
                vec!["Goose channel not selected".to_string()]
            } else {
                Vec::new()
            },
        });
    }

    if let Ok(ann) = ann_res {
        let configured = ann.birthday_channel_id.is_some();
        modules.push(OnboardingModuleReadinessDto {
            key: "birthdays".to_string(),
            label: "Birthdays & Announcements".to_string(),
            enabled: ann.birthday_announcements_enabled || ann.scheduled_announcements_enabled,
            configured,
            ready: !ann.birthday_announcements_enabled || configured,
            issues: if ann.birthday_announcements_enabled && !configured {
                vec!["Birthday announcement channel not selected".to_string()]
            } else {
                Vec::new()
            },
        });
    }

    Ok(Json(OnboardingDiscoveryResponse {
        guild_id: gid.to_string(),
        guild_name,
        setup_completed: gcfg.is_setup_completed(),
        onboarding_mode: gcfg.onboarding_mode.clone(),
        rehearsal_mode: gcfg.rehearsal_mode,
        rehearsal_started_at: gcfg.rehearsal_started_at.clone(),
        preflight: OnboardingPreflightDto {
            guild_size_class: classify_guild_size(total_members).to_string(),
            total_members,
            human_members,
            cached_members,
            staff_members,
            has_community,
            has_news_feature,
            bot_top_role_position,
            bot_top_role_id,
            bot_ceiling_compressed,
            roles_above_bot_count,
            roles_above_bot_sample,
            permissions,
            missing_permissions,
            reinvite_url,
        },
        suggestions,
        member_impact: MemberImpactDto {
            candidate_member_role_id,
            candidate_member_role_name,
            holding_member_role,
            missing_member_role_non_staff,
            matching_pronoun_regex,
            missing_pronoun_regex,
            approval_grandfathered_before: gcfg.approval_grandfathered_before.clone(),
            approval_existing_member_policy: gcfg.approval_existing_member_policy.clone(),
        },
        modules,
    }))
}

pub(crate) fn verify_channel_overwrite_guards(
    ctx: &LiveOnboardingGuildContext,
    ows: &[PermissionOverwrite],
    bot_err_msg: &str,
) -> Result<(), ApiError> {
    let diff_bits = compute_overwrite_diff_bits(&[], ows);
    let require_manage_roles = !ows.is_empty();
    evaluate_channel_studio_actor_access(
        ctx.actor_is_local_bypass,
        ctx.actor_is_bot_owner,
        ctx.actor_is_guild_owner,
        ctx.actor_guild_perms,
        None,
        require_manage_roles,
        diff_bits,
    )
    .map_err(|msg| ApiError::new(StatusCode::FORBIDDEN, msg))?;
    if require_manage_roles
        && !(ctx.bot_guild_perms.administrator()
            || (ctx.bot_guild_perms.contains(Permissions::MANAGE_ROLES)
                && ctx.bot_guild_perms.contains(diff_bits)))
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, bot_err_msg));
    }
    Ok(())
}

/// Shared starter-panel poster used by both inline onboarding provisioning and Rehearsal Go-Live.
/// Returns the posted message ID, `Ok(None)` when `purpose` has no
/// interactive starter panel, or `Err(reason)` if Discord rejected posting.
pub(crate) async fn post_starter_panel_for_purpose(
    http: &serenity::http::Http,
    state: &AppState,
    gid: u64,
    guild_name: &str,
    channel_id: ChannelId,
    purpose: &str,
) -> anyhow::Result<Option<u64>> {
    let gcfg = state.guild_config(gid).await;
    match purpose.trim().to_ascii_lowercase().as_str() {
        "waiting_room" | "approval_waiting_room_channel_id" => {
            let format_hint = gcfg.pronoun_format_hint.clone();
            post_waiting_room_panel(http, channel_id.widen(), guild_name, format_hint.as_deref())
                .await
                .map_err(|e| anyhow::Error::from(*e))
                .map(|message| Some(message.id.get()))
        }
        "qa_forum" | "qa_helper" | "qa_panel" | "qa_default_forum_channel_id" => {
            post_qa_hub_panel(http, state, gid, channel_id)
                .await
                .map(|message| Some(message.id.get()))
        }
        "suggestion_board" | "suggestion_panel" | "suggestion_board_channel_id" => {
            post_suggestion_hub_panel(http, state, gid, channel_id)
                .await
                .map(|message| Some(message.id.get()))
        }
        "ask_mod_parent" | "ask_mod_panel" | "ask_mod_parent_channel_id" => {
            post_ask_mod_hub_panel(http, state, gid, channel_id)
                .await
                .map(|message| Some(message.id.get()))
        }
        "roles_panel" | "self_roles" => {
            post_roles_panel(http, &state.pool, gid, channel_id, guild_name, None, None)
                .await
                .map(|message| Some(message.id.get()))
        }
        "census_panel" | "census" => {
            post_census_panel(http, &state.pool, gid, channel_id, guild_name)
                .await
                .map(|message| Some(message.id.get()))
        }
        _ => Ok(None),
    }
}

// ── Route 2: POST /api/onboarding/provision/channel ───────────────────────────

pub async fn provision_channel_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ProvisionChannelRequest>,
) -> Result<Response, ApiError> {
    let gid = actor.require_guild_id()?;

    // Stateless validation first so malformed input returns 400 even offline.
    let name = validate_channel_name(&payload.name)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let kind = parse_provision_channel_kind(&payload.kind)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let parent_id = parse_optional_snowflake(payload.parent_id.as_deref(), "parent_id")?;
    if kind == ChannelType::Category
        && (parent_id.is_some() || payload.create_parent_category.is_some())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Categories cannot be placed inside another category.",
        ));
    }

    let topic = payload
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            if kind == ChannelType::Category {
                None
            } else {
                default_topic_for_purpose(&payload.purpose).map(str::to_string)
            }
        });
    if let Some(ref t) = topic {
        match kind {
            ChannelType::Text | ChannelType::News => {
                if t.chars().count() > MAX_TEXT_TOPIC_CHARS {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Channel topic cannot exceed 1024 characters.",
                    ));
                }
            }
            ChannelType::Forum => {
                if t.chars().count() > MAX_FORUM_TOPIC_CHARS {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Forum guidelines cannot exceed 4096 characters.",
                    ));
                }
            }
            ChannelType::Category => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Categories do not support a channel topic.",
                ));
            }
            _ => {}
        }
    }

    let validated_forum_tags = match payload.forum_tags.as_deref() {
        Some(tags) if !tags.is_empty() => {
            if kind != ChannelType::Forum {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Forum tags can only be provided when creating a Forum channel.",
                ));
            }
            Some(
                validate_forum_tags(tags, false)
                    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
            )
        }
        _ => None,
    };

    if let Some(ref cat_spec) = payload.create_parent_category {
        let _ = validate_channel_name(&cat_spec.name)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }

    let privacy_preset = payload
        .privacy_preset
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_privacy_preset_for_purpose(&payload.purpose));

    let gcfg = state.guild_config(gid).await;

    let mut staff_role_ids: Vec<u64> = match payload.staff_role_ids.as_ref() {
        Some(list) if !list.is_empty() => {
            let mut parsed = Vec::with_capacity(list.len());
            for raw in list {
                let id = parse_snowflake(raw)
                    .map_err(|msg| {
                        ApiError::new(StatusCode::BAD_REQUEST, format!("staff_role_ids: {msg}"))
                    })?
                    .get();
                if id != gid && !parsed.contains(&id) {
                    parsed.push(id);
                }
            }
            if parsed.is_empty() {
                gcfg.flag_moderator_role_ids
                    .iter()
                    .copied()
                    .filter(|&id| id != gid)
                    .collect()
            } else {
                parsed
            }
        }
        _ => gcfg
            .flag_moderator_role_ids
            .iter()
            .copied()
            .filter(|&id| id != gid)
            .collect(),
    };
    staff_role_ids.sort_unstable();

    let unapproved_role_id =
        parse_optional_snowflake(payload.unapproved_role_id.as_deref(), "unapproved_role_id")?
            .or(gcfg.approval_unapproved_role_id);
    let member_role_id =
        parse_optional_snowflake(payload.member_role_id.as_deref(), "member_role_id")?
            .or(gcfg.approval_member_role_id);

    // Verify privacy preset validity even offline.
    let _ = build_channel_provision_overwrites(
        gid,
        1,
        &payload.purpose,
        kind,
        privacy_preset,
        &staff_role_ids,
        unapproved_role_id,
        member_role_id,
        None,
        Permissions::all(),
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let mut ctx = load_live_onboarding_context(&state, gid, &actor).await?;

    // Check Community / News gate before creating Forum or Announcement channels.
    if kind == ChannelType::Forum && !ctx.has_community {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Forum channels require Discord Community to be enabled in Server Settings -> Enable Community.",
                "code": "community_required",
                "fallback_kind": "text",
            })),
        )
            .into_response());
    }
    if kind == ChannelType::News && !(ctx.has_community || ctx.has_news_feature) {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Announcement channels require Discord Community to be enabled in Server Settings -> Enable Community.",
                "code": "community_required",
                "fallback_kind": "text",
            })),
        )
            .into_response());
    }

    // Check exact normalized duplicate name + kind unless allow_duplicate=true.
    let req_slug = normalize_entity_slug(&name);
    if !payload.allow_duplicate
        && !req_slug.is_empty()
        && let Some(existing) = ctx
            .channels
            .values()
            .find(|ch| ch.base.kind == kind && normalize_entity_slug(&ch.base.name) == req_slug)
    {
        let existing_meta = build_channel_meta(
            gid,
            ctx.owner_id,
            ctx.bot_uid,
            Some(&ctx.bot_roles),
            &ctx.roles,
            existing,
            &ctx.channels,
        );
        return Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("A {} channel matching '{}' already exists (#{}).", existing_meta.kind, name, existing_meta.name),
                "code": "channel_already_exists",
                "existing_channel": existing_meta,
            })),
        )
            .into_response());
    }

    // Filter staff_role_ids / unapproved / member roles against live guild roles so Discord never 400s on stale IDs.
    staff_role_ids.retain(|rid| ctx.roles.contains_key(&RoleId::new(*rid)));
    let valid_unapproved =
        unapproved_role_id.filter(|rid| ctx.roles.contains_key(&RoleId::new(*rid)));
    let valid_member = member_role_id.filter(|rid| ctx.roles.contains_key(&RoleId::new(*rid)));

    // Resolve or plan optional parent category creation / reuse BEFORE computing overwrites.
    let mut warnings: Vec<String> = Vec::new();
    let mut resolved_parent_id = parent_id;
    let mut created_category_meta: Option<GuildChannelMeta> = None;

    struct PendingParentCategory {
        name: String,
        overwrites: Vec<PermissionOverwrite>,
    }
    let mut pending_parent_category: Option<PendingParentCategory> = None;

    if let Some(pid) = resolved_parent_id {
        let Some(parent_ch) = ctx.channels.get(&ChannelId::new(pid)) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Selected parent category was not found in this server.",
            ));
        };
        if parent_ch.base.kind != ChannelType::Category {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Selected parent_id is not a Category channel.",
            ));
        }
        let child_count = ctx
            .channels
            .values()
            .filter(|c| c.parent_id == Some(ChannelId::new(pid)))
            .count();
        if child_count >= MAX_CATEGORY_CHILDREN {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "Category '{}' already has {MAX_CATEGORY_CHILDREN} channels (Discord limit).",
                    parent_ch.base.name
                ),
            ));
        }
    } else if let Some(ref cat_spec) = payload.create_parent_category {
        let cat_name = validate_channel_name(&cat_spec.name)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
        let cat_slug = normalize_entity_slug(&cat_name);
        if !cat_slug.is_empty()
            && let Some(existing_cat) = ctx.channels.values().find(|c| {
                c.base.kind == ChannelType::Category
                    && normalize_entity_slug(&c.base.name) == cat_slug
            })
        {
            let child_count = ctx
                .channels
                .values()
                .filter(|c| c.parent_id == Some(existing_cat.id))
                .count();
            if child_count >= MAX_CATEGORY_CHILDREN {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Category '{}' already has {MAX_CATEGORY_CHILDREN} channels (Discord limit).",
                        existing_cat.base.name
                    ),
                ));
            }
            resolved_parent_id = Some(existing_cat.id.get());
        } else {
            let cat_preset = if cat_spec.private_to_staff {
                "staff_only"
            } else {
                "public_chat"
            };
            let cat_ows = build_channel_provision_overwrites(
                gid,
                ctx.bot_uid.get(),
                "custom",
                ChannelType::Category,
                cat_preset,
                &staff_role_ids,
                None,
                None,
                None,
                ctx.bot_guild_perms,
            )
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
            pending_parent_category = Some(PendingParentCategory {
                name: cat_name,
                overwrites: cat_ows,
            });
        }
    }

    let channels_needed = if pending_parent_category.is_some() {
        2usize
    } else {
        1usize
    };
    if ctx.channels.len() + channels_needed > MAX_GUILD_CHANNELS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("This server is at Discord's {MAX_GUILD_CHANNELS}-channel limit."),
        ));
    }

    // Bot Manage Channels check before any Discord mutation.
    if !(ctx.bot_guild_perms.administrator()
        || ctx.bot_guild_perms.contains(Permissions::MANAGE_CHANNELS))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Channels permission in Discord to create channels.",
        ));
    }

    // Enforce actor RBAC and bot MANAGE_ROLES + cat_diff BEFORE creating a new parent category.
    if let Some(ref pending_cat) = pending_parent_category {
        verify_channel_overwrite_guards(
            &ctx,
            &pending_cat.overwrites,
            "The bot needs Manage Roles and the required channel permissions to apply privacy overwrites on the parent category.",
        )?;
    }

    // Pre-check planned channel overwrites (accounting for planned or reused parent category)
    // BEFORE mutating Discord so we never leave an orphaned category behind on a 403.
    let planned_parent_ows: Option<Vec<PermissionOverwrite>> =
        if let Some(ref pending_cat) = pending_parent_category {
            Some(pending_cat.overwrites.clone())
        } else {
            resolved_parent_id
                .and_then(|pid| ctx.channels.get(&ChannelId::new(pid)))
                .map(|p| p.permission_overwrites.to_vec())
        };
    let planned_overwrites = build_channel_provision_overwrites(
        gid,
        ctx.bot_uid.get(),
        &payload.purpose,
        kind,
        privacy_preset,
        &staff_role_ids,
        valid_unapproved,
        valid_member,
        planned_parent_ows.as_deref(),
        ctx.bot_guild_perms,
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    verify_channel_overwrite_guards(
        &ctx,
        &planned_overwrites,
        "The bot needs Manage Roles and the required channel permissions to apply privacy overwrites on create.",
    )?;

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Onboarding channel provisioned by {} (purpose={}).",
            actor.username, payload.purpose
        ),
        512,
    );

    // Create the new parent category now that all pre-flight checks passed.
    if let Some(pending_cat) = pending_parent_category {
        let mut cat_builder = CreateChannel::new(pending_cat.name)
            .kind(ChannelType::Category)
            .audit_log_reason(&audit_reason);
        if !pending_cat.overwrites.is_empty() {
            cat_builder = cat_builder.permissions(pending_cat.overwrites);
        }
        let created_cat = ctx
            .guild_id
            .create_channel(&ctx.handle.http, cat_builder)
            .await
            .map_err(|err| {
                warn!(guild_id = gid, error = %err, "Discord rejected creating parent category");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected creating the parent category. Check bot Manage Channels and Manage Roles permissions.",
                )
            })?;
        resolved_parent_id = Some(created_cat.id.get());
        ctx.channels.insert(created_cat.id, created_cat.clone());
        created_category_meta = Some(build_channel_meta(
            gid,
            ctx.owner_id,
            ctx.bot_uid,
            Some(&ctx.bot_roles),
            &ctx.roles,
            &created_cat,
            &ctx.channels,
        ));
    }

    // Compute final channel overwrites AFTER resolved_parent_id is finalized so `inherit_category`
    // inherits the finalized parent category's overwrites (including the bot non-lockout guard).
    let parent_ows: Option<Vec<PermissionOverwrite>> = resolved_parent_id
        .and_then(|pid| ctx.channels.get(&ChannelId::new(pid)))
        .map(|p| p.permission_overwrites.to_vec());
    let overwrites = build_channel_provision_overwrites(
        gid,
        ctx.bot_uid.get(),
        &payload.purpose,
        kind,
        privacy_preset,
        &staff_role_ids,
        valid_unapproved,
        valid_member,
        parent_ows.as_deref(),
        ctx.bot_guild_perms,
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    verify_channel_overwrite_guards(
        &ctx,
        &overwrites,
        "The bot needs Manage Roles and the required channel permissions to apply privacy overwrites on create.",
    )?;

    // Build final channel creation request with atomic overwrites.
    let mut builder = CreateChannel::new(name.clone())
        .kind(kind)
        .audit_log_reason(&audit_reason);
    if let Some(pid) = resolved_parent_id {
        builder = builder.category(ChannelId::new(pid));
    }
    if let Some(ref t) = topic {
        builder = builder.topic(t.clone());
    }
    if let Some(ref tags) = validated_forum_tags {
        let create_tags: Vec<CreateForumTag<'static>> = tags
            .iter()
            .map(|t| {
                let mut ct = CreateForumTag::new(t.name.clone()).moderated(t.moderated);
                if let Some(eid) = t.emoji_id {
                    ct = ct.emoji(ReactionType::Custom {
                        animated: false,
                        id: EmojiId::new(eid),
                        name: None,
                    });
                } else if let Some(ref ename) = t.emoji_name {
                    ct = ct.emoji(ReactionType::Unicode(FixedString::from_str_trunc(ename)));
                }
                ct
            })
            .collect();
        builder = builder.available_tags(create_tags);
    }
    if !overwrites.is_empty() {
        builder = builder.permissions(overwrites);
    }

    let created = ctx
        .guild_id
        .create_channel(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(guild_id = gid, name = %name, error = %err, "Discord rejected provisioning onboarding channel");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected creating this channel. Check the bot's Manage Channels and Manage Roles permissions.",
            )
        })?;

    ctx.channels.insert(created.id, created.clone());
    let channel_meta = build_channel_meta(
        gid,
        ctx.owner_id,
        ctx.bot_uid,
        Some(&ctx.bot_roles),
        &ctx.roles,
        &created,
        &ctx.channels,
    );

    // Optional atomic setting binding.
    let default_setting = default_channel_setting_for_purpose(&payload.purpose);
    let target_setting = payload
        .bind_to_setting
        .as_ref()
        .and_then(|param| param.resolve(default_setting));
    let mut bound_setting: Option<String> = None;
    if let Some(setting_key) = target_setting {
        if bind_channel_to_setting(&state, gid, setting_key, created.id.get()).await? {
            bound_setting = Some(setting_key.to_string());
        } else {
            warnings.push(format!(
                "Channel was created, but '{setting_key}' is not a recognized channel setting key."
            ));
        }
    }

    // Optional starter panel posting.
    let mut panel_posted = false;
    if payload.post_initial_panel && kind == ChannelType::Text {
        match post_starter_panel_for_purpose(
            &ctx.handle.http,
            &state,
            gid,
            &ctx.guild_name,
            created.id,
            &payload.purpose,
        )
        .await
        {
            Ok(posted) => {
                panel_posted = posted.is_some();
            }
            Err(err) => {
                warn!(guild_id = gid, channel_id = created.id.get(), error = %err, "Failed posting starter panel in provisioned channel");
                warnings.push(
                    "Channel was created, but posting the starter panel failed. You can post it from the feature tab.".to_string(),
                );
            }
        }
    }

    let actor_uid = actor.user_id.parse::<u64>().unwrap_or(0);
    let detail = format!(
        "Provisioned #{} (kind={}, preset={}, bound={})",
        created.base.name,
        channel_meta.kind,
        privacy_preset,
        bound_setting.as_deref().unwrap_or("none")
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_provisioned",
        None,
        Some(created.id.get()),
        actor_uid,
        &detail,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Onboarding,
            "onboarding.channel_provisioned",
            &detail,
        )
        .target(
            AuditTargetType::Channel,
            created.id.get(),
            format!("#{}", created.base.name),
        )
        .details(serde_json::json!({
            "purpose": payload.purpose,
            "kind": channel_meta.kind,
            "privacy_preset": privacy_preset,
            "parent_id": channel_meta.parent_id,
            "bound_setting": bound_setting,
            "panel_posted": panel_posted,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        channel_id = created.id.get(),
        channel_name = %created.base.name,
        "Provisioned Discord channel from onboarding"
    );

    Ok((
        StatusCode::CREATED,
        Json(ProvisionChannelResponse {
            ok: true,
            channel: channel_meta,
            created_category: created_category_meta,
            bound_setting,
            panel_posted,
            warnings,
        }),
    )
        .into_response())
}

// ── Route 3: POST /api/onboarding/provision/role ──────────────────────────────

pub async fn provision_role_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ProvisionRoleRequest>,
) -> Result<Response, ApiError> {
    let gid = actor.require_guild_id()?;

    // Stateless validation first.
    let name = validate_role_name(&payload.name)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let color = validate_role_color(
        payload
            .color
            .unwrap_or_else(|| default_role_color_for_purpose(&payload.purpose)),
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let gcfg = state.guild_config(gid).await;
    let mut ctx = load_live_onboarding_context(&state, gid, &actor).await?;

    let actor_access = evaluate_actor_role_access(
        ctx.actor_is_local_bypass,
        ctx.actor_is_bot_owner,
        ctx.actor_is_guild_owner,
        ctx.actor_guild_perms,
        ctx.actor_top_rank,
    );
    let bot_can_manage_roles = ctx.bot_guild_perms.administrator()
        || ctx.bot_guild_perms.contains(Permissions::MANAGE_ROLES);

    // Reuse Role Studio's creation guard with safe permissions = "0" (never ADMINISTRATOR).
    let role_studio_req = CreateRoleRequest {
        name: name.clone(),
        color: Some(color),
        hoist: payload.hoist,
        mentionable: payload.mentionable,
        permissions: Some("0".to_string()),
        position: None,
        confirm_administrator: false,
    };
    let validated = validate_create_role_guard(
        &role_studio_req,
        ctx.roles.len(),
        bot_can_manage_roles,
        ctx.bot_guild_perms,
        ctx.bot_top_rank.map(|(p, _)| p),
        actor_access,
    )
    .map_err(|(status, msg)| ApiError::new(status, msg))?;

    // Exact case-insensitive duplicate guard unless allow_duplicate=true.
    if !payload.allow_duplicate
        && let Some(existing) = ctx
            .roles
            .values()
            .find(|r| r.id.get() != gid && r.name.trim().eq_ignore_ascii_case(&validated.name))
    {
        let member_count = ctx
            .role_member_counts
            .get(&existing.id.get())
            .copied()
            .unwrap_or(0);
        let existing_meta = build_role_meta(
            gid,
            existing,
            ctx.bot_top_rank,
            bot_can_manage_roles,
            member_count,
            &gcfg,
        );
        return Ok((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("A role named @{} already exists in this server.", existing_meta.name),
                "code": "role_already_exists",
                "existing_role": existing_meta,
            })),
        )
            .into_response());
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Onboarding role provisioned by {} (purpose={}).",
            actor.username, payload.purpose
        ),
        512,
    );
    let builder = EditRole::new()
        .name(&validated.name)
        .colour(Colour::new(validated.color))
        .hoist(validated.hoist)
        .mentionable(validated.mentionable)
        .permissions(Permissions::empty())
        .audit_log_reason(&audit_reason);

    let mut created = ctx
        .guild_id
        .create_role(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(guild_id = gid, name = %validated.name, error = %err, "Discord rejected provisioning onboarding role");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected creating this role. Verify the bot has Manage Roles and is below the 250-role limit.",
            )
        })?;

    let mut position_warning: Option<String> = None;
    if ctx.bot_top_pos < 2 {
        position_warning = Some(
            "Role was created, but the bot's highest role sits at position 1. Drag the bot's role higher in Discord Server Settings -> Roles so it can assign this role."
                .to_string(),
        );
    } else if matches!(
        payload.purpose.trim().to_ascii_lowercase().as_str(),
        "tomato_splatted" | "tomato_splatted_role_id"
    ) {
        let role_ranks: Vec<GuildRoleRankInfo> = ctx
            .roles
            .values()
            .map(|r| GuildRoleRankInfo {
                id: r.id.get(),
                position: r.position,
                permissions: r.permissions,
                color: r.colour.0,
            })
            .collect();
        if let Some(target_pos) = compute_target_splatted_role_position(
            gid,
            created.id.get(),
            Some(ctx.bot_top_pos as i16),
            &role_ranks,
            &gcfg,
            false,
        ) && target_pos >= 1
            && target_pos < ctx.bot_top_pos as i16
        {
            match ctx
                .guild_id
                .edit_role_positions(
                    &ctx.handle.http,
                    [(created.id, target_pos)],
                    Some(&audit_reason),
                )
                .await
            {
                Ok(updated) => {
                    if let Some(r) = updated.iter().find(|r| r.id == created.id) {
                        created.position = r.position;
                    } else {
                        created.position = target_pos;
                    }
                }
                Err(err) => {
                    warn!(guild_id = gid, role_id = created.id.get(), error = %err, "Failed positioning newly provisioned splatted role");
                    position_warning = Some(
                        "Role was created, but automatically positioning it below the bot failed. You can reorder it in Role Priority.".to_string(),
                    );
                }
            }
        }
    }

    ctx.roles.insert(created.id, created.clone());

    let default_setting = default_role_setting_for_purpose(&payload.purpose);
    let target_setting = payload
        .bind_to_setting
        .as_ref()
        .and_then(|param| param.resolve(default_setting));
    let mut bound_setting: Option<String> = None;
    if let Some(setting_key) = target_setting {
        let onboarding_grant = matches!(
            setting_key,
            "approval_unapproved_role_id"
                | "approval_member_role_id"
                | "welcome_new_in_town_role_id"
        );
        if onboarding_grant
            && let Err(err) = validate_onboarding_role_binding(&ctx, &created, &gcfg)
        {
            position_warning = Some(format!(
                "Role created but not bound to onboarding. {}",
                err.message
            ));
        } else if bind_role_to_setting(&state, gid, setting_key, created.id.get()).await? {
            bound_setting = Some(setting_key.to_string());
        }
    }

    let role_meta_gcfg = if bound_setting.is_some() {
        state.guild_config(gid).await
    } else {
        gcfg
    };
    let role_meta = build_role_meta(
        gid,
        &created,
        ctx.bot_top_rank,
        bot_can_manage_roles,
        0,
        &role_meta_gcfg,
    );

    let actor_uid = actor.user_id.parse::<u64>().unwrap_or(0);
    let detail = format!(
        "Provisioned role @{} (color=#{:06x}, bound={})",
        created.name,
        created.colour.0,
        bound_setting.as_deref().unwrap_or("none")
    );
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "role_provisioned",
        None,
        None,
        actor_uid,
        &detail,
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Roles,
            "onboarding.role_provisioned",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            created.id.get(),
            format!("@{}", created.name),
        )
        .details(serde_json::json!({
            "purpose": payload.purpose,
            "color": created.colour.0,
            "hoist": created.hoist(),
            "mentionable": created.mentionable(),
            "bound_setting": bound_setting,
            "position_warning": position_warning,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        role_id = created.id.get(),
        role_name = %created.name,
        "Provisioned Discord role from onboarding"
    );

    Ok((
        StatusCode::CREATED,
        Json(ProvisionRoleResponse {
            ok: true,
            role: role_meta,
            bound_setting,
            position_warning,
        }),
    )
        .into_response())
}

// ── Routes 4-7: Existing-Member Grandfathering & Backfill ─────────────────────

fn parse_cutoff_or_now(raw: Option<&str>) -> Result<(DateTime<Utc>, String), ApiError> {
    let dt = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => DateTime::parse_from_rfc3339(s)
            .map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "cutoff_before must be a valid RFC3339 timestamp.",
                )
            })?
            .with_timezone(&Utc),
        None => Utc::now(),
    };
    let iso = dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    Ok((dt, iso))
}

struct GrandfatherPlan {
    target_role_id: Option<u64>,
    target_role_name: Option<String>,
    affected_user_ids: Vec<u64>,
    already_have_role: usize,
    skipped_unapproved: usize,
    skipped_staff: usize,
    hierarchy_ok: bool,
    hierarchy_warning: Option<String>,
    sample_members: Vec<GrandfatherSampleMemberDto>,
}

#[allow(clippy::too_many_arguments)]
async fn compute_grandfather_plan(
    state: &AppState,
    gid: u64,
    gcfg: &ResolvedGuildConfig,
    mode: &str,
    target_role_override: Option<u64>,
    unapproved_role_override: Option<u64>,
    cutoff_dt: DateTime<Utc>,
    exclude_unapproved: bool,
) -> GrandfatherPlan {
    let target_role_id = target_role_override.or(gcfg.approval_member_role_id);
    let mut plan = GrandfatherPlan {
        target_role_id,
        target_role_name: None,
        affected_user_ids: Vec::new(),
        already_have_role: 0,
        skipped_unapproved: 0,
        skipped_staff: 0,
        hierarchy_ok: mode == "set_cutoff_only",
        hierarchy_warning: None,
        sample_members: Vec::new(),
    };

    let Some(handle) = state.discord_handle().await else {
        if mode == "grant_member_role" {
            plan.hierarchy_ok = false;
            plan.hierarchy_warning =
                Some("Bot is offline; connect the bot before granting roles.".to_string());
        }
        return plan;
    };

    let bot_uid = handle.cache.current_user().id;
    let Some(guild) = handle.cache.guild(GuildId::new(gid)) else {
        if mode == "grant_member_role" {
            plan.hierarchy_ok = false;
            plan.hierarchy_warning =
                Some("Server member cache is still loading; try again in a moment.".to_string());
        }
        return plan;
    };

    let roles_map: HashMap<RoleId, Role> = guild.roles.iter().map(|r| (r.id, r.clone())).collect();
    let bot_roles = guild
        .members
        .get(&bot_uid)
        .map(|bm| bm.roles.to_vec())
        .unwrap_or_default();
    let bot_guild_perms =
        compute_guild_permissions_for_roles(gid, guild.owner_id, bot_uid, &bot_roles, &roles_map);
    let (bot_top_rank, _, _) = compute_bot_top_role(gid, &bot_roles, &roles_map);

    if let Some(trid) = target_role_id {
        if let Some(role) = roles_map.get(&RoleId::new(trid)) {
            plan.target_role_name = Some(role.name.to_string());
            if mode == "grant_member_role" {
                let has_manage_roles = bot_guild_perms.administrator()
                    || bot_guild_perms.contains(Permissions::MANAGE_ROLES);
                let below_bot =
                    bot_top_rank.is_some_and(|top| (role.position, Reverse(role.id.get())) < top);
                if trid == gid || role.managed() {
                    plan.hierarchy_ok = false;
                    plan.hierarchy_warning = Some(
                        "Selected role is @everyone or managed by an integration and cannot be assigned."
                            .to_string(),
                    );
                } else if !has_manage_roles {
                    plan.hierarchy_ok = false;
                    plan.hierarchy_warning = Some(
                        "Bot needs the Manage Roles permission before backfilling member roles."
                            .to_string(),
                    );
                } else if !below_bot {
                    plan.hierarchy_ok = false;
                    plan.hierarchy_warning = Some(format!(
                        "@{} sits above the bot's highest role. Drag the bot's role higher in Discord Server Settings -> Roles first.",
                        role.name
                    ));
                } else {
                    plan.hierarchy_ok = true;
                }
            }
        } else if mode == "grant_member_role" {
            plan.hierarchy_ok = false;
            plan.hierarchy_warning =
                Some("Selected target role was not found in this server.".to_string());
        }
    } else if mode == "grant_member_role" {
        plan.hierarchy_ok = false;
        plan.hierarchy_warning =
            Some("Select an Approved Member role before running role backfill.".to_string());
    }

    let unapproved_rid = unapproved_role_override
        .filter(|&id| id != gid)
        .or(gcfg.approval_unapproved_role_id)
        .map(RoleId::new);
    let target_rid = target_role_id.map(RoleId::new);

    for m in guild.members.iter() {
        if m.user.bot() || m.pending() || m.flags.contains(GuildMemberFlags::IS_GUEST) {
            continue;
        }
        if m.user.id == guild.owner_id
            || is_staff_member(
                &state.config,
                gcfg,
                m.user.id.get(),
                &m.roles,
                guild.member_permissions(m),
            )
        {
            plan.skipped_staff += 1;
            continue;
        }
        // Only include members who joined at or before cutoff_dt.
        if let Some(joined) = m.joined_at
            && let Some(joined_dt) = DateTime::from_timestamp(joined.unix_timestamp(), 0)
            && joined_dt > cutoff_dt
        {
            continue;
        }

        if exclude_unapproved {
            let has_unapp = unapproved_rid.is_some_and(|r| m.roles.contains(&r));
            let has_restricted = m.roles.iter().any(|rid| {
                gcfg.restricted_role_ids.contains(&rid.get())
                    || roles_map
                        .get(rid)
                        .is_some_and(|r| crate::bot::approval::is_restricted_role_name(&r.name))
            });
            if has_unapp || has_restricted {
                plan.skipped_unapproved += 1;
                continue;
            }
        }

        let has_target = target_rid.is_some_and(|r| m.roles.contains(&r));
        if has_target {
            plan.already_have_role += 1;
            if mode == "grant_member_role" {
                continue;
            }
        }

        plan.affected_user_ids.push(m.user.id.get());
        if plan.sample_members.len() < 15 {
            plan.sample_members.push(GrandfatherSampleMemberDto {
                user_id: m.user.id.get().to_string(),
                display_name: m.display_name().to_string(),
                joined_at: m.joined_at.map(|ts| ts.to_rfc3339()),
            });
        }
    }

    if mode == "grant_member_role" && guild.members.len() < guild.member_count.get() as usize {
        plan.hierarchy_ok = false;
        plan.hierarchy_warning = Some(format!(
            "Only {} of {} members are loaded. Refresh before granting roles.",
            guild.members.len(),
            guild.member_count.get()
        ));
    }
    plan.affected_user_ids.sort_unstable();
    plan
}

fn parse_optional_grandfather_role_id(
    raw: Option<&str>,
    field_name: &str,
) -> Result<(Option<u64>, bool), ApiError> {
    if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty())
        && db::rehearsal::is_staged_id(val)
    {
        return Ok((None, true));
    }
    Ok((parse_optional_snowflake(raw, field_name)?, false))
}

pub async fn preview_onboarding_grandfather_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<GrandfatherPreviewRequest>,
) -> Result<Json<GrandfatherPreviewResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let mode = match payload.mode.as_deref().map(str::trim) {
        None | Some("") | Some("set_cutoff_only") => "set_cutoff_only",
        Some("grant_member_role") => "grant_member_role",
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "mode must be 'set_cutoff_only' or 'grant_member_role'.",
            ));
        }
    };
    let (target_role_override, _) =
        parse_optional_grandfather_role_id(payload.target_role_id.as_deref(), "target_role_id")?;
    let (unapproved_role_override, _) = parse_optional_grandfather_role_id(
        payload.unapproved_role_id.as_deref(),
        "unapproved_role_id",
    )?;
    let (cutoff_dt, cutoff_iso) = parse_cutoff_or_now(payload.cutoff_before.as_deref())?;

    let gcfg = state.guild_config(gid).await;
    let plan = compute_grandfather_plan(
        &state,
        gid,
        &gcfg,
        mode,
        target_role_override,
        unapproved_role_override,
        cutoff_dt,
        payload.exclude_unapproved,
    )
    .await;

    let estimated_duration_seconds = if mode == "grant_member_role" {
        ((plan.affected_user_ids.len() as f64) * 0.75).ceil() as u64
    } else {
        0
    };

    let active_job = db::onboarding::backfill::get_active_job_for_guild(&state.pool, gid)
        .await
        .ok()
        .flatten();

    Ok(Json(GrandfatherPreviewResponse {
        mode: mode.to_string(),
        strategy: mode.to_string(),
        cutoff_before: cutoff_iso,
        target_role_id: plan.target_role_id.map(|id| id.to_string()),
        target_role_name: plan.target_role_name,
        affected_members: plan.affected_user_ids.len(),
        already_have_role: plan.already_have_role,
        skipped_unapproved: plan.skipped_unapproved,
        skipped_staff: plan.skipped_staff,
        estimated_duration_seconds,
        hierarchy_ok: plan.hierarchy_ok,
        hierarchy_warning: plan.hierarchy_warning,
        sample_members: plan.sample_members,
        active_job,
    }))
}

pub(crate) struct InstantCutoffOutcome {
    pub cutoff_before: String,
    pub policy: String,
    pub marked_approved_count: u64,
}

/// Shared instant grandfathering cutoff executor (`set_cutoff_only`), used by both
/// `POST /api/onboarding/grandfather` and `POST /api/rehearsal/go-live`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_instant_grandfather_cutoff(
    state: &AppState,
    gid: u64,
    staff: &StaffSession,
    target_role_override: Option<u64>,
    unapproved_role_override: Option<u64>,
    cutoff_before: Option<&str>,
    exclude_unapproved: bool,
    policy: &str,
    disable_rehearsal: bool,
    complete_setup: bool,
) -> Result<InstantCutoffOutcome, ApiError> {
    let (cutoff_dt, cutoff_iso) = parse_cutoff_or_now(cutoff_before)?;
    let gcfg = state.guild_config(gid).await;
    let plan = compute_grandfather_plan(
        state,
        gid,
        &gcfg,
        "set_cutoff_only",
        target_role_override,
        unapproved_role_override,
        cutoff_dt,
        exclude_unapproved,
    )
    .await;

    let marked = db::onboarding::backfill::commit_handoff(
        &state.pool,
        gid,
        Some((&cutoff_iso, policy, &plan.affected_user_ids)),
        disable_rehearsal,
        complete_setup,
    )
    .await
    .map_err(|err| internal_db_error("commit_onboarding_cutoff", err))?;

    state.invalidate_guild_config(gid);

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.grandfather_cutoff_set",
            format!(
                "Set existing-member grandfathering cutoff to {cutoff_iso} (policy={policy}, marked {marked} cached members approved)"
            ),
        )
        .target(AuditTargetType::Settings, gid, "Onboarding Grandfathering")
        .details(serde_json::json!({
            "mode": "set_cutoff_only",
            "cutoff_before": cutoff_iso,
            "policy": policy,
            "marked_approved_count": marked,
        })),
    )
    .await;

    Ok(InstantCutoffOutcome {
        cutoff_before: cutoff_iso,
        policy: policy.to_string(),
        marked_approved_count: marked,
    })
}

pub async fn execute_onboarding_grandfather_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<GrandfatherExecuteRequest>,
) -> Result<(StatusCode, Json<GrandfatherExecuteResponse>), ApiError> {
    let gid = staff.require_guild_id()?;
    let mode = match payload.mode.trim() {
        "set_cutoff_only" => "set_cutoff_only",
        "grant_member_role" => "grant_member_role",
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "mode must be 'set_cutoff_only' or 'grant_member_role'.",
            ));
        }
    };
    let policy = match payload.policy.as_deref().map(str::trim) {
        None | Some("") => "new_joins_only",
        Some(p @ ("new_joins_only" | "audit_only" | "enforce_all")) => p,
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "policy must be 'new_joins_only', 'audit_only', or 'enforce_all'.",
            ));
        }
    };

    let (target_role_override, target_role_is_staged) =
        parse_optional_grandfather_role_id(payload.target_role_id.as_deref(), "target_role_id")?;
    let (unapproved_role_override, _) = parse_optional_grandfather_role_id(
        payload.unapproved_role_id.as_deref(),
        "unapproved_role_id",
    )?;

    if mode == "set_cutoff_only" {
        let outcome = execute_instant_grandfather_cutoff(
            &state,
            gid,
            &staff,
            target_role_override,
            unapproved_role_override,
            payload.cutoff_before.as_deref(),
            payload.exclude_unapproved,
            policy,
            false,
            false,
        )
        .await?;

        return Ok((
            StatusCode::OK,
            Json(GrandfatherExecuteResponse {
                ok: true,
                mode: mode.to_string(),
                strategy: mode.to_string(),
                cutoff_before: outcome.cutoff_before,
                policy: outcome.policy,
                marked_approved_count: outcome.marked_approved_count,
                job: None,
            }),
        ));
    }

    if target_role_is_staged {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Cannot start member role backfill with a staged role. Run Rehearsal Go Live to create the role in Discord first, or choose an existing live role.",
        ));
    }

    super::require_live_member_actions(&state, gid).await?;
    let (cutoff_dt, cutoff_iso) = parse_cutoff_or_now(payload.cutoff_before.as_deref())?;
    let gcfg = state.guild_config(gid).await;

    let plan = compute_grandfather_plan(
        &state,
        gid,
        &gcfg,
        mode,
        target_role_override,
        unapproved_role_override,
        cutoff_dt,
        payload.exclude_unapproved,
    )
    .await;

    // mode == "grant_member_role"
    if state.discord_handle().await.is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot must be connected to backfill member roles.",
        ));
    };
    let Some(target_role_id) = plan.target_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Select an Approved Member role before starting role backfill.",
        ));
    };
    if !plan.hierarchy_ok {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            plan.hierarchy_warning.unwrap_or_else(|| {
                "Bot cannot assign the selected role due to Discord permissions or role hierarchy."
                    .to_string()
            }),
        ));
    }

    let ctx = load_live_onboarding_context(&state, gid, &staff).await?;
    let role = ctx.roles.get(&RoleId::new(target_role_id)).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "The selected backfill role is unavailable.",
        )
    })?;
    validate_onboarding_role_binding(&ctx, role, &gcfg)?;
    drop(ctx);

    let job_id = format!(
        "bf_{:016x}{:016x}",
        rand::random::<u64>(),
        rand::random::<u64>()
    );
    let total_targets = i32::try_from(plan.affected_user_ids.len()).unwrap_or(i32::MAX);
    let created_job = backfill::enqueue_backfill(
        &state.pool,
        &NewBackfillJob {
            id: &job_id,
            guild_id: gid,
            job_type: "grant_member_role",
            role_id: target_role_id,
            cutoff_before: Some(&cutoff_iso),
            total_targets,
            created_by: Some(&staff.user_id),
        },
        policy,
        &plan.affected_user_ids,
        payload.exclude_unapproved,
        unapproved_role_override,
    )
    .await
    .map_err(|err| match err {
        OnboardingError::Conflict(msg) => {
            ApiError::with_code(StatusCode::CONFLICT, "backfill_job_already_running", msg)
        }
        other => internal_db_error("backfill::create_job", other),
    })?;

    state.invalidate_guild_config(gid);

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.grandfather_backfill_started",
            format!(
                "Started paced member role backfill job {job_id} for {total_targets} existing members"
            ),
        )
        .target(AuditTargetType::Role, target_role_id, "Member Role Backfill")
        .details(serde_json::json!({
            "job_id": job_id,
            "target_role_id": target_role_id.to_string(),
            "cutoff_before": cutoff_iso,
            "policy": policy,
            "total_targets": total_targets,
        })),
    )
    .await;

    Ok((
        StatusCode::ACCEPTED,
        Json(GrandfatherExecuteResponse {
            ok: true,
            mode: mode.to_string(),
            strategy: mode.to_string(),
            cutoff_before: cutoff_iso,
            policy: policy.to_string(),
            marked_approved_count: 0,
            job: Some(created_job),
        }),
    ))
}

/// Recover unfinished grants after restart. The queue owns the work, so the
/// shutdown path only stops claiming new targets, never cancels a running job.
pub fn spawn_onboarding_backfill_worker(state: AppState) {
    state.clone().spawn_tracked(async move {
        loop {
            let delay = match process_backfill_target(&state).await {
                Ok(true) => Duration::from_millis(750),
                Ok(false) => Duration::from_secs(5),
                Err(err) => {
                    warn!(error=%err, "Could not persist onboarding progress. Pending grants will be reconciled.");
                    Duration::from_secs(5)
                }
            };
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = tokio::time::sleep(delay) => {}
            }
        }
    });
}

async fn process_backfill_target(state: &AppState) -> Result<bool, OnboardingError> {
    let Some(handle) = state.discord_handle().await else {
        return Ok(false);
    };
    let finished = if let Some(target) = backfill::claim_target(&state.pool).await? {
        let Some(outcome) = reconcile_backfill_target(state, &handle, &target).await? else {
            // Transient Discord errors leave the lease to expire before retry.
            return Ok(true);
        };
        backfill::record_target(&state.pool, &target, outcome).await?
    } else {
        let Some(job) = backfill::finish_empty_job(&state.pool).await? else {
            return Ok(false);
        };
        Some(job)
    };
    if let Some(job) = finished {
        let gid = job.guild_id as u64;
        if state.guild_config(gid).await.mod_log_channel_id.is_some()
            && super::require_live_member_actions(state, gid).await.is_ok()
        {
            let (title, color) = if job.failed > 0 {
                (
                    "Onboarding Member Role Backfill Needs Review",
                    Colour::ORANGE,
                )
            } else {
                (
                    "Onboarding Member Role Backfill Complete",
                    Colour::DARK_GREEN,
                )
            };
            let card = ModLogCard::new(title, color)
                .field("Role ID", job.role_id.to_string())
                .field(
                    "Started By",
                    job.created_by.unwrap_or_else(|| "Unknown".into()),
                )
                .field(
                    "Summary",
                    format!(
                        "Processed {} members. {} approved, {} skipped, {} failed.",
                        job.processed, job.succeeded, job.skipped, job.failed
                    ),
                );
            send_mod_log_v2(&handle.http, state, GuildId::new(gid), card).await;
        }
    }
    Ok(true)
}

#[allow(deprecated)]
async fn reconcile_backfill_target(
    state: &AppState,
    handle: &crate::state::DiscordHandle,
    target: &BackfillTarget,
) -> Result<Option<GrantOutcome>, OnboardingError> {
    let gid = target.guild_id as u64;
    let guild_id = GuildId::new(gid);
    let uid = UserId::new(target.user_id as u64);
    let role = RoleId::new(target.role_id as u64);
    // A crash can follow Discord success but precede either local write. Read
    // the current grant from Discord, even if the cache still has the old role.
    let member = match handle.http.get_member(guild_id, uid).await {
        Ok(member) => member,
        Err(serenity::Error::Http(err))
            if err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            return Ok(Some(GrantOutcome::Skipped));
        }
        Err(_) if target.attempts < 3 => return Ok(None),
        Err(_) => {
            return Ok(Some(GrantOutcome::Failed(
                "Member lookup failed. Verify pending grants in Discord.",
            )));
        }
    };
    let cfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid).await?;
    if !cfg.is_active
        || member.user.bot()
        || member.pending()
        || member.flags.contains(GuildMemberFlags::IS_GUEST)
    {
        return Ok(Some(GrantOutcome::Skipped));
    }
    let cutoff = crate::bot::approval::parse_rfc3339_utc(target.cutoff_before.as_deref());
    if member
        .joined_at
        .zip(cutoff)
        .is_none_or(|(joined, cutoff)| joined.unix_timestamp() > cutoff.timestamp())
    {
        return Ok(Some(GrantOutcome::Skipped));
    }
    {
        let Some(guild) = handle.cache.guild(guild_id) else {
            return Ok(None);
        };
        let staff = guild.owner_id == uid
            || is_staff_member(
                &state.config,
                &cfg,
                uid.get(),
                &member.roles,
                guild.member_permissions(&member),
            );
        let excluded = target.exclude_unapproved
            && member.roles.iter().any(|id| {
                target.unapproved_role_id == Some(id.get() as i64)
                    || cfg.approval_unapproved_role_id == Some(id.get())
                    || cfg.restricted_role_ids.contains(&id.get())
                    || guild
                        .roles
                        .get(id)
                        .is_some_and(|r| crate::bot::approval::is_restricted_role_name(&r.name))
            });
        if staff || excluded {
            return Ok(Some(GrantOutcome::Skipped));
        }
    }
    if member.roles.contains(&role) {
        return Ok(Some(GrantOutcome::Granted));
    }
    if target.role_confirmed
        || target.cancelled
        || !backfill::can_dispatch(&state.pool, target).await?
    {
        return Ok(Some(GrantOutcome::Skipped));
    }
    if db::rehearsal::guild_is_rehearsing(&state.pool, gid).await? {
        backfill::cancel_job(&state.pool, gid, &target.job_id).await?;
        return Ok(Some(GrantOutcome::Skipped));
    }
    if let Err(reason) =
        crate::bot::approval::check_onboarding_grant(&handle.cache, guild_id, role, &cfg)
    {
        return Ok(Some(GrantOutcome::Failed(reason)));
    }
    if target.attempts > 3 {
        return Ok(Some(GrantOutcome::Failed(
            "Discord grant could not be confirmed. Review the member role.",
        )));
    }
    let reason = format!("Existing-member onboarding backfill {}", target.job_id);
    match handle
        .http
        .add_member_role(guild_id, uid, role, Some(&reason))
        .await
    {
        Ok(()) => Ok(Some(GrantOutcome::Granted)),
        Err(serenity::Error::Http(err))
            if err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            Ok(Some(GrantOutcome::Skipped))
        }
        Err(_) => Ok(None), // Recheck Discord before retrying an uncertain delivery.
    }
}

pub async fn get_onboarding_grandfather_job_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<OnboardingBackfillJobRow>, ApiError> {
    let gid = staff.require_guild_id()?;
    let trimmed = job_id.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "Invalid job ID."));
    }
    let job = db::onboarding::backfill::get_job(&state.pool, gid, trimmed)
        .await
        .map_err(|err| internal_db_error("backfill::get_job", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Backfill job not found."))?;
    Ok(Json(job))
}

pub async fn cancel_onboarding_grandfather_job_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
) -> Result<Json<CancelGrandfatherJobResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let trimmed = job_id.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "Invalid job ID."));
    }

    let existing = db::onboarding::backfill::get_job(&state.pool, gid, trimmed)
        .await
        .map_err(|err| internal_db_error("backfill::get_job", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Backfill job not found."))?;

    let updated = db::onboarding::backfill::cancel_job(&state.pool, gid, trimmed)
        .await
        .map_err(|err| internal_db_error("backfill::cancel_job", err))?;

    let (cancelled, job) = match updated {
        Some(row) => (true, row),
        None => (
            false,
            backfill::get_job(&state.pool, gid, trimmed)
                .await
                .map_err(|err| internal_db_error("backfill::get_job", err))?
                .unwrap_or(existing),
        ),
    };

    if cancelled {
        db::admin_audit::record(
            &state.pool,
            staff_audit_entry(
                &staff,
                gid,
                AuditCategory::Onboarding,
                "onboarding.grandfather_backfill_cancelled",
                format!("Cancelled member role backfill job {trimmed}"),
            )
            .target(AuditTargetType::Settings, gid, "Onboarding Backfill")
            .details(serde_json::json!({ "job_id": trimmed })),
        )
        .await;
    }

    Ok(Json(CancelGrandfatherJobResponse {
        ok: true,
        cancelled,
        job,
    }))
}

// ── Route 8: POST /api/onboarding/complete ────────────────────────────────────

pub async fn complete_onboarding_setup_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<CompleteOnboardingRequest>,
) -> Result<Json<CompleteOnboardingResponse>, ApiError> {
    let gid = staff.require_guild_id()?;

    let validated_mode = match payload.onboarding_mode.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(m @ ("existing_server" | "new_server")) => Some(m),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "onboarding_mode must be 'existing_server' or 'new_server'.",
            ));
        }
    };

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|err| internal_db_error("begin_onboarding_setup", err))?;
    if let Some(mode) = validated_mode {
        db::settings::set_onboarding_mode(&mut *tx, gid, mode)
            .await
            .map_err(|err| internal_db_error("set_onboarding_mode", err))?;
    }

    db::guilds::mark_setup_completed(&mut *tx, gid)
        .await
        .map_err(|err| internal_db_error("mark_setup_completed", err))?;
    tx.commit()
        .await
        .map_err(|err| internal_db_error("commit_onboarding_setup", err))?;
    state.invalidate_guild_config(gid);

    let refreshed = state.guild_config(gid).await;

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Onboarding,
            "onboarding.setup_completed",
            format!(
                "Completed onboarding setup (mode={})",
                refreshed.onboarding_mode
            ),
        )
        .target(AuditTargetType::Settings, gid, "Onboarding Setup")
        .details(serde_json::json!({
            "onboarding_mode": refreshed.onboarding_mode,
            "setup_completed_at": refreshed.setup_completed_at,
        })),
    )
    .await;

    Ok(Json(CompleteOnboardingResponse {
        ok: true,
        setup_completed: refreshed.is_setup_completed(),
        setup_completed_at: refreshed.setup_completed_at.clone(),
        onboarding_mode: refreshed.onboarding_mode.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_entity_slug_strips_emojis_and_separators() {
        assert_eq!(normalize_entity_slug("📋│mod-log"), "mod-log");
        assert_eq!(normalize_entity_slug("🚪・waiting-room"), "waiting-room");
        assert_eq!(normalize_entity_slug("🍅 Splatted"), "splatted");
        assert_eq!(normalize_entity_slug("🛡️ Moderator"), "moderator");
        assert_eq!(
            normalize_entity_slug("✨ | Welcome_Wagon / Team!"),
            "welcome-wagon-team"
        );
        assert_eq!(normalize_entity_slug("Ask a Mod"), "ask-a-mod");
    }

    #[test]
    fn discovery_scoring_matches_existing_server_channels_and_roles() {
        let channels = vec![
            DiscoveryChannelInput {
                id: "101".into(),
                name: "📋│mod-log".into(),
                kind: "text".into(),
                parent_name: Some("Staff".into()),
                topic: None,
                is_private: true,
                bot_can_view: true,
                bot_can_send: true,
                bot_can_create_private_threads: false,
            },
            DiscoveryChannelInput {
                id: "102".into(),
                name: "🚪・waiting-room".into(),
                kind: "text".into(),
                parent_name: Some("Welcome".into()),
                topic: None,
                is_private: true,
                bot_can_view: true,
                bot_can_send: true,
                bot_can_create_private_threads: false,
            },
            DiscoveryChannelInput {
                id: "103".into(),
                name: "❓│community-qa".into(),
                kind: "forum".into(),
                parent_name: Some("Learning".into()),
                topic: None,
                is_private: false,
                bot_can_view: true,
                bot_can_send: true,
                bot_can_create_private_threads: false,
            },
            DiscoveryChannelInput {
                id: "104".into(),
                name: "ask-a-mod".into(),
                kind: "text".into(),
                parent_name: Some("Help".into()),
                topic: None,
                is_private: false,
                bot_can_view: true,
                bot_can_send: true,
                bot_can_create_private_threads: true,
            },
        ];

        let roles = vec![
            DiscoveryRoleInput {
                id: "201".into(),
                name: "Member".into(),
                managed: false,
                bot_can_manage: true,
                member_count: 2100,
                is_staff: false,
            },
            DiscoveryRoleInput {
                id: "202".into(),
                name: "🛡️ Moderator".into(),
                managed: false,
                bot_can_manage: false,
                member_count: 14,
                is_staff: true,
            },
            DiscoveryRoleInput {
                id: "203".into(),
                name: "Muted".into(),
                managed: false,
                bot_can_manage: true,
                member_count: 3,
                is_staff: false,
            },
            DiscoveryRoleInput {
                id: "204".into(),
                name: "Bot Role".into(),
                managed: true,
                bot_can_manage: false,
                member_count: 1,
                is_staff: true,
            },
        ];

        let current = CurrentSettingBindings::default();
        let suggestions = compute_discovery_suggestions(&channels, &roles, 2500, &current);

        // Must cover all 27 keys.
        assert_eq!(suggestions.len(), 27);

        let mod_log = &suggestions["mod_log_channel_id"];
        assert_eq!(mod_log.status, "suggested");
        assert_eq!(mod_log.top_suggestion.as_ref().unwrap().id, "101");
        assert_eq!(mod_log.top_suggestion.as_ref().unwrap().confidence, "high");

        let waiting = &suggestions["approval_waiting_room_channel_id"];
        assert_eq!(waiting.top_suggestion.as_ref().unwrap().id, "102");

        let qa_forum = &suggestions["qa_default_forum_channel_id"];
        assert_eq!(qa_forum.top_suggestion.as_ref().unwrap().id, "103");

        let ask_mod = &suggestions["ask_mod_parent_channel_id"];
        assert_eq!(ask_mod.top_suggestion.as_ref().unwrap().id, "104");
        assert!(ask_mod.top_suggestion.as_ref().unwrap().manageable);

        let member_role = &suggestions["approval_member_role_id"];
        assert_eq!(member_role.top_suggestion.as_ref().unwrap().id, "201");
        assert_eq!(
            member_role.top_suggestion.as_ref().unwrap().confidence,
            "high"
        );

        let mod_roles = &suggestions["flag_moderator_role_ids"];
        assert!(mod_roles.multi);
        assert_eq!(mod_roles.top_suggestion.as_ref().unwrap().id, "202");

        let restricted = &suggestions["restricted_role_ids"];
        assert!(restricted.multi);
        assert_eq!(restricted.top_suggestion.as_ref().unwrap().id, "203");

        // Managed roles are never suggested.
        for slot in suggestions.values() {
            assert!(slot.candidates.iter().all(|c| c.id != "204"));
        }
    }

    #[test]
    fn overwrites_guarantee_bot_never_locks_itself_out() {
        let guild_id = 1000u64;
        let bot_uid = 9999u64;
        let ows = build_channel_provision_overwrites(
            guild_id,
            bot_uid,
            "mod_log",
            ChannelType::Text,
            "staff_only",
            &[200, 201],
            None,
            None,
            None,
            RECOMMENDED_BOT_PERMISSIONS_FLAGS,
        )
        .expect("staff_only overwrites");

        // @everyone is denied VIEW_CHANNEL
        let everyone_ow = ows
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(RoleId::new(guild_id)))
            .expect("@everyone overwrite");
        assert!(everyone_ow.deny.contains(Permissions::VIEW_CHANNEL));

        // Bot has explicit allow overwrite including VIEW_CHANNEL | SEND_MESSAGES | EMBED_LINKS
        let bot_ow = ows
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Member(UserId::new(bot_uid)))
            .expect("bot allow overwrite");
        assert!(bot_ow.allow.contains(
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::EMBED_LINKS
        ));

        // ask_mod_parent includes private thread permissions for bot
        let ask_ows = build_channel_provision_overwrites(
            guild_id,
            bot_uid,
            "ask_mod_parent",
            ChannelType::Text,
            "public_readonly",
            &[200],
            None,
            None,
            None,
            RECOMMENDED_BOT_PERMISSIONS_FLAGS,
        )
        .expect("ask_mod_parent overwrites");
        let ask_bot_ow = ask_ows
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Member(UserId::new(bot_uid)))
            .expect("bot allow overwrite for ask_mod_parent");
        assert!(ask_bot_ow.allow.contains(
            Permissions::CREATE_PRIVATE_THREADS
                | Permissions::SEND_MESSAGES_IN_THREADS
                | Permissions::MANAGE_THREADS
        ));
    }

    #[test]
    fn waiting_room_gated_overwrites_hide_from_everyone_and_approved_members() {
        let ows = build_channel_provision_overwrites(
            1000,
            9999,
            "waiting_room",
            ChannelType::Text,
            "waiting_room_gated",
            &[300],
            Some(400),
            Some(500),
            None,
            RECOMMENDED_BOT_PERMISSIONS_FLAGS,
        )
        .expect("waiting_room_gated overwrites");

        let unapp = ows
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(RoleId::new(400)))
            .expect("unapproved role overwrite");
        assert!(unapp.allow.contains(Permissions::VIEW_CHANNEL));
        assert!(unapp.deny.contains(Permissions::SEND_MESSAGES));

        let member = ows
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(RoleId::new(500)))
            .expect("member role overwrite");
        assert!(member.deny.contains(Permissions::VIEW_CHANNEL));
    }

    #[test]
    fn recommended_bot_permissions_includes_threads_and_excludes_voice() {
        let p = RECOMMENDED_BOT_PERMISSIONS_FLAGS;
        assert!(p.contains(Permissions::MANAGE_THREADS));
        assert!(p.contains(Permissions::CREATE_PUBLIC_THREADS));
        assert!(p.contains(Permissions::CREATE_PRIVATE_THREADS));
        assert!(p.contains(Permissions::SEND_MESSAGES_IN_THREADS));
        assert!(p.contains(Permissions::ATTACH_FILES));
        assert!(p.contains(Permissions::MANAGE_ROLES));
        assert!(p.contains(Permissions::MANAGE_CHANNELS));
        assert!(p.contains(Permissions::MANAGE_NICKNAMES));
        assert!(p.contains(Permissions::MODERATE_MEMBERS));
        assert!(p.contains(Permissions::VIEW_AUDIT_LOG));

        // Unused voice/expression/admin bits must NOT be requested.
        assert!(!p.contains(Permissions::CONNECT));
        assert!(!p.contains(Permissions::SPEAK));
        assert!(!p.contains(Permissions::MOVE_MEMBERS));
        assert!(!p.contains(Permissions::USE_VAD));
        assert!(!p.contains(Permissions::MANAGE_GUILD_EXPRESSIONS));
        assert!(!p.contains(Permissions::ADMINISTRATOR));

        assert!(compute_missing_recommended_permissions(p).is_empty());
        let missing = compute_missing_recommended_permissions(
            p.difference(Permissions::CREATE_PRIVATE_THREADS),
        );
        assert_eq!(missing, vec!["Create Private Threads".to_string()]);
    }
}
