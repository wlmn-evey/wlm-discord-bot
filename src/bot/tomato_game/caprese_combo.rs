use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, CreateAllowedMentions, CreateButton, CreateComponent,
    Message, UserId,
};

use crate::bot::BotContext;
use crate::bot::ui::unicode_emoji;
use crate::db;
use crate::db::tomato::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BasilGarnishResult, CapreseComboResult,
};
use crate::state::AppState;

use super::cards::{action_card, update_or_edit_v2};
use super::splatted::clear_splatted_role_or_queue_retry;
use super::throw::spawn_ephemeral_notice;
use super::tomato_runtime_scope_bucket_from_key;

pub(super) const CAPRESE_TARGET_COOLDOWN_SECS: u64 = 180;

pub(super) fn is_target_on_caprese_cooldown(
    state: &AppState,
    scope_bucket: u64,
    target_id: u64,
) -> bool {
    let now = Instant::now();
    state
        .caprese_target_cooldowns
        .get(&(scope_bucket, target_id))
        .is_some_and(|until| *until > now)
}

/// Atomically check-and-reserve the per-target Caprese cooldown under a single DashMap shard lock.
/// Returns `true` if the cooldown was acquired, or `false` if the target is still cooling down.
pub(super) fn try_claim_target_caprese_cooldown(
    state: &AppState,
    scope_bucket: u64,
    target_id: u64,
) -> bool {
    let now = Instant::now();
    if state.caprese_target_cooldowns.len() > 1000 {
        state
            .caprese_target_cooldowns
            .retain(|_, until| *until > now);
    }
    let next_until = now + Duration::from_secs(CAPRESE_TARGET_COOLDOWN_SECS);
    match state
        .caprese_target_cooldowns
        .entry((scope_bucket, target_id))
    {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            if *occ.get() > now {
                false
            } else {
                *occ.get_mut() = next_until;
                true
            }
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert(next_until);
            true
        }
    }
}

fn build_mozzarella_stage_card<'a>(
    base_text: &str,
    mozz_chef_name: &str,
    target_name: &str,
    tb_button: Option<CreateButton<'a>>,
    wipe_btn_id: Option<&str>,
    basil_btn_id: &str,
) -> Vec<CreateComponent<'a>> {
    let mut btns = Vec::new();
    if let Some(tb) = tb_button {
        btns.push(tb);
    }
    if let Some(wid) = wipe_btn_id {
        btns.push(
            CreateButton::new(wid.to_string())
                .label("Wipe Clean!")
                .emoji(unicode_emoji("🧼"))
                .style(ButtonStyle::Secondary),
        );
    }
    btns.push(
        CreateButton::new(basil_btn_id.to_string())
            .label("Finish with Basil!")
            .emoji(unicode_emoji("🌿"))
            .style(ButtonStyle::Success),
    );
    action_card(
        Color::GOLD,
        format!(
            "{base_text}\n\n🧀 **{mozz_chef_name}** dropped Fresh Mozzarella on **{target_name}**! Another chef can tap **🌿 Finish with Basil!** to plate a 5-Star Caprese!"
        ),
        Some("20s left to finish the Caprese (needs a second chef to add Basil)!"),
        btns,
    )
}

fn build_caprese_plated_card<'a>(
    base_text: &str,
    chef_names: &[String],
    target_name: &str,
    res: &CapreseComboResult,
) -> Vec<CreateComponent<'a>> {
    let chefs_joined = chef_names.join(" + ");
    action_card(
        Color::from_rgb(34, 197, 94),
        format!(
            "{base_text}\n\n\
             ### 🥗 5-STAR CAPRESE PLATED!!\n\
             **{chefs_joined}** turned **{target_name}** into a gourmet Caprese salad!\n\
             💰 **Chefs ({chefs_joined}):** **+{} coins** & **+1 Caprese Plated** each · **{target_name}:** **+{} coins** *(for being delicious!)*\n\
             🧼 **{target_name}**'s tomato splat was wiped clean!",
            res.chef_coins_each, res.salad_coins
        ),
        None,
        vec![],
    )
}

pub(super) enum CapreseClickOutcome {
    /// Handled (either rejected ephemerally or moved to Mozzarella stage); keep listening.
    Handled { extend_deadline: bool },
    /// Caprese salad completed and settled! End the post-throw loop cleanly.
    Plated,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_caprese_combo_click(
    ctx: BotContext<'_>,
    gid: u64,
    scope_key: &str,
    comp: ComponentInteraction,
    msg: &mut Message,
    attacker: &(UserId, String),
    defender: &(UserId, String),
    base_text: &str,
    tb_id: Option<&str>,
    wipe_id: Option<&str>,
    caprese_ids: Option<(&str, &str)>,
    mozz_chef: &mut Option<(UserId, String)>,
) -> Result<CapreseClickOutcome, Box<ComponentInteraction>> {
    let cid = comp.data.custom_id.as_str();
    let is_wipe = wipe_id == Some(cid);
    let (is_mozz, is_basil, basil_id_opt) = match caprese_ids {
        Some((m, b)) => (m == cid, b == cid, Some(b)),
        None => (false, false, None),
    };
    if !is_wipe && !is_mozz && !is_basil {
        return Err(Box::new(comp));
    }

    let state = ctx.data();
    let pool = &state.pool;
    let scope_bucket = tomato_runtime_scope_bucket_from_key(scope_key, gid);

    if state
        .is_privacy_restricted(gid, comp.user.id.get(), "game_participation")
        .await
    {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to join!"
                .to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }
    if state
        .is_privacy_restricted(gid, defender.0.get(), "game_participation")
        .await
        || db::tomato::get_stats(pool, scope_key, defender.0.get())
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out)
    {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            format!(
                "🛡️ **{}** is not currently participating in the Tomato Game.",
                defender.1
            ),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }

    if is_wipe {
        if comp.user.id == defender.0 {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You can't wipe yourself off! Ask a friend to wipe you with `/basil`, or tap Throw Back!"
                    .to_string(),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        if db::tomato::get_stats(pool, scope_key, comp.user.id.get())
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out)
        {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You're opted out of the Tomato Game. Run `/tomato-optout` to jump in!".to_string(),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        let helper_name = comp
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .unwrap_or_else(|| comp.user.display_name())
            .to_string();
        match db::tomato::record_basil_garnish(
            pool,
            scope_key,
            gid,
            comp.user.id.get(),
            defender.0.get(),
            Utc::now(),
        )
        .await
        {
            Ok(BasilGarnishResult::NoBasil) => {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You need **🌿 Fresh Basil** to wipe them clean! Claim `/daily` (1 free sprig every day) or visit `/tomato-shop`."
                        .to_string(),
                );
                return Ok(CapreseClickOutcome::Handled {
                    extend_deadline: false,
                });
            }
            Ok(BasilGarnishResult::Garnished {
                target_buff_charges,
                buff_capped,
                target_coins_added,
                sender_coins_added,
                wiped_splat,
                ..
            }) => {
                // Keep the 30s anti-dogpile `tomato_target_cooldowns` shield intact (`GAME-06`).
                let hero_tag = if wiped_splat {
                    " *(incl. +5c cleanup hero bonus!)*"
                } else {
                    ""
                };
                let buff_line = if buff_capped {
                    format!(
                        "✨ **{}**'s Fresh Basil Buff is full (**{target_buff_charges}/{BASIL_BUFF_MAX_CHARGES}**)",
                        defender.1
                    )
                } else {
                    format!(
                        "✨ **{}** gained **🌿 Fresh Basil Buff ({target_buff_charges}/{BASIL_BUFF_MAX_CHARGES})** *(+{BASIL_BUFF_BONUS_COINS}c on next hit, dodge, or `/caprese`)*",
                        defender.1
                    )
                };
                let cleaned_card = action_card(
                    Color::from_rgb(34, 197, 94),
                    format!(
                        "{base_text}\n\n\
                         ### 🧼 SPLATTED WIPED CLEAN!\n\
                         **{helper_name}** rushed in with **🌿 Fresh Basil** and wiped **{}** spotless!\n\
                         💰 **{}** earned **+{target_coins_added} coins** · **{helper_name}** earned **+{sender_coins_added} coins**{hero_tag}\n\
                         {buff_line}",
                        defender.1, defender.1
                    ),
                    None,
                    vec![],
                );
                update_or_edit_v2(
                    ctx.http(),
                    &comp,
                    msg,
                    cleaned_card,
                    CreateAllowedMentions::new(),
                )
                .await;
                clear_splatted_role_or_queue_retry(
                    ctx.http(),
                    ctx.cache(),
                    &state,
                    serenity::GuildId::new(gid),
                    defender.0,
                )
                .await;
                return Ok(CapreseClickOutcome::Plated);
            }
            Err(_) => {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't wipe that splat right now. Try `/basil` in a moment!".to_string(),
                );
                return Ok(CapreseClickOutcome::Handled {
                    extend_deadline: false,
                });
            }
        }
    }

    let Some(basil_id) = basil_id_opt else {
        return Err(Box::new(comp));
    };

    if is_mozz {
        if mozz_chef.is_some() {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Mozzarella is already on there! Another chef can tap Finish with Basil!"
                    .to_string(),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        if is_target_on_caprese_cooldown(&state, scope_bucket, defender.0.get()) {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                format!(
                    "**{}** was just turned into a Caprese! Give them a few minutes before plating again.",
                    defender.1
                ),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        if comp.user.id == defender.0 {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You can't season yourself! Tap Throw Back! instead.".to_string(),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        if db::tomato::get_stats(pool, scope_key, comp.user.id.get())
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out)
        {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You're opted out of the Tomato Game. Run `/tomato-optout` to jump in!".to_string(),
            );
            return Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            });
        }
        let chef_name = comp
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .unwrap_or_else(|| comp.user.display_name())
            .to_string();
        *mozz_chef = Some((comp.user.id, chef_name.clone()));
        let tb_btn = tb_id.map(|id| {
            CreateButton::new(id.to_string())
                .label("Throw Back!")
                .emoji(unicode_emoji("🍅"))
                .style(ButtonStyle::Danger)
        });
        let stage_card = build_mozzarella_stage_card(
            base_text,
            &chef_name,
            &defender.1,
            tb_btn,
            wipe_id,
            basil_id,
        );
        update_or_edit_v2(
            ctx.http(),
            &comp,
            msg,
            stage_card,
            CreateAllowedMentions::new(),
        )
        .await;
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: true,
        });
    }

    // Otherwise: `is_basil`
    let Some((mozz_uid, mozz_name)) = mozz_chef.as_ref() else {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "Add Mozzarella first before garnishing with Basil!".to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    };
    if comp.user.id == defender.0 {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "You're the salad! Let someone else garnish you, or tap Throw Back!".to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }
    if comp.user.id == *mozz_uid {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "A second chef needs to add the Basil to finish the team Caprese!".to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }
    if db::tomato::get_stats(pool, scope_key, comp.user.id.get())
        .await
        .ok()
        .flatten()
        .is_some_and(|s| s.opted_out)
    {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "You're opted out of the Tomato Game. Run `/tomato-optout` to jump in!".to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }

    if !try_claim_target_caprese_cooldown(&state, scope_bucket, defender.0.get()) {
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            format!(
                "**{}** was just turned into a Caprese! Give them a few minutes before plating again.",
                defender.1
            ),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }

    let basil_name = comp
        .member
        .as_ref()
        .and_then(|m| m.nick.as_deref())
        .unwrap_or_else(|| comp.user.display_name())
        .to_string();

    // Re-check all Caprese participants' opt-out & GDPR restriction states right before DB
    // settlement so no mid-window opt-out is credited coins or stats.
    let mut chef_ids = Vec::new();
    let mut chef_names = Vec::new();
    for (uid, name) in [
        (attacker.0.get(), attacker.1.as_str()),
        (mozz_uid.get(), mozz_name.as_str()),
        (comp.user.id.get(), basil_name.as_str()),
    ] {
        if uid == defender.0.get() || chef_ids.contains(&uid) {
            continue;
        }
        if state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await
        {
            continue;
        }
        let opted_out = match db::tomato::get_stats(pool, scope_key, uid).await {
            Ok(opt) => opt.is_some_and(|s| s.opted_out),
            Err(_) => true,
        };
        if opted_out {
            continue;
        }
        chef_ids.push(uid);
        chef_names.push(name.to_string());
    }
    if chef_ids.is_empty() {
        state
            .caprese_target_cooldowns
            .remove(&(scope_bucket, defender.0.get()));
        spawn_ephemeral_notice(
            ctx.serenity_context().http.clone(),
            comp,
            "Couldn't plate that Caprese because the participating chefs opted out.".to_string(),
        );
        return Ok(CapreseClickOutcome::Handled {
            extend_deadline: false,
        });
    }

    match db::tomato::record_caprese_combo(pool, scope_key, gid, &chef_ids, defender.0.get()).await
    {
        Ok(res) => {
            let plated = build_caprese_plated_card(base_text, &chef_names, &defender.1, &res);
            update_or_edit_v2(ctx.http(), &comp, msg, plated, CreateAllowedMentions::new()).await;
            clear_splatted_role_or_queue_retry(
                ctx.http(),
                ctx.cache(),
                &state,
                serenity::GuildId::new(gid),
                defender.0,
            )
            .await;
            let http = ctx.serenity_context().http.clone();
            let st = state.clone();
            let ch_id = ctx.channel_id();
            let actor_uid = comp.user.id.get();
            tokio::spawn(async move {
                if let Some(banner) = crate::bot::goose::maybe_trigger_natural_spawn(
                    &http,
                    &st,
                    gid,
                    ch_id.get(),
                    actor_uid,
                    crate::db::goose::GooseSpawnSource::Caprese,
                )
                .await
                    && banner.channel_id != ch_id.get()
                {
                    let _ = ch_id
                        .send_message(
                            &http,
                            serenity::CreateMessage::new()
                                .content(banner.chat_shoutout(ch_id.get()))
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                }
            });
            Ok(CapreseClickOutcome::Plated)
        }
        Err(_) => {
            state
                .caprese_target_cooldowns
                .remove(&(scope_bucket, defender.0.get()));
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Couldn't plate that Caprese right now. Try again in a moment!".to_string(),
            );
            Ok(CapreseClickOutcome::Handled {
                extend_deadline: false,
            })
        }
    }
}
