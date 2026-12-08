use poise::serenity_prelude as serenity;
use serenity::{
    CreateAllowedMentions, CreateInteractionResponse, CreateInteractionResponseMessage,
    GenericChannelId, GuildId, Interaction, RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::audit_entry_for_user;
use crate::bot::ui::{
    ModalValues, defer_modal_ephemeral, reply_modal_ephemeral, v2_channel_message,
};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::truncate_chars;
use crate::state::AppState;

use super::commands::{
    build_batch_graduation_celebration_v2_with_role, build_graduation_celebration_v2_with_role,
    resolve_celebration_channel, send_graduation_dm_v2,
};
use super::newmembers_render::{
    FIELD_GRAD_ANNOUNCE, FIELD_GRAD_DM, FIELD_GRAD_NOTE, FIELD_GRAD_USERS, NewMemberEntry,
    NewMemberSort, build_quick_graduate_modal, parse_iso_unix,
};
use super::{
    GraduationInFlightGuard, member_has_welcome_wagon_permission_with_config,
    verify_discord_welcome_wagon_target_authority,
};

pub const BTN_WW_SUGGEST_QUICK_GRAD: &str = "ww_suggest_quick_grad";
const MODAL_WW_SUGGEST_GRAD: &str = "ww_suggest_grad_modal";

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
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_quick_graduate_batch(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    role_id: RoleId,
    fallback_channel: GenericChannelId,
    actor: &serenity::Member,
    selected_ids: &[u64],
    announce: bool,
    send_dm: bool,
    personal_note: Option<&str>,
    source_label: &str,
) -> (Vec<u64>, String) {
    let gcfg = state.guild_config(guild_id.get()).await;
    let mut in_flight_guards: Vec<GraduationInFlightGuard> = Vec::new();
    let mut graduated_entries: Vec<(UserId, String, String)> = Vec::new();
    let mut already_gone_ids: Vec<u64> = Vec::new();
    let mut failed_count = 0usize;

    for &uid in selected_ids {
        let Some(guard) = GraduationInFlightGuard::try_acquire(guild_id.get(), uid) else {
            already_gone_ids.push(uid);
            continue;
        };
        let user_id = UserId::new(uid);
        let Ok(member) = guild_id.member(http, user_id).await else {
            already_gone_ids.push(uid);
            continue;
        };
        if let Err(reason) = verify_discord_welcome_wagon_target_authority(
            cache, state, &gcfg, guild_id, role_id, actor, &member, true,
        ) {
            warn!(
                guild_id = guild_id.get(),
                user_id = uid,
                actor_id = actor.user.id.get(),
                reason,
                "Blocked Quick Graduate target via authority/hierarchy check"
            );
            failed_count += 1;
            continue;
        }
        if !member.roles.contains(&role_id) {
            already_gone_ids.push(uid);
            continue;
        }
        if let Err(err) = http
            .remove_member_role(
                guild_id,
                user_id,
                role_id,
                Some("Graduated by Welcome Wagon."),
            )
            .await
        {
            error!(user_id = uid, error = %err, "Failed to graduate member via Quick Graduate");
            failed_count += 1;
            continue;
        }
        let _ = db::graduations::remove_from_queue(&state.pool, guild_id.get(), uid as i64).await;
        let _ =
            db::onboarding::welcome_queue::mark_welcome_graduated(&state.pool, guild_id.get(), uid)
                .await;
        let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
            &state.pool,
            guild_id.get(),
            uid,
            "cancelled",
        )
        .await;
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            "graduate",
            Some(uid),
            Some(fallback_channel.get()),
            actor.user.id.get(),
            source_label,
        )
        .await;
        let display_name = member.display_name().to_string();
        let _ = db::admin_audit::record(
            &state.pool,
            audit_entry_for_user(
                &actor.user,
                guild_id.get(),
                AuditCategory::Onboarding,
                "onboarding.member_graduated",
                "Graduated member via Quick Graduate",
            )
            .target_member(uid, &display_name)
            .details(serde_json::json!({
                "source": source_label,
                "announce": announce,
                "send_dm": send_dm,
            })),
        )
        .await;
        info!(graduated = %display_name, by = %actor.user.name, "Member graduated via Quick Graduate");
        in_flight_guards.push(guard);
        graduated_entries.push((user_id, display_name, member.face()));
    }

    let clean_note = personal_note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 250));

    let mut celebrated_in: Option<u64> = None;
    let mut skipped_readonly = false;
    let mut celebration_failed = false;
    if announce && !graduated_entries.is_empty() {
        let configured_ch = resolve_celebration_channel(state, guild_id)
            .await
            .filter(|ch| crate::bot::channel_belongs_to_guild(cache, guild_id.get(), ch.get()));
        let can_post = configured_ch.is_some()
            || state.config.bot_owner_ids.contains(&actor.user.id.get())
            || super::commands::actor_can_send_in_channel(cache, guild_id, fallback_channel, actor);
        if !can_post {
            skipped_readonly = true;
        } else {
            let target_ch: GenericChannelId =
                configured_ch.map(|c| c.widen()).unwrap_or(fallback_channel);
            let mention_users: Vec<UserId> =
                graduated_entries.iter().map(|(id, _, _)| *id).collect();
            let newcomer_label =
                crate::bot::role_display_name(cache, guild_id, Some(role_id.get()), "Newcomer");
            let card = if graduated_entries.len() == 1 {
                let (uid, name, avatar) = &graduated_entries[0];
                build_graduation_celebration_v2_with_role(
                    *uid,
                    name,
                    avatar.clone(),
                    clean_note.as_deref(),
                    &newcomer_label,
                )
            } else {
                let pairs: Vec<(UserId, String)> = graduated_entries
                    .iter()
                    .map(|(uid, name, _)| (*uid, name.clone()))
                    .collect();
                build_batch_graduation_celebration_v2_with_role(
                    &pairs,
                    clean_note.as_deref(),
                    &newcomer_label,
                )
            };
            match target_ch
                .send_message(
                    http,
                    v2_channel_message(card, CreateAllowedMentions::new().users(mention_users)),
                )
                .await
            {
                Ok(_) => celebrated_in = Some(target_ch.get()),
                Err(err) => {
                    warn!(
                        channel_id = target_ch.get(),
                        error = %err,
                        "Failed to post Quick Graduate celebration card"
                    );
                    celebration_failed = true;
                }
            }
        }
    }

    let mut dm_sent = 0usize;
    if send_dm && !graduated_entries.is_empty() {
        let guild_name = cache
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        let gcfg = state.guild_config(guild_id.get()).await;
        let newcomer_label =
            crate::bot::role_display_name(cache, guild_id, Some(role_id.get()), "Newcomer");
        let host_label = crate::bot::role_display_name(
            cache,
            guild_id,
            gcfg.welcome_wagon_role_id,
            "Welcome Team",
        );
        for (uid, _, _) in &graduated_entries {
            if send_graduation_dm_v2(
                http,
                *uid,
                &guild_name,
                &newcomer_label,
                &host_label,
                clean_note.as_deref(),
            )
            .await
            {
                dm_sent += 1;
            }
        }
    }

    let mut removed_uids: Vec<u64> = graduated_entries.iter().map(|(u, _, _)| u.get()).collect();
    removed_uids.extend(already_gone_ids);

    let graduated_names: Vec<String> = graduated_entries
        .iter()
        .map(|(_, n, _)| format!("**{n}**"))
        .collect();
    let mut extras = Vec::new();
    if let Some(ch_id) = celebrated_in {
        extras.push(format!("celebrated in <#{ch_id}>"));
    } else if skipped_readonly {
        extras.push("skipped celebration (you need Send Messages here)".to_string());
    } else if celebration_failed {
        extras.push("couldn't post celebration card (check channel permissions)".to_string());
    }
    if send_dm && !graduated_entries.is_empty() {
        extras.push(format!("DMed {dm_sent}/{}", graduated_entries.len()));
    }
    let extra_str = if extras.is_empty() {
        String::new()
    } else {
        format!(" · {}", extras.join(" · "))
    };

    let reply = if graduated_names.is_empty() && failed_count > 0 {
        format!(
            "Couldn't remove the <@&{}> role. Check my Manage Roles permission and role position.",
            role_id.get()
        )
    } else if graduated_names.is_empty() {
        "Everyone you picked was already graduated.".to_string()
    } else if failed_count > 0 {
        let other_word = if failed_count == 1 { "other" } else { "others" };
        format!(
            "🎓 Graduated {}{extra_str} (couldn't update {failed_count} {other_word}; check role permissions).",
            graduated_names.join(", ")
        )
    } else {
        format!("🎓 Graduated {}{extra_str}!", graduated_names.join(", "))
    };

    drop(in_flight_guards);

    (removed_uids, reply)
}

/// Handle persistent `🎓 Quick Graduate` button clicks and modal submits from the daily
/// graduation suggestions card.
pub async fn handle_suggest_quick_grad_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) {
    match interaction {
        Interaction::Component(comp) if comp.data.custom_id == BTN_WW_SUGGEST_QUICK_GRAD => {
            let Some(guild_id) = comp.guild_id else {
                return;
            };
            let gid = guild_id.get();
            if !state.is_guild_allowed(gid) {
                return;
            }
            let gcfg = state.guild_config(gid).await;
            let Some(new_in_town_id) = gcfg
                .welcome_new_in_town_role_id
                .filter(|_| gcfg.welcome_wagon_ready())
            else {
                let _ = comp
                    .create_response(
                        &ctx.http,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .content(
                                    "Welcome Wagon isn't configured for this server right now.",
                                )
                                .ephemeral(true),
                        ),
                    )
                    .await;
                return;
            };
            let role_id = RoleId::new(new_in_town_id);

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
                return;
            }

            let threshold = gcfg.welcome_graduation_threshold;
            let mut entries = load_new_member_entries(&state.pool, &ctx.cache, guild_id, role_id)
                .await
                .unwrap_or_default();
            entries.retain(|m| m.msg_count >= threshold);
            NewMemberSort::MostActive.sort_entries(&mut entries);
            if entries.is_empty() {
                let _ = comp
                    .create_response(
                        &ctx.http,
                        CreateInteractionResponse::Message(
                            CreateInteractionResponseMessage::new()
                                .content(
                                    "Everyone on that list has already been graduated! Run `/newmembers` anytime to check the rest.",
                                )
                                .ephemeral(true),
                        ),
                    )
                    .await;
                return;
            }

            let default_celeb_ch = gcfg.welcome_celebration_channel_id.filter(|&id| id > 0);
            let newcomer_label = crate::bot::role_display_name(
                &ctx.cache,
                guild_id,
                Some(new_in_town_id),
                "Newcomer",
            );
            let modal = build_quick_graduate_modal(
                MODAL_WW_SUGGEST_GRAD,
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
        }
        Interaction::Modal(modal_sub) if modal_sub.data.custom_id == MODAL_WW_SUGGEST_GRAD => {
            let Some(guild_id) = modal_sub.guild_id else {
                return;
            };
            let gid = guild_id.get();
            if !state.is_guild_allowed(gid) {
                return;
            }
            if !defer_modal_ephemeral(&ctx.http, modal_sub).await {
                return;
            }
            let gcfg = state.guild_config(gid).await;
            let Some(new_in_town_id) = gcfg
                .welcome_new_in_town_role_id
                .filter(|_| gcfg.welcome_wagon_ready())
            else {
                reply_modal_ephemeral(
                    &ctx.http,
                    modal_sub,
                    "Welcome Wagon isn't configured for this server right now.",
                )
                .await;
                return;
            };
            let role_id = RoleId::new(new_in_town_id);

            let actor = match modal_sub.member.as_deref() {
                Some(m) if m.user.id == modal_sub.user.id => Some(m.clone()),
                _ => guild_id.member(&ctx.http, modal_sub.user.id).await.ok(),
            };
            let Some(actor) = actor.filter(|m| {
                member_has_welcome_wagon_permission_with_config(
                    &ctx.cache, guild_id, m, state, &gcfg,
                )
            }) else {
                reply_modal_ephemeral(
                    &ctx.http,
                    modal_sub,
                    "Only Welcome Wagon staff and admins can graduate members.",
                )
                .await;
                return;
            };

            let vals = ModalValues::extract(&modal_sub.data.components);
            let announce = vals.checkbox(FIELD_GRAD_ANNOUNCE).unwrap_or(false);
            let send_dm = vals.checkbox(FIELD_GRAD_DM).unwrap_or(false);
            let note = vals.text(FIELD_GRAD_NOTE);
            let selected_ids: Vec<u64> = vals
                .select_values(FIELD_GRAD_USERS)
                .iter()
                .filter_map(|s| s.parse::<u64>().ok())
                .collect();

            let (_, reply) = execute_quick_graduate_batch(
                &ctx.http,
                &ctx.cache,
                state,
                guild_id,
                role_id,
                modal_sub.channel_id,
                &actor,
                &selected_ids,
                announce,
                send_dm,
                note,
                "Graduated via daily suggestions Quick Graduate",
            )
            .await;
            reply_modal_ephemeral(&ctx.http, modal_sub, reply).await;
        }
        _ => {}
    }
}
