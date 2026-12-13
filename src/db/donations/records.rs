use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};

use super::DonationResult;

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonationRecordRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub provider: String,
    pub external_transaction_id: String,
    pub donor_email_hash: Option<String>,
    pub masked_email: Option<String>,
    pub amount_cents: i64,
    pub refunded_cents: i64,
    pub currency: String,
    pub status: String,
    pub is_recurring: bool,
    pub campaign_code: Option<String>,
    pub donated_at: String,
    pub refunded_at: Option<String>,
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
}

impl DonationRecordRow {
    pub fn is_fully_refunded(&self) -> bool {
        self.status == "refunded"
            || (self.amount_cents > 0 && self.refunded_cents >= self.amount_cents)
    }

    pub fn is_qualifying(&self) -> bool {
        matches!(self.status.as_str(), "succeeded" | "partially_refunded")
            && self.amount_cents > 0
            && self.refunded_cents < self.amount_cents
    }
}

#[derive(Debug, Clone)]
pub struct UpsertDonationRecordInput {
    pub guild_id: u64,
    pub provider: String,
    pub external_transaction_id: String,
    pub donor_email_hash: Option<String>,
    pub masked_email: Option<String>,
    pub amount_cents: i64,
    pub refunded_cents: i64,
    pub currency: String,
    pub status: String,
    pub is_recurring: bool,
    pub campaign_code: Option<String>,
    pub donated_at: String,
    pub refunded_at: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct UpsertDonationRecordOutcome {
    pub record: DonationRecordRow,
    pub inserted: bool,
    pub changed: bool,
    pub transitioned_to_refunded: bool,
    pub requires_refund_review: bool,
}

/// Maximum rows upserted inside a single batched Givebutter page transaction.
pub const DONATION_UPSERT_BATCH_CHUNK: usize = 100;

/// Aggregate summary returned by [`upsert_donation_records_batch`].
#[derive(Debug, Clone, Default)]
pub struct BatchUpsertDonationRecordsOutcome {
    pub records_upserted: i64,
    pub inserted_count: i64,
    pub drift_count: i64,
    pub refunds_processed: i64,
    pub refunded_email_hashes: Vec<String>,
    pub records: Vec<UpsertDonationRecordOutcome>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonationWebhookEventRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub provider: String,
    pub idempotency_key: String,
    pub event_type: String,
    pub external_transaction_id: Option<String>,
    pub status: String,
    pub detail_json: String,
    pub received_at: String,
    pub processed_at: Option<String>,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonationReconciliationRunRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub trigger: String,
    pub status: String,
    pub provider_count: i64,
    pub ledger_count: i64,
    pub records_upserted: i64,
    pub refunds_processed: i64,
    pub roles_revoked: i64,
    pub drift_count: i64,
    pub error_message: Option<String>,
    pub started_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DonationOverviewStats {
    pub verified_links: i64,
    pub pending_links: i64,
    pub revoked_links: i64,
    pub total_donations: i64,
    pub qualifying_donations: i64,
    pub refunded_donations: i64,
    pub total_net_cents: i64,
    pub net_cents_by_currency: BTreeMap<String, i64>,
    pub failed_webhooks_24h: i64,
}

#[derive(FromRow)]
struct UpsertedDonationRecordRow {
    #[sqlx(flatten)]
    record: DonationRecordRow,
    was_inserted: bool,
    requires_refund_review: bool,
}

/// Age threshold after which an abandoned `'processing'` webhook row (`processed_at IS NULL`)
/// may be reclaimed by a retry delivery with the same `idempotency_key`.
pub const STALE_WEBHOOK_PROCESSING_MINUTES: i64 = 10;

/// Acquire a transaction-scoped advisory lock on `("donor_email", guild_id, email_hash)` shared
/// by both `upsert_donation_record` and `revoke_links_for_refunded_email` so concurrent new
/// donations and refund revocations for the same donor email serialize cleanly.
pub(super) async fn lock_donor_email_xact(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: u64,
    email_hash: &str,
) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('donor_email:' || $1::text), hashtext($2))")
        .bind(guild_id as i64)
        .bind(email_hash)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn upsert_donation_record(
    pool: &PgPool,
    input: &UpsertDonationRecordInput,
) -> DonationResult<UpsertDonationRecordOutcome> {
    upsert_donation_record_with_refund_mode(pool, input, false).await
}

/// Direct imports have no envelope. Each incremental call represents one distinct refund.
/// Network callers must use the webhook path so redeliveries are idempotent.
pub async fn upsert_donation_record_with_refund_mode(
    pool: &PgPool,
    input: &UpsertDonationRecordInput,
    incremental_refund_delta: bool,
) -> DonationResult<UpsertDonationRecordOutcome> {
    apply_donation_record(pool, input, incremental_refund_delta, None, None).await
}

/// A reclaimed webhook may already have committed its ledger change. The marker and the
/// balance update share a transaction, while role reconciliation can retry independently.
pub async fn apply_webhook_donation(
    pool: &PgPool,
    event_id: i64,
    input: &UpsertDonationRecordInput,
    incremental_refund_delta: bool,
) -> DonationResult<UpsertDonationRecordOutcome> {
    apply_webhook_donation_with_refund_id(pool, event_id, input, incremental_refund_delta, None)
        .await
}

pub(crate) async fn apply_webhook_donation_with_refund_id(
    pool: &PgPool,
    event_id: i64,
    input: &UpsertDonationRecordInput,
    incremental_refund_delta: bool,
    refund_id: Option<&str>,
) -> DonationResult<UpsertDonationRecordOutcome> {
    apply_donation_record(
        pool,
        input,
        incremental_refund_delta,
        Some(event_id),
        refund_id,
    )
    .await
}

/// A cumulative snapshot and the sum of distinct refund events describe the same total.
/// Never add one to the other. If some events were never delivered, a later reconciliation
/// can raise the total without a premature revocation of the supporter role.
fn merge_refund_delta(
    evidence: &mut BTreeMap<String, i64>,
    refund_id: Option<&str>,
    envelope: Option<&str>,
    delta: i64,
    previous: i64,
    amount: i64,
) -> DonationResult<i64> {
    let identity = if let Some(key) = refund_id {
        format!("refund:{key}")
    } else if let Some(key) = envelope {
        format!("event:{key}")
    } else {
        format!("import:{}", evidence.len())
    };
    let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
    if delta <= 0 || evidence.get(&digest).is_some_and(|&v| v != delta) {
        return Err(super::DonationError::Conflict(
            "The refund amount is inconsistent. Verify the provider balance before retrying."
                .into(),
        ));
    }
    evidence.insert(digest, delta);
    let total = evidence
        .values()
        .copied()
        .try_fold(0i64, i64::checked_add)
        .ok_or_else(|| super::DonationError::Validation("The refund total is too large.".into()))?;
    let observed = if amount > 0 { total.min(amount) } else { total };
    Ok(previous.max(observed))
}

// Claim ambiguous pre-upgrade events before taking ledger locks, in the same
// order as live webhook delivery. A provider snapshot supplies cumulative totals.
async fn resolve_legacy_webhooks(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_ids: &[i64],
    providers: &[&str],
    tx_ids: &[&str],
    refunded_cents: &[i64],
) -> DonationResult<()> {
    sqlx::query(
        r#"UPDATE donation_webhook_events e SET ledger_applied = TRUE, status = 'processed',
                 processed_at = utc_now_iso(), detail_json = '{"stage":"provider_reconciled"}'
             FROM UNNEST($1::bigint[], $2::text[], $3::text[], $4::bigint[])
                 AS d(guild_id, provider, tx_id, refunded_cents)
             WHERE e.ledger_applied IS NULL AND d.refunded_cents > 0 AND e.guild_id = d.guild_id
               AND e.provider = d.provider AND e.external_transaction_id = d.tx_id"#,
    )
    .bind(guild_ids)
    .bind(providers)
    .bind(tx_ids)
    .bind(refunded_cents)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_donation_record(
    pool: &PgPool,
    input: &UpsertDonationRecordInput,
    incremental_refund_delta: bool,
    event_id: Option<i64>,
    refund_id: Option<&str>,
) -> DonationResult<UpsertDonationRecordOutcome> {
    let mut tx = pool.begin().await?;
    let mut envelope = None;
    if let Some(event_id) = event_id {
        let (applied, key): (Option<bool>, String) = sqlx::query_as(
            "SELECT ledger_applied, idempotency_key FROM donation_webhook_events WHERE id = $1 AND guild_id = $2
             AND provider = $3 AND external_transaction_id = $4 FOR UPDATE",
        )
        .bind(event_id)
        .bind(input.guild_id as i64)
        .bind(&input.provider)
        .bind(&input.external_transaction_id)
        .fetch_one(&mut *tx)
        .await?;
        envelope = Some(key);
        if applied.is_none() && (incremental_refund_delta || input.refunded_cents <= 0) {
            return Err(super::DonationError::Conflict(
                "This historical refund requires a cumulative Givebutter reconciliation before retry.".into(),
            ));
        }
        if applied == Some(true) {
            let saved = sqlx::query_as::<_, UpsertedDonationRecordRow>(
                "SELECT *, FALSE AS was_inserted, COALESCE(legacy_refund_review_cents, 0) > 0 AS requires_refund_review
                 FROM donation_records WHERE guild_id = $1 AND provider = $2 AND external_transaction_id = $3",
            )
            .bind(input.guild_id as i64)
            .bind(&input.provider)
            .bind(&input.external_transaction_id)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(UpsertDonationRecordOutcome {
                record: saved.record,
                requires_refund_review: saved.requires_refund_review,
                inserted: false,
                changed: false,
                transitioned_to_refunded: false,
            });
        }
        sqlx::query("UPDATE donation_webhook_events SET ledger_applied = TRUE WHERE id = $1")
            .bind(event_id)
            .execute(&mut *tx)
            .await?;
    } else if input.source == "reconciliation" && !incremental_refund_delta {
        resolve_legacy_webhooks(
            &mut tx,
            &[input.guild_id as i64],
            &[input.provider.as_str()],
            &[input.external_transaction_id.as_str()],
            &[input.refunded_cents],
        )
        .await?;
    }

    // Serialize concurrent inserts/updates for the same external transaction across workers.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('donation_tx:' || $1::text), hashtext($2 || ':' || $3))")
        .bind(input.guild_id as i64)
        .bind(&input.provider)
        .bind(&input.external_transaction_id)
        .execute(&mut *tx)
        .await?;

    // Align with `revoke_links_for_refunded_email` on a shared per-donor-email advisory lock.
    if let Some(ref email_hash) = input.donor_email_hash {
        lock_donor_email_xact(&mut tx, input.guild_id, email_hash).await?;
    }

    type ExistingRecord = (String, i64, i64, Option<String>, String);
    let existing: Option<ExistingRecord> = sqlx::query_as(
        r#"
        SELECT status, amount_cents, refunded_cents, donor_email_hash, refund_delta_evidence::text
        FROM donation_records
        WHERE guild_id = $1 AND provider = $2 AND external_transaction_id = $3
        FOR UPDATE
        "#,
    )
    .bind(input.guild_id as i64)
    .bind(&input.provider)
    .bind(&input.external_transaction_id)
    .fetch_optional(&mut *tx)
    .await?;

    if input.donor_email_hash.is_none()
        && let Some((_, _, _, Some(ref existing_hash), _)) = existing
    {
        lock_donor_email_xact(&mut tx, input.guild_id, existing_hash).await?;
    }

    let was_refunded = existing
        .as_ref()
        .is_some_and(|(st, amt, ref_c, _, _)| st == "refunded" || (*amt > 0 && *ref_c >= *amt));

    let clean_amount = input.amount_cents.max(0);
    let mut clean_refunded = input.refunded_cents.max(0);
    let mut evidence_json = existing
        .as_ref()
        .map(|r| r.4.clone())
        .unwrap_or_else(|| "{}".into());
    if incremental_refund_delta {
        let mut evidence = serde_json::from_str(&evidence_json)
            .map_err(|_| super::DonationError::Validation("Invalid refund evidence.".into()))?;
        clean_refunded = merge_refund_delta(
            &mut evidence,
            refund_id,
            envelope.as_deref(),
            input.refunded_cents,
            existing.as_ref().map_or(0, |r| r.2),
            clean_amount.max(existing.as_ref().map_or(0, |r| r.1)),
        )?;
        evidence_json = serde_json::to_string(&evidence).map_err(|_| {
            super::DonationError::Validation("Could not encode refund evidence.".into())
        })?;
    }
    let insert_status = if clean_amount > 0 && clean_refunded >= clean_amount {
        "refunded"
    } else {
        input.status.as_str()
    };

    let upserted: UpsertedDonationRecordRow = sqlx::query_as(
        r#"
        INSERT INTO donation_records (
            guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
            amount_cents, refunded_cents, currency, status, is_recurring,
            campaign_code, donated_at, refunded_at, source, created_at, updated_at, refund_delta_evidence
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, utc_now_iso(), utc_now_iso(), $15::text::jsonb)
        ON CONFLICT (guild_id, provider, external_transaction_id) DO UPDATE SET
            donor_email_hash = COALESCE(EXCLUDED.donor_email_hash, donation_records.donor_email_hash),
            masked_email     = COALESCE(EXCLUDED.masked_email, donation_records.masked_email),
            amount_cents     = GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents),
            refunded_cents   = GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents),
            legacy_refund_review_cents = CASE
                WHEN donation_records.legacy_refund_review_cents IS NULL OR EXCLUDED.status = 'refunded' THEN NULL
                WHEN EXCLUDED.source = 'reconciliation' AND EXCLUDED.status = 'partially_refunded'
                     AND EXCLUDED.amount_cents = donation_records.amount_cents
                     AND EXCLUDED.currency = donation_records.currency
                     AND EXCLUDED.refunded_cents > 0 AND EXCLUDED.refunded_cents < donation_records.refunded_cents
                    THEN EXCLUDED.refunded_cents
                ELSE 0
            END,
            refund_delta_evidence = EXCLUDED.refund_delta_evidence,
            currency         = EXCLUDED.currency,
            status           = CASE
                                 WHEN donation_records.status = 'refunded'
                                      OR EXCLUDED.status = 'refunded'
                                      OR (
                                          GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents) > 0
                                          AND GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents)
                                              >= GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents)
                                      )
                                     THEN 'refunded'
                                 WHEN donation_records.status = 'partially_refunded'
                                      OR EXCLUDED.status = 'partially_refunded'
                                      OR GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents) > 0
                                     THEN 'partially_refunded'
                                 WHEN donation_records.status = 'succeeded'
                                      OR EXCLUDED.status = 'succeeded'
                                     THEN 'succeeded'
                                 WHEN donation_records.status = 'failed'
                                      OR EXCLUDED.status = 'failed'
                                     THEN 'failed'
                                 ELSE 'pending'
                               END,
            is_recurring     = EXCLUDED.is_recurring OR donation_records.is_recurring,
            campaign_code    = COALESCE(EXCLUDED.campaign_code, donation_records.campaign_code),
            refunded_at      = COALESCE(EXCLUDED.refunded_at, donation_records.refunded_at),
            updated_at       = utc_now_iso()
        RETURNING id, guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
                  amount_cents, refunded_cents, currency, status, is_recurring, campaign_code,
                  donated_at, refunded_at, source, created_at, updated_at,
                  COALESCE(legacy_refund_review_cents, 0) > 0 AS requires_refund_review, (xmax = 0) AS was_inserted
        "#,
    )
    .bind(input.guild_id as i64)
    .bind(&input.provider)
    .bind(&input.external_transaction_id)
    .bind(&input.donor_email_hash)
    .bind(&input.masked_email)
    .bind(clean_amount)
    .bind(clean_refunded)
    .bind(&input.currency)
    .bind(insert_status)
    .bind(input.is_recurring)
    .bind(&input.campaign_code)
    .bind(&input.donated_at)
    .bind(&input.refunded_at)
    .bind(&input.source)
    .bind(evidence_json)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let inserted = upserted.was_inserted;
    let record = upserted.record;
    let changed = match &existing {
        None => true,
        Some((st, amt, ref_c, hash, _)) => {
            st != &record.status
                || *amt != record.amount_cents
                || *ref_c != record.refunded_cents
                || *hash != record.donor_email_hash
        }
    };
    let is_now_refunded = record.is_fully_refunded();
    if upserted.requires_refund_review {
        tracing::warn!(
            guild_id = record.guild_id,
            record_id = record.id,
            "Historical refund exceeds provider snapshot. Review before correcting the ledger."
        );
    }
    Ok(UpsertDonationRecordOutcome {
        requires_refund_review: upserted.requires_refund_review,
        record,
        inserted,
        changed,
        transitioned_to_refunded: !was_refunded && is_now_refunded,
    })
}

fn merge_donation_status(
    a_status: &str,
    b_status: &str,
    merged_amount: i64,
    merged_refunded: i64,
) -> String {
    if a_status == "refunded"
        || b_status == "refunded"
        || (merged_amount > 0 && merged_refunded >= merged_amount)
    {
        "refunded".to_string()
    } else if a_status == "partially_refunded"
        || b_status == "partially_refunded"
        || merged_refunded > 0
    {
        "partially_refunded".to_string()
    } else if a_status == "succeeded" || b_status == "succeeded" {
        "succeeded".to_string()
    } else if a_status == "failed" || b_status == "failed" {
        "failed".to_string()
    } else {
        "pending".to_string()
    }
}

/// Deduplicate any repeated `(guild_id, provider, external_transaction_id)` rows within a single
/// batch using the same monotonic conflict-resolution rules as PostgreSQL's `ON CONFLICT DO UPDATE`,
/// returning entries in deterministic canonical key order (preventing `21000` duplicate-row errors
/// and ensuring deadlock-free lock acquisition order).
fn deduplicate_and_sort_batch(
    inputs: &[UpsertDonationRecordInput],
) -> Vec<UpsertDonationRecordInput> {
    let mut by_key: BTreeMap<(i64, String, String), UpsertDonationRecordInput> = BTreeMap::new();
    for raw in inputs {
        let clean_amount = raw.amount_cents.max(0);
        let clean_refunded = raw.refunded_cents.max(0);
        let normalized_status = if clean_amount > 0 && clean_refunded >= clean_amount {
            "refunded".to_string()
        } else {
            raw.status.clone()
        };
        let key = (
            raw.guild_id as i64,
            raw.provider.clone(),
            raw.external_transaction_id.clone(),
        );
        match by_key.get_mut(&key) {
            Some(existing) => {
                let merged_amount = existing.amount_cents.max(clean_amount);
                let merged_refunded = existing.refunded_cents.max(clean_refunded);
                existing.status = merge_donation_status(
                    &existing.status,
                    &normalized_status,
                    merged_amount,
                    merged_refunded,
                );
                existing.amount_cents = merged_amount;
                existing.refunded_cents = merged_refunded;
                if raw.donor_email_hash.is_some() {
                    existing.donor_email_hash = raw.donor_email_hash.clone();
                }
                if raw.masked_email.is_some() {
                    existing.masked_email = raw.masked_email.clone();
                }
                existing.currency = raw.currency.clone();
                existing.is_recurring = existing.is_recurring || raw.is_recurring;
                if raw.campaign_code.is_some() {
                    existing.campaign_code = raw.campaign_code.clone();
                }
                if raw.refunded_at.is_some() {
                    existing.refunded_at = raw.refunded_at.clone();
                }
            }
            None => {
                let mut cloned = raw.clone();
                cloned.amount_cents = clean_amount;
                cloned.refunded_cents = clean_refunded;
                cloned.status = normalized_status;
                by_key.insert(key, cloned);
            }
        }
    }
    by_key.into_values().collect()
}

/// Bulk-upsert a page of donation records using `UNNEST` inside bounded transactions (up to
/// [`DONATION_UPSERT_BATCH_CHUNK`] rows per transaction), preserving the exact advisory-lock,
/// monotonic merge, drift-detection, and refund-transition semantics of [`upsert_donation_record`].
pub async fn upsert_donation_records_batch(
    pool: &PgPool,
    inputs: &[UpsertDonationRecordInput],
) -> DonationResult<BatchUpsertDonationRecordsOutcome> {
    if inputs.is_empty() {
        return Ok(BatchUpsertDonationRecordsOutcome::default());
    }

    let merged = deduplicate_and_sort_batch(inputs);
    let mut out = BatchUpsertDonationRecordsOutcome::default();
    let mut refunded_hashes_seen: HashSet<String> = HashSet::new();

    for chunk in merged.chunks(DONATION_UPSERT_BATCH_CHUNK) {
        let mut guild_ids: Vec<i64> = Vec::with_capacity(chunk.len());
        let mut providers: Vec<&str> = Vec::with_capacity(chunk.len());
        let mut tx_ids: Vec<&str> = Vec::with_capacity(chunk.len());
        let mut email_hashes: Vec<Option<&str>> = Vec::with_capacity(chunk.len());
        let mut masked_emails: Vec<Option<&str>> = Vec::with_capacity(chunk.len());
        let mut amounts: Vec<i64> = Vec::with_capacity(chunk.len());
        let mut refundeds: Vec<i64> = Vec::with_capacity(chunk.len());
        let mut currencies: Vec<&str> = Vec::with_capacity(chunk.len());
        let mut statuses: Vec<&str> = Vec::with_capacity(chunk.len());
        let mut is_recurrings: Vec<bool> = Vec::with_capacity(chunk.len());
        let mut campaign_codes: Vec<Option<&str>> = Vec::with_capacity(chunk.len());
        let mut donated_ats: Vec<&str> = Vec::with_capacity(chunk.len());
        let mut refunded_ats: Vec<Option<&str>> = Vec::with_capacity(chunk.len());
        let mut sources: Vec<&str> = Vec::with_capacity(chunk.len());

        let mut lock_email_gids: Vec<i64> = Vec::new();
        let mut lock_email_hashes: Vec<&str> = Vec::new();
        let mut locked_email_pairs: HashSet<(i64, String)> = HashSet::new();

        for item in chunk {
            let gid_i64 = item.guild_id as i64;
            guild_ids.push(gid_i64);
            providers.push(item.provider.as_str());
            tx_ids.push(item.external_transaction_id.as_str());
            email_hashes.push(item.donor_email_hash.as_deref());
            masked_emails.push(item.masked_email.as_deref());
            amounts.push(item.amount_cents.max(0));
            refundeds.push(item.refunded_cents.max(0));
            currencies.push(item.currency.as_str());
            statuses.push(item.status.as_str());
            is_recurrings.push(item.is_recurring);
            campaign_codes.push(item.campaign_code.as_deref());
            donated_ats.push(item.donated_at.as_str());
            refunded_ats.push(item.refunded_at.as_deref());
            sources.push(item.source.as_str());

            if let Some(ref hash) = item.donor_email_hash
                && locked_email_pairs.insert((gid_i64, hash.clone()))
            {
                lock_email_gids.push(gid_i64);
                lock_email_hashes.push(hash.as_str());
            }
        }

        let mut tx = pool.begin().await?;

        resolve_legacy_webhooks(&mut tx, &guild_ids, &providers, &tx_ids, &refundeds).await?;

        // 1. Acquire transaction-scoped advisory locks on all external transactions in canonical order.
        sqlx::query(
            r#"
            SELECT pg_advisory_xact_lock(k1, k2)
            FROM (
                SELECT DISTINCT
                    hashtext('donation_tx:' || t.guild_id::text) AS k1,
                    hashtext(t.provider || ':' || t.external_transaction_id) AS k2
                FROM UNNEST($1::bigint[], $2::text[], $3::text[])
                    AS t(guild_id, provider, external_transaction_id)
                ORDER BY 1, 2
            ) locks
            "#,
        )
        .bind(&guild_ids)
        .bind(&providers)
        .bind(&tx_ids)
        .execute(&mut *tx)
        .await?;

        // 2. Acquire shared per-donor-email advisory locks in canonical order to serialize with refunds.
        if !lock_email_gids.is_empty() {
            sqlx::query(
                r#"
                SELECT pg_advisory_xact_lock(k1, k2)
                FROM (
                    SELECT DISTINCT
                        hashtext('donor_email:' || t.guild_id::text) AS k1,
                        hashtext(t.email_hash) AS k2
                    FROM UNNEST($1::bigint[], $2::text[])
                        AS t(guild_id, email_hash)
                    ORDER BY 1, 2
                ) locks
                "#,
            )
            .bind(&lock_email_gids)
            .bind(&lock_email_hashes)
            .execute(&mut *tx)
            .await?;
        }

        // 3. Snapshot pre-existing rows FOR UPDATE so we can detect drift and refund transitions accurately.
        #[allow(clippy::type_complexity)]
        let existing_rows: Vec<(i64, String, String, String, i64, i64, Option<String>)> =
            sqlx::query_as(
                r#"
                SELECT dr.guild_id, dr.provider, dr.external_transaction_id,
                       dr.status, dr.amount_cents, dr.refunded_cents, dr.donor_email_hash
                FROM donation_records dr
                JOIN UNNEST($1::bigint[], $2::text[], $3::text[])
                    AS k(guild_id, provider, external_transaction_id)
                  ON dr.guild_id = k.guild_id
                 AND dr.provider = k.provider
                 AND dr.external_transaction_id = k.external_transaction_id
                ORDER BY dr.guild_id, dr.provider, dr.external_transaction_id
                FOR UPDATE OF dr
                "#,
            )
            .bind(&guild_ids)
            .bind(&providers)
            .bind(&tx_ids)
            .fetch_all(&mut *tx)
            .await?;

        type ExistingDonationKey = (i64, String, String);
        type ExistingDonationSnapshot = (String, i64, i64, Option<String>);

        let mut existing_map: HashMap<ExistingDonationKey, ExistingDonationSnapshot> =
            HashMap::with_capacity(existing_rows.len());
        let mut extra_email_gids: Vec<i64> = Vec::new();
        let mut extra_email_hashes: Vec<String> = Vec::new();
        for (gid, prov, ext_id, st, amt, ref_c, hash) in existing_rows {
            if let Some(ref existing_hash) = hash
                && locked_email_pairs.insert((gid, existing_hash.clone()))
            {
                extra_email_gids.push(gid);
                extra_email_hashes.push(existing_hash.clone());
            }
            existing_map.insert((gid, prov, ext_id), (st, amt, ref_c, hash));
        }

        if !extra_email_gids.is_empty() {
            sqlx::query(
                r#"
                SELECT pg_advisory_xact_lock(k1, k2)
                FROM (
                    SELECT DISTINCT
                        hashtext('donor_email:' || t.guild_id::text) AS k1,
                        hashtext(t.email_hash) AS k2
                    FROM UNNEST($1::bigint[], $2::text[])
                        AS t(guild_id, email_hash)
                    ORDER BY 1, 2
                ) locks
                "#,
            )
            .bind(&extra_email_gids)
            .bind(&extra_email_hashes)
            .execute(&mut *tx)
            .await?;
        }

        // 4. Bulk upsert all rows in this page via UNNEST in a single SQL round-trip.
        let upserted_rows: Vec<UpsertedDonationRecordRow> = sqlx::query_as(
            r#"
            INSERT INTO donation_records (
                guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
                amount_cents, refunded_cents, currency, status, is_recurring,
                campaign_code, donated_at, refunded_at, source, created_at, updated_at
            )
            SELECT
                u.guild_id, u.provider, u.external_transaction_id, u.donor_email_hash, u.masked_email,
                u.amount_cents, u.refunded_cents, u.currency, u.status, u.is_recurring,
                u.campaign_code, u.donated_at, u.refunded_at, u.source, utc_now_iso(), utc_now_iso()
            FROM UNNEST(
                $1::bigint[], $2::text[], $3::text[], $4::text[], $5::text[],
                $6::bigint[], $7::bigint[], $8::text[], $9::text[], $10::bool[],
                $11::text[], $12::text[], $13::text[], $14::text[]
            ) AS u(
                guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
                amount_cents, refunded_cents, currency, status, is_recurring,
                campaign_code, donated_at, refunded_at, source
            )
            ON CONFLICT (guild_id, provider, external_transaction_id) DO UPDATE SET
                donor_email_hash = COALESCE(EXCLUDED.donor_email_hash, donation_records.donor_email_hash),
                masked_email     = COALESCE(EXCLUDED.masked_email, donation_records.masked_email),
                amount_cents     = GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents),
                refunded_cents   = GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents),
                legacy_refund_review_cents = CASE
                    WHEN donation_records.legacy_refund_review_cents IS NULL OR EXCLUDED.status = 'refunded' THEN NULL
                    WHEN EXCLUDED.source = 'reconciliation' AND EXCLUDED.status = 'partially_refunded'
                         AND EXCLUDED.amount_cents = donation_records.amount_cents
                         AND EXCLUDED.currency = donation_records.currency
                         AND EXCLUDED.refunded_cents > 0 AND EXCLUDED.refunded_cents < donation_records.refunded_cents
                        THEN EXCLUDED.refunded_cents
                    ELSE 0
                END,
                currency         = EXCLUDED.currency,
                status           = CASE
                                     WHEN donation_records.status = 'refunded'
                                          OR EXCLUDED.status = 'refunded'
                                          OR (
                                              GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents) > 0
                                              AND GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents)
                                                  >= GREATEST(EXCLUDED.amount_cents, donation_records.amount_cents)
                                          )
                                         THEN 'refunded'
                                     WHEN donation_records.status = 'partially_refunded'
                                          OR EXCLUDED.status = 'partially_refunded'
                                          OR GREATEST(EXCLUDED.refunded_cents, donation_records.refunded_cents) > 0
                                         THEN 'partially_refunded'
                                     WHEN donation_records.status = 'succeeded'
                                          OR EXCLUDED.status = 'succeeded'
                                         THEN 'succeeded'
                                     WHEN donation_records.status = 'failed'
                                          OR EXCLUDED.status = 'failed'
                                         THEN 'failed'
                                     ELSE 'pending'
                                   END,
                is_recurring     = EXCLUDED.is_recurring OR donation_records.is_recurring,
                campaign_code    = COALESCE(EXCLUDED.campaign_code, donation_records.campaign_code),
                refunded_at      = COALESCE(EXCLUDED.refunded_at, donation_records.refunded_at),
                updated_at       = utc_now_iso()
            RETURNING id, guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
                      amount_cents, refunded_cents, currency, status, is_recurring, campaign_code,
                      donated_at, refunded_at, source, created_at, updated_at,
                      COALESCE(legacy_refund_review_cents, 0) > 0 AS requires_refund_review, (xmax = 0) AS was_inserted
            "#,
        )
        .bind(&guild_ids)
        .bind(&providers)
        .bind(&tx_ids)
        .bind(&email_hashes)
        .bind(&masked_emails)
        .bind(&amounts)
        .bind(&refundeds)
        .bind(&currencies)
        .bind(&statuses)
        .bind(&is_recurrings)
        .bind(&campaign_codes)
        .bind(&donated_ats)
        .bind(&refunded_ats)
        .bind(&sources)
        .fetch_all(&mut *tx)
        .await?;

        tx.commit().await?;

        for upserted in upserted_rows {
            let inserted = upserted.was_inserted;
            let record = upserted.record;
            let key = (
                record.guild_id,
                record.provider.clone(),
                record.external_transaction_id.clone(),
            );
            let existing = existing_map.get(&key);
            let was_refunded = existing.is_some_and(|(st, amt, ref_c, _)| {
                st == "refunded" || (*amt > 0 && *ref_c >= *amt)
            });
            let changed = match existing {
                None => true,
                Some((st, amt, ref_c, hash)) => {
                    st != &record.status
                        || *amt != record.amount_cents
                        || *ref_c != record.refunded_cents
                        || *hash != record.donor_email_hash
                }
            };
            let is_now_refunded = record.is_fully_refunded();
            let transitioned_to_refunded = !was_refunded && is_now_refunded;

            out.records_upserted += 1;
            if inserted {
                out.inserted_count += 1;
            }
            if changed || upserted.requires_refund_review {
                out.drift_count += 1;
            }
            if upserted.requires_refund_review {
                tracing::warn!(
                    guild_id = record.guild_id,
                    record_id = record.id,
                    "Historical refund exceeds provider snapshot. Review before correcting the ledger."
                );
            } else if is_now_refunded {
                if transitioned_to_refunded {
                    out.refunds_processed += 1;
                }
                if let Some(ref hash) = record.donor_email_hash
                    && refunded_hashes_seen.insert(hash.clone())
                {
                    out.refunded_email_hashes.push(hash.clone());
                }
            }

            out.records.push(UpsertDonationRecordOutcome {
                requires_refund_review: upserted.requires_refund_review,
                record,
                inserted,
                changed,
                transitioned_to_refunded,
            });
        }
    }

    Ok(out)
}

/// Returns true if the given HMAC email hash has at least one active, non-fully-refunded donation.
pub async fn email_hash_has_qualifying_donation_exec<'e, E>(
    executor: E,
    guild_id: u64,
    email_hash: &str,
) -> DonationResult<bool>
where
    E: sqlx::PgExecutor<'e>,
{
    let exists: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM donation_records
            WHERE guild_id = $1
              AND donor_email_hash = $2
              AND status IN ('succeeded', 'partially_refunded')
              AND amount_cents > 0
              AND refunded_cents < amount_cents
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(email_hash)
    .fetch_one(executor)
    .await?;
    Ok(exists)
}

/// Returns true if the given HMAC email hash has at least one active, non-fully-refunded donation.
pub async fn email_hash_has_qualifying_donation(
    pool: &PgPool,
    guild_id: u64,
    email_hash: &str,
) -> DonationResult<bool> {
    email_hash_has_qualifying_donation_exec(pool, guild_id, email_hash).await
}

pub async fn count_ledger_records(pool: &PgPool, guild_id: u64) -> DonationResult<i64> {
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM donation_records WHERE guild_id = $1")
        .bind(guild_id as i64)
        .fetch_one(pool)
        .await?;
    Ok(n)
}

pub async fn list_recent_donation_records(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> DonationResult<(Vec<DonationRecordRow>, i64)> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);
    let (total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM donation_records WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    let rows: Vec<DonationRecordRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, provider, external_transaction_id, donor_email_hash, masked_email,
               amount_cents, refunded_cents, currency, status, is_recurring, campaign_code,
               donated_at, refunded_at, source, created_at, updated_at
        FROM donation_records
        WHERE guild_id = $1
        ORDER BY donated_at DESC, id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(lim)
    .bind(off)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Atomically claim an idempotency key for an incoming webhook event.
/// Returns `Ok(Some(row))` if inserted (first time seen), reclaimed from a prior `'failed'`
/// attempt, or reclaimed from a stale crashed `'processing'` attempt (`processed_at IS NULL`
/// older than `STALE_WEBHOOK_PROCESSING_MINUTES`), or `Ok(None)` if actively processing /
/// already processed / ignored.
#[allow(clippy::too_many_arguments)]
pub async fn record_webhook_event_if_new(
    pool: &PgPool,
    guild_id: u64,
    provider: &str,
    idempotency_key: &str,
    event_type: &str,
    external_transaction_id: Option<&str>,
    status: &str,
    detail_json: &str,
) -> DonationResult<Option<DonationWebhookEventRow>> {
    let stale_cutoff = (chrono::Utc::now()
        - chrono::Duration::minutes(STALE_WEBHOOK_PROCESSING_MINUTES))
    .format("%Y-%m-%dT%H:%M:%SZ")
    .to_string();

    let row: Option<DonationWebhookEventRow> = sqlx::query_as(
        r#"
        INSERT INTO donation_webhook_events (
            guild_id, provider, idempotency_key, event_type, external_transaction_id,
            status, detail_json, received_at, processed_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, utc_now_iso(),
            CASE WHEN $6 = 'processing' THEN NULL ELSE utc_now_iso() END
        )
        ON CONFLICT (idempotency_key) DO UPDATE SET
            event_type              = EXCLUDED.event_type,
            external_transaction_id = COALESCE(EXCLUDED.external_transaction_id, donation_webhook_events.external_transaction_id),
            status                  = EXCLUDED.status,
            detail_json             = EXCLUDED.detail_json,
            received_at             = utc_now_iso(),
            processed_at            = CASE WHEN EXCLUDED.status = 'processing' THEN NULL ELSE utc_now_iso() END
        WHERE donation_webhook_events.guild_id = EXCLUDED.guild_id
          AND donation_webhook_events.provider = EXCLUDED.provider
          AND (donation_webhook_events.external_transaction_id IS NULL OR
               donation_webhook_events.external_transaction_id = EXCLUDED.external_transaction_id)
          AND (donation_webhook_events.status = 'failed' OR (
               donation_webhook_events.status = 'processing'
               AND donation_webhook_events.processed_at IS NULL
               AND donation_webhook_events.received_at < $8
           ))
        RETURNING id, guild_id, provider, idempotency_key, event_type, external_transaction_id,
                  status, detail_json, received_at, processed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(provider)
    .bind(idempotency_key)
    .bind(event_type)
    .bind(external_transaction_id)
    .bind(status)
    .bind(detail_json)
    .bind(&stale_cutoff)
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn update_webhook_event_status(
    pool: &PgPool,
    event_row_id: i64,
    status: &str,
    detail_json: &str,
) -> DonationResult<()> {
    sqlx::query(
        r#"
        UPDATE donation_webhook_events
        SET status = $2,
            detail_json = $3,
            processed_at = utc_now_iso()
        WHERE id = $1 AND (status <> 'processed' OR $2 = 'processed')
        "#,
    )
    .bind(event_row_id)
    .bind(status)
    .bind(detail_json)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_webhook_events(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> DonationResult<(Vec<DonationWebhookEventRow>, i64)> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);
    let (total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM donation_webhook_events WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    let rows: Vec<DonationWebhookEventRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, provider, idempotency_key, event_type, external_transaction_id,
               status, detail_json, received_at, processed_at
        FROM donation_webhook_events
        WHERE guild_id = $1
        ORDER BY id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(lim)
    .bind(off)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

pub async fn create_reconciliation_run(
    pool: &PgPool,
    guild_id: u64,
    trigger: &str,
    initial_ledger_count: i64,
) -> DonationResult<DonationReconciliationRunRow> {
    let row: DonationReconciliationRunRow = sqlx::query_as(
        r#"
        INSERT INTO donation_reconciliation_runs (
            guild_id, trigger, status, ledger_count, started_at
        )
        VALUES ($1, $2, 'ok', $3, utc_now_iso())
        RETURNING id, guild_id, trigger, status, provider_count, ledger_count, records_upserted,
                  refunds_processed, roles_revoked, drift_count, error_message, started_at, completed_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(trigger)
    .bind(initial_ledger_count)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

#[allow(clippy::too_many_arguments)]
pub async fn complete_reconciliation_run(
    pool: &PgPool,
    run_id: i64,
    status: &str,
    provider_count: i64,
    ledger_count: i64,
    records_upserted: i64,
    refunds_processed: i64,
    roles_revoked: i64,
    drift_count: i64,
    error_message: Option<&str>,
) -> DonationResult<DonationReconciliationRunRow> {
    let row: DonationReconciliationRunRow = sqlx::query_as(
        r#"
        UPDATE donation_reconciliation_runs
        SET status = $2,
            provider_count = $3,
            ledger_count = $4,
            records_upserted = $5,
            refunds_processed = $6,
            roles_revoked = $7,
            drift_count = $8,
            error_message = $9,
            completed_at = utc_now_iso()
        WHERE id = $1
        RETURNING id, guild_id, trigger, status, provider_count, ledger_count, records_upserted,
                  refunds_processed, roles_revoked, drift_count, error_message, started_at, completed_at
        "#,
    )
    .bind(run_id)
    .bind(status)
    .bind(provider_count)
    .bind(ledger_count)
    .bind(records_upserted)
    .bind(refunds_processed)
    .bind(roles_revoked)
    .bind(drift_count)
    .bind(error_message)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn list_reconciliation_runs(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
) -> DonationResult<Vec<DonationReconciliationRunRow>> {
    let lim = limit.clamp(1, 50);
    let rows: Vec<DonationReconciliationRunRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, trigger, status, provider_count, ledger_count, records_upserted,
               refunds_processed, roles_revoked, drift_count, error_message, started_at, completed_at
        FROM donation_reconciliation_runs
        WHERE guild_id = $1
        ORDER BY id DESC
        LIMIT $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(lim)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Persistent per-guild watermark key in `scheduled_job_runs` tracking the last time a Givebutter
/// pagination-truncation Discord alert card was actually delivered to `#mod-log`.
pub const JOB_DONATION_TRUNCATION_ALERT: &str = "donation_truncation_alert";

/// Record that a Givebutter pagination-truncation Discord alert card was delivered to `#mod-log`
/// for `guild_id`. Stored separately from `donation_reconciliation_runs` so suppressed hourly runs
/// do not reset the 24-hour reminder window.
pub async fn record_truncation_alert_sent(pool: &PgPool, guild_id: u64) -> DonationResult<()> {
    crate::db::jobs::record_run(pool, guild_id, JOB_DONATION_TRUNCATION_ALERT).await?;
    Ok(())
}

/// Returns `true` if a Givebutter pagination-truncation Discord alert card was delivered for
/// `guild_id` within the last `within_hours` hours.
pub async fn has_recent_truncation_alert(
    pool: &PgPool,
    guild_id: u64,
    within_hours: i64,
) -> DonationResult<bool> {
    if within_hours <= 0 {
        return Ok(false);
    }
    let Some(last_sent) =
        crate::db::jobs::get_last_run(pool, guild_id, JOB_DONATION_TRUNCATION_ALERT).await?
    else {
        return Ok(false);
    };
    Ok(chrono::Utc::now().signed_duration_since(last_sent) < chrono::Duration::hours(within_hours))
}

pub async fn get_overview_stats(
    pool: &PgPool,
    guild_id: u64,
) -> DonationResult<DonationOverviewStats> {
    let gid = guild_id as i64;
    let (verified_links, pending_links, revoked_links): (i64, i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COALESCE(SUM(CASE WHEN status = 'verified' THEN 1 ELSE 0 END), 0)::bigint,
            COALESCE(SUM(CASE WHEN status = 'pending' THEN 1 ELSE 0 END), 0)::bigint,
            COALESCE(SUM(CASE WHEN status = 'revoked' THEN 1 ELSE 0 END), 0)::bigint
        FROM donor_member_links
        WHERE guild_id = $1
        "#,
    )
    .bind(gid)
    .fetch_one(pool)
    .await?;

    let (total_donations, qualifying_donations, refunded_donations, total_net_cents): (
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*)::bigint,
            COALESCE(SUM(CASE WHEN status IN ('succeeded', 'partially_refunded') AND amount_cents > 0 AND refunded_cents < amount_cents THEN 1 ELSE 0 END), 0)::bigint,
            COALESCE(SUM(CASE WHEN status = 'refunded' OR (amount_cents > 0 AND refunded_cents >= amount_cents) THEN 1 ELSE 0 END), 0)::bigint,
            COALESCE(SUM(GREATEST(amount_cents - refunded_cents, 0)) FILTER (WHERE status IN ('succeeded', 'partially_refunded')), 0)::bigint
        FROM donation_records
        WHERE guild_id = $1
        "#,
    )
    .bind(gid)
    .fetch_one(pool)
    .await?;

    let currency_rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT
            UPPER(COALESCE(NULLIF(TRIM(currency), ''), 'USD')) AS currency,
            COALESCE(SUM(GREATEST(amount_cents - refunded_cents, 0)), 0)::bigint AS net_cents
        FROM donation_records
        WHERE guild_id = $1
          AND status IN ('succeeded', 'partially_refunded')
          AND amount_cents > refunded_cents
        GROUP BY UPPER(COALESCE(NULLIF(TRIM(currency), ''), 'USD'))
        ORDER BY currency ASC
        "#,
    )
    .bind(gid)
    .fetch_all(pool)
    .await?;
    let net_cents_by_currency: BTreeMap<String, i64> = currency_rows.into_iter().collect();

    let cutoff_24h = (chrono::Utc::now() - chrono::Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (failed_webhooks_24h,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM donation_webhook_events
        WHERE guild_id = $1
          AND status IN ('failed', 'invalid_signature')
          AND received_at >= $2
        "#,
    )
    .bind(gid)
    .bind(&cutoff_24h)
    .fetch_one(pool)
    .await?;

    Ok(DonationOverviewStats {
        verified_links,
        pending_links,
        revoked_links,
        total_donations,
        qualifying_donations,
        refunded_donations,
        total_net_cents,
        net_cents_by_currency,
        failed_webhooks_24h,
    })
}

#[cfg(test)]
mod refund_evidence {
    use super::*;

    #[test]
    fn snapshot_and_increment_are_overlapping_evidence_in_either_order() {
        for previous in [0, 2500] {
            let mut evidence = BTreeMap::new();
            let first = merge_refund_delta(
                &mut evidence,
                Some("refund1"),
                Some("event1"),
                2500,
                previous,
                5000,
            )
            .unwrap();
            assert_eq!(first, 2500);
            let next = merge_refund_delta(
                &mut evidence,
                Some("refund1"),
                Some("event2"),
                2500,
                first,
                5000,
            )
            .unwrap();
            assert_eq!(next, 2500);
            assert!(
                merge_refund_delta(
                    &mut evidence,
                    Some("refund1"),
                    Some("event3"),
                    4000,
                    next,
                    5000
                )
                .is_err()
            );
            let last = merge_refund_delta(
                &mut evidence,
                Some("refund2"),
                Some("event4"),
                2500,
                next,
                5000,
            )
            .unwrap();
            assert_eq!(last, 5000);
            assert_eq!(evidence.len(), 2);
        }
    }

    #[test]
    fn no_refund_identifier_falls_back_to_the_event_key() {
        let mut evidence = BTreeMap::new();
        for (key, expected) in [("a", 1000), ("a", 1000), ("b", 2000)] {
            assert_eq!(
                merge_refund_delta(&mut evidence, None, Some(key), 1000, 0, 5000).unwrap(),
                expected
            );
        }
        assert!(evidence.keys().all(|key| key.len() == 64));
    }
}
