-- The provider's cumulative refund can already include a late refund webhook.
-- Keep distinct increments separately from that cumulative lower bound. Old balances
-- have unknown provenance, so none of them can seed the sum of observed increments.
-- Keys are SHA-256 digests of refund IDs (or delivery IDs when no refund ID exists).
ALTER TABLE donation_records
    ADD COLUMN refund_delta_evidence JSONB NOT NULL DEFAULT '{}'::jsonb
    CHECK (jsonb_typeof(refund_delta_evidence) = 'object'),
    ADD COLUMN legacy_refund_review_cents BIGINT
    CHECK (legacy_refund_review_cents >= 0 AND legacy_refund_review_cents < amount_cents);

-- Only pre-upgrade full balances with a refund delivery are review candidates.
-- NULL excludes a record. Zero requires a fresh provider read. A positive value
-- is the last contradictory partial total and never changes the ledger by itself.
UPDATE donation_records d SET legacy_refund_review_cents = 0
WHERE d.provider = 'givebutter' AND d.status = 'refunded' AND d.amount_cents > 0
  AND d.amount_cents = d.refunded_cents
  AND EXISTS (
      SELECT 1 FROM donation_webhook_events e
      WHERE e.guild_id = d.guild_id AND e.provider = d.provider
        AND e.external_transaction_id = d.external_transaction_id
        AND e.ledger_applied IS TRUE AND LOWER(e.event_type) LIKE 'refund.%'
  );
