use std::borrow::Cow;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent, GuildId,
    MessageId, UserId,
};
use tracing::warn;

use crate::bot::automod::humanize_mod_action;
use crate::bot::ui::{
    button_row, container, divider, enforce_v2_text_budget, prefix_semantic_glyph, safe_v2_text,
    text, v2_channel_message,
};
use crate::db::warnings::FlagType;
use crate::state::AppState;

use super::auth::{BTN_RESOLVE_FLAG_PREFIX, resolve_mod_log_channel};

/// Reusable Components V2 card builder for `#mod-log` audit posts.
#[derive(Debug, Clone)]
pub struct ModLogCard {
    title: String,
    color: Color,
    summary: Option<String>,
    fields: Vec<(String, String)>,
    reason: Option<(String, String)>,
    footer: Option<String>,
    buttons: Vec<CreateButton<'static>>,
}

impl ModLogCard {
    pub fn new(title: impl Into<String>, color: Color) -> Self {
        Self {
            title: title.into(),
            color,
            summary: None,
            fields: Vec::new(),
            reason: None,
            footer: None,
            buttons: Vec::new(),
        }
    }

    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        let s = summary.into();
        if !s.trim().is_empty() {
            self.summary = Some(s);
        }
        self
    }

    pub fn field(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.push((label.into(), value.into()));
        self
    }

    pub fn block(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.reason = Some((label.into(), value.into()));
        self
    }

    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    pub fn button(mut self, btn: CreateButton<'static>) -> Self {
        self.buttons.push(btn);
        self
    }

    pub fn into_components(self) -> Vec<CreateComponent<'static>> {
        let mut text_blocks = Vec::new();
        let display_title = prefix_semantic_glyph(self.color, &self.title);
        let header = match self.summary {
            Some(s) => format!(
                "### {}\n{}",
                safe_v2_text(&display_title, 250),
                safe_v2_text(&s, 800)
            ),
            None => format!("### {}", safe_v2_text(&display_title, 250)),
        };
        text_blocks.push(header);

        let meta_idx = if !self.fields.is_empty() {
            let meta = self
                .fields
                .into_iter()
                .map(|(k, v)| format!("**{k}:** {v}"))
                .collect::<Vec<_>>()
                .join("\n");
            let idx = text_blocks.len();
            text_blocks.push(safe_v2_text(&meta, 1_500));
            Some(idx)
        } else {
            None
        };

        let reason_idx = if let Some((label, value)) = self.reason {
            let idx = text_blocks.len();
            text_blocks.push(safe_v2_text(&format!("**{label}**\n{value}"), 1_500));
            Some(idx)
        } else {
            None
        };

        let footer_idx = if let Some(foot) = self.footer {
            let idx = text_blocks.len();
            text_blocks.push(format!("-# {}", safe_v2_text(&foot, 300)));
            Some(idx)
        } else {
            None
        };

        // Enforce Discord's combined 4,000-character V2 TextDisplay ceiling with safety headroom.
        enforce_v2_text_budget(&mut text_blocks, 3_950);

        let mut children = Vec::new();
        children.push(text(std::mem::take(&mut text_blocks[0])));

        if meta_idx.is_some() || reason_idx.is_some() {
            children.push(divider());
        }
        if let Some(idx) = meta_idx {
            children.push(text(std::mem::take(&mut text_blocks[idx])));
        }
        if let Some(idx) = reason_idx {
            children.push(text(std::mem::take(&mut text_blocks[idx])));
        }
        if !self.buttons.is_empty() {
            children.push(divider());
            // Discord allows at most 5 buttons per ActionRow and 40 total V2 components per message.
            let mut btn_iter = self.buttons.into_iter().take(25);
            loop {
                let chunk: Vec<CreateButton<'static>> = btn_iter.by_ref().take(5).collect();
                if chunk.is_empty() {
                    break;
                }
                children.push(button_row(chunk));
            }
        }
        if let Some(idx) = footer_idx {
            children.push(text(std::mem::take(&mut text_blocks[idx])));
        }

        vec![container(self.color, children)]
    }
}

/// Build a standalone `Resolve Flag #N` or `Resolve Warning #N` button for V2 cards.
pub fn resolve_item_button(id: i64, is_warning: bool) -> CreateButton<'static> {
    let kind = if is_warning { "Warning" } else { "Flag" };
    CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{id}"))
        .label(format!("Resolve {kind} #{id}"))
        .style(ButtonStyle::Success)
}

/// Resolve effective `flag_alert_channel_id` for a guild via `ResolvedGuildConfig`
/// (respecting DB overrides, explicit admin clearing, and never bleeding `.env` IDs into other guilds).
pub async fn resolve_flag_alert_channel(state: &AppState, guild_id: GuildId) -> Option<ChannelId> {
    let gcfg = state.guild_config(guild_id.get()).await;
    gcfg.flag_alert_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
}

/// Post a Components V2 audit card to the guild's configured `#mod-log` channel (if set),
/// returning `(channel_id, message_id)` when posted so interactive buttons can later be synced.
pub async fn send_mod_log_v2(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    card: ModLogCard,
) -> Option<(ChannelId, MessageId)> {
    let ch_id = resolve_mod_log_channel(state, guild_id).await?;
    let cache = state.discord_handle().await.map(|h| h.cache);
    if !crate::bot::verify_channel_belongs_to_guild(
        http,
        cache.as_deref(),
        guild_id.get(),
        ch_id.get(),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            channel_id = ch_id.get(),
            "Refusing to post V2 mod log card to channel outside guild"
        );
        return None;
    }
    let msg = v2_channel_message(card.into_components(), CreateAllowedMentions::new());
    match ch_id.widen().send_message(http, msg).await {
        Ok(sent) => Some((ch_id, sent.id)),
        Err(err) => {
            warn!(channel_id = ch_id.get(), error = %err, "Failed to post V2 card to mod log channel");
            None
        }
    }
}

/// Send a calm, humanized Components V2 warning DM to a member.
pub async fn send_warning_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    flag_type: FlagType,
    reason: &str,
    case_id: Option<i64>,
) -> bool {
    let (color, title, intro) = match flag_type {
        FlagType::Yellow => (
            Color::from_rgb(250, 204, 21),
            format!("🟨 Yellow Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a gentle warning."),
        ),
        FlagType::Red => (
            Color::RED,
            format!("🚨 Red Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a serious warning."),
        ),
    };
    let mut children = vec![
        text(format!("## {title}\n{intro}")),
        divider(),
        text(safe_v2_text(&format!("**Reason**\n{reason}"), 1_500)),
    ];
    if let Some(cid) = case_id {
        children.push(text(format!(
            "**Case ID:** `#{cid}`\n-# If you believe this was issued in error, you can appeal in the server with `/appeal submit case_id:{cid}` or reach out to staff."
        )));
    } else {
        children.push(text(
            "-# If you have questions about this, feel free to reach out to the staff team.",
        ));
    }
    let card = vec![container(color, children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Resolve the effective public DSR form URL for moderation DMs (`privacy_settings.public_dsr_url`
/// or `PUBLIC_DSR_FORM_URL` fallback).
pub async fn resolve_dm_privacy_url(state: &AppState, guild_id: u64) -> Option<String> {
    crate::db::privacy::resolve_effective_dsr_url(
        &state.pool,
        guild_id,
        state.config.public_dsr_form_url.as_deref(),
    )
    .await
}

/// Send a calm, humanized Components V2 timeout DM to a member.
#[allow(clippy::too_many_arguments)]
pub async fn send_timeout_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    human_dur: &str,
    until_unix: i64,
    reason: &str,
    public_dsr_url: Option<&str>,
    case_id: Option<i64>,
) -> bool {
    let mut children = vec![
        text(format!(
            "## 🔇 Timeout Notice from {guild_name}\nYou've been timed out in **{guild_name}** for **{human_dur}** (ends <t:{until_unix}:R>)."
        )),
        divider(),
        text(safe_v2_text(&format!("**Reason**\n{reason}"), 1_500)),
    ];
    if let Some(cid) = case_id {
        children.push(text(format!(
            "**Case ID:** `#{cid}`\n-# You'll be able to chat and join voice again once the timeout ends. To request a review, run `/appeal submit case_id:{cid}`."
        )));
    } else {
        children.push(text(
            "-# You'll be able to chat and join voice again once the timeout ends.",
        ));
    }
    if let Some(pointer) = crate::db::privacy::build_privacy_rights_pointer(public_dsr_url) {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }
    let card = vec![container(Color::ORANGE, children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Send a calm, humanized Components V2 kick DM to a member (before kicking).
pub async fn send_kick_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    reason: &str,
    public_dsr_url: Option<&str>,
    case_id: Option<i64>,
) -> bool {
    let mut children = vec![
        text(format!(
            "## 👢 Removed from {guild_name}\nYou've been kicked from **{guild_name}**."
        )),
        divider(),
        text(safe_v2_text(&format!("**Reason**\n{reason}"), 1_500)),
    ];
    if let Some(cid) = case_id {
        children.push(text(format!(
            "**Case ID:** `#{cid}`\n-# You can reference Case `#{cid}` if you submit an appeal through the server's web portal."
        )));
    }
    if let Some(pointer) = crate::db::privacy::build_privacy_rights_pointer(public_dsr_url) {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }
    let card = vec![container(Color::DARK_ORANGE, children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Send a calm, humanized Components V2 ban DM to a member (before banning).
pub async fn send_ban_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    reason: &str,
    public_dsr_url: Option<&str>,
    case_id: Option<i64>,
) -> bool {
    let mut children = vec![
        text(format!(
            "## 🔨 Banned from {guild_name}\nYou've been banned from **{guild_name}**."
        )),
        divider(),
        text(safe_v2_text(&format!("**Reason**\n{reason}"), 1_500)),
    ];
    if let Some(cid) = case_id {
        children.push(text(format!(
            "**Case ID:** `#{cid}`\n-# You can reference Case `#{cid}` if you submit an appeal through the server's web portal."
        )));
    }
    if let Some(pointer) = crate::db::privacy::build_privacy_rights_pointer(public_dsr_url) {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }
    let card = vec![container(Color::DARK_RED, children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Convert a raw database moderation appeal status (e.g. `"pending"`, `"timed_out"`)
/// into a plain-English label safe for member DMs and `/appeal status`.
pub fn humanize_appeal_status(status: &str) -> Cow<'static, str> {
    let normalized = status.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" => Cow::Borrowed("Unknown"),
        "pending" => Cow::Borrowed("Pending Review"),
        "upheld" => Cow::Borrowed("Upheld"),
        "reduced" => Cow::Borrowed("Reduced"),
        "overturned" => Cow::Borrowed("Overturned"),
        "timed_out" => Cow::Borrowed("Closed (Review Window Expired)"),
        "withdrawn" => Cow::Borrowed("Withdrawn"),
        other => {
            let mut out = String::new();
            for word in other.split(['_', '-']).filter(|w| !w.is_empty()) {
                if !out.is_empty() {
                    out.push(' ');
                }
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    out.extend(first.to_uppercase());
                    out.push_str(chars.as_str());
                }
            }
            if out.is_empty() {
                Cow::Borrowed("Unknown")
            } else {
                Cow::Owned(out)
            }
        }
    }
}

/// Build the Components V2 DM card for a resolved or timed-out moderation appeal.
#[allow(clippy::too_many_arguments)]
fn build_appeal_resolution_dm_components(
    guild_name: &str,
    appeal_id: i64,
    case_id: i64,
    action: &str,
    status: &str,
    reason: &str,
    public_dsr_url: Option<&str>,
) -> Vec<CreateComponent<'static>> {
    let normalized_status = status.trim().to_ascii_lowercase();
    let (color, emoji, headline) = match normalized_status.as_str() {
        "overturned" => (
            Color::DARK_GREEN,
            "✅",
            format!("Appeal #{appeal_id} Overturned in {guild_name}"),
        ),
        "reduced" => (
            Color::GOLD,
            "⚖️",
            format!("Appeal #{appeal_id} Reduced in {guild_name}"),
        ),
        "timed_out" => (
            Color::ORANGE,
            "⏱️",
            format!("Appeal #{appeal_id} Closed in {guild_name}"),
        ),
        "withdrawn" => (
            Color::BLURPLE,
            "📋",
            format!("Appeal #{appeal_id} Withdrawn in {guild_name}"),
        ),
        _ => (
            Color::ORANGE,
            "📋",
            format!("Appeal #{appeal_id} Upheld in {guild_name}"),
        ),
    };
    let action_label = humanize_mod_action(action);
    let status_label = humanize_appeal_status(status);
    let mut children = vec![
        text(format!(
            "## {emoji} {headline}\nYour appeal for **Case #{case_id}** ({action_label}) has been reviewed and marked **{status_label}**."
        )),
        divider(),
        text(safe_v2_text(
            &format!("**Decision Details**\n{reason}"),
            1_500,
        )),
        text(
            "-# If you still have questions and are in the server, you can reach moderators privately with `/ask-a-mod open`.",
        ),
    ];
    if let Some(pointer) = crate::db::privacy::build_privacy_rights_pointer(public_dsr_url) {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }
    vec![container(color, children)]
}

/// Send a clear, plain-English Components V2 DM when a moderation appeal is resolved or times out.
#[allow(clippy::too_many_arguments)]
pub async fn send_appeal_resolution_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    appeal_id: i64,
    case_id: i64,
    action: &str,
    status: &str,
    reason: &str,
    public_dsr_url: Option<&str>,
) -> bool {
    let card = build_appeal_resolution_dm_components(
        guild_name,
        appeal_id,
        case_id,
        action,
        status,
        reason,
        public_dsr_url,
    );
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Send a congratulatory Components V2 DM when a member is promoted to a new role.
pub async fn send_promotion_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    role_name: &str,
    reason: Option<&str>,
) -> bool {
    let mut children = vec![text(format!(
        "## 🎉 You've Been Promoted in {guild_name}!\nYou were granted the **{role_name}** role in **{guild_name}**."
    ))];
    if let Some(note) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("**Note from Staff**\n{note}"),
            1_500,
        )));
    }
    let card = vec![container(Color::from_rgb(16, 185, 129), children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Send a friendly Components V2 DM when staff sends a Tomato Game gift or reward.
pub async fn send_tomato_gift_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    summary: &str,
    reason: Option<&str>,
) -> bool {
    let mut children = vec![
        text(format!(
            "## 🍅 Tomato Game Gift from {guild_name}\nThe staff team updated your Tomato Game stash!"
        )),
        divider(),
        text(safe_v2_text(summary, 1_500)),
    ];
    if let Some(note) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(text(safe_v2_text(&format!("**Note**\n{note}"), 800)));
    }
    let card = vec![container(Color::GOLD, children)];
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_log_card_serializes_v2_container_with_buttons() {
        let card = ModLogCard::new("🟨 Yellow Flag #7", Color::from_rgb(250, 204, 21))
            .field("Channel", "<#123>")
            .field("Moderator", "<@456>")
            .block("Reason", "Keep chat respectful")
            .button(
                CreateButton::new_link("https://discord.com/channels/1/2/3")
                    .label("Jump to Message"),
            )
            .button(resolve_item_button(7, false));

        let comps = card.into_components();
        let json = serde_json::to_value(&comps).expect("serialize mod log card");
        let arr = json.as_array().expect("top array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["type"], 17);
        let children = arr[0]["components"].as_array().expect("children");
        assert!(children.len() >= 5);
    }

    #[test]
    fn humanize_appeal_status_maps_known_and_unknown_values() {
        assert_eq!(humanize_appeal_status("pending"), "Pending Review");
        assert_eq!(humanize_appeal_status("upheld"), "Upheld");
        assert_eq!(humanize_appeal_status("reduced"), "Reduced");
        assert_eq!(humanize_appeal_status("overturned"), "Overturned");
        assert_eq!(
            humanize_appeal_status("timed_out"),
            "Closed (Review Window Expired)"
        );
        assert_eq!(humanize_appeal_status("withdrawn"), "Withdrawn");
        assert_eq!(humanize_appeal_status("custom_status"), "Custom Status");
        assert_eq!(humanize_appeal_status(""), "Unknown");
    }

    #[test]
    fn appeal_resolution_dm_humanizes_action_and_status_without_raw_enums() {
        let comps = build_appeal_resolution_dm_components(
            "WLMN Community",
            12,
            45,
            "warn_yellow",
            "timed_out",
            "The 72-hour review window elapsed.",
            None,
        );
        let serialized = serde_json::to_string(&comps).expect("serialize appeal DM");
        assert!(serialized.contains("Yellow Warning"));
        assert!(serialized.contains("Closed (Review Window Expired)"));
        assert!(!serialized.contains("warn_yellow"));
        assert!(!serialized.contains("timed_out"));
        assert!(!serialized.contains('—'));
    }
}
