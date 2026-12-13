use std::collections::HashSet;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::db::donations::{
    DonationResult, UpsertDonationRecordInput, hash_donor_email, mask_email, normalize_email,
};

#[derive(Debug, Clone)]
pub struct ParsedGivebutterTransaction {
    pub external_transaction_id: String,
    pub donor_email_normalized: Option<String>,
    pub amount_cents: i64,
    pub refunded_cents: i64,
    pub is_incremental_refund_delta: bool,
    pub currency: String,
    pub status: String,
    pub is_recurring: bool,
    pub campaign_code: Option<String>,
    pub donated_at: String,
    pub refunded_at: Option<String>,
}

impl ParsedGivebutterTransaction {
    /// Convert into a privacy-safe DB upsert input by HMAC-hashing and masking the email immediately.
    pub fn into_upsert_input(
        self,
        guild_id: u64,
        source: &str,
        hash_secret: &str,
    ) -> DonationResult<UpsertDonationRecordInput> {
        let (donor_email_hash, masked_email) = match self.donor_email_normalized.as_deref() {
            Some(norm) => (
                Some(hash_donor_email(norm, hash_secret)?),
                Some(mask_email(norm)),
            ),
            None => (None, None),
        };
        Ok(UpsertDonationRecordInput {
            guild_id,
            provider: "givebutter".to_string(),
            external_transaction_id: self.external_transaction_id,
            donor_email_hash,
            masked_email,
            amount_cents: self.amount_cents.max(0),
            refunded_cents: self.refunded_cents.max(0),
            currency: self.currency,
            status: self.status,
            is_recurring: self.is_recurring,
            campaign_code: self.campaign_code,
            donated_at: self.donated_at,
            refunded_at: self.refunded_at,
            source: source.to_string(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ParsedGivebutterWebhook {
    pub event_id: String,
    pub event_type: String,
    /// The same refund may arrive in multiple webhook envelopes.
    pub refund_id: Option<String>,
    pub transaction: Option<ParsedGivebutterTransaction>,
}

/// Whether a Givebutter webhook event type should update the donation ledger.
pub fn is_supported_donation_webhook_event(event_type: &str) -> bool {
    let lower = event_type.trim().to_ascii_lowercase();
    lower.starts_with("transaction.")
        || lower.starts_with("refund.")
        || lower.starts_with("donation.")
}

fn read_str(obj: &Value, keys: &[&str]) -> Option<String> {
    for &k in keys {
        if let Some(val) = obj.get(k) {
            if let Some(s) = val.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            } else if let Some(n) = val.as_i64() {
                return Some(n.to_string());
            } else if let Some(n) = val.as_u64() {
                return Some(n.to_string());
            }
        }
    }
    None
}

fn read_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    for &k in keys {
        if let Some(val) = obj.get(k) {
            if let Some(n) = val.as_u64() {
                return Some(n);
            }
            if let Some(s) = val.as_str()
                && let Ok(n) = s.trim().parse::<u64>()
            {
                return Some(n);
            }
        }
    }
    None
}

fn read_bool(obj: &Value, keys: &[&str]) -> Option<bool> {
    for &k in keys {
        if let Some(val) = obj.get(k) {
            if let Some(b) = val.as_bool() {
                return Some(b);
            }
            if let Some(s) = val.as_str() {
                match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => return Some(true),
                    "false" | "0" | "no" => return Some(false),
                    _ => {}
                }
            }
            if let Some(n) = val.as_i64() {
                return Some(n != 0);
            }
        }
    }
    None
}

/// Parse a Givebutter monetary field into integer cents.
/// Givebutter REST v1 returns dollar values (e.g. `25`, `25.5`, `"25.00"`); we also support
/// explicit `*_cents` integer keys when present.
fn parse_money_cents(obj: &Value, cents_keys: &[&str], dollar_keys: &[&str]) -> Option<i64> {
    for &k in cents_keys {
        if let Some(v) = obj.get(k) {
            if let Some(n) = v.as_i64() {
                return Some(n.max(0));
            }
            if let Some(s) = v.as_str()
                && let Ok(n) = s.trim().parse::<i64>()
            {
                return Some(n.max(0));
            }
        }
    }
    for &k in dollar_keys {
        if let Some(v) = obj.get(k) {
            if let Some(f) = v.as_f64()
                && f.is_finite()
                && f >= 0.0
            {
                return Some((f * 100.0).round() as i64);
            }
            if let Some(s) = v.as_str()
                && let Ok(f) = s.trim().parse::<f64>()
                && f.is_finite()
                && f >= 0.0
            {
                return Some((f * 100.0).round() as i64);
            }
        }
    }
    None
}

fn extract_email_normalized(data: &Value) -> Option<String> {
    let direct = read_str(data, &["email", "donor_email", "supporter_email"]);
    if let Some(e) = direct.as_deref().and_then(normalize_email) {
        return Some(e);
    }
    for nested_key in ["contact", "donor", "supporter", "transaction"] {
        if let Some(nested) = data.get(nested_key) {
            if let Some(e) = read_str(nested, &["email", "primary_email", "donor_email"])
                .as_deref()
                .and_then(normalize_email)
            {
                return Some(e);
            }
            if let Some(inner_contact) = nested.get("contact")
                && let Some(e) = read_str(inner_contact, &["email", "primary_email"])
                    .as_deref()
                    .and_then(normalize_email)
            {
                return Some(e);
            }
        }
    }
    None
}

/// Parse a Givebutter transaction/refund JSON object into a normalized record.
pub fn parse_transaction_value(
    data: &Value,
    event_hint: Option<&str>,
) -> Option<ParsedGivebutterTransaction> {
    let hint_lower = event_hint.unwrap_or("").trim().to_ascii_lowercase();
    let is_refund_event = hint_lower.starts_with("refund.");

    let nested_tx = data.get("transaction");
    let tx_id = if is_refund_event {
        read_str(data, &["transaction_id", "donation_id"])
            .or_else(|| nested_tx.and_then(|t| read_str(t, &["id", "number"])))
            .or_else(|| read_str(data, &["id", "number"]))?
    } else {
        read_str(data, &["id", "transaction_id", "donation_id", "number"])
            .or_else(|| nested_tx.and_then(|t| read_str(t, &["id", "number"])))?
    };

    let known_original_amount = if is_refund_event {
        nested_tx
            .and_then(|t| parse_money_cents(t, &["amount_cents"], &["amount", "donated"]))
            .or_else(|| parse_money_cents(data, &["original_amount_cents"], &["original_amount"]))
    } else {
        parse_money_cents(data, &["amount_cents"], &["amount", "donated"])
    };
    let amount_cents = known_original_amount.unwrap_or(0);

    let explicit_refunded_cents = parse_money_cents(
        data,
        &["refunded_cents", "amount_refunded_cents"],
        &["refunded_amount", "amount_refunded"],
    );
    let refunded_flag = read_bool(data, &["refunded"]).unwrap_or(false)
        || nested_tx
            .and_then(|t| read_bool(t, &["refunded"]))
            .unwrap_or(false);

    let raw_status = read_str(data, &["status"])
        .or_else(|| nested_tx.and_then(|t| read_str(t, &["status"])))
        .unwrap_or_default()
        .to_ascii_lowercase();

    let (status, refunded_cents) = if is_refund_event {
        let refund_amt = explicit_refunded_cents
            .or_else(|| parse_money_cents(data, &["amount_cents"], &["amount"]))
            .unwrap_or(amount_cents);
        if let Some(orig_amt) = known_original_amount {
            if orig_amt == 0 || refund_amt >= orig_amt {
                ("refunded".to_string(), orig_amt.max(refund_amt))
            } else {
                ("partially_refunded".to_string(), refund_amt)
            }
        } else if refunded_flag
            || matches!(raw_status.as_str(), "refunded" | "disputed" | "chargeback")
        {
            ("refunded".to_string(), refund_amt)
        } else if refund_amt > 0 {
            // Original transaction amount was not embedded in this refund event; preserve any
            // higher stored `amount_cents` during DB upsert and let PostgreSQL promote to
            // `refunded` when `refunded_cents >= amount_cents`.
            ("partially_refunded".to_string(), refund_amt)
        } else {
            ("refunded".to_string(), 0)
        }
    } else if refunded_flag
        || raw_status == "refunded"
        || raw_status == "disputed"
        || raw_status == "chargeback"
    {
        let ref_c = explicit_refunded_cents
            .unwrap_or(amount_cents)
            .max(amount_cents);
        ("refunded".to_string(), ref_c)
    } else if let Some(ref_c) = explicit_refunded_cents
        && ref_c > 0
    {
        if amount_cents > 0 && ref_c >= amount_cents {
            ("refunded".to_string(), ref_c)
        } else {
            ("partially_refunded".to_string(), ref_c)
        }
    } else if matches!(
        raw_status.as_str(),
        "failed" | "declined" | "canceled" | "cancelled" | "voided" | "abandoned" | "expired"
    ) || hint_lower.ends_with(".failed")
        || hint_lower.ends_with(".canceled")
        || hint_lower.ends_with(".cancelled")
    {
        ("failed".to_string(), 0)
    } else if matches!(
        raw_status.as_str(),
        "succeeded" | "completed" | "paid" | "active"
    ) || (raw_status.is_empty()
        && matches!(
            hint_lower.as_str(),
            "transaction.succeeded"
                | "transaction.completed"
                | "donation.succeeded"
                | "donation.completed"
        ))
    {
        ("succeeded".to_string(), 0)
    } else {
        // Fail closed on unrecognized or unsettled statuses so non-paid transactions
        // never qualify for the Supporter role.
        ("pending".to_string(), 0)
    };

    let currency = read_str(data, &["currency"])
        .or_else(|| nested_tx.and_then(|t| read_str(t, &["currency"])))
        .unwrap_or_else(|| "USD".to_string())
        .to_ascii_uppercase();
    let currency = if currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_alphabetic()) {
        currency
    } else {
        "USD".to_string()
    };

    let is_recurring = read_bool(data, &["is_recurring", "recurring"]).unwrap_or(false)
        || data.get("plan_id").is_some_and(|v| !v.is_null())
        || nested_tx.is_some_and(|t| {
            read_bool(t, &["is_recurring", "recurring"]).unwrap_or(false)
                || t.get("plan_id").is_some_and(|v| !v.is_null())
        });

    let campaign_code = read_str(data, &["campaign_code", "campaign_slug"])
        .or_else(|| nested_tx.and_then(|t| read_str(t, &["campaign_code", "campaign_slug"])));

    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let donated_at = if is_refund_event {
        nested_tx
            .and_then(|t| {
                read_str(
                    t,
                    &["transacted_at", "captured_at", "donated_at", "created_at"],
                )
            })
            .or_else(|| {
                read_str(
                    data,
                    &["donated_at", "transacted_at", "captured_at", "created_at"],
                )
            })
            .unwrap_or_else(|| now_iso.clone())
    } else {
        read_str(
            data,
            &["transacted_at", "captured_at", "donated_at", "created_at"],
        )
        .or_else(|| {
            nested_tx.and_then(|t| {
                read_str(
                    t,
                    &["transacted_at", "captured_at", "donated_at", "created_at"],
                )
            })
        })
        .unwrap_or_else(|| now_iso.clone())
    };

    let refunded_at = if status == "refunded" || status == "partially_refunded" {
        if is_refund_event {
            read_str(data, &["refunded_at", "created_at", "updated_at"])
                .or_else(|| nested_tx.and_then(|t| read_str(t, &["refunded_at"])))
                .or(Some(now_iso))
        } else {
            // For REST / transaction payloads, `data["created_at"]` is the original donation date,
            // never the refund timestamp — only read explicit refund/update timestamps.
            read_str(data, &["refunded_at", "updated_at"])
                .or_else(|| nested_tx.and_then(|t| read_str(t, &["refunded_at"])))
                .or(Some(now_iso))
        }
    } else {
        None
    };

    // A `refund.*` event without an explicit cumulative `refunded_amount` / `amount_refunded`
    // field carries only this single refund's delta in `amount`, so sequential partial refunds
    // must be summed rather than overwritten with `GREATEST(...)`.
    let is_incremental_refund_delta = is_refund_event
        && explicit_refunded_cents.is_none()
        && status == "partially_refunded"
        && refunded_cents > 0;

    Some(ParsedGivebutterTransaction {
        external_transaction_id: tx_id,
        donor_email_normalized: extract_email_normalized(data),
        amount_cents,
        refunded_cents,
        is_incremental_refund_delta,
        currency,
        status,
        is_recurring,
        campaign_code,
        donated_at,
        refunded_at,
    })
}

/// Parse a raw Givebutter webhook JSON body into a structured event with deterministic idempotency ID.
pub fn parse_webhook_payload(raw_body: &[u8]) -> Result<ParsedGivebutterWebhook, String> {
    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|e| format!("Invalid JSON webhook body: {e}"))?;

    let event_type = read_str(&payload, &["event", "event_type", "type"])
        .ok_or_else(|| "Webhook payload is missing an `event` type field.".to_string())?;

    let data = payload.get("data").unwrap_or(&payload);
    let transaction = if is_supported_donation_webhook_event(&event_type) {
        parse_transaction_value(data, Some(&event_type))
    } else {
        None
    };

    let event_id = read_str(&payload, &["id", "event_id", "webhook_id"])
        .or_else(|| {
            let data_id = read_str(data, &["id", "transaction_id"])?;
            let digest = Sha256::digest(raw_body);
            let mut short_hex = String::with_capacity(16);
            for b in &digest[..8] {
                short_hex.push_str(&format!("{b:02x}"));
            }
            Some(format!("{event_type}:{data_id}:{short_hex}"))
        })
        .unwrap_or_else(|| {
            let digest = Sha256::digest(raw_body);
            let mut hex = String::with_capacity(64);
            for b in digest {
                hex.push_str(&format!("{b:02x}"));
            }
            format!("{event_type}:{hex}")
        });

    let refund_id = transaction
        .as_ref()
        .filter(|t| t.is_incremental_refund_delta)
        .and_then(|t| {
            read_str(data, &["refund_id"])
                .or_else(|| payload.get("data").and_then(|item| read_str(item, &["id"])))
                .filter(|id| id != &t.external_transaction_id)
        });
    Ok(ParsedGivebutterWebhook {
        event_id,
        event_type,
        refund_id,
        transaction,
    })
}

/// Result of a paginated Givebutter REST transactions fetch, including whether pagination hit the
/// configured page ceiling while the API still indicated more pages remained.
#[derive(Debug, Clone)]
pub struct GivebutterTransactionFetchResult {
    pub transactions: Vec<ParsedGivebutterTransaction>,
    pub pages_fetched: usize,
    pub truncated: bool,
    pub stopped_on_duplicate_page: bool,
    pub last_page: Option<usize>,
    pub total_transactions: Option<u64>,
}

const MAX_RATE_LIMIT_RETRIES: usize = 4;
const MAX_FETCH_PAGES_CEILING: usize = 500;
const LARGE_SCAN_PACING_START_PAGE: usize = 25;
const LARGE_SCAN_PACING_DELAY_MS: u64 = 125;

fn clamp_max_pages(max_pages: usize) -> usize {
    max_pages.clamp(1, MAX_FETCH_PAGES_CEILING)
}

fn parse_retry_after_delay(
    header_val: Option<&reqwest::header::HeaderValue>,
    attempt: usize,
) -> std::time::Duration {
    if let Some(raw) = header_val.and_then(|v| v.to_str().ok()).map(str::trim) {
        if let Ok(secs) = raw.parse::<u64>() {
            return if secs == 0 {
                std::time::Duration::from_millis(20)
            } else {
                std::time::Duration::from_secs(secs.min(60))
            };
        }
        if let Ok(secs_f) = raw.parse::<f64>()
            && secs_f.is_finite()
            && secs_f >= 0.0
        {
            let ms = ((secs_f.min(60.0)) * 1000.0).round() as u64;
            return std::time::Duration::from_millis(ms.max(20));
        }
    }
    let backoff_secs = (1u64 << attempt.min(5)).min(30);
    std::time::Duration::from_secs(backoff_secs)
}

/// Fetch transactions from the Givebutter REST API v1 (`GET /v1/transactions`) with HTTP 429
/// `Retry-After` backoff/retry and pagination-ceiling truncation detection.
pub async fn fetch_givebutter_transactions_with_meta(
    client: &reqwest::Client,
    api_base_url: &str,
    api_key: &str,
    max_pages: usize,
) -> Result<GivebutterTransactionFetchResult, String> {
    let base = api_base_url.trim_end_matches('/');
    let mut all = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let page_cap = clamp_max_pages(max_pages);
    let mut pages_fetched = 0usize;
    let mut truncated = false;
    let mut stopped_on_duplicate_page = false;
    let mut last_page: Option<usize> = None;
    let mut total_transactions: Option<u64> = None;

    for page in 1..=page_cap {
        let url = format!("{base}/transactions?page={page}&per_page=100");
        let mut resp_opt = None;
        for attempt in 0..=MAX_RATE_LIMIT_RETRIES {
            let resp = client
                .get(&url)
                .bearer_auth(api_key)
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
                .map_err(|e| format!("Failed to reach Givebutter API: {e}"))?;

            let status = resp.status();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                if attempt >= MAX_RATE_LIMIT_RETRIES {
                    return Err(format!(
                        "Givebutter API returned HTTP 429 on page {page} after {MAX_RATE_LIMIT_RETRIES} retries."
                    ));
                }
                let delay = parse_retry_after_delay(
                    resp.headers().get(reqwest::header::RETRY_AFTER),
                    attempt,
                );
                tracing::warn!(
                    page,
                    attempt = attempt + 1,
                    delay_ms = delay.as_millis() as u64,
                    "Givebutter API rate-limited (HTTP 429); backing off before retry"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            if !status.is_success() {
                return Err(format!(
                    "Givebutter API returned HTTP {} on page {page}.",
                    status.as_u16()
                ));
            }
            resp_opt = Some(resp);
            break;
        }
        let resp = resp_opt
            .ok_or_else(|| format!("Givebutter API failed to return a response on page {page}."))?;

        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse Givebutter API response JSON: {e}"))?;

        pages_fetched = page;

        let meta = body.get("meta");
        let page_last_page = meta
            .and_then(|m| read_u64(m, &["last_page"]))
            .and_then(|lp| usize::try_from(lp).ok());
        if page_last_page.is_some() {
            last_page = page_last_page;
        }
        if let Some(total) = meta.and_then(|m| read_u64(m, &["total", "total_count"])) {
            total_transactions = Some(total);
        }

        let items = body
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        if items.is_empty() {
            break;
        }

        let mut parsed_on_page = 0usize;
        let mut unseen_on_page = 0usize;
        for item in &items {
            if let Some(parsed) = parse_transaction_value(item, None) {
                parsed_on_page += 1;
                if seen_ids.insert(parsed.external_transaction_id.clone()) {
                    unseen_on_page += 1;
                    all.push(parsed);
                }
            }
        }

        let has_next_link = body
            .get("links")
            .and_then(|l| l.get("next"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());

        // When `meta.last_page` is present, treat it as authoritative so a malformed/stale
        // `links.next` cannot push pagination past the final page.
        let has_more_pages = match last_page {
            Some(lp) => page < lp,
            None => has_next_link,
        };

        // Guard against misbehaving/looping pagination that keeps returning already-seen pages,
        // even if a page contains an unparseable/malformed item alongside duplicate transactions.
        if parsed_on_page > 0 && unseen_on_page == 0 {
            if has_more_pages {
                truncated = true;
                stopped_on_duplicate_page = true;
                tracing::warn!(
                    page,
                    item_count = items.len(),
                    parsed_on_page,
                    last_page = ?last_page,
                    total_transactions = ?total_transactions,
                    "Givebutter transaction pagination returned zero unseen transaction IDs while more pages remained; aborting loop as truncated"
                );
            } else {
                tracing::info!(
                    page,
                    item_count = items.len(),
                    parsed_on_page,
                    "Givebutter transaction pagination returned zero unseen transaction IDs on final page; finishing cleanly"
                );
            }
            break;
        }

        if !has_more_pages {
            break;
        }
        if page == page_cap {
            truncated = true;
            tracing::warn!(
                page_cap,
                fetched = all.len(),
                last_page = ?last_page,
                total_transactions = ?total_transactions,
                "Givebutter transaction pagination reached the {page_cap}-page ceiling; older transactions/refunds may be truncated"
            );
        } else if page >= LARGE_SCAN_PACING_START_PAGE {
            // Pace large multi-page scans (< 480 req/min) to stay comfortably under Givebutter's
            // 500 req/min rate limit without slowing small scans or unit/integration tests.
            tokio::time::sleep(Duration::from_millis(LARGE_SCAN_PACING_DELAY_MS)).await;
        }
    }

    Ok(GivebutterTransactionFetchResult {
        transactions: all,
        pages_fetched,
        truncated,
        stopped_on_duplicate_page,
        last_page,
        total_transactions,
    })
}

/// Fetch transactions from the Givebutter REST API v1 (`GET /v1/transactions`).
pub async fn fetch_givebutter_transactions(
    client: &reqwest::Client,
    api_base_url: &str,
    api_key: &str,
    max_pages: usize,
) -> Result<Vec<ParsedGivebutterTransaction>, String> {
    fetch_givebutter_transactions_with_meta(client, api_base_url, api_key, max_pages)
        .await
        .map(|r| r.transactions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_givebutter_transaction_succeeded_webhook() {
        let raw = br#"{
            "event": "transaction.succeeded",
            "data": {
                "id": "tx_abc123",
                "amount": 25.50,
                "currency": "usd",
                "status": "succeeded",
                "is_recurring": true,
                "campaign_code": "wlmn",
                "created_at": "2026-12-01T12:00:00Z",
                "contact": {
                    "email": "Alice.Donor@Example.ORG"
                }
            }
        }"#;

        let parsed = parse_webhook_payload(raw).unwrap();
        assert_eq!(parsed.event_type, "transaction.succeeded");
        assert!(
            parsed
                .event_id
                .starts_with("transaction.succeeded:tx_abc123:"),
            "fallback event_id should include payload digest: {}",
            parsed.event_id
        );
        let tx = parsed.transaction.unwrap();
        assert_eq!(tx.external_transaction_id, "tx_abc123");
        assert_eq!(
            tx.donor_email_normalized.as_deref(),
            Some("alice.donor@example.org")
        );
        assert_eq!(tx.amount_cents, 2550);
        assert_eq!(tx.refunded_cents, 0);
        assert_eq!(tx.currency, "USD");
        assert_eq!(tx.status, "succeeded");
        assert!(tx.is_recurring);
        assert_eq!(tx.campaign_code.as_deref(), Some("wlmn"));
    }

    #[test]
    fn parses_givebutter_refund_created_webhook() {
        let raw = br#"{
            "id": "evt_ref_99",
            "event": "refund.created",
            "data": {
                "id": "ref_777",
                "transaction_id": "tx_abc123",
                "amount": 25.50,
                "transaction": {
                    "id": "tx_abc123",
                    "amount": 25.50,
                    "email": "alice.donor@example.org"
                }
            }
        }"#;

        let parsed = parse_webhook_payload(raw).unwrap();
        assert_eq!(parsed.event_id, "evt_ref_99");
        let tx = parsed.transaction.unwrap();
        assert_eq!(tx.external_transaction_id, "tx_abc123");
        assert_eq!(tx.status, "refunded");
        assert_eq!(tx.amount_cents, 2550);
        assert_eq!(tx.refunded_cents, 2550);
        assert_eq!(
            tx.donor_email_normalized.as_deref(),
            Some("alice.donor@example.org")
        );
    }

    #[test]
    fn ignores_non_donation_webhook_events() {
        let raw = br#"{"id": "evt_1", "event": "contact.updated", "data": {"id": 42}}"#;
        let parsed = parse_webhook_payload(raw).unwrap();
        assert_eq!(parsed.event_type, "contact.updated");
        assert!(parsed.transaction.is_none());
    }

    #[test]
    fn unknown_transaction_status_fails_closed_as_pending() {
        for status in [
            "requires_action",
            "in_review",
            "scheduled",
            "unknown_future_state",
            "",
        ] {
            let raw = serde_json::json!({
                "id": "tx_pending_1",
                "amount": 25.0,
                "status": status,
                "email": "donor@example.org"
            });
            let parsed = parse_transaction_value(&raw, None).unwrap();
            assert_eq!(
                parsed.status, "pending",
                "status={status:?} must fail closed"
            );
        }
    }

    #[test]
    fn partial_refund_without_nested_tx_does_not_force_full_refund() {
        let raw = br#"{
            "id": "evt_part_ref_1",
            "event": "refund.created",
            "data": {
                "id": "ref_partial_1",
                "transaction_id": "tx_orig_50",
                "amount": 10.00
            }
        }"#;
        let parsed = parse_webhook_payload(raw).unwrap();
        let tx = parsed.transaction.unwrap();
        assert_eq!(tx.external_transaction_id, "tx_orig_50");
        assert_eq!(tx.amount_cents, 0);
        assert_eq!(tx.refunded_cents, 1000);
        assert_eq!(tx.status, "partially_refunded");
    }

    #[test]
    fn fallback_event_id_distinguishes_distinct_updates_for_same_transaction() {
        let raw_a = br#"{"event":"transaction.updated","data":{"id":"tx_1","status":"pending","amount":20}}"#;
        let raw_b = br#"{"event":"transaction.updated","data":{"id":"tx_1","status":"succeeded","amount":20}}"#;
        let parsed_a = parse_webhook_payload(raw_a).unwrap();
        let parsed_b = parse_webhook_payload(raw_b).unwrap();
        assert_ne!(parsed_a.event_id, parsed_b.event_id);
    }

    #[test]
    fn clamp_max_pages_respects_1_to_500_bounds() {
        assert_eq!(clamp_max_pages(0), 1);
        assert_eq!(clamp_max_pages(2), 2);
        assert_eq!(clamp_max_pages(250), 250);
        assert_eq!(clamp_max_pages(500), 500);
        assert_eq!(clamp_max_pages(1_200), 500);
    }

    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    #[tokio::test]
    async fn fetches_over_25_pages_without_truncation_using_reconcile_max_pages() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;

        const TOTAL_PAGES: usize = 28;
        let mock = Router::new().route(
            "/transactions",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                let next = if page < TOTAL_PAGES {
                    json!(format!("http://mock/transactions?page={}", page + 1))
                } else {
                    Value::Null
                };
                Json(json!({
                    "data": [{
                        "id": format!("gb_tx_page_{page}"),
                        "amount": 10.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T10:00:00Z",
                        "contact": { "email": format!("donor{page}@example.org") }
                    }],
                    "links": { "next": next },
                    "meta": {
                        "current_page": page,
                        "last_page": TOTAL_PAGES,
                        "total": TOTAL_PAGES
                    }
                }))
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = fetch_givebutter_transactions_with_meta(
            &client,
            &format!("http://{addr}"),
            "test-key",
            crate::bot::donations::reconcile::RECONCILE_MAX_PAGES,
        )
        .await
        .expect("28-page fetch should succeed");

        assert_eq!(result.pages_fetched, TOTAL_PAGES);
        assert_eq!(result.transactions.len(), TOTAL_PAGES);
        assert!(!result.truncated);
        assert!(!result.stopped_on_duplicate_page);
        assert_eq!(result.last_page, Some(TOTAL_PAGES));
        assert_eq!(result.total_transactions, Some(TOTAL_PAGES as u64));
    }

    #[tokio::test]
    async fn truncation_reports_meta_last_page_and_total_transactions() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;

        let mock = Router::new().route(
            "/transactions",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                Json(json!({
                    "data": [{
                        "id": format!("gb_trunc_tx_{page}"),
                        "amount": 25.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T10:00:00Z",
                        "contact": { "email": format!("trunc{page}@example.org") }
                    }],
                    "links": { "next": format!("http://mock/transactions?page={}", page + 1) },
                    "meta": {
                        "current_page": page,
                        "last_page": 42,
                        "total": 4123
                    }
                }))
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 2)
                .await
                .expect("truncated fetch should succeed");

        assert!(result.truncated);
        assert!(!result.stopped_on_duplicate_page);
        assert_eq!(result.pages_fetched, 2);
        assert_eq!(result.transactions.len(), 2);
        assert_eq!(result.last_page, Some(42));
        assert_eq!(result.total_transactions, Some(4123));
    }

    #[tokio::test]
    async fn stops_cleanly_at_meta_last_page_even_with_malformed_next_link() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    Json(json!({
                        "data": [{
                            "id": format!("gb_malformed_next_{page}"),
                            "amount": 15.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "created_at": "2026-12-01T10:00:00Z",
                            "contact": { "email": format!("m{page}@example.org") }
                        }],
                        // Malformed: still non-empty on page 2 even though last_page == 2.
                        "links": { "next": "http://mock/transactions?page=999" },
                        "meta": {
                            "current_page": page,
                            "last_page": 2,
                            "total": 2
                        }
                    }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect("should stop cleanly at meta.last_page");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(result.pages_fetched, 2);
        assert_eq!(result.transactions.len(), 2);
        assert!(!result.truncated);
        assert!(!result.stopped_on_duplicate_page);
    }

    #[tokio::test]
    async fn stops_on_identical_page_loop_and_deduplicates_shifted_items() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    // Page 1 returns [tx_1, tx_2].
                    // Page 2 simulates pagination shift: [tx_2, tx_3] (1 overlap, 1 new) -> must continue!
                    // Page 3+ simulates broken infinite loop returning [tx_2, tx_3] again -> must stop!
                    let data = if page == 1 {
                        json!([
                            { "id": "tx_loop_1", "amount": 10.0, "status": "succeeded" },
                            { "id": "tx_loop_2", "amount": 20.0, "status": "succeeded" }
                        ])
                    } else {
                        json!([
                            { "id": "tx_loop_2", "amount": 20.0, "status": "succeeded" },
                            { "id": "tx_loop_3", "amount": 30.0, "status": "succeeded" }
                        ])
                    };
                    Json(json!({
                        "data": data,
                        "links": { "next": format!("http://mock/transactions?page={}", page + 1) }
                    }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect("should break out of identical-page loop");

        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(result.pages_fetched, 3);
        assert!(
            result.truncated,
            "aborting a duplicate-page loop while links.next indicates more pages must flag truncated=true"
        );
        assert!(result.stopped_on_duplicate_page);
        let ids: Vec<&str> = result
            .transactions
            .iter()
            .map(|t| t.external_transaction_id.as_str())
            .collect();
        assert_eq!(ids, vec!["tx_loop_1", "tx_loop_2", "tx_loop_3"]);
    }

    #[tokio::test]
    async fn duplicate_final_page_without_more_pages_is_not_truncated() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    if page == 1 {
                        Json(json!({
                            "data": [
                                { "id": "tx_fin_1", "amount": 10.0, "status": "succeeded" },
                                { "id": "tx_fin_2", "amount": 20.0, "status": "succeeded" }
                            ],
                            "links": { "next": "http://mock/transactions?page=2" },
                            "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                        }))
                    } else {
                        // Final page (`last_page == 2`, `next == null`) only repeats tx_fin_2 due
                        // to a mid-scan insertion shift: no more pages remain, so NOT truncated.
                        Json(json!({
                            "data": [
                                { "id": "tx_fin_2", "amount": 20.0, "status": "succeeded" }
                            ],
                            "links": { "next": null },
                            "meta": { "current_page": 2, "last_page": 2, "total": 2 }
                        }))
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect("duplicate final page should complete cleanly");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(result.pages_fetched, 2);
        assert!(!result.truncated);
        assert!(!result.stopped_on_duplicate_page);
        let ids: Vec<&str> = result
            .transactions
            .iter()
            .map(|t| t.external_transaction_id.as_str())
            .collect();
        assert_eq!(ids, vec!["tx_fin_1", "tx_fin_2"]);
    }

    #[test]
    fn incremental_partial_refund_webhook_sets_delta_flag_only_without_cumulative_total() {
        let delta_only = serde_json::json!({
            "transaction_id": "tx_partial_1",
            "amount": 50.0,
            "currency": "USD"
        });
        let parsed_delta =
            parse_transaction_value(&delta_only, Some("refund.created")).expect("parsed delta");
        assert_eq!(parsed_delta.status, "partially_refunded");
        assert_eq!(parsed_delta.refunded_cents, 5000);
        assert!(parsed_delta.is_incremental_refund_delta);

        let cumulative = serde_json::json!({
            "transaction_id": "tx_partial_1",
            "refunded_amount": 50.0,
            "transaction": { "amount": 100.0 },
            "currency": "USD"
        });
        let parsed_cum =
            parse_transaction_value(&cumulative, Some("refund.created")).expect("parsed cum");
        assert_eq!(parsed_cum.status, "partially_refunded");
        assert_eq!(parsed_cum.refunded_cents, 5000);
        assert!(!parsed_cum.is_incremental_refund_delta);
    }

    #[tokio::test]
    async fn duplicate_page_loop_with_unparseable_entry_still_aborts() {
        use axum::extract::Query;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    // Every page includes an unparseable object (no id) plus an already-seen item
                    // on page 2+, which previously bypassed `parsed_on_page == items.len()`.
                    let data = json!([
                        { "id": "tx_dup_guard_1", "amount": 15.0, "status": "succeeded" },
                        { "unexpected": "missing_id" }
                    ]);
                    Json(json!({
                        "data": data,
                        "links": { "next": format!("http://mock/transactions?page={}", page + 1) }
                    }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect("should abort duplicate page loop despite unparseable item");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(result.truncated);
        assert!(result.stopped_on_duplicate_page);
        assert_eq!(result.transactions.len(), 1);
    }

    #[test]
    fn parse_retry_after_delay_handles_zero_integer_float_clamp_and_exponential_fallback() {
        use reqwest::header::HeaderValue;

        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("0")), 0),
            Duration::from_millis(20)
        );
        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("5")), 0),
            Duration::from_secs(5)
        );
        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("180")), 0),
            Duration::from_secs(60)
        );
        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("0.05")), 0),
            Duration::from_millis(50)
        );
        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("0.001")), 0),
            Duration::from_millis(20)
        );
        assert_eq!(
            parse_retry_after_delay(Some(&HeaderValue::from_static("not-a-number")), 0),
            Duration::from_secs(1)
        );
        assert_eq!(parse_retry_after_delay(None, 2), Duration::from_secs(4));
        assert_eq!(parse_retry_after_delay(None, 10), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn retries_http_429_with_retry_after_and_recovers_all_pages() {
        use axum::extract::Query;
        use axum::http::{StatusCode, header};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let page2_attempts = Arc::new(AtomicUsize::new(0));
        let page2_attempts_bg = Arc::clone(&page2_attempts);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let page2_attempts = Arc::clone(&page2_attempts_bg);
                async move {
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    if page == 2 {
                        let attempt = page2_attempts.fetch_add(1, Ordering::SeqCst);
                        if attempt == 0 {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(header::RETRY_AFTER, "0")],
                                Json(json!({ "message": "Rate limit exceeded" })),
                            )
                                .into_response();
                        }
                        if attempt == 1 {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(header::RETRY_AFTER, "0.02")],
                                Json(json!({ "message": "Rate limit exceeded" })),
                            )
                                .into_response();
                        }
                    }
                    let next = if page < 3 {
                        json!(format!("http://mock/transactions?page={}", page + 1))
                    } else {
                        Value::Null
                    };
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{
                                "id": format!("gb_retry_ok_p{page}"),
                                "amount": 20.0,
                                "currency": "USD",
                                "status": "succeeded",
                                "created_at": "2026-12-01T10:00:00Z",
                                "contact": { "email": format!("retry{page}@example.org") }
                            }],
                            "links": { "next": next },
                            "meta": { "current_page": page, "last_page": 3, "total": 3 }
                        })),
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect("transient 429 on page 2 must recover cleanly");

        assert_eq!(page2_attempts.load(Ordering::SeqCst), 3);
        assert_eq!(result.pages_fetched, 3);
        assert!(!result.truncated);
        let ids: Vec<&str> = result
            .transactions
            .iter()
            .map(|t| t.external_transaction_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["gb_retry_ok_p1", "gb_retry_ok_p2", "gb_retry_ok_p3"]
        );
    }

    #[tokio::test]
    async fn persistent_http_429_exhausts_max_rate_limit_retries_and_errors() {
        use axum::extract::Query;
        use axum::http::{StatusCode, header};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let page2_attempts = Arc::new(AtomicUsize::new(0));
        let page2_attempts_bg = Arc::clone(&page2_attempts);
        let mock = Router::new().route(
            "/transactions",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let page2_attempts = Arc::clone(&page2_attempts_bg);
                async move {
                    let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                    if page == 2 {
                        page2_attempts.fetch_add(1, Ordering::SeqCst);
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "0")],
                            Json(json!({ "message": "Still rate limited" })),
                        )
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{ "id": "gb_exhaust_p1", "amount": 10.0, "status": "succeeded" }],
                            "links": { "next": "http://mock/transactions?page=2" },
                            "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                        })),
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "key", 10)
                .await
                .expect_err("persistent 429 must fail after MAX_RATE_LIMIT_RETRIES");

        assert_eq!(
            page2_attempts.load(Ordering::SeqCst),
            MAX_RATE_LIMIT_RETRIES + 1,
            "expected 1 initial attempt + MAX_RATE_LIMIT_RETRIES retries on page 2"
        );
        assert!(err.contains("HTTP 429 on page 2"), "err={err}");
        assert!(
            err.contains(&format!("after {MAX_RATE_LIMIT_RETRIES} retries")),
            "err={err}"
        );
    }

    #[tokio::test]
    async fn mid_pagination_http_500_and_invalid_json_abort_without_partial_success() {
        use axum::extract::Query;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::{Json, Router};
        use serde_json::json;
        use std::collections::HashMap;

        // 1. Mid-pagination HTTP 500 on page 2 aborts cleanly with error.
        let mock_500 = Router::new().route(
            "/transactions",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                if page == 2 {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": "upstream outage" })),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [{ "id": "gb_500_p1", "amount": 15.0, "status": "succeeded" }],
                        "links": { "next": "http://mock/transactions?page=2" },
                        "meta": { "current_page": 1, "last_page": 3, "total": 3 }
                    })),
                )
                    .into_response()
            }),
        );
        let l1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a1 = l1.local_addr().unwrap();
        let _s1 = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(l1, mock_500).await;
        }));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let err_500 =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{a1}"), "key", 10)
                .await
                .expect_err("mid-pagination HTTP 500 must return Err");
        assert!(err_500.contains("HTTP 500 on page 2"), "err={err_500}");

        // 2. Mid-pagination malformed JSON on page 2 aborts cleanly with parse error.
        let mock_bad_json = Router::new().route(
            "/transactions",
            get(|Query(params): Query<HashMap<String, String>>| async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                if page == 2 {
                    return (StatusCode::OK, "{not-valid-json").into_response();
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [{ "id": "gb_badjson_p1", "amount": 15.0, "status": "succeeded" }],
                        "links": { "next": "http://mock/transactions?page=2" },
                        "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                    })),
                )
                    .into_response()
            }),
        );
        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a2 = l2.local_addr().unwrap();
        let _s2 = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(l2, mock_bad_json).await;
        }));

        let err_json =
            fetch_givebutter_transactions_with_meta(&client, &format!("http://{a2}"), "key", 10)
                .await
                .expect_err("mid-pagination invalid JSON must return Err");
        assert!(
            err_json.contains("Failed to parse Givebutter API response JSON"),
            "err={err_json}"
        );
    }
}
