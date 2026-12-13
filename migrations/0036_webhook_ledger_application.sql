ALTER TABLE donation_webhook_events ADD COLUMN ledger_applied BOOLEAN DEFAULT FALSE;

-- The old handler could mark a delivery failed after committing the ledger.
UPDATE donation_webhook_events SET ledger_applied = TRUE
WHERE status = 'processed'
   OR (status = 'failed' AND detail_json IN
       ('{"reason":"settings_load_failed"}', '{"reason":"refund_revoke_failed"}'));

-- An interrupted legacy handler could have committed only the balance. Only a
-- cumulative provider record can disambiguate that historical per-event delta.
UPDATE donation_webhook_events SET ledger_applied = NULL
WHERE (status = 'processing'
       OR (status = 'failed' AND detail_json = '{"reason":"db_upsert_failed"}'))
  AND lower(btrim(event_type)) LIKE 'refund.%'
  AND EXISTS (
      SELECT 1 FROM donation_records d
      WHERE d.guild_id = donation_webhook_events.guild_id
        AND d.provider = donation_webhook_events.provider
        AND d.external_transaction_id = donation_webhook_events.external_transaction_id
  );

CREATE INDEX donation_webhook_pending_ledger_reconciliation
    ON donation_webhook_events (guild_id, provider, external_transaction_id)
    WHERE ledger_applied IS NULL;
