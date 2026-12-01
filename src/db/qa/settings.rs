use sqlx::SqlitePool;

use super::{QaError, QaResult, QaSettingsRow};

#[derive(Debug, Clone)]
pub struct QaSettingsUpdate {
    pub enabled: bool,
    pub mod_alert_channel_id: Option<u64>,
    pub helper_channel_id: Option<u64>,
    pub helper_role_id: Option<u64>,
    pub escalation_enabled: bool,
    pub xp_awards_enabled: bool,
    pub xp_accepted_answer: i64,
    pub xp_highly_voted_question: i64,
    pub xp_highly_voted_answer: i64,
    pub highly_voted_question_threshold: i64,
    pub highly_voted_answer_threshold: i64,
    pub questions_per_day: i64,
    pub answers_per_day: i64,
}

impl QaSettingsUpdate {
    pub fn validate(&self) -> QaResult<()> {
        if !(1..=1000).contains(&self.xp_accepted_answer) {
            return Err(QaError::Validation(
                "Accepted-answer XP must be between 1 and 1000.".to_string(),
            ));
        }
        if !(1..=1000).contains(&self.xp_highly_voted_question) {
            return Err(QaError::Validation(
                "Highly-voted question XP must be between 1 and 1000.".to_string(),
            ));
        }
        if !(1..=1000).contains(&self.xp_highly_voted_answer) {
            return Err(QaError::Validation(
                "Highly-voted answer XP must be between 1 and 1000.".to_string(),
            ));
        }
        if !(1..=500).contains(&self.highly_voted_question_threshold) {
            return Err(QaError::Validation(
                "Highly-voted question vote threshold must be between 1 and 500.".to_string(),
            ));
        }
        if !(1..=500).contains(&self.highly_voted_answer_threshold) {
            return Err(QaError::Validation(
                "Highly-voted answer vote threshold must be between 1 and 500.".to_string(),
            ));
        }
        if !(1..=100).contains(&self.questions_per_day) {
            return Err(QaError::Validation(
                "Questions per day limit must be between 1 and 100.".to_string(),
            ));
        }
        if !(1..=200).contains(&self.answers_per_day) {
            return Err(QaError::Validation(
                "Answers per day limit must be between 1 and 200.".to_string(),
            ));
        }
        Ok(())
    }
}

pub async fn get_settings(pool: &SqlitePool, guild_id: u64) -> QaResult<QaSettingsRow> {
    let row: Option<QaSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id,
            CAST(enabled AS BOOLEAN) AS enabled,
            mod_alert_channel_id,
            helper_channel_id,
            helper_role_id,
            CAST(escalation_enabled AS BOOLEAN) AS escalation_enabled,
            CAST(xp_awards_enabled AS BOOLEAN) AS xp_awards_enabled,
            xp_accepted_answer,
            xp_highly_voted_question,
            xp_highly_voted_answer,
            highly_voted_question_threshold,
            highly_voted_answer_threshold,
            questions_per_day,
            answers_per_day,
            updated_at
        FROM qa_settings
        WHERE guild_id = ?
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or_else(|| QaSettingsRow::defaults_for(guild_id)))
}

pub async fn upsert_settings(
    pool: &SqlitePool,
    guild_id: u64,
    update: &QaSettingsUpdate,
) -> QaResult<QaSettingsRow> {
    update.validate()?;

    sqlx::query(
        r#"
        INSERT INTO qa_settings (
            guild_id,
            enabled,
            mod_alert_channel_id,
            helper_channel_id,
            helper_role_id,
            escalation_enabled,
            xp_awards_enabled,
            xp_accepted_answer,
            xp_highly_voted_question,
            xp_highly_voted_answer,
            highly_voted_question_threshold,
            highly_voted_answer_threshold,
            questions_per_day,
            answers_per_day,
            updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        ON CONFLICT(guild_id) DO UPDATE SET
            enabled = excluded.enabled,
            mod_alert_channel_id = excluded.mod_alert_channel_id,
            helper_channel_id = excluded.helper_channel_id,
            helper_role_id = excluded.helper_role_id,
            escalation_enabled = excluded.escalation_enabled,
            xp_awards_enabled = excluded.xp_awards_enabled,
            xp_accepted_answer = excluded.xp_accepted_answer,
            xp_highly_voted_question = excluded.xp_highly_voted_question,
            xp_highly_voted_answer = excluded.xp_highly_voted_answer,
            highly_voted_question_threshold = excluded.highly_voted_question_threshold,
            highly_voted_answer_threshold = excluded.highly_voted_answer_threshold,
            questions_per_day = excluded.questions_per_day,
            answers_per_day = excluded.answers_per_day,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        "#,
    )
    .bind(guild_id as i64)
    .bind(if update.enabled { 1i64 } else { 0i64 })
    .bind(update.mod_alert_channel_id.map(|id| id as i64))
    .bind(update.helper_channel_id.map(|id| id as i64))
    .bind(update.helper_role_id.map(|id| id as i64))
    .bind(if update.escalation_enabled {
        1i64
    } else {
        0i64
    })
    .bind(if update.xp_awards_enabled { 1i64 } else { 0i64 })
    .bind(update.xp_accepted_answer)
    .bind(update.xp_highly_voted_question)
    .bind(update.xp_highly_voted_answer)
    .bind(update.highly_voted_question_threshold)
    .bind(update.highly_voted_answer_threshold)
    .bind(update.questions_per_day)
    .bind(update.answers_per_day)
    .execute(pool)
    .await?;

    get_settings(pool, guild_id).await
}
