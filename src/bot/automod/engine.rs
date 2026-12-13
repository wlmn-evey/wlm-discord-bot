use std::collections::{HashMap, VecDeque};
use std::sync::{OnceLock, RwLock};

use regex::Regex;
use serde::Serialize;

use crate::bot::rehearsal::{
    EVENT_AUTOMOD_TRIGGER, SEVERITY_ACTION, SEVERITY_INFO, SEVERITY_WARNING, ShadowEventPayload,
};
use crate::db::automod::{AutomodRuleRow, compile_safe_automod_regex};

const MAX_REGEX_CACHE_ENTRIES: usize = 256;
#[derive(Default)]
struct RegexCache {
    entries: HashMap<String, Regex>,
    insertion_order: VecDeque<String>,
}
static REGEX_CACHE: OnceLock<RwLock<RegexCache>> = OnceLock::new();
static URL_EXTRACT_RE: OnceLock<Regex> = OnceLock::new();
static MARKDOWN_LINK_RE: OnceLock<Regex> = OnceLock::new();

fn get_or_compile_regex(pattern: &str) -> Option<Regex> {
    let cache = REGEX_CACHE.get_or_init(Default::default);
    if let Some(regex) = cache
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .entries
        .get(pattern)
        .cloned()
    {
        return Some(regex);
    }
    let compiled = compile_safe_automod_regex(pattern).ok()?;
    let mut cache = cache.write().unwrap_or_else(|err| err.into_inner());
    if let Some(existing) = cache.entries.get(pattern) {
        return Some(existing.clone());
    }
    if cache.entries.len() >= MAX_REGEX_CACHE_ENTRIES
        && let Some(oldest) = cache.insertion_order.pop_front()
    {
        cache.entries.remove(&oldest);
    }
    cache.insertion_order.push_back(pattern.to_owned());
    cache.entries.insert(pattern.to_owned(), compiled.clone());
    Some(compiled)
}

#[derive(Debug, Clone, Serialize)]
pub struct NormalizedMessage {
    /// Lowercased, confusable-folded, zero-width-stripped, whitespace-collapsed text.
    pub normalized: String,
    /// Same as `normalized` with all spaces and punctuation stripped so `b a d` or `b.a.d` matches.
    pub collapsed: String,
}

fn is_invisible_evasion_char(c: char) -> bool {
    let code = c as u32;
    matches!(
        code,
        0x00AD              // soft hyphen
        | 0x0300..=0x036F   // combining diacritical marks (NFD accents / zalgo / CGJ 0x034F)
        | 0x061C            // arabic letter mark
        | 0x180E            // mongolian vowel separator
        | 0x1AB0..=0x1AFF   // combining diacritical marks extended
        | 0x1DC0..=0x1DFF   // combining diacritical marks supplement
        | 0x200B..=0x200F   // zero-width space/joiners/marks
        | 0x202A..=0x202E   // bidi embeddings/overrides
        | 0x2060..=0x206F   // word joiner & bidi isolates
        | 0x20D0..=0x20FF   // combining diacritical marks for symbols
        | 0xFE00..=0xFE0F   // variation selectors
        | 0xFE20..=0xFE2F   // combining half marks
        | 0xFEFF            // BOM
    )
}

/// Fold common Unicode confusables, fullwidth forms, mathematical alphanumeric styles,
/// circled/squared/regional-indicator letters, accented Latin letters, and Cyrillic/Greek
/// homoglyphs down to lowercase ASCII. Returns `None` when `c` is not in the confusable
/// tables so callers can apply full Unicode `.to_lowercase()` case folding.
fn fold_confusable_to_ascii(c: char) -> Option<char> {
    let code = c as u32;

    // Fullwidth ASCII (`！`..`～`)
    if (0xFF01..=0xFF5E).contains(&code)
        && let Some(ascii) = char::from_u32(code - 0xFEE0)
    {
        return Some(ascii.to_ascii_lowercase());
    }
    if code == 0x3000 {
        return Some(' ');
    }

    // Enclosed Alphanumerics & Enclosed Alphanumeric Supplement:
    // - Parenthesized Latin small letters (`⒜`..`⒵`: U+249C..=U+24B5)
    // - Circled Latin capital letters (`Ⓐ`..`Ⓩ`: U+24B6..=U+24CF)
    // - Circled Latin small letters (`ⓐ`..`ⓩ`: U+24D0..=U+24E9)
    // - Squared Latin capital letters (`🄰`..`🅉`: U+1F130..=U+1F149)
    // - Negative Circled Latin capital letters (`🅐`..`🅩`: U+1F150..=U+1F169)
    // - Negative Squared Latin capital letters (`🅰`..`🆉`: U+1F170..=U+1F189)
    // - Regional Indicator Symbol emoji letters (`🇦`..`🇿`: U+1F1E6..=U+1F1FF)
    for &start in &[
        0x249C_u32, 0x24B6, 0x24D0, 0x1F130, 0x1F150, 0x1F170, 0x1F1E6,
    ] {
        if (start..start + 26).contains(&code) {
            return Some((b'a' + (code - start) as u8) as char);
        }
    }
    // Circled digits (`①`..`⑨`: U+2460..=U+2468, `⓪`: U+24EA)
    if (0x2460..=0x2468).contains(&code) {
        return Some((b'1' + (code - 0x2460) as u8) as char);
    }
    if code == 0x24EA {
        return Some('0');
    }

    // Mathematical Alphanumeric Symbols (bold, italic, sans-serif, monospace, fraktur, script)
    for &(start, base) in &[
        (0x1D400_u32, b'a'),
        (0x1D41A, b'a'),
        (0x1D434, b'a'),
        (0x1D44E, b'a'),
        (0x1D468, b'a'),
        (0x1D482, b'a'),
        (0x1D49C, b'a'),
        (0x1D4B6, b'a'),
        (0x1D4D0, b'a'),
        (0x1D4EA, b'a'),
        (0x1D504, b'a'),
        (0x1D51E, b'a'),
        (0x1D538, b'a'),
        (0x1D552, b'a'),
        (0x1D56C, b'a'),
        (0x1D586, b'a'),
        (0x1D5A0, b'a'),
        (0x1D5BA, b'a'),
        (0x1D5D4, b'a'),
        (0x1D5EE, b'a'),
        (0x1D608, b'a'),
        (0x1D622, b'a'),
        (0x1D63C, b'a'),
        (0x1D656, b'a'),
        (0x1D670, b'a'),
        (0x1D68A, b'a'),
    ] {
        if (start..start + 26).contains(&code) {
            return Some((base + (code - start) as u8) as char);
        }
    }
    // Mathematical digits
    for &start in &[0x1D7CE_u32, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6] {
        if (start..start + 10).contains(&code) {
            return Some((b'0' + (code - start) as u8) as char);
        }
    }

    // Common Latin accents, Cyrillic homoglyphs, Greek homoglyphs & small-cap forms
    let mapped = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å'
        | 'а' | 'А' | 'α' | 'Α' | 'ᴀ' | '@' => 'a',
        'в' | 'В' | 'β' | 'Β' | 'ʙ' => 'b',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'Ç' | 'Ć' | 'Č' | 'с' | 'С' | 'ϲ' | 'ᴄ' => 'c',
        'ď' | 'đ' | 'Ď' | 'Đ' | 'ԁ' | 'ᴅ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'È' | 'É' | 'Ê' | 'Ë' | 'е' | 'Е'
        | 'ё' | 'Ё' | 'ε' | 'Ε' | 'ᴇ' => 'e',
        'ғ' | 'ꜰ' => 'f',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ɡ' | 'ɢ' => 'g',
        'ĥ' | 'ħ' | 'н' | 'Н' | 'һ' | 'Η' | 'ʜ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'Ì' | 'Í' | 'Î' | 'Ï' | 'і' | 'І'
        | 'ї' | 'Ї' | 'ι' | 'Ι' | 'ɪ' | '¡' => 'i',
        'ĵ' | 'ј' | 'Ј' | 'ᴊ' => 'j',
        'ķ' | 'к' | 'К' | 'κ' | 'Κ' | 'ᴋ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' | 'Ł' | 'ʟ' | 'ℓ' | 'ӏ' | 'Ӏ' => 'l',
        'м' | 'М' | 'Μ' | 'ᴍ' => 'm',
        'ñ' | 'ń' | 'ņ' | 'ň' | 'Ñ' | 'Ń' | 'η' | 'Ν' | 'ɴ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø'
        | 'о' | 'О' | 'ο' | 'Ο' | 'ᴏ' => 'o',
        'р' | 'Р' | 'ρ' | 'Ρ' | 'ᴘ' => 'p',
        'ԛ' => 'q',
        'ŕ' | 'ŗ' | 'ř' | 'г' | 'ʀ' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'ѕ' | 'Ѕ' | 'ꜱ' | '$' => 's',
        'ţ' | 'ť' | 'ŧ' | 'т' | 'Т' | 'τ' | 'Τ' | 'ᴛ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'Ù' | 'Ú' | 'Û' | 'Ü' | 'υ'
        | 'ᴜ' => 'u',
        'ν' | 'ѵ' | 'Ѵ' | 'ᴠ' => 'v',
        'ŵ' | 'ѡ' | 'ᴡ' => 'w',
        'х' | 'Х' | 'χ' | 'Χ' => 'x',
        'ý' | 'ÿ' | 'ŷ' | 'Ý' | 'у' | 'У' | 'γ' | 'Υ' | 'ʏ' => 'y',
        'ź' | 'ż' | 'ž' | 'Ź' | 'Ż' | 'Ž' | 'Ζ' | 'ᴢ' => 'z',
        _ => return None,
    };
    Some(mapped)
}

fn push_folded_char(c: char, normalized: &mut String, prev_space: &mut bool) {
    if is_invisible_evasion_char(c) {
        return;
    }
    if let Some(mapped) = fold_confusable_to_ascii(c) {
        if mapped.is_whitespace() {
            if !*prev_space {
                normalized.push(' ');
                *prev_space = true;
            }
        } else {
            normalized.push(mapped);
            *prev_space = false;
        }
        return;
    }
    // Full Unicode case folding (handles non-Latin scripts such as Cyrillic/Greek/accented
    // uppercase forms that aren't in the manual ASCII homoglyph table).
    for lc in c.to_lowercase() {
        if is_invisible_evasion_char(lc) {
            continue;
        }
        let folded = fold_confusable_to_ascii(lc).unwrap_or(lc);
        if folded.is_whitespace() {
            if !*prev_space {
                normalized.push(' ');
                *prev_space = true;
            }
        } else {
            normalized.push(folded);
            *prev_space = false;
        }
    }
}

/// Normalize text to defeat zero-width injection, Unicode homoglyphs, fullwidth/math/circled/
/// squared/regional-indicator fonts, diacritics, and spaced-out characters (`b a d` / `b.a.d`).
pub fn normalize_content(raw: &str) -> NormalizedMessage {
    let mut normalized = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        push_folded_char(ch, &mut normalized, &mut prev_space);
    }
    let normalized = normalized.trim().to_string();
    let collapsed: String = normalized.chars().filter(|c| c.is_alphanumeric()).collect();
    NormalizedMessage {
        normalized,
        collapsed,
    }
}

fn push_parsed_host(raw_candidate: &str, hosts: &mut Vec<String>) {
    let trimmed = raw_candidate.trim_matches(|c: char| {
        matches!(
            c,
            '<' | '>'
                | '('
                | ')'
                | '['
                | ']'
                | '"'
                | '\''
                | ','
                | ';'
                | '|'
                | '*'
                | '_'
                | '~'
                | '`'
        )
    });
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        // Normalize uppercase scheme (`HTTPS://` -> `https://`) while keeping path intact.
        let rest = &trimmed[trimmed.find("://").unwrap_or(0) + 3..];
        let scheme = if lower.starts_with("http://") {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://{rest}")
    } else if lower.starts_with("www.")
        || lower.starts_with("discord.gg/")
        || lower.starts_with("discord.com/invite/")
        || lower.starts_with("discordapp.com/invite/")
    {
        format!("https://{trimmed}")
    } else {
        return;
    };
    if let Ok(parsed) = url::Url::parse(&candidate)
        && let Some(host) = parsed.host_str()
    {
        let h = host
            .trim_matches(|c: char| matches!(c, '.' | '|' | '*' | '~' | '`'))
            .to_ascii_lowercase();
        if !h.is_empty() && !hosts.contains(&h) {
            hosts.push(h);
        }
    }
}

/// Extract normalized hostnames from `http(s)://`, bare `www.`, `discord.gg/...`,
/// `discord(app).com/invite/...`, markdown masked links `[label](url)`, and links wrapped in
/// Discord formatting/spoiler delimiters (`||`, `**`, `*`, `__`, `~~`).
pub fn extract_domains(raw: &str) -> Vec<String> {
    let mut hosts = Vec::new();

    // 1. Extract markdown masked links `[label](url)` (with optional `<...>` around url).
    let md_re = MARKDOWN_LINK_RE.get_or_init(|| {
        Regex::new(r"\[[^\]]*\]\(\s*<?([^\s)>]+)>?\s*\)").expect("valid markdown link regex")
    });
    for cap in md_re.captures_iter(raw) {
        if let Some(m) = cap.get(1) {
            push_parsed_host(m.as_str(), &mut hosts);
        }
    }

    // 2. Strip spoiler/formatting wrappers that could glue onto a URL (`||`, `*`, `~`) and scan
    //    case-insensitively for URLs, `www.` links, and Discord invite links.
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '|' | '*' | '~' | '`' => ' ',
            other => other,
        })
        .collect();
    let url_re = URL_EXTRACT_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:https?://[^\s<>()\[\]"',;]+|(?:www\.|discord\.gg/|discord(?:app)?\.com/invite/)[^\s<>()\[\]"',;]+)"#,
        )
        .expect("valid url extract regex")
    });
    for m in url_re.find_iter(&cleaned) {
        push_parsed_host(m.as_str(), &mut hosts);
    }

    hosts
}

fn normalized_rule_domain(rule_domain: &str) -> String {
    let lower = rule_domain.trim().to_ascii_lowercase();
    let clean_rule = lower
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("*.")
        .split('/')
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    clean_rule.to_string()
}

fn domain_matches(host: &str, domain: &str) -> bool {
    !domain.is_empty()
        && (host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|suffix| suffix.ends_with('.')))
}

fn contains_word_or_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = haystack[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_idx = abs + nlen;
        let after_ok = haystack[after_idx..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

/// Strong punctuation boundaries that separate distinct words/segments while leaving
/// intra-word dot/hyphen obfuscation (`s.c.a.m`, `f-r-e-e`) intact inside each segment.
fn is_strong_token_boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ',' | '/'
                | '\\'
                | ';'
                | ':'
                | '|'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '"'
                | '\''
                | '`'
                | '<'
                | '>'
                | '!'
                | '?'
        )
}

/// Token-aligned collapsed keyword matcher: catches spaced-out (`s c a m m e r`, `scam m e r`)
/// and punctuated (`s.c.a.m`, `hi,s.c.a.m`, `free/s-c-a-m`) evasions while preventing Scunthorpe
/// false positives (`"hell"` inside `"hello"`/`"shell"`, `"cunt"` inside `"Scunthorpe"`, or
/// `"scam"` across `"this camera"`).
fn collapsed_tokens(normalized: &str) -> Vec<String> {
    normalized
        .split(is_strong_token_boundary)
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|tok| !tok.is_empty())
        .collect()
}

fn contains_token_aligned_collapsed(tokens: &[String], target_collapsed: &str) -> bool {
    if target_collapsed.is_empty() {
        return false;
    }
    for i in 0..tokens.len() {
        let mut combined = String::new();
        for tok in &tokens[i..] {
            combined.push_str(tok);
            if combined == target_collapsed {
                return true;
            }
            if combined.len() >= target_collapsed.len() || !target_collapsed.starts_with(&combined)
            {
                break;
            }
        }
    }
    false
}

#[derive(Clone)]
pub struct MessageEvalContext<'a> {
    pub raw_content: &'a str,
    pub mention_count: usize,
    pub channel_id: Option<u64>,
    pub parent_channel_id: Option<u64>,
    pub category_id: Option<u64>,
    pub role_ids: &'a [u64],
    /// Optional callback/count representing recent messages in the rule's spam window.
    pub spam_window_counts: &'a (dyn Fn(u64) -> usize + Sync),
}

#[derive(Debug, Clone, Serialize)]
pub struct RuleMatch {
    pub rule_id: i64,
    pub rule_name: String,
    pub rule_type: String,
    pub tier: String,
    pub action: String,
    pub action_duration_minutes: Option<i64>,
    pub track: String,
    pub matched_detail: String,
}

/// Matching data derived from a rule when its guild snapshot is loaded.
pub(super) struct PreparedRule {
    matcher: Matcher,
    pub(super) exempt_channels: Vec<u64>,
    exempt_roles: Vec<u64>,
}

enum Matcher {
    Keywords(Vec<(String, NormalizedMessage)>),
    Regex(Option<Regex>),
    Mentions(usize),
    Spam(usize, u64),
    Links {
        allowlist: bool,
        domains: Vec<String>,
    },
    Unsupported,
}

impl PreparedRule {
    pub(super) fn new(row: &AutomodRuleRow) -> Self {
        let matcher = match row.rule_type.as_str() {
            "keyword" => Matcher::Keywords(
                row.pattern
                    .split([',', '\n'])
                    .filter_map(|term| {
                        let norm = normalize_content(term);
                        (!norm.normalized.is_empty()).then(|| (term.trim().to_owned(), norm))
                    })
                    .collect(),
            ),
            "regex" => Matcher::Regex(get_or_compile_regex(&row.pattern)),
            "mention_limit" => Matcher::Mentions(
                row.parsed_config()
                    .get("max_mentions")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5) as usize,
            ),
            "spam_rate" => {
                let (max, seconds) = spam_rate_rule_params(row);
                Matcher::Spam(max, seconds)
            }
            "link_filter" => Matcher::Links {
                allowlist: row.parsed_config().get("mode").and_then(|v| v.as_str())
                    == Some("allowlist"),
                domains: row
                    .pattern
                    .split([',', '\n'])
                    .map(normalized_rule_domain)
                    .filter(|d| !d.is_empty())
                    .collect(),
            },
            _ => Matcher::Unsupported,
        };
        Self {
            matcher,
            exempt_channels: row.parsed_exempt_channels(),
            exempt_roles: row.parsed_exempt_roles(),
        }
    }

    pub(super) fn spam_params(&self) -> Option<(usize, u64)> {
        match self.matcher {
            Matcher::Spam(count, seconds) => Some((count, seconds)),
            _ => None,
        }
    }

    pub(super) fn exempt(
        &self,
        channel: Option<u64>,
        parent: Option<u64>,
        category: Option<u64>,
        roles: &[u64],
    ) -> bool {
        [channel, parent, category]
            .into_iter()
            .flatten()
            .any(|id| self.exempt_channels.contains(&id))
            || roles.iter().any(|id| self.exempt_roles.contains(id))
    }
}

pub fn is_rule_exempt_for_context(
    rule: &AutomodRuleRow,
    channel_id: Option<u64>,
    parent_channel_id: Option<u64>,
    category_id: Option<u64>,
    role_ids: &[u64],
) -> bool {
    PreparedRule::new(rule).exempt(channel_id, parent_channel_id, category_id, role_ids)
}

pub fn should_record_spam_sample(
    rules: &[AutomodRuleRow],
    is_edit: bool,
    channel_id: Option<u64>,
    parent_channel_id: Option<u64>,
    category_id: Option<u64>,
    role_ids: &[u64],
) -> bool {
    !is_edit
        && rules.iter().any(|r| {
            r.enabled
                && r.rule_type == "spam_rate"
                && !is_rule_exempt_for_context(
                    r,
                    channel_id,
                    parent_channel_id,
                    category_id,
                    role_ids,
                )
        })
}

pub fn spam_rate_rule_params(rule: &AutomodRuleRow) -> (usize, u64) {
    let cfg = rule.parsed_config();
    (
        cfg.get("max_messages")
            .and_then(|v| v.as_u64())
            .unwrap_or(5) as usize,
        cfg.get("window_seconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(10),
    )
}

// Built only if some applicable rule needs them. Shared by all rules for this event.
#[derive(Default)]
pub(super) struct MessageParts {
    tokens: OnceLock<Vec<String>>,
    domains: OnceLock<Vec<String>>,
}

pub(super) fn evaluate_prepared_rule(
    rule: &AutomodRuleRow,
    prepared: &PreparedRule,
    ctx: &MessageEvalContext<'_>,
    norm: &NormalizedMessage,
    parts: &MessageParts,
) -> Option<RuleMatch> {
    if !rule.enabled
        || prepared.exempt(
            ctx.channel_id,
            ctx.parent_channel_id,
            ctx.category_id,
            ctx.role_ids,
        )
    {
        return None;
    }
    let matched_detail = match &prepared.matcher {
        Matcher::Keywords(terms) => terms.iter().find_map(|(label, term)| {
            (contains_word_or_phrase(&norm.normalized, &term.normalized)
                || (!term.collapsed.is_empty()
                    && contains_token_aligned_collapsed(
                        parts
                            .tokens
                            .get_or_init(|| collapsed_tokens(&norm.normalized)),
                        &term.collapsed,
                    )))
            .then(|| format!("Matched keyword `{label}`"))
        }),
        Matcher::Regex(regex) => {
            let re = regex.as_ref()?;
            (re.is_match(ctx.raw_content) || re.is_match(&norm.normalized))
                .then(|| format!("Matched regex `{}`", rule.pattern))
        }
        Matcher::Mentions(max) => (ctx.mention_count > *max)
            .then(|| format!("{} mentions exceeded limit of {max}", ctx.mention_count)),
        Matcher::Spam(max, seconds) => {
            let count = (ctx.spam_window_counts)(*seconds);
            (count > *max).then(|| format!("Sent {count} messages within {seconds}s (limit {max})"))
        }
        Matcher::Links { allowlist, domains } => {
            let hosts = parts
                .domains
                .get_or_init(|| extract_domains(ctx.raw_content));
            hosts
                .iter()
                .find(|host| {
                    domains.iter().any(|domain| domain_matches(host, domain)) != *allowlist
                })
                .map(|host| {
                    if *allowlist {
                        format!("Link domain `{host}` is not on the allowlist")
                    } else {
                        format!("Blocked link domain `{host}`")
                    }
                })
        }
        Matcher::Unsupported => None,
    }?;
    Some(RuleMatch {
        rule_id: rule.id,
        rule_name: rule.name.clone(),
        rule_type: rule.rule_type.clone(),
        tier: rule.tier.clone(),
        action: rule.action.clone(),
        action_duration_minutes: rule.action_duration_minutes,
        track: rule.track.clone(),
        matched_detail,
    })
}

pub fn evaluate_rule(
    rule: &AutomodRuleRow,
    ctx: &MessageEvalContext<'_>,
    norm: &NormalizedMessage,
) -> Option<RuleMatch> {
    evaluate_prepared_rule(
        rule,
        &PreparedRule::new(rule),
        ctx,
        norm,
        &MessageParts::default(),
    )
}

/// Evaluate ad-hoc drafts and simulations which are outside the live guild rule cache.
pub fn evaluate_rules(
    rules: &[AutomodRuleRow],
    ctx: &MessageEvalContext<'_>,
) -> (NormalizedMessage, Vec<RuleMatch>) {
    let norm = normalize_content(ctx.raw_content);
    let parts = MessageParts::default();
    let matches = rules
        .iter()
        .filter_map(|r| evaluate_prepared_rule(r, &PreparedRule::new(r), ctx, &norm, &parts))
        .collect();
    (norm, matches)
}

/// Build an `automod_trigger` Quiet Observation shadow event for a matched rule when a guild
/// is in Rehearsal Mode (pure, zero message deletions, timeouts, warnings, or mod-log posts).
#[allow(clippy::too_many_arguments)]
pub fn build_automod_rehearsal_shadow_event(
    guild_id: u64,
    user_id: u64,
    actor_name: &str,
    channel_id: u64,
    channel_name: &str,
    mod_log_name: Option<&str>,
    is_edit: bool,
    hit: &RuleMatch,
) -> ShadowEventPayload {
    let mod_log = mod_log_name
        .map(|n| format!("#{n}"))
        .unwrap_or_else(|| "#mod-log".to_string());
    let edit_tag = if is_edit { " (edited message)" } else { "" };

    let (severity, action_phrase, mut planned) = match hit.tier.as_str() {
        "shadow" => (
            SEVERITY_INFO,
            "log shadow hit".to_string(),
            vec![format!(
                "Post shadow hit card in {mod_log} (no member action)"
            )],
        ),
        "soft" => (
            SEVERITY_ACTION,
            "delete message & send reminder DM".to_string(),
            vec![
                format!("Delete matched message in #{channel_name}"),
                format!("Send gentle reminder DM to @{actor_name}"),
                format!("Post soft-action summary card in {mod_log}"),
            ],
        ),
        _ => {
            let (phrase, step) = match hit.action.as_str() {
                "timeout" => {
                    let mins = hit.action_duration_minutes.unwrap_or(10).clamp(1, 40_320);
                    (
                        format!("delete message & timeout ({mins}m)"),
                        format!("Timeout @{actor_name} for {mins} minute(s) & record case"),
                    )
                }
                "kick" => (
                    "delete message & kick".to_string(),
                    format!("Send pre-removal DM, kick @{actor_name} & record case"),
                ),
                "ban" => (
                    "delete message & ban".to_string(),
                    format!("Send pre-removal DM, ban @{actor_name} & record case"),
                ),
                _ => (
                    "delete message & warn".to_string(),
                    format!("Record formal warning case & send notice DM to @{actor_name}"),
                ),
            };
            (
                SEVERITY_WARNING,
                phrase,
                vec![
                    format!("Delete matched message in #{channel_name}"),
                    step,
                    format!("Post Automod enforcement card in {mod_log}"),
                ],
            )
        }
    };
    planned.push(format!("Matched: {}", hit.matched_detail));

    ShadowEventPayload::new(
        guild_id,
        EVENT_AUTOMOD_TRIGGER,
        severity,
        format!(
            "Rule \"{}\" would {action_phrase} for @{actor_name} in #{channel_name}{edit_tag}",
            hit.rule_name
        ),
    )
    .actor(user_id, actor_name)
    .channel(Some(channel_id))
    .planned_actions(planned)
    .blocked_reason(
        "Rehearsal Mode active: message left untouched; zero deletions, timeouts, warnings, DMs, or mod-log alerts.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rule(rule_type: &str, pattern: &str, config: serde_json::Value) -> AutomodRuleRow {
        AutomodRuleRow {
            id: 1,
            guild_id: 1,
            name: "Test Rule".to_string(),
            rule_type: rule_type.to_string(),
            pattern: pattern.to_string(),
            config_json: config.to_string(),
            tier: "enforce".to_string(),
            action: "warn".to_string(),
            action_duration_minutes: None,
            track: "content".to_string(),
            exempt_channel_ids: "[]".to_string(),
            exempt_role_ids: "[]".to_string(),
            enabled: true,
            hit_count: 0,
            last_triggered_at: None,
            created_by: 1,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn normalizer_defeats_zero_width_cyrillic_fullwidth_and_spaced_evasion() {
        // Cyrillic `а` + zero-width space + fullwidth `ｍ` + spaced letters
        let tricky = "s\u{200B}c\u{0430}\u{FF4D}  m e r";
        let norm = normalize_content(tricky);
        assert_eq!(norm.normalized, "scam m e r");
        assert_eq!(norm.collapsed, "scammer");

        let rule = sample_rule("keyword", "scammer", serde_json::json!({}));
        let ctx = MessageEvalContext {
            raw_content: tricky,
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        let (_, hits) = evaluate_rules(&[rule], &ctx);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn scunthorpe_and_combining_marks_and_link_evasion_are_handled() {
        // Scunthorpe: "hell" must NOT match "hello" or "shell"; "scam" must NOT match "this camera"
        let hell_rule = sample_rule("keyword", "hell, scam", serde_json::json!({}));
        for safe_text in ["hello everyone!", "nice seashell", "this camera is great"] {
            let ctx = MessageEvalContext {
                raw_content: safe_text,
                mention_count: 0,
                channel_id: None,
                parent_channel_id: None,
                category_id: None,
                role_ids: &[],
                spam_window_counts: &|_| 1,
            };
            assert!(
                evaluate_rules(std::slice::from_ref(&hell_rule), &ctx)
                    .1
                    .is_empty(),
                "false positive on {safe_text:?}"
            );
        }

        // Spaced / punctuated evasion still matches cleanly
        for evasive in ["h e l l", "h.e.l.l", "s-c-a-m", "s c a m"] {
            let ctx = MessageEvalContext {
                raw_content: evasive,
                mention_count: 0,
                channel_id: None,
                parent_channel_id: None,
                category_id: None,
                role_ids: &[],
                spam_window_counts: &|_| 1,
            };
            assert_eq!(
                evaluate_rules(std::slice::from_ref(&hell_rule), &ctx)
                    .1
                    .len(),
                1,
                "missed evasion {evasive:?}"
            );
        }

        // NFD combining marks on <=3-char keyword ("bad")
        let short_rule = sample_rule("keyword", "bad", serde_json::json!({}));
        let nfd_ctx = MessageEvalContext {
            raw_content: "b\u{0301}a\u{0308}d",
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        assert_eq!(evaluate_rules(&[short_rule], &nfd_ctx).1.len(), 1);

        // Link evasion: uppercase scheme, masked markdown link, spoilers/bold, bare discord.com/invite
        let domains = extract_domains(
            "HTTPS://BadSite.com/a [click](https://evil.org/x) ||https://spoiler.net/p|| **Http://Bold.IO** discord.com/invite/abc123",
        );
        for expected in [
            "badsite.com",
            "evil.org",
            "spoiler.net",
            "bold.io",
            "discord.com",
        ] {
            assert!(
                domains.contains(&expected.to_string()),
                "missing {expected} from {domains:?}"
            );
        }
    }

    #[test]
    fn link_filter_supports_blocklist_and_allowlist_and_subdomains() {
        let block = sample_rule(
            "link_filter",
            "badsite.com, discord.gg",
            serde_json::json!({ "mode": "blocklist" }),
        );
        let ctx = MessageEvalContext {
            raw_content: "Join https://sub.badsite.com/free-nitro now!",
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        let (_, hits) = evaluate_rules(&[block], &ctx);
        assert_eq!(hits.len(), 1);

        let allow = sample_rule(
            "link_filter",
            "wlmn.org",
            serde_json::json!({ "mode": "allowlist" }),
        );
        let ok_ctx = MessageEvalContext {
            raw_content: "Read https://docs.wlmn.org/guide",
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&allow), &ok_ctx)
                .1
                .is_empty()
        );
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&allow), &ctx).1.len(),
            1
        );
    }

    #[test]
    fn channel_and_role_exemptions_skip_matching_rules() {
        let mut rule = sample_rule(
            "mention_limit",
            "",
            serde_json::json!({ "max_mentions": 3 }),
        );
        rule.exempt_channel_ids = "[\"999\"]".to_string();
        rule.exempt_role_ids = "[\"777\"]".to_string();

        let exempt_ch = MessageEvalContext {
            raw_content: "hi",
            mention_count: 10,
            channel_id: Some(999),
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&rule), &exempt_ch)
                .1
                .is_empty()
        );

        let exempt_parent = MessageEvalContext {
            raw_content: "hi",
            mention_count: 10,
            channel_id: Some(888),
            parent_channel_id: Some(999),
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&rule), &exempt_parent)
                .1
                .is_empty()
        );

        let exempt_role = MessageEvalContext {
            raw_content: "hi",
            mention_count: 10,
            channel_id: Some(111),
            parent_channel_id: None,
            category_id: None,
            role_ids: &[777],
            spam_window_counts: &|_| 1,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&rule), &exempt_role)
                .1
                .is_empty()
        );

        let normal = MessageEvalContext {
            raw_content: "hi",
            mention_count: 10,
            channel_id: Some(111),
            parent_channel_id: None,
            category_id: None,
            role_ids: &[123],
            spam_window_counts: &|_| 1,
        };
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&rule), &normal).1.len(),
            1
        );
    }

    #[test]
    fn rehearsal_automod_shadow_event_formats_enforce_soft_and_shadow_tiers() {
        let enforce_timeout = RuleMatch {
            rule_id: 7,
            rule_name: "Invite Shield".to_string(),
            rule_type: "link_filter".to_string(),
            tier: "enforce".to_string(),
            action: "timeout".to_string(),
            action_duration_minutes: Some(15),
            track: "spam".to_string(),
            matched_detail: "Blocked link domain `discord.gg`".to_string(),
        };
        let ev = build_automod_rehearsal_shadow_event(
            10,
            99,
            "devon",
            500,
            "general",
            Some("mod-log"),
            false,
            &enforce_timeout,
        );
        assert_eq!(ev.event_type, EVENT_AUTOMOD_TRIGGER);
        assert_eq!(ev.severity, SEVERITY_WARNING);
        assert_eq!(
            ev.summary,
            "Rule \"Invite Shield\" would delete message & timeout (15m) for @devon in #general"
        );
        assert!(
            ev.planned_actions
                .iter()
                .any(|a| a.contains("Delete matched message"))
        );
        assert!(
            ev.planned_actions
                .iter()
                .any(|a| a.contains("Timeout @devon for 15 minute(s)"))
        );

        let soft_hit = RuleMatch {
            tier: "soft".to_string(),
            ..enforce_timeout.clone()
        };
        let soft_ev = build_automod_rehearsal_shadow_event(
            10, 99, "devon", 500, "general", None, true, &soft_hit,
        );
        assert_eq!(soft_ev.severity, SEVERITY_ACTION);
        assert!(soft_ev.summary.contains("(edited message)"));

        let shadow_hit = RuleMatch {
            tier: "shadow".to_string(),
            ..enforce_timeout
        };
        let shadow_ev = build_automod_rehearsal_shadow_event(
            10,
            99,
            "devon",
            500,
            "general",
            None,
            false,
            &shadow_hit,
        );
        assert_eq!(shadow_ev.severity, SEVERITY_INFO);
    }
}
