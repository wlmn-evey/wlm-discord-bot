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

pub(crate) fn clean_optional_emoji(raw: Option<&str>) -> OnboardingResult<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => {
            if s.chars().count() > 16 {
                return Err(OnboardingError::Validation(
                    "Emoji must be 16 characters or fewer.".into(),
                ));
            }
            if s.chars().any(char::is_control) {
                return Err(OnboardingError::Validation(
                    "Emoji cannot contain control characters.".into(),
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
