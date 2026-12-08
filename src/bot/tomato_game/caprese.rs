use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent,
};

use crate::bot::busy::{ChannelBusyLevel, channel_busy_level};
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, send_v2_deferred, text, unicode_emoji,
};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::cards::{edit_v2_message, update_or_edit_v2};
use super::throw::spawn_ephemeral_notice;
use super::{
    UserSetGuard, ensure_configured_guild, ensure_game_channel_allowed,
    reject_with_cooldown_refund, roll_range, tomato_runtime_scope_bucket,
};

const RUSH_DURATION_SECS: u64 = 45;
const RUSH_CHANNEL_COOLDOWN_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ingredient {
    Tomato,
    Mozzarella,
    Basil,
    Balsamic,
}

impl Ingredient {
    fn label(self) -> &'static str {
        match self {
            Self::Tomato => "Tomato",
            Self::Mozzarella => "Mozzarella",
            Self::Basil => "Basil",
            Self::Balsamic => "Balsamic",
        }
    }

    fn emoji(self) -> &'static str {
        match self {
            Self::Tomato => "🍅",
            Self::Mozzarella => "🧀",
            Self::Basil => "🌿",
            Self::Balsamic => "🍶",
        }
    }
}

struct CapreseRecipe {
    name: &'static str,
    steps: [Ingredient; 4],
}

const RECIPES: &[CapreseRecipe] = &[
    CapreseRecipe {
        name: "Classic Caprese",
        steps: [
            Ingredient::Tomato,
            Ingredient::Mozzarella,
            Ingredient::Basil,
            Ingredient::Balsamic,
        ],
    },
    CapreseRecipe {
        name: "Herb-First Caprese",
        steps: [
            Ingredient::Basil,
            Ingredient::Tomato,
            Ingredient::Mozzarella,
            Ingredient::Balsamic,
        ],
    },
    CapreseRecipe {
        name: "Cheesy Stack",
        steps: [
            Ingredient::Mozzarella,
            Ingredient::Tomato,
            Ingredient::Basil,
            Ingredient::Balsamic,
        ],
    },
    CapreseRecipe {
        name: "Glazed Carpaccio",
        steps: [
            Ingredient::Tomato,
            Ingredient::Basil,
            Ingredient::Mozzarella,
            Ingredient::Balsamic,
        ],
    },
    CapreseRecipe {
        name: "Burrata Special",
        steps: [
            Ingredient::Mozzarella,
            Ingredient::Basil,
            Ingredient::Tomato,
            Ingredient::Balsamic,
        ],
    },
];

fn pick_next_recipe_idx(prev: Option<usize>) -> usize {
    let mut idx = roll_range(0, (RECIPES.len() - 1) as i64) as usize;
    if prev == Some(idx) {
        idx = (idx + 1) % RECIPES.len();
    }
    idx
}

struct RushButtonIds {
    tomato: String,
    mozz: String,
    basil: String,
    balsamic: String,
}

fn render_rush_card<'a>(
    recipe_idx: usize,
    step_idx: usize,
    plates: i64,
    chef_count: usize,
    end_unix: i64,
    banner: Option<&str>,
    ids: &RushButtonIds,
) -> Vec<CreateComponent<'a>> {
    let recipe = &RECIPES[recipe_idx];
    let steps_str = recipe
        .steps
        .iter()
        .enumerate()
        .map(|(i, ing)| {
            if i < step_idx {
                format!("✅ {} {}", ing.emoji(), ing.label())
            } else if i == step_idx {
                format!("👉 **{} {}**", ing.emoji(), ing.label())
            } else {
                format!("⬜ {} {}", ing.emoji(), ing.label())
            }
        })
        .collect::<Vec<_>>()
        .join("  →  ");

    let mut header = format!(
        "## 👨‍🍳 Caprese Kitchen Rush!\n\
         ⏱️ Ends <t:{end_unix}:R> · 🥗 **Plates Served:** **{plates}** · 👥 **Chefs:** **{chef_count}**"
    );
    if let Some(note) = banner {
        header.push_str(&format!("\n> {note}"));
    }

    vec![container(
        Color::from_rgb(34, 197, 94),
        vec![
            text(header),
            divider(),
            text(format!(
                "### Order #{}: {}\n{steps_str}",
                plates + 1,
                recipe.name
            )),
            divider(),
            button_row(vec![
                CreateButton::new(ids.tomato.clone())
                    .label("Tomato")
                    .emoji(unicode_emoji("🍅"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(ids.mozz.clone())
                    .label("Mozzarella")
                    .emoji(unicode_emoji("🧀"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(ids.basil.clone())
                    .label("Basil")
                    .emoji(unicode_emoji("🌿"))
                    .style(ButtonStyle::Secondary),
                CreateButton::new(ids.balsamic.clone())
                    .label("Balsamic")
                    .emoji(unicode_emoji("🍶"))
                    .style(ButtonStyle::Secondary),
            ]),
            text(
                "-# Tap the next highlighted ingredient in order! Team up with 2+ chefs for a +10 coin teamwork bonus.",
            ),
        ],
    )]
}

/// Start a 45-second co-op Caprese Kitchen Rush in this channel for Tomato Coins & Fresh Basil!
#[poise::command(slash_command, guild_only, user_cooldown = 180)]
pub async fn caprese(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    let state = ctx.data();
    let pool = &state.pool;

    if state
        .is_privacy_restricted(gid, ctx.author().id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to play again.",
        )
        .await;
    }

    let gcfg = state.guild_config(gid).await;
    if !ensure_game_channel_allowed(ctx, gid, &gcfg).await? {
        return Ok(());
    }
    let scope_key = gcfg.tomato_scope_key.as_str();

    if db::tomato::get_stats(pool, scope_key, ctx.author().id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` to pick Full Game or Cozy Basil-Only mode!",
        )
        .await;
    }

    if channel_busy_level(
        &state,
        ctx.cache(),
        serenity::GuildId::new(gid),
        ctx.channel_id(),
    )
    .await
        == ChannelBusyLevel::VeryBusy
    {
        return reject_with_cooldown_refund(
            ctx,
            "🍳 This channel is hopping right now! Try starting a `/caprese` Kitchen Rush once chat settles down, or hop into a quieter channel.",
        )
        .await;
    }

    // Scope active lock and cooldown across the guild or shared Community Network economy (`GAME-07`)
    // so hopping channels, threads, or linked servers cannot bypass the active lock or 120s cooldown.
    let scope_id = tomato_runtime_scope_bucket(&gcfg);
    let now_inst = Instant::now();
    let remaining_cd = state
        .caprese_channel_cooldowns
        .get(&scope_id)
        .and_then(|until| {
            (*until > now_inst).then(|| until.duration_since(now_inst).as_secs().max(1))
        });
    if let Some(rem) = remaining_cd {
        let ready_unix = (Utc::now() + chrono::Duration::seconds(rem as i64)).timestamp();
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🍳 The kitchen is resetting! You can start another Caprese Rush <t:{ready_unix}:R>."
            ),
        )
        .await;
    }

    let Some(_rush_guard) = UserSetGuard::try_acquire_one(&state.caprese_active_channels, scope_id)
    else {
        return reject_with_cooldown_refund(
            ctx,
            "👨‍🍳 There's already a Caprese Kitchen Rush running in the server! Jump in and help plate orders!",
        )
        .await;
    };

    let inv_id = ctx.id();
    let ids = RushButtonIds {
        tomato: format!("cap_rush_tom_{inv_id}"),
        mozz: format!("cap_rush_moz_{inv_id}"),
        basil: format!("cap_rush_bas_{inv_id}"),
        balsamic: format!("cap_rush_bal_{inv_id}"),
    };
    let all_ids = [
        ids.tomato.clone(),
        ids.mozz.clone(),
        ids.basil.clone(),
        ids.balsamic.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| all_ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(RUSH_DURATION_SECS + 5))
        .stream();

    let mut recipe_idx = pick_next_recipe_idx(None);
    let mut step_idx = 0usize;
    let mut plates = 0i64;

    let end_unix =
        (Utc::now() + chrono::Duration::seconds(RUSH_DURATION_SECS as i64 + 1)).timestamp();
    let initial_card = render_rush_card(recipe_idx, step_idx, plates, 0, end_unix, None, &ids);

    ctx.defer().await?;
    let mut msg = send_v2_deferred(ctx, initial_card, CreateAllowedMentions::new()).await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(RUSH_DURATION_SECS);
    // Cache only verified opted-in chefs so someone who opts back in mid-rush can join right away.
    let mut verified_chefs: HashSet<u64> = HashSet::new();
    let mut chef_names: HashMap<u64, String> = HashMap::new();
    let mut chef_steps: HashMap<u64, i64> = HashMap::new();
    let mut chef_plates: HashMap<u64, i64> = HashMap::new();
    let mut current_plate_chefs: HashSet<u64> = HashSet::new();
    let mut cancelled = false;

    loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => {
                cancelled = true;
                None
            }
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        let uid = comp.user.id.get();
        if !verified_chefs.contains(&uid) {
            if state
                .is_privacy_restricted(gid, uid, "game_participation")
                .await
            {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to join!"
                        .to_string(),
                );
                continue;
            }
            let opted_out = db::tomato::get_stats(pool, scope_key, uid)
                .await
                .ok()
                .flatten()
                .is_some_and(|s| s.opted_out);
            if opted_out {
                spawn_ephemeral_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You're opted out of the Tomato Game. Run `/tomato-optout` to pick Full Game or Cozy Basil-Only mode!".to_string(),
                );
                continue;
            }
            verified_chefs.insert(uid);
        }

        let cid = comp.data.custom_id.as_str();
        let tapped = if cid == ids.tomato {
            Ingredient::Tomato
        } else if cid == ids.mozz {
            Ingredient::Mozzarella
        } else if cid == ids.basil {
            Ingredient::Basil
        } else {
            Ingredient::Balsamic
        };

        let expected = RECIPES[recipe_idx].steps[step_idx];
        if tapped != expected {
            spawn_ephemeral_notice(
                ctx.serenity_context().http.clone(),
                comp,
                format!(
                    "Oops! Next up on **{}** is {} **{}**!",
                    RECIPES[recipe_idx].name,
                    expected.emoji(),
                    expected.label()
                ),
            );
            continue;
        }

        let chef_name = comp
            .member
            .as_ref()
            .and_then(|m| m.nick.as_deref())
            .unwrap_or_else(|| comp.user.display_name())
            .to_string();
        chef_names.entry(uid).or_insert_with(|| chef_name.clone());
        *chef_steps.entry(uid).or_insert(0) += 1;
        current_plate_chefs.insert(uid);

        step_idx += 1;
        let banner = if step_idx >= 4 {
            plates += 1;
            for helper_id in current_plate_chefs.drain() {
                *chef_plates.entry(helper_id).or_insert(0) += 1;
            }
            let finished = format!(
                "🛎️ **Plate #{plates} served!** (**{chef_name}** finished the {})",
                RECIPES[recipe_idx].name
            );
            recipe_idx = pick_next_recipe_idx(Some(recipe_idx));
            step_idx = 0;
            finished
        } else {
            format!(
                "✅ **{chef_name}** added {} **{}**!",
                tapped.emoji(),
                tapped.label()
            )
        };

        let updated = render_rush_card(
            recipe_idx,
            step_idx,
            plates,
            chef_names.len(),
            end_unix,
            Some(banner.as_str()),
            &ids,
        );
        update_or_edit_v2(
            ctx.http(),
            &comp,
            &mut msg,
            updated,
            CreateAllowedMentions::new(),
        )
        .await;
    }

    if !cancelled {
        let now_done = Instant::now();
        if state.caprese_channel_cooldowns.len() > 500 {
            state
                .caprese_channel_cooldowns
                .retain(|_, until| *until > now_done);
        }
        state.caprese_channel_cooldowns.insert(
            scope_id,
            now_done + Duration::from_secs(RUSH_CHANNEL_COOLDOWN_SECS),
        );
    }

    // Only credit chefs who contributed to at least 1 completed plate (no 1-click freeloading)
    // and who have not opted out / enabled GDPR `game_participation` restriction mid-rush.
    let mut ranked: Vec<(u64, i64, i64)> = Vec::new();
    for (&uid, &p) in &chef_plates {
        if p <= 0 {
            continue;
        }
        if state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await
        {
            continue;
        }
        if db::tomato::get_stats(pool, scope_key, uid)
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out)
        {
            continue;
        }
        let steps = chef_steps.get(&uid).copied().unwrap_or(0);
        ranked.push((uid, steps, p));
    }
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mvp_uid = ranked.first().map(|(uid, _, _)| *uid);
    let participants: Vec<(u64, i64)> = ranked.iter().map(|&(uid, _, p)| (uid, p)).collect();

    let (payouts, settlement_err) = match db::tomato::record_caprese_rush_payouts(
        pool,
        scope_key,
        &participants,
        plates,
        mvp_uid,
    )
    .await
    {
        Ok(p) => (p, false),
        Err(err) => {
            tracing::warn!(error = %err, plates, "Failed to settle Caprese Kitchen Rush payouts");
            (Vec::new(), true)
        }
    };

    let rating = match plates {
        0 => "😅 Kitchen Closed",
        1..=2 => "⭐ Cozy Bistro",
        3..=5 => "🌟 5-Star Trattoria",
        _ => "🏆 Michelin Caprese Legends",
    };
    let plate_word = if plates == 1 { "Plate" } else { "Plates" };
    let body = if settlement_err && plates > 0 {
        format!(
            "⚠️ The kitchen register jammed while tallying rewards for those **{plates} {plate_word}**. Sorry about that!"
        )
    } else if payouts.is_empty() {
        "Nobody finished a plate before the buzzer! Run `/caprese` again whenever the kitchen crew is ready.".to_string()
    } else {
        let lines = payouts
            .iter()
            .map(|p| {
                let name = chef_names
                    .get(&p.user_id)
                    .map(String::as_str)
                    .unwrap_or("Chef");
                let steps = chef_steps.get(&p.user_id).copied().unwrap_or(0);
                let step_word = if steps == 1 { "step" } else { "steps" };
                let mut tags = Vec::new();
                if p.teamwork_coins > 0 {
                    tags.push(format!("👥 +{} teamwork", p.teamwork_coins));
                }
                if p.basil_bonus_coins > 0 {
                    tags.push(format!("🌿 +{} Basil Buff", p.basil_bonus_coins));
                }
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" *({})*", tags.join(" · "))
                };
                let mvp_str = if p.got_mvp_basil {
                    " + 🌿 **1× Fresh Basil (MVP!)**"
                } else {
                    ""
                };
                format!(
                    "• **{name}** ({steps} {step_word}) · 💰 **+{} coins**{tag_str} · 🥗 **+{} plated**{mvp_str}",
                    p.total_coins, p.plates_credited
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 2_800)
    };

    let team_note = if payouts.len() >= 2 {
        " · 👥 **Teamwork Bonus Active!**"
    } else {
        ""
    };
    let summary_card = vec![container(
        if plates > 0 {
            Color::GOLD
        } else {
            Color::DARK_GREY
        },
        vec![
            text(format!(
                "## 🥗 Caprese Kitchen Rush Complete!\n**{rating}** · **{plates} {plate_word} Served**{team_note}"
            )),
            divider(),
            text(body),
            text(
                "-# Kitchen resets in 2 minutes · Check `/tomatoleaderboard caprese` to see top chefs!",
            ),
        ],
    )];
    let _ = edit_v2_message(
        ctx.http(),
        &mut msg,
        summary_card,
        CreateAllowedMentions::new(),
    )
    .await;
    if plates > 0
        && !settlement_err
        && let Some(gid) = ctx.guild_id()
    {
        let http = ctx.serenity_context().http.clone();
        let st = ctx.data().clone();
        let ch_id = ctx.channel_id();
        let actor_uid = ctx.author().id.get();
        tokio::spawn(async move {
            if let Some(banner) = crate::bot::goose::maybe_trigger_natural_spawn(
                &http,
                &st,
                gid.get(),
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
    }
    Ok(())
}
