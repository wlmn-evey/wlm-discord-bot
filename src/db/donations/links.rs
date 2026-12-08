use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

use super::crypto::{constant_time_eq_bytes, hash_donor_email, mask_email, normalize_email};
use super::records::{email_hash_has_qualifying_donation_exec, lock_donor_email_xact};
use super::{DonationError, DonationResult};

fn map_sqlx_unique_conflict(err: sqlx::Error, conflict_msg: &str) -> DonationError {
    if err.as_database_error().and_then(|d| d.code()).as_deref() == Some("23505") {
        DonationError::Conflict(conflict_msg.to_string())
    } else {
        DonationError::Db(err)
    }
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonorMemberLinkRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub member_id: i64,
    pub donor_email_hash: String,
    pub masked_email: String,
    pub status: String,
    pub verification_method: String,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub linked_by: Option<i64>,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub verified_by: Option<i64>,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub revoked_by: Option<i64>,
    pub revocation_reason: Option<String>,
    pub linked_at: String,
    pub verified_at: Option<String>,
    pub revoked_at: Option<String>,
    pub role_synced_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct UpsertAdminLinkResult {
    pub link: DonorMemberLinkRow,
    pub created: bool,
    pub newly_verified: bool,
}

#[derive(Debug, Clone)]
pub struct DonorLinkListResult {
    pub links: Vec<DonorMemberLinkRow>,
    pub total: i64,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ClaimChallengeRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub member_id: i64,
    pub email_hash: String,
    pub masked_email: String,
    pub source_hash: String,
    pub code_hash: String,
    pub max_attempts: i64,
    pub attempts_used: i64,
    pub expires_at: String,
    pub consumed_at: Option<String>,
    pub last_attempt_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct DonorLinkAuditRow {
    pub id: i64,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub challenge_id: Option<i64>,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_opt_i64")]
    pub member_id: Option<i64>,
    pub event_type: String,
    pub email_hash: Option<String>,
    pub detail_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub enum ChallengeAttemptOutcome {
    ChallengeMissing,
    Replayed(ClaimChallengeRow),
    Expired(ClaimChallengeRow),
    LockedOut(ClaimChallengeRow),
    InvalidCode(ClaimChallengeRow),
    Succeeded(ClaimChallengeRow),
}

pub async fn get_link_by_id(
    pool: &PgPool,
    guild_id: u64,
    link_id: i64,
) -> DonationResult<Option<DonorMemberLinkRow>> {
    let row: Option<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(link_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_links_for_member(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
) -> DonationResult<Vec<DonorMemberLinkRow>> {
    let rows: Vec<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1 AND member_id = $2
        ORDER BY updated_at DESC, id DESC
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn member_has_active_verified_link(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
) -> DonationResult<bool> {
    let exists: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM donor_member_links
            WHERE guild_id = $1
              AND member_id = $2
              AND status = 'verified'
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

pub async fn list_links_paginated(
    pool: &PgPool,
    guild_id: u64,
    status_filter: Option<&str>,
    member_id_filter: Option<u64>,
    limit: i64,
    offset: i64,
) -> DonationResult<DonorLinkListResult> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);
    let status_norm = status_filter
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .map(str::to_ascii_lowercase);
    if let Some(ref st) = status_norm
        && !matches!(st.as_str(), "pending" | "verified" | "expired" | "revoked")
    {
        return Err(DonationError::Validation(format!(
            "Invalid status filter: {st}"
        )));
    }
    let mid_i64 = member_id_filter.map(|id| id as i64);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM donor_member_links
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
          AND ($3::bigint IS NULL OR member_id = $3)
        "#,
    )
    .bind(guild_id as i64)
    .bind(&status_norm)
    .bind(mid_i64)
    .fetch_one(pool)
    .await?;

    let links: Vec<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
          AND ($3::bigint IS NULL OR member_id = $3)
        ORDER BY
            CASE status
                WHEN 'pending' THEN 0
                WHEN 'verified' THEN 1
                WHEN 'revoked' THEN 2
                ELSE 3
            END ASC,
            updated_at DESC,
            id DESC
        LIMIT $4 OFFSET $5
        "#,
    )
    .bind(guild_id as i64)
    .bind(&status_norm)
    .bind(mid_i64)
    .bind(lim)
    .bind(off)
    .fetch_all(pool)
    .await?;

    Ok(DonorLinkListResult { links, total })
}

/// SQL-backed search across ALL guild donor links (no 100-row ceiling), matching either
/// pre-resolved cached member IDs (`candidate_member_ids`), masked email substrings, or
/// numeric member ID substrings using an escaped `ILIKE` pattern.
#[allow(clippy::too_many_arguments)]
pub async fn search_links_paginated(
    pool: &PgPool,
    guild_id: u64,
    status_filter: Option<&str>,
    candidate_member_ids: &[i64],
    search_needle: &str,
    limit: i64,
    offset: i64,
) -> DonationResult<DonorLinkListResult> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);
    let status_norm = status_filter
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .map(str::to_ascii_lowercase);
    if let Some(ref st) = status_norm
        && !matches!(st.as_str(), "pending" | "verified" | "expired" | "revoked")
    {
        return Err(DonationError::Validation(format!(
            "Invalid status filter: {st}"
        )));
    }
    let pattern = format!("%{}%", crate::db::escape_like_pattern(search_needle.trim()));

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM donor_member_links
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
          AND (
              member_id = ANY($3::bigint[])
              OR masked_email ILIKE $4 ESCAPE '\'
              OR CAST(member_id AS TEXT) ILIKE $4 ESCAPE '\'
          )
        "#,
    )
    .bind(guild_id as i64)
    .bind(&status_norm)
    .bind(candidate_member_ids)
    .bind(&pattern)
    .fetch_one(pool)
    .await?;

    let links: Vec<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
          AND (
              member_id = ANY($3::bigint[])
              OR masked_email ILIKE $4 ESCAPE '\'
              OR CAST(member_id AS TEXT) ILIKE $4 ESCAPE '\'
          )
        ORDER BY
            CASE status
                WHEN 'pending' THEN 0
                WHEN 'verified' THEN 1
                WHEN 'revoked' THEN 2
                ELSE 3
            END ASC,
            updated_at DESC,
            id DESC
        LIMIT $5 OFFSET $6
        "#,
    )
    .bind(guild_id as i64)
    .bind(&status_norm)
    .bind(candidate_member_ids)
    .bind(&pattern)
    .bind(lim)
    .bind(off)
    .fetch_all(pool)
    .await?;

    Ok(DonorLinkListResult { links, total })
}

/// Admin manual link creation (or reactivation of revoked/expired link).
/// Plaintext email is normalized, HMAC-SHA256 hashed, and masked before touching PostgreSQL.
pub async fn create_or_reactivate_admin_link(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    raw_donor_email: &str,
    admin_id: u64,
    auto_verify: bool,
    hash_secret: &str,
) -> DonationResult<UpsertAdminLinkResult> {
    let normalized = normalize_email(raw_donor_email).ok_or_else(|| {
        DonationError::Validation("Please enter a valid donor email address.".into())
    })?;
    let email_hash = hash_donor_email(&normalized, hash_secret)?;
    let masked = mask_email(&normalized);

    let mut tx = pool.begin().await?;

    if auto_verify {
        let conflicting_member: Option<i64> = sqlx::query_scalar(
            r#"
            SELECT member_id
            FROM donor_member_links
            WHERE guild_id = $1
              AND donor_email_hash = $2
              AND status = 'verified'
              AND member_id <> $3
            FOR UPDATE
            "#,
        )
        .bind(guild_id as i64)
        .bind(&email_hash)
        .bind(member_id as i64)
        .fetch_optional(&mut *tx)
        .await?;

        if conflicting_member.is_some() {
            return Err(DonationError::Conflict(
                "That donor email is already actively verified on a different Discord account. Revoke the existing link first.".into(),
            ));
        }
    }

    let existing: Option<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1 AND donor_email_hash = $2 AND member_id = $3
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(&email_hash)
    .bind(member_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(row) = existing {
        if row.status == "verified" {
            tx.commit().await?;
            return Ok(UpsertAdminLinkResult {
                link: row,
                created: false,
                newly_verified: false,
            });
        }
        let target_status = if auto_verify { "verified" } else { "pending" };
        let updated: DonorMemberLinkRow = sqlx::query_as(
            r#"
            UPDATE donor_member_links
            SET status = $2,
                masked_email = $3,
                verification_method = 'admin',
                linked_by = $4,
                verified_by = CASE WHEN $5 THEN $4 ELSE NULL END,
                verified_at = CASE WHEN $5 THEN utc_now_iso() ELSE NULL END,
                revoked_by = NULL,
                revoked_at = NULL,
                revocation_reason = NULL,
                updated_at = utc_now_iso()
            WHERE id = $1
            RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                      verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                      linked_at, verified_at, revoked_at, role_synced_at, updated_at
            "#,
        )
        .bind(row.id)
        .bind(target_status)
        .bind(&masked)
        .bind(admin_id as i64)
        .bind(auto_verify)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| {
            map_sqlx_unique_conflict(
                err,
                "That donor email is already actively verified on a different Discord account. Revoke the existing link first.",
            )
        })?;

        tx.commit().await?;
        return Ok(UpsertAdminLinkResult {
            link: updated,
            created: false,
            newly_verified: auto_verify,
        });
    }

    let status = if auto_verify { "verified" } else { "pending" };
    let created_row: DonorMemberLinkRow = sqlx::query_as(
        r#"
        INSERT INTO donor_member_links (
            guild_id, member_id, donor_email_hash, masked_email, status,
            verification_method, linked_by, verified_by, verified_at, linked_at, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, 'admin', $6,
            CASE WHEN $7 THEN $6 ELSE NULL END,
            CASE WHEN $7 THEN utc_now_iso() ELSE NULL END,
            utc_now_iso(), utc_now_iso()
        )
        RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                  verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                  linked_at, verified_at, revoked_at, role_synced_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(&email_hash)
    .bind(&masked)
    .bind(status)
    .bind(admin_id as i64)
    .bind(auto_verify)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        map_sqlx_unique_conflict(
            err,
            "That donor email is already linked or actively verified on another Discord account.",
        )
    })?;

    tx.commit().await?;
    Ok(UpsertAdminLinkResult {
        link: created_row,
        created: true,
        newly_verified: auto_verify,
    })
}

/// Verify an existing `pending` donor link by ID (no plaintext email retyping required!).
pub async fn verify_link_by_id(
    pool: &PgPool,
    guild_id: u64,
    link_id: i64,
    admin_id: u64,
) -> DonationResult<(DonorMemberLinkRow, bool)> {
    let mut tx = pool.begin().await?;

    let row: DonorMemberLinkRow = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(link_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DonationError::NotFound(format!("Donor link #{link_id} not found.")))?;

    if row.status == "verified" {
        tx.commit().await?;
        return Ok((row, false));
    }
    if row.status != "pending" {
        return Err(DonationError::Validation(format!(
            "Cannot verify a `{}` link. Re-create the link first.",
            row.status
        )));
    }

    let conflicting: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT member_id
        FROM donor_member_links
        WHERE guild_id = $1
          AND donor_email_hash = $2
          AND status = 'verified'
          AND id <> $3
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(&row.donor_email_hash)
    .bind(row.id)
    .fetch_optional(&mut *tx)
    .await?;

    if conflicting.is_some() {
        return Err(DonationError::Conflict(
            "Another Discord account already holds a verified link for this donor email. Revoke it first.".into(),
        ));
    }

    let updated: DonorMemberLinkRow = sqlx::query_as(
        r#"
        UPDATE donor_member_links
        SET status = 'verified',
            verified_by = $2,
            verified_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE id = $1
        RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                  verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                  linked_at, verified_at, revoked_at, role_synced_at, updated_at
        "#,
    )
    .bind(row.id)
    .bind(admin_id as i64)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        map_sqlx_unique_conflict(
            err,
            "Another Discord account already holds a verified link for this donor email. Revoke it first.",
        )
    })?;

    tx.commit().await?;
    Ok((updated, true))
}

/// Bind and verify a donor link after OAuth-authenticated self-service email verification succeeds.
pub async fn verify_self_service_link(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    email_hash: &str,
    masked_email: &str,
) -> DonationResult<DonorMemberLinkRow> {
    let mut tx = pool.begin().await?;

    // Serialize with concurrent donation upserts and refund-triggered revocations for the same
    // `(guild_id, email_hash)` so a refund cannot race between pre-check and link activation.
    super::records::lock_donor_email_xact(&mut tx, guild_id, email_hash).await?;

    if !super::records::email_hash_has_qualifying_donation_exec(&mut *tx, guild_id, email_hash)
        .await?
    {
        return Err(DonationError::Conflict(
            "No active non-refunded Givebutter donation matches that email right now.".into(),
        ));
    }

    let conflicting: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT member_id
        FROM donor_member_links
        WHERE guild_id = $1
          AND donor_email_hash = $2
          AND status = 'verified'
          AND member_id <> $3
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(email_hash)
    .bind(member_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    if conflicting.is_some() {
        return Err(DonationError::Conflict(
            "This donation email is already linked to another Discord account. Ask an admin if you need to transfer it.".into(),
        ));
    }

    let row: DonorMemberLinkRow = sqlx::query_as(
        r#"
        INSERT INTO donor_member_links (
            guild_id, member_id, donor_email_hash, masked_email, status,
            verification_method, linked_by, verified_by, linked_at, verified_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'verified', 'self_service_email', $2, $2, utc_now_iso(), utc_now_iso(), utc_now_iso())
        ON CONFLICT (guild_id, donor_email_hash, member_id) DO UPDATE SET
            masked_email        = EXCLUDED.masked_email,
            status              = 'verified',
            verification_method = 'self_service_email',
            verified_by         = $2,
            verified_at         = utc_now_iso(),
            revoked_by          = NULL,
            revoked_at          = NULL,
            revocation_reason   = NULL,
            updated_at          = utc_now_iso()
        RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                  verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                  linked_at, verified_at, revoked_at, role_synced_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(email_hash)
    .bind(masked_email)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        map_sqlx_unique_conflict(
            err,
            "This donation email is already linked to another Discord account. Ask an admin if you need to transfer it.",
        )
    })?;

    tx.commit().await?;
    Ok(row)
}

/// Revoke a donor link by ID. Returns `(updated_link, member_still_has_other_verified_link)`.
pub async fn revoke_link_by_id(
    pool: &PgPool,
    guild_id: u64,
    link_id: i64,
    actor_id: u64,
    reason: Option<&str>,
) -> DonationResult<(DonorMemberLinkRow, bool)> {
    let mut tx = pool.begin().await?;

    let row: DonorMemberLinkRow = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, donor_email_hash, masked_email, status,
               verification_method, linked_by, verified_by, revoked_by, revocation_reason,
               linked_at, verified_at, revoked_at, role_synced_at, updated_at
        FROM donor_member_links
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(link_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| DonationError::NotFound(format!("Donor link #{link_id} not found.")))?;

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::serde_snowflake::truncate_chars(s, 300));

    let updated: DonorMemberLinkRow = if row.status == "revoked" {
        row
    } else {
        sqlx::query_as(
            r#"
            UPDATE donor_member_links
            SET status = 'revoked',
                revoked_by = $2,
                revoked_at = utc_now_iso(),
                revocation_reason = COALESCE($3, revocation_reason),
                role_synced_at = NULL,
                updated_at = utc_now_iso()
            WHERE id = $1
            RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                      verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                      linked_at, verified_at, revoked_at, role_synced_at, updated_at
            "#,
        )
        .bind(row.id)
        .bind(actor_id as i64)
        .bind(&clean_reason)
        .fetch_one(&mut *tx)
        .await?
    };

    let still_verified = sqlx::query_scalar::<_, i64>(
        r#"
        SELECT id
        FROM donor_member_links
        WHERE guild_id = $1
          AND member_id = $2
          AND status = 'verified'
        LIMIT 1
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(updated.member_id)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();

    tx.commit().await?;
    Ok((updated, still_verified))
}

pub async fn mark_link_role_synced(pool: &PgPool, link_id: i64) -> DonationResult<()> {
    sqlx::query("UPDATE donor_member_links SET role_synced_at = utc_now_iso() WHERE id = $1")
        .bind(link_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Revoked donor member needing Discord Supporter role removal reconciliation across participating
/// guilds (for example when Discord was offline or rate-limited during the original refund).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRevokedRoleCleanup {
    pub member_id: u64,
    pub is_auto_refund: bool,
}

/// List distinct members whose donor links in `participating_guild_ids` have been revoked without
/// confirmed Discord role-removal sync (`role_synced_at IS NULL` or `role_synced_at < revoked_at`)
/// and who hold NO remaining active `'verified'` link in any participating guild.
pub async fn list_revoked_members_needing_role_cleanup(
    pool: &PgPool,
    participating_guild_ids: &[u64],
) -> DonationResult<Vec<PendingRevokedRoleCleanup>> {
    if participating_guild_ids.is_empty() {
        return Ok(Vec::new());
    }
    let guild_ids_i64: Vec<i64> = participating_guild_ids
        .iter()
        .map(|&id| id as i64)
        .collect();
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        r#"
        SELECT
            d.member_id,
            BOOL_OR(d.revoked_by = 0) AS is_auto_refund
        FROM donor_member_links d
        WHERE d.guild_id = ANY($1::bigint[])
          AND d.status = 'revoked'
          AND (
              d.role_synced_at IS NULL
              OR (d.revoked_at IS NOT NULL AND d.role_synced_at < d.revoked_at)
          )
          AND NOT EXISTS (
              SELECT 1
              FROM donor_member_links v
              WHERE v.guild_id = ANY($1::bigint[])
                AND v.member_id = d.member_id
                AND v.status = 'verified'
          )
        GROUP BY d.member_id
        ORDER BY d.member_id ASC
        "#,
    )
    .bind(&guild_ids_i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(mid, is_auto_refund)| {
            crate::serde_snowflake::from_db_id(mid).map(|nz| PendingRevokedRoleCleanup {
                member_id: nz.get(),
                is_auto_refund,
            })
        })
        .collect())
}

/// Mark all currently revoked links for `member_id` across `participating_guild_ids` as role-synced
/// after Discord confirms the Supporter role is no longer held across participating guilds.
pub async fn mark_revoked_links_role_synced_for_member(
    pool: &PgPool,
    participating_guild_ids: &[u64],
    member_id: u64,
) -> DonationResult<u64> {
    if participating_guild_ids.is_empty() {
        return Ok(0);
    }
    let guild_ids_i64: Vec<i64> = participating_guild_ids
        .iter()
        .map(|&id| id as i64)
        .collect();
    let res = sqlx::query(
        r#"
        UPDATE donor_member_links
        SET role_synced_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = ANY($1::bigint[])
          AND member_id = $2
          AND status = 'revoked'
        "#,
    )
    .bind(&guild_ids_i64)
    .bind(member_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Auto-revoke verified links tied to a fully refunded email hash across ALL `participating_guild_ids`
/// (including `ledger_guild_id`) if that email has NO remaining qualifying non-refunded donations on
/// `ledger_guild_id`. Clears `role_synced_at` so reconciliation sweeps Discord role removal cleanly
/// even if Discord is temporarily offline or rate-limited.
/// Returns `(revoked_link, member_still_has_other_verified_link)` for every revoked row.
pub async fn revoke_links_for_refunded_email_across_guilds(
    pool: &PgPool,
    ledger_guild_id: u64,
    participating_guild_ids: &[u64],
    donor_email_hash: &str,
    reason: &str,
) -> DonationResult<Vec<(DonorMemberLinkRow, bool)>> {
    let mut scope_guild_ids: Vec<i64> = participating_guild_ids
        .iter()
        .map(|&id| id as i64)
        .collect();
    let ledger_i64 = ledger_guild_id as i64;
    if !scope_guild_ids.contains(&ledger_i64) {
        scope_guild_ids.push(ledger_i64);
    }
    scope_guild_ids.sort_unstable();
    scope_guild_ids.dedup();

    let mut tx = pool.begin().await?;

    // Serialize concurrent refund/new-donation operations for the same (ledger_guild_id, email_hash)
    // using the exact same advisory lock key as `upsert_donation_record`.
    lock_donor_email_xact(&mut tx, ledger_guild_id, donor_email_hash).await?;

    if email_hash_has_qualifying_donation_exec(&mut *tx, ledger_guild_id, donor_email_hash).await? {
        tx.commit().await?;
        return Ok(Vec::new());
    }

    let revoked_rows: Vec<DonorMemberLinkRow> = sqlx::query_as(
        r#"
        UPDATE donor_member_links
        SET status = 'revoked',
            revoked_by = 0,
            revoked_at = utc_now_iso(),
            revocation_reason = $3,
            role_synced_at = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = ANY($1::bigint[])
          AND donor_email_hash = $2
          AND status = 'verified'
        RETURNING id, guild_id, member_id, donor_email_hash, masked_email, status,
                  verification_method, linked_by, verified_by, revoked_by, revocation_reason,
                  linked_at, verified_at, revoked_at, role_synced_at, updated_at
        "#,
    )
    .bind(&scope_guild_ids)
    .bind(donor_email_hash)
    .bind(reason)
    .fetch_all(&mut *tx)
    .await?;

    let mut out = Vec::with_capacity(revoked_rows.len());
    for link in revoked_rows {
        let still_verified = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT id
            FROM donor_member_links
            WHERE guild_id = ANY($1::bigint[])
              AND member_id = $2
              AND status = 'verified'
            LIMIT 1
            FOR UPDATE
            "#,
        )
        .bind(&scope_guild_ids)
        .bind(link.member_id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        out.push((link, still_verified));
    }

    tx.commit().await?;
    Ok(out)
}

/// Auto-revoke verified links tied to a fully refunded email hash across all Givebutter-participating
/// guilds (always including `guild_id`) if that email has NO remaining qualifying non-refunded
/// donations. Returns `(revoked_link, member_still_has_other_verified_link)` for every revoked row.
pub async fn revoke_links_for_refunded_email(
    pool: &PgPool,
    guild_id: u64,
    donor_email_hash: &str,
    reason: &str,
) -> DonationResult<Vec<(DonorMemberLinkRow, bool)>> {
    let mut participating =
        crate::db::guilds::list_givebutter_participating_guild_ids(pool, Some(guild_id))
            .await
            .unwrap_or_else(|_| vec![guild_id]);
    if !participating.contains(&guild_id) {
        participating.push(guild_id);
    }
    revoke_links_for_refunded_email_across_guilds(
        pool,
        guild_id,
        &participating,
        donor_email_hash,
        reason,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn create_claim_challenge(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    email_hash: &str,
    masked_email: &str,
    source_hash: &str,
    code_hash: &str,
    ttl_minutes: i64,
    max_attempts: i64,
) -> DonationResult<ClaimChallengeRow> {
    let expires_at = (Utc::now() + Duration::minutes(ttl_minutes.clamp(5, 60)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let row: ClaimChallengeRow = sqlx::query_as(
        r#"
        INSERT INTO donation_claim_challenges (
            guild_id, member_id, email_hash, masked_email, source_hash, code_hash,
            max_attempts, attempts_used, expires_at, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8, utc_now_iso(), utc_now_iso())
        RETURNING id, guild_id, member_id, email_hash, masked_email, source_hash, code_hash,
                  max_attempts, attempts_used, expires_at, consumed_at, last_attempt_at,
                  created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(email_hash)
    .bind(masked_email)
    .bind(source_hash)
    .bind(code_hash)
    .bind(max_attempts.clamp(1, 10))
    .bind(&expires_at)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

/// Atomically verify the latest claim challenge bound to `(guild_id, member_id, email_hash)`.
pub async fn attempt_verify_latest_challenge(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    email_hash: &str,
    expected_code_hash: Option<&str>,
    now: DateTime<Utc>,
) -> DonationResult<ChallengeAttemptOutcome> {
    let mut tx = pool.begin().await?;

    let challenge: Option<ClaimChallengeRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, member_id, email_hash, masked_email, source_hash, code_hash,
               max_attempts, attempts_used, expires_at, consumed_at, last_attempt_at,
               created_at, updated_at
        FROM donation_claim_challenges
        WHERE guild_id = $1 AND member_id = $2 AND email_hash = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(email_hash)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(ch) = challenge else {
        tx.commit().await?;
        return Ok(ChallengeAttemptOutcome::ChallengeMissing);
    };

    if ch.consumed_at.is_some() {
        tx.commit().await?;
        return Ok(ChallengeAttemptOutcome::Replayed(ch));
    }

    let is_expired = DateTime::parse_from_rfc3339(&ch.expires_at)
        .map(|dt| dt.with_timezone(&Utc) <= now)
        .unwrap_or(true);
    if is_expired {
        tx.commit().await?;
        return Ok(ChallengeAttemptOutcome::Expired(ch));
    }

    if ch.attempts_used >= ch.max_attempts {
        tx.commit().await?;
        return Ok(ChallengeAttemptOutcome::LockedOut(ch));
    }

    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let code_matches = expected_code_hash.is_some_and(|provided| {
        constant_time_eq_bytes(provided.as_bytes(), ch.code_hash.as_bytes())
    });

    if code_matches {
        let updated: ClaimChallengeRow = sqlx::query_as(
            r#"
            UPDATE donation_claim_challenges
            SET attempts_used = attempts_used + 1,
                last_attempt_at = $2,
                consumed_at = $2,
                updated_at = $2
            WHERE id = $1
            RETURNING id, guild_id, member_id, email_hash, masked_email, source_hash, code_hash,
                      max_attempts, attempts_used, expires_at, consumed_at, last_attempt_at,
                      created_at, updated_at
            "#,
        )
        .bind(ch.id)
        .bind(&now_iso)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(ChallengeAttemptOutcome::Succeeded(updated));
    }

    let updated: ClaimChallengeRow = sqlx::query_as(
        r#"
        UPDATE donation_claim_challenges
        SET attempts_used = attempts_used + 1,
            last_attempt_at = $2,
            updated_at = $2
        WHERE id = $1
        RETURNING id, guild_id, member_id, email_hash, masked_email, source_hash, code_hash,
                  max_attempts, attempts_used, expires_at, consumed_at, last_attempt_at,
                  created_at, updated_at
        "#,
    )
    .bind(ch.id)
    .bind(&now_iso)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    if updated.attempts_used >= updated.max_attempts {
        Ok(ChallengeAttemptOutcome::LockedOut(updated))
    } else {
        Ok(ChallengeAttemptOutcome::InvalidCode(updated))
    }
}

pub async fn append_claim_audit_event(
    pool: &PgPool,
    guild_id: u64,
    challenge_id: Option<i64>,
    member_id: Option<u64>,
    event_type: &str,
    email_hash: Option<&str>,
    detail: serde_json::Value,
) -> DonationResult<()> {
    let detail_json = serde_json::to_string(&detail).unwrap_or_else(|_| "{}".to_string());
    sqlx::query(
        r#"
        INSERT INTO donation_claim_audit_events (
            guild_id, challenge_id, member_id, event_type, email_hash, detail_json, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, utc_now_iso())
        "#,
    )
    .bind(guild_id as i64)
    .bind(challenge_id)
    .bind(member_id.map(|id| id as i64))
    .bind(event_type)
    .bind(email_hash)
    .bind(&detail_json)
    .execute(pool)
    .await?;
    Ok(())
}
