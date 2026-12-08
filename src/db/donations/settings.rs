use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

use super::{
    DEFAULT_CODE_TTL_MINUTES, DEFAULT_DONATION_URL, DEFAULT_MAX_VERIFY_ATTEMPTS, DonationError,
    DonationResult,
};

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonationSettingsRow {
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    pub donation_url: String,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub supporter_role_id: Option<i64>,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub alert_channel_id: Option<i64>,
    pub self_service_claim_enabled: bool,
    pub auto_revoke_on_refund: bool,
    pub send_confirmation_dm: bool,
    pub code_ttl_minutes: i64,
    pub max_verify_attempts: i64,
    pub updated_at: String,
}

impl DonationSettingsRow {
    pub fn default_for_guild(
        guild_id: u64,
        default_url: &str,
        default_supporter_role: Option<u64>,
    ) -> Self {
        let url = if is_valid_https_url(default_url) {
            default_url.trim().to_string()
        } else {
            DEFAULT_DONATION_URL.to_string()
        };
        Self {
            guild_id: guild_id as i64,
            enabled: false,
            donation_url: url,
            supporter_role_id: default_supporter_role.map(|id| id as i64),
            alert_channel_id: None,
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: true,
            code_ttl_minutes: DEFAULT_CODE_TTL_MINUTES,
            max_verify_attempts: DEFAULT_MAX_VERIFY_ATTEMPTS,
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DonationSettingsUpdate {
    pub enabled: Option<bool>,
    pub donation_url: String,
    pub supporter_role_id: Option<u64>,
    pub alert_channel_id: Option<u64>,
    pub self_service_claim_enabled: bool,
    pub auto_revoke_on_refund: bool,
    pub send_confirmation_dm: bool,
    pub code_ttl_minutes: i64,
    pub max_verify_attempts: i64,
}

fn is_valid_https_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 300 {
        return false;
    }
    match url::Url::parse(trimmed) {
        Ok(parsed) => parsed.scheme() == "https" && parsed.host_str().is_some(),
        Err(_) => false,
    }
}

pub async fn get_settings(
    pool: &PgPool,
    guild_id: u64,
    default_url: &str,
    default_supporter_role: Option<u64>,
) -> DonationResult<DonationSettingsRow> {
    let existing: Option<DonationSettingsRow> = sqlx::query_as(
        r#"
        SELECT guild_id, COALESCE(enabled, FALSE) AS enabled, donation_url, supporter_role_id, alert_channel_id,
               self_service_claim_enabled, auto_revoke_on_refund, send_confirmation_dm,
               code_ttl_minutes, max_verify_attempts, updated_at
        FROM donation_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(existing.unwrap_or_else(|| {
        DonationSettingsRow::default_for_guild(guild_id, default_url, default_supporter_role)
    }))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &DonationSettingsUpdate,
) -> DonationResult<DonationSettingsRow> {
    let url = update.donation_url.trim();
    if !is_valid_https_url(url) {
        return Err(DonationError::Validation(
            "Donation URL must be a valid https:// URL (max 300 characters).".to_string(),
        ));
    }
    if !(5..=60).contains(&update.code_ttl_minutes) {
        return Err(DonationError::Validation(
            "Verification code TTL must be between 5 and 60 minutes.".to_string(),
        ));
    }
    if !(1..=10).contains(&update.max_verify_attempts) {
        return Err(DonationError::Validation(
            "Max verification attempts must be between 1 and 10.".to_string(),
        ));
    }

    let row: DonationSettingsRow = sqlx::query_as(
        r#"
        INSERT INTO donation_settings (
            guild_id, enabled, donation_url, supporter_role_id, alert_channel_id,
            self_service_claim_enabled, auto_revoke_on_refund, send_confirmation_dm,
            code_ttl_minutes, max_verify_attempts, updated_at
        )
        VALUES ($1, COALESCE($10, FALSE), $2, $3, $4, $5, $6, $7, $8, $9, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled                    = COALESCE($10, donation_settings.enabled),
            donation_url               = EXCLUDED.donation_url,
            supporter_role_id          = EXCLUDED.supporter_role_id,
            alert_channel_id           = EXCLUDED.alert_channel_id,
            self_service_claim_enabled = EXCLUDED.self_service_claim_enabled,
            auto_revoke_on_refund      = EXCLUDED.auto_revoke_on_refund,
            send_confirmation_dm       = EXCLUDED.send_confirmation_dm,
            code_ttl_minutes           = EXCLUDED.code_ttl_minutes,
            max_verify_attempts        = EXCLUDED.max_verify_attempts,
            updated_at                 = utc_now_iso()
        RETURNING guild_id, COALESCE(enabled, FALSE) AS enabled, donation_url, supporter_role_id, alert_channel_id,
                  self_service_claim_enabled, auto_revoke_on_refund, send_confirmation_dm,
                  code_ttl_minutes, max_verify_attempts, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(url)
    .bind(update.supporter_role_id.map(|id| id as i64))
    .bind(update.alert_channel_id.map(|id| id as i64))
    .bind(update.self_service_claim_enabled)
    .bind(update.auto_revoke_on_refund)
    .bind(update.send_confirmation_dm)
    .bind(update.code_ttl_minutes)
    .bind(update.max_verify_attempts)
    .bind(update.enabled)
    .fetch_one(pool)
    .await?;

    Ok(row)
}
