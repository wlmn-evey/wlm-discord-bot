use std::fmt;
use std::path::Path;

use anyhow::{Context, bail};
use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{info, warn};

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
    #[serde(rename = "gridProperties")]
    grid_properties: Option<GridProperties>,
}

#[derive(Debug, Deserialize)]
struct GridProperties {
    #[serde(rename = "rowCount")]
    row_count: Option<usize>,
}

enum SheetsCallError {
    Unauthorized,
    Other(anyhow::Error),
}

fn is_allowed_google_token_uri(uri: &str) -> bool {
    matches!(
        uri.trim(),
        "https://oauth2.googleapis.com/token" | "https://accounts.google.com/o/oauth2/token"
    )
}

/// Lightweight async Google Sheets v4 client authenticated via a GCP service account JSON file.
pub struct GoogleSheetsClient {
    http: reqwest::Client,
    key: ServiceAccountKey,
    token_cache: RwLock<Option<CachedToken>>,
}

impl GoogleSheetsClient {
    pub async fn from_file(http: reqwest::Client, path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let content = tokio::fs::read_to_string(path.as_ref()).await.map_err(|err| {
            warn!(path = %path.as_ref().display(), error = %err, "Failed to read GCP service account file");
            anyhow::anyhow!("Failed to read configured GCP service account file.")
        })?;
        let key: ServiceAccountKey = serde_json::from_str(&content).map_err(|err| {
            warn!(error = %err, "Invalid GCP service account JSON");
            anyhow::anyhow!("Invalid GCP service account JSON structure.")
        })?;
        if !is_allowed_google_token_uri(&key.token_uri) {
            bail!("GCP service account JSON specifies an untrusted OAuth token_uri.");
        }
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
            .context("Failed to parse service account RSA private key")?;
        let assertion =
            jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &encoding_key)
                .context("Failed to sign Google OAuth2 JWT assertion")?;

        let resp = self
            .http
            .post(&self.key.token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .context("Failed to contact Google OAuth2 token endpoint")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            warn!(%status, body = %body, "Google OAuth2 token exchange failed");
            bail!(
                "Google OAuth2 token exchange failed (HTTP {status}). Verify service account key validity."
            );
        }

        let token: TokenResponse = resp
            .json()
            .await
            .context("Failed to parse Google OAuth2 token response")?;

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
    ) -> Result<Option<usize>, SheetsCallError> {
        let meta_url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}?fields=sheets.properties(title,gridProperties.rowCount)"
        );
        let resp = self
            .http
            .get(&meta_url)
            .bearer_auth(token)
            .send()
            .await
            .context("Failed to fetch Google Spreadsheet metadata")
            .map_err(SheetsCallError::Other)?;

        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SheetsCallError::Unauthorized);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            warn!(%status, body = %body, "Google Sheets metadata request failed");
            let msg = match status.as_u16() {
                403 => format!(
                    "Permission denied (403). Share the spreadsheet with `{}` as Editor.",
                    self.key.client_email
                ),
                404 => "Spreadsheet not found (404). Verify the Spreadsheet ID.".to_string(),
                _ => format!("Google Sheets metadata request failed (HTTP {status})."),
            };
            return Err(SheetsCallError::Other(anyhow::anyhow!(msg)));
        }

        let meta: SpreadsheetMeta = resp
            .json()
            .await
            .context("Failed to parse Google Spreadsheet metadata")
            .map_err(SheetsCallError::Other)?;
        if let Some(sheet) = meta
            .sheets
            .iter()
            .find(|s| s.properties.title == worksheet_name)
        {
            return Ok(sheet
                .properties
                .grid_properties
                .as_ref()
                .and_then(|g| g.row_count));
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
            .context("Failed to create Google Sheets worksheet")
            .map_err(SheetsCallError::Other)?;

        if add_resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SheetsCallError::Unauthorized);
        }
        if !add_resp.status().is_success() {
            let status = add_resp.status();
            let text = add_resp.text().await.unwrap_or_default();
            warn!(%status, body = %text, "Google Sheets addSheet failed");
            return Err(SheetsCallError::Other(anyhow::anyhow!(
                "Google Sheets could not create worksheet (HTTP {status})."
            )));
        }

        info!(
            worksheet = worksheet_name,
            "Created missing Google Sheets worksheet"
        );
        Ok(Some(0))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SheetsTestResult {
    pub service_account_email: String,
    pub spreadsheet_title: String,
    pub worksheet_exists: bool,
    pub available_worksheets: Vec<String>,
}

impl GoogleSheetsClient {
    pub fn service_account_email(&self) -> &str {
        &self.key.client_email
    }

    /// Test connectivity and permissions against a target spreadsheet without modifying data.
    pub async fn test_connection(
        &self,
        spreadsheet_id: &str,
        worksheet_name: &str,
    ) -> anyhow::Result<SheetsTestResult> {
        if !is_valid_spreadsheet_id(spreadsheet_id) {
            bail!("Invalid Google Spreadsheet ID format.");
        }
        let ws_trimmed = worksheet_name.trim();
        if ws_trimmed.is_empty() || ws_trimmed.chars().count() > 100 {
            bail!("Worksheet name must be 1..=100 characters.");
        }

        let token = self.get_access_token().await?;
        match self
            .fetch_spreadsheet_info(&token, spreadsheet_id, ws_trimmed)
            .await
        {
            Ok(info) => Ok(info),
            Err(SheetsCallError::Unauthorized) => {
                self.invalidate_token().await;
                let fresh = self.get_access_token().await?;
                match self
                    .fetch_spreadsheet_info(&fresh, spreadsheet_id, ws_trimmed)
                    .await
                {
                    Ok(info) => Ok(info),
                    Err(SheetsCallError::Unauthorized) => {
                        bail!("Google Sheets rejected OAuth token (HTTP 401).")
                    }
                    Err(SheetsCallError::Other(err)) => Err(err),
                }
            }
            Err(SheetsCallError::Other(err)) => Err(err),
        }
    }

    async fn fetch_spreadsheet_info(
        &self,
        token: &str,
        spreadsheet_id: &str,
        worksheet_name: &str,
    ) -> Result<SheetsTestResult, SheetsCallError> {
        let meta_url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}?fields=properties.title,sheets.properties.title"
        );
        let resp = self
            .http
            .get(&meta_url)
            .bearer_auth(token)
            .send()
            .await
            .context("Failed to contact Google Sheets API")
            .map_err(SheetsCallError::Other)?;

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SheetsCallError::Unauthorized);
        }
        if !status.is_success() {
            let hint = match status.as_u16() {
                403 => format!(
                    "Permission denied (403). Share the spreadsheet with `{}` as Editor.",
                    self.key.client_email
                ),
                404 => "Spreadsheet not found (404). Verify the Spreadsheet ID.".to_string(),
                _ => format!("Google Sheets API returned HTTP {status}."),
            };
            return Err(SheetsCallError::Other(anyhow::anyhow!(hint)));
        }

        let body: serde_json::Value = resp.json().await.unwrap_or_default();
        let spreadsheet_title = body
            .get("properties")
            .and_then(|p| p.get("title"))
            .and_then(|t| t.as_str())
            .unwrap_or("Untitled Spreadsheet")
            .to_string();
        let available_worksheets: Vec<String> = body
            .get("sheets")
            .and_then(|s| s.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("properties")?.get("title")?.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let worksheet_exists = available_worksheets.iter().any(|t| t == worksheet_name);

        Ok(SheetsTestResult {
            service_account_email: self.key.client_email.clone(),
            spreadsheet_title,
            worksheet_exists,
            available_worksheets,
        })
    }

    /// Replace the worksheet contents safely: write new rows FIRST (so a write failure never
    /// leaves the spreadsheet blank), then clear any leftover trailing rows below the new dataset.
    pub async fn sync_channel_reports(
        &self,
        spreadsheet_id: &str,
        worksheet_name: &str,
        reports: &[UpsertSamReport],
    ) -> anyhow::Result<()> {
        if !is_valid_spreadsheet_id(spreadsheet_id) {
            bail!("Invalid Google Spreadsheet ID format.");
        }
        let ws_trimmed = worksheet_name.trim();
        if ws_trimmed.is_empty() || ws_trimmed.chars().count() > 100 {
            bail!("Worksheet name must be 1..=100 characters.");
        }

        let token = self.get_access_token().await?;
        match self
            .sync_with_token(&token, spreadsheet_id, ws_trimmed, reports)
            .await
        {
            Ok(()) => Ok(()),
            Err(SheetsCallError::Unauthorized) => {
                self.invalidate_token().await;
                let fresh = self.get_access_token().await?;
                match self
                    .sync_with_token(&fresh, spreadsheet_id, ws_trimmed, reports)
                    .await
                {
                    Ok(()) => Ok(()),
                    Err(SheetsCallError::Unauthorized) => {
                        bail!("Google Sheets rejected OAuth token (HTTP 401).")
                    }
                    Err(SheetsCallError::Other(err)) => Err(err),
                }
            }
            Err(SheetsCallError::Other(err)) => Err(err),
        }
    }

    async fn sync_with_token(
        &self,
        token: &str,
        spreadsheet_id: &str,
        worksheet_name: &str,
        reports: &[UpsertSamReport],
    ) -> Result<(), SheetsCallError> {
        let existing_row_count = self
            .ensure_worksheet(token, spreadsheet_id, worksheet_name)
            .await?;

        let (_, write_url, write_range) =
            build_values_urls(spreadsheet_id, worksheet_name).map_err(SheetsCallError::Other)?;

        // Write header + rows FIRST so a failed PUT never leaves the sheet wiped blank.
        let values = build_sheet_values(reports);
        let written_rows = values.len();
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
            .context("Failed to write SAM rows to Google Sheets")
            .map_err(SheetsCallError::Other)?;

        if write_resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SheetsCallError::Unauthorized);
        }
        if !write_resp.status().is_success() {
            let status = write_resp.status();
            let text = write_resp.text().await.unwrap_or_default();
            warn!(%status, body = %text, "Google Sheets update failed");
            return Err(SheetsCallError::Other(anyhow::anyhow!(
                "Google Sheets update failed (HTTP {status})."
            )));
        }

        // Clear any leftover trailing rows from a previously larger channel list if the sheet has rows below `written_rows`.
        let tail_start = written_rows + 1;
        let should_clear_tail = existing_row_count.is_none_or(|rc| tail_start <= rc);
        if should_clear_tail {
            let escaped_title = worksheet_name.replace('\'', "''");
            let tail_range = format!("'{escaped_title}'!A{tail_start}:M");
            let encoded_tail =
                utf8_percent_encode(&tail_range, PATH_SEGMENT_ENCODE_SET).to_string();
            let clear_tail_url = format!(
                "https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{encoded_tail}:clear"
            );
            match self
                .http
                .post(&clear_tail_url)
                .bearer_auth(token)
                .json(&serde_json::json!({}))
                .send()
                .await
            {
                Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED => {
                    return Err(SheetsCallError::Unauthorized);
                }
                Ok(resp) if !resp.status().is_success() => {
                    let status = resp.status();
                    warn!(%status, tail_start, "Failed to clear trailing Google Sheets rows after sync");
                }
                Err(err) => {
                    warn!(error = %err, tail_start, "Network error clearing trailing Google Sheets rows");
                }
                Ok(_) => {}
            }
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
