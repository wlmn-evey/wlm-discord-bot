ALTER TABLE rehearsal_staged_actions
    DROP CONSTRAINT rehearsal_staged_actions_status_check,
    ADD CONSTRAINT rehearsal_staged_actions_status_check
        CHECK (status IN ('staged', 'applying', 'binding', 'needs_review',
                          'applied', 'reused_existing', 'failed', 'discarded')),
    ADD COLUMN panel_message_id TEXT;

-- Older versions used "failed" for every Discord error, including uncertain delivery.
-- Keep local validation failures retryable, and require a Discord check for write attempts.
UPDATE rehearsal_staged_actions
SET status = 'needs_review',
    error_message = 'Delivery was unconfirmed before this upgrade. Check Discord before removing or restaging this item. ' || error_message
WHERE status = 'failed'
  AND (error_message LIKE 'Discord rejected category creation:%'
       OR error_message LIKE 'Discord rejected creating role:%'
       OR error_message LIKE 'Discord rejected creating channel:%'
       OR error_message LIKE 'Failed to post starter panel:%');

-- A stopped pre-upgrade run could have sent the panel before saving its outcome.
-- An interrupted explicit duplicate creation likewise cannot be reconciled by name.
UPDATE rehearsal_staged_actions
SET status = 'needs_review',
    error_message = CASE
        WHEN action_type = 'post_panel'
             OR payload_json ~ '"post_initial_panel"[[:space:]]*:[[:space:]]*true'
        THEN 'This plan predates delivery tracking. Check Discord for the starter panel before removing this item. Restage the panel only if it is missing.'
        ELSE 'This plan predates delivery tracking and permits duplicate names. Check Discord for the resource before removing or restaging this item.'
    END
WHERE status = 'staged'
  AND (action_type = 'post_panel'
       OR (action_type = 'create_channel'
           AND payload_json ~ '"post_initial_panel"[[:space:]]*:[[:space:]]*true')
       OR (action_type IN ('create_role', 'create_channel', 'create_category')
           AND payload_json ~ '"allow_duplicate"[[:space:]]*:[[:space:]]*true'));
