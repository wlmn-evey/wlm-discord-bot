//! The welcome queue: everyone who was let in and still needs a welcome.

use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{Guild, GuildId, RoleId};

use crate::bot::approval::member_joined_at_utc;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::onboarding::OnboardingResult;
use crate::db::onboarding::welcome_queue::{self, WelcomeQueueItemRow};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

/// Everyone in the welcome queue who hasn't graduated or left, by their ID. Nobody if the server
/// doesn't use the welcome team's part of the bot.
pub(crate) async fn load_welcome_queue(
    state: &AppState,
    settings: &ResolvedGuildConfig,
) -> OnboardingResult<HashMap<u64, WelcomeQueueItemRow>> {
    if !settings.welcome_wagon_enabled {
        return Ok(HashMap::new());
    }
    let rows = welcome_queue::list_welcome_queue(&state.pool, settings.guild_id, false).await?;
    let mut queue: HashMap<u64, WelcomeQueueItemRow> = rows
        .into_iter()
        .filter_map(|row| Some((from_db_id(row.user_id)?.get(), row)))
        .collect();
    let discord = state.discord_handle().await;
    let guild = discord
        .as_ref()
        .and_then(|discord| discord.cache.guild(GuildId::new(settings.guild_id)));
    if let (Some(guild), Some(role)) = (guild, settings.welcome_new_in_town_role_id) {
        add_unlisted_newcomers(&mut queue, &guild, RoleId::new(role));
    }
    Ok(queue)
}

/// The table only knows people who were let in by the bot. Someone who was given the newcomer role
/// by hand, or before there was a queue, needs a welcome too.
fn add_unlisted_newcomers(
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
