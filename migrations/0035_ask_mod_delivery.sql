ALTER TABLE ask_mod_threads
    ADD COLUMN sla_delivery_status TEXT NOT NULL DEFAULT 'pending'
        CHECK (sla_delivery_status IN ('pending', 'unconfirmed', 'failed', 'sent')),
    ADD COLUMN sla_attempted_at TEXT,
    ADD COLUMN sla_retry_at TIMESTAMPTZ;

-- Legacy timestamps were reservations and cannot prove Discord acknowledged delivery.
UPDATE ask_mod_threads
   SET sla_delivery_status = 'unconfirmed', sla_attempted_at = sla_reminded_at, sla_reminded_at = NULL
 WHERE sla_reminded_at IS NOT NULL;

DROP INDEX idx_ask_mod_threads_sla_due;
CREATE INDEX idx_ask_mod_threads_sla_due
    ON ask_mod_threads (guild_id, created_at, id)
    WHERE status = 'open' AND claimed_by IS NULL
      AND sla_delivery_status IN ('pending', 'failed') AND author_id > 0;
