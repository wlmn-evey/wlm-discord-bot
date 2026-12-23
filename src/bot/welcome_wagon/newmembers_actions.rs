use std::collections::BTreeMap;
use std::num::NonZeroU64;

use poise::serenity_prelude as serenity;
use serenity::{
    CreateAllowedMentions, CreateInteractionResponse, CreateInteractionResponseMessage,
    GenericChannelId, GuildId, Interaction, Mentionable, RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::audit_entry_for_user;
use crate::bot::forms::{FormResult, Outcome, Submission, code_blocks};
use crate::bot::lookup::NoMember;
use crate::bot::sam::member_is_admin_or_owner;
use crate::bot::ui::v2_channel_message;
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::onboarding::{OnboardingError, welcome_queue};
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

use super::commands::{
    build_batch_graduation_celebration_v2_with_role, build_graduation_celebration_v2_with_role,
    resolve_celebration_channel, send_graduation_dm_v2,
};
use super::newmembers_render::{
    FIELD_GRAD_ANNOUNCE, FIELD_GRAD_DM, FIELD_GRAD_NOTE, FIELD_GRAD_USERS, FIELD_QUEUE_ACTION,
    FIELD_QUEUE_NOTE, FIELD_QUEUE_USER, NewMemberEntry, NewMemberSort, build_quick_graduate_modal,
    parse_iso_unix,
};
use super::{
    GraduationInFlightGuard, member_has_welcome_wagon_permission_with_config,
    verify_discord_welcome_wagon_target_authority,
};

pub const BTN_WW_SUGGEST_QUICK_GRAD: &str = "ww_suggest_quick_grad";
const NOT_SET_UP: &str = "Welcome Wagon isn't configured for this server right now.";

/// The role newcomers have, if Welcome Wagon is switched on and set up.
fn newcomer_role(gcfg: &ResolvedGuildConfig) -> Option<RoleId> {
    gcfg.welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
        .map(RoleId::new)
}

pub(super) async fn load_new_member_entries(
    pool: &sqlx::PgPool,
    cache: &serenity::Cache,
    guild_id: GuildId,
    role_id: RoleId,
) -> Result<Vec<NewMemberEntry>, sqlx::Error> {
    let snaps = db::activity::get_all_activity_snapshots(pool, guild_id.get()).await?;
    let queue_map = db::onboarding::welcome_queue::get_welcome_queue_map(pool, guild_id.get())
        .await
        .unwrap_or_default();
    let graduating = db::graduations::people_on_their_way(pool, guild_id.get()).await?;
    let entries = cache
        .guild(guild_id)
        .map(|guild| {
            guild
                .members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| {
                    let uid = m.user.id.get();
                    let snap = snaps.get(&uid);
                    let q = queue_map.get(&uid);
                    NewMemberEntry {
                        uid,
                        name: m.display_name().to_string(),
                        msg_count: snap.map(|s| s.message_count).unwrap_or(0),
                        joined: m.joined_at.map(|ts| ts.unix_timestamp()),
                        last_active: snap
                            .and_then(|s| s.updated_at.as_deref())
                            .and_then(parse_iso_unix),
                        queue_status: q
                            .map(|row| row.status.clone())
                            .unwrap_or_else(|| "pending".to_string()),
                        claimed_by: q
                            .and_then(|row| row.claimed_by)
                            .and_then(|id| (id > 0).then_some(id as u64)),
                        falling_off: q.is_some_and(|row| row.falling_off_flagged_at.is_some()),
                        graduating: graduating.contains(&uid),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(entries)
}

/// The newcomers who can graduate now, starting with the most active.
pub(super) async fn load_ready_newcomers(
    pool: &sqlx::PgPool,
    cache: &serenity::Cache,
    guild_id: GuildId,
    role_id: RoleId,
    threshold: i64,
) -> Result<Vec<NewMemberEntry>, sqlx::Error> {
    let mut ready = load_new_member_entries(pool, cache, guild_id, role_id).await?;
    ready.retain(|m| m.is_ready(threshold));
    NewMemberSort::MostActive.sort_entries(&mut ready);
    Ok(ready)
}

/// Someone who has just been graduated. For as long as this exists, nobody else can graduate them.
struct Graduate {
    user_id: UserId,
    name: String,
    avatar_url: String,
    _in_flight: GraduationInFlightGuard,
}

enum NotGraduated {
    /// They left the server, or someone else graduated them first.
    NotANewcomer,
    /// They are still a newcomer, for this reason.
    StillANewcomer(String),
}

/// Takes the newcomer role off one person and records that they graduated.
async fn graduate_one(
    form: Submission<'_>,
    gcfg: &ResolvedGuildConfig,
    role_id: RoleId,
    user_id: UserId,
    audit_details: serde_json::Value,
) -> Result<Graduate, NotGraduated> {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    let state = ctx.data();
    let (gid, uid) = (guild_id.get(), user_id.get());
    let still = |reason: &str| NotGraduated::StillANewcomer(reason.to_string());

    let in_flight = GraduationInFlightGuard::try_acquire(gid, uid)
        .ok_or_else(|| still("Someone else is graduating them right now."))?;
    let member = ctx
        .live_member(guild_id, user_id)
        .await
        .map_err(|why| match why {
            NoMember::NotInServer => NotGraduated::NotANewcomer,
            NoMember::Unknown => still(&String::from(why)),
        })?;
    if !member.roles.contains(&role_id) {
        return Err(NotGraduated::NotANewcomer);
    }
    verify_discord_welcome_wagon_target_authority(
        ctx.cache(),
        state,
        gcfg,
        guild_id,
        role_id,
        actor,
        &member,
        true,
    )
    .map_err(|reason| {
        warn!(
            guild_id = gid,
            user_id = uid,
            actor_id = actor.user.id.get(),
            reason,
            "Blocked Quick Graduate target via authority/hierarchy check"
        );
        still(reason)
    })?;
    ctx.http()
        .remove_member_role(
            guild_id,
            user_id,
            role_id,
            Some("Graduated by Welcome Wagon."),
        )
        .await
        .map_err(|err| {
            error!(user_id = uid, error = %err, "Failed to graduate member via Quick Graduate");
            still("The role couldn't be removed. Check my Manage Roles permission and that my role is above it.")
        })?;

    let _ = db::graduations::remove_from_queue(&state.pool, gid, uid as i64).await;
    let _ = welcome_queue::mark_welcome_graduated(&state.pool, gid, uid).await;
    let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
        &state.pool,
        gid,
        uid,
        "cancelled",
    )
    .await;
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "graduate",
        Some(uid),
        Some(ctx.channel_id().get()),
        actor.user.id.get(),
        "Graduated via Quick Graduate",
    )
    .await;
    let name = member.display_name().to_string();
    let _ = db::admin_audit::record(
        &state.pool,
        audit_entry_for_user(
            &actor.user,
            gid,
            AuditCategory::Onboarding,
            "onboarding.member_graduated",
            "Graduated member via Quick Graduate",
        )
        .target_member(uid, &name)
        .details(audit_details),
    )
    .await;
    info!(graduated = %name, by = %actor.user.name, "Member graduated via Quick Graduate");
    Ok(Graduate {
        user_id,
        name,
        avatar_url: member.face(),
        _in_flight: in_flight,
    })
}

/// Posts one card that congratulates everyone. Returns what to tell whoever sent the form, and an
/// error if there is no card.
async fn celebrate(
    form: Submission<'_>,
    role_id: RoleId,
    graduates: &[Graduate],
    note: Option<&str>,
) -> Result<String, &'static str> {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    let configured = resolve_celebration_channel(ctx.data(), guild_id)
        .await
        .filter(|ch| crate::bot::channel_belongs_to_guild(ctx.cache(), guild_id.get(), ch.get()));
    let can_post = configured.is_some()
        || ctx
            .data()
            .config
            .bot_owner_ids
            .contains(&actor.user.id.get())
        || super::commands::actor_can_send_in_channel(
            ctx.cache(),
            guild_id,
            ctx.channel_id(),
            actor,
        );
    if !can_post {
        return Err("skipped celebration (you need Send Messages here)");
    }

    let channel: GenericChannelId = configured.map_or(ctx.channel_id(), |ch| ch.widen());
    let label =
        crate::bot::role_display_name(ctx.cache(), guild_id, Some(role_id.get()), "Newcomer");
    let card = if let [graduate] = graduates {
        build_graduation_celebration_v2_with_role(
            graduate.user_id,
            &graduate.name,
            graduate.avatar_url.clone(),
            note,
            &label,
        )
    } else {
        let people: Vec<(UserId, String)> = graduates
            .iter()
            .map(|graduate| (graduate.user_id, graduate.name.clone()))
            .collect();
        build_batch_graduation_celebration_v2_with_role(&people, note, &label)
    };
    let mentions = CreateAllowedMentions::new().users(
        graduates
            .iter()
            .map(|graduate| graduate.user_id)
            .collect::<Vec<_>>(),
    );
    channel
        .send_message(ctx.http(), v2_channel_message(card, mentions))
        .await
        .map_err(|err| {
            warn!(
                channel_id = channel.get(),
                error = %err,
                "Failed to post Quick Graduate celebration card"
            );
            "couldn't post celebration card (check channel permissions)"
        })?;
    Ok(format!("celebrated in <#{channel}>"))
}

/// Sends everyone a private message. Returns how many people got it.
async fn congratulate(
    form: Submission<'_>,
    gcfg: &ResolvedGuildConfig,
    role_id: RoleId,
    graduates: &[Graduate],
    note: Option<&str>,
) -> usize {
    let Submission { ctx, guild_id, .. } = form;
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map_or_else(|| "the server".to_string(), |g| g.name.to_string());
    let newcomer_label =
        crate::bot::role_display_name(ctx.cache(), guild_id, Some(role_id.get()), "Newcomer");
    let host_label = crate::bot::role_display_name(
        ctx.cache(),
        guild_id,
        gcfg.welcome_wagon_role_id,
        "Welcome Team",
    );
    let mut arrived = 0;
    for graduate in graduates {
        if send_graduation_dm_v2(
            ctx.http(),
            graduate.user_id,
            &guild_name,
            &newcomer_label,
            &host_label,
            note,
        )
        .await
        {
            arrived += 1;
        }
    }
    arrived
}

/// Graduates the people picked in the Quick Graduate form.
pub(crate) async fn submit_quick_graduate(form: Submission<'_>) -> Result<Outcome, String> {
    let Submission { ctx, guild_id, .. } = form;
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let role_id = newcomer_role(&gcfg).ok_or(NOT_SET_UP)?;
    let values = form.values();
    let people: Vec<UserId> = values
        .select_values(FIELD_GRAD_USERS)
        .iter()
        .filter_map(|raw| parse_snowflake(raw).ok())
        .map(|id| UserId::new(id.get()))
        .collect();
    if people.is_empty() {
        return Err("Please choose at least one person to graduate.".into());
    }
    let announce = values.checkbox(FIELD_GRAD_ANNOUNCE).unwrap_or(false);
    let send_dm = values.checkbox(FIELD_GRAD_DM).unwrap_or(false);
    let note = values
        .text(FIELD_GRAD_NOTE)
        .map(|note| truncate_chars(note, 250));
    if note.is_some() && !announce && !send_dm {
        return Err("Nobody was graduated yet, because your note wouldn't have gone anywhere. Tick **Celebrate in Chat** or **Send Congrats DM** to share it, or leave the note out.".into());
    }

    let audit_details = serde_json::json!({
        "source": "Quick Graduate",
        "announce": announce,
        "send_dm": send_dm,
    });
    let mut graduates = Vec::new();
    let mut not_newcomers = Vec::new();
    let mut still_newcomers: BTreeMap<String, Vec<UserId>> = BTreeMap::new();
    for &user_id in &people {
        match graduate_one(form, &gcfg, role_id, user_id, audit_details.clone()).await {
            Ok(graduate) => graduates.push(graduate),
            Err(NotGraduated::NotANewcomer) => not_newcomers.push(user_id),
            Err(NotGraduated::StillANewcomer(reason)) => {
                still_newcomers.entry(reason).or_default().push(user_id);
            }
        }
    }

    let mut everything_done = !graduates.is_empty() && still_newcomers.is_empty();
    let mut reply = if !graduates.is_empty() {
        let names: Vec<String> = graduates
            .iter()
            .map(|graduate| format!("**{}**", graduate.name))
            .collect();
        let mut parts = vec![format!("🎓 Graduated {}", names.join(", "))];
        if announce {
            match celebrate(form, role_id, &graduates, note.as_deref()).await {
                Ok(done) => parts.push(done),
                Err(problem) => {
                    everything_done = false;
                    parts.push(problem.to_string());
                }
            }
        }
        if send_dm {
            let arrived = congratulate(form, &gcfg, role_id, &graduates, note.as_deref()).await;
            everything_done &= arrived == graduates.len();
            parts.push(format!("DMed {arrived}/{}", graduates.len()));
        }
        format!("{}!", parts.join(" · "))
    } else if still_newcomers.is_empty() {
        "Nobody you picked is a newcomer anymore, so there was nothing to do.".to_string()
    } else {
        "Nobody was graduated.".to_string()
    };
    for (reason, people) in &still_newcomers {
        reply.push_str(&format!(
            "\n⚠️ Still a newcomer: {}. {reason}",
            listed(people)
        ));
    }
    if !not_newcomers.is_empty() && not_newcomers.len() < people.len() {
        reply.push_str(&format!(
            "\n-# Not a newcomer anymore: {}",
            listed(&not_newcomers)
        ));
    }

    let dealt_with = graduates
        .iter()
        .map(|graduate| graduate.user_id)
        .chain(not_newcomers)
        .collect();
    Ok(Outcome {
        // The note isn't saved anywhere, so unless everything that was asked for happened, whoever
        // wrote it needs it back.
        reply: if everything_done {
            Ok(reply)
        } else {
            Err(reply)
        },
        dealt_with,
    })
}

fn listed(people: &[UserId]) -> String {
    let mentions: Vec<String> = people
        .iter()
        .map(|person| person.mention().to_string())
        .collect();
    mentions.join(", ")
}

/// Updates one newcomer in the welcome queue, as chosen in the Welcome Queue Action form.
pub(crate) async fn submit_queue_action(form: Submission<'_>) -> FormResult {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    let values = form.values();
    let Some(target_id) = values
        .select_values(FIELD_QUEUE_USER)
        .first()
        .and_then(|raw| parse_snowflake(raw).ok())
        .map(NonZeroU64::get)
    else {
        return Err("Please choose a newcomer first.".into());
    };
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let role_id = newcomer_role(&gcfg).ok_or(NOT_SET_UP)?;
    let target = ctx.live_member(guild_id, UserId::new(target_id)).await?;
    if !target.roles.contains(&role_id) {
        return Err(format!(
            "**{}** isn't a newcomer anymore, so nothing was saved.",
            target.display_name()
        ));
    }

    let (pool, gid, actor_id) = (&ctx.data().pool, guild_id.get(), actor.user.id.get());
    let action = values
        .select_values(FIELD_QUEUE_ACTION)
        .first()
        .map_or("claim", String::as_str);
    // A note is kept whichever action it was typed with. Saving only the note works with an empty
    // box too, which clears the note that was there.
    let note = values
        .text(FIELD_QUEUE_NOTE)
        .or((action == "note").then_some(""));
    let record = |audit_action: &'static str, summary: &'static str| {
        db::admin_audit::record(
            pool,
            audit_entry_for_user(
                &actor.user,
                gid,
                AuditCategory::Onboarding,
                audit_action,
                summary,
            )
            .target_member(target_id, target.display_name())
            .details(serde_json::json!({
                "queue_action": action,
                "has_note": note.is_some_and(|note| !note.is_empty()),
            })),
        )
    };

    let status_change = match action {
        "claim" => Some((
            welcome_queue::claim_welcome_item(pool, gid, target_id, actor_id, false).await,
            format!("🙋 Claimed <@{target_id}> for welcoming!"),
            "onboarding.welcome_queue_claimed",
            "Claimed newcomer in Welcome Queue via /newmembers",
        )),
        "unclaim" => Some((
            welcome_queue::unclaim_welcome_item(
                pool,
                gid,
                target_id,
                actor_id,
                member_is_admin_or_owner(ctx.cache(), guild_id, actor, ctx.data()),
            )
            .await,
            format!("↩️ Released claim on <@{target_id}>."),
            "onboarding.welcome_queue_unclaimed",
            "Released newcomer claim in Welcome Queue via /newmembers",
        )),
        "engage" => Some((
            welcome_queue::mark_welcome_engaged(pool, gid, target_id, Some(actor_id)).await,
            format!("💚 Marked <@{target_id}> as engaged!"),
            "onboarding.welcome_queue_engaged",
            "Marked newcomer as engaged in Welcome Queue via /newmembers",
        )),
        "revert" => Some((
            welcome_queue::revert_welcome_engaged(pool, gid, target_id).await,
            format!("🔄 Reverted <@{target_id}> from engaged back to active queue."),
            "onboarding.welcome_queue_reverted",
            "Reverted newcomer from engaged in Welcome Queue via /newmembers",
        )),
        "note" => None,
        _ => return Err("Please choose what to do first.".into()),
    };
    let mut replies = Vec::new();
    if let Some((result, done, audit_action, summary)) = status_change {
        result.map_err(|err| match err {
            OnboardingError::AlreadyClaimedBy(other) => {
                format!("⚠️ <@{target_id}> is already claimed by <@{other}>.")
            }
            err => format!("⚠️ {}", err.user_message()),
        })?;
        let _ = record(audit_action, summary).await;
        replies.push(done);
    }

    if let Some(note) = note {
        let saved = match welcome_queue::update_welcome_notes(pool, gid, target_id, note).await {
            Ok(saved) => saved,
            Err(err) => {
                replies.push(format!("⚠️ The note wasn't saved. {}", err.user_message()));
                return Err(replies.join(" "));
            }
        };
        let _ = record(
            "onboarding.welcome_queue_note_updated",
            "Updated Welcome Queue handoff note via /newmembers",
        )
        .await;
        let done = if note.is_empty() { "Cleared" } else { "Saved" };
        replies.push(format!("📝 {done} the handoff note for <@{target_id}>."));
        if let Some(replaced) = saved.replaced {
            replies.push(format!(
                "This note was there before:\n{}",
                code_blocks(&replaced).join("\n")
            ));
        }
    }
    Ok(replies.join(" "))
}

/// Opens the Quick Graduate form from the `🎓 Quick Graduate` button on the daily graduation
/// suggestions card. Returns `false` for anything else.
pub async fn handle_suggest_quick_grad_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(comp) if comp.data.custom_id == BTN_WW_SUGGEST_QUICK_GRAD => {
            let Some(guild_id) = comp.guild_id else {
                return true;
            };
            let gid = guild_id.get();
            if !state.is_guild_allowed(gid) {
                return true;
            }
            let gcfg = state.guild_config(gid).await;
            let Some(role_id) = newcomer_role(&gcfg) else {
                let _ = comp
                    .create_response(
                        &ctx.http,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .content(NOT_SET_UP)
                                .ephemeral(true),
                        ),
                    )
                    .await;
                return true;
            };

            let actor = match comp.member.as_deref() {
                Some(m) if m.user.id == comp.user.id => Some(m.clone()),
                _ => guild_id.member(&ctx.http, comp.user.id).await.ok(),
            };
            let allowed = actor.as_ref().is_some_and(|m| {
                member_has_welcome_wagon_permission_with_config(
                    &ctx.cache, guild_id, m, state, &gcfg,
                )
            });
            if !allowed {
                let _ = comp
                    .create_response(
                        &ctx.http,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .content(
                                    "Only Welcome Wagon staff and admins can graduate members.",
                                )
                                .ephemeral(true),
                        ),
                    )
                    .await;
                return true;
            }

            let threshold = gcfg.welcome_graduation_threshold;
            let ready =
                load_ready_newcomers(&state.pool, &ctx.cache, guild_id, role_id, threshold).await;
            let nobody = match &ready {
                Ok(ready) if !ready.is_empty() => None,
                Ok(_) => Some(
                    "Everyone on that list has already been graduated! Run `/newmembers` anytime to check the rest.",
                ),
                Err(err) => {
                    warn!(guild_id = gid, error = %err, "Couldn't check who is ready to graduate");
                    Some("Couldn't check who is ready to graduate. Please try again in a moment.")
                }
            };
            if let Some(why) = nobody {
                let _ = comp
                    .create_response(
                        &ctx.http,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .content(why)
                                .ephemeral(true),
                        ),
                    )
                    .await;
                return true;
            }
            let entries = ready.unwrap_or_default();

            let default_celeb_ch = gcfg.welcome_celebration_channel_id.filter(|&id| id > 0);
            let newcomer_label = crate::bot::role_display_name(
                &ctx.cache,
                guild_id,
                Some(role_id.get()),
                "Newcomer",
            );
            let modal = build_quick_graduate_modal(
                None,
                &entries,
                threshold,
                default_celeb_ch,
                &newcomer_label,
            );
            if let Err(err) = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await
            {
                warn!(guild_id = gid, error = %err, "Failed to open persistent Quick Graduate modal");
            }
            true
        }
        _ => false,
    }
}
