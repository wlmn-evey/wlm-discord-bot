use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serenity::builder::{CreateChannel, CreateForumTag};
use serenity::model::channel::{
    AutoArchiveDuration, ChannelFlags, ChannelType, ForumEmoji, ForumLayoutType, GuildChannel,
    PermissionOverwrite, PermissionOverwriteType, ReactionType, SortOrder, VideoQualityMode,
};
use serenity::model::guild::PremiumTier;
use serenity::model::id::{ChannelId, EmojiId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::nonmax::NonMaxU16;
use serenity::small_fixed_array::FixedString;
use sqlx::PgPool;
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError, StaffSession};
use crate::api::routes::config::PatchField;
use crate::api::routes::roles_studio::strip_id_from_json_array;
use crate::api::routes::step_up::{
    extract_step_up_token_from_headers, require_and_consume_step_up_token,
};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{from_db_id, parse_snowflake, truncate_chars};
use crate::state::AppState;

pub const MAX_GUILD_CHANNELS: usize = 500;
pub const MAX_CATEGORY_CHILDREN: usize = 50;
pub const MAX_BULK_CHANNELS: usize = 50;
pub const MAX_SLOWMODE_SECONDS: u16 = 21_600;
pub const MIN_BITRATE: u32 = 8_000;
pub const STAGE_MAX_BITRATE: u32 = 64_000;
pub const VOICE_MAX_USER_LIMIT: u16 = 99;
pub const STAGE_MAX_USER_LIMIT: u16 = 10_000;
pub const MAX_FORUM_TAGS: usize = 20;
pub const MAX_FORUM_TAG_NAME_CHARS: usize = 20;
pub const MAX_CHANNEL_NAME_CHARS: usize = 100;
pub const MAX_TEXT_TOPIC_CHARS: usize = 1_024;
pub const MAX_FORUM_TOPIC_CHARS: usize = 4_096;
pub const MAX_REASON_CHARS: usize = 250;
pub const VALID_AUTO_ARCHIVE_DURATIONS: [u16; 4] = [60, 1_440, 4_320, 10_080];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChannelUsageBadgeDto {
    pub key: String,
    pub label: String,
    /// `"critical" | "warning" | "info"`
    pub tone: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StudioChannelLockDto {
    pub locked_by: String,
    pub locked_at: String,
    pub unlock_at: Option<String>,
    pub role_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StudioEmojiDto {
    pub id: String,
    pub name: String,
    pub animated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioForumEmojiDto {
    pub emoji_id: Option<String>,
    pub emoji_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioForumTagDto {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub moderated: bool,
    pub emoji_id: Option<String>,
    pub emoji_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioChannelDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub position: u16,
    pub topic: Option<String>,
    pub nsfw: bool,
    pub rate_limit_per_user: u16,
    pub default_auto_archive_duration: Option<u16>,
    pub default_thread_rate_limit_per_user: Option<u16>,
    pub bitrate: Option<u32>,
    pub user_limit: Option<u16>,
    pub rtc_region: Option<String>,
    pub video_quality_mode: Option<u8>,
    pub available_tags: Vec<StudioForumTagDto>,
    pub default_sort_order: Option<u8>,
    pub default_forum_layout: Option<u8>,
    pub default_reaction_emoji: Option<StudioForumEmojiDto>,
    pub require_tag: bool,
    pub flags: u32,
    pub overwrite_count: usize,
    pub role_overwrite_count: usize,
    pub member_overwrite_count: usize,
    pub sync_status: String,
    pub bot_can_manage: bool,
    pub bot_can_sync_permissions: bool,
    pub actor_can_manage: bool,
    pub actor_can_sync_permissions: bool,
    pub is_discord_system_protected: bool,
    pub lock_status: Option<StudioChannelLockDto>,
    pub usages: Vec<ChannelUsageBadgeDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioCategoryGroupDto {
    pub category: StudioChannelDto,
    pub channels: Vec<StudioChannelDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelStudioResponse {
    pub bot_connected: bool,
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub premium_tier: u8,
    pub guild_max_bitrate: u32,
    pub stage_max_bitrate: u32,
    pub has_community: bool,
    pub has_news_feature: bool,
    pub bot_is_admin: bool,
    pub bot_can_manage_channels: bool,
    pub bot_can_manage_roles: bool,
    pub actor_can_manage_channels: bool,
    pub actor_can_sync_permissions: bool,
    pub hidden_channel_count: usize,
    pub total_channel_count: usize,
    pub max_guild_channels: usize,
    pub max_category_children: usize,
    pub guild_emojis: Vec<StudioEmojiDto>,
    pub categories: Vec<StudioCategoryGroupDto>,
    pub uncategorized: Vec<StudioChannelDto>,
}

#[derive(Debug, Deserialize)]
pub struct CreateChannelRequest {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub nsfw: Option<bool>,
    #[serde(default)]
    pub rate_limit_per_user: Option<u16>,
    #[serde(default)]
    pub default_auto_archive_duration: Option<u16>,
    #[serde(default)]
    pub default_thread_rate_limit_per_user: Option<u16>,
    #[serde(default)]
    pub bitrate: Option<u32>,
    #[serde(default)]
    pub user_limit: Option<u16>,
    #[serde(default)]
    pub rtc_region: Option<String>,
    #[serde(default)]
    pub video_quality_mode: Option<u8>,
    #[serde(default)]
    pub available_tags: Option<Vec<StudioForumTagDto>>,
    #[serde(default)]
    pub default_sort_order: Option<u8>,
    #[serde(default)]
    pub default_forum_layout: Option<u8>,
    #[serde(default)]
    pub default_reaction_emoji: Option<StudioForumEmojiDto>,
    #[serde(default)]
    pub require_tag: Option<bool>,
    #[serde(default)]
    pub sync_with_category: bool,
}

#[derive(Debug, Serialize)]
pub struct CreateChannelResponse {
    pub ok: bool,
    pub channel_id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub synced_with_category: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateChannelRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub parent_id: PatchField<String>,
    #[serde(default)]
    pub topic: PatchField<String>,
    #[serde(default)]
    pub nsfw: Option<bool>,
    #[serde(default)]
    pub rate_limit_per_user: Option<u16>,
    #[serde(default)]
    pub default_auto_archive_duration: Option<u16>,
    #[serde(default)]
    pub default_thread_rate_limit_per_user: Option<u16>,
    #[serde(default)]
    pub bitrate: Option<u32>,
    #[serde(default)]
    pub user_limit: Option<u16>,
    #[serde(default)]
    pub rtc_region: PatchField<String>,
    #[serde(default)]
    pub video_quality_mode: Option<u8>,
    #[serde(default)]
    pub available_tags: Option<Vec<StudioForumTagDto>>,
    #[serde(default)]
    pub default_sort_order: PatchField<u8>,
    #[serde(default)]
    pub default_forum_layout: Option<u8>,
    #[serde(default)]
    pub default_reaction_emoji: PatchField<StudioForumEmojiDto>,
    #[serde(default)]
    pub require_tag: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct UpdateChannelResponse {
    pub ok: bool,
    pub channel_id: String,
    pub name: String,
    pub kind: String,
    pub changed_fields: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChannelPositionUpdateItem {
    pub id: String,
    pub position: u16,
    #[serde(default)]
    pub parent_id: PatchField<String>,
    #[serde(default)]
    pub lock_permissions: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateChannelPositionsRequest {
    pub positions: Vec<ChannelPositionUpdateItem>,
}

#[derive(Debug, Serialize)]
pub struct UpdateChannelPositionsResponse {
    pub ok: bool,
    pub updated_count: usize,
}

#[derive(Debug, Serialize)]
pub struct SyncChannelPermissionsResponse {
    pub ok: bool,
    pub channel_id: String,
    pub synced: bool,
    pub overwrite_count: usize,
}

#[derive(Debug, Deserialize)]
pub struct CloneChannelRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent_id: PatchField<String>,
    #[serde(default)]
    pub copy_permissions: bool,
}

#[derive(Debug, Serialize)]
pub struct CloneChannelResponse {
    pub ok: bool,
    pub channel_id: String,
    pub source_channel_id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub copied_permissions: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct DeleteChannelQuery {
    #[serde(default)]
    pub confirm: Option<bool>,
    #[serde(default)]
    pub acknowledge_bot_usage: Option<bool>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeleteChannelResponse {
    pub ok: bool,
    pub channel_id: String,
    pub name: String,
    pub kind: String,
    pub orphaned_children_count: usize,
    pub cleaned_lock: bool,
}

#[derive(Debug, Deserialize)]
pub struct BulkChannelUpdateRequest {
    pub channel_ids: Vec<String>,
    pub action: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub lock_permissions: bool,
    #[serde(default)]
    pub rate_limit_per_user: Option<u16>,
    #[serde(default)]
    pub nsfw: Option<bool>,
    #[serde(default)]
    pub default_auto_archive_duration: Option<u16>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BulkChannelSkipDto {
    pub channel_id: String,
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BulkChannelFailureDto {
    pub channel_id: String,
    pub name: String,
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct BulkChannelUpdateResponse {
    pub ok: bool,
    pub action: String,
    pub updated: Vec<String>,
    pub skipped: Vec<BulkChannelSkipDto>,
    pub failed: Vec<BulkChannelFailureDto>,
}

/// Serialized Discord PATCH `/channels/{channel_id}` payload.
/// Uses `Option<Option<T>>` for nullable fields (`None` = omitted, `Some(None)` = `null`)
/// and preserves existing `ForumTag.id`s so Discord never deletes and recreates forum tags.
#[derive(Debug, Default, Serialize)]
struct DiscordChannelEditPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    topic: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nsfw: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_limit_per_user: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_auto_archive_duration: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_thread_rate_limit_per_user: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bitrate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_limit: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rtc_region: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_quality_mode: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_tags: Option<Vec<DiscordEditForumTag>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_sort_order: Option<Option<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_forum_layout: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_reaction_emoji: Option<Option<DiscordEditForumEmoji>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    flags: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permission_overwrites: Option<Vec<PermissionOverwrite>>,
}

#[derive(Debug, Serialize)]
struct DiscordEditForumTag {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    moderated: bool,
    emoji_id: Option<String>,
    emoji_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct DiscordEditForumEmoji {
    emoji_id: Option<String>,
    emoji_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct DiscordChannelPositionPatch {
    id: String,
    position: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lock_permissions: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedForumEmoji {
    pub emoji_id: Option<u64>,
    pub emoji_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedForumTag {
    pub id: Option<u64>,
    pub name: String,
    pub moderated: bool,
    pub emoji_id: Option<u64>,
    pub emoji_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatedCreateChannel {
    pub name: String,
    pub kind: ChannelType,
    pub parent_id: Option<u64>,
    pub topic: Option<String>,
    pub nsfw: Option<bool>,
    pub rate_limit_per_user: Option<u16>,
    pub default_auto_archive_duration: Option<u16>,
    pub default_thread_rate_limit_per_user: Option<u16>,
    pub bitrate: Option<u32>,
    pub user_limit: Option<u16>,
    pub rtc_region: Option<String>,
    pub video_quality_mode: Option<u8>,
    pub available_tags: Option<Vec<ValidatedForumTag>>,
    pub default_sort_order: Option<u8>,
    pub default_forum_layout: Option<u8>,
    pub default_reaction_emoji: Option<ValidatedForumEmoji>,
    pub require_tag: Option<bool>,
    pub sync_with_category: bool,
}

#[derive(Debug, Clone)]
pub struct ValidatedPositionItem {
    pub id: u64,
    pub position: u16,
    pub parent_id: Option<Option<u64>>,
    pub lock_permissions: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidatedBulkAction {
    SyncPermissions,
    MoveCategory {
        parent_id: Option<u64>,
        lock_permissions: bool,
    },
    SetSlowmode(u16),
    SetNsfw(bool),
    SetAutoArchive(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum OverwriteKey {
    Role(u64),
    Member(u64),
}

fn channel_kind_label(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Category => "category",
        ChannelType::Text => "text",
        ChannelType::News => "news",
        ChannelType::Forum => "forum",
        ChannelType::Voice => "voice",
        ChannelType::Stage => "stage",
        _ => "other",
    }
}

fn studio_channel_sort_group(kind: ChannelType) -> u8 {
    match kind {
        ChannelType::Text | ChannelType::News | ChannelType::Forum => 0,
        ChannelType::Voice | ChannelType::Stage => 1,
        _ => 2,
    }
}

fn is_studio_guild_channel_kind(kind: ChannelType) -> bool {
    !matches!(
        kind,
        ChannelType::PublicThread
            | ChannelType::PrivateThread
            | ChannelType::NewsThread
            | ChannelType::Private
            | ChannelType::GroupDm
    )
}

fn parse_channel_kind(raw: &str) -> Result<ChannelType, &'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "category" => Ok(ChannelType::Category),
        "text" => Ok(ChannelType::Text),
        "news" => Ok(ChannelType::News),
        "forum" => Ok(ChannelType::Forum),
        "voice" => Ok(ChannelType::Voice),
        "stage" => Ok(ChannelType::Stage),
        _ => Err("Channel kind must be one of: category, text, news, forum, voice, stage."),
    }
}

fn premium_tier_u8(tier: PremiumTier) -> u8 {
    match tier {
        PremiumTier::Tier0 => 0,
        PremiumTier::Tier1 => 1,
        PremiumTier::Tier2 => 2,
        PremiumTier::Tier3 => 3,
        _ => 0,
    }
}

/// Pure helper computing Discord's voice bitrate cap for a guild based on Boost tier and features.
pub fn compute_guild_max_bitrate(premium_tier: PremiumTier, features: &[String]) -> u32 {
    if premium_tier == PremiumTier::Tier3 || features.iter().any(|f| f == "VIP_REGIONS") {
        384_000
    } else if premium_tier == PremiumTier::Tier2 {
        256_000
    } else if premium_tier == PremiumTier::Tier1 {
        128_000
    } else {
        96_000
    }
}

/// Order-independent exact permission overwrite sync status between a channel and its parent category.
/// Drops degenerate `(0, 0)` overwrites. Returns `"category"`, `"uncategorized"`, `"synced"`, or `"custom"`.
pub fn compute_channel_sync_status(
    kind: ChannelType,
    parent_id: Option<ChannelId>,
    ch_overwrites: &[PermissionOverwrite],
    parent_overwrites: Option<&[PermissionOverwrite]>,
) -> &'static str {
    if kind == ChannelType::Category {
        return "category";
    }
    if parent_id.is_none() {
        return "uncategorized";
    }
    let Some(parent_ows) = parent_overwrites else {
        return "custom";
    };

    let normalize = |ows: &[PermissionOverwrite]| -> HashMap<OverwriteKey, (u64, u64)> {
        let mut map = HashMap::with_capacity(ows.len());
        for ow in ows {
            let allow = ow.allow.bits();
            let deny = ow.deny.bits();
            if allow == 0 && deny == 0 {
                continue;
            }
            let key = match ow.kind {
                PermissionOverwriteType::Role(rid) => OverwriteKey::Role(rid.get()),
                PermissionOverwriteType::Member(uid) => OverwriteKey::Member(uid.get()),
                _ => continue,
            };
            map.insert(key, (allow, deny));
        }
        map
    };

    if normalize(ch_overwrites) == normalize(parent_ows) {
        "synced"
    } else {
        "custom"
    }
}

/// Compute the symmetric permission diff bitmask across every added, removed, or changed `allow`
/// and `deny` bit when replacing `existing_overwrites` with `target_overwrites` (`[STUDIO-02]`).
/// For new/cloned channels (`existing_overwrites = &[]`), unions `ow.allow | ow.deny` for every target.
pub(crate) fn compute_overwrite_diff_bits(
    existing_overwrites: &[PermissionOverwrite],
    target_overwrites: &[PermissionOverwrite],
) -> Permissions {
    let to_map =
        |ows: &[PermissionOverwrite]| -> HashMap<OverwriteKey, (Permissions, Permissions)> {
            let mut map = HashMap::with_capacity(ows.len());
            for ow in ows {
                if ow.allow.is_empty() && ow.deny.is_empty() {
                    continue;
                }
                let key = match ow.kind {
                    PermissionOverwriteType::Role(rid) => OverwriteKey::Role(rid.get()),
                    PermissionOverwriteType::Member(uid) => OverwriteKey::Member(uid.get()),
                    _ => continue,
                };
                map.insert(key, (ow.allow, ow.deny));
            }
            map
        };

    let existing_map = to_map(existing_overwrites);
    let target_map = to_map(target_overwrites);
    let mut diff = Permissions::empty();

    for (key, &(ex_allow, ex_deny)) in &existing_map {
        let (t_allow, t_deny) = target_map
            .get(key)
            .copied()
            .unwrap_or((Permissions::empty(), Permissions::empty()));
        diff |= (ex_allow ^ t_allow) | (ex_deny ^ t_deny);
    }
    for (key, &(t_allow, t_deny)) in &target_map {
        if !existing_map.contains_key(key) {
            diff |= t_allow | t_deny;
        }
    }
    diff
}

/// Pure actor-level RBAC check for Channels & Categories Studio mutations.
/// Prevents confused-deputy escalation by requiring live Discord `MANAGE_CHANNELS`
/// (plus `VIEW_CHANNEL` on existing channels, and `MANAGE_ROLES` + holding every modified
/// `allow | deny` diff bit whenever syncing or copying permission overwrites).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_channel_studio_actor_access(
    actor_is_local_bypass: bool,
    actor_is_bot_owner: bool,
    actor_is_guild_owner: bool,
    actor_guild_perms: Option<Permissions>,
    actor_channel_perms: Option<Permissions>,
    require_manage_roles: bool,
    required_overwrite_bits: Permissions,
) -> Result<(), &'static str> {
    if actor_is_local_bypass || actor_is_bot_owner || actor_is_guild_owner {
        return Ok(());
    }

    let Some(guild_perms) = actor_guild_perms else {
        return Err("Could not verify your live Discord membership in this server.");
    };

    if guild_perms.administrator() {
        return Ok(());
    }

    if let Some(channel_perms) = actor_channel_perms {
        if channel_perms.administrator() {
            return Ok(());
        }
        if !channel_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS) {
            return Err(
                "You need Administrator or both View Channel and Manage Channels in Discord to modify this channel.",
            );
        }
        if require_manage_roles {
            if !channel_perms.contains(Permissions::MANAGE_ROLES) {
                return Err(
                    "You need Manage Permissions (Manage Roles) in Discord to sync or copy channel permissions.",
                );
            }
            if !required_overwrite_bits.is_empty()
                && !channel_perms.contains(required_overwrite_bits)
            {
                return Err(
                    "You cannot sync or copy channel permission overwrites that grant, deny, or clear permissions you do not hold yourself.",
                );
            }
        }
        return Ok(());
    }

    if !guild_perms.contains(Permissions::MANAGE_CHANNELS) {
        return Err("You need Administrator or Manage Channels in Discord to manage channels.");
    }
    if require_manage_roles {
        if !guild_perms.contains(Permissions::MANAGE_ROLES) {
            return Err("You need Manage Roles in Discord to sync or copy channel permissions.");
        }
        if !required_overwrite_bits.is_empty() && !guild_perms.contains(required_overwrite_bits) {
            return Err(
                "You cannot sync or copy channel permission overwrites that grant, deny, or clear permissions you do not hold yourself.",
            );
        }
    }

    Ok(())
}

pub(crate) fn validate_channel_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Channel name cannot be empty.");
    }
    if trimmed.chars().count() > MAX_CHANNEL_NAME_CHARS {
        return Err("Channel name cannot exceed 100 characters.");
    }
    if raw.chars().any(char::is_control) {
        return Err("Channel name cannot contain control characters or line breaks.");
    }
    Ok(trimmed.to_string())
}

fn validate_rtc_region(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return Err("Voice region slug must be between 1 and 32 characters.");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("Voice region must be a lowercase ASCII slug (letters, digits, and hyphens).");
    }
    Ok(trimmed.to_string())
}

fn is_valid_unicode_emoji_name(raw: &str) -> bool {
    let char_count = raw.chars().count();
    if char_count == 0 || char_count > 64 {
        return false;
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    // Every valid Unicode emoji (including keycap sequences like `1️⃣` which contain U+20E3/U+FE0F)
    // contains at least one non-ASCII code point; reject plain ASCII words/digits/shortcodes.
    !raw.is_ascii()
}

fn validate_guild_forum_emoji_ownership(
    guild_emojis: &[StudioEmojiDto],
    default_emoji: Option<&ValidatedForumEmoji>,
    tags: Option<&[ValidatedForumTag]>,
) -> Result<(), &'static str> {
    let valid_ids: HashSet<&str> = guild_emojis.iter().map(|e| e.id.as_str()).collect();
    if let Some(eid) = default_emoji.and_then(|e| e.emoji_id) {
        let id_str = eid.to_string();
        if !valid_ids.contains(id_str.as_str()) {
            return Err("Default reaction custom emoji was not found in this Discord server.");
        }
    }
    if let Some(tag_list) = tags {
        for tag in tag_list {
            if let Some(eid) = tag.emoji_id {
                let id_str = eid.to_string();
                if !valid_ids.contains(id_str.as_str()) {
                    return Err("Forum tag custom emoji was not found in this Discord server.");
                }
            }
        }
    }
    Ok(())
}

fn validate_forum_emoji(raw: &StudioForumEmojiDto) -> Result<ValidatedForumEmoji, &'static str> {
    let id_str = raw
        .emoji_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name_str = raw
        .emoji_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (id_str, name_str) {
        (Some(_), Some(_)) => {
            Err("Provide either emoji_id or emoji_name for a forum emoji, not both.")
        }
        (None, None) => Err("Forum emoji requires either emoji_id or emoji_name."),
        (Some(id_raw), None) => {
            let id = parse_snowflake(id_raw)
                .map_err(|_| "Forum emoji_id must be a valid Discord snowflake.")?
                .get();
            Ok(ValidatedForumEmoji {
                emoji_id: Some(id),
                emoji_name: None,
            })
        }
        (None, Some(name_raw)) => {
            if !is_valid_unicode_emoji_name(name_raw) {
                return Err("Forum emoji_name must be a valid Unicode emoji (1 to 64 characters).");
            }
            Ok(ValidatedForumEmoji {
                emoji_id: None,
                emoji_name: Some(name_raw.to_string()),
            })
        }
    }
}

pub(crate) fn validate_forum_tags(
    tags: &[StudioForumTagDto],
    allow_ids: bool,
) -> Result<Vec<ValidatedForumTag>, &'static str> {
    if tags.len() > MAX_FORUM_TAGS {
        return Err("Forum channels can have at most 20 tags.");
    }
    let mut out = Vec::with_capacity(tags.len());
    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    for tag in tags {
        let name = tag.name.trim();
        if name.is_empty() || name.chars().count() > MAX_FORUM_TAG_NAME_CHARS {
            return Err("Each forum tag name must be between 1 and 20 characters.");
        }
        if tag.name.chars().any(char::is_control) {
            return Err("Forum tag names cannot contain control characters.");
        }
        if !seen_names.insert(name.to_lowercase()) {
            return Err("Duplicate forum tag names are not allowed.");
        }
        let parsed_id = match tag.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw_id) => {
                let id = parse_snowflake(raw_id)
                    .map_err(|_| "Forum tag id must be a valid Discord snowflake.")?
                    .get();
                if allow_ids && !seen_ids.insert(id) {
                    return Err("Duplicate forum tag ID in available_tags.");
                }
                if allow_ids { Some(id) } else { None }
            }
            None => None,
        };
        let emoji_id_raw = tag
            .emoji_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let emoji_name_raw = tag
            .emoji_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (emoji_id, emoji_name) = match (emoji_id_raw, emoji_name_raw) {
            (Some(_), Some(_)) => {
                return Err("Forum tag cannot set both emoji_id and emoji_name.");
            }
            (Some(id_s), None) => {
                let id = parse_snowflake(id_s)
                    .map_err(|_| "Forum tag emoji_id must be a valid Discord snowflake.")?
                    .get();
                (Some(id), None)
            }
            (None, Some(name_s)) => {
                if !is_valid_unicode_emoji_name(name_s) {
                    return Err(
                        "Forum tag emoji_name must be a valid Unicode emoji (1 to 64 characters).",
                    );
                }
                (None, Some(name_s.to_string()))
            }
            (None, None) => (None, None),
        };
        out.push(ValidatedForumTag {
            id: parsed_id,
            name: name.to_string(),
            moderated: tag.moderated,
            emoji_id,
            emoji_name,
        });
    }
    Ok(out)
}

/// Pure validation for `POST /api/channels`.
/// When `guild_max_bitrate` is `None` (pre-Discord syntax check), validates against the global
/// Tier 3 ceiling (`384_000`); once live guild metadata is available, call again or verify
/// `bitrate <= guild_max_bitrate`.
pub fn validate_create_channel(
    req: &CreateChannelRequest,
    guild_max_bitrate: Option<u32>,
) -> Result<ValidatedCreateChannel, &'static str> {
    let name = validate_channel_name(&req.name)?;
    let kind = parse_channel_kind(&req.kind)?;

    let parent_id = match req
        .parent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if kind == ChannelType::Category {
                return Err("Categories cannot be placed inside another category.");
            }
            Some(
                parse_snowflake(raw)
                    .map_err(|_| "Parent category ID must be a valid Discord snowflake.")?
                    .get(),
            )
        }
        None => None,
    };

    if req.sync_with_category && parent_id.is_none() {
        return Err("Cannot sync permissions with a category when no parent category is selected.");
    }

    let topic = match req.topic.as_deref() {
        Some(raw) if !raw.is_empty() => match kind {
            ChannelType::Text | ChannelType::News => {
                if raw.chars().count() > MAX_TEXT_TOPIC_CHARS {
                    return Err("Channel topic cannot exceed 1024 characters.");
                }
                Some(raw.to_string())
            }
            ChannelType::Forum => {
                if raw.chars().count() > MAX_FORUM_TOPIC_CHARS {
                    return Err("Forum post guidelines cannot exceed 4096 characters.");
                }
                Some(raw.to_string())
            }
            _ => {
                return Err(
                    "Channel topic is only supported on Text, Announcement, and Forum channels.",
                );
            }
        },
        _ => None,
    };

    if req.nsfw.is_some() && kind == ChannelType::Category {
        return Err("Categories do not support the age-restricted (NSFW) setting.");
    }

    if let Some(slowmode) = req.rate_limit_per_user {
        if !matches!(
            kind,
            ChannelType::Text | ChannelType::Forum | ChannelType::Voice | ChannelType::Stage
        ) {
            return Err("Slowmode is not supported on Categories or Announcement channels.");
        }
        if slowmode > MAX_SLOWMODE_SECONDS {
            return Err("Slowmode must be between 0 and 21600 seconds (6 hours).");
        }
    }

    if let Some(archive) = req.default_auto_archive_duration {
        if !matches!(
            kind,
            ChannelType::Text | ChannelType::News | ChannelType::Forum
        ) {
            return Err(
                "Auto-archive duration is only supported on Text, Announcement, and Forum channels.",
            );
        }
        if !VALID_AUTO_ARCHIVE_DURATIONS.contains(&archive) {
            return Err("Auto-archive duration must be 60, 1440, 4320, or 10080 minutes.");
        }
    }

    if let Some(thread_slowmode) = req.default_thread_rate_limit_per_user {
        if !matches!(kind, ChannelType::Text | ChannelType::Forum) {
            return Err("Default thread slowmode is only supported on Text and Forum channels.");
        }
        if thread_slowmode > MAX_SLOWMODE_SECONDS {
            return Err("Default thread slowmode must be between 0 and 21600 seconds.");
        }
    }

    if let Some(bitrate) = req.bitrate {
        match kind {
            ChannelType::Voice => {
                let cap = guild_max_bitrate.unwrap_or(384_000);
                if bitrate < MIN_BITRATE || bitrate > cap {
                    return Err("Voice bitrate is outside the allowed range for this server.");
                }
            }
            ChannelType::Stage => {
                if !(MIN_BITRATE..=STAGE_MAX_BITRATE).contains(&bitrate) {
                    return Err("Stage channel bitrate must be between 8000 and 64000 bps.");
                }
            }
            _ => return Err("Bitrate is only supported on Voice and Stage channels."),
        }
    }

    if let Some(limit) = req.user_limit {
        match kind {
            ChannelType::Voice => {
                if limit > VOICE_MAX_USER_LIMIT {
                    return Err("Voice channel user limit must be between 0 (unlimited) and 99.");
                }
            }
            ChannelType::Stage => {
                if limit > STAGE_MAX_USER_LIMIT {
                    return Err(
                        "Stage channel user limit must be between 0 (unlimited) and 10000.",
                    );
                }
            }
            _ => return Err("User limit is only supported on Voice and Stage channels."),
        }
    }

    let rtc_region = match req
        .rtc_region
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if !matches!(kind, ChannelType::Voice | ChannelType::Stage) {
                return Err("Voice region is only supported on Voice and Stage channels.");
            }
            Some(validate_rtc_region(raw)?)
        }
        None => None,
    };

    if let Some(vqm) = req.video_quality_mode {
        if !matches!(kind, ChannelType::Voice | ChannelType::Stage) {
            return Err("Video quality mode is only supported on Voice and Stage channels.");
        }
        if !matches!(vqm, 1 | 2) {
            return Err("Video quality mode must be 1 (Auto) or 2 (720p Full).");
        }
    }

    let has_forum_fields = req.available_tags.is_some()
        || req.default_sort_order.is_some()
        || req.default_forum_layout.is_some()
        || req.default_reaction_emoji.is_some()
        || req.require_tag.is_some();
    if has_forum_fields && kind != ChannelType::Forum {
        return Err("Forum settings are only supported on Forum channels.");
    }

    let available_tags = match req.available_tags.as_deref() {
        Some(tags) => Some(validate_forum_tags(tags, false)?),
        None => None,
    };

    if let Some(sort_order) = req.default_sort_order
        && !matches!(sort_order, 0 | 1)
    {
        return Err("Default sort order must be 0 (Latest Activity) or 1 (Creation Date).");
    }

    if let Some(layout) = req.default_forum_layout
        && !matches!(layout, 0..=2)
    {
        return Err("Default forum layout must be 0 (Not Set), 1 (List), or 2 (Gallery).");
    }

    let default_reaction_emoji = match req.default_reaction_emoji.as_ref() {
        Some(e) => Some(validate_forum_emoji(e)?),
        None => None,
    };

    if req.require_tag == Some(true) && available_tags.as_ref().is_none_or(|tags| tags.is_empty()) {
        return Err(
            "At least one forum tag is required when 'Require tag on new posts' is enabled.",
        );
    }

    Ok(ValidatedCreateChannel {
        name,
        kind,
        parent_id,
        topic,
        nsfw: req.nsfw,
        rate_limit_per_user: req.rate_limit_per_user,
        default_auto_archive_duration: req.default_auto_archive_duration,
        default_thread_rate_limit_per_user: req.default_thread_rate_limit_per_user,
        bitrate: req.bitrate,
        user_limit: req.user_limit,
        rtc_region,
        video_quality_mode: req.video_quality_mode,
        available_tags,
        default_sort_order: req.default_sort_order,
        default_forum_layout: req.default_forum_layout,
        default_reaction_emoji,
        require_tag: req.require_tag,
        sync_with_category: req.sync_with_category,
    })
}

/// Syntactic validation for `PATCH /api/channels/{channel_id}` (safe to run before live guild lookup).
/// If `actual_kind` is `Some`, also enforces all kind-specific constraints and `guild_max_bitrate`.
pub fn validate_edit_channel(
    req: &UpdateChannelRequest,
    actual_kind: Option<ChannelType>,
    guild_max_bitrate: Option<u32>,
    existing_tags_count: Option<usize>,
    existing_require_tag: Option<bool>,
) -> Result<(), &'static str> {
    let has_any_field = req.name.is_some()
        || req.kind.is_some()
        || !matches!(req.parent_id, PatchField::Missing)
        || !matches!(req.topic, PatchField::Missing)
        || req.nsfw.is_some()
        || req.rate_limit_per_user.is_some()
        || req.default_auto_archive_duration.is_some()
        || req.default_thread_rate_limit_per_user.is_some()
        || req.bitrate.is_some()
        || req.user_limit.is_some()
        || !matches!(req.rtc_region, PatchField::Missing)
        || req.video_quality_mode.is_some()
        || req.available_tags.is_some()
        || !matches!(req.default_sort_order, PatchField::Missing)
        || req.default_forum_layout.is_some()
        || !matches!(req.default_reaction_emoji, PatchField::Missing)
        || req.require_tag.is_some();

    if !has_any_field {
        return Err("Provide at least one channel setting to update.");
    }

    if let Some(ref name) = req.name {
        validate_channel_name(name)?;
    }

    let target_kind = if let Some(ref raw_kind) = req.kind {
        let parsed = parse_channel_kind(raw_kind)?;
        if !matches!(parsed, ChannelType::Text | ChannelType::News) {
            return Err("Channel type can only be converted between Text and Announcement.");
        }
        if let Some(existing_kind) = actual_kind
            && !matches!(existing_kind, ChannelType::Text | ChannelType::News)
        {
            return Err("Only Text and Announcement channels can convert between each other.");
        }
        Some(parsed)
    } else {
        actual_kind
    };

    match &req.parent_id {
        PatchField::Missing => {}
        PatchField::Null => {
            if target_kind == Some(ChannelType::Category) {
                return Err("Categories do not have a parent category.");
            }
        }
        PatchField::Value(pid) => {
            if target_kind == Some(ChannelType::Category) {
                return Err("Categories do not have a parent category.");
            }
            if !pid.trim().is_empty() {
                parse_snowflake(pid.trim())
                    .map_err(|_| "Parent category ID must be a valid Discord snowflake.")?;
            }
        }
    }

    match &req.topic {
        PatchField::Missing => {}
        PatchField::Null => {
            if let Some(k) = target_kind
                && !matches!(
                    k,
                    ChannelType::Text | ChannelType::News | ChannelType::Forum
                )
            {
                return Err(
                    "Channel topic is only supported on Text, Announcement, and Forum channels.",
                );
            }
        }
        PatchField::Value(topic) => {
            let max_len = match target_kind {
                Some(ChannelType::Text | ChannelType::News) => MAX_TEXT_TOPIC_CHARS,
                Some(ChannelType::Forum) | None => MAX_FORUM_TOPIC_CHARS,
                Some(_) => {
                    return Err(
                        "Channel topic is only supported on Text, Announcement, and Forum channels.",
                    );
                }
            };
            if topic.chars().count() > max_len {
                return Err(if max_len == MAX_TEXT_TOPIC_CHARS {
                    "Channel topic cannot exceed 1024 characters."
                } else {
                    "Forum post guidelines cannot exceed 4096 characters."
                });
            }
        }
    }

    if req.nsfw.is_some() && target_kind == Some(ChannelType::Category) {
        return Err("Categories do not support the age-restricted (NSFW) setting.");
    }

    if let Some(slowmode) = req.rate_limit_per_user {
        if slowmode > MAX_SLOWMODE_SECONDS {
            return Err("Slowmode must be between 0 and 21600 seconds (6 hours).");
        }
        if let Some(k) = target_kind
            && !matches!(
                k,
                ChannelType::Text | ChannelType::Forum | ChannelType::Voice | ChannelType::Stage
            )
        {
            return Err("Slowmode is not supported on Categories or Announcement channels.");
        }
    }

    if let Some(archive) = req.default_auto_archive_duration {
        if !VALID_AUTO_ARCHIVE_DURATIONS.contains(&archive) {
            return Err("Auto-archive duration must be 60, 1440, 4320, or 10080 minutes.");
        }
        if let Some(k) = target_kind
            && !matches!(
                k,
                ChannelType::Text | ChannelType::News | ChannelType::Forum
            )
        {
            return Err(
                "Auto-archive duration is only supported on Text, Announcement, and Forum channels.",
            );
        }
    }

    if let Some(thread_slowmode) = req.default_thread_rate_limit_per_user {
        if thread_slowmode > MAX_SLOWMODE_SECONDS {
            return Err("Default thread slowmode must be between 0 and 21600 seconds.");
        }
        if let Some(k) = target_kind
            && !matches!(k, ChannelType::Text | ChannelType::Forum)
        {
            return Err("Default thread slowmode is only supported on Text and Forum channels.");
        }
    }

    if let Some(bitrate) = req.bitrate {
        match target_kind {
            Some(ChannelType::Voice) => {
                let cap = guild_max_bitrate.unwrap_or(384_000);
                if bitrate < MIN_BITRATE || bitrate > cap {
                    return Err("Voice bitrate is outside the allowed range for this server.");
                }
            }
            Some(ChannelType::Stage) => {
                if !(MIN_BITRATE..=STAGE_MAX_BITRATE).contains(&bitrate) {
                    return Err("Stage channel bitrate must be between 8000 and 64000 bps.");
                }
            }
            None => {
                if !(MIN_BITRATE..=384_000).contains(&bitrate) {
                    return Err("Voice bitrate must be between 8000 and 384000 bps.");
                }
            }
            Some(_) => return Err("Bitrate is only supported on Voice and Stage channels."),
        }
    }

    if let Some(limit) = req.user_limit {
        match target_kind {
            Some(ChannelType::Voice) => {
                if limit > VOICE_MAX_USER_LIMIT {
                    return Err("Voice channel user limit must be between 0 (unlimited) and 99.");
                }
            }
            Some(ChannelType::Stage) | None => {
                if limit > STAGE_MAX_USER_LIMIT {
                    return Err("User limit exceeds the maximum supported value.");
                }
            }
            Some(_) => return Err("User limit is only supported on Voice and Stage channels."),
        }
    }

    match &req.rtc_region {
        PatchField::Missing => {}
        PatchField::Null => {
            if let Some(k) = target_kind
                && !matches!(k, ChannelType::Voice | ChannelType::Stage)
            {
                return Err("Voice region is only supported on Voice and Stage channels.");
            }
        }
        PatchField::Value(raw) => {
            if let Some(k) = target_kind
                && !matches!(k, ChannelType::Voice | ChannelType::Stage)
            {
                return Err("Voice region is only supported on Voice and Stage channels.");
            }
            if !raw.trim().is_empty() {
                validate_rtc_region(raw)?;
            }
        }
    }

    if let Some(vqm) = req.video_quality_mode {
        if !matches!(vqm, 1 | 2) {
            return Err("Video quality mode must be 1 (Auto) or 2 (720p Full).");
        }
        if let Some(k) = target_kind
            && !matches!(k, ChannelType::Voice | ChannelType::Stage)
        {
            return Err("Video quality mode is only supported on Voice and Stage channels.");
        }
    }

    let has_forum_fields = req.available_tags.is_some()
        || !matches!(req.default_sort_order, PatchField::Missing)
        || req.default_forum_layout.is_some()
        || !matches!(req.default_reaction_emoji, PatchField::Missing)
        || req.require_tag.is_some();
    if has_forum_fields
        && let Some(k) = target_kind
        && k != ChannelType::Forum
    {
        return Err("Forum settings are only supported on Forum channels.");
    }

    if let Some(ref tags) = req.available_tags {
        validate_forum_tags(tags, true)?;
    }

    if let PatchField::Value(sort_order) = req.default_sort_order
        && !matches!(sort_order, 0 | 1)
    {
        return Err("Default sort order must be 0 (Latest Activity) or 1 (Creation Date).");
    }

    if let Some(layout) = req.default_forum_layout
        && !matches!(layout, 0..=2)
    {
        return Err("Default forum layout must be 0 (Not Set), 1 (List), or 2 (Gallery).");
    }

    if let PatchField::Value(ref emoji) = req.default_reaction_emoji {
        validate_forum_emoji(emoji)?;
    }

    let resulting_require_tag = req.require_tag.or(existing_require_tag).unwrap_or(false);
    let resulting_tags_count = req
        .available_tags
        .as_ref()
        .map(Vec::len)
        .or(existing_tags_count);
    if resulting_require_tag && resulting_tags_count == Some(0) {
        return Err(
            "At least one forum tag is required when 'Require tag on new posts' is enabled.",
        );
    }

    Ok(())
}

/// Pure validation for `PUT /api/channels/positions`.
pub fn validate_position_updates(
    items: &[ChannelPositionUpdateItem],
) -> Result<Vec<ValidatedPositionItem>, &'static str> {
    if items.is_empty() {
        return Err("Provide at least one channel position update.");
    }
    if items.len() > MAX_GUILD_CHANNELS {
        return Err("At most 500 channel positions can be updated in one request.");
    }

    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        let id = parse_snowflake(item.id.trim())
            .map_err(|_| "Each channel ID must be a valid Discord snowflake.")?
            .get();
        if !seen.insert(id) {
            return Err("Duplicate channel ID in position updates.");
        }

        let parent_id = match &item.parent_id {
            PatchField::Missing => None,
            PatchField::Null => Some(None),
            PatchField::Value(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    let pid = parse_snowflake(trimmed)
                        .map_err(|_| "Parent category ID must be a valid Discord snowflake.")?
                        .get();
                    if pid == id {
                        return Err("A channel cannot be its own parent category.");
                    }
                    Some(Some(pid))
                }
            }
        };

        if item.lock_permissions == Some(true) && !matches!(parent_id, Some(Some(_))) {
            return Err(
                "lock_permissions requires a non-null parent_id category on the moved channel.",
            );
        }

        out.push(ValidatedPositionItem {
            id,
            position: item.position,
            parent_id,
            lock_permissions: item.lock_permissions,
        });
    }

    Ok(out)
}

/// Pure validation for `POST /api/channels/bulk`.
pub fn validate_bulk_action(
    req: &BulkChannelUpdateRequest,
) -> Result<(Vec<u64>, ValidatedBulkAction), &'static str> {
    if req.channel_ids.is_empty() {
        return Err("Select at least one channel for a bulk action.");
    }
    if req.channel_ids.len() > MAX_BULK_CHANNELS {
        return Err("Bulk actions are limited to at most 50 channels at once.");
    }

    let mut seen = HashSet::with_capacity(req.channel_ids.len());
    let mut ids = Vec::with_capacity(req.channel_ids.len());
    for raw in &req.channel_ids {
        let id = parse_snowflake(raw.trim())
            .map_err(|_| "Each channel ID must be a valid Discord snowflake.")?
            .get();
        if !seen.insert(id) {
            return Err("Duplicate channel ID in bulk request.");
        }
        ids.push(id);
    }

    let action = match req.action.trim() {
        "sync_permissions" => ValidatedBulkAction::SyncPermissions,
        "move_category" => {
            let parent_id = match req
                .parent_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => Some(
                    parse_snowflake(raw)
                        .map_err(|_| "Target category ID must be a valid Discord snowflake.")?
                        .get(),
                ),
                None => None,
            };
            if req.lock_permissions && parent_id.is_none() {
                return Err(
                    "Syncing permissions during a bulk move requires selecting a target category.",
                );
            }
            ValidatedBulkAction::MoveCategory {
                parent_id,
                lock_permissions: req.lock_permissions,
            }
        }
        "set_slowmode" => {
            let seconds = req
                .rate_limit_per_user
                .ok_or("Provide rate_limit_per_user for set_slowmode.")?;
            if seconds > MAX_SLOWMODE_SECONDS {
                return Err("Slowmode must be between 0 and 21600 seconds (6 hours).");
            }
            ValidatedBulkAction::SetSlowmode(seconds)
        }
        "set_nsfw" => {
            let nsfw = req.nsfw.ok_or("Provide nsfw boolean for set_nsfw.")?;
            ValidatedBulkAction::SetNsfw(nsfw)
        }
        "set_auto_archive" => {
            let minutes = req
                .default_auto_archive_duration
                .ok_or("Provide default_auto_archive_duration for set_auto_archive.")?;
            if !VALID_AUTO_ARCHIVE_DURATIONS.contains(&minutes) {
                return Err("Auto-archive duration must be 60, 1440, 4320, or 10080 minutes.");
            }
            ValidatedBulkAction::SetAutoArchive(minutes)
        }
        _ => {
            return Err(
                "Unknown bulk action. Allowed: sync_permissions, move_category, set_slowmode, set_nsfw, set_auto_archive.",
            );
        }
    };

    Ok((ids, action))
}

fn parse_actor_uid(actor: &StaffSession) -> Option<u64> {
    actor.user_id.parse::<u64>().ok().filter(|&id| id > 0)
}

fn compute_live_member_guild_perms(
    guild_owner_id: UserId,
    everyone_perms: Permissions,
    roles_map: &HashMap<RoleId, serenity::model::guild::Role>,
    member_uid: UserId,
    member_role_ids: &[RoleId],
) -> Permissions {
    if member_uid == guild_owner_id {
        return Permissions::all();
    }
    let mut perms = everyone_perms;
    for rid in member_role_ids {
        if let Some(r) = roles_map.get(rid) {
            perms |= r.permissions;
        }
    }
    if perms.administrator() {
        Permissions::all()
    } else {
        perms
    }
}

fn compute_live_member_channel_perms(
    guild_owner_id: UserId,
    everyone_role_id: RoleId,
    everyone_perms: Permissions,
    roles_map: &HashMap<RoleId, serenity::model::guild::Role>,
    member_uid: UserId,
    member_role_ids: &[RoleId],
    overwrites: &[PermissionOverwrite],
) -> Permissions {
    let mut perms = compute_live_member_guild_perms(
        guild_owner_id,
        everyone_perms,
        roles_map,
        member_uid,
        member_role_ids,
    );
    if perms.administrator() {
        return Permissions::all();
    }
    if let Some(ow) = overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_role_id))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }
    let mut role_allow = Permissions::empty();
    let mut role_deny = Permissions::empty();
    for ow in overwrites {
        if let PermissionOverwriteType::Role(rid) = ow.kind
            && rid != everyone_role_id
            && member_role_ids.contains(&rid)
        {
            role_allow |= ow.allow;
            role_deny |= ow.deny;
        }
    }
    perms.remove(role_deny);
    perms.insert(role_allow);
    if let Some(ow) = overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Member(member_uid))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }
    perms
}

#[derive(Debug, Clone, Default)]
pub struct GuildSystemChannelRefs {
    pub rules_channel_id: Option<u64>,
    pub public_updates_channel_id: Option<u64>,
    pub system_channel_id: Option<u64>,
    pub afk_channel_id: Option<u64>,
    pub widget_channel_id: Option<u64>,
}

/// Collects every bot feature and Discord guild system reference bound to each channel ID.
pub async fn collect_guild_channel_usages(
    state: &AppState,
    gid: u64,
    system_refs: Option<&GuildSystemChannelRefs>,
) -> HashMap<u64, Vec<ChannelUsageBadgeDto>> {
    let gcfg = state.guild_config(gid).await;
    let fallback_supporter = gcfg
        .is_primary
        .then_some(state.config.supporter_role_id)
        .flatten();

    let (
        qa_settings_res,
        qa_cats_res,
        sugg_res,
        ask_mod_res,
        goose_res,
        ann_settings_res,
        pending_sched_res,
        checkin_res,
        donations_res,
        automod_rules_res,
    ) = tokio::join!(
        db::qa::settings::get_settings(&state.pool, gid),
        db::qa::taxonomy::list_categories(&state.pool, gid, false),
        db::suggestions::settings::get_settings(&state.pool, gid),
        db::ask_mod::settings::get_settings(&state.pool, gid),
        db::goose::settings::get_settings(&state.pool, gid),
        db::announcements::get_settings(&state.pool, gid),
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT channel_id, COUNT(*)::bigint FROM scheduled_messages WHERE guild_id = $1 AND posted_at IS NULL AND failed_at IS NULL GROUP BY channel_id",
        )
        .bind(gid as i64)
        .fetch_all(&state.pool),
        db::onboarding::checkins::get_settings(&state.pool, gid),
        db::donations::settings::get_settings(
            &state.pool,
            gid,
            &state.config.givebutter_donation_url,
            fallback_supporter,
        ),
        db::automod::list_rules(&state.pool, gid),
    );

    let mut map: HashMap<u64, Vec<ChannelUsageBadgeDto>> = HashMap::new();
    let mut push = |cid: u64, key: &str, label: String, tone: &str| {
        map.entry(cid).or_default().push(ChannelUsageBadgeDto {
            key: key.to_string(),
            label,
            tone: tone.to_string(),
        });
    };

    // 1. ResolvedGuildConfig
    if let Some(cid) = gcfg.mod_log_channel_id {
        push(cid, "mod_log", "Mod Log".to_string(), "critical");
    }
    if let Some(cid) = gcfg.flag_alert_channel_id {
        push(cid, "flag_alert", "Flag Alerts".to_string(), "critical");
    }
    if let Some(cid) = gcfg.approval_waiting_room_channel_id {
        push(cid, "waiting_room", "Waiting Room".to_string(), "critical");
    }
    if let Some(cid) = gcfg.welcome_wagon_report_channel_id {
        push(
            cid,
            "welcome_reports",
            "Welcome Reports".to_string(),
            "warning",
        );
    }
    if let Some(cid) = gcfg.welcome_celebration_channel_id {
        push(cid, "graduations", "Graduations".to_string(), "info");
    }
    if let Some(cid) = gcfg.level_up_channel_id {
        push(cid, "level_ups", "Level-Ups".to_string(), "info");
    }
    if let Some(cid) = gcfg.sam_report_channel_id {
        push(cid, "sam_digest", "SAM Digest".to_string(), "info");
    }
    for &cid in gcfg
        .sam_excluded_channel_ids
        .iter()
        .chain(gcfg.sam_excluded_category_ids.iter())
    {
        push(cid, "sam_excluded", "SAM Excluded".to_string(), "info");
    }
    for &cid in gcfg
        .xp_excluded_channel_ids
        .iter()
        .chain(gcfg.xp_excluded_category_ids.iter())
    {
        push(cid, "xp_excluded", "XP Excluded".to_string(), "info");
    }
    for &cid in gcfg
        .busy_exempt_channel_ids
        .iter()
        .chain(gcfg.busy_exempt_category_ids.iter())
    {
        push(cid, "busy_exempt", "Busy Exempt".to_string(), "info");
    }

    // 2. Q&A
    if let Ok(qa) = qa_settings_res {
        if let Some(cid) = qa.default_forum_channel_id.and_then(from_db_id) {
            push(
                cid.get(),
                "qa_default_forum",
                "Q&A Default Forum".to_string(),
                "warning",
            );
        }
        if let Some(cid) = qa.mod_alert_channel_id.and_then(from_db_id) {
            push(
                cid.get(),
                "qa_mod_alerts",
                "Q&A Mod Alerts".to_string(),
                "warning",
            );
        }
        if let Some(cid) = qa.helper_channel_id.and_then(from_db_id) {
            push(cid.get(), "qa_helper", "Q&A Helper".to_string(), "info");
        }
    }
    if let Ok(cats) = qa_cats_res {
        for cat in cats {
            if let Some(cid) = cat.forum_channel_id.and_then(from_db_id) {
                push(
                    cid.get(),
                    "qa_category_forum",
                    format!("Q&A Forum: {}", cat.name),
                    "warning",
                );
            }
        }
    }

    // 3. Suggestions
    if let Ok(sugg) = sugg_res {
        if let Some(cid) = sugg.board_channel_id.and_then(from_db_id) {
            push(
                cid.get(),
                "suggestion_board",
                "Suggestion Board".to_string(),
                "warning",
            );
        }
        if let Some(cid) = sugg.mod_alert_channel_id.and_then(from_db_id) {
            push(
                cid.get(),
                "suggestion_alerts",
                "Suggestion Alerts".to_string(),
                "info",
            );
        }
    }

    // 4. Ask a Mod
    if let Ok(am) = ask_mod_res {
        if let Some(cid) = am.parent_channel_id.and_then(from_db_id) {
            push(cid.get(), "ask_mod", "Ask a Mod".to_string(), "critical");
        }
        if let Some(cid) = am.staff_alert_channel_id.and_then(from_db_id) {
            push(
                cid.get(),
                "ask_mod_alerts",
                "Ask a Mod Alerts".to_string(),
                "warning",
            );
        }
    }

    // 5. Goose Watch
    if let Ok(goose) = goose_res
        && let Some(cid) = goose.channel_id.and_then(from_db_id)
    {
        push(cid.get(), "goose_watch", "Goose Watch".to_string(), "info");
    }

    // 6. Announcements & Pending Scheduled Posts
    if let Ok(ann) = ann_settings_res
        && let Some(cid) = ann.birthday_channel_id.and_then(from_db_id)
    {
        push(cid.get(), "birthdays", "Birthdays".to_string(), "info");
    }
    if let Ok(rows) = pending_sched_res {
        for (raw_cid, count) in rows {
            if count > 0
                && let Some(cid) = from_db_id(raw_cid)
            {
                push(
                    cid.get(),
                    "scheduled_posts",
                    format!("Scheduled Posts ({count})"),
                    "warning",
                );
            }
        }
    }

    // 7. Onboarding Check-ins
    if let Ok(ck) = checkin_res
        && let Some(cid) = ck.falling_off_channel_id.and_then(from_db_id)
    {
        push(
            cid.get(),
            "falling_off_alerts",
            "Falling-Off Alerts".to_string(),
            "info",
        );
    }

    // 8. Donations
    if let Ok(don) = donations_res
        && let Some(cid) = don.alert_channel_id.and_then(from_db_id)
    {
        push(
            cid.get(),
            "donation_alerts",
            "Donation Alerts".to_string(),
            "warning",
        );
    }

    // 9. Automod Exempt Rules
    if let Ok(rules) = automod_rules_res {
        let mut counts: HashMap<u64, usize> = HashMap::new();
        for rule in rules {
            for cid in rule.parsed_exempt_channels() {
                *counts.entry(cid).or_insert(0) += 1;
            }
        }
        for (cid, count) in counts {
            push(
                cid,
                "automod_exempt",
                format!("Automod Exempt ({count})"),
                "info",
            );
        }
    }

    // 10. Discord Guild System Refs
    if let Some(sys) = system_refs {
        if let Some(cid) = sys.rules_channel_id {
            push(
                cid,
                "discord_rules",
                "Discord Rules".to_string(),
                "critical",
            );
        }
        if let Some(cid) = sys.public_updates_channel_id {
            push(
                cid,
                "discord_public_updates",
                "Community Updates".to_string(),
                "critical",
            );
        }
        if let Some(cid) = sys.system_channel_id {
            push(cid, "discord_system", "System Messages".to_string(), "info");
        }
        if let Some(cid) = sys.afk_channel_id {
            push(cid, "discord_afk", "AFK Voice".to_string(), "info");
        }
        if let Some(cid) = sys.widget_channel_id {
            push(cid, "discord_widget", "Server Widget".to_string(), "info");
        }
    }

    map
}

struct LiveStudioGuildContext {
    handle: crate::state::DiscordHandle,
    guild_id: GuildId,
    guild_name: String,
    guild_owner_id: UserId,
    premium_tier: PremiumTier,
    has_community: bool,
    has_news_feature: bool,
    guild_max_bitrate: u32,
    hidden_channel_count: usize,
    system_refs: GuildSystemChannelRefs,
    emojis: Vec<StudioEmojiDto>,
    roles_map: HashMap<RoleId, serenity::model::guild::Role>,
    everyone_role_id: RoleId,
    everyone_perms: Permissions,
    bot_uid: UserId,
    bot_role_ids: Vec<RoleId>,
    bot_has_member: bool,
    bot_guild_perms: Permissions,
    bot_is_admin: bool,
    bot_can_manage_channels: bool,
    bot_can_manage_roles: bool,
    actor_is_local_bypass: bool,
    actor_is_bot_owner: bool,
    actor_is_guild_owner: bool,
    actor_uid: Option<UserId>,
    actor_role_ids: Option<Vec<RoleId>>,
    actor_guild_perms: Option<Permissions>,
    channels: HashMap<ChannelId, GuildChannel>,
    /// True child count per category across ALL live guild channels (including hidden channels)
    /// so Discord's 50-channel-per-category limit is enforced accurately without leaking hidden items.
    category_child_counts: HashMap<ChannelId, usize>,
}

impl LiveStudioGuildContext {
    fn bot_perms_in(&self, ch: &GuildChannel) -> Permissions {
        if self.bot_is_admin {
            return Permissions::all();
        }
        if !self.bot_has_member {
            return Permissions::empty();
        }
        compute_live_member_channel_perms(
            self.guild_owner_id,
            self.everyone_role_id,
            self.everyone_perms,
            &self.roles_map,
            self.bot_uid,
            &self.bot_role_ids,
            &ch.permission_overwrites,
        )
    }

    fn actor_perms_in(&self, ch: &GuildChannel) -> Option<Permissions> {
        if self.actor_is_local_bypass || self.actor_is_bot_owner || self.actor_is_guild_owner {
            return Some(Permissions::all());
        }
        let uid = self.actor_uid?;
        let roles = self.actor_role_ids.as_deref()?;
        Some(compute_live_member_channel_perms(
            self.guild_owner_id,
            self.everyone_role_id,
            self.everyone_perms,
            &self.roles_map,
            uid,
            roles,
            &ch.permission_overwrites,
        ))
    }

    fn bot_can_manage_channel(&self, ch: &GuildChannel) -> bool {
        if self.bot_is_admin {
            return true;
        }
        let perms = self.bot_perms_in(ch);
        perms.administrator()
            || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS)
    }

    fn bot_can_sync_overwrites(
        &self,
        ch: &GuildChannel,
        target_overwrites: &[PermissionOverwrite],
    ) -> bool {
        if self.bot_is_admin {
            return true;
        }
        let perms = self.bot_perms_in(ch);
        if perms.administrator() {
            return true;
        }
        let required_bits =
            compute_overwrite_diff_bits(&ch.permission_overwrites, target_overwrites);
        perms.contains(
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS | Permissions::MANAGE_ROLES,
        ) && perms.contains(required_bits)
    }

    fn bot_can_create_with_overwrites(
        &self,
        parent: Option<&GuildChannel>,
        overwrites: &[PermissionOverwrite],
    ) -> bool {
        if self.bot_is_admin {
            return true;
        }
        let required_bits = compute_overwrite_diff_bits(&[], overwrites);
        match parent {
            Some(p) => {
                let perms = self.bot_perms_in(p);
                perms.administrator()
                    || (perms.contains(
                        Permissions::VIEW_CHANNEL
                            | Permissions::MANAGE_CHANNELS
                            | Permissions::MANAGE_ROLES,
                    ) && perms.contains(required_bits))
            }
            None => {
                self.bot_can_manage_channels
                    && self.bot_can_manage_roles
                    && self.bot_guild_perms.contains(required_bits)
            }
        }
    }

    fn category_child_count(&self, category_id: ChannelId) -> usize {
        self.category_child_counts
            .get(&category_id)
            .copied()
            .unwrap_or(0)
    }

    fn verify_actor_access(
        &self,
        channel: Option<&GuildChannel>,
        require_manage_roles: bool,
        required_overwrite_bits: Permissions,
    ) -> Result<(), ApiError> {
        let ch_perms = channel.and_then(|ch| self.actor_perms_in(ch));
        evaluate_channel_studio_actor_access(
            self.actor_is_local_bypass,
            self.actor_is_bot_owner,
            self.actor_is_guild_owner,
            self.actor_guild_perms,
            ch_perms,
            require_manage_roles,
            required_overwrite_bits,
        )
        .map_err(|msg| ApiError::new(StatusCode::FORBIDDEN, msg))
    }

    fn is_system_protected(&self, channel_id: ChannelId) -> bool {
        self.has_community
            && (self.system_refs.rules_channel_id == Some(channel_id.get())
                || self.system_refs.public_updates_channel_id == Some(channel_id.get()))
    }
}

#[allow(clippy::too_many_arguments)]
fn partition_viewable_channels(
    live_channels: HashMap<ChannelId, GuildChannel>,
    bot_is_admin: bool,
    bot_has_member: bool,
    guild_owner_id: UserId,
    everyone_role_id: RoleId,
    everyone_perms: Permissions,
    roles_map: &HashMap<RoleId, serenity::model::guild::Role>,
    bot_uid: UserId,
    bot_role_ids: &[RoleId],
) -> (HashMap<ChannelId, GuildChannel>, usize) {
    let total_live = live_channels.len();
    if bot_is_admin {
        return (live_channels, 0);
    }
    if !bot_has_member {
        return (HashMap::new(), total_live);
    }
    let mut viewable = HashMap::with_capacity(total_live);
    let mut hidden = 0usize;
    for (cid, ch) in live_channels {
        let perms = compute_live_member_channel_perms(
            guild_owner_id,
            everyone_role_id,
            everyone_perms,
            roles_map,
            bot_uid,
            bot_role_ids,
            &ch.permission_overwrites,
        );
        if perms.administrator() || perms.contains(Permissions::VIEW_CHANNEL) {
            viewable.insert(cid, ch);
        } else {
            hidden += 1;
        }
    }
    (viewable, hidden)
}

#[allow(clippy::too_many_arguments)]
fn partition_actor_viewable_channels(
    bot_viewable: HashMap<ChannelId, GuildChannel>,
    actor_sees_all: bool,
    guild_owner_id: UserId,
    everyone_role_id: RoleId,
    everyone_perms: Permissions,
    roles_map: &HashMap<RoleId, serenity::model::guild::Role>,
    actor_uid: Option<UserId>,
    actor_role_ids: Option<&[RoleId]>,
) -> (HashMap<ChannelId, GuildChannel>, usize) {
    if actor_sees_all {
        return (bot_viewable, 0);
    }
    let (Some(uid), Some(roles)) = (actor_uid, actor_role_ids) else {
        let hidden = bot_viewable.len();
        return (HashMap::new(), hidden);
    };
    let mut visible = HashMap::with_capacity(bot_viewable.len());
    let mut hidden = 0usize;
    for (cid, ch) in bot_viewable {
        let perms = compute_live_member_channel_perms(
            guild_owner_id,
            everyone_role_id,
            everyone_perms,
            roles_map,
            uid,
            roles,
            &ch.permission_overwrites,
        );
        if perms.administrator() || perms.contains(Permissions::VIEW_CHANNEL) {
            visible.insert(cid, ch);
        } else {
            hidden += 1;
        }
    }
    (visible, hidden)
}

fn audit_actor_uid(actor: &StaffSession) -> u64 {
    actor.user_id.parse::<u64>().unwrap_or(0)
}

fn percent_encode_audit_reason(reason: &str) -> String {
    let mut out = String::with_capacity(reason.len());
    for byte in reason.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

async fn edit_guild_channel_positions_with_reason(
    http: &serenity::http::Http,
    guild_id: GuildId,
    patches: &[DiscordChannelPositionPatch],
    audit_reason: &str,
) -> Result<(), ApiError> {
    let clamped = crate::bot::automod::clamp_discord_audit_reason(audit_reason, 512);
    let body = serde_json::to_vec(patches).map_err(|err| {
        warn!(guild_id = guild_id.get(), error = %err, "Failed to serialize channel position patches");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to encode channel position update payload.",
        )
    })?;
    let mut req = serenity::http::Request::new(
        serenity::http::Route::GuildChannels { guild_id },
        serenity::http::LightMethod::Patch,
    )
    .body(Some(body));
    if !clamped.is_empty() {
        let encoded = percent_encode_audit_reason(&clamped);
        if let Ok(val) = reqwest::header::HeaderValue::try_from(encoded) {
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert("X-Audit-Log-Reason", val);
            req = req.headers(Some(headers));
        }
    }
    http.request(req).await.map(|_| ()).map_err(|err| {
        warn!(
            guild_id = guild_id.get(),
            error = %err,
            "Discord rejected edit_guild_channel_positions"
        );
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected saving the new channel order. Check bot permissions and try again.",
        )
    })
}

/// Loads live Discord channels, roles, bot member, and actor member (with safe cache fallback for
/// read-only snapshots, and strict live fail-closed semantics on mutating routes) and extracts
/// lightweight guild metadata, dropping the Serenity `DashMap` read guard immediately before returning.
async fn load_live_studio_context(
    state: &AppState,
    gid: u64,
    actor: &StaffSession,
    require_live_auth: bool,
) -> Result<Option<LiveStudioGuildContext>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Ok(None);
    };
    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;

    let is_local_bypass =
        actor.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid_u64 = parse_actor_uid(actor);
    let actor_is_bot_owner =
        actor_uid_u64.is_some_and(|uid| state.config.bot_owner_ids.contains(&uid));
    let actor_uid = actor_uid_u64.map(UserId::new);

    let (live_channels_res, live_roles_res, live_bot_member_res, live_actor_member_res) = tokio::join!(
        guild_id.channels(&handle.http),
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        async {
            if is_local_bypass || actor_is_bot_owner {
                return None;
            }
            match actor_uid {
                Some(uid) => Some(guild_id.member(&handle.http, uid).await),
                None => None,
            }
        },
    );
    let live_channels_opt: Option<HashMap<ChannelId, GuildChannel>> = match live_channels_res {
        Ok(extract_map) => Some(
            extract_map
                .into_iter()
                .filter(|ch| is_studio_guild_channel_kind(ch.base.kind))
                .map(|ch| (ch.id, ch))
                .collect(),
        ),
        Err(err) => {
            if require_live_auth {
                warn!(guild_id = gid, error = %err, "Failed to fetch live guild channels for Channel Studio mutation");
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not load live channels from Discord. Please try again.",
                ));
            }
            None
        }
    };
    let live_roles_opt: Option<HashMap<RoleId, serenity::model::guild::Role>> = match live_roles_res
    {
        Ok(roles) => Some(roles.into_iter().map(|r| (r.id, r)).collect()),
        Err(err) => {
            if require_live_auth {
                warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles for Channel Studio mutation");
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not load live roles from Discord. Please try again.",
                ));
            }
            None
        }
    };
    let live_bot_member = live_bot_member_res.ok();

    // Clone all required guild metadata and immediately drop the DashMap read guard.
    let cached = handle.cache.guild(guild_id).map(|guild| {
        let features: Vec<String> = guild.features.iter().map(ToString::to_string).collect();
        let system_refs = GuildSystemChannelRefs {
            rules_channel_id: guild.rules_channel_id.map(|c| c.get()),
            public_updates_channel_id: guild.public_updates_channel_id.map(|c| c.get()),
            system_channel_id: guild.system_channel_id.map(|c| c.get()),
            afk_channel_id: guild.afk_metadata.as_ref().map(|a| a.afk_channel_id.get()),
            widget_channel_id: guild.widget_channel_id.map(|c| c.get()),
        };
        let mut emojis: Vec<StudioEmojiDto> = guild
            .emojis
            .iter()
            .filter(|e| e.available())
            .map(|e| StudioEmojiDto {
                id: e.id.get().to_string(),
                name: e.name.to_string(),
                animated: e.animated(),
            })
            .collect();
        emojis.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });

        let roles_map: HashMap<RoleId, serenity::model::guild::Role> = match live_roles_opt {
            Some(live_map) => live_map,
            None => guild.roles.iter().map(|r| (r.id, r.clone())).collect(),
        };

        let cached_bot_member = guild.members.get(&bot_uid);
        let has_cached_bot_member = cached_bot_member.is_some();
        let cached_bot_roles: Vec<RoleId> = cached_bot_member
            .map(|m| m.roles.iter().copied().collect())
            .unwrap_or_default();

        let cached_actor_role_ids: Option<Vec<RoleId>> = actor_uid
            .and_then(|uid| guild.members.get(&uid))
            .map(|m| m.roles.iter().copied().collect());

        let fallback_channels: HashMap<ChannelId, GuildChannel> = if live_channels_opt.is_none() {
            guild
                .viewable_channels
                .iter()
                .filter(|ch| is_studio_guild_channel_kind(ch.base.kind))
                .map(|ch| (ch.id, ch.clone()))
                .collect()
        } else {
            HashMap::new()
        };

        (
            guild.name.to_string(),
            guild.owner_id,
            guild.premium_tier,
            features,
            guild.obfuscated_channels.len(),
            system_refs,
            emojis,
            roles_map,
            has_cached_bot_member,
            cached_bot_roles,
            cached_actor_role_ids,
            fallback_channels,
        )
    });

    let Some((
        guild_name,
        guild_owner_id,
        premium_tier,
        features,
        cached_hidden_channel_count,
        system_refs,
        emojis,
        roles_map,
        has_cached_bot_member,
        cached_bot_roles,
        cached_actor_role_ids,
        fallback_channels,
    )) = cached
    else {
        return Ok(None);
    };

    let everyone_role_id = RoleId::new(gid);
    let everyone_perms = roles_map
        .get(&everyone_role_id)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);

    let bot_has_member = live_bot_member.is_some() || has_cached_bot_member;
    let bot_role_ids: Vec<RoleId> = match live_bot_member {
        Some(bm) => bm.roles.iter().copied().collect(),
        None => cached_bot_roles,
    };
    let bot_guild_perms = if bot_has_member {
        compute_live_member_guild_perms(
            guild_owner_id,
            everyone_perms,
            &roles_map,
            bot_uid,
            &bot_role_ids,
        )
    } else {
        Permissions::empty()
    };
    let bot_is_admin = bot_guild_perms.administrator();
    let bot_can_manage_channels =
        bot_is_admin || bot_guild_perms.contains(Permissions::MANAGE_CHANNELS);
    let bot_can_manage_roles = bot_is_admin || bot_guild_perms.contains(Permissions::MANAGE_ROLES);

    // Count true children per category across all live channels BEFORE actor visibility filtering.
    let mut category_child_counts: HashMap<ChannelId, usize> = HashMap::new();
    let count_source = live_channels_opt.as_ref().unwrap_or(&fallback_channels);
    for ch in count_source.values() {
        if ch.base.kind != ChannelType::Category
            && let Some(pid) = ch.parent_id
        {
            *category_child_counts.entry(pid).or_insert(0) += 1;
        }
    }

    let (bot_viewable_channels, bot_hidden_channel_count) = match live_channels_opt {
        Some(all_live) => partition_viewable_channels(
            all_live,
            bot_is_admin,
            bot_has_member,
            guild_owner_id,
            everyone_role_id,
            everyone_perms,
            &roles_map,
            bot_uid,
            &bot_role_ids,
        ),
        None => (fallback_channels, cached_hidden_channel_count),
    };

    let actor_is_guild_owner = actor_uid.is_some_and(|uid| uid == guild_owner_id);
    let actor_is_privileged_owner = is_local_bypass || actor_is_bot_owner || actor_is_guild_owner;
    let actor_role_ids = if actor_is_privileged_owner {
        cached_actor_role_ids
    } else {
        match live_actor_member_res {
            Some(Ok(m)) => Some(m.roles.iter().copied().collect()),
            Some(Err(serenity::Error::Http(ref err)))
                if matches!(
                    err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                    )
                ) =>
            {
                // [STUDIO-05] Member confirmed absent or forbidden in this server — fail closed
                // and never fall back to stale cached roles.
                None
            }
            Some(Err(err)) => {
                if require_live_auth {
                    warn!(
                        guild_id = gid,
                        actor_uid = ?actor_uid,
                        error = %err,
                        "Failed to fetch live acting member for Channel Studio mutation"
                    );
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Could not verify your live Discord permissions right now. Please try again.",
                    ));
                }
                cached_actor_role_ids
            }
            None => None,
        }
    };
    let actor_guild_perms = match (actor_uid, actor_role_ids.as_deref()) {
        (Some(uid), Some(roles)) => Some(compute_live_member_guild_perms(
            guild_owner_id,
            everyone_perms,
            &roles_map,
            uid,
            roles,
        )),
        _ => None,
    };

    // [STUDIO-03] Filter visible channels strictly to those the requesting actor can view in
    // Discord unless the actor is Owner, Bot Owner, local bypass, or live Discord Administrator.
    let actor_sees_all = is_local_bypass
        || actor_is_bot_owner
        || actor_is_guild_owner
        || actor_guild_perms.is_some_and(Permissions::administrator);
    let (channels, actor_hidden_channel_count) = partition_actor_viewable_channels(
        bot_viewable_channels,
        actor_sees_all,
        guild_owner_id,
        everyone_role_id,
        everyone_perms,
        &roles_map,
        actor_uid,
        actor_role_ids.as_deref(),
    );
    let hidden_channel_count = bot_hidden_channel_count.saturating_add(actor_hidden_channel_count);

    let has_community = features.iter().any(|f| f == "COMMUNITY");
    let has_news_feature = has_community || features.iter().any(|f| f == "NEWS");
    let guild_max_bitrate = compute_guild_max_bitrate(premium_tier, &features);

    Ok(Some(LiveStudioGuildContext {
        handle,
        guild_id,
        guild_name,
        guild_owner_id,
        premium_tier,
        has_community,
        has_news_feature,
        guild_max_bitrate,
        hidden_channel_count,
        system_refs,
        emojis,
        roles_map,
        everyone_role_id,
        everyone_perms,
        bot_uid,
        bot_role_ids,
        bot_has_member,
        bot_guild_perms,
        bot_is_admin,
        bot_can_manage_channels,
        bot_can_manage_roles,
        actor_is_local_bypass: is_local_bypass,
        actor_is_bot_owner,
        actor_is_guild_owner,
        actor_uid,
        actor_role_ids,
        actor_guild_perms,
        channels,
        category_child_counts,
    }))
}

async fn require_live_studio_context(
    state: &AppState,
    gid: u64,
    actor: &StaffSession,
    offline_action_label: &str,
) -> Result<LiveStudioGuildContext, ApiError> {
    match load_live_studio_context(state, gid, actor, true).await? {
        Some(ctx) => Ok(ctx),
        None => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "Bot is currently offline or guild cache is not ready. Reconnect to Discord before {offline_action_label}."
            ),
        )),
    }
}

fn offline_studio_response(guild_id: Option<u64>) -> ChannelStudioResponse {
    ChannelStudioResponse {
        bot_connected: false,
        guild_id: guild_id.map(|g| g.to_string()),
        guild_name: None,
        premium_tier: 0,
        guild_max_bitrate: 96_000,
        stage_max_bitrate: STAGE_MAX_BITRATE,
        has_community: false,
        has_news_feature: false,
        bot_is_admin: false,
        bot_can_manage_channels: false,
        bot_can_manage_roles: false,
        actor_can_manage_channels: false,
        actor_can_sync_permissions: false,
        hidden_channel_count: 0,
        total_channel_count: 0,
        max_guild_channels: MAX_GUILD_CHANNELS,
        max_category_children: MAX_CATEGORY_CHILDREN,
        guild_emojis: vec![],
        categories: vec![],
        uncategorized: vec![],
    }
}

fn forum_emoji_to_dto(emoji: &ForumEmoji) -> StudioForumEmojiDto {
    match emoji {
        ForumEmoji::Id(id) => StudioForumEmojiDto {
            emoji_id: Some(id.get().to_string()),
            emoji_name: None,
        },
        ForumEmoji::Name(name) => StudioForumEmojiDto {
            emoji_id: None,
            emoji_name: Some(name.to_string()),
        },
        _ => StudioForumEmojiDto {
            emoji_id: None,
            emoji_name: None,
        },
    }
}

fn validated_forum_emoji_to_serenity(emoji: &ValidatedForumEmoji) -> Option<ForumEmoji> {
    if let Some(id) = emoji.emoji_id {
        Some(ForumEmoji::Id(EmojiId::new(id)))
    } else {
        emoji
            .emoji_name
            .as_deref()
            .map(|name| ForumEmoji::Name(FixedString::from_str_trunc(name)))
    }
}

fn build_studio_channel_dto(
    ch: &GuildChannel,
    ctx: &LiveStudioGuildContext,
    locks_by_channel: &HashMap<u64, StudioChannelLockDto>,
    usages_by_channel: &HashMap<u64, Vec<ChannelUsageBadgeDto>>,
) -> StudioChannelDto {
    let parent_ch = ch.parent_id.and_then(|pid| ctx.channels.get(&pid));
    let parent_name = parent_ch.map(|p| p.base.name.to_string());
    let sync_status = compute_channel_sync_status(
        ch.base.kind,
        ch.parent_id,
        &ch.permission_overwrites,
        parent_ch.map(|p| p.permission_overwrites.as_slice()),
    )
    .to_string();

    let mut role_overwrite_count = 0usize;
    let mut member_overwrite_count = 0usize;
    for ow in &ch.permission_overwrites {
        match ow.kind {
            PermissionOverwriteType::Role(_) => role_overwrite_count += 1,
            PermissionOverwriteType::Member(_) => member_overwrite_count += 1,
            _ => {}
        }
    }

    let bot_can_manage = ctx.bot_can_manage_channel(ch);
    let parent_ows: &[PermissionOverwrite] = parent_ch
        .map(|p| p.permission_overwrites.as_slice())
        .unwrap_or(&[]);
    let bot_can_sync_permissions =
        parent_ch.is_some() && ctx.bot_can_sync_overwrites(ch, parent_ows);

    let actor_can_manage = ctx
        .verify_actor_access(Some(ch), false, Permissions::empty())
        .is_ok();
    let sync_diff_bits = compute_overwrite_diff_bits(&ch.permission_overwrites, parent_ows);
    let actor_can_sync_permissions = parent_ch.is_some()
        && ctx
            .verify_actor_access(Some(ch), true, sync_diff_bits)
            .is_ok();

    let available_tags: Vec<StudioForumTagDto> = ch
        .available_tags
        .iter()
        .map(|tag| {
            let (emoji_id, emoji_name) = match tag.emoji.as_ref() {
                Some(ForumEmoji::Id(id)) => (Some(id.get().to_string()), None),
                Some(ForumEmoji::Name(name)) => (None, Some(name.to_string())),
                _ => (None, None),
            };
            StudioForumTagDto {
                id: Some(tag.id.get().to_string()),
                name: tag.name.to_string(),
                moderated: tag.moderated,
                emoji_id,
                emoji_name,
            }
        })
        .collect();

    StudioChannelDto {
        id: ch.id.get().to_string(),
        name: ch.base.name.to_string(),
        kind: channel_kind_label(ch.base.kind).to_string(),
        parent_id: ch.parent_id.map(|p| p.get().to_string()),
        parent_name,
        position: ch.position,
        topic: ch.topic.as_ref().map(ToString::to_string),
        nsfw: ch.nsfw,
        rate_limit_per_user: ch.base.rate_limit_per_user.map(|n| n.get()).unwrap_or(0),
        default_auto_archive_duration: ch.default_auto_archive_duration.map(|d| d.0),
        default_thread_rate_limit_per_user: ch.default_thread_rate_limit_per_user.map(|n| n.get()),
        bitrate: ch.bitrate.map(|b| b.get()),
        user_limit: ch.user_limit.map(|u| u.get()),
        rtc_region: ch.rtc_region.as_ref().map(ToString::to_string),
        video_quality_mode: ch.video_quality_mode.map(|v| v.0),
        available_tags,
        default_sort_order: ch.default_sort_order.map(|s| s.0),
        default_forum_layout: ch.default_forum_layout.map(|l| l.0),
        default_reaction_emoji: ch.default_reaction_emoji.as_ref().map(forum_emoji_to_dto),
        require_tag: ch.flags.contains(ChannelFlags::REQUIRE_TAG),
        flags: ch.flags.bits(),
        overwrite_count: ch.permission_overwrites.as_slice().len(),
        role_overwrite_count,
        member_overwrite_count,
        sync_status,
        bot_can_manage,
        bot_can_sync_permissions,
        actor_can_manage,
        actor_can_sync_permissions,
        is_discord_system_protected: ctx.is_system_protected(ch.id),
        lock_status: locks_by_channel.get(&ch.id.get()).cloned(),
        usages: usages_by_channel
            .get(&ch.id.get())
            .cloned()
            .unwrap_or_default(),
    }
}

/// `GET /api/channels/studio`
pub async fn get_channels_studio(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ChannelStudioResponse>, ApiError> {
    let Some(gid) = actor.guild_id_u64 else {
        return Ok(Json(offline_studio_response(None)));
    };

    let Some(ctx) = load_live_studio_context(&state, gid, &actor, false).await? else {
        return Ok(Json(offline_studio_response(Some(gid))));
    };

    let (locks_res, usages_by_channel) = tokio::join!(
        db::channel_locks::list_locked_channels(&state.pool, gid),
        collect_guild_channel_usages(&state, gid, Some(&ctx.system_refs)),
    );

    let mut locks_by_channel: HashMap<u64, StudioChannelLockDto> = HashMap::new();
    if let Ok(lock_rows) = locks_res {
        for row in lock_rows {
            if !row.is_thread
                && let Some(cid) = from_db_id(row.channel_id)
            {
                locks_by_channel.insert(
                    cid.get(),
                    StudioChannelLockDto {
                        locked_by: from_db_id(row.locked_by)
                            .map(|u| u.get().to_string())
                            .unwrap_or_else(|| "0".to_string()),
                        locked_at: row.locked_at,
                        unlock_at: row.unlock_at,
                        role_count: row.role_count,
                    },
                );
            }
        }
    }

    let actor_can_manage_channels = ctx
        .verify_actor_access(None, false, Permissions::empty())
        .is_ok();
    let actor_can_sync_permissions = ctx
        .verify_actor_access(None, true, Permissions::empty())
        .is_ok();

    let mut raw_categories: Vec<&GuildChannel> = ctx
        .channels
        .values()
        .filter(|ch| ch.base.kind == ChannelType::Category)
        .collect();
    raw_categories.sort_by_key(|c| (c.position, c.id.get()));

    let category_ids: HashSet<ChannelId> = raw_categories.iter().map(|c| c.id).collect();
    let mut children_by_cat: HashMap<ChannelId, Vec<&GuildChannel>> = HashMap::new();
    let mut raw_uncategorized: Vec<&GuildChannel> = Vec::new();

    for ch in ctx.channels.values() {
        if ch.base.kind == ChannelType::Category {
            continue;
        }
        if let Some(pid) = ch.parent_id
            && category_ids.contains(&pid)
        {
            children_by_cat.entry(pid).or_default().push(ch);
        } else {
            raw_uncategorized.push(ch);
        }
    }

    raw_uncategorized.sort_by_key(|ch| {
        (
            studio_channel_sort_group(ch.base.kind),
            ch.position,
            ch.id.get(),
        )
    });
    let uncategorized: Vec<StudioChannelDto> = raw_uncategorized
        .into_iter()
        .map(|ch| build_studio_channel_dto(ch, &ctx, &locks_by_channel, &usages_by_channel))
        .collect();

    let mut categories = Vec::with_capacity(raw_categories.len());
    for cat in raw_categories {
        let mut children = children_by_cat.remove(&cat.id).unwrap_or_default();
        children.sort_by_key(|ch| {
            (
                studio_channel_sort_group(ch.base.kind),
                ch.position,
                ch.id.get(),
            )
        });
        let child_dtos: Vec<StudioChannelDto> = children
            .into_iter()
            .map(|ch| build_studio_channel_dto(ch, &ctx, &locks_by_channel, &usages_by_channel))
            .collect();
        categories.push(StudioCategoryGroupDto {
            category: build_studio_channel_dto(cat, &ctx, &locks_by_channel, &usages_by_channel),
            channels: child_dtos,
        });
    }

    let total_channel_count = ctx.channels.len() + ctx.hidden_channel_count;

    Ok(Json(ChannelStudioResponse {
        bot_connected: true,
        guild_id: Some(gid.to_string()),
        guild_name: Some(ctx.guild_name),
        premium_tier: premium_tier_u8(ctx.premium_tier),
        guild_max_bitrate: ctx.guild_max_bitrate,
        stage_max_bitrate: STAGE_MAX_BITRATE,
        has_community: ctx.has_community,
        has_news_feature: ctx.has_news_feature,
        bot_is_admin: ctx.bot_is_admin,
        bot_can_manage_channels: ctx.bot_can_manage_channels,
        bot_can_manage_roles: ctx.bot_can_manage_roles,
        actor_can_manage_channels,
        actor_can_sync_permissions,
        hidden_channel_count: ctx.hidden_channel_count,
        total_channel_count,
        max_guild_channels: MAX_GUILD_CHANNELS,
        max_category_children: MAX_CATEGORY_CHILDREN,
        guild_emojis: ctx.emojis,
        categories,
        uncategorized,
    }))
}

/// `POST /api/channels`
pub async fn create_channel_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateChannelRequest>,
) -> Result<Json<CreateChannelResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let validated = validate_create_channel(&payload, None)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let ctx = require_live_studio_context(&state, gid, &actor, "creating a channel").await?;

    // Re-check guild-specific voice bitrate cap and guild channel limit.
    if validated.kind == ChannelType::Voice
        && let Some(bitrate) = validated.bitrate
        && bitrate > ctx.guild_max_bitrate
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "Voice bitrate exceeds this server's limit of {} kbps.",
                ctx.guild_max_bitrate / 1000
            ),
        ));
    }

    if ctx.channels.len() + ctx.hidden_channel_count >= MAX_GUILD_CHANNELS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "This server has reached Discord's limit of 500 channels.",
        ));
    }

    // Community feature gate for Announcement, Forum, and Stage channels.
    match validated.kind {
        ChannelType::News if !ctx.has_news_feature => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Announcement channels require Community Server (or News) enabled in Discord.",
            ));
        }
        ChannelType::Forum | ChannelType::Stage if !ctx.has_community => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Forum and Stage channels require Community Server enabled in Discord.",
            ));
        }
        _ => {}
    }

    let parent_ch = if let Some(pid) = validated.parent_id {
        let cid = ChannelId::new(pid);
        let parent = ctx.channels.get(&cid).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Selected parent category was not found in this Discord server.",
            )
        })?;
        if parent.base.kind != ChannelType::Category {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Parent channel must be a Category.",
            ));
        }
        let child_count = ctx.category_child_count(cid);
        if child_count >= MAX_CATEGORY_CHILDREN {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "This category already has Discord's maximum of 50 channels.",
            ));
        }
        Some(parent)
    } else {
        None
    };

    let sync_overwrites: Vec<PermissionOverwrite> = if validated.sync_with_category {
        parent_ch
            .map(|p| p.permission_overwrites.to_vec())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let required_bits = compute_overwrite_diff_bits(&[], &sync_overwrites);

    ctx.verify_actor_access(parent_ch, validated.sync_with_category, required_bits)?;

    if let Some(parent) = parent_ch {
        if !ctx.bot_can_manage_channel(parent) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "The bot needs View Channel and Manage Channels in category '{}' to create channels inside it.",
                    parent.base.name
                ),
            ));
        }
    } else if !ctx.bot_can_manage_channels {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Channels permission in Discord to create channels.",
        ));
    }
    if validated.sync_with_category
        && !ctx.bot_can_create_with_overwrites(parent_ch, &sync_overwrites)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs Manage Roles and all permissions present in the category overwrites to sync permissions on create.",
        ));
    }

    if validated.kind == ChannelType::Forum {
        validate_guild_forum_emoji_ownership(
            &ctx.emojis,
            validated.default_reaction_emoji.as_ref(),
            validated.available_tags.as_deref(),
        )
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Channel created from Staff Dashboard by {}.",
            actor.username
        ),
        512,
    );
    let mut builder = CreateChannel::new(validated.name.clone())
        .kind(validated.kind)
        .audit_log_reason(audit_reason);

    if let Some(pid) = validated.parent_id {
        builder = builder.category(ChannelId::new(pid));
    }
    if let Some(ref topic) = validated.topic {
        builder = builder.topic(topic.clone());
    }
    if let Some(nsfw) = validated.nsfw {
        builder = builder.nsfw(nsfw);
    }
    if let Some(slowmode) = validated.rate_limit_per_user
        && let Some(nz) = NonMaxU16::new(slowmode)
    {
        builder = builder.rate_limit_per_user(nz);
    }
    if let Some(archive) = validated.default_auto_archive_duration {
        let dur = match archive {
            60 => AutoArchiveDuration::OneHour,
            1_440 => AutoArchiveDuration::OneDay,
            4_320 => AutoArchiveDuration::ThreeDays,
            10_080 => AutoArchiveDuration::OneWeek,
            other => AutoArchiveDuration::Unknown(other),
        };
        builder = builder.default_auto_archive_duration(dur);
    }
    if let Some(thread_slow) = validated.default_thread_rate_limit_per_user
        && let Some(nz) = NonMaxU16::new(thread_slow)
    {
        builder = builder.default_thread_rate_limit_per_user(nz);
    }
    if let Some(bitrate) = validated.bitrate {
        builder = builder.bitrate(bitrate);
    }
    if let Some(limit) = validated.user_limit
        && let Some(nz) = NonMaxU16::new(limit)
    {
        builder = builder.user_limit(nz);
    }
    if let Some(ref region) = validated.rtc_region {
        builder = builder.rtc_region(Cow::Owned(region.clone()));
    }
    if let Some(vqm) = validated.video_quality_mode {
        let mode = match vqm {
            1 => VideoQualityMode::Auto,
            2 => VideoQualityMode::Full,
            other => VideoQualityMode::Unknown(other),
        };
        builder = builder.video_quality_mode(mode);
    }
    if let Some(ref tags) = validated.available_tags {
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
    if let Some(sort_order) = validated.default_sort_order {
        let sort = match sort_order {
            0 => SortOrder::LatestActivity,
            1 => SortOrder::CreationDate,
            other => SortOrder::Unknown(other),
        };
        builder = builder.default_sort_order(sort);
    }
    if let Some(layout) = validated.default_forum_layout {
        let fl = match layout {
            0 => ForumLayoutType::NotSet,
            1 => ForumLayoutType::ListView,
            2 => ForumLayoutType::GalleryView,
            other => ForumLayoutType::Unknown(other),
        };
        builder = builder.default_forum_layout(fl);
    }
    if let Some(ref emoji) = validated.default_reaction_emoji
        && let Some(fe) = validated_forum_emoji_to_serenity(emoji)
    {
        builder = builder.default_reaction_emoji(fe);
    }
    if validated.require_tag == Some(true) {
        builder = builder.flags(ChannelFlags::REQUIRE_TAG);
    }
    if validated.sync_with_category && !sync_overwrites.is_empty() {
        builder = builder.permissions(sync_overwrites);
    }

    let created = ctx
        .guild_id
        .create_channel(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Discord rejected create_channel");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected creating this channel. Check bot permissions and server limits.",
            )
        })?;

    let kind_str = channel_kind_label(created.base.kind);
    let target_label = if created.base.kind == ChannelType::Category {
        format!("Category: {}", created.base.name)
    } else {
        format!("#{}", created.base.name)
    };
    let summary = format!("Created {kind_str} channel {target_label}");
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_created",
        None,
        Some(created.id.get()),
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_created moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.created",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            created.id.get(),
            &target_label,
        )
        .details(serde_json::json!({
            "channel_kind": kind_str,
            "parent_id": created.parent_id.map(|p| p.get().to_string()),
            "sync_with_category": validated.sync_with_category,
            "tags_count": validated.available_tags.as_ref().map_or(0, Vec::len),
            "slowmode_seconds": validated.rate_limit_per_user,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        channel_id = created.id.get(),
        kind = kind_str,
        "Created Discord channel from Staff Dashboard"
    );

    Ok(Json(CreateChannelResponse {
        ok: true,
        channel_id: created.id.get().to_string(),
        name: created.base.name.to_string(),
        kind: kind_str.to_string(),
        parent_id: created.parent_id.map(|p| p.get().to_string()),
        synced_with_category: validated.sync_with_category,
    }))
}

/// `PATCH /api/channels/{channel_id}`
pub async fn update_channel_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(channel_id_raw): Path<String>,
    Json(payload): Json<UpdateChannelRequest>,
) -> Result<Json<UpdateChannelResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let channel_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );

    validate_edit_channel(&payload, None, None, None, None)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let ctx = require_live_studio_context(&state, gid, &actor, "editing a channel").await?;

    let ch = ctx.channels.get(&channel_id).ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Channel not found or not viewable.")
    })?;

    ctx.verify_actor_access(Some(ch), false, Permissions::empty())?;
    if !ctx.bot_can_manage_channel(ch) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "The bot needs View Channel and Manage Channels in #{} to edit settings.",
                ch.base.name
            ),
        ));
    }

    validate_edit_channel(
        &payload,
        Some(ch.base.kind),
        Some(ctx.guild_max_bitrate),
        Some(ch.available_tags.as_slice().len()),
        Some(ch.flags.contains(ChannelFlags::REQUIRE_TAG)),
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let mut patch = DiscordChannelEditPayload::default();
    let mut changed_fields: Vec<String> = Vec::new();
    let previous_parent_id = ch.parent_id.map(|p| p.get().to_string());
    let mut new_parent_id_audit = previous_parent_id.clone();

    if let Some(ref name) = payload.name {
        let validated_name =
            validate_channel_name(name).map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
        if validated_name != ch.base.name.as_str() {
            patch.name = Some(validated_name);
            changed_fields.push("name".to_string());
        }
    }

    let mut effective_kind = ch.base.kind;
    if let Some(ref raw_kind) = payload.kind {
        let parsed =
            parse_channel_kind(raw_kind).map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
        if parsed != ch.base.kind {
            if !ctx.has_news_feature {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Converting between Text and Announcement requires Community Server (or News) enabled in Discord.",
                ));
            }
            patch.kind = Some(parsed.0);
            effective_kind = parsed;
            changed_fields.push("kind".to_string());
        }
    }

    match &payload.parent_id {
        PatchField::Missing => {}
        PatchField::Null => {
            if ch.parent_id.is_some() {
                // [STUDIO-04] Moving a channel out of a category into guild root requires guild-wide MANAGE_CHANNELS.
                ctx.verify_actor_access(None, false, Permissions::empty())?;
                if !ctx.bot_can_manage_channels {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "The bot needs guild-wide Manage Channels to move a channel out of a category into uncategorized.",
                    ));
                }
                patch.parent_id = Some(None);
                new_parent_id_audit = None;
                changed_fields.push("parent_id".to_string());
            }
        }
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                if ch.parent_id.is_some() {
                    // [STUDIO-04] Moving a channel out of a category into guild root requires guild-wide MANAGE_CHANNELS.
                    ctx.verify_actor_access(None, false, Permissions::empty())?;
                    if !ctx.bot_can_manage_channels {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            "The bot needs guild-wide Manage Channels to move a channel out of a category into uncategorized.",
                        ));
                    }
                    patch.parent_id = Some(None);
                    new_parent_id_audit = None;
                    changed_fields.push("parent_id".to_string());
                }
            } else {
                let pid = ChannelId::new(
                    parse_snowflake(trimmed)
                        .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?
                        .get(),
                );
                let parent = ctx.channels.get(&pid).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Selected parent category was not found in this Discord server.",
                    )
                })?;
                if parent.base.kind != ChannelType::Category {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Parent channel must be a Category.",
                    ));
                }
                if ch.parent_id != Some(pid) {
                    ctx.verify_actor_access(Some(parent), false, Permissions::empty())?;
                    if !ctx.bot_can_manage_channel(parent) {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            format!(
                                "The bot needs View Channel and Manage Channels in category '{}' to move channels into it.",
                                parent.base.name
                            ),
                        ));
                    }
                    let count = ctx.category_child_count(pid);
                    if count >= MAX_CATEGORY_CHILDREN {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Destination category already has Discord's maximum of 50 channels.",
                        ));
                    }
                    patch.parent_id = Some(Some(pid.get().to_string()));
                    new_parent_id_audit = Some(pid.get().to_string());
                    changed_fields.push("parent_id".to_string());
                }
            }
        }
    }

    let current_topic = ch.topic.as_deref().filter(|s| !s.is_empty());
    match &payload.topic {
        PatchField::Missing => {}
        PatchField::Null => {
            if current_topic.is_some() {
                patch.topic = Some(None);
                changed_fields.push("topic".to_string());
            }
        }
        PatchField::Value(t) => {
            let desired = if t.is_empty() { None } else { Some(t.as_str()) };
            if desired != current_topic {
                patch.topic = Some(desired.map(str::to_string));
                changed_fields.push("topic".to_string());
            }
        }
    }

    if let Some(nsfw) = payload.nsfw
        && nsfw != ch.nsfw
    {
        patch.nsfw = Some(nsfw);
        changed_fields.push("nsfw".to_string());
    }
    if let Some(slowmode) = payload.rate_limit_per_user {
        let current = ch.base.rate_limit_per_user.map(|n| n.get()).unwrap_or(0);
        if slowmode != current {
            patch.rate_limit_per_user = Some(slowmode);
            changed_fields.push("rate_limit_per_user".to_string());
        }
    }
    if let Some(archive) = payload.default_auto_archive_duration
        && ch.default_auto_archive_duration.map(|d| d.0) != Some(archive)
    {
        patch.default_auto_archive_duration = Some(archive);
        changed_fields.push("default_auto_archive_duration".to_string());
    }
    if let Some(thread_slow) = payload.default_thread_rate_limit_per_user {
        let current = ch
            .default_thread_rate_limit_per_user
            .map(|n| n.get())
            .unwrap_or(0);
        if thread_slow != current {
            patch.default_thread_rate_limit_per_user = Some(thread_slow);
            changed_fields.push("default_thread_rate_limit_per_user".to_string());
        }
    }
    if let Some(bitrate) = payload.bitrate
        && ch.bitrate.map(|b| b.get()) != Some(bitrate)
    {
        patch.bitrate = Some(bitrate);
        changed_fields.push("bitrate".to_string());
    }
    if let Some(limit) = payload.user_limit {
        let current = ch.user_limit.map(|u| u.get()).unwrap_or(0);
        if limit != current {
            patch.user_limit = Some(limit);
            changed_fields.push("user_limit".to_string());
        }
    }
    let current_rtc = ch.rtc_region.as_deref().filter(|s| !s.is_empty());
    match &payload.rtc_region {
        PatchField::Missing => {}
        PatchField::Null => {
            if current_rtc.is_some() {
                patch.rtc_region = Some(None);
                changed_fields.push("rtc_region".to_string());
            }
        }
        PatchField::Value(r) => {
            let trimmed = r.trim();
            let desired = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
            if desired != current_rtc {
                patch.rtc_region = Some(desired.map(str::to_string));
                changed_fields.push("rtc_region".to_string());
            }
        }
    }
    if let Some(vqm) = payload.video_quality_mode {
        let current = ch.video_quality_mode.map(|m| m.0).unwrap_or(1);
        if vqm != current {
            patch.video_quality_mode = Some(vqm);
            changed_fields.push("video_quality_mode".to_string());
        }
    }
    let mut tags_count_audit = None;
    if let Some(ref tags) = payload.available_tags {
        let validated_tags = validate_forum_tags(tags, true)
            .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
        validate_guild_forum_emoji_ownership(&ctx.emojis, None, Some(&validated_tags))
            .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
        let existing_tag_ids: HashSet<u64> = ch.available_tags.iter().map(|t| t.id.get()).collect();
        let discord_tags: Vec<DiscordEditForumTag> = validated_tags
            .into_iter()
            .map(|t| DiscordEditForumTag {
                // Only send existing IDs that belong to this channel; omit `id` for new tags.
                id: t
                    .id
                    .filter(|id| existing_tag_ids.contains(id))
                    .map(|id| id.to_string()),
                name: t.name,
                moderated: t.moderated,
                emoji_id: t.emoji_id.map(|id| id.to_string()),
                emoji_name: t.emoji_name,
            })
            .collect();
        let tags_changed = {
            type TagKey<'a> = (
                Option<String>,
                &'a str,
                bool,
                Option<String>,
                Option<&'a str>,
            );
            let current_tags: Vec<TagKey<'_>> = ch
                .available_tags
                .iter()
                .map(|t| {
                    let (eid, ename) = match t.emoji.as_ref() {
                        Some(ForumEmoji::Id(id)) => (Some(id.get().to_string()), None),
                        Some(ForumEmoji::Name(n)) => (None, Some(n.as_str())),
                        _ => (None, None),
                    };
                    (
                        Some(t.id.get().to_string()),
                        t.name.as_str(),
                        t.moderated,
                        eid,
                        ename,
                    )
                })
                .collect();
            let next_tags: Vec<TagKey<'_>> = discord_tags
                .iter()
                .map(|t| {
                    (
                        t.id.clone(),
                        t.name.as_str(),
                        t.moderated,
                        t.emoji_id.clone(),
                        t.emoji_name.as_deref(),
                    )
                })
                .collect();
            next_tags != current_tags
        };
        if tags_changed {
            tags_count_audit = Some(discord_tags.len());
            patch.available_tags = Some(discord_tags);
            changed_fields.push("available_tags".to_string());
        }
    }
    let current_sort_order = ch.default_sort_order.map(|s| s.0);
    match payload.default_sort_order {
        PatchField::Missing => {}
        PatchField::Null => {
            if current_sort_order.is_some() {
                patch.default_sort_order = Some(None);
                changed_fields.push("default_sort_order".to_string());
            }
        }
        PatchField::Value(v) => {
            if current_sort_order != Some(v) {
                patch.default_sort_order = Some(Some(v));
                changed_fields.push("default_sort_order".to_string());
            }
        }
    }
    if let Some(layout) = payload.default_forum_layout {
        let current = ch.default_forum_layout.map(|l| l.0).unwrap_or(0);
        if layout != current {
            patch.default_forum_layout = Some(layout);
            changed_fields.push("default_forum_layout".to_string());
        }
    }
    let current_default_emoji: (Option<u64>, Option<&str>) =
        match ch.default_reaction_emoji.as_ref() {
            Some(ForumEmoji::Id(id)) => (Some(id.get()), None),
            Some(ForumEmoji::Name(n)) => (None, Some(n.as_str())),
            _ => (None, None),
        };
    match &payload.default_reaction_emoji {
        PatchField::Missing => {}
        PatchField::Null => {
            if current_default_emoji != (None, None) {
                patch.default_reaction_emoji = Some(None);
                changed_fields.push("default_reaction_emoji".to_string());
            }
        }
        PatchField::Value(e) => {
            let ve =
                validate_forum_emoji(e).map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
            validate_guild_forum_emoji_ownership(&ctx.emojis, Some(&ve), None)
                .map_err(|m| ApiError::new(StatusCode::BAD_REQUEST, m))?;
            if (ve.emoji_id, ve.emoji_name.as_deref()) != current_default_emoji {
                patch.default_reaction_emoji = Some(Some(DiscordEditForumEmoji {
                    emoji_id: ve.emoji_id.map(|id| id.to_string()),
                    emoji_name: ve.emoji_name,
                }));
                changed_fields.push("default_reaction_emoji".to_string());
            }
        }
    }
    if let Some(require_tag) = payload.require_tag
        && require_tag != ch.flags.contains(ChannelFlags::REQUIRE_TAG)
    {
        let mut bits = ch.flags.bits();
        if require_tag {
            bits |= ChannelFlags::REQUIRE_TAG.bits();
        } else {
            bits &= !ChannelFlags::REQUIRE_TAG.bits();
        }
        patch.flags = Some(bits);
        changed_fields.push("require_tag".to_string());
    }

    if changed_fields.is_empty() {
        return Ok(Json(UpdateChannelResponse {
            ok: true,
            channel_id: channel_id.get().to_string(),
            name: ch.base.name.to_string(),
            kind: channel_kind_label(ch.base.kind).to_string(),
            changed_fields: vec![],
        }));
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Channel settings updated from Staff Dashboard by {}.",
            actor.username
        ),
        512,
    );
    let updated_channel = ctx
        .handle
        .http
        .edit_channel(channel_id.widen(), &patch, Some(&audit_reason))
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                error = %err,
                "Discord rejected edit_channel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected saving these channel settings. Check permissions and field limits.",
            )
        })?;

    let (final_name, final_kind) = match updated_channel.guild() {
        Some(gc) => (gc.base.name.to_string(), gc.base.kind),
        None => (
            patch.name.unwrap_or_else(|| ch.base.name.to_string()),
            effective_kind,
        ),
    };
    let kind_str = channel_kind_label(final_kind);
    let target_label = if final_kind == ChannelType::Category {
        format!("Category: {final_name}")
    } else {
        format!("#{final_name}")
    };
    let summary = format!("Updated {target_label} ({})", changed_fields.join(", "));
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_updated",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_updated moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.updated",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            channel_id.get(),
            &target_label,
        )
        .details(serde_json::json!({
            "channel_kind": kind_str,
            "changed_fields": changed_fields,
            "previous_parent_id": previous_parent_id,
            "parent_id": new_parent_id_audit,
            "tags_count": tags_count_audit,
            "slowmode_seconds": payload.rate_limit_per_user,
        })),
    )
    .await;

    Ok(Json(UpdateChannelResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        name: final_name,
        kind: kind_str.to_string(),
        changed_fields,
    }))
}

/// `PUT /api/channels/positions`
pub async fn update_channel_positions_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateChannelPositionsRequest>,
) -> Result<Json<UpdateChannelPositionsResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let validated = validate_position_updates(&payload.positions)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let ctx = require_live_studio_context(&state, gid, &actor, "reordering channels").await?;

    ctx.verify_actor_access(None, false, Permissions::empty())?;
    if !ctx.bot_can_manage_channels {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs Manage Channels in Discord to reorder channels.",
        ));
    }

    let locked_rows = db::channel_locks::list_locked_channels(&state.pool, gid)
        .await
        .unwrap_or_default();
    let locked_ids: HashSet<u64> = locked_rows
        .into_iter()
        .filter(|r| !r.is_thread)
        .filter_map(|r| from_db_id(r.channel_id).map(|nz| nz.get()))
        .collect();

    // Simulate resulting parent map to enforce Discord's 50-children-per-category cap.
    let mut simulated_parents: HashMap<ChannelId, Option<ChannelId>> = ctx
        .channels
        .iter()
        .map(|(&id, ch)| (id, ch.parent_id))
        .collect();

    let mut discord_patches = Vec::with_capacity(validated.len());
    let mut synced_moves_count = 0usize;

    for item in &validated {
        let cid = ChannelId::new(item.id);
        let ch = ctx.channels.get(&cid).ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!(
                    "Channel `{}` was not found in this Discord server.",
                    item.id
                ),
            )
        })?;

        ctx.verify_actor_access(Some(ch), false, Permissions::empty())?;
        if !ctx.bot_can_manage_channel(ch) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "The bot needs View Channel and Manage Channels in #{} to reorder it.",
                    ch.base.name
                ),
            ));
        }

        if let Some(new_parent_opt) = item.parent_id {
            if ch.base.kind == ChannelType::Category {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Category '{}' cannot be moved inside another category.",
                        ch.base.name
                    ),
                ));
            }
            if let Some(pid_u64) = new_parent_opt {
                let pid = ChannelId::new(pid_u64);
                let parent = ctx.channels.get(&pid).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Destination category was not found in this Discord server.",
                    )
                })?;
                if parent.base.kind != ChannelType::Category {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Destination parent must be a Category.",
                    ));
                }
                if ch.parent_id != Some(pid) {
                    ctx.verify_actor_access(Some(parent), false, Permissions::empty())?;
                    if !ctx.bot_can_manage_channel(parent) {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            format!(
                                "The bot needs View Channel and Manage Channels in category '{}' to move channels into it.",
                                parent.base.name
                            ),
                        ));
                    }
                }
                simulated_parents.insert(cid, Some(pid));

                if item.lock_permissions == Some(true) {
                    if locked_ids.contains(&item.id) {
                        return Err(ApiError::with_code(
                            StatusCode::CONFLICT,
                            "channel_locked",
                            format!(
                                "#{} currently has an active /lock. Unlock it before syncing permissions on move.",
                                ch.base.name
                            ),
                        ));
                    }
                    let req_bits = compute_overwrite_diff_bits(
                        &ch.permission_overwrites,
                        &parent.permission_overwrites,
                    );
                    ctx.verify_actor_access(Some(ch), true, req_bits)?;
                    if !ctx.bot_can_sync_overwrites(ch, &parent.permission_overwrites) {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            format!(
                                "The bot needs Manage Roles and all modified category overwrite permissions in #{} to sync permissions on move.",
                                ch.base.name
                            ),
                        ));
                    }
                    synced_moves_count += 1;
                }
            } else {
                if ch.parent_id.is_some() {
                    // [STUDIO-04] Moving out of a category into guild root requires guild-wide MANAGE_CHANNELS.
                    ctx.verify_actor_access(None, false, Permissions::empty())?;
                }
                simulated_parents.insert(cid, None);
            }
        }

        discord_patches.push(DiscordChannelPositionPatch {
            id: item.id.to_string(),
            position: item.position,
            parent_id: item.parent_id.map(|opt| opt.map(|p| p.to_string())),
            lock_permissions: item.lock_permissions,
        });
    }

    // [STUDIO-16] Seed per-category counts with hidden children (present in full guild channel
    // counts before VIEW_CHANNEL filtering) so Discord's 50-child limit is enforced accurately.
    let mut visible_children_per_cat: HashMap<ChannelId, usize> = HashMap::new();
    for ch in ctx.channels.values() {
        if ch.base.kind != ChannelType::Category
            && let Some(pid) = ch.parent_id
        {
            *visible_children_per_cat.entry(pid).or_insert(0) += 1;
        }
    }
    let mut children_per_cat: HashMap<ChannelId, usize> = ctx
        .category_child_counts
        .iter()
        .map(|(&pid, &total)| {
            let visible = visible_children_per_cat.get(&pid).copied().unwrap_or(0);
            (pid, total.saturating_sub(visible))
        })
        .collect();
    for (&cid, &parent_opt) in &simulated_parents {
        if ctx
            .channels
            .get(&cid)
            .is_some_and(|ch| ch.base.kind != ChannelType::Category)
            && let Some(pid) = parent_opt
        {
            let count = children_per_cat.entry(pid).or_insert(0);
            *count += 1;
            if *count > MAX_CATEGORY_CHILDREN {
                let cat_name = ctx
                    .channels
                    .get(&pid)
                    .map(|c| c.base.name.as_str())
                    .unwrap_or("category");
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Category '{cat_name}' would exceed Discord's maximum of 50 channels."),
                ));
            }
        }
    }

    let audit_reason = format!(
        "Channel order updated from Staff Dashboard by {}.",
        actor.username
    );
    edit_guild_channel_positions_with_reason(
        &ctx.handle.http,
        ctx.guild_id,
        &discord_patches,
        &audit_reason,
    )
    .await?;

    let updated_count = validated.len();
    let summary = format!("Reordered {updated_count} channel(s) / category position(s)");
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_positions_updated",
        None,
        None,
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_positions_updated moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.positions_reordered",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            gid,
            "Channel Structure",
        )
        .details(serde_json::json!({
            "updated_count": updated_count,
            "synced_moves_count": synced_moves_count,
        })),
    )
    .await;

    Ok(Json(UpdateChannelPositionsResponse {
        ok: true,
        updated_count,
    }))
}

/// `POST /api/channels/{channel_id}/sync-permissions`
pub async fn sync_channel_permissions_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(channel_id_raw): Path<String>,
) -> Result<Json<SyncChannelPermissionsResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let channel_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );

    let ctx =
        require_live_studio_context(&state, gid, &actor, "syncing channel permissions").await?;

    let ch = ctx.channels.get(&channel_id).ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Channel not found or not viewable.")
    })?;
    if ch.base.kind == ChannelType::Category {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Categories do not inherit permissions from a parent category.",
        ));
    }
    let parent_id = ch.parent_id.ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "Uncategorized channels have no parent category to sync with.",
        )
    })?;
    let parent = ctx.channels.get(&parent_id).ok_or_else(|| {
        ApiError::new(StatusCode::BAD_REQUEST, "Parent category is not viewable.")
    })?;

    // Active /lock safety guard: never overwrite lock snapshots silently.
    let active_locks = db::channel_locks::get_lock_snapshots(&state.pool, gid, channel_id.get())
        .await
        .map_err(|err| super::internal_db_error("get_lock_snapshots", err))?;
    if !active_locks.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "channel_locked",
            format!(
                "#{} currently has an active /lock. Unlock it first before syncing permissions with its category.",
                ch.base.name
            ),
        ));
    }

    let required_bits =
        compute_overwrite_diff_bits(&ch.permission_overwrites, &parent.permission_overwrites);
    ctx.verify_actor_access(Some(ch), true, required_bits)?;
    if !ctx.bot_can_sync_overwrites(ch, &parent.permission_overwrites) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "The bot needs View Channel, Manage Channels, Manage Roles, and every modified permission from '{}' to sync #{}.",
                parent.base.name, ch.base.name
            ),
        ));
    }

    let parent_overwrites = parent.permission_overwrites.to_vec();
    let overwrite_count = parent_overwrites.len();
    let patch = DiscordChannelEditPayload {
        permission_overwrites: Some(parent_overwrites),
        ..Default::default()
    };
    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Synced channel permissions with category '{}' from Staff Dashboard by {}.",
            parent.base.name, actor.username
        ),
        512,
    );
    ctx.handle
        .http
        .edit_channel(channel_id.widen(), &patch, Some(&audit_reason))
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                error = %err,
                "Discord rejected permission sync edit_channel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected syncing permissions with the parent category. Check bot permissions.",
            )
        })?;

    let target_label = format!("#{}", ch.base.name);
    let summary = format!(
        "Synced permissions for {target_label} with category '{}'",
        parent.base.name
    );
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_permissions_synced",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_permissions_synced moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.permissions_synced",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            channel_id.get(),
            &target_label,
        )
        .details(serde_json::json!({
            "channel_kind": channel_kind_label(ch.base.kind),
            "parent_id": parent_id.get().to_string(),
            "overwrite_count": overwrite_count,
        })),
    )
    .await;

    Ok(Json(SyncChannelPermissionsResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        synced: true,
        overwrite_count,
    }))
}

/// `POST /api/channels/{channel_id}/clone`
pub async fn clone_channel_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(channel_id_raw): Path<String>,
    Json(payload): Json<CloneChannelRequest>,
) -> Result<Json<CloneChannelResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let source_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );

    let custom_name = match payload.name.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(
            validate_channel_name(raw)
                .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?,
        ),
        _ => None,
    };
    let explicit_parent = match &payload.parent_id {
        PatchField::Missing => None,
        PatchField::Null => Some(None),
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(ChannelId::new(
                    parse_snowflake(trimmed)
                        .map_err(|msg| {
                            ApiError::new(
                                StatusCode::BAD_REQUEST,
                                format!("Parent category ID: {msg}"),
                            )
                        })?
                        .get(),
                )))
            }
        }
    };

    let ctx = require_live_studio_context(&state, gid, &actor, "cloning a channel").await?;

    let source = ctx.channels.get(&source_id).ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Channel not found or not viewable.")
    })?;
    if source.base.kind == ChannelType::Category {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Categories cannot be cloned.",
        ));
    }
    if ctx.channels.len() + ctx.hidden_channel_count >= MAX_GUILD_CHANNELS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "This server has reached Discord's limit of 500 channels.",
        ));
    }

    let target_parent_id = match explicit_parent {
        Some(opt) => opt,
        None => source.parent_id,
    };
    let target_parent = if let Some(pid) = target_parent_id {
        let p = ctx.channels.get(&pid).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Destination category was not found in this Discord server.",
            )
        })?;
        if p.base.kind != ChannelType::Category {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Destination parent must be a Category.",
            ));
        }
        let child_count = ctx.category_child_count(pid);
        if child_count >= MAX_CATEGORY_CHILDREN {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Destination category already has Discord's maximum of 50 channels.",
            ));
        }
        Some(p)
    } else {
        None
    };

    if payload.copy_permissions {
        let active_locks = db::channel_locks::get_lock_snapshots(&state.pool, gid, source.id.get())
            .await
            .map_err(|err| super::internal_db_error("get_lock_snapshots", err))?;
        if !active_locks.is_empty() {
            return Err(ApiError::with_code(
                StatusCode::CONFLICT,
                "channel_locked",
                format!(
                    "#{} currently has an active /lock. Unlock it first or clone without copying permissions.",
                    source.base.name
                ),
            ));
        }
    }

    let required_bits = if payload.copy_permissions {
        compute_overwrite_diff_bits(&[], &source.permission_overwrites)
    } else {
        Permissions::empty()
    };
    ctx.verify_actor_access(Some(source), payload.copy_permissions, required_bits)?;
    if let Some(tp) = target_parent {
        ctx.verify_actor_access(Some(tp), payload.copy_permissions, required_bits)?;
        if !ctx.bot_can_manage_channel(tp) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!(
                    "The bot needs View Channel and Manage Channels in category '{}' to clone channels into it.",
                    tp.base.name
                ),
            ));
        }
    } else {
        // [STUDIO-04] Cloning at uncategorized guild root requires guild-wide MANAGE_CHANNELS
        // (and guild-wide MANAGE_ROLES + required overwrite bits when copying permissions).
        ctx.verify_actor_access(None, payload.copy_permissions, required_bits)?;
        if !ctx.bot_can_manage_channels {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "The bot needs Manage Channels in Discord to clone channels into uncategorized.",
            ));
        }
    }
    if payload.copy_permissions
        && !ctx.bot_can_create_with_overwrites(target_parent, &source.permission_overwrites)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs Manage Roles and all permissions present in the source overwrites to copy permissions.",
        ));
    }

    let clone_name = custom_name.unwrap_or_else(|| {
        truncate_chars(
            &format!("{}-copy", source.base.name),
            MAX_CHANNEL_NAME_CHARS,
        )
    });
    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Cloned channel #{} from Staff Dashboard by {}.",
            source.base.name, actor.username
        ),
        512,
    );
    let mut builder = CreateChannel::new(clone_name)
        .kind(source.base.kind)
        .nsfw(source.nsfw)
        .audit_log_reason(audit_reason);

    if let Some(pid) = target_parent_id {
        builder = builder.category(pid);
    }
    if let Some(ref topic) = source.topic
        && matches!(
            source.base.kind,
            ChannelType::Text | ChannelType::News | ChannelType::Forum
        )
    {
        builder = builder.topic(topic.to_string());
    }
    if let Some(slow) = source.base.rate_limit_per_user
        && matches!(
            source.base.kind,
            ChannelType::Text | ChannelType::Forum | ChannelType::Voice | ChannelType::Stage
        )
    {
        builder = builder.rate_limit_per_user(slow);
    }
    if let Some(archive) = source.default_auto_archive_duration
        && matches!(
            source.base.kind,
            ChannelType::Text | ChannelType::News | ChannelType::Forum
        )
    {
        builder = builder.default_auto_archive_duration(archive);
    }
    if let Some(thread_slow) = source.default_thread_rate_limit_per_user
        && matches!(source.base.kind, ChannelType::Text | ChannelType::Forum)
    {
        builder = builder.default_thread_rate_limit_per_user(thread_slow);
    }
    if matches!(source.base.kind, ChannelType::Voice | ChannelType::Stage) {
        if let Some(bitrate) = source.bitrate {
            // [STUDIO-14] Clamp cloned bitrates to the guild's current ceiling (or Stage 64 kbps cap)
            // so cloning legacy channels created under a higher boost tier does not fail with HTTP 400.
            let max_bitrate = if source.base.kind == ChannelType::Stage {
                STAGE_MAX_BITRATE
            } else {
                ctx.guild_max_bitrate
            };
            builder = builder.bitrate(bitrate.get().clamp(MIN_BITRATE, max_bitrate));
        }
        if let Some(limit) = source.user_limit {
            let max_limit = if source.base.kind == ChannelType::Stage {
                STAGE_MAX_USER_LIMIT
            } else {
                VOICE_MAX_USER_LIMIT
            };
            if let Some(nz) = NonMaxU16::new(limit.get().min(max_limit)) {
                builder = builder.user_limit(nz);
            }
        }
        if let Some(ref region) = source.rtc_region {
            builder = builder.rtc_region(Cow::Owned(region.to_string()));
        }
        if let Some(vqm) = source.video_quality_mode {
            builder = builder.video_quality_mode(vqm);
        }
    }
    if source.base.kind == ChannelType::Forum {
        if !source.available_tags.is_empty() {
            let create_tags: Vec<CreateForumTag<'static>> = source
                .available_tags
                .iter()
                .map(|t| {
                    let mut ct = CreateForumTag::new(t.name.to_string()).moderated(t.moderated);
                    match t.emoji.as_ref() {
                        Some(ForumEmoji::Id(id)) => {
                            ct = ct.emoji(ReactionType::Custom {
                                animated: false,
                                id: *id,
                                name: None,
                            });
                        }
                        Some(ForumEmoji::Name(name)) => {
                            ct = ct.emoji(ReactionType::Unicode(FixedString::from_str_trunc(
                                name.as_str(),
                            )));
                        }
                        _ => {}
                    }
                    ct
                })
                .collect();
            builder = builder.available_tags(create_tags);
        }
        if let Some(sort) = source.default_sort_order {
            builder = builder.default_sort_order(sort);
        }
        if let Some(layout) = source.default_forum_layout {
            builder = builder.default_forum_layout(layout);
        }
        if let Some(ref emoji) = source.default_reaction_emoji {
            builder = builder.default_reaction_emoji(emoji.clone());
        }
        if source.flags.contains(ChannelFlags::REQUIRE_TAG) {
            builder = builder.flags(ChannelFlags::REQUIRE_TAG);
        }
    }
    if payload.copy_permissions && !source.permission_overwrites.is_empty() {
        builder = builder.permissions(source.permission_overwrites.to_vec());
    }

    let created = ctx
        .guild_id
        .create_channel(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                source_channel_id = source_id.get(),
                error = %err,
                "Discord rejected clone create_channel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected cloning this channel. Check bot permissions and server limits.",
            )
        })?;

    let kind_str = channel_kind_label(created.base.kind);
    let target_label = format!("#{}", created.base.name);
    let summary = format!("Cloned #{} into {target_label}", source.base.name);
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_cloned",
        None,
        Some(created.id.get()),
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_cloned moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.cloned",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            created.id.get(),
            &target_label,
        )
        .details(serde_json::json!({
            "source_channel_id": source_id.get().to_string(),
            "channel_kind": kind_str,
            "parent_id": created.parent_id.map(|p| p.get().to_string()),
            "copied_permissions": payload.copy_permissions,
        })),
    )
    .await;

    Ok(Json(CloneChannelResponse {
        ok: true,
        channel_id: created.id.get().to_string(),
        source_channel_id: source_id.get().to_string(),
        name: created.base.name.to_string(),
        kind: kind_str.to_string(),
        parent_id: created.parent_id.map(|p| p.get().to_string()),
        copied_permissions: payload.copy_permissions,
    }))
}

#[derive(sqlx::FromRow)]
struct GuildSettingsChannelCleanupRow {
    approval_waiting_room_channel_id: Option<i64>,
    mod_log_channel_id: Option<i64>,
    flag_alert_channel_id: Option<i64>,
    welcome_wagon_report_channel_id: Option<i64>,
    welcome_celebration_channel_id: Option<i64>,
    level_up_channel_id: Option<i64>,
    sam_report_channel_id: Option<i64>,
    sam_excluded_channel_ids: Option<String>,
    sam_excluded_category_ids: Option<String>,
    xp_excluded_channel_ids: Option<String>,
    xp_excluded_category_ids: Option<String>,
    busy_exempt_channel_ids: String,
    busy_exempt_category_ids: String,
    cleared_fields: Option<String>,
}

/// `[CHAOS-07]` Clean up all dangling bot-configuration references to a deleted Discord channel
/// (or category) inside a single transaction so background jobs, alerts, and commands never keep
/// failing with 404 against a deleted channel.
async fn cleanup_deleted_channel_config_refs(
    pool: &PgPool,
    gcfg: &ResolvedGuildConfig,
    guild_id: u64,
    channel_id: u64,
) -> sqlx::Result<(Vec<String>, bool)> {
    let gid_i64 = guild_id as i64;
    let cid_i64 = channel_id as i64;
    let mut cleaned = Vec::new();
    let mut tx = pool.begin().await?;

    let gcfg_refs_channel = gcfg.approval_waiting_room_channel_id == Some(channel_id)
        || gcfg.mod_log_channel_id == Some(channel_id)
        || gcfg.flag_alert_channel_id == Some(channel_id)
        || gcfg.welcome_wagon_report_channel_id == Some(channel_id)
        || gcfg.welcome_celebration_channel_id == Some(channel_id)
        || gcfg.level_up_channel_id == Some(channel_id)
        || gcfg.sam_report_channel_id == Some(channel_id)
        || gcfg.sam_excluded_channel_ids.contains(&channel_id)
        || gcfg.sam_excluded_category_ids.contains(&channel_id)
        || gcfg.xp_excluded_channel_ids.contains(&channel_id)
        || gcfg.xp_excluded_category_ids.contains(&channel_id)
        || gcfg.busy_exempt_channel_ids.contains(&channel_id)
        || gcfg.busy_exempt_category_ids.contains(&channel_id);
    if gcfg_refs_channel {
        sqlx::query(
            "INSERT INTO guild_settings (guild_id) VALUES ($1) ON CONFLICT (guild_id) DO NOTHING",
        )
        .bind(gid_i64)
        .execute(&mut *tx)
        .await?;
    }

    if let Some(mut row) = sqlx::query_as::<_, GuildSettingsChannelCleanupRow>(
        r#"
        SELECT approval_waiting_room_channel_id,
               mod_log_channel_id,
               flag_alert_channel_id,
               welcome_wagon_report_channel_id,
               welcome_celebration_channel_id,
               level_up_channel_id,
               sam_report_channel_id,
               sam_excluded_channel_ids,
               sam_excluded_category_ids,
               xp_excluded_channel_ids,
               xp_excluded_category_ids,
               busy_exempt_channel_ids,
               busy_exempt_category_ids,
               cleared_fields
        FROM guild_settings
        WHERE guild_id = $1
        FOR UPDATE
        "#,
    )
    .bind(gid_i64)
    .fetch_optional(&mut *tx)
    .await?
    {
        let mut cleared_set: BTreeSet<String> = row
            .cleared_fields
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut gs_dirty = false;

        if row.approval_waiting_room_channel_id == Some(cid_i64)
            || gcfg.approval_waiting_room_channel_id == Some(channel_id)
        {
            row.approval_waiting_room_channel_id = None;
            cleared_set.insert("approval_waiting_room_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.approval_waiting_room_channel_id".to_string());
        }
        if row.mod_log_channel_id == Some(cid_i64) || gcfg.mod_log_channel_id == Some(channel_id) {
            row.mod_log_channel_id = None;
            cleared_set.insert("mod_log_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.mod_log_channel_id".to_string());
        }
        if row.flag_alert_channel_id == Some(cid_i64)
            || gcfg.flag_alert_channel_id == Some(channel_id)
        {
            row.flag_alert_channel_id = None;
            cleared_set.insert("flag_alert_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.flag_alert_channel_id".to_string());
        }
        if row.welcome_wagon_report_channel_id == Some(cid_i64)
            || gcfg.welcome_wagon_report_channel_id == Some(channel_id)
        {
            row.welcome_wagon_report_channel_id = None;
            cleared_set.insert("welcome_wagon_report_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.welcome_wagon_report_channel_id".to_string());
        }
        if row.welcome_celebration_channel_id == Some(cid_i64)
            || gcfg.welcome_celebration_channel_id == Some(channel_id)
        {
            row.welcome_celebration_channel_id = None;
            cleared_set.insert("welcome_celebration_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.welcome_celebration_channel_id".to_string());
        }
        if row.level_up_channel_id == Some(cid_i64) || gcfg.level_up_channel_id == Some(channel_id)
        {
            row.level_up_channel_id = None;
            cleared_set.insert("level_up_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.level_up_channel_id".to_string());
        }
        if row.sam_report_channel_id == Some(cid_i64)
            || gcfg.sam_report_channel_id == Some(channel_id)
        {
            row.sam_report_channel_id = None;
            cleared_set.insert("sam_report_channel_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.sam_report_channel_id".to_string());
        }
        if let Some(raw) = row.sam_excluded_channel_ids.as_deref()
            && let Some(updated) = strip_id_from_json_array(raw, channel_id)
        {
            row.sam_excluded_channel_ids = Some(updated);
            gs_dirty = true;
            cleaned.push("guild_settings.sam_excluded_channel_ids".to_string());
        }
        if let Some(raw) = row.sam_excluded_category_ids.as_deref()
            && let Some(updated) = strip_id_from_json_array(raw, channel_id)
        {
            row.sam_excluded_category_ids = Some(updated);
            gs_dirty = true;
            cleaned.push("guild_settings.sam_excluded_category_ids".to_string());
        }
        if let Some(raw) = row.xp_excluded_channel_ids.as_deref()
            && let Some(updated) = strip_id_from_json_array(raw, channel_id)
        {
            row.xp_excluded_channel_ids = Some(updated);
            gs_dirty = true;
            cleaned.push("guild_settings.xp_excluded_channel_ids".to_string());
        }
        if let Some(raw) = row.xp_excluded_category_ids.as_deref()
            && let Some(updated) = strip_id_from_json_array(raw, channel_id)
        {
            row.xp_excluded_category_ids = Some(updated);
            gs_dirty = true;
            cleaned.push("guild_settings.xp_excluded_category_ids".to_string());
        }
        if let Some(updated) = strip_id_from_json_array(&row.busy_exempt_channel_ids, channel_id) {
            row.busy_exempt_channel_ids = updated;
            gs_dirty = true;
            cleaned.push("guild_settings.busy_exempt_channel_ids".to_string());
        }
        if let Some(updated) = strip_id_from_json_array(&row.busy_exempt_category_ids, channel_id) {
            row.busy_exempt_category_ids = updated;
            gs_dirty = true;
            cleaned.push("guild_settings.busy_exempt_category_ids".to_string());
        }

        if gs_dirty {
            let cleared_vec: Vec<String> = cleared_set.into_iter().collect();
            let cleared_json = if cleared_vec.is_empty() {
                None
            } else {
                serde_json::to_string(&cleared_vec).ok()
            };
            sqlx::query(
                r#"
                UPDATE guild_settings
                SET approval_waiting_room_channel_id = $2,
                    mod_log_channel_id = $3,
                    flag_alert_channel_id = $4,
                    welcome_wagon_report_channel_id = $5,
                    welcome_celebration_channel_id = $6,
                    level_up_channel_id = $7,
                    sam_report_channel_id = $8,
                    sam_excluded_channel_ids = $9,
                    sam_excluded_category_ids = $10,
                    xp_excluded_channel_ids = $11,
                    xp_excluded_category_ids = $12,
                    busy_exempt_channel_ids = $13,
                    busy_exempt_category_ids = $14,
                    cleared_fields = $15,
                    updated_at = utc_now_iso()
                WHERE guild_id = $1
                "#,
            )
            .bind(gid_i64)
            .bind(row.approval_waiting_room_channel_id)
            .bind(row.mod_log_channel_id)
            .bind(row.flag_alert_channel_id)
            .bind(row.welcome_wagon_report_channel_id)
            .bind(row.welcome_celebration_channel_id)
            .bind(row.level_up_channel_id)
            .bind(row.sam_report_channel_id)
            .bind(row.sam_excluded_channel_ids)
            .bind(row.sam_excluded_category_ids)
            .bind(row.xp_excluded_channel_ids)
            .bind(row.xp_excluded_category_ids)
            .bind(row.busy_exempt_channel_ids)
            .bind(row.busy_exempt_category_ids)
            .bind(cleared_json)
            .execute(&mut *tx)
            .await?;
        }
    }

    if sqlx::query(
        r#"
        UPDATE qa_settings
        SET default_forum_channel_id = CASE WHEN default_forum_channel_id = $2 THEN NULL ELSE default_forum_channel_id END,
            mod_alert_channel_id = CASE WHEN mod_alert_channel_id = $2 THEN NULL ELSE mod_alert_channel_id END,
            helper_channel_id = CASE WHEN helper_channel_id = $2 THEN NULL ELSE helper_channel_id END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND (default_forum_channel_id = $2 OR mod_alert_channel_id = $2 OR helper_channel_id = $2)
        "#,
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("qa_settings".to_string());
    }

    if sqlx::query(
        "UPDATE qa_categories SET forum_channel_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND forum_channel_id = $2",
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("qa_categories.forum_channel_id".to_string());
    }

    if sqlx::query(
        r#"
        UPDATE suggestion_settings
        SET board_channel_id = CASE WHEN board_channel_id = $2 THEN NULL ELSE board_channel_id END,
            mod_alert_channel_id = CASE WHEN mod_alert_channel_id = $2 THEN NULL ELSE mod_alert_channel_id END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND (board_channel_id = $2 OR mod_alert_channel_id = $2)
        "#,
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("suggestion_settings".to_string());
    }

    if sqlx::query(
        r#"
        UPDATE ask_mod_settings
        SET parent_channel_id = CASE WHEN parent_channel_id = $2 THEN NULL ELSE parent_channel_id END,
            staff_alert_channel_id = CASE WHEN staff_alert_channel_id = $2 THEN NULL ELSE staff_alert_channel_id END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND (parent_channel_id = $2 OR staff_alert_channel_id = $2)
        "#,
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("ask_mod_settings".to_string());
    }

    if sqlx::query(
        "UPDATE goose_settings SET channel_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND channel_id = $2",
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("goose_settings.channel_id".to_string());
    }

    if sqlx::query(
        "UPDATE profile_birthday_settings SET birthday_channel_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND birthday_channel_id = $2",
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("profile_birthday_settings.birthday_channel_id".to_string());
    }

    if sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET failed_at = utc_now_iso(),
            failure_reason = 'Target Discord channel was deleted.',
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND channel_id = $2
          AND posted_at IS NULL
          AND failed_at IS NULL
        "#,
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("scheduled_messages".to_string());
    }

    if sqlx::query(
        "UPDATE onboarding_checkin_settings SET falling_off_channel_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND falling_off_channel_id = $2",
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("onboarding_checkin_settings.falling_off_channel_id".to_string());
    }

    if sqlx::query(
        "UPDATE donation_settings SET alert_channel_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND alert_channel_id = $2",
    )
    .bind(gid_i64)
    .bind(cid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("donation_settings.alert_channel_id".to_string());
    }

    let automod_rows = sqlx::query_as::<_, (i64, String)>(
        "SELECT id, exempt_channel_ids FROM automod_rules WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid_i64)
    .fetch_all(&mut *tx)
    .await?;
    let mut automod_cleaned = false;
    for (rule_id, exempt_raw) in automod_rows {
        if let Some(updated) = strip_id_from_json_array(&exempt_raw, channel_id) {
            sqlx::query(
                "UPDATE automod_rules SET exempt_channel_ids = $2, updated_at = utc_now_iso() WHERE id = $1",
            )
            .bind(rule_id)
            .bind(updated)
            .execute(&mut *tx)
            .await?;
            automod_cleaned = true;
        }
    }
    if automod_cleaned {
        cleaned.push("automod_rules.exempt_channel_ids".to_string());
    }

    let cleaned_lock =
        sqlx::query("DELETE FROM channel_locks WHERE guild_id = $1 AND channel_id = $2")
            .bind(gid_i64)
            .bind(cid_i64)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
    if cleaned_lock {
        cleaned.push("channel_locks".to_string());
    }

    tx.commit().await?;
    Ok((cleaned, cleaned_lock))
}

/// `DELETE /api/channels/{channel_id}?confirm=true&acknowledge_bot_usage=false&reason=...`
pub async fn delete_channel_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(channel_id_raw): Path<String>,
    Query(query): Query<DeleteChannelQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let gid = actor.require_guild_id()?;
    let channel_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );

    if query.confirm != Some(true) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pass confirm=true to confirm permanent channel deletion.",
        ));
    }

    let clean_reason = match query
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if raw.chars().count() > MAX_REASON_CHARS || raw.chars().any(char::is_control) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "Deletion reason must be at most 250 printable characters.",
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };

    let ctx = require_live_studio_context(&state, gid, &actor, "deleting a channel").await?;

    let ch = ctx.channels.get(&channel_id).ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Channel not found or not viewable.")
    })?;

    ctx.verify_actor_access(Some(ch), false, Permissions::empty())?;
    if !ctx.bot_can_manage_channel(ch) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "The bot needs View Channel and Manage Channels in #{} to delete it.",
                ch.base.name
            ),
        ));
    }

    if ctx.is_system_protected(channel_id) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Discord requires Community Rules and Community Updates channels and forbids deleting them.",
        ));
    }

    let usages_map = collect_guild_channel_usages(&state, gid, Some(&ctx.system_refs)).await;
    let linked_usages = usages_map
        .get(&channel_id.get())
        .cloned()
        .unwrap_or_default();
    if !linked_usages.is_empty() && query.acknowledge_bot_usage != Some(true) {
        let body = serde_json::json!({
            "error": "This channel is linked to bot features or server settings. Pass acknowledge_bot_usage=true to confirm deletion.",
            "code": "channel_in_bot_use",
            "usages": linked_usages,
        });
        return Ok((StatusCode::CONFLICT, Json(body)).into_response());
    }

    let step_up_token = extract_step_up_token_from_headers(&headers);
    let target_id = channel_id.get().to_string();
    require_and_consume_step_up_token(
        &state,
        &actor,
        gid,
        db::step_up::StepUpAction::ChannelDelete,
        &target_id,
        step_up_token.as_deref(),
    )
    .await?;

    let orphaned_children_count = if ch.base.kind == ChannelType::Category {
        // [STUDIO-16] Use pre-filter guild-wide child count so hidden children are counted accurately.
        ctx.category_child_count(channel_id)
    } else {
        0
    };

    let raw_audit_reason = match clean_reason.as_deref() {
        Some(r) => format!("Deleted from Staff Dashboard by {}: {r}", actor.username),
        None => format!("Deleted from Staff Dashboard by {}.", actor.username),
    };
    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(&raw_audit_reason, 512);
    ctx.handle
        .http
        .delete_channel(channel_id.widen(), Some(&audit_reason))
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                error = %err,
                "Discord rejected delete_channel"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected deleting this channel. Check bot permissions and Community server settings.",
            )
        })?;

    // [CHAOS-07] Clean up all dangling DB config references & channel_locks snapshots atomically
    // and invalidate the guild config cache so background jobs never target a deleted channel.
    let gcfg = state.guild_config(gid).await;
    let (cleaned_config_refs, cleaned_lock) = match cleanup_deleted_channel_config_refs(
        &state.pool,
        &gcfg,
        gid,
        channel_id.get(),
    )
    .await
    {
        Ok(result) => result,
        Err(err) => {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                error = %err,
                "Failed to clean up dangling DB config references after deleting channel"
            );
            let fallback_lock =
                db::channel_locks::delete_lock_snapshots(&state.pool, gid, channel_id.get())
                    .await
                    .unwrap_or(false);
            (Vec::new(), fallback_lock)
        }
    };
    state.invalidate_guild_config(gid);

    let kind_str = channel_kind_label(ch.base.kind);
    let target_label = if ch.base.kind == ChannelType::Category {
        format!("Category: {}", ch.base.name)
    } else {
        format!("#{}", ch.base.name)
    };
    let summary = if orphaned_children_count > 0 {
        format!(
            "Deleted {target_label} ({orphaned_children_count} child channel(s) moved to uncategorized)"
        )
    } else {
        format!("Deleted {kind_str} channel {target_label}")
    };
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_deleted",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &summary,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record channel_deleted moderation log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Config,
            "channels.deleted",
            &summary,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            channel_id.get(),
            &target_label,
        )
        .details(serde_json::json!({
            "channel_kind": kind_str,
            "orphaned_children_count": orphaned_children_count,
            "cleaned_lock": cleaned_lock,
            "linked_usage_count": linked_usages.len(),
            "cleaned_config_refs": cleaned_config_refs,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        channel_id = channel_id.get(),
        kind = kind_str,
        orphaned_children_count,
        cleaned_lock,
        "Deleted Discord channel from Staff Dashboard"
    );

    Ok(Json(DeleteChannelResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        name: ch.base.name.to_string(),
        kind: kind_str.to_string(),
        orphaned_children_count,
        cleaned_lock,
    })
    .into_response())
}

/// `POST /api/channels/bulk`
pub async fn bulk_update_channels_api(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<BulkChannelUpdateRequest>,
) -> Result<Json<BulkChannelUpdateResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let (channel_ids, action) = validate_bulk_action(&payload)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let ctx =
        require_live_studio_context(&state, gid, &actor, "running a bulk channel action").await?;

    let requires_roles = matches!(
        action,
        ValidatedBulkAction::SyncPermissions
            | ValidatedBulkAction::MoveCategory {
                lock_permissions: true,
                ..
            }
    );
    ctx.verify_actor_access(None, requires_roles, Permissions::empty())?;
    if !ctx.bot_can_manage_channels {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs Manage Channels in Discord to run bulk channel actions.",
        ));
    }

    let locked_rows = db::channel_locks::list_locked_channels(&state.pool, gid)
        .await
        .unwrap_or_default();
    let locked_ids: HashSet<u64> = locked_rows
        .into_iter()
        .filter(|r| !r.is_thread)
        .filter_map(|r| from_db_id(r.channel_id).map(|nz| nz.get()))
        .collect();

    let mut updated: Vec<String> = Vec::new();
    let mut skipped: Vec<BulkChannelSkipDto> = Vec::new();
    let mut failed: Vec<BulkChannelFailureDto> = Vec::new();
    let action_name = payload.action.trim().to_string();

    match action {
        ValidatedBulkAction::MoveCategory {
            parent_id,
            lock_permissions,
        } => {
            let dest_parent = if let Some(pid_u64) = parent_id {
                let pid = ChannelId::new(pid_u64);
                let p = ctx.channels.get(&pid).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Destination category was not found in this Discord server.",
                    )
                })?;
                if p.base.kind != ChannelType::Category {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Destination parent must be a Category.",
                    ));
                }
                ctx.verify_actor_access(Some(p), false, Permissions::empty())?;
                if !ctx.bot_can_manage_channel(p) {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        format!(
                            "The bot needs View Channel and Manage Channels in category '{}' to move channels into it.",
                            p.base.name
                        ),
                    ));
                }
                Some(p)
            } else {
                // [STUDIO-04] Moving channels into uncategorized guild root requires guild-wide MANAGE_CHANNELS.
                ctx.verify_actor_access(None, false, Permissions::empty())?;
                if !ctx.bot_can_manage_channels {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "The bot needs guild-wide Manage Channels to move channels into uncategorized.",
                    ));
                }
                None
            };

            let mut existing_dest_children = dest_parent
                .map(|p| ctx.category_child_count(p.id))
                .unwrap_or(0);
            // [STUDIO-11] Track text/news/forum vs voice/stage target positions separately so
            // Discord's separate per-type ordering buckets are never interleaved or scrambled.
            let mut next_position_by_group: HashMap<u8, u16> = HashMap::new();
            for c in ctx.channels.values() {
                let in_target = match dest_parent {
                    Some(p) => c.parent_id == Some(p.id),
                    None => c.base.kind != ChannelType::Category && c.parent_id.is_none(),
                };
                if in_target {
                    let grp = studio_channel_sort_group(c.base.kind);
                    let entry = next_position_by_group.entry(grp).or_insert(0);
                    *entry = (*entry).max(c.position.saturating_add(1));
                }
            }

            let mut patches: Vec<DiscordChannelPositionPatch> = Vec::new();
            let mut pending_ids: Vec<String> = Vec::new();
            let mut same_cat_syncs: Vec<(ChannelId, String)> = Vec::new();

            for id_u64 in channel_ids {
                let cid = ChannelId::new(id_u64);
                let Some(ch) = ctx.channels.get(&cid) else {
                    skipped.push(BulkChannelSkipDto {
                        channel_id: id_u64.to_string(),
                        name: id_u64.to_string(),
                        reason: "Channel not found or not viewable".to_string(),
                    });
                    continue;
                };
                if ch.base.kind == ChannelType::Category {
                    skipped.push(BulkChannelSkipDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        reason: "Categories cannot be moved inside another category".to_string(),
                    });
                    continue;
                }
                let target_pid = dest_parent.map(|p| p.id);
                let is_same_category = ch.parent_id == target_pid;
                if is_same_category {
                    if !lock_permissions {
                        skipped.push(BulkChannelSkipDto {
                            channel_id: id_u64.to_string(),
                            name: ch.base.name.to_string(),
                            reason: "Already in the target category".to_string(),
                        });
                        continue;
                    }
                    let Some(p) = dest_parent else {
                        skipped.push(BulkChannelSkipDto {
                            channel_id: id_u64.to_string(),
                            name: ch.base.name.to_string(),
                            reason: "Uncategorized channels have no parent category to sync with"
                                .to_string(),
                        });
                        continue;
                    };
                    if compute_channel_sync_status(
                        ch.base.kind,
                        ch.parent_id,
                        &ch.permission_overwrites,
                        Some(&p.permission_overwrites),
                    ) == "synced"
                    {
                        skipped.push(BulkChannelSkipDto {
                            channel_id: id_u64.to_string(),
                            name: ch.base.name.to_string(),
                            reason: "Already in the target category and synced".to_string(),
                        });
                        continue;
                    }
                }
                if lock_permissions && locked_ids.contains(&id_u64) {
                    skipped.push(BulkChannelSkipDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        reason: "Channel has an active /lock".to_string(),
                    });
                    continue;
                }
                if ch.parent_id.is_some()
                    && dest_parent.is_none()
                    && let Err(err) = ctx.verify_actor_access(None, false, Permissions::empty())
                {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: err.message,
                    });
                    continue;
                }
                let req_bits = if lock_permissions {
                    dest_parent
                        .map(|p| {
                            compute_overwrite_diff_bits(
                                &ch.permission_overwrites,
                                &p.permission_overwrites,
                            )
                        })
                        .unwrap_or_else(Permissions::empty)
                } else {
                    Permissions::empty()
                };
                if let Err(err) = ctx.verify_actor_access(Some(ch), lock_permissions, req_bits) {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: err.message,
                    });
                    continue;
                }
                if !ctx.bot_can_manage_channel(ch) {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: "Bot lacks Manage Channels in this channel".to_string(),
                    });
                    continue;
                }
                if lock_permissions
                    && let Some(p) = dest_parent
                    && !ctx.bot_can_sync_overwrites(ch, &p.permission_overwrites)
                {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: "Bot lacks Manage Roles or category allow permissions".to_string(),
                    });
                    continue;
                }

                // [STUDIO-11] For channels already in the target category with `lock_permissions=true`,
                // run an explicit overwrite sync via PATCH /channels/{id} instead of a position move so
                // their order is preserved and Discord guarantees the permission sync.
                if is_same_category {
                    same_cat_syncs.push((cid, ch.base.name.to_string()));
                    continue;
                }

                if target_pid.is_some() {
                    if existing_dest_children >= MAX_CATEGORY_CHILDREN {
                        return Err(ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "Destination category would exceed Discord's maximum of 50 channels.",
                        ));
                    }
                    existing_dest_children += 1;
                }

                let grp = studio_channel_sort_group(ch.base.kind);
                let next_pos_slot = next_position_by_group.entry(grp).or_insert(0);
                let assigned_pos = *next_pos_slot;
                *next_pos_slot = next_pos_slot.saturating_add(1);

                patches.push(DiscordChannelPositionPatch {
                    id: id_u64.to_string(),
                    position: assigned_pos,
                    parent_id: Some(target_pid.map(|p| p.get().to_string())),
                    lock_permissions: if lock_permissions { Some(true) } else { None },
                });
                pending_ids.push(id_u64.to_string());
            }

            if !patches.is_empty() {
                let move_reason = format!(
                    "Bulk channel category move from Staff Dashboard by {}.",
                    actor.username
                );
                edit_guild_channel_positions_with_reason(
                    &ctx.handle.http,
                    ctx.guild_id,
                    &patches,
                    &move_reason,
                )
                .await
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "Discord rejected the bulk category move. Check permissions and try again.",
                    )
                })?;
                updated.extend(pending_ids);
            }

            if !same_cat_syncs.is_empty()
                && let Some(p) = dest_parent
            {
                let sync_reason = crate::bot::automod::clamp_discord_audit_reason(
                    &format!(
                        "Synced channel permissions with category '{}' from Staff Dashboard by {}.",
                        p.base.name, actor.username
                    ),
                    512,
                );
                let sync_patch = DiscordChannelEditPayload {
                    permission_overwrites: Some(p.permission_overwrites.to_vec()),
                    ..Default::default()
                };
                for (sync_calls, (cid, cname)) in same_cat_syncs.into_iter().enumerate() {
                    if sync_calls >= 10 {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    match ctx
                        .handle
                        .http
                        .edit_channel(cid.widen(), &sync_patch, Some(&sync_reason))
                        .await
                    {
                        Ok(_) => updated.push(cid.get().to_string()),
                        Err(err) => {
                            warn!(
                                guild_id = gid,
                                channel_id = cid.get(),
                                error = %err,
                                "Discord rejected same-category permission sync in bulk move"
                            );
                            failed.push(BulkChannelFailureDto {
                                channel_id: cid.get().to_string(),
                                name: cname,
                                error: "Discord rejected syncing permissions with the category."
                                    .to_string(),
                            });
                        }
                    }
                }
            }
        }
        other_action => {
            let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
                &format!(
                    "Bulk channel update ({action_name}) from Staff Dashboard by {}.",
                    actor.username
                ),
                512,
            );
            let mut api_calls = 0usize;

            for id_u64 in channel_ids {
                let cid = ChannelId::new(id_u64);
                let Some(ch) = ctx.channels.get(&cid) else {
                    skipped.push(BulkChannelSkipDto {
                        channel_id: id_u64.to_string(),
                        name: id_u64.to_string(),
                        reason: "Channel not found or not viewable".to_string(),
                    });
                    continue;
                };
                if ch.base.kind == ChannelType::Category {
                    skipped.push(BulkChannelSkipDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        reason: "Not applicable to categories".to_string(),
                    });
                    continue;
                }

                let mut patch = DiscordChannelEditPayload::default();
                let mut need_roles = false;
                let mut req_allow = Permissions::empty();

                match &other_action {
                    ValidatedBulkAction::SyncPermissions => {
                        let Some(pid) = ch.parent_id else {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Channel has no parent category".to_string(),
                            });
                            continue;
                        };
                        let Some(parent) = ctx.channels.get(&pid) else {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Parent category is not viewable".to_string(),
                            });
                            continue;
                        };
                        if locked_ids.contains(&id_u64) {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Channel has an active /lock".to_string(),
                            });
                            continue;
                        }
                        if compute_channel_sync_status(
                            ch.base.kind,
                            ch.parent_id,
                            &ch.permission_overwrites,
                            Some(&parent.permission_overwrites),
                        ) == "synced"
                        {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Already synced with category".to_string(),
                            });
                            continue;
                        }
                        need_roles = true;
                        req_allow = compute_overwrite_diff_bits(
                            &ch.permission_overwrites,
                            &parent.permission_overwrites,
                        );
                        if !ctx.bot_can_sync_overwrites(ch, &parent.permission_overwrites) {
                            failed.push(BulkChannelFailureDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                error: "Bot lacks Manage Roles or category overwrite permissions"
                                    .to_string(),
                            });
                            continue;
                        }
                        patch.permission_overwrites = Some(parent.permission_overwrites.to_vec());
                    }
                    ValidatedBulkAction::SetSlowmode(seconds) => {
                        if !matches!(
                            ch.base.kind,
                            ChannelType::Text
                                | ChannelType::Forum
                                | ChannelType::Voice
                                | ChannelType::Stage
                        ) {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Slowmode is not supported on this channel type"
                                    .to_string(),
                            });
                            continue;
                        }
                        let current = ch.base.rate_limit_per_user.map(|n| n.get()).unwrap_or(0);
                        if current == *seconds {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Already set to this slowmode".to_string(),
                            });
                            continue;
                        }
                        patch.rate_limit_per_user = Some(*seconds);
                    }
                    ValidatedBulkAction::SetNsfw(nsfw) => {
                        if ch.nsfw == *nsfw {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Already set to this age-restriction state".to_string(),
                            });
                            continue;
                        }
                        patch.nsfw = Some(*nsfw);
                    }
                    ValidatedBulkAction::SetAutoArchive(minutes) => {
                        if !matches!(
                            ch.base.kind,
                            ChannelType::Text | ChannelType::News | ChannelType::Forum
                        ) {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Auto-archive is not supported on Voice or Stage channels"
                                    .to_string(),
                            });
                            continue;
                        }
                        if ch.default_auto_archive_duration.map(|d| d.0) == Some(*minutes) {
                            skipped.push(BulkChannelSkipDto {
                                channel_id: id_u64.to_string(),
                                name: ch.base.name.to_string(),
                                reason: "Already set to this auto-archive duration".to_string(),
                            });
                            continue;
                        }
                        patch.default_auto_archive_duration = Some(*minutes);
                    }
                    ValidatedBulkAction::MoveCategory { .. } => unreachable!(),
                }

                if let Err(err) = ctx.verify_actor_access(Some(ch), need_roles, req_allow) {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: err.message,
                    });
                    continue;
                }
                if !need_roles && !ctx.bot_can_manage_channel(ch) {
                    failed.push(BulkChannelFailureDto {
                        channel_id: id_u64.to_string(),
                        name: ch.base.name.to_string(),
                        error: "Bot lacks Manage Channels in this channel".to_string(),
                    });
                    continue;
                }

                if api_calls >= 10 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                api_calls += 1;

                match ctx
                    .handle
                    .http
                    .edit_channel(cid.widen(), &patch, Some(&audit_reason))
                    .await
                {
                    Ok(_) => updated.push(id_u64.to_string()),
                    Err(err) => {
                        warn!(
                            guild_id = gid,
                            channel_id = id_u64,
                            action = %action_name,
                            error = %err,
                            "Discord rejected bulk channel edit"
                        );
                        failed.push(BulkChannelFailureDto {
                            channel_id: id_u64.to_string(),
                            name: ch.base.name.to_string(),
                            error: "Discord rejected updating this channel.".to_string(),
                        });
                    }
                }
            }
        }
    }

    // [STUDIO-11] Skip audit noise when 0 channels were actually mutated.
    if !updated.is_empty() {
        let summary = format!(
            "Bulk channel action '{action_name}': {} updated, {} skipped, {} failed",
            updated.len(),
            skipped.len(),
            failed.len()
        );
        if let Err(err) = db::moderation::record_action(
            &state.pool,
            gid,
            "channel_bulk_updated",
            None,
            None,
            audit_actor_uid(&actor),
            &summary,
        )
        .await
        {
            warn!(guild_id = gid, error = %err, "Failed to record channel_bulk_updated moderation log");
        }
        db::admin_audit::record(
            &state.pool,
            super::audit_log::staff_audit_entry(
                &actor,
                gid,
                db::admin_audit::AuditCategory::Config,
                "channels.bulk_updated",
                &summary,
            )
            .target(
                db::admin_audit::AuditTargetType::Guild,
                gid,
                "Bulk Channel Action",
            )
            .details(serde_json::json!({
                "action": action_name,
                "updated_count": updated.len(),
                "skipped_count": skipped.len(),
                "failed_count": failed.len(),
            })),
        )
        .await;
    }

    Ok(Json(BulkChannelUpdateResponse {
        ok: failed.is_empty(),
        action: action_name,
        updated,
        skipped,
        failed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role_ow(role_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
        PermissionOverwrite {
            allow,
            deny,
            kind: PermissionOverwriteType::Role(RoleId::new(role_id)),
        }
    }

    fn member_ow(user_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
        PermissionOverwrite {
            allow,
            deny,
            kind: PermissionOverwriteType::Member(UserId::new(user_id)),
        }
    }

    #[test]
    fn compute_channel_sync_status_handles_order_independent_equality_and_edge_cases() {
        let cat_id = Some(ChannelId::new(100));
        let a = vec![
            role_ow(1, Permissions::VIEW_CHANNEL, Permissions::SEND_MESSAGES),
            member_ow(2, Permissions::MANAGE_MESSAGES, Permissions::empty()),
        ];
        let b_reordered = vec![
            member_ow(2, Permissions::MANAGE_MESSAGES, Permissions::empty()),
            role_ow(1, Permissions::VIEW_CHANNEL, Permissions::SEND_MESSAGES),
            // Degenerate (0, 0) entry should be ignored.
            role_ow(3, Permissions::empty(), Permissions::empty()),
        ];

        assert_eq!(
            compute_channel_sync_status(ChannelType::Category, None, &a, None),
            "category"
        );
        assert_eq!(
            compute_channel_sync_status(ChannelType::Text, None, &a, None),
            "uncategorized"
        );
        assert_eq!(
            compute_channel_sync_status(ChannelType::Text, cat_id, &a, None),
            "custom"
        );
        assert_eq!(
            compute_channel_sync_status(ChannelType::Text, cat_id, &a, Some(&b_reordered)),
            "synced"
        );
        assert_eq!(
            compute_channel_sync_status(ChannelType::Text, cat_id, &[], Some(&a)),
            "custom"
        );
        assert_eq!(
            compute_channel_sync_status(ChannelType::Text, cat_id, &[], Some(&[])),
            "synced"
        );
    }

    #[test]
    fn compute_guild_max_bitrate_respects_boost_tiers_and_vip_regions() {
        assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier0, &[]), 96_000);
        assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier1, &[]), 128_000);
        assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier2, &[]), 256_000);
        assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier3, &[]), 384_000);
        assert_eq!(
            compute_guild_max_bitrate(PremiumTier::Tier0, &["VIP_REGIONS".to_string()]),
            384_000
        );
    }

    #[test]
    fn evaluate_channel_studio_actor_access_blocks_confused_deputy_and_enforces_ceilings() {
        // Local bypass, bot owner, guild owner, and live Administrator pass.
        assert!(
            evaluate_channel_studio_actor_access(
                true,
                false,
                false,
                None,
                None,
                true,
                Permissions::MANAGE_WEBHOOKS,
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                true,
                false,
                None,
                None,
                true,
                Permissions::MANAGE_WEBHOOKS,
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                true,
                None,
                None,
                true,
                Permissions::MANAGE_WEBHOOKS,
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(Permissions::ADMINISTRATOR),
                Some(Permissions::empty()),
                true,
                Permissions::MANAGE_WEBHOOKS,
            )
            .is_ok()
        );

        // Uncached member fails closed.
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                None,
                None,
                false,
                Permissions::empty(),
            )
            .is_err()
        );

        // MANAGE_GUILD-only dashboard admin without MANAGE_CHANNELS is blocked.
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD),
                Some(Permissions::VIEW_CHANNEL),
                false,
                Permissions::empty(),
            )
            .is_err()
        );

        // MANAGE_CHANNELS without MANAGE_ROLES passes normal edit, fails permission sync.
        let manage_ch_only = Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS;
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(manage_ch_only),
                Some(manage_ch_only),
                false,
                Permissions::empty(),
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(manage_ch_only),
                Some(manage_ch_only),
                true,
                Permissions::SEND_MESSAGES,
            )
            .is_err()
        );

        // Confused-deputy allow-bit ceiling: MANAGE_CHANNELS + MANAGE_ROLES cannot sync allow bits
        // the actor does not hold (e.g. MANAGE_WEBHOOKS).
        let ch_and_roles = Permissions::VIEW_CHANNEL
            | Permissions::MANAGE_CHANNELS
            | Permissions::MANAGE_ROLES
            | Permissions::SEND_MESSAGES;
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(ch_and_roles),
                Some(ch_and_roles),
                true,
                Permissions::SEND_MESSAGES | Permissions::MANAGE_WEBHOOKS,
            )
            .is_err()
        );
        assert!(
            evaluate_channel_studio_actor_access(
                false,
                false,
                false,
                Some(ch_and_roles),
                Some(ch_and_roles),
                true,
                Permissions::SEND_MESSAGES,
            )
            .is_ok()
        );
    }

    #[test]
    fn discord_channel_edit_payload_preserves_tag_ids_and_nullable_clear_fields() {
        let payload = DiscordChannelEditPayload {
            topic: Some(None),
            parent_id: Some(None),
            available_tags: Some(vec![
                DiscordEditForumTag {
                    id: Some("123456789012345678".to_string()),
                    name: "Existing".to_string(),
                    moderated: true,
                    emoji_id: None,
                    emoji_name: Some("📌".to_string()),
                },
                DiscordEditForumTag {
                    id: None,
                    name: "Brand New".to_string(),
                    moderated: false,
                    emoji_id: Some("987654321098765432".to_string()),
                    emoji_name: None,
                },
            ]),
            ..Default::default()
        };
        let val = serde_json::to_value(&payload).unwrap();
        let obj = val.as_object().unwrap();
        assert!(obj.contains_key("topic"));
        assert!(obj["topic"].is_null());
        assert!(obj.contains_key("parent_id"));
        assert!(obj["parent_id"].is_null());
        assert!(!obj.contains_key("name"));
        assert!(!obj.contains_key("rtc_region"));
        assert_eq!(obj["available_tags"][0]["id"], "123456789012345678");
        assert!(obj["available_tags"][1].get("id").is_none());
    }

    #[test]
    fn partition_viewable_channels_filters_hidden_and_avoids_double_count() {
        let gid = 1_000_000_000_000_000_000u64;
        let everyone_role = RoleId::new(gid);
        let owner_uid = UserId::new(10);
        let bot_uid = UserId::new(20);
        let roles_map: HashMap<RoleId, serenity::model::guild::Role> = HashMap::new();

        let mut ch_public = GuildChannel::default();
        ch_public.id = ChannelId::new(100);
        ch_public.base.kind = ChannelType::Text;
        ch_public.base.name = FixedString::from_str_trunc("general");

        let mut ch_private = GuildChannel::default();
        ch_private.id = ChannelId::new(200);
        ch_private.base.kind = ChannelType::Text;
        ch_private.base.name = FixedString::from_str_trunc("secret-admin");
        ch_private.permission_overwrites = [role_ow(
            gid,
            Permissions::empty(),
            Permissions::VIEW_CHANNEL,
        )]
        .into();

        let mut live = HashMap::new();
        live.insert(ch_public.id, ch_public.clone());
        live.insert(ch_private.id, ch_private.clone());

        // Non-admin bot with default VIEW_CHANNEL sees only ch_public; hidden_count == 1; total == 2.
        let (viewable, hidden_count) = partition_viewable_channels(
            live.clone(),
            false,
            true,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS,
            &roles_map,
            bot_uid,
            &[],
        );
        assert_eq!(viewable.len(), 1);
        assert!(viewable.contains_key(&ch_public.id));
        assert!(!viewable.contains_key(&ch_private.id));
        assert_eq!(hidden_count, 1);
        assert_eq!(viewable.len() + hidden_count, 2);

        // Admin bot sees all channels; hidden_count == 0.
        let (admin_viewable, admin_hidden) = partition_viewable_channels(
            live.clone(),
            true,
            true,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL,
            &roles_map,
            bot_uid,
            &[],
        );
        assert_eq!(admin_viewable.len(), 2);
        assert_eq!(admin_hidden, 0);

        // Missing bot member record fails closed (no private channel leakage).
        let (missing_viewable, missing_hidden) = partition_viewable_channels(
            live,
            false,
            false,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL,
            &roles_map,
            bot_uid,
            &[],
        );
        assert!(missing_viewable.is_empty());
        assert_eq!(missing_hidden, 2);
    }

    #[test]
    fn validate_edit_channel_rejects_empty_string_and_null_parent_id_on_category() {
        let base_req = |parent_id: PatchField<String>| UpdateChannelRequest {
            name: None,
            kind: None,
            parent_id,
            topic: PatchField::Missing,
            nsfw: None,
            rate_limit_per_user: None,
            default_auto_archive_duration: None,
            default_thread_rate_limit_per_user: None,
            bitrate: None,
            user_limit: None,
            rtc_region: PatchField::Missing,
            video_quality_mode: None,
            available_tags: None,
            default_sort_order: PatchField::Missing,
            default_forum_layout: None,
            default_reaction_emoji: PatchField::Missing,
            require_tag: None,
        };

        for bad_parent in [
            PatchField::Null,
            PatchField::Value(String::new()),
            PatchField::Value("   ".to_string()),
            PatchField::Value("123456789012345678".to_string()),
        ] {
            assert!(
                validate_edit_channel(
                    &base_req(bad_parent),
                    Some(ChannelType::Category),
                    None,
                    None,
                    None
                )
                .is_err()
            );
        }

        // Clearing parent_id with empty string on a non-category text channel remains valid.
        assert!(
            validate_edit_channel(
                &base_req(PatchField::Value(String::new())),
                Some(ChannelType::Text),
                None,
                None,
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn compute_overwrite_diff_bits_captures_deny_and_cleared_existing_overwrites() {
        let existing = vec![
            role_ow(
                10,
                Permissions::VIEW_CHANNEL | Permissions::MANAGE_WEBHOOKS,
                Permissions::MANAGE_MESSAGES,
            ),
            role_ow(20, Permissions::empty(), Permissions::MANAGE_CHANNELS),
        ];
        // Target preserves role 10's MANAGE_WEBHOOKS allow, adds EMBED_LINKS deny, and deletes role 20's overwrite.
        let target = vec![
            role_ow(
                10,
                Permissions::VIEW_CHANNEL | Permissions::MANAGE_WEBHOOKS,
                Permissions::MANAGE_MESSAGES | Permissions::EMBED_LINKS,
            ),
            member_ow(30, Permissions::empty(), Permissions::ATTACH_FILES),
        ];
        let diff = compute_overwrite_diff_bits(&existing, &target);
        // Unchanged bits (VIEW_CHANNEL, MANAGE_WEBHOOKS, MANAGE_MESSAGES) cancel out via XOR.
        assert!(!diff.contains(Permissions::VIEW_CHANNEL));
        assert!(!diff.contains(Permissions::MANAGE_WEBHOOKS));
        assert!(!diff.contains(Permissions::MANAGE_MESSAGES));
        // Added DENY bits (EMBED_LINKS, ATTACH_FILES) and cleared existing DENY bit (MANAGE_CHANNELS) are captured.
        assert!(diff.contains(Permissions::EMBED_LINKS));
        assert!(diff.contains(Permissions::ATTACH_FILES));
        assert!(diff.contains(Permissions::MANAGE_CHANNELS));

        // Syncing a protected channel to an empty category must capture every cleared allow & deny bit.
        let wipe_diff = compute_overwrite_diff_bits(&existing, &[]);
        assert_eq!(
            wipe_diff,
            Permissions::VIEW_CHANNEL
                | Permissions::MANAGE_WEBHOOKS
                | Permissions::MANAGE_MESSAGES
                | Permissions::MANAGE_CHANNELS
        );

        // Creating/cloning a new channel captures BOTH allow and deny bits.
        let new_diff = compute_overwrite_diff_bits(&[], &target);
        assert!(new_diff.contains(Permissions::MANAGE_WEBHOOKS));
        assert!(new_diff.contains(Permissions::MANAGE_MESSAGES));
        assert!(new_diff.contains(Permissions::EMBED_LINKS));
        assert!(new_diff.contains(Permissions::ATTACH_FILES));
    }

    #[test]
    fn partition_actor_viewable_channels_hides_private_channels_from_non_admins() {
        let gid = 1_000_000_000_000_000_000u64;
        let everyone_role = RoleId::new(gid);
        let owner_uid = UserId::new(10);
        let actor_uid = UserId::new(30);
        let roles_map: HashMap<RoleId, serenity::model::guild::Role> = HashMap::new();

        let mut ch_public = GuildChannel::default();
        ch_public.id = ChannelId::new(100);
        ch_public.base.kind = ChannelType::Text;
        ch_public.base.name = FixedString::from_str_trunc("general");

        let mut ch_private = GuildChannel::default();
        ch_private.id = ChannelId::new(200);
        ch_private.base.kind = ChannelType::Text;
        ch_private.base.name = FixedString::from_str_trunc("exec-private");
        ch_private.permission_overwrites = [role_ow(
            gid,
            Permissions::empty(),
            Permissions::VIEW_CHANNEL,
        )]
        .into();

        let mut bot_viewable = HashMap::new();
        bot_viewable.insert(ch_public.id, ch_public.clone());
        bot_viewable.insert(ch_private.id, ch_private.clone());

        // Non-admin actor sees only public channel; private channel is counted as hidden.
        let (visible, hidden) = partition_actor_viewable_channels(
            bot_viewable.clone(),
            false,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_GUILD,
            &roles_map,
            Some(actor_uid),
            Some(&[]),
        );
        assert_eq!(visible.len(), 1);
        assert!(visible.contains_key(&ch_public.id));
        assert!(!visible.contains_key(&ch_private.id));
        assert_eq!(hidden, 1);

        // Administrator / Owner sees all channels.
        let (admin_visible, admin_hidden) = partition_actor_viewable_channels(
            bot_viewable.clone(),
            true,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL,
            &roles_map,
            Some(actor_uid),
            Some(&[]),
        );
        assert_eq!(admin_visible.len(), 2);
        assert_eq!(admin_hidden, 0);

        // Missing actor role list fails closed (0 channels visible).
        let (fail_closed, fail_hidden) = partition_actor_viewable_channels(
            bot_viewable,
            false,
            owner_uid,
            everyone_role,
            Permissions::VIEW_CHANNEL,
            &roles_map,
            Some(actor_uid),
            None,
        );
        assert!(fail_closed.is_empty());
        assert_eq!(fail_hidden, 2);
    }
}
