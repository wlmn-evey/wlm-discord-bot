//! The welcome queue: everyone who was let in and still needs a welcome.

use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{Guild, RoleId};

use crate::bot::approval::member_joined_at_utc;
use crate::db::onboarding::welcome_queue::WelcomeQueueItemRow;

/// The table only knows people who were let in by the bot. Someone who was given the newcomer role
/// by hand, or before there was a queue, needs a welcome too.
pub(crate) fn add_unlisted_newcomers(
    queue: &mut HashMap<u64, WelcomeQueueItemRow>,
    guild: &Guild,
    newcomer_role: RoleId,
) {
    let newcomers = guild
        .members
        .iter()
        .filter(|member| !member.user.bot() && member.roles.contains(&newcomer_role));
    for member in newcomers {
        let id = member.user.id.get();
        queue.entry(id).or_insert_with(|| {
            let joined = member_joined_at_utc(member)
                .map(|time| time.format("%Y-%m-%dT%H:%M:%SZ").to_string())
                .unwrap_or_default();
            WelcomeQueueItemRow {
                guild_id: guild.id.get() as i64,
                user_id: id as i64,
                status: "pending".to_string(),
                approved_at: joined.clone(),
                claimed_by: None,
                claimed_at: None,
                engaged_by: None,
                engaged_at: None,
                escalated_by: None,
                escalated_at: None,
                escalation_reason: None,
                falling_off_flagged_at: None,
                notes: String::new(),
                updated_at: joined,
            }
        });
    }
}
