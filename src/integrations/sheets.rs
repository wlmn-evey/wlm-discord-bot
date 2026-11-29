use std::fmt;
use std::path::Path;

use anyhow::{Context, bail};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::info;

use crate::config::is_valid_spreadsheet_id;
use crate::db::sam::UpsertSamReport;

const SHEETS_SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// Strict RFC 3986 unreserved-only path-segment encode set (encodes spaces as `%20`, backslashes, slashes, quotes, etc.).
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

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

#[derive(Deserialize)]
struct ServiceAccountKey {
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

impl fmt::Debug for ServiceAccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccountKey")
            .field("client_email", &self.client_email)
            .field("private_key", &"[REDACTED]")
            .field("token_uri", &self.token_uri)
            .finish()
    }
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

    async fn invalidate_token(&self) {
        let mut guard = self.token_cache.write().await;
        *guard = None;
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

        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            self.invalidate_token().await;
            bail!("Google Sheets rejected OAuth token (401)");
        }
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
    /// Uses `valueInputOption=RAW` to prevent spreadsheet formula injection and preserve 64-bit channel IDs.
    pub async fn sync_channel_reports(
        &self,
        spreadsheet_id: &str,
        worksheet_name: &str,
        reports: &[UpsertSamReport],
    ) -> anyhow::Result<()> {
        if !is_valid_spreadsheet_id(spreadsheet_id) {
            bail!("Invalid Google Spreadsheet ID format");
        }
        let ws_trimmed = worksheet_name.trim();
        if ws_trimmed.is_empty() || ws_trimmed.chars().count() > 100 {
            bail!("Worksheet name must be 1..=100 characters");
        }

        let token = self.get_access_token().await?;
        if let Err(err) = self
            .sync_with_token(&token, spreadsheet_id, ws_trimmed, reports)
            .await
        {
            if err.to_string().contains("401") {
                self.invalidate_token().await;
                let fresh = self.get_access_token().await?;
                return self
                    .sync_with_token(&fresh, spreadsheet_id, ws_trimmed, reports)
                    .await;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn sync_with_token(
        &self,
        token: &str,
        spreadsheet_id: &str,
        worksheet_name: &str,
        reports: &[UpsertSamReport],
    ) -> anyhow::Result<()> {
        self.ensure_worksheet(token, spreadsheet_id, worksheet_name)
            .await?;

        let (clear_url, write_url, write_range) =
            build_values_urls(spreadsheet_id, worksheet_name)?;

        let clear_resp = self
            .http
            .post(&clear_url)
            .bearer_auth(token)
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
        let write_resp = self
            .http
            .put(&write_url)
            .bearer_auth(token)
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

/// Construct RFC 3986 path-encoded Google Sheets clear and write URLs (`valueInputOption=RAW`).
pub fn build_values_urls(
    spreadsheet_id: &str,
    worksheet_name: &str,
) -> anyhow::Result<(String, String, String)> {
    if !is_valid_spreadsheet_id(spreadsheet_id) {
        bail!("Invalid Google Spreadsheet ID format");
    }
    if worksheet_name.trim().is_empty() || worksheet_name.chars().count() > 100 {
        bail!("Google Sheets worksheet name must be 1–100 characters");
    }
    let escaped_sheet = format!("'{}'", worksheet_name.replace('\'', "''"));
    let clear_range = format!("{escaped_sheet}!A:M");
    let write_range = format!("{escaped_sheet}!A1");

    let clear_encoded = encode_path_segment(&clear_range);
    let write_encoded = encode_path_segment(&write_range);

    let clear_url = format!(
        "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{clear_encoded}:clear"
    );
    let write_url = format!(
        "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{write_encoded}?valueInputOption=RAW"
    );

    Ok((clear_url, write_url, write_range))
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

fn encode_path_segment(input: &str) -> String {
    utf8_percent_encode(input, PATH_SEGMENT_ENCODE_SET).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_header_and_sam_rows_for_google_sheets() {
        let reports = vec![UpsertSamReport {
            channel_id: 1_382_491_029_384_756_289,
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
        assert_eq!(values[1][0], "1382491029384756289");
        assert_eq!(values[1][3], "Yes");
        assert_eq!(values[1][4], "No");
        assert_eq!(values[1][7], "N/A");
        assert_eq!(values[1][11], 85);
    }

    #[test]
    fn encodes_worksheet_spaces_as_percent20_and_uses_raw_input_option() {
        let (clear_url, write_url, range) = build_values_urls(
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            "Channel Scores",
        )
        .unwrap();

        assert_eq!(range, "'Channel Scores'!A1");
        assert!(clear_url.contains("Channel%20Scores"));
        assert!(!clear_url.contains("Channel+Scores"));
        assert!(write_url.contains("Channel%20Scores"));
        assert!(write_url.ends_with("?valueInputOption=RAW"));
        assert!(build_values_urls("../evil?x=1", "Channel Scores").is_err());

        let (bs_clear, _, _) = build_values_urls(
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            r"Team\..\Scores",
        )
        .unwrap();
        assert!(!bs_clear.contains('\\'));
        assert!(bs_clear.contains("%5C"));
    }
}
