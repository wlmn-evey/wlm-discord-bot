pub mod backfill;
pub mod census;
pub mod checkins;
pub mod self_roles;
pub mod welcome_queue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    AlreadyClaimedBy(u64),
    Database(String),
}

impl OnboardingError {
    /// Safe message suitable for surfacing directly to Discord members without leaking raw SQL errors.
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) => m.clone(),
            Self::AlreadyClaimedBy(uid) => {
                format!("This member is already claimed by user {uid}.")
            }
            Self::Database(_) => {
                "Something went wrong saving that right now. Please try again in a moment."
                    .to_string()
            }
        }
    }
}

impl std::fmt::Display for OnboardingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Database(m) => {
                f.write_str(m)
            }
            Self::AlreadyClaimedBy(uid) => {
                write!(f, "This member is already claimed by user {uid}.")
            }
        }
    }
}

impl std::error::Error for OnboardingError {}

impl From<sqlx::Error> for OnboardingError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db_err) = &err
            && db_err.code().as_deref() == Some("23505")
        {
            return Self::Conflict("An entry with that name or role already exists.".into());
        }
        Self::Database(err.to_string())
    }
}

pub type OnboardingResult<T> = Result<T, OnboardingError>;

/// Parse a Discord custom emoji token `<:name:id>` or `<a:name:id>` into `(animated, name, id)`.
pub fn parse_custom_emoji_parts(raw: &str) -> Option<(bool, &str, u64)> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > 64 {
        return None;
    }
    let (animated, rest) = if let Some(r) = trimmed.strip_prefix("<a:") {
        (true, r)
    } else {
        (false, trimmed.strip_prefix("<:")?)
    };
    let inner = rest.strip_suffix('>')?;
    let (name, id_str) = inner.split_once(':')?;
    if name.len() < 2
        || name.len() > 32
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    if !(17..=20).contains(&id_str.len()) || !id_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = id_str.parse::<u64>().ok()?;
    if id == 0 || id > i64::MAX as u64 {
        return None;
    }
    Some((animated, name, id))
}

fn is_emoji_base_codepoint(code: u32) -> bool {
    matches!(
        code,
        0x00A9 | 0x00AE | 0x203C..=0x2B55 | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x1F000..=0x1FAFF
    )
}

fn is_emoji_sequence_codepoint(code: u32) -> bool {
    is_emoji_base_codepoint(code) || matches!(code, 0x200D | 0xFE0E..=0xFE0F | 0xE0020..=0xE007F)
}

/// Returns `true` when `raw` is a plausible Unicode emoji (including ZWJ sequences, variation
/// selectors, regional-indicator flags, skin tones, and keycaps like `1️⃣`), rejecting plain
/// ASCII text, `:shortcodes:`, whitespace, and control characters that Discord rejects with 50035.
pub fn is_valid_unicode_emoji(raw: &str) -> bool {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > 16 {
        return false;
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.iter().any(|c| c.is_ascii()) {
        // The only valid Discord Unicode emojis containing ASCII are keycap sequences:
        // `[0-9#*] + optional U+FE0F + U+20E3`.
        let valid_base = matches!(chars[0], '0'..='9' | '#' | '*');
        return valid_base
            && ((chars.len() == 2 && chars[1] == '\u{20E3}')
                || (chars.len() == 3 && chars[1] == '\u{FE0F}' && chars[2] == '\u{20E3}'));
    }
    let mut has_base = false;
    for ch in chars {
        let code = ch as u32;
        if !is_emoji_sequence_codepoint(code) {
            return false;
        }
        if is_emoji_base_codepoint(code) {
            has_base = true;
        }
    }
    has_base
}

pub fn clean_optional_emoji(raw: Option<&str>) -> OnboardingResult<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => {
            if s.chars().any(char::is_control) {
                return Err(OnboardingError::Validation(
                    "Emoji cannot contain control characters.".into(),
                ));
            }
            if parse_custom_emoji_parts(s).is_some() {
                return Ok(Some(s.to_string()));
            }
            if s.starts_with("<:") || s.starts_with("<a:") {
                return Err(OnboardingError::Validation(
                    "Custom Discord emoji must use `<:name:id>` or `<a:name:id>` format (64 characters or fewer)."
                        .into(),
                ));
            }
            if s.chars().count() > 16 {
                return Err(OnboardingError::Validation(
                    "Unicode emoji must be 16 characters or fewer (or use a custom Discord emoji like `<:name:id>`)."
                        .into(),
                ));
            }
            if !is_valid_unicode_emoji(s) {
                return Err(OnboardingError::Validation(
                    "Emoji must be a valid Unicode emoji or Discord custom emoji `<:name:id>` (not plain text or :shortcode:)."
                        .into(),
                ));
            }
            Ok(Some(s.to_string()))
        }
    }
}

pub(crate) fn validate_selection_mode(
    mode: &str,
    max_selections: i32,
) -> OnboardingResult<(String, i32)> {
    let normalized = mode.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "single" => Ok(("single".into(), 1)),
        "multi" => {
            if !(1..=25).contains(&max_selections) {
                return Err(OnboardingError::Validation(
                    "Max selections must be between 1 and 25.".into(),
                ));
            }
            Ok(("multi".into(), max_selections))
        }
        _ => Err(OnboardingError::Validation(
            "Selection mode must be 'single' or 'multi'.".into(),
        )),
    }
}
