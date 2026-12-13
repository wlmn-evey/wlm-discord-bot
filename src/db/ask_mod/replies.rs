//! Short-lived idempotency receipts. Persist a claim before the network call.
//! Never automatically resend when a timeout leaves the Discord outcome unknown.
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use super::{AskModError, AskModMessageRow, AskModResult};

pub(crate) struct ReplyRequest {
    guild: i64,
    inquiry: i64,
    key: [u8; 32],
}

impl ReplyRequest {
    pub(crate) fn new(
        guild: u64,
        inquiry: i64,
        staff: u64,
        request_id: &str,
    ) -> AskModResult<Self> {
        if request_id.len() != 32 || !request_id.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(AskModError::Validation(
                "A reply request ID is required. Refresh the dashboard before sending.".into(),
            ));
        }
        let key = Sha256::digest(format!(
            "{guild}:{inquiry}:{staff}:{}",
            request_id.to_ascii_lowercase()
        ));
        Ok(Self {
            guild: guild as i64,
            inquiry,
            key: key.into(),
        })
    }

    pub(crate) fn nonce(&self) -> u64 {
        u64::from_be_bytes(self.key[..8].try_into().expect("SHA256 is 32 bytes"))
    }

    /// Only a fresh claim returns None and permits a Discord send.
    pub(crate) async fn claim(&self, pool: &PgPool) -> AskModResult<Option<u64>> {
        let claimed = sqlx::query(
            "INSERT INTO ask_mod_reply_requests (guild_id, inquiry_id, request_key)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(self.guild)
        .bind(self.inquiry)
        .bind(self.key.as_slice())
        .execute(pool)
        .await?;
        if claimed.rows_affected() == 1 {
            return Ok(None);
        }
        let receipt: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT discord_message_id FROM ask_mod_reply_requests
             WHERE guild_id = $1 AND inquiry_id = $2 AND request_key = $3",
        )
        .bind(self.guild)
        .bind(self.inquiry)
        .bind(self.key.as_slice())
        .fetch_optional(pool)
        .await?;
        match receipt.flatten() {
            Some(id) => Ok(Some(id as u64)),
            None => Err(AskModError::Conflict(
                "Delivery is unconfirmed. Check the private Discord thread before trying again."
                    .into(),
            )),
        }
    }

    /// Release only on a definite rejection. A missing acknowledgement must
    /// keep blocking replays, including from a different process.
    pub(crate) async fn finish(&self, pool: &PgPool, sent: Option<u64>) -> sqlx::Result<()> {
        let result = if let Some(id) = sent {
            sqlx::query(
                "UPDATE ask_mod_reply_requests SET discord_message_id = $4
                 WHERE guild_id = $1 AND inquiry_id = $2 AND request_key = $3",
            )
            .bind(self.guild)
            .bind(self.inquiry)
            .bind(self.key.as_slice())
            .bind(id as i64)
            .execute(pool)
            .await?
        } else {
            sqlx::query(
                "DELETE FROM ask_mod_reply_requests
                 WHERE guild_id = $1 AND inquiry_id = $2 AND request_key = $3
                   AND discord_message_id IS NULL",
            )
            .bind(self.guild)
            .bind(self.inquiry)
            .bind(self.key.as_slice())
            .execute(pool)
            .await?
        };
        if result.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    pub(crate) async fn transcript(
        &self,
        pool: &PgPool,
        message_id: u64,
    ) -> AskModResult<Option<AskModMessageRow>> {
        Ok(sqlx::query_as(
            "SELECT id, inquiry_id, guild_id, discord_message_id, author_id, author_name,
                    is_staff, via_dashboard, content, attachments_json, edited_at, deleted_at, created_at
             FROM ask_mod_messages
             WHERE guild_id = $1 AND inquiry_id = $2 AND discord_message_id = $3 AND via_dashboard",
        )
        .bind(self.guild)
        .bind(self.inquiry)
        .bind(message_id as i64)
        .fetch_optional(pool)
        .await?)
    }
}

pub async fn prune_reply_requests(pool: &PgPool, guild_id: u64) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM ask_mod_reply_requests
         WHERE guild_id = $1 AND created_at < now() - INTERVAL '24 hours'",
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_receipt_is_scoped_to_actor_inquiry_and_guild() {
        let token = "8a93297918264188881856fad5c7d360";
        let claim = ReplyRequest::new(11, 22, 33, token).unwrap();
        let retry = ReplyRequest::new(11, 22, 33, &token.to_uppercase()).unwrap();
        assert_eq!(claim.key, retry.key);
        assert_eq!(claim.nonce(), retry.nonce());
        for (guild, inquiry, staff) in [(1, 22, 33), (11, 2, 33), (11, 22, 3)] {
            let other = ReplyRequest::new(guild, inquiry, staff, token).unwrap();
            assert_ne!(claim.key, other.key);
            assert_ne!(claim.nonce(), other.nonce());
        }
        assert!(ReplyRequest::new(11, 22, 33, "").is_err());
        assert!(ReplyRequest::new(11, 22, 33, &"z".repeat(32)).is_err());
    }
}
