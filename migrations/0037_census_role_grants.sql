-- Keep only Discord delivery coordinates. A selected option is not evidence that
-- the bot granted a role, so never infer ownership for historical or manual roles.
CREATE TABLE onboarding_census_role_grants (
    guild_id BIGINT NOT NULL CHECK (guild_id > 0),
    user_id BIGINT NOT NULL CHECK (user_id > 0),
    role_id BIGINT NOT NULL CHECK (role_id > 0),
    state TEXT NOT NULL CHECK (state IN ('granting', 'owned', 'remove')),
    retry_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (guild_id, user_id, role_id)
);

CREATE INDEX idx_census_grants_due ON onboarding_census_role_grants (retry_at)
    WHERE state <> 'owned';
CREATE INDEX idx_census_grants_member ON onboarding_census_role_grants (user_id);

-- A mapping changed or disappeared, potentially cascading deletes of responses.
-- The worker rechecks entitlement from every category before touching Discord.
CREATE FUNCTION recheck_census_role_mapping() RETURNS TRIGGER AS $$
BEGIN
    UPDATE onboarding_census_role_grants SET state = 'remove', retry_at = NOW()
    WHERE guild_id = OLD.guild_id AND role_id = OLD.role_id AND state = 'owned';
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER census_role_mapping_deleted
AFTER DELETE ON onboarding_census_options
FOR EACH ROW WHEN (OLD.role_id IS NOT NULL)
EXECUTE FUNCTION recheck_census_role_mapping();

CREATE TRIGGER census_role_mapping_changed
AFTER UPDATE OF role_id ON onboarding_census_options
FOR EACH ROW WHEN (OLD.role_id IS DISTINCT FROM NEW.role_id)
EXECUTE FUNCTION recheck_census_role_mapping();
