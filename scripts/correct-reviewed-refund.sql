-- Repair one historical Givebutter overcount only after checking the current
-- provider total, currency, transaction and any dispute or chargeback. Run
-- after a successful reconciliation within one hour and a second independent
-- check of the provider transaction. Pause ingestion during the correction.
-- Never use a stale or disputed transaction. This changes the local ledger only.
-- Use the dashboard separately to review any previously revoked supporter link.
--
-- Example invocation with synthetic IDs and amounts in cents
-- psql -X -v guild_id=10 -v record_id=25 -v actor_id=45 \
--   -v expected_cents=5000 -v verified_cents=2500 -v currency=USD \
--   -f scripts/correct-reviewed-refund.sql
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '5s';
-- Take locks in the same order as the webhook handler. Do not print donor identifiers.
SELECT pg_advisory_xact_lock(hashtext('donation_tx:' || guild_id::text),
                             hashtext(provider || ':' || external_transaction_id))
FROM donation_records
WHERE guild_id = :'guild_id'::bigint AND id = :'record_id'::bigint AND provider = 'givebutter';
SELECT pg_advisory_xact_lock(hashtext('donor_email:' || guild_id::text), hashtext(donor_email_hash))
FROM donation_records
WHERE guild_id = :'guild_id'::bigint AND id = :'record_id'::bigint AND provider = 'givebutter'
  AND donor_email_hash IS NOT NULL;

WITH corrected AS (
    UPDATE donation_records d
    SET refunded_cents = :'verified_cents'::bigint,
        status = 'partially_refunded',
        legacy_refund_review_cents = NULL,
        updated_at = utc_now_iso()
    WHERE d.guild_id = :'guild_id'::bigint AND d.id = :'record_id'::bigint
      AND d.provider = 'givebutter' AND d.currency = :'currency'
      AND d.status = 'refunded' AND d.amount_cents = d.refunded_cents
      AND d.refunded_cents = :'expected_cents'::bigint
      AND d.legacy_refund_review_cents = :'verified_cents'::bigint
      AND d.updated_at::timestamptz BETWEEN NOW() - INTERVAL '1 hour' AND NOW()
      AND :'actor_id'::bigint > 0 AND :'guild_id'::bigint > 0
      AND :'verified_cents'::bigint > 0 AND :'verified_cents'::bigint < d.amount_cents
      AND COALESCE((SELECT SUM(value::bigint)
                    FROM jsonb_each_text(d.refund_delta_evidence)), 0) <= :'verified_cents'::bigint
    RETURNING id, guild_id, currency, refunded_cents
), audited AS (
    INSERT INTO admin_audit_logs
        (guild_id, actor_id, actor_name, category, action, summary, details, source)
    SELECT guild_id, :'actor_id'::bigint, 'Database operator', 'donations',
           'donation.refund_corrected', 'Corrected a verified historical refund overcount',
           jsonb_build_object('ledger_record_id', id, 'previous_cents', :'expected_cents'::bigint,
                              'verified_cents', refunded_cents, 'currency', currency), 'system'
    FROM corrected RETURNING id
)
SELECT COUNT(*) = 1 AS applied FROM audited \gset
\if :applied
    COMMIT;
    \echo 'Correction and audit record saved. Review any previously revoked supporter link.'
\else
    ROLLBACK;
    \echo 'No change. Verify the record, balance, currency, actor and refund evidence.'
    -- Fail the invoking process instead of silently reporting an applied correction.
    DO $$ BEGIN RAISE EXCEPTION 'Refund correction preconditions failed'; END $$;
\endif
