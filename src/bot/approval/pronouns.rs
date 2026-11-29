use poise::serenity_prelude as serenity;
use regex::{Regex, RegexBuilder};
use serenity::{
    ButtonStyle, Color, CreateActionRow, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateContainerComponent, EditMember, GenericChannelId, GuildId, UserId,
};
use tracing::warn;

use crate::bot::ui::{container, divider, text, unicode_emoji, v2_channel_message};
use crate::config::DEFAULT_PRONOUN_REGEX;
use crate::db;
use crate::state::AppState;

use super::{
    ApprovalInFlightGuard, ApprovalOutcome, BTN_CUSTOM, BTN_HE_HIM, BTN_SHE_HER, BTN_SHE_THEY,
    BTN_THEY_THEM, approve_member_locked,
};

/// Extract the existing pronoun tag from a display name when it already matches `pronoun_re`,
/// stripping surrounding parentheses/brackets (e.g., `"Alex (they/them)"` -> `Some("they/them")`).
pub(super) fn extract_existing_pronouns(display_name: &str, pronoun_re: &Regex) -> Option<String> {
    let m = pronoun_re.find_iter(display_name).last()?;
    let cleaned = m
        .as_str()
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
        .trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

/// Build a sanitized nickname with appended pronouns, stripping accidental outer parentheses/brackets,
/// respecting optional preferred names and custom admin regexes, and staying within Discord's 32-char limit.
pub fn build_pronoun_nickname(
    fallback_name: &str,
    current_nick: Option<&str>,
    preferred_name: Option<&str>,
    pronouns: &str,
    pronoun_re: &Regex,
    format_hint: Option<&str>,
) -> Result<String, String> {
    let clean_pronouns: String = pronouns.chars().filter(|c| !c.is_control()).collect();
    let stripped_outer = clean_pronouns
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
        .trim();

    if stripped_outer.is_empty() || !stripped_outer.chars().any(char::is_alphabetic) {
        let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
        return Err(format!(
            "Those don't look like pronouns yet. Try something like {hint}."
        ));
    }

    let is_default_regex = pronoun_re.as_str() == DEFAULT_PRONOUN_REGEX;
    let normalized_pronouns = if stripped_outer.contains('/') {
        let segments: Vec<&str> = stripped_outer
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().any(char::is_alphabetic))
            .collect();
        if segments.len() < 2 {
            let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
            return Err(format!("Please format your pronouns like {hint}."));
        }
        segments.join("/")
    } else if is_default_regex {
        let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
        return Err(format!("Please format your pronouns like {hint}."));
    } else {
        stripped_outer.to_string()
    };

    let clean_fallback = {
        let stripped = pronoun_re.replace_all(fallback_name, "").trim().to_string();
        if stripped.is_empty() {
            fallback_name.trim().to_string()
        } else {
            stripped
        }
    };

    let clean_preferred = preferred_name.map(|s| {
        s.chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .to_string()
    });
    let custom_base = clean_preferred.as_deref().filter(|s| !s.is_empty());
    let base = if let Some(pref) = custom_base {
        let stripped = pronoun_re.replace_all(pref, "").trim().to_string();
        if stripped.is_empty() {
            clean_fallback
        } else {
            stripped
        }
    } else {
        match current_nick {
            Some(nick) => {
                let stripped = pronoun_re.replace_all(nick, "").trim().to_string();
                if stripped.is_empty() {
                    clean_fallback
                } else {
                    stripped
                }
            }
            None => clean_fallback,
        }
    };

    // Prefer parentheses `Base (pronouns)` by default; if a custom regex rejects parentheses
    // (e.g., an admin configured `[pronouns]` brackets), try brackets automatically.
    let paren_candidate = format!("{base} ({normalized_pronouns})");
    let candidate = if pronoun_re.is_match(&paren_candidate) {
        paren_candidate
    } else {
        let bracket_candidate = format!("{base} [{normalized_pronouns}]");
        if pronoun_re.is_match(&bracket_candidate) {
            bracket_candidate
        } else {
            paren_candidate
        }
    };

    if candidate.chars().count() > 32 {
        return Err(
            "That nickname is a little too long for Discord's 32-character limit. Hit **Choose / Custom** and add a shorter **Preferred Name** with your pronouns."
                .into(),
        );
    }

    if !pronoun_re.is_match(&candidate) {
        let hint_suffix = format_hint
            .map(|h| format!(" Try: {h}."))
            .unwrap_or_default();
        return Err(format!(
            "Those pronouns don't match this server's format.{hint_suffix}"
        ));
    }

    Ok(candidate)
}

pub fn pronoun_buttons_row<'a>() -> CreateActionRow<'a> {
    CreateActionRow::Buttons(
        vec![
            CreateButton::new(BTN_SHE_HER)
                .label("she/her")
                .style(ButtonStyle::Secondary),
            CreateButton::new(BTN_HE_HIM)
                .label("he/him")
                .style(ButtonStyle::Secondary),
            CreateButton::new(BTN_THEY_THEM)
                .label("they/them")
                .style(ButtonStyle::Secondary),
            CreateButton::new(BTN_SHE_THEY)
                .label("she/they")
                .style(ButtonStyle::Secondary),
            CreateButton::new(BTN_CUSTOM)
                .label("Choose / Custom")
                .emoji(unicode_emoji("✨"))
                .style(ButtonStyle::Primary),
        ]
        .into(),
    )
}

/// Strip existing pronoun segments from a member's current display name for modal pre-fill.
pub(super) fn strip_existing_pronouns(name: &str, pronoun_re: &Regex) -> String {
    let stripped = pronoun_re.replace_all(name, "").trim().to_string();
    if stripped.is_empty() {
        name.trim().to_string()
    } else {
        stripped
    }
}

/// Build the Components V2 waiting-room pronoun panel container.
pub fn build_waiting_room_card<'a>(
    guild_name: &str,
    format_hint: Option<&str>,
) -> CreateComponent<'a> {
    let format_line = format_hint
        .map(|h| format!("**Server format:** {h}"))
        .unwrap_or_else(|| {
            "**Format:** `Name (pronoun/pronoun)` (for example, `Alex (they/them)`)".into()
        });
    container(
        Color::from_rgb(88, 101, 242),
        vec![
            text(format!(
                "## 👋 Welcome to {guild_name}!\n\
                 Everyone here adds their pronouns to their server nickname so folks know how to refer to you.\n\n\
                 {format_line}"
            )),
            divider(),
            text(
                "Pick a quick preset below, or hit **✨ Choose / Custom** for more options and a preferred name:",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
            text(
                "-# Picking your pronouns updates your nickname and unlocks the rest of the server right away.",
            ),
        ],
    )
}

pub async fn resolve_pronoun_config(
    state: &AppState,
    guild_id: GuildId,
) -> (Regex, Option<String>) {
    if let Ok(Some(settings)) = db::settings::get_guild_settings(&state.pool, guild_id.get()).await
    {
        let hint = settings
            .pronoun_format_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(pattern) = settings.pronoun_regex
            && pattern.len() <= 256
            && let Ok(re) = RegexBuilder::new(&pattern)
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20)
                .build()
        {
            return (re, hint);
        }
        let fallback_re = Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
            Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
        });
        return (fallback_re, hint);
    }

    let re = Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
        Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    });
    (re, None)
}

/// Post the permanent waiting-room pronoun panel as a Components V2 card (usable from both `/setup-waiting-room` and Dashboard API).
pub async fn post_waiting_room_panel(
    http: &serenity::Http,
    channel_id: GenericChannelId,
    guild_name: &str,
    format_hint: Option<&str>,
) -> Result<(), Box<serenity::Error>> {
    let card = build_waiting_room_card(guild_name, format_hint);
    channel_id
        .send_message(
            http,
            v2_channel_message(vec![card], CreateAllowedMentions::new()),
        )
        .await
        .map_err(Box::new)?;
    Ok(())
}

pub(super) struct PronounApplyResult {
    pub nick: String,
    pub outcome: ApprovalOutcome,
    pub nick_unchanged: bool,
}

pub(super) fn format_pronoun_reply(
    result: Result<PronounApplyResult, String>,
    pronouns: &str,
) -> String {
    match result {
        Ok(PronounApplyResult {
            nick,
            outcome: ApprovalOutcome::Approved { .. },
            nick_unchanged: true,
        }) => format!(
            "✅ You're all set! Your existing nickname (`{nick}`) already includes pronouns, so the rest of the server is unlocked. Welcome in!"
        ),
        Ok(PronounApplyResult {
            nick,
            outcome: ApprovalOutcome::Approved { .. },
            nick_unchanged: false,
        }) => format!(
            "✅ All set! Your pronouns are now `{pronouns}` (`{nick}`), and the rest of the server is unlocked. Welcome in!"
        ),
        Ok(PronounApplyResult {
            nick,
            outcome: ApprovalOutcome::AlreadyApproved,
            ..
        }) => format!("✅ Updated your pronouns to `{pronouns}` (`{nick}`)!"),
        Err(msg) => msg,
    }
}

const AUTOCOMPLETE_PRONOUNS: &[(&str, &str)] = &[
    ("she/her", "she/her"),
    ("he/him", "he/him"),
    ("they/them", "they/them"),
    ("she/they", "she/they"),
    ("he/they", "he/they"),
    ("any/all", "any/all"),
    ("ze/zir", "ze/zir"),
    ("it/its", "it/its"),
];

pub(super) async fn autocomplete_pronoun_presets<'a>(
    _ctx: crate::bot::BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let needle = partial.trim().to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = AUTOCOMPLETE_PRONOUNS
        .iter()
        .filter(|(label, _)| needle.is_empty() || label.contains(&needle))
        .map(|(label, val)| serenity::AutocompleteChoice::new(*label, *val))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

pub(super) async fn apply_pronouns_and_approve(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    preferred_name: Option<&str>,
    pronouns: &str,
    state: &AppState,
) -> Result<PronounApplyResult, String> {
    let member = guild_id.member(&ctx.http, user_id).await.map_err(|_| {
        "I couldn't load your server profile just now. Try again in a second!".to_string()
    })?;

    let fallback_name = member
        .user
        .global_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&member.user.name);

    let (re, format_hint) = resolve_pronoun_config(state, guild_id).await;
    let new_nick = build_pronoun_nickname(
        fallback_name,
        member.nick.as_deref(),
        preferred_name,
        pronouns,
        &re,
        format_hint.as_deref(),
    )?;

    // Acquire the in-flight guard BEFORE calling `edit_member` so the resulting `GUILD_MEMBER_UPDATE`
    // gateway event does not race this handler or steal approval/error reporting.
    let _guard = ApprovalInFlightGuard::try_acquire(&state.approvals_in_flight, user_id.get())
        .ok_or_else(|| {
            "Hang tight, I'm already updating your roles! Give it a second and try again if needed."
                .to_string()
        })?;

    let member_role = state
        .config
        .approval_member_role_id
        .map(serenity::RoleId::new);
    let unapproved_role = state
        .config
        .approval_unapproved_role_id
        .map(serenity::RoleId::new);
    let already_approved = match (member_role, unapproved_role) {
        (Some(mr), Some(ur)) => member.roles.contains(&mr) && !member.roles.contains(&ur),
        _ => false,
    };

    let (final_nick, nick_unchanged) = match guild_id
        .edit_member(&ctx.http, user_id, EditMember::new().nickname(&new_nick))
        .await
    {
        Ok(_) => (new_nick, false),
        Err(err) => {
            warn!(user_id = user_id.get(), error = %err, "Failed to update member nickname");
            let current_display = member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref());
            if !already_approved
                && let Some(existing) = current_display
                && re.is_match(existing)
            {
                (existing.to_string(), true)
            } else {
                return Err(
                    "I don't have permission to change your nickname (usually because you're the server owner or have a higher role). You can edit your server nickname manually instead!"
                        .to_string(),
                );
            }
        }
    };

    let outcome = approve_member_locked(ctx, guild_id, user_id, &member.roles, None, state).await?;
    if nick_unchanged && outcome == ApprovalOutcome::AlreadyApproved {
        return Err(
            "I don't have permission to change your nickname (usually because you're the server owner or have a higher role). You can edit your server nickname manually instead!"
                .to_string(),
        );
    }
    Ok(PronounApplyResult {
        nick: final_nick,
        outcome,
        nick_unchanged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_pronoun_nickname_and_replaces_existing() {
        let re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        let nick =
            build_pronoun_nickname("evey", Some("Evey (she/her)"), None, "they/them", &re, None)
                .unwrap();
        assert_eq!(nick, "Evey (they/them)");

        // Non-greedy default regex preserves earlier parentheticals!
        let preserved = build_pronoun_nickname(
            "alice",
            Some("Alice (Dev) (she/her)"),
            None,
            "they/them",
            &re,
            None,
        )
        .unwrap();
        assert_eq!(preserved, "Alice (Dev) (they/them)");

        // Strips outer parens so `(she/her)` never becomes `((she/her))`
        let no_double =
            build_pronoun_nickname("alice", None, None, "(she/her)", &re, None).unwrap();
        assert_eq!(no_double, "alice (she/her)");

        // Preferred name rescues long usernames over 32 chars
        let long_user = "a".repeat(28);
        let rescued =
            build_pronoun_nickname(&long_user, None, Some("Alex"), "they/them", &re, None).unwrap();
        assert_eq!(rescued, "Alex (they/them)");

        // Strips existing pronouns from global_name fallback so pronouns never duplicate
        let dedup =
            build_pronoun_nickname("Alex (she/her)", None, None, "they/them", &re, None).unwrap();
        assert_eq!(dedup, "Alex (they/them)");

        // Supports custom bracket regexes automatically
        let bracket_re = Regex::new(r"\[[^\[\]]*\/[^\[\]]*\]").unwrap();
        let bracketed =
            build_pronoun_nickname("Alex", None, None, "they/them", &bracket_re, None).unwrap();
        assert_eq!(bracketed, "Alex [they/them]");
    }

    #[test]
    fn rejects_invalid_format_slashes_only_and_overlong_nicknames() {
        let re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        assert!(build_pronoun_nickname("evey", None, None, "noslash", &re, None).is_err());
        assert!(build_pronoun_nickname("evey", None, None, "///", &re, None).is_err());
        assert!(build_pronoun_nickname("evey", None, None, "é/", &re, None).is_err());

        let long_name = "a".repeat(28);
        assert!(build_pronoun_nickname(&long_name, None, None, "they/them", &re, None).is_err());
    }

    #[test]
    fn enforces_custom_pronoun_regex_match_including_single_token() {
        let strict_re = Regex::new(r"\((she/her|he/him|they/them|any)\)").unwrap();
        assert!(build_pronoun_nickname("evey", None, None, "she/her", &strict_re, None).is_ok());
        assert!(build_pronoun_nickname("evey", None, None, "any", &strict_re, None).is_ok());
        assert!(build_pronoun_nickname("evey", None, None, "foo/bar", &strict_re, None).is_err());
    }

    #[test]
    fn extracts_existing_pronouns_from_parentheses_and_brackets() {
        let re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        assert_eq!(
            extract_existing_pronouns("Alex (they/them)", &re).as_deref(),
            Some("they/them")
        );
        assert_eq!(
            extract_existing_pronouns("Alex (Dev/Ops) (they/them)", &re).as_deref(),
            Some("they/them")
        );
        assert_eq!(extract_existing_pronouns("Alex", &re), None);

        let bracket_re = Regex::new(r"\[[^\[\]]*\/[^\[\]]*\]").unwrap();
        assert_eq!(
            extract_existing_pronouns("Sam [she/they]", &bracket_re).as_deref(),
            Some("she/they")
        );
    }
}
