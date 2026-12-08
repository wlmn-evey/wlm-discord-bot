use sqlx::PgPool;

use super::{QaError, QaResult, QaSettingsRow};

#[derive(Debug, Clone)]
pub struct QaSettingsUpdate {
    pub enabled: bool,
    pub public_web_enabled: bool,
    pub mod_alert_channel_id: Option<u64>,
    pub helper_channel_id: Option<u64>,
    pub helper_role_id: Option<u64>,
    pub default_forum_channel_id: Option<u64>,
    pub forum_sync_enabled: bool,
    pub forum_auto_archive_on_close: bool,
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

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> QaResult<QaSettingsRow> {
    let row: Option<QaSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id,
            enabled,
            public_web_enabled,
            mod_alert_channel_id,
            helper_channel_id,
            helper_role_id,
            default_forum_channel_id,
            forum_sync_enabled,
            forum_auto_archive_on_close,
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
        FROM qa_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    if let Some(existing) = row {
        return Ok(existing);
    }
    if crate::db::guilds::is_registered_non_primary_guild(pool, guild_id).await {
        return Ok(QaSettingsRow::defaults_for_new_guild(guild_id));
    }
    Ok(QaSettingsRow::defaults_for(guild_id))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &QaSettingsUpdate,
) -> QaResult<QaSettingsRow> {
    update.validate()?;

    sqlx::query(
        r#"
        INSERT INTO qa_settings (
            guild_id,
            enabled,
            public_web_enabled,
            mod_alert_channel_id,
            helper_channel_id,
            helper_role_id,
            default_forum_channel_id,
            forum_sync_enabled,
            forum_auto_archive_on_close,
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
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, utc_now_iso())
        ON CONFLICT(guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            public_web_enabled = EXCLUDED.public_web_enabled,
            mod_alert_channel_id = EXCLUDED.mod_alert_channel_id,
            helper_channel_id = EXCLUDED.helper_channel_id,
            helper_role_id = EXCLUDED.helper_role_id,
            default_forum_channel_id = EXCLUDED.default_forum_channel_id,
            forum_sync_enabled = EXCLUDED.forum_sync_enabled,
            forum_auto_archive_on_close = EXCLUDED.forum_auto_archive_on_close,
            escalation_enabled = EXCLUDED.escalation_enabled,
            xp_awards_enabled = EXCLUDED.xp_awards_enabled,
            xp_accepted_answer = EXCLUDED.xp_accepted_answer,
            xp_highly_voted_question = EXCLUDED.xp_highly_voted_question,
            xp_highly_voted_answer = EXCLUDED.xp_highly_voted_answer,
            highly_voted_question_threshold = EXCLUDED.highly_voted_question_threshold,
            highly_voted_answer_threshold = EXCLUDED.highly_voted_answer_threshold,
            questions_per_day = EXCLUDED.questions_per_day,
            answers_per_day = EXCLUDED.answers_per_day,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.enabled)
    .bind(update.public_web_enabled)
    .bind(update.mod_alert_channel_id.map(|id| id as i64))
    .bind(update.helper_channel_id.map(|id| id as i64))
    .bind(update.helper_role_id.map(|id| id as i64))
    .bind(update.default_forum_channel_id.map(|id| id as i64))
    .bind(update.forum_sync_enabled)
    .bind(update.forum_auto_archive_on_close)
    .bind(update.escalation_enabled)
    .bind(update.xp_awards_enabled)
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
