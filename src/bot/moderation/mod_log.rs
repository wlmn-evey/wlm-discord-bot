use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent, GuildId,
    MessageId, UserId,
};
use tracing::warn;

use crate::bot::ui::{
    button_row, container, divider, enforce_v2_text_budget, prefix_semantic_glyph, safe_v2_text,
    send_private_card, text, v2_channel_message,
};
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
    let card = container(Color::from_rgb(16, 185, 129), children);
    send_private_card(http, user_id, card).await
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
    send_private_card(http, user_id, container(Color::GOLD, children)).await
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
}
