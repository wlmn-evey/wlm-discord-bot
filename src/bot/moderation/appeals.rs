//! Appeals as the team meets them in Discord: who may decide what, the cards in the log channel,
//! and the deadlines.

use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{Color, CreateButton, Guild, GuildId, UserId};
use tracing::warn;

use crate::bot::automod::humanize_mod_action;
use crate::config::AppConfig;
use crate::db;
use crate::db::moderation_cases::{
    self, APPEAL_WINDOW_HOURS, AppealRow, ModCaseResult, Reversal, can_be_lifted,
    check_not_involved,
};
use crate::db::waiting::PendingAppeal;
use crate::serde_snowflake::{from_db_id, parse_stored_time};
use crate::state::AppState;

use super::auth::{
    check_may_lift, check_may_overrule, check_member_hierarchy_in_guild,
    check_member_hierarchy_in_guild_with_bot, format_moderator_mention,
};
use super::mod_log::{ModLogCard, send_mod_log_v2};
use super::notices::{AppealNotice, look_of};

pub const JOB_APPEAL_TIMEOUT: &str = "appeal_timeout_sweep";

/// How long before an appeal runs out the team is reminded of it.
const REMINDER_HOURS: i64 = 24;

/// As many appeals as fit on one card. The others follow with the next one, 15 minutes later.
const APPEALS_PER_REMINDER: i64 = 10;

/// What someone may decide about an appeal, or else why not. It's what the bot can tell without
/// asking Discord, and all of it is checked again when they decide. This is so nobody tries in vain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MayDecide {
    pub(crate) turn_down: Result<(), &'static str>,
    /// In full or in part.
    pub(crate) accept: Result<(), &'static str>,
    /// Lift the ban or the timeout on Discord when they accept it.
    pub(crate) lift: Result<(), &'static str>,
}

impl MayDecide {
    const EVERYTHING: Self = Self {
        turn_down: Ok(()),
        accept: Ok(()),
        lift: Ok(()),
    };

    fn nothing(why: &'static str) -> Self {
        Self {
            turn_down: Err(why),
            accept: Err(why),
            lift: Err(why),
        }
    }

    /// `me` is `None` for the sign-in on this computer that only exists while developing. `server`
    /// is the server and the bot's own account, or `None` while the bot isn't connected.
    pub(crate) fn about(
        appeal: &PendingAppeal,
        me: Option<UserId>,
        server: Option<(&Guild, UserId)>,
        state: &AppState,
    ) -> Self {
        let user = |id: i64| from_db_id(id).map(|id| UserId::new(id.get()));
        let Some(me) = me else {
            return Self::EVERYTHING;
        };
        let appellant = appeal.appellant_id.and_then(user);
        let issuer = user(appeal.moderator_id);
        if let Err(why) =
            check_not_involved(me.get(), appellant.map(UserId::get), appeal.moderator_id)
        {
            return Self::nothing(why);
        }
        let Some((server, bot)) = server else {
            return Self::EVERYTHING;
        };
        // Someone the bot doesn't see has left, unless it doesn't know everyone yet.
        let knows_everyone = state.has_whole_member_list(server.id.get());
        let is_known = |id: UserId| knows_everyone || server.members.get(&id).is_some();
        if !is_known(me) {
            return Self::EVERYTHING;
        }
        let member = |id: Option<UserId>| id.and_then(|id| server.members.get(&id));
        let owners = &state.config.bot_owner_ids;
        if let Some(appellant) = member(appellant)
            && let Err(why) = check_member_hierarchy_in_guild(server, me, appellant, owners)
        {
            return Self::nothing(why);
        }
        let accept = if issuer.is_some_and(|issuer| !is_known(issuer)) {
            Ok(())
        } else {
            check_may_overrule(server, me, appeal.moderator_id, member(issuer), owners)
        };
        // Discord only lets the bot change someone below it.
        let bot_may_lift = || match member(appellant) {
            Some(appellant) if can_be_lifted(&appeal.action) => {
                check_member_hierarchy_in_guild_with_bot(server, bot, me, appellant, owners)
            }
            _ => Ok(()),
        };
        Self {
            turn_down: Ok(()),
            accept,
            lift: accept
                .and_then(|()| check_may_lift(server, me, &appeal.action, owners))
                .and_then(|()| bot_may_lift()),
        }
    }
}

/// What the appeal is about.
fn about(appeal: &AppealRow) -> String {
    format!(
        "{} (Case #{})",
        humanize_mod_action(&appeal.action),
        appeal.case_id
    )
}

fn member(appeal: &AppealRow) -> String {
    format!("<@{0}> (`{0}`)", appeal.appellant_id)
}

fn when(stored: &str) -> String {
    match parse_stored_time(stored) {
        Some(time) => format!("<t:{0}:f> (<t:{0}:R>)", time.timestamp()),
        None => stored.to_string(),
    }
}

/// Shows where to decide.
fn with_way_to_appeals(card: ModLogCard, config: &AppConfig, guild_id: i64) -> ModLogCard {
    match config.website_page(&format!("/g/{guild_id}/moderation?tab=appeals")) {
        Some(page) => card.button(CreateButton::new_link(page).label("Open Appeals")),
        None => card.footer("Decide in the Staff Console: Flags & Moderation, Appeals"),
    }
}

/// Tells the team about a new appeal, however it was sent in.
pub async fn announce_appeal(http: &serenity::Http, state: &AppState, appeal: &AppealRow) {
    let card = new_appeal_card(&state.config, appeal);
    send_mod_log_v2(http, state, GuildId::new(appeal.guild_id as u64), card).await;
}

fn new_appeal_card(config: &AppConfig, appeal: &AppealRow) -> ModLogCard {
    let card = ModLogCard::new(format!("📩 New Appeal #{}", appeal.id), Color::BLURPLE)
        .field("Member", member(appeal))
        .field("About", about(appeal))
        .field(
            "Given By",
            format_moderator_mention(appeal.original_moderator_id),
        )
        .field("Decide By", when(&appeal.timeout_at))
        .block("What They Say", &appeal.reason);
    with_way_to_appeals(card, config, appeal.guild_id)
}

fn reminder_card(config: &AppConfig, guild_id: i64, appeals: &[AppealRow]) -> ModLogCard {
    let title = match appeals.len() {
        1 => "⏰ An Appeal Runs Out Soon".to_string(),
        count => format!("⏰ {count} Appeals Run Out Soon"),
    };
    let list: Vec<String> = appeals
        .iter()
        .map(|appeal| {
            format!(
                "• **Appeal #{}** from <@{}>, {}: decide by {}",
                appeal.id,
                appeal.appellant_id,
                about(appeal),
                when(&appeal.timeout_at)
            )
        })
        .collect();
    let card = ModLogCard::new(title, Color::GOLD)
        .summary("If nobody decides in time, the penalty stands and the member is told so.")
        .block("Still Waiting", list.join("\n"));
    with_way_to_appeals(card, config, guild_id)
}

/// Shows how an appeal ended.
fn closed_card(appeal: &AppealRow) -> ModLogCard {
    let result = appeal.result();
    let (color, emoji) = look_of(result);
    let title = format!("{emoji} Appeal #{}: {}", appeal.id, result.label());
    ModLogCard::new(title, color)
        .field("Member", member(appeal))
        .field("About", about(appeal))
}

/// Tells the team what someone decided about an appeal.
pub async fn announce_decision(
    http: &serenity::Http,
    state: &AppState,
    appeal: &AppealRow,
    decided_by: String,
    penalty: Option<&Reversal>,
) {
    let mut card = closed_card(appeal).field("Decided By", decided_by);
    if let Some(note) = penalty.and_then(Reversal::note) {
        card = card.field("On Discord", note);
    }
    if let Some(why) = appeal.why() {
        card = card.block("Why", why);
    }
    send_mod_log_v2(http, state, GuildId::new(appeal.guild_id as u64), card).await;
}

/// Closes the appeals that nobody decided about in time, and reminds the team of those that run out
/// soon.
pub async fn keep_appeal_deadlines(state: &AppState, guild_id: GuildId) -> ModCaseResult<()> {
    // Members and the team have to hear about it, so it waits until the bot is connected.
    let Some(discord) = state.discord_handle().await else {
        return Ok(());
    };
    for appeal in moderation_cases::expire_overdue_appeals(&state.pool, guild_id.get()).await? {
        let notice = AppealNotice {
            appeal: &appeal,
            penalty: None,
        };
        notice.send(&discord.http, state).await;
        let card = closed_card(&appeal).summary(format!(
            "Nobody decided within {APPEAL_WINDOW_HOURS} hours, so the penalty stands."
        ));
        send_mod_log_v2(&discord.http, state, guild_id, card).await;
    }

    let soon = moderation_cases::appeals_to_remind_of(
        &state.pool,
        guild_id.get(),
        REMINDER_HOURS,
        APPEALS_PER_REMINDER,
    )
    .await?;
    if !soon.is_empty() {
        let card = reminder_card(&state.config, guild_id.get() as i64, &soon);
        // If Discord didn't take the card, it's tried again next time.
        if send_mod_log_v2(&discord.http, state, guild_id, card)
            .await
            .is_some()
        {
            let ids: Vec<i64> = soon.iter().map(|appeal| appeal.id).collect();
            moderation_cases::mark_appeals_reminded(&state.pool, guild_id.get(), &ids).await?;
        }
    }
    let _ = db::jobs::record_run(&state.pool, guild_id.get(), JOB_APPEAL_TIMEOUT).await;
    Ok(())
}

pub fn spawn_appeal_timeout_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    for guild_id in state.active_guild_ids().await {
                        let kept = keep_appeal_deadlines(&state, GuildId::new(guild_id)).await;
                        if let Err(err) = kept {
                            warn!(guild_id, error = %err, "Couldn't keep the appeal deadlines");
                        }
                    }
                }
            }
        }
    });
}
