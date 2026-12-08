//! Safe 64-bit Discord snowflake parsing/serialization and UTF-8-safe text helpers.

use std::borrow::Cow;
use std::num::NonZeroU64;

use serde::Serializer;

use crate::config::PLACEHOLDER_ID;

pub fn serialize_i64<S>(val: &i64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&val.to_string())
}

pub fn serialize_opt_i64<S>(val: &Option<i64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match val {
        Some(v) => serializer.serialize_some(&v.to_string()),
        None => serializer.serialize_none(),
    }
}

/// Strictly parse a Discord snowflake string into a `NonZeroU64` safe for PostgreSQL `BIGINT` (`<= i64::MAX`)
/// and guaranteed non-zero / non-placeholder (preventing `serenity::model::id::*::new(0)` panics).
pub fn parse_snowflake(raw: &str) -> Result<NonZeroU64, &'static str> {
    let trimmed = raw.trim();
    let parsed: u64 = trimmed
        .parse()
        .map_err(|_| "must be a positive numeric Discord snowflake ID")?;
    if parsed == 0 {
        return Err("Discord snowflake ID cannot be 0");
    }
    if parsed == PLACEHOLDER_ID {
        return Err("Discord snowflake ID cannot be the placeholder value");
    }
    if parsed > i64::MAX as u64 {
        return Err("Discord snowflake ID exceeds valid 63-bit integer range");
    }
    NonZeroU64::new(parsed).ok_or("Discord snowflake ID cannot be 0")
}

/// Safely convert a stored PostgreSQL `BIGINT` (`i64`) back into a `NonZeroU64` (returns `None` for `<= 0`).
pub fn from_db_id(raw: i64) -> Option<NonZeroU64> {
    if raw <= 0 {
        None
    } else {
        NonZeroU64::new(raw as u64)
    }
}

/// Safely truncate a string to at most `max_chars` Unicode scalar values, appending `...` if shortened.
pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let prefix: String = input.chars().take(max_chars - 3).collect();
    format!("{prefix}...")
}

/// Safely keep the trailing `max_chars` Unicode scalar values of a string, prepending `...\n` if trimmed.
pub fn tail_chars(input: &str, max_chars: usize) -> String {
    let total = input.chars().count();
    if total <= max_chars {
        return input.to_string();
    }
    if max_chars <= 4 {
        let skip = total.saturating_sub(max_chars);
        return input.chars().skip(skip).collect();
    }
    let keep = max_chars - 4;
    let skip = total.saturating_sub(keep);
    let suffix: String = input.chars().skip(skip).collect();
    format!("...\n{suffix}")
}

/// Strip all embedded NUL characters (`\0` / `U+0000`) from a string without allocating when clean.
/// PostgreSQL rejects `0x00` in UTF-8 `TEXT` columns with SQLSTATE `22021`, whereas Discord and
/// JSON permit `\u0000` — stripping NUL bytes prevents silent audit/tempban loss and HTTP 500s.
pub fn strip_nul_bytes(input: &str) -> Cow<'_, str> {
    if input.contains('\0') {
        Cow::Owned(input.replace('\0', ""))
    } else {
        Cow::Borrowed(input)
    }
}

/// Safely normalize a moderation reason or note: strips embedded NUL bytes, trims whitespace,
/// falls back to `"No reason provided"` if empty (preventing Discord HTTP 400 on empty embed
/// fields), and truncates cleanly on a UTF-8 char boundary (clamping fallback strictly to `max_chars`).
pub fn normalize_reason(input: &str, max_chars: usize) -> String {
    let cleaned = strip_nul_bytes(input);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        truncate_chars("No reason provided", max_chars)
    } else {
        truncate_chars(trimmed, max_chars)
    }
}

/// Convert an ISO-8601 / RFC 3339 timestamp string into a Discord dynamic relative timestamp (`<t:UNIX:R>`),
/// falling back gracefully to inline code if parsing fails.
pub fn format_discord_timestamp(iso: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        return format!("<t:{}:R>", dt.timestamp());
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%d %H:%M:%S") {
        return format!("<t:{}:R>", naive.and_utc().timestamp());
    }
    format!("`{iso}`")
}

#[cfg(test)]
mod tests {
    use serde::Serialize;

    use super::*;

    #[derive(Serialize)]
    struct Sample {
        #[serde(serialize_with = "super::serialize_i64")]
        guild_id: i64,
        #[serde(serialize_with = "super::serialize_opt_i64")]
        channel_id: Option<i64>,
        #[serde(serialize_with = "super::serialize_opt_i64")]
        empty_id: Option<i64>,
    }

    #[test]
    fn preserves_full_64bit_discord_snowflake_precision() {
        let s = Sample {
            guild_id: 1_382_491_029_384_756_289,
            channel_id: Some(1_382_491_029_384_756_999),
            empty_id: None,
        };
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["guild_id"], "1382491029384756289");
        assert_eq!(json["channel_id"], "1382491029384756999");
        assert!(json["empty_id"].is_null());
    }

    #[test]
    fn rejects_zero_placeholder_and_overflow_snowflakes() {
        assert!(parse_snowflake("0").is_err());
        assert!(parse_snowflake("1234567890").is_err());
        assert!(parse_snowflake(&u64::MAX.to_string()).is_err());
        assert!(parse_snowflake("-5").is_err());
        assert_eq!(
            parse_snowflake("1382491029384756289").unwrap().get(),
            1_382_491_029_384_756_289
        );
        assert!(from_db_id(0).is_none());
        assert!(from_db_id(-1).is_none());
    }

    #[test]
    fn utf8_truncation_never_panics_on_multibyte_emojis() {
        let emojis = "🍅✨🔥🎉".repeat(50);
        let head = truncate_chars(&emojis, 15);
        assert!(head.chars().count() <= 15);
        assert!(head.ends_with("..."));

        let tail = tail_chars(&emojis, 20);
        assert!(tail.chars().count() <= 20);
        assert!(tail.starts_with("...\n"));
    }

    #[test]
    fn tail_chars_and_normalize_reason_strictly_respect_small_max_chars() {
        for max in 0..=8 {
            let tail = tail_chars("abcdefghijklmno", max);
            assert!(
                tail.chars().count() <= max,
                "tail_chars exceeded max={max}: got {tail:?}"
            );
            let emoji_tail = tail_chars("🍅✨🔥🎉🌟💫", max);
            assert!(
                emoji_tail.chars().count() <= max,
                "emoji tail_chars exceeded max={max}: got {emoji_tail:?}"
            );
            let blank_reason = normalize_reason("   \t\n ", max);
            assert!(
                blank_reason.chars().count() <= max,
                "normalize_reason fallback exceeded max={max}: got {blank_reason:?}"
            );
        }
        assert_eq!(tail_chars("abcdef", 0), "");
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("abcdef", 4), "cdef");
        assert_eq!(tail_chars("abcdef", 5), "...\nf");
        assert_eq!(normalize_reason("", 10).chars().count(), 10);
        assert_eq!(normalize_reason("", 50), "No reason provided");
    }

    #[test]
    fn strip_nul_bytes_and_normalize_reason_eliminate_embedded_nuls() {
        assert!(matches!(
            strip_nul_bytes("clean text"),
            Cow::Borrowed("clean text")
        ));
        assert_eq!(strip_nul_bytes("Spam\0paste\0!"), "Spampaste!");
        assert_eq!(normalize_reason("Spam\0paste", 100), "Spampaste");
        assert_eq!(normalize_reason("  \0\0\t\0  ", 100), "No reason provided");
        assert_eq!(normalize_reason("\0  🍅\0hello\0  ", 50), "🍅hello");
        assert!(!normalize_reason("bad\0input", 5).contains('\0'));
    }
}
