use std::path::Path;

use anyhow::{Context, bail};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::info;

use crate::db::sam::UpsertSamReport;

const SHEETS_SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

pub const HEADER_ROW: [&str; 13] = [
    "Channel ID",
    "Channel Name",
    "Category",
    "Has Topic",
    "Has Pinned Messages",
    "Naming Convention OK",
    "Permissions OK",
    "Last Message Timestamp",
    "Message Count (14d)",
    "Is Under-utilized",
    "Moderation Actions",
    "Health Score",
    "Last Updated",
];

#[derive(Debug, Deserialize)]
struct ServiceAccountKey {
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    DEFAULT_TOKEN_URI.to_string()
}

#[derive(Debug, Serialize)]
struct JwtClaims {
    iss: String,
    scope: String,
    aud: String,
    iat: i64,
    exp: i64,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default = "default_expires_in")]
    expires_in: i64,
}

fn default_expires_in() -> i64 {
    3600
}

#[derive(Debug, Clone)]
struct CachedToken {
    access_token: String,
    expires_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct SpreadsheetMeta {
    #[serde(default)]
    sheets: Vec<SheetEntry>,
}

#[derive(Debug, Deserialize)]
struct SheetEntry {
    properties: SheetProperties,
}

#[derive(Debug, Deserialize)]
struct SheetProperties {
    title: String,
}

/// Lightweight async Google Sheets v4 client authenticated via a GCP service account JSON file.
pub struct GoogleSheetsClient {
    http: reqwest::Client,
    key: ServiceAccountKey,
    token_cache: RwLock<Option<CachedToken>>,
}

impl GoogleSheetsClient {
    pub async fn from_file(http: reqwest::Client, path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let content = tokio::fs::read_to_string(path.as_ref())
            .await
            .with_context(|| format!("failed to read service account file {:?}", path.as_ref()))?;
        let key: ServiceAccountKey =
            serde_json::from_str(&content).context("invalid GCP service account JSON structure")?;
        Ok(Self {
            http,
            key,
            token_cache: RwLock::new(None),
        })
    }

    async fn get_access_token(&self) -> anyhow::Result<String> {
        {
            let guard = self.token_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.expires_at > Utc::now() + Duration::seconds(60)
            {
                return Ok(cached.access_token.clone());
            }
        }

        let now = Utc::now().timestamp();
        let claims = JwtClaims {
            iss: self.key.client_email.clone(),
            scope: SHEETS_SCOPE.to_string(),
            aud: self.key.token_uri.clone(),
            iat: now,
            exp: now + 3600,
        };

        let encoding_key = EncodingKey::from_rsa_pem(self.key.private_key.as_bytes())
            .context("failed to parse service account RSA private key")?;
        let assertion =
            jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &encoding_key)
                .context("failed to sign Google OAuth2 JWT assertion")?;

        let resp = self
            .http
            .post(&self.key.token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .context("failed to request Google OAuth2 access token")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("Google token exchange failed ({status}): {body}");
        }

        let token: TokenResponse = resp
            .json()
            .await
            .context("failed to parse Google OAuth2 token response")?;

        let expires_at = Utc::now() + Duration::seconds(token.expires_in.max(60));
        {
            let mut guard = self.token_cache.write().await;
            *guard = Some(CachedToken {
                access_token: token.access_token.clone(),
                expires_at,
            });
        }

        Ok(token.access_token)
    }

    async fn ensure_worksheet(
        &self,
        token: &str,
        spreadsheet_id: &str,
        worksheet_name: &str,
    ) -> anyhow::Result<()> {
        let meta_url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}?fields=sheets.properties.title"
        );
        let resp = self
            .http
            .get(&meta_url)
            .bearer_auth(token)
            .send()
            .await
            .context("failed to fetch Google Spreadsheet metadata")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("Google Sheets metadata request failed ({status}): {body}");
        }

        let meta: SpreadsheetMeta = resp.json().await?;
        let exists = meta
            .sheets
            .iter()
            .any(|s| s.properties.title == worksheet_name);

        if exists {
            return Ok(());
        }

        let batch_url =
            format!("https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}:batchUpdate");
        let body = serde_json::json!({
            "requests": [{
                "addSheet": {
                    "properties": {
                        "title": worksheet_name
                    }
                }
            }]
        });

        let add_resp = self
            .http
            .post(&batch_url)
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .context("failed to create Google Sheets worksheet")?;

        if !add_resp.status().is_success() {
            let status = add_resp.status();
            let text = add_resp.text().await.unwrap_or_default();
            bail!("Google Sheets addSheet failed ({status}): {text}");
        }

        info!(
            worksheet = worksheet_name,
            "Created missing Google Sheets worksheet"
        );
        Ok(())
    }

    /// Replace the worksheet contents with the latest header and SAM channel rows in a single batch write.
    pub async fn sync_channel_reports(
        &self,
        spreadsheet_id: &str,
        worksheet_name: &str,
        reports: &[UpsertSamReport],
    ) -> anyhow::Result<()> {
        let token = self.get_access_token().await?;
        self.ensure_worksheet(&token, spreadsheet_id, worksheet_name)
            .await?;

        let escaped_sheet = format!("'{}'", worksheet_name.replace('\'', "''"));
        let clear_range = format!("{escaped_sheet}!A:M");
        let clear_url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{}:clear",
            urlencoding(&clear_range)
        );

        let clear_resp = self
            .http
            .post(&clear_url)
            .bearer_auth(&token)
            .json(&serde_json::json!({}))
            .send()
            .await
            .context("failed to clear Google Sheet range")?;
        if !clear_resp.status().is_success() {
            let status = clear_resp.status();
            let text = clear_resp.text().await.unwrap_or_default();
            bail!("Google Sheets clear failed ({status}): {text}");
        }

        let values = build_sheet_values(reports);
        let write_range = format!("{escaped_sheet}!A1");
        let write_url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{}?valueInputOption=USER_ENTERED",
            urlencoding(&write_range)
        );

        let write_resp = self
            .http
            .put(&write_url)
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "range": write_range,
                "majorDimension": "ROWS",
                "values": values
            }))
            .send()
            .await
            .context("failed to write SAM rows to Google Sheets")?;

        if !write_resp.status().is_success() {
            let status = write_resp.status();
            let text = write_resp.text().await.unwrap_or_default();
            bail!("Google Sheets update failed ({status}): {text}");
        }

        info!(
            rows = reports.len(),
            worksheet = worksheet_name,
            "Synced SAM channel health reports to Google Sheets"
        );
        Ok(())
    }
}

pub fn build_sheet_values(reports: &[UpsertSamReport]) -> Vec<Vec<serde_json::Value>> {
    let mut rows = Vec::with_capacity(reports.len() + 1);
    rows.push(
        HEADER_ROW
            .iter()
            .map(|h| serde_json::Value::String((*h).to_string()))
            .collect(),
    );

    for r in reports {
        rows.push(vec![
            serde_json::Value::String(r.channel_id.to_string()),
            serde_json::Value::String(r.channel_name.clone()),
            serde_json::Value::String(r.category_name.clone()),
            serde_json::Value::String(yes_no(r.has_topic).to_string()),
            serde_json::Value::String(yes_no(r.has_pinned_messages).to_string()),
            serde_json::Value::String(yes_no(r.naming_convention_ok).to_string()),
            serde_json::Value::String(yes_no(r.permissions_ok).to_string()),
            serde_json::Value::String(
                r.last_message_at
                    .clone()
                    .unwrap_or_else(|| "N/A".to_string()),
            ),
            serde_json::Value::Number(r.message_count_14d.into()),
            serde_json::Value::String(yes_no(r.is_underutilized).to_string()),
            serde_json::Value::Number(r.moderation_actions_14d.into()),
            serde_json::Value::Number(r.health_score.into()),
            serde_json::Value::String(r.updated_at.clone()),
        ]);
    }

    rows
}

fn yes_no(b: bool) -> &'static str {
    if b { "Yes" } else { "No" }
}

fn urlencoding(input: &str) -> String {
    url::form_urlencoded::byte_serialize(input.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_header_and_sam_rows_for_google_sheets() {
        let reports = vec![UpsertSamReport {
            channel_id: 12345,
            guild_id: 999,
            channel_name: "general-chat".into(),
            category_name: "Community".into(),
            has_topic: true,
            has_pinned_messages: false,
            naming_convention_ok: true,
            permissions_ok: true,
            last_message_at: None,
            message_count_14d: 42,
            is_underutilized: false,
            moderation_actions_14d: 1,
            health_score: 85,
            updated_at: "2026-11-28T00:00:00Z".into(),
        }];

        let values = build_sheet_values(&reports);
        assert_eq!(values.len(), 2);
        assert_eq!(values[0].len(), 13);
        assert_eq!(values[1][0], "12345");
        assert_eq!(values[1][3], "Yes");
        assert_eq!(values[1][4], "No");
        assert_eq!(values[1][7], "N/A");
        assert_eq!(values[1][11], 85);
    }
}
