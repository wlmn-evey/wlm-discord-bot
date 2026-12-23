use std::sync::LazyLock;

use poise::serenity_prelude as serenity;
use regex::{Regex, RegexBuilder};
use serenity::{
    ButtonStyle, Color, CreateActionRow, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateContainerComponent, EditMember, GenericChannelId, GuildId, UserId,
};
use tracing::warn;

use crate::bot::ui::{container, divider, text, unicode_emoji, v2_channel_message};
use crate::config::DEFAULT_PRONOUN_REGEX;
use crate::state::AppState;

use super::{
    ApprovalInFlightGuard, ApprovalOutcome, BTN_CUSTOM, BTN_HE_HIM, BTN_SHE_HER, BTN_SHE_THEY,
    BTN_THEY_THEM, approve_member_locked,
};

/// Separators commonly used between multiple pronoun sets inside a single parenthetical/bracketed
/// tag (e.g., `she/her, they/them`, `he/him & they/them`, `she/her | they/them`,
/// `she/her; they/them`, `she/her + they/them`, `she/her - they/them`, `she/her and they/them`).
static MULTI_SET_SEP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*[,&|;+·•]\s*(?:(?:and|or)\b\s*)?|\s+[-–—]\s+|\s+(?:and|or)\s+")
        .expect("multi-set pronoun separator regex is valid")
});

/// Standalone single-word pronoun tags recognized alongside slash-formatted pronouns:
/// - `any`: member uses any pronouns
/// - `none`: member uses no pronouns (refer to them by name)
const STANDALONE_PRONOUN_KEYWORDS: &[&str] = &["any", "none"];

fn is_standalone_pronoun_keyword(part: &str) -> bool {
    let trimmed = part.trim();
    STANDALONE_PRONOUN_KEYWORDS
        .iter()
        .any(|kw| trimmed.eq_ignore_ascii_case(kw))
}

/// Known pronoun tokens used to distinguish consecutive pronoun tags like `(she/her) (they/them)`
/// from non-pronoun tags like `(Dev/Ops) (they/them)` when extracting existing pronouns for pre-fill.
const KNOWN_PRONOUN_TOKENS: &[&str] = &[
    "she", "her", "hers", "he", "him", "his", "they", "them", "theirs", "their", "it", "its", "ze",
    "zir", "zirs", "hir", "hirs", "xe", "xem", "xyr", "xyrs", "fae", "faer", "faers", "ey", "em",
    "eir", "eirs", "ve", "ver", "vis", "ne", "nem", "nir", "per", "pers", "any", "all", "ask",
    "none", "other", "el", "ella", "elle", "ellx",
];

/// Find non-nested `(...)` and `[...]` spans in `text`, returning `(start, end, open, close)`.
fn find_delimited_groups(text: &str) -> Vec<(usize, usize, char, char)> {
    let mut groups = Vec::new();
    let mut open_pos: Option<(usize, char, char)> = None;

    for (idx, ch) in text.char_indices() {
        match ch {
            '(' => open_pos = Some((idx, '(', ')')),
            '[' => open_pos = Some((idx, '[', ']')),
            ')' | ']' => {
                if let Some((start, open, close)) = open_pos
                    && ch == close
                {
                    groups.push((start, idx + ch.len_utf8(), open, close));
                    open_pos = None;
                }
            }
            _ => {}
        }
    }

    groups
}

/// Split `interior` on whitespace boundaries that are NOT adjacent to `/`, so `"she / her  they / them"`
/// splits into `["she / her", "they / them"]` while `"she / her"` stays a single item.
/// Only returns `Some` when there are 2+ parts and every part contains `/`.
fn split_whitespace_slash_sets(interior: &str) -> Option<Vec<&str>> {
    let trimmed = interior.trim();
    if trimmed.is_empty() {
        return None;
    }

    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    let mut parts = Vec::new();
    let mut part_start = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i].1.is_whitespace() {
            let ws_start_idx = i;
            let ws_start_byte = chars[i].0;
            while i < chars.len() && chars[i].1.is_whitespace() {
                i += 1;
            }
            let prev_is_slash = ws_start_idx > 0 && chars[ws_start_idx - 1].1 == '/';
            let next_is_slash = i < chars.len() && chars[i].1 == '/';
            if !prev_is_slash && !next_is_slash {
                let piece = trimmed[part_start..ws_start_byte].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                if i < chars.len() {
                    part_start = chars[i].0;
                } else {
                    part_start = trimmed.len();
                }
            }
        } else {
            i += 1;
        }
    }
    if part_start < trimmed.len() {
        let tail = trimmed[part_start..].trim();
        if !tail.is_empty() {
            parts.push(tail);
        }
    }

    if parts.len() >= 2 && parts.iter().all(|p| p.contains('/')) {
        Some(parts)
    } else {
        None
    }
}

/// Split the interior of a delimited pronoun tag into 2+ pronoun sets when explicit separators
/// (`,`, `&`, `|`, `;`, `+`, `·`, `•`, ` - `, `and`, `or`) or whitespace-separated slash-sets are present.
/// Returns `None` for single-set strings or malformed empty segments like `"she/her, "`.
pub(super) fn split_pronoun_sets(interior: &str) -> Option<Vec<&str>> {
    let trimmed = interior.trim();
    if trimmed.is_empty() {
        return None;
    }

    if MULTI_SET_SEP_RE.is_match(trimmed) {
        let parts: Vec<&str> = MULTI_SET_SEP_RE.split(trimmed).map(str::trim).collect();
        if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty()) {
            return Some(parts);
        }
        return None;
    }

    split_whitespace_slash_sets(trimmed)
}

fn raw_part_matches_at_span(
    prefix: &str,
    suffix: &str,
    start: usize,
    open: char,
    close: char,
    part: &str,
    pronoun_re: &Regex,
) -> bool {
    let mut candidate = String::with_capacity(prefix.len() + part.len() + suffix.len() + 2);
    candidate.push_str(prefix);
    candidate.push(open);
    candidate.push_str(part);
    candidate.push(close);
    candidate.push_str(suffix);
    let sub_end = start + open.len_utf8() + part.len() + close.len_utf8();
    pronoun_re
        .find_iter(&candidate)
        .any(|m| m.start() < sub_end && m.end() > start)
}

fn part_matches_at_span(
    prefix: &str,
    suffix: &str,
    start: usize,
    open: char,
    close: char,
    part: &str,
    pronoun_re: &Regex,
) -> bool {
    if raw_part_matches_at_span(prefix, suffix, start, open, close, part, pronoun_re) {
        return true;
    }

    // Accept standalone `any` and `none` tags whenever the server's pattern accepts either:
    // 1. `(any)` / `[any]` at this position (e.g., an explicit allowlist containing `any`), or
    // 2. general slash-formatted pronouns with the same delimiters (probed with a synthetic
    //    non-pronoun slash pair `zzz/qqq` so strict allowlists without `any` stay enforced).
    if is_standalone_pronoun_keyword(part) {
        return raw_part_matches_at_span(prefix, suffix, start, open, close, "any", pronoun_re)
            || raw_part_matches_at_span(prefix, suffix, start, open, close, "Any", pronoun_re)
            || raw_part_matches_at_span(prefix, suffix, start, open, close, "zzz/qqq", pronoun_re);
    }

    false
}

/// Check whether a specific delimited group `display_name[start..end]` represents either:
/// - a standalone `any`/`none` pronoun tag compatible with `pronoun_re`, OR
/// - 2+ pronoun sets that each individually satisfy `pronoun_re` (or standalone `any`/`none`) in place.
fn span_matches_policy_group(
    display_name: &str,
    start: usize,
    end: usize,
    open: char,
    close: char,
    pronoun_re: &Regex,
) -> bool {
    let interior = display_name[start + open.len_utf8()..end - close.len_utf8()].trim();
    if interior.is_empty() {
        return false;
    }

    let prefix = &display_name[..start];
    let suffix = &display_name[end..];
    if let Some(parts) = split_pronoun_sets(interior) {
        return parts.into_iter().all(|part| {
            part_matches_at_span(prefix, suffix, start, open, close, part, pronoun_re)
        });
    }

    if is_standalone_pronoun_keyword(interior) {
        return part_matches_at_span(prefix, suffix, start, open, close, interior, pronoun_re);
    }

    false
}

/// Check whether a member's display name complies with the server's pronoun policy, recognizing
/// direct matches of `pronoun_re`, standalone `(any)` / `(none)` tags, AND multiple sets of pronouns
/// (e.g., `Alex (she/her, they/them)`, `Alex (he/him & they/them)`, `Alex (she/her | they/them)`,
/// `Alex [she/her, they/them]`, or `Alex (she/her) (they/them)`) even when the saved regex only
/// describes a single slash-formatted pronoun set.
pub fn matches_pronoun_policy(display_name: &str, pronoun_re: &Regex) -> bool {
    if pronoun_re.is_match(display_name) {
        return true;
    }
    find_delimited_groups(display_name)
        .into_iter()
        .any(|(start, end, open, close)| {
            span_matches_policy_group(display_name, start, end, open, close, pronoun_re)
        })
}

/// Find all byte spans in `display_name` that match `pronoun_re` directly, as standalone `any`/`none`,
/// or as a multi-set group.
fn find_pronoun_spans(display_name: &str, pronoun_re: &Regex) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = pronoun_re
        .find_iter(display_name)
        .map(|m| (m.start(), m.end()))
        .collect();

    for (start, end, open, close) in find_delimited_groups(display_name) {
        let overlaps_existing = spans.iter().any(|&(s, e)| start < e && end > s);
        if !overlaps_existing
            && span_matches_policy_group(display_name, start, end, open, close, pronoun_re)
        {
            spans.push((start, end));
        }
    }

    spans.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

/// Heuristic check used only when deciding whether an earlier matching tag alongside a trailing
/// pronoun tag (e.g., `(she/her) (they/them)` vs `(Dev/Ops) (they/them)`) is also pronouns.
fn looks_like_pronoun_tag(cleaned: &str) -> bool {
    let parts = split_pronoun_sets(cleaned).unwrap_or_else(|| vec![cleaned]);
    !parts.is_empty()
        && parts.into_iter().all(|part| {
            let tokens: Vec<String> = part
                .split('/')
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect();
            !tokens.is_empty()
                && tokens
                    .iter()
                    .any(|t| KNOWN_PRONOUN_TOKENS.contains(&t.as_str()))
        })
}

/// Select the relevant pronoun span(s) at the end of a display name, preserving consecutive
/// multi-tag pronouns like `Alex (she/her) (they/them)` while skipping unrelated earlier tags
/// like `Alex (Dev/Ops) (they/them)`.
fn trailing_pronoun_interiors<'a>(display_name: &'a str, pronoun_re: &Regex) -> Vec<&'a str> {
    let spans = find_pronoun_spans(display_name, pronoun_re);
    let cleaned_spans: Vec<&str> = spans
        .into_iter()
        .map(|(s, e)| {
            display_name[s..e]
                .trim()
                .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
                .trim()
        })
        .filter(|s| !s.is_empty())
        .collect();

    let Some(&last) = cleaned_spans.last() else {
        return Vec::new();
    };
    let mut selected = vec![last];
    for &prev in cleaned_spans[..cleaned_spans.len() - 1].iter().rev() {
        if looks_like_pronoun_tag(prev) {
            selected.push(prev);
        } else {
            break;
        }
    }
    selected.reverse();
    selected
}

/// Extract individual pronoun sets from a display name (for pre-filling multi-select UI).
/// For example:
/// - `"Alex (she/her, they/them)"` -> `["she/her", "they/them"]`
/// - `"Alex (she/her) (they/them)"` -> `["she/her", "they/them"]`
/// - `"Alex (Dev/Ops) (they/them)"` -> `["they/them"]`
pub(super) fn extract_existing_pronoun_sets(display_name: &str, pronoun_re: &Regex) -> Vec<String> {
    let mut sets = Vec::new();
    for interior in trailing_pronoun_interiors(display_name, pronoun_re) {
        if let Some(parts) = split_pronoun_sets(interior) {
            for p in parts {
                if !sets
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(p))
                {
                    sets.push(p.to_string());
                }
            }
        } else if !sets
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(interior))
        {
            sets.push(interior.to_string());
        }
    }
    sets
}

/// Extract the existing pronoun tag(s) from a display name when it already complies with `pronoun_re`,
/// stripping surrounding parentheses/brackets (e.g., `"Alex (they/them)"` -> `Some("they/them")`,
/// `"Alex (she/her) (they/them)"` -> `Some("she/her, they/them")`).
pub(crate) fn extract_existing_pronouns(display_name: &str, pronoun_re: &Regex) -> Option<String> {
    let interiors = trailing_pronoun_interiors(display_name, pronoun_re);
    if interiors.is_empty() {
        None
    } else if interiors.len() == 1 {
        Some(interiors[0].to_string())
    } else {
        Some(interiors.join(", "))
    }
}

fn normalize_single_pronoun_set(raw: &str, is_default_regex: bool) -> Result<String, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.chars().any(char::is_alphabetic) {
        return Err(());
    }

    if trimmed.contains('/') {
        let raw_segments: Vec<&str> = trimmed.split('/').map(str::trim).collect();
        if raw_segments.len() < 2
            || raw_segments
                .iter()
                .any(|s| s.is_empty() || !s.chars().any(char::is_alphabetic))
        {
            return Err(());
        }
        Ok(raw_segments.join("/"))
    } else if is_standalone_pronoun_keyword(trimmed) {
        Ok(trimmed.to_string())
    } else if is_default_regex {
        Err(())
    } else {
        Ok(trimmed.to_string())
    }
}

fn normalize_separator(raw_sep: &str) -> String {
    let compact: String = raw_sep.split_whitespace().collect::<Vec<_>>().join(" ");
    match compact.as_str() {
        "," => ", ".to_string(),
        ";" => "; ".to_string(),
        "&" => " & ".to_string(),
        "|" => " | ".to_string(),
        "+" => " + ".to_string(),
        "·" => " · ".to_string(),
        "•" => " • ".to_string(),
        "-" | "–" | "—" => " - ".to_string(),
        _ => {
            let lower = compact.to_lowercase();
            if let Some(rest) = lower.strip_prefix(',') {
                let word = rest.trim();
                if !word.is_empty() {
                    return format!(", {word} ");
                }
            }
            format!(" {compact} ")
        }
    }
}

fn normalize_pronoun_input(raw_input: &str, is_default_regex: bool) -> Result<String, ()> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err(());
    }

    // If the user typed multiple separate delimited tags like `(she/her) (they/them)` or
    // `[she/her] [they/them]`, unwrap and combine them cleanly into `she/her, they/them`.
    let groups = find_delimited_groups(trimmed);
    if groups.len() >= 2 {
        let mut cursor = 0usize;
        let mut only_separators_between = true;
        for &(start, end, _, _) in &groups {
            let gap = trimmed[cursor..start].trim();
            if !gap.is_empty()
                && !matches!(
                    gap.to_lowercase().as_str(),
                    "," | "&" | "|" | ";" | "+" | "-" | "–" | "—" | "·" | "•" | "and" | "or"
                )
            {
                only_separators_between = false;
                break;
            }
            cursor = end;
        }
        if only_separators_between && trimmed[cursor..].trim().is_empty() {
            let mut normalized_groups = Vec::with_capacity(groups.len());
            for (start, end, open, close) in groups {
                let inner = &trimmed[start + open.len_utf8()..end - close.len_utf8()];
                normalized_groups.push(normalize_pronoun_input(inner, is_default_regex)?);
            }
            return Ok(normalized_groups.join(", "));
        }
    }

    let stripped_outer = trimmed
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
        .trim();
    if stripped_outer.is_empty() || !stripped_outer.chars().any(char::is_alphabetic) {
        return Err(());
    }

    if MULTI_SET_SEP_RE.is_match(stripped_outer) {
        let mut out = String::new();
        let mut cursor = 0usize;
        let mut part_count = 0usize;
        for m in MULTI_SET_SEP_RE.find_iter(stripped_outer) {
            let piece = stripped_outer[cursor..m.start()].trim();
            if piece.is_empty() {
                return Err(());
            }
            out.push_str(&normalize_single_pronoun_set(piece, is_default_regex)?);
            out.push_str(&normalize_separator(m.as_str()));
            cursor = m.end();
            part_count += 1;
        }
        let tail = stripped_outer[cursor..].trim();
        if tail.is_empty() || part_count == 0 {
            return Err(());
        }
        out.push_str(&normalize_single_pronoun_set(tail, is_default_regex)?);
        return Ok(out);
    }

    if let Some(ws_parts) = split_whitespace_slash_sets(stripped_outer) {
        let mut normalized = Vec::with_capacity(ws_parts.len());
        for part in ws_parts {
            normalized.push(normalize_single_pronoun_set(part, is_default_regex)?);
        }
        return Ok(normalized.join(" "));
    }

    normalize_single_pronoun_set(stripped_outer, is_default_regex)
}

/// Build a sanitized nickname with appended pronouns, stripping accidental outer parentheses/brackets,
/// supporting single or multiple pronoun sets, respecting optional preferred names and custom admin
/// regexes, and staying within Discord's 32-char limit.
pub fn build_pronoun_nickname(
    fallback_name: &str,
    current_nick: Option<&str>,
    preferred_name: Option<&str>,
    pronouns: &str,
    pronoun_re: &Regex,
    format_hint: Option<&str>,
) -> Result<String, String> {
    let clean_pronouns: String = pronouns.chars().filter(|c| !c.is_control()).collect();
    let trimmed_raw = clean_pronouns.trim();

    if trimmed_raw.is_empty() || !trimmed_raw.chars().any(char::is_alphabetic) {
        let hint = format_hint.unwrap_or(
            "`pronoun/pronoun` (e.g., `she/her`, `ze/zir`, `any`, `none`, or `she/her, they/them`)",
        );
        return Err(format!(
            "Those don't look like pronouns yet. Try something like {hint}."
        ));
    }

    let is_default_regex = pronoun_re.as_str() == DEFAULT_PRONOUN_REGEX;
    let normalized_pronouns =
        normalize_pronoun_input(trimmed_raw, is_default_regex).map_err(|_| {
            let hint = format_hint.unwrap_or(
                "`pronoun/pronoun` (e.g., `she/her`, `ze/zir`, `any`, `none`, or `she/her, they/them`)",
            );
            format!("Please format your pronouns like {hint}.")
        })?;

    let clean_fallback = strip_existing_pronouns(fallback_name, pronoun_re);

    let clean_preferred = preferred_name.map(|s| {
        s.chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .to_string()
    });
    let custom_base = clean_preferred.as_deref().filter(|s| !s.is_empty());
    let base = if let Some(pref) = custom_base {
        let stripped = strip_existing_pronouns(pref, pronoun_re);
        if stripped.is_empty() {
            clean_fallback
        } else {
            stripped
        }
    } else {
        match current_nick {
            Some(nick) => {
                let stripped = strip_existing_pronouns(nick, pronoun_re);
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
    let candidate = if matches_pronoun_policy(&paren_candidate, pronoun_re) {
        paren_candidate
    } else {
        let bracket_candidate = format!("{base} [{normalized_pronouns}]");
        if matches_pronoun_policy(&bracket_candidate, pronoun_re) {
            bracket_candidate
        } else {
            paren_candidate
        }
    };

    if candidate.chars().count() > 32 {
        return Err(
            "That nickname is a little too long for Discord's 32-character limit. Hit **Choose / Custom** to add a shorter **Preferred Name** (or combine sets like `she/they`)."
                .into(),
        );
    }

    if !matches_pronoun_policy(&candidate, pronoun_re) {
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

/// Strip existing pronoun segments (including multi-set tags) from a member's current display name
/// for modal pre-fill or nickname rebuilds.
pub(crate) fn strip_existing_pronouns(name: &str, pronoun_re: &Regex) -> String {
    let spans = find_pronoun_spans(name, pronoun_re);
    if spans.is_empty() {
        return name.trim().to_string();
    }

    let mut out = String::with_capacity(name.len());
    let mut cursor = 0usize;
    for (start, end) in spans {
        out.push_str(&name[cursor..start]);
        cursor = end;
    }
    out.push_str(&name[cursor..]);

    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        name.trim().to_string()
    } else {
        collapsed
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
            "**Format:** `Name (pronoun/pronoun)`, `Name (any)` / `Name (none)`, or multiple sets like `Alex (she/her, they/them)`"
                .into()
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
                "Pick a quick preset below, or hit **✨ Choose / Custom** to select multiple sets, enter custom pronouns, or add a preferred name:",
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
    let gcfg = state.guild_config(guild_id.get()).await;
    let hint = gcfg
        .pronoun_format_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let re = if gcfg.pronoun_regex.len() <= 256 {
        RegexBuilder::new(&gcfg.pronoun_regex)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .build()
            .unwrap_or_else(|_| {
                Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
            })
    } else {
        Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    };
    (re, hint)
}

/// Post the permanent waiting-room pronoun panel as a Components V2 card (usable from both `/setup-waiting-room` and Dashboard API).
pub async fn post_waiting_room_panel(
    http: &serenity::Http,
    channel_id: GenericChannelId,
    guild_name: &str,
    format_hint: Option<&str>,
) -> Result<serenity::model::channel::Message, Box<serenity::Error>> {
    let card = build_waiting_room_card(guild_name, format_hint);
    let message = channel_id
        .send_message(
            http,
            v2_channel_message(vec![card], CreateAllowedMentions::new()),
        )
        .await
        .map_err(Box::new)?;
    Ok(message)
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
    ("she/he/they", "she/he/they"),
    ("she/her, they/them", "she/her, they/them"),
    ("he/him, they/them", "he/him, they/them"),
    ("any/all", "any/all"),
    ("any", "any"),
    ("none (no pronouns)", "none"),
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
    let _guard = ApprovalInFlightGuard::try_acquire(
        &state.approvals_in_flight,
        guild_id.get(),
        user_id.get(),
    )
    .ok_or_else(|| {
        "Hang tight, I'm already updating your roles! Give it a second and try again if needed."
            .to_string()
    })?;

    let gcfg = state.guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        return match guild_id
            .edit_member(&ctx.http, user_id, EditMember::new().nickname(&new_nick))
            .await
        {
            Ok(_) => Ok(PronounApplyResult {
                nick: new_nick,
                outcome: ApprovalOutcome::AlreadyApproved,
                nick_unchanged: false,
            }),
            Err(err) => {
                warn!(guild_id = guild_id.get(), user_id = user_id.get(), error = %err, "Failed to update member nickname");
                Err(
                    "I don't have permission to change your nickname (usually because you're the server owner or have a higher role). You can edit your server nickname manually instead!"
                        .to_string(),
                )
            }
        };
    }

    let member_role = gcfg.approval_member_role_id.map(serenity::RoleId::new);
    let unapproved_role = gcfg.approval_unapproved_role_id.map(serenity::RoleId::new);
    let already_approved = match (member_role, unapproved_role) {
        (Some(mr), Some(ur)) => member.roles.contains(&mr) && !member.roles.contains(&ur),
        _ => false,
    };

    if !already_approved {
        if member.pending() {
            return Err(
                "Please accept the server's welcome screening rules first before setting your pronouns!"
                    .to_string(),
            );
        }
        if member.flags.contains(serenity::GuildMemberFlags::IS_GUEST) {
            return Err(
                "Temporary guest accounts cannot be self-approved for the Member role.".to_string(),
            );
        }
        if super::member_has_restricted_role(&ctx.cache, guild_id, &member.roles, &gcfg) {
            return Err(
                "Your account currently has a moderation restriction role and cannot be self-approved. Please contact staff."
                    .to_string(),
            );
        }
    }

    let has_unapproved = unapproved_role.is_some_and(|ur| member.roles.contains(&ur));
    let is_grandfathered_without_member = !already_approved
        && super::is_member_grandfathered_for_access(
            super::member_joined_at_utc(&member),
            has_unapproved,
            &gcfg,
        );
    let is_staff_without_member = !already_approved
        && !has_unapproved
        && !member.roles.is_empty()
        && ctx.cache.guild(guild_id).is_some_and(|g| {
            let perms = g.member_permissions(&member);
            member.user.id == g.owner_id
                || super::is_staff_member(
                    &state.config,
                    &gcfg,
                    member.user.id.get(),
                    &member.roles,
                    perms,
                )
        });
    let skip_role_approval = is_staff_without_member || is_grandfathered_without_member;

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
                && !skip_role_approval
                && let Some(existing) = current_display
                && matches_pronoun_policy(existing, &re)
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

    if skip_role_approval {
        return Ok(PronounApplyResult {
            nick: final_nick,
            outcome: ApprovalOutcome::AlreadyApproved,
            nick_unchanged,
        });
    }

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

    #[test]
    fn recognizes_multiple_pronoun_sets_even_with_single_set_regexes() {
        // Legacy dashboard presets saved in older guild configs only matched one slash-set.
        let legacy_parens_or_brackets =
            Regex::new(r"[(\[][a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+[)\]]").unwrap();
        let legacy_parens_only =
            Regex::new(r"\([a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+\)").unwrap();
        let legacy_any_in_parens =
            Regex::new(r"\([a-zA-Z]{2,15}(?:\s*/\s*[a-zA-Z]{1,15})*\)").unwrap();
        let strict_allowlist = Regex::new(r"\((she/her|he/him|they/them|any)\)").unwrap();
        let anchored_re = Regex::new(r"^.+ \((she/her|he/him|they/them)\)$").unwrap();

        for valid in [
            "Alex (she/her, they/them)",
            "Alex (she/her & they/them)",
            "Alex (she/her | they/them)",
            "Alex (she/her; they/them)",
            "Alex (she/her + they/them)",
            "Alex (she/her - they/them)",
            "Alex (she/her · they/them)",
            "Alex (she/her and they/them)",
            "Alex (she/her or they/them)",
            "Alex (she/her, he/him, and they/them)",
            "Alex (she/her they/them)",
            "Alex (she / her  they / them)",
            "Alex (she/her) (they/them)",
            "Alex (Dev) (she/her, they/them)",
            "Alex [she/her, they/them]",
            "Alex [he/him & they/them]",
            "Alex [she/her] [they/them]",
        ] {
            assert!(
                matches_pronoun_policy(valid, &legacy_parens_or_brackets),
                "expected `{valid}` to pass legacy parens_or_brackets"
            );
        }

        // Respects delimiter choices: parens-only still rejects brackets.
        assert!(matches_pronoun_policy(
            "Alex (she/her, they/them)",
            &legacy_parens_only
        ));
        assert!(!matches_pronoun_policy(
            "Alex [she/her, they/them]",
            &legacy_parens_only
        ));

        // Rejects non-pronouns, partial garbage, and trailing separators.
        for invalid in [
            "Alex",
            "Alex (Dev)",
            "Alex (Dev, Ops)",
            "Alex (she/her, notpronouns)",
            "Alex (she/her, )",
            "Alex (, she/her)",
            "Alex (she/her,, they/them)",
        ] {
            assert!(
                !matches_pronoun_policy(invalid, &legacy_parens_or_brackets),
                "expected `{invalid}` to fail compliance"
            );
        }

        // Flexible `any` preset accepts multi-set mixes without falsely accepting `(Team Lead)`.
        assert!(matches_pronoun_policy(
            "Kai (she/her, any)",
            &legacy_any_in_parens
        ));
        assert!(matches_pronoun_policy(
            "Kai (she/her they/them)",
            &legacy_any_in_parens
        ));
        assert!(!matches_pronoun_policy(
            "Kai (Team Lead)",
            &legacy_any_in_parens
        ));

        // Strict allowlists still enforce allowed tokens on EVERY set in a multi-set tag.
        assert!(matches_pronoun_policy(
            "Alex (she/her, they/them)",
            &strict_allowlist
        ));
        assert!(matches_pronoun_policy(
            "Alex (she/her, any)",
            &strict_allowlist
        ));
        assert!(!matches_pronoun_policy(
            "Alex (she/her, foo/bar)",
            &strict_allowlist
        ));

        // Anchored regexes work across multi-set interiors too.
        assert!(matches_pronoun_policy(
            "Alex (she/her, they/them)",
            &anchored_re
        ));
        assert!(!matches_pronoun_policy(
            "Alex (she/her, ze/zir)",
            &anchored_re
        ));
    }

    #[test]
    fn builds_extracts_and_replaces_multiple_pronoun_sets() {
        let legacy_re = Regex::new(r"[(\[][a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+[)\]]").unwrap();
        let default_re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        let bracket_re = Regex::new(r"\[[^\[\]]*\/[^\[\]]*\]").unwrap();

        // Building multi-set nicknames works under both default and legacy single-set regexes.
        assert_eq!(
            build_pronoun_nickname("Alex", None, None, "she/her, they/them", &legacy_re, None)
                .unwrap(),
            "Alex (she/her, they/them)"
        );
        assert_eq!(
            build_pronoun_nickname("Alex", None, None, "he/him & they/them", &legacy_re, None)
                .unwrap(),
            "Alex (he/him & they/them)"
        );
        assert_eq!(
            build_pronoun_nickname("Alex", None, None, "she/her | they/them", &legacy_re, None)
                .unwrap(),
            "Alex (she/her | they/them)"
        );
        assert_eq!(
            build_pronoun_nickname(
                "Alex",
                None,
                None,
                "(she/her) (they/them)",
                &legacy_re,
                None
            )
            .unwrap(),
            "Alex (she/her, they/them)"
        );
        assert_eq!(
            build_pronoun_nickname("Alex", None, None, "she/her, they/them", &bracket_re, None)
                .unwrap(),
            "Alex [she/her, they/them]"
        );

        // Replacing an existing multi-set nickname strips the old tag(s) cleanly without duplicating.
        assert_eq!(
            build_pronoun_nickname(
                "alex",
                Some("Alex (Dev) (she/her, they/them)"),
                None,
                "he/him",
                &legacy_re,
                None
            )
            .unwrap(),
            "Alex (Dev) (he/him)"
        );
        assert_eq!(
            build_pronoun_nickname(
                "alex",
                Some("Alex (she/her) (they/them)"),
                None,
                "he/him, they/them",
                &legacy_re,
                None
            )
            .unwrap(),
            "Alex (he/him, they/them)"
        );

        // Malformed multi-set inputs are rejected.
        assert!(
            build_pronoun_nickname("Alex", None, None, "she/her, ", &default_re, None).is_err()
        );
        assert!(
            build_pronoun_nickname("Alex", None, None, "she/her, ///", &default_re, None).is_err()
        );

        // Extraction handles comma/symbol multi-sets AND consecutive pronoun tags without pulling `(Dev/Ops)`.
        assert_eq!(
            extract_existing_pronoun_sets("Alex (she/her, they/them)", &legacy_re),
            vec!["she/her", "they/them"]
        );
        assert_eq!(
            extract_existing_pronoun_sets("Alex (she/her) (they/them)", &default_re),
            vec!["she/her", "they/them"]
        );
        assert_eq!(
            extract_existing_pronouns("Alex (she/her) (they/them)", &default_re).as_deref(),
            Some("she/her, they/them")
        );
        assert_eq!(
            extract_existing_pronoun_sets("Alex (Dev/Ops) (they/them)", &default_re),
            vec!["they/them"]
        );
        assert_eq!(
            extract_existing_pronoun_sets("Alex (she/her, fae/faer)", &legacy_re),
            vec!["she/her", "fae/faer"]
        );
    }

    #[test]
    fn accepts_none_pronouns_in_the_same_way_as_any() {
        let default_re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        let legacy_parens_or_brackets =
            Regex::new(r"[(\[][a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+[)\]]").unwrap();
        let legacy_parens_only =
            Regex::new(r"\([a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+\)").unwrap();
        let legacy_any_in_parens =
            Regex::new(r"\([a-zA-Z]{2,15}(?:\s*/\s*[a-zA-Z]{1,15})*\)").unwrap();
        let bracket_re = Regex::new(r"\[[^\[\]]*\/[^\[\]]*\]").unwrap();
        let strict_with_any = Regex::new(r"\((she/her|he/him|they/them|any)\)").unwrap();
        let strict_without_any = Regex::new(r"^.+ \((she/her|he/him|they/them)\)$").unwrap();
        let anchored_general = Regex::new(r"^.+ \([a-zA-Z]+/[a-zA-Z]+\)$").unwrap();

        // Default regex accepts (none) and (any) case-insensitively while rejecting brackets and non-pronouns.
        for valid in [
            "Jo (none)",
            "Jo (None)",
            "Jo (NONE)",
            "Jo ( none )",
            "Jo (any)",
            "Jo (Any)",
            "Jo (Dev) (none)",
            "Jo (she/her, any)",
            "Jo (she/her, none)",
        ] {
            assert!(
                matches_pronoun_policy(valid, &default_re),
                "expected `{valid}` to pass DEFAULT_PRONOUN_REGEX"
            );
        }
        assert!(!matches_pronoun_policy("Jo [none]", &default_re));
        assert!(!matches_pronoun_policy("Jo [any]", &default_re));
        assert!(!matches_pronoun_policy("Jo (Dev)", &default_re));
        assert!(!matches_pronoun_policy("Jo none", &default_re));

        // Delimiter preferences are preserved for both (none) and (any).
        assert!(matches_pronoun_policy(
            "Jo (none)",
            &legacy_parens_or_brackets
        ));
        assert!(matches_pronoun_policy(
            "Jo [none]",
            &legacy_parens_or_brackets
        ));
        assert!(matches_pronoun_policy("Jo (none)", &legacy_parens_only));
        assert!(!matches_pronoun_policy("Jo [none]", &legacy_parens_only));
        assert!(matches_pronoun_policy("Jo (none)", &legacy_any_in_parens));
        assert!(matches_pronoun_policy("Jo [none]", &bracket_re));
        assert!(!matches_pronoun_policy("Jo (none)", &bracket_re));

        // Strict allowlists that allow (any) also accept (none), while allowlists without (any) still reject both.
        assert!(matches_pronoun_policy("Jo (any)", &strict_with_any));
        assert!(matches_pronoun_policy("Jo (none)", &strict_with_any));
        assert!(matches_pronoun_policy("Jo (None)", &strict_with_any));
        assert!(matches_pronoun_policy(
            "Jo (she/her, none)",
            &strict_with_any
        ));
        assert!(!matches_pronoun_policy("Jo (foo/bar)", &strict_with_any));

        assert!(!matches_pronoun_policy("Jo (any)", &strict_without_any));
        assert!(!matches_pronoun_policy("Jo (none)", &strict_without_any));

        // Anchored general patterns enforce anchor position for (none) and (any) too.
        assert!(matches_pronoun_policy("Jo (none)", &anchored_general));
        assert!(matches_pronoun_policy("Jo (any)", &anchored_general));
        assert!(!matches_pronoun_policy("(none) Jo", &anchored_general));

        // Nickname building, replacement, and extraction work seamlessly for none and any.
        assert_eq!(
            build_pronoun_nickname("Jo", None, None, "none", &default_re, None).unwrap(),
            "Jo (none)"
        );
        assert_eq!(
            build_pronoun_nickname("Jo", None, None, "(none)", &default_re, None).unwrap(),
            "Jo (none)"
        );
        assert_eq!(
            build_pronoun_nickname("Jo", None, None, "any", &default_re, None).unwrap(),
            "Jo (any)"
        );
        assert_eq!(
            build_pronoun_nickname("Jo", None, None, "none", &bracket_re, None).unwrap(),
            "Jo [none]"
        );
        assert_eq!(
            build_pronoun_nickname("Jo", None, None, "none", &strict_with_any, None).unwrap(),
            "Jo (none)"
        );
        assert!(
            build_pronoun_nickname("Jo", None, None, "none", &strict_without_any, None).is_err()
        );
        assert_eq!(
            build_pronoun_nickname(
                "jo",
                Some("Jo (Dev) (she/her)"),
                None,
                "none",
                &default_re,
                None
            )
            .unwrap(),
            "Jo (Dev) (none)"
        );
        assert_eq!(
            build_pronoun_nickname(
                "jo",
                Some("Jo (Dev) (none)"),
                None,
                "they/them",
                &default_re,
                None
            )
            .unwrap(),
            "Jo (Dev) (they/them)"
        );
        assert_eq!(
            extract_existing_pronouns("Jo (Dev) (none)", &default_re).as_deref(),
            Some("none")
        );
        assert_eq!(
            extract_existing_pronoun_sets("Jo (none)", &legacy_parens_or_brackets),
            vec!["none"]
        );
    }
}
