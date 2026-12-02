use serde::Serialize;

use crate::db::automod::{AutomodRuleRow, compile_safe_automod_regex};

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
        | 0x034F            // combining grapheme joiner
        | 0x061C            // arabic letter mark
        | 0x180E            // mongolian vowel separator
        | 0x200B..=0x200F   // zero-width space/joiners/marks
        | 0x202A..=0x202E   // bidi embeddings/overrides
        | 0x2060..=0x206F   // word joiner & bidi isolates
        | 0xFE00..=0xFE0F   // variation selectors
        | 0xFEFF            // BOM
    )
}

/// Fold common Unicode confusables, fullwidth forms, mathematical alphanumeric styles,
/// accented Latin letters, and Cyrillic/Greek homoglyphs down to lowercase ASCII.
fn fold_confusable_char(c: char) -> Option<char> {
    if is_invisible_evasion_char(c) {
        return None;
    }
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

    // Common Latin accents, Cyrillic homoglyphs, Greek homoglyphs & circled/small-cap forms
    let mapped = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å'
        | 'а' | 'А' | 'α' | 'Α' | 'ᴀ' | '@' => 'a',
        'в' | 'В' | 'β' | 'Β' | 'ʙ' => 'b',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'Ç' | 'Ć' | 'Č' | 'с' | 'С' | 'ϲ' | 'ᴄ' => 'c',
        'ď' | 'đ' | 'Ď' | 'Đ' | 'ԁ' | 'ᴅ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'È' | 'É' | 'Ê' | 'Ë' | 'е' | 'Е'
        | 'ё' | 'Ё' | 'ε' | 'Ε' | 'ᴇ' => 'e',
        'ғ' | 'ꜰ' => 'f',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ɢ' => 'g',
        'ĥ' | 'ħ' | 'н' | 'Н' | 'һ' | 'Η' | 'ʜ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'Ì' | 'Í' | 'Î' | 'Ï' | 'і' | 'І'
        | 'ї' | 'Ї' | 'ι' | 'Ι' | 'ɪ' | '¡' => 'i',
        'ĵ' | 'ј' | 'Ј' | 'ᴊ' => 'j',
        'ķ' | 'к' | 'К' | 'κ' | 'Κ' | 'ᴋ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' | 'ʟ' | 'ℓ' => 'l',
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
        other => other.to_ascii_lowercase(),
    };
    Some(mapped)
}

/// Normalize text to defeat zero-width injection, Unicode homoglyphs, fullwidth/math fonts,
/// diacritics, and spaced-out characters (`b a d` / `b.a.d`).
pub fn normalize_content(raw: &str) -> NormalizedMessage {
    let mut normalized = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        let Some(folded) = fold_confusable_char(ch) else {
            continue;
        };
        if folded.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(folded);
            prev_space = false;
        }
    }
    let normalized = normalized.trim().to_string();
    let collapsed: String = normalized
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    NormalizedMessage {
        normalized,
        collapsed,
    }
}

/// Extract normalized hostnames from `http://`, `https://`, or bare `discord.gg/...` links in text.
pub fn extract_domains(raw: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for token in raw.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| {
            matches!(
                c,
                '<' | '>' | '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';'
            )
        });
        let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            trimmed.to_string()
        } else if trimmed.to_ascii_lowercase().starts_with("discord.gg/")
            || trimmed.to_ascii_lowercase().starts_with("www.")
        {
            format!("https://{trimmed}")
        } else {
            continue;
        };
        if let Ok(parsed) = url::Url::parse(&candidate)
            && let Some(host) = parsed.host_str()
        {
            let h = host.trim_end_matches('.').to_ascii_lowercase();
            if !h.is_empty() && !hosts.contains(&h) {
                hosts.push(h);
            }
        }
    }
    hosts
}

fn domain_matches(host: &str, rule_domain: &str) -> bool {
    let clean_rule = rule_domain
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("*.")
        .split('/')
        .next()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean_rule.is_empty() {
        return false;
    }
    host == clean_rule || host.ends_with(&format!(".{clean_rule}"))
}

fn contains_word_or_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_idx = abs + nlen;
        let after_ok = after_idx >= bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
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

#[derive(Clone)]
pub struct MessageEvalContext<'a> {
    pub raw_content: &'a str,
    pub mention_count: usize,
    pub channel_id: Option<u64>,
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

/// Evaluate a single automod rule against a message (skipping exempt channels/roles).
pub fn evaluate_rule(
    rule: &AutomodRuleRow,
    ctx: &MessageEvalContext<'_>,
    norm: &NormalizedMessage,
) -> Option<RuleMatch> {
    if !rule.enabled {
        return None;
    }
    if let Some(cid) = ctx.channel_id
        && rule.parsed_exempt_channels().contains(&cid)
    {
        return None;
    }
    let exempt_roles = rule.parsed_exempt_roles();
    if !exempt_roles.is_empty() && ctx.role_ids.iter().any(|r| exempt_roles.contains(r)) {
        return None;
    }

    let cfg = rule.parsed_config();
    let detail: Option<String> = match rule.rule_type.as_str() {
        "keyword" => {
            let mut hit = None;
            for raw_term in rule.pattern.split([',', '\n']) {
                let term_norm = normalize_content(raw_term);
                if term_norm.normalized.is_empty() {
                    continue;
                }
                if contains_word_or_phrase(&norm.normalized, &term_norm.normalized)
                    || (term_norm.collapsed.len() >= 4
                        && norm.collapsed.contains(&term_norm.collapsed))
                {
                    hit = Some(format!("Matched keyword `{}`", raw_term.trim()));
                    break;
                }
            }
            hit
        }
        "regex" => {
            let re = compile_safe_automod_regex(&rule.pattern).ok()?;
            if re.is_match(ctx.raw_content) || re.is_match(&norm.normalized) {
                Some(format!("Matched regex `{}`", rule.pattern))
            } else {
                None
            }
        }
        "mention_limit" => {
            let max_mentions = cfg
                .get("max_mentions")
                .and_then(|v| v.as_u64())
                .unwrap_or(5) as usize;
            if ctx.mention_count > max_mentions {
                Some(format!(
                    "{} mentions exceeded limit of {max_mentions}",
                    ctx.mention_count
                ))
            } else {
                None
            }
        }
        "spam_rate" => {
            let max_messages = cfg
                .get("max_messages")
                .and_then(|v| v.as_u64())
                .unwrap_or(5) as usize;
            let window_secs = cfg
                .get("window_seconds")
                .and_then(|v| v.as_u64())
                .unwrap_or(10);
            let count = (ctx.spam_window_counts)(window_secs);
            if count >= max_messages {
                Some(format!(
                    "Sent {count} messages within {window_secs}s (limit {max_messages})"
                ))
            } else {
                None
            }
        }
        "link_filter" => {
            let hosts = extract_domains(ctx.raw_content);
            if hosts.is_empty() {
                None
            } else {
                let mode = cfg
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("blocklist");
                let listed: Vec<&str> = rule
                    .pattern
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if mode == "allowlist" {
                    hosts
                        .iter()
                        .find(|h| !listed.iter().any(|d| domain_matches(h, d)))
                        .map(|h| format!("Link domain `{h}` is not on the allowlist"))
                } else {
                    hosts
                        .iter()
                        .find(|h| listed.iter().any(|d| domain_matches(h, d)))
                        .map(|h| format!("Blocked link domain `{h}`"))
                }
            }
        }
        _ => None,
    };

    detail.map(|matched_detail| RuleMatch {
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

/// Evaluate all enabled rules and return every match alongside the normalized message representation.
pub fn evaluate_rules(
    rules: &[AutomodRuleRow],
    ctx: &MessageEvalContext<'_>,
) -> (NormalizedMessage, Vec<RuleMatch>) {
    let norm = normalize_content(ctx.raw_content);
    let matches = rules
        .iter()
        .filter_map(|r| evaluate_rule(r, ctx, &norm))
        .collect();
    (norm, matches)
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
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        let (_, hits) = evaluate_rules(&[rule], &ctx);
        assert_eq!(hits.len(), 1);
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
            role_ids: &[],
            spam_window_counts: &|_| 1,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&rule), &exempt_ch)
                .1
                .is_empty()
        );

        let exempt_role = MessageEvalContext {
            raw_content: "hi",
            mention_count: 10,
            channel_id: Some(111),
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
            role_ids: &[123],
            spam_window_counts: &|_| 1,
        };
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&rule), &normal).1.len(),
            1
        );
    }
}
