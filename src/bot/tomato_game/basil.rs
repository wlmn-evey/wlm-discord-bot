use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, Member,
};

use crate::bot::busy::{ChannelBusyLevel, channel_busy_level};
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_WIPE_BONUS_COINS, BasilGarnishResult,
    TomatoPlayMode,
};
use crate::serde_snowflake::truncate_chars;

use super::splatted::{clear_splatted_across_tomato_network, clear_splatted_role_or_queue_retry};
use super::{
    ensure_configured_guild, reject_with_cooldown_refund, target_can_view_current_channel,
};

const MODE_PICKER_IDLE_SECS: u64 = 120;

fn escape_basil_note_markdown(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '*' | '_' | '`' | '~' | '|' | '>' | '[' | ']' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum PlayModeChoice {
    #[name = "🍅 Full Tomato Game (splats, duels, basil & caprese)"]
    Full,
    #[name = "🌿 Basil Only (cozy mode: no splats/duels, yes basil, caprese & gifts)"]
    BasilOnly,
    #[name = "🛡️ Opted Out (completely paused)"]
    OptedOut,
}

impl From<PlayModeChoice> for TomatoPlayMode {
    fn from(choice: PlayModeChoice) -> Self {
        match choice {
            PlayModeChoice::Full => Self::Full,
            PlayModeChoice::BasilOnly => Self::BasilOnly,
            PlayModeChoice::OptedOut => Self::OptedOut,
        }
    }
}

/// Garnish a friend with Fresh Basil to share coins, clear splats, and grant a bonus buff
#[poise::command(slash_command, guild_only, user_cooldown = 10)]
pub async fn basil(
    ctx: BotContext<'_>,
    #[description = "Who do you want to garnish with Fresh Basil?"] target: Member,
    #[description = "Optional wholesome note to include (up to 120 characters)"]
    #[max_length = 120]
    note: Option<String>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    let sender = ctx.author();
    if target.user.id == sender.id {
        return reject_with_cooldown_refund(
            ctx,
            "You can't garnish yourself! Share your Fresh Basil with a friend instead.",
        )
        .await;
    }
    if target.user.bot() {
        return reject_with_cooldown_refund(
            ctx,
            "Bots don't need seasoning! Pick a member to garnish instead.",
        )
        .await;
    }

    let state = ctx.data();
    let pool = &state.pool;
    if state
        .is_privacy_restricted(gid, sender.id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to play again.",
        )
        .await;
    }
    if state
        .is_privacy_restricted(gid, target.user.id.get(), "game_participation")
        .await
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** is not participating in the Tomato Game.",
                target.display_name()
            ),
        )
        .await;
    }
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    if db::tomato::get_stats(pool, scope_key, sender.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        return reject_with_cooldown_refund(
            ctx,
            "You're opted out of the Tomato Game. Run `/tomato-optout` to pick Full Game or Cozy Basil-Only mode!",
        )
        .await;
    }
    if db::tomato::get_stats(pool, scope_key, target.user.id.get())
        .await?
        .is_some_and(|s| s.opted_out)
    {
        return reject_with_cooldown_refund(
            ctx,
            format!(
                "🛡️ **{}** has opted out of the Tomato Game.",
                target.display_name()
            ),
        )
        .await;
    }
    if db::tomato::get_item_quantity(
        pool,
        scope_key,
        sender.id.get(),
        db::tomato::ITEM_FRESH_BASIL,
    )
    .await?
        <= 0
    {
        return reject_with_cooldown_refund(
            ctx,
            "You don't have any **🌿 Fresh Basil** right now! Claim `/daily` for a free sprig every day, or grab a 3-Pack in `/tomato-shop`.",
        )
        .await;
    }

    // Defer BEFORE mutating DB so slow DB/Discord latency never drops an acknowledged garnish.
    ctx.defer().await?;

    match db::tomato::record_basil_garnish(
        pool,
        scope_key,
        gid,
        sender.id.get(),
        target.user.id.get(),
        Utc::now(),
    )
    .await?
    {
        BasilGarnishResult::NoBasil => {
            super::refund_user_cooldown(ctx);
            let card = vec![container(
                Color::DARK_GREY,
                vec![text(
                    "You don't have any **🌿 Fresh Basil** right now! Claim `/daily` for a free sprig every day, or grab a 3-Pack in `/tomato-shop`.",
                )],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
            return Ok(());
        }
        BasilGarnishResult::Garnished {
            sender_remaining,
            target_buff_charges,
            buff_capped,
            target_coins_added,
            sender_coins_added,
            wiped_splat,
            had_splat_record,
        } => {
            let cleared_cd = state
                .tomato_target_cooldowns
                .remove(&(gid, target.user.id.get()))
                .is_some();
            let sender_name = invoker_display_name(ctx).await;
            let target_name = target.display_name().to_string();

            let cleaned_note = note
                .as_deref()
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty())
                .map(|s| escape_basil_note_markdown(&truncate_chars(&s, 120)));

            let busy_level = match ctx.guild_id() {
                Some(gid) => channel_busy_level(&state, ctx.cache(), gid, ctx.channel_id()).await,
                None => ChannelBusyLevel::Quiet,
            };
            let sprig_word = if sender_remaining == 1 {
                "sprig"
            } else {
                "sprigs"
            };
            let card = if busy_level == ChannelBusyLevel::Quiet {
                let header = if wiped_splat {
                    format!(
                        "### 🧼 SPLATTED WIPED CLEAN!\n**{sender_name}** rushed in with **🌿 Fresh Basil** and wiped the tomato sauce right off <@{}>!",
                        target.user.id.get()
                    )
                } else {
                    format!(
                        "### 🌿 Fresh Basil Garnish!\n**{sender_name}** tossed a fresh sprig of basil to <@{}>!",
                        target.user.id.get()
                    )
                };
                let mut lines = vec![header];
                if let Some(msg) = cleaned_note {
                    lines.push(format!("> *\"{msg}\"*"));
                }
                let hero_note = if wiped_splat {
                    format!(" *(incl. +{BASIL_WIPE_BONUS_COINS}c cleanup hero bonus!)*")
                } else {
                    String::new()
                };
                lines.push(format!(
                    "💰 **{target_name}** earned **+{target_coins_added} coins** · **{sender_name}** earned **+{sender_coins_added} coins**{hero_note}"
                ));
                if buff_capped {
                    lines.push(format!(
                        "✨ **{target_name}**'s Fresh Basil Buff is already full (**{target_buff_charges}/{BASIL_BUFF_MAX_CHARGES}**)"
                    ));
                } else {
                    lines.push(format!(
                        "✨ **{target_name}** gained **🌿 Fresh Basil Buff ({target_buff_charges}/{BASIL_BUFF_MAX_CHARGES})** *(+{BASIL_BUFF_BONUS_COINS} bonus coins on their next hit, dodge, or `/caprese` rush!)*"
                    ));
                }
                if !wiped_splat && cleared_cd {
                    lines.push(format!(
                        "🧼 **{target_name}**'s tomato splat was wiped clean!"
                    ));
                }
                vec![container(
                    Color::from_rgb(34, 197, 94),
                    vec![
                        text(lines.join("\n")),
                        text(format!(
                            "-# {sender_name} has {sender_remaining} Fresh Basil {sprig_word} left · Claim /daily for a free sprig every day."
                        )),
                    ],
                )]
            } else {
                let lead = if wiped_splat {
                    format!(
                        "🧼 **{sender_name}** wiped the tomato splat off <@{}> with **🌿 Fresh Basil**! (+{target_coins_added}c / +{sender_coins_added}c · ✨ Buff {target_buff_charges}/{BASIL_BUFF_MAX_CHARGES})",
                        target.user.id.get()
                    )
                } else {
                    format!(
                        "🌿 **{sender_name}** garnished <@{}> with **Fresh Basil**! (+{target_coins_added}c / +{sender_coins_added}c · ✨ Buff {target_buff_charges}/{BASIL_BUFF_MAX_CHARGES})",
                        target.user.id.get()
                    )
                };
                let body = match cleaned_note {
                    Some(msg) => format!("{lead}\n> *\"{msg}\"*"),
                    None => lead,
                };
                vec![container(Color::from_rgb(34, 197, 94), vec![text(body)])]
            };
            let allowed_mentions =
                if target_can_view_current_channel(ctx, serenity::GuildId::new(gid), &target) {
                    CreateAllowedMentions::new().users(vec![target.user.id])
                } else {
                    CreateAllowedMentions::new()
                };
            let send_res = send_v2_deferred(ctx, card, allowed_mentions).await;
            // Always reconcile the Splatted role even if replying to the interaction failed.
            if had_splat_record && let Some(gid) = ctx.guild_id() {
                clear_splatted_role_or_queue_retry(
                    ctx.http(),
                    ctx.cache(),
                    &state,
                    gid,
                    target.user.id,
                )
                .await;
            }
            send_res?;
            if let Some(gid) = ctx.guild_id() {
                let http = ctx.serenity_context().http.clone();
                let st = state.clone();
                let ch_id = ctx.channel_id();
                let actor_uid = sender.id.get();
                tokio::spawn(async move {
                    if let Some(banner) = crate::bot::goose::maybe_trigger_natural_spawn(
                        &http,
                        &st,
                        gid.get(),
                        ch_id.get(),
                        actor_uid,
                        crate::db::goose::GooseSpawnSource::Basil,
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
        }
    }

    Ok(())
}

fn mode_description(mode: TomatoPlayMode) -> &'static str {
    match mode {
        TomatoPlayMode::Full => {
            "You're in **🍅 Full Tomato Game** mode! You can throw & dodge tomatoes, duel, share `/basil`, join `/caprese`, and earn chat drops."
        }
        TomatoPlayMode::BasilOnly => {
            "You're in **🌿 Basil Only (Cozy Mode)**! Nobody can splat or duel you, while you can still send & receive `/basil`, join `/caprese` Kitchen Rush, send `/give` gifts, and earn coins & Fresh Basil from chatting."
        }
        TomatoPlayMode::OptedOut => {
            "You're **🛡️ Opted Out**. Nobody can toss tomatoes, send basil, gift items, or duel you, and chat drops are paused."
        }
    }
}

fn render_play_mode_card<'a>(
    mode: TomatoPlayMode,
    privacy_game_opted_out: bool,
    banner: Option<&str>,
    ids: Option<(&str, &str, &str)>,
) -> Vec<CreateComponent<'a>> {
    let accent = match mode {
        TomatoPlayMode::Full => Color::RED,
        TomatoPlayMode::BasilOnly => Color::from_rgb(34, 197, 94),
        TomatoPlayMode::OptedOut => Color::DARK_GREY,
    };
    let mut header = format!(
        "## 🍅 Tomato Game Mode\n**Current setting:** {}",
        mode.label()
    );
    if privacy_game_opted_out {
        header.push_str(
            "\n> ⚠️ **Privacy Opt-Out Active:** You have opted out of `game_participation` via `/privacy opt-out`. Game commands & chat drops remain paused until you run `/privacy opt-in`.",
        );
    }
    if let Some(note) = banner {
        header.push_str(&format!("\n> {note}"));
    }
    let mut children = vec![
        text(header),
        divider(),
        text(format!(
            "{}\n\n\
             • **🍅 Full Game:** Tomatoes, dodges, duels, `/basil`, `/caprese`, and drops\n\
             • **🌿 Basil Only (Cozy):** No splats or duels · Yes `/basil`, `/caprese`, `/give`, and cozy drops\n\
             • **🛡️ Opted Out:** Everything completely paused",
            mode_description(mode)
        )),
    ];

    if let Some((full_id, basil_id, out_id)) = ids {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new(full_id.to_string())
                .label("Full Game")
                .emoji(unicode_emoji("🍅"))
                .style(if mode == TomatoPlayMode::Full {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(mode == TomatoPlayMode::Full),
            CreateButton::new(basil_id.to_string())
                .label("Basil Only (Cozy)")
                .emoji(unicode_emoji("🌿"))
                .style(if mode == TomatoPlayMode::BasilOnly {
                    ButtonStyle::Success
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(mode == TomatoPlayMode::BasilOnly),
            CreateButton::new(out_id.to_string())
                .label("Opt Out")
                .emoji(unicode_emoji("🛡️"))
                .style(if mode == TomatoPlayMode::OptedOut {
                    ButtonStyle::Danger
                } else {
                    ButtonStyle::Secondary
                })
                .disabled(mode == TomatoPlayMode::OptedOut),
        ]));
        children.push(text(
            "-# Buttons expire after 2m · Switch anytime with `/tomato-optout`.",
        ));
    } else {
        children.push(text("-# Run `/tomato-optout` anytime to change your mode."));
    }

    vec![container(accent, children)]
}

/// Choose your Tomato Game mode: Full Game, Cozy Basil-Only, or Opted Out
#[poise::command(slash_command, guild_only, rename = "tomato-optout")]
pub async fn tomato_optout(
    ctx: BotContext<'_>,
    #[description = "Pick a play mode right away (or leave blank to choose with buttons)"]
    mode: Option<PlayModeChoice>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    let uid = ctx.author().id.get();
    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();

    let privacy_opted_out = state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await;

    if let Some(choice) = mode {
        let updated =
            db::tomato::set_play_mode(&state.pool, scope_key, gid, uid, choice.into()).await?;
        let card = render_play_mode_card(
            updated,
            privacy_opted_out,
            Some("✅ Play mode updated!"),
            None,
        );
        let send_res = send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await;
        if updated != TomatoPlayMode::Full {
            clear_splatted_across_tomato_network(
                ctx.http(),
                ctx.cache(),
                &state,
                gid,
                ctx.author().id,
            )
            .await;
        }
        send_res?;
        return Ok(());
    }

    let mut current_mode = db::tomato::get_stats(&state.pool, scope_key, uid)
        .await?
        .map(|s| s.play_mode())
        .unwrap_or(TomatoPlayMode::Full);

    let inv_id = ctx.id();
    let full_id = format!("tmode_full_{inv_id}");
    let basil_id = format!("tmode_basil_{inv_id}");
    let out_id = format!("tmode_out_{inv_id}");

    let card = render_play_mode_card(
        current_mode,
        privacy_opted_out,
        None,
        Some((&full_id, &basil_id, &out_id)),
    );
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let (f_f, b_f, o_f) = (full_id.clone(), basil_id.clone(), out_id.clone());
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == f_f || cid == b_f || cid == o_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(MODE_PICKER_IDLE_SECS);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Run `/tomato-optout` to manage your own play mode!",
            );
            continue;
        }
        let next_mode = if comp.data.custom_id == basil_id {
            TomatoPlayMode::BasilOnly
        } else if comp.data.custom_id == out_id {
            TomatoPlayMode::OptedOut
        } else {
            TomatoPlayMode::Full
        };
        let latest_privacy_opted_out = state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await;
        match db::tomato::set_play_mode(&state.pool, scope_key, gid, uid, next_mode).await {
            Ok(saved) => {
                current_mode = saved;
                let updated = render_play_mode_card(
                    current_mode,
                    latest_privacy_opted_out,
                    Some("✅ Play mode saved!"),
                    Some((&full_id, &basil_id, &out_id)),
                );
                if update_v2_component(
                    ctx.http(),
                    &comp,
                    updated.clone(),
                    CreateAllowedMentions::new(),
                )
                .await
                .is_err()
                {
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
                if saved != TomatoPlayMode::Full {
                    clear_splatted_across_tomato_network(
                        ctx.http(),
                        ctx.cache(),
                        &state,
                        gid,
                        ctx.author().id,
                    )
                    .await;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to save tomato play mode");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't update your play mode right now. Try again in a moment!",
                );
            }
        }
    }

    let final_privacy_opted_out = state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await;
    let final_card = render_play_mode_card(current_mode, final_privacy_opted_out, None, None);
    edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    Ok(())
}
