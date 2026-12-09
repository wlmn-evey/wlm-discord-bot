use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub guild_id: Option<String>,
    pub setup_completed: bool,
    pub setup_completed_at: Option<String>,
    pub onboarding_mode: String,
    pub approval_existing_member_policy: String,
    pub approval_grandfathered_before: Option<String>,
    pub restricted_role_ids: Vec<String>,
    pub tomato_enabled: bool,
    pub sam_enabled: bool,
    pub organization_name: Option<String>,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub rehearsal_ended_at: Option<String>,
    pub warnings: Vec<String>,
    pub bot_nickname: Option<String>,
    pub bot_display_name: String,
    pub bot_global_name: String,
    pub bot_can_change_nickname: bool,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub approval_enabled: bool,
    pub welcome_wagon_enabled: bool,
    pub welcome_graduation_threshold: i64,
    pub welcome_wagon_report_channel_id: Option<String>,
    pub welcome_celebration_channel_id: Option<String>,
    pub pronoun_regex: String,
    pub pronoun_format_hint: Option<String>,
    pub mod_log_channel_id: Option<String>,
    pub flag_alert_channel_id: Option<String>,
    pub level_up_channel_id: Option<String>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: bool,
    pub sam_excluded_channel_ids: Vec<String>,
    pub sam_excluded_category_ids: Vec<String>,
    pub sam_report_channel_id: Option<String>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: Vec<String>,
    pub xp_excluded_category_ids: Vec<String>,
    pub tomato_splatted_role_id: Option<String>,
    pub tomato_splatted_role_disabled: bool,
    pub tomato_splatted_role_enabled: bool,
    pub tomato_chat_drops_enabled: bool,
    pub busy_mode: String,
    pub busy_exempt_channel_ids: Vec<String>,
    pub busy_exempt_category_ids: Vec<String>,
    pub oauth_configured: bool,
    pub session_secret_ephemeral: bool,
    pub updated_at: Option<String>,
    pub approval_waiting_room_channel_id: Option<String>,
    pub approval_unapproved_role_id: Option<String>,
    pub approval_member_role_id: Option<String>,
    pub welcome_wagon_role_id: Option<String>,
    pub welcome_new_in_town_role_id: Option<String>,
    pub flag_moderator_role_ids: Vec<String>,
    pub flag_notify_user_ids: Vec<String>,
}

/// 3-state JSON patch field that distinguishes an omitted key (`Missing`),
/// an explicit `null` (`Null`), and a provided value (`Value`).
#[derive(Debug, Default)]
pub enum PatchField<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for PatchField<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|opt| match opt {
            Some(v) => PatchField::Value(v),
            None => PatchField::Null,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct ConfigUpdateRequest {
    #[serde(default)]
    pub approval_enabled: Option<bool>,
    #[serde(default)]
    pub approval_waiting_room_channel_id: PatchField<String>,
    #[serde(default)]
    pub approval_unapproved_role_id: PatchField<String>,
    #[serde(default)]
    pub approval_member_role_id: PatchField<String>,
    #[serde(default)]
    pub welcome_wagon_enabled: Option<bool>,
    #[serde(default)]
    pub welcome_wagon_role_id: PatchField<String>,
    #[serde(default)]
    pub welcome_new_in_town_role_id: PatchField<String>,
    #[serde(default)]
    pub flag_moderator_role_ids: Option<Vec<String>>,
    #[serde(default)]
    pub flag_notify_user_ids: Option<Vec<String>>,
    #[serde(default)]
    pub welcome_graduation_threshold: Option<i64>,
    #[serde(default)]
    pub welcome_wagon_report_channel_id: PatchField<String>,
    #[serde(default)]
    pub welcome_celebration_channel_id: PatchField<String>,
    #[serde(default)]
    pub pronoun_regex: Option<String>,
    #[serde(default)]
    pub pronoun_format_hint: PatchField<String>,
    #[serde(default)]
    pub mod_log_channel_id: PatchField<String>,
    #[serde(default)]
    pub flag_alert_channel_id: PatchField<String>,
    #[serde(default)]
    pub level_up_channel_id: PatchField<String>,
    #[serde(default)]
    pub level_up_announcements: Option<bool>,
    #[serde(default)]
    pub level_up_overflow_only: Option<bool>,
    #[serde(default)]
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sam_excluded_category_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sam_report_channel_id: PatchField<String>,
    #[serde(default)]
    pub sam_digest_cadence: Option<String>,
    #[serde(default)]
    pub xp_excluded_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub xp_excluded_category_ids: Option<Vec<String>>,
    #[serde(default)]
    pub tomato_splatted_role_id: PatchField<String>,
    #[serde(default)]
    pub tomato_chat_drops_enabled: Option<bool>,
    #[serde(default)]
    pub tomato_splatted_role_enabled: Option<bool>,
    #[serde(default)]
    pub busy_mode: Option<String>,
    #[serde(default)]
    pub busy_exempt_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub busy_exempt_category_ids: Option<Vec<String>>,
    #[serde(default)]
    pub onboarding_mode: Option<String>,
    #[serde(default)]
    pub approval_existing_member_policy: Option<String>,
    #[serde(default)]
    pub approval_grandfathered_before: PatchField<String>,
    #[serde(default)]
    pub restricted_role_ids: Option<Vec<String>>,
    #[serde(default)]
    pub tomato_enabled: Option<bool>,
    #[serde(default)]
    pub sam_enabled: Option<bool>,
    #[serde(default)]
    pub organization_name: PatchField<String>,
    #[serde(default)]
    pub complete_setup: Option<bool>,
}
