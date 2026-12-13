//! Census role delivery. A response is not proof that we assigned a role.
//! Keep only the coordinates of roles absent immediately before a bot grant.
//! A worker can reconcile uncertain writes and withdrawals after a restart.

use sqlx::{PgPool, Postgres, Transaction};

use crate::db::{networks, privacy};

#[derive(Clone, Copy, sqlx::FromRow)]
pub(crate) struct Grant {
    pub guild_id: i64,
    pub user_id: i64,
    pub role_id: i64,
}

/// Discord confirmed a removal or departure. A future independently granted
/// role with the same ID must not inherit the previous census ownership.
pub async fn forget_removed_roles(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    removed_role_ids: Option<&[i64]>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    privacy::lock_member_privacy(&mut tx, user_id).await?;
    sqlx::query(
        "DELETE FROM onboarding_census_role_grants
         WHERE guild_id = $1 AND user_id = $2
           AND ($3::bigint[] IS NULL OR role_id = ANY($3))",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(removed_role_ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub(crate) async fn queue_unused_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    guild_ids: Option<&[i64]>,
) -> sqlx::Result<()> {
    // One role may still be selected through a different category.
    sqlx::query(
        "UPDATE onboarding_census_role_grants g
         SET state = 'remove', retry_at = NOW()
         WHERE g.user_id = $1 AND ($2::bigint[] IS NULL OR g.guild_id = ANY($2))
           AND g.state <> 'remove'
           AND NOT EXISTS (
               SELECT 1 FROM onboarding_census_responses r
               JOIN onboarding_census_options o ON o.guild_id = r.guild_id AND o.id = r.option_id
               WHERE r.guild_id = g.guild_id AND r.user_id = g.user_id AND o.role_id = g.role_id
           )",
    )
    .bind(user_id)
    .bind(guild_ids)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Scope follows the same authoritative network configuration as the mutation.
pub async fn pending_role_cleanup_count(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM onboarding_census_role_grants g
         WHERE g.user_id = $2 AND g.state = 'remove' AND (
             g.guild_id = $1 OR g.guild_id IN (
                 SELECT peer.guild_id FROM guilds source
                 JOIN community_networks n ON n.id = source.network_id
                 JOIN guilds peer ON peer.network_id = n.id
                 WHERE source.guild_id = $1 AND n.share_privacy_preferences
             )
         )",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await
}

async fn desired(tx: &mut Transaction<'_, Postgres>, grant: Grant) -> sqlx::Result<bool> {
    let scope = networks::resolve_privacy_scope_key_in_tx(tx, grant.guild_id as u64).await?;
    if privacy::restrictions::is_restricted_in_tx(tx, &scope, grant.user_id as u64, "census_data")
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
    {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM onboarding_census_responses r
            JOIN onboarding_census_options o ON o.guild_id = r.guild_id AND o.id = r.option_id
            WHERE r.guild_id = $1 AND r.user_id = $2 AND o.role_id = $3
         )",
    )
    .bind(grant.guild_id)
    .bind(grant.user_id)
    .bind(grant.role_id)
    .fetch_one(&mut **tx)
    .await
}

impl Grant {
    /// Persist the intent before Discord. An interrupted addition is inspected later,
    /// never replayed blindly. Call only when the member does not hold the role.
    pub async fn reserve(self, pool: &PgPool) -> sqlx::Result<bool> {
        let mut tx = pool.begin().await?;
        privacy::lock_member_privacy(&mut tx, self.user_id as u64).await?;
        if !desired(&mut tx, self).await? {
            return Ok(false);
        }
        let reserved = sqlx::query(
            "INSERT INTO onboarding_census_role_grants (guild_id, user_id, role_id, state, retry_at)
             VALUES ($1, $2, $3, 'granting', NOW() + INTERVAL '30 seconds')
             ON CONFLICT (guild_id, user_id, role_id) DO UPDATE
             SET state = 'granting', retry_at = EXCLUDED.retry_at
             WHERE onboarding_census_role_grants.state = 'owned'",
        )
        .bind(self.guild_id)
        .bind(self.user_id)
        .bind(self.role_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(reserved.rows_affected() > 0)
    }

    /// Re-evaluate after acquiring the same lock as save, pause, and erasure. Hold
    /// it through a single time-bounded Discord write and the acknowledgement.
    pub async fn plan(
        self,
        tx: &mut Transaction<'_, Postgres>,
        new_grant: bool,
        held: bool,
    ) -> sqlx::Result<Option<Action>> {
        privacy::lock_member_privacy(tx, self.user_id as u64).await?;
        let selected = desired(tx, self).await?;
        let status: Option<String> = sqlx::query_scalar(
            "SELECT state FROM onboarding_census_role_grants
             WHERE guild_id = $1 AND user_id = $2 AND role_id = $3 FOR UPDATE",
        )
        .bind(self.guild_id)
        .bind(self.user_id)
        .bind(self.role_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(status) = status else {
            return Ok(None);
        };
        if status == "owned" {
            return Ok(None);
        }
        // Roles also available independently cannot be attributed solely to this
        // feature. Release the marker without touching the Discord assignment.
        let independently_managed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM level_role_rewards WHERE guild_id = $1 AND role_id = $2)
                 OR EXISTS(SELECT 1 FROM self_role_options WHERE guild_id = $1 AND role_id = $2)",
        )
        .bind(self.guild_id)
        .bind(self.role_id)
        .fetch_one(&mut **tx)
        .await?;
        if independently_managed {
            return Ok(Some(Action::Forget));
        }
        if new_grant {
            let allowed: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM onboarding_census_settings WHERE guild_id = $1 AND enabled)",
            )
            .bind(self.guild_id)
            .fetch_one(&mut **tx)
            .await?;
            return Ok(Some(
                if status == "granting" && selected && !held && allowed {
                    Action::Add
                } else {
                    Action::Forget
                },
            ));
        }
        Ok(Some(if !held {
            Action::Forget
        } else if selected {
            Action::Keep
        } else {
            Action::Remove
        }))
    }

    pub async fn finish(
        self,
        mut tx: Transaction<'_, Postgres>,
        action: Action,
    ) -> sqlx::Result<()> {
        let sql = match action {
            Action::Add | Action::Keep => {
                "UPDATE onboarding_census_role_grants SET state = 'owned'
                 WHERE guild_id = $1 AND user_id = $2 AND role_id = $3"
            }
            Action::Remove | Action::Forget => {
                "DELETE FROM onboarding_census_role_grants
                 WHERE guild_id = $1 AND user_id = $2 AND role_id = $3"
            }
        };
        sqlx::query(sql)
            .bind(self.guild_id)
            .bind(self.user_id)
            .bind(self.role_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Add,
    Keep,
    Remove,
    Forget,
}

/// A failed or interrupted attempt is eligible again without an in-memory timer.
/// Claim one at a time, so a slow API call never holds up a whole reserved batch.
pub(crate) async fn claim_due(pool: &PgPool) -> sqlx::Result<Option<Grant>> {
    sqlx::query_as(
        "UPDATE onboarding_census_role_grants g SET retry_at = NOW() + INTERVAL '2 minutes'
         WHERE (guild_id, user_id, role_id) = (
             SELECT guild_id, user_id, role_id FROM onboarding_census_role_grants
             WHERE state <> 'owned' AND retry_at <= NOW()
             ORDER BY retry_at, guild_id, user_id, role_id LIMIT 1 FOR UPDATE SKIP LOCKED
         ) RETURNING g.guild_id, g.user_id, g.role_id",
    )
    .fetch_optional(pool)
    .await
}
