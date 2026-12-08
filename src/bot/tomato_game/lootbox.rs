use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption,
};

use crate::bot::levels::format_with_commas;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, select_row,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::tomato::{
    DAILY_COOLDOWN_HOURS, GOLDEN_PITY_THRESHOLD, LootboxRollResult, STARTER_COINS,
};

use super::{DODGE_COINS, LOOTBOX_COST, TomatoKind, ensure_configured_guild, roll_unit};

const TOMATO_UI_IDLE_SECS: u64 = 120;

pub(super) fn render_pity_bar(pity: i64) -> String {
    let clamped = pity.clamp(0, GOLDEN_PITY_THRESHOLD) as usize;
    let total = GOLDEN_PITY_THRESHOLD as usize;
    format!("{}{}", "▰".repeat(clamped), "▱".repeat(total - clamped))
}

#[derive(Clone, Copy)]
enum InfoTab {
    Basics,
    Lootboxes,
    Combat,
    BasilCaprese,
}

impl InfoTab {
    fn key(self) -> &'static str {
        match self {
            Self::Basics => "basics",
            Self::Lootboxes => "lootboxes",
            Self::Combat => "combat",
            Self::BasilCaprese => "basil_caprese",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "lootboxes" => Self::Lootboxes,
            "combat" => Self::Combat,
            "basil_caprese" => Self::BasilCaprese,
            _ => Self::Basics,
        }
    }
}

fn render_tomato_info_card<'a>(
    tab: InfoTab,
    starter_claimed: bool,
    controls: Option<(&str, &str)>,
) -> Vec<CreateComponent<'a>> {
    let (accent, section_title, body) = match tab {
        InfoTab::Basics => (
            Color::RED,
            "Getting Started & Who Gets Points",
            format!(
                "• **Who gets coins on a throw?** The **thrower** earns coins when a tomato lands (15–75c + hot-hand streak bonus). The **target** earns **+{DODGE_COINS}c** when they dodge, or **keeps the tomato** (0c) on a Perfect Catch!\n\
                 • `/claim`: Free starter pack (**5 Regular Tomatoes + 2 Fresh Basil + {STARTER_COINS} coins**)\n\
                 • `/daily`: **75–125 coins** + **1× Fresh Basil** every {DAILY_COOLDOWN_HOURS}h + **+10/day streak bonus** (up to +100, 48h grace) & a **free bonus box every 7 days!**\n\
                 • Chatting (5+ words, 45s cooldown) drops **15–35 coins**, Fresh Basil, or a free lootbox every 15–30 messages.\n\
                 • Check `/inventory`, `/balance`, `/tomatostats`, `/give`, `/tomatoleaderboard`, or `/tomato-optout` anytime."
            ),
        ),
        InfoTab::Lootboxes => (
            Color::GOLD,
            "Lootboxes & Rarity Odds",
            format!(
                "Open boxes with `/lootbox` (**{LOOTBOX_COST} coins** each, Golden guaranteed every **{GOLDEN_PITY_THRESHOLD}** boxes!):\n\
                 • **55%** 🍅 Regular Tomato (8s dodge · +15c to thrower on hit)\n\
                 • **22%** 🤢 Rotten Tomato (5s dodge · 10% backfire · +25c to thrower on hit)\n\
                 • **11%** 🌶️ Spicy Tomato (4s dodge · +35c to thrower on hit)\n\
                 • **7%** 🎲 Mystery Tomato (7s dodge · 5 chaotic wildcard outcomes!)\n\
                 • **5%** ✨ Golden Tomato (8s dodge · +75c to thrower on hit)"
            ),
        ),
        InfoTab::Combat => (
            Color::ORANGE,
            "Reflexes, Streaks, Shop & Duels",
            format!(
                "• **⚡ Perfect Catch (≤1.75s):** Target snatches the tomato out of mid-air and **keeps it** (0 coins, +1 Perfect Catch).\n\
                 • **💨 Dodge:** Target earns **+{DODGE_COINS} coins** (+10c extra with Fresh Basil Buff!) and builds a Dodge Streak.\n\
                 • **🔥 Hot-Hand Streak:** Thrower's 3+ hits in a row earn **+5 to +15 bonus coins**!\n\
                 • **🍅 Throw Back!:** Tap the button after any throw to kick off a live food-fight rally.\n\
                 • **☂️ `/tomato-shop`:** Grab **Tomato Umbrellas** (120c), **Regular 3-Packs** (120c), **Spicy Tomatoes** (85c), **Fresh Basil 3-Packs** (105c), **Mystery Tomatoes** (150c), or **Gift Crates** (150c).\n\
                 • **🎁 `/give`:** Gift Tomato Coins, tomatoes, Fresh Basil, or umbrellas to friends.\n\
                 • **🤠 `/tomato-duel`:** High-Noon quick-draw showdown with optional coin wagers and instant rematches!"
            ),
        ),
        InfoTab::BasilCaprese => (
            Color::from_rgb(34, 197, 94),
            "🌿 Basil Mode, 🍅 Splatted & 🥗 Caprese Modes",
            "• **🍅 Temporary Splatted Role:** Getting hit marks you **🍅 SPLATTED** with a temporary 30-minute role and `/tomatostats` badge. Check `/splatted` anytime to see who needs wiping off!\n\
             • **`/basil @friend` (or tap `🌿 Wipe Clean!` on a splat card):** Toss **🌿 Fresh Basil** to a friend! They get **+10 coins** and a **Fresh Basil Buff** (+10 bonus coins on their next hit, dodge, or `/caprese` rush, up to 3 stacks). You earn **+5 coins** — or **+10 coins** (+5c cleanup hero bonus!) if you wipe off someone who is **🍅 SPLATTED**!\n\
             • **🌿 Cozy Basil-Only Mode (`/tomato-optout`):** Don't want to get splatted or dueled? Pick **Basil Only** to stay cozy while still playing `/basil`, `/caprese`, `/give`, and earning chat coins & Fresh Basil!\n\
             • **🥗 Splat-to-Caprese Combo:** After a splat, anyone else can tap **🧀 Add Mozzarella!**, then a second chef taps **🌿 Finish with Basil!** All chefs earn **+25 coins & +1 Caprese Plated**, and the salad target gets **+20 coins** plus their splat wiped clean!\n\
             • **👨‍🍳 `/caprese` Kitchen Rush:** A 45-second co-op channel mini-game! Team up to tap recipe ingredients in order (**🍅 → 🧀 → 🌿 → 🍶**). Each chef earns coins & Caprese Plated for plates they help finish, 2+ chefs get a **+10c teamwork bonus**, and the MVP wins a **🌿 Fresh Basil** when a team serves 3+ plates!"
                .to_string(),
        ),
    };

    let mut children = vec![
        text(
            "## 🍅 Tomato Game Guide\nToss tomatoes, share **🌿 Fresh Basil**, plate **🥗 Caprese** combos & Kitchen Rushes, and face off in **High-Noon Duels**!",
        ),
        divider(),
        text(format!("**{section_title}**\n{body}")),
    ];

    if let Some((select_id, claim_id)) = controls {
        let cur = tab.key();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                select_id.to_string(),
                CreateSelectMenuKind::String {
                    options: vec![
                        CreateSelectMenuOption::new("🌱 Basics & Points", "basics")
                            .default_selection(cur == "basics"),
                        CreateSelectMenuOption::new("🌿 Basil & Caprese Modes", "basil_caprese")
                            .default_selection(cur == "basil_caprese"),
                        CreateSelectMenuOption::new("🎁 Lootboxes & Odds", "lootboxes")
                            .default_selection(cur == "lootboxes"),
                        CreateSelectMenuOption::new("⚡ Reflexes, Shop & Duels", "combat")
                            .default_selection(cur == "combat"),
                    ]
                    .into(),
                },
            )
            .placeholder("Switch guide section..."),
        ));
        if !starter_claimed {
            children.push(button_row(vec![
                CreateButton::new(claim_id.to_string())
                    .label("Claim Free Starter")
                    .emoji(unicode_emoji("🍅"))
                    .style(ButtonStyle::Success),
            ]));
        }
        children.push(text("-# Menu expires after 2m."));
    } else {
        children.push(text("-# Run `/tomato-info` again to browse sections."));
    }

    vec![container(accent, children)]
}

/// See Tomato Game rules, items, streaks, duels, and lootbox odds.
#[poise::command(slash_command, guild_only, rename = "tomato-info")]
pub async fn tomato_info(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let uid = ctx.author().id.get();
    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let mut starter_claimed = db::tomato::get_stats(&state.pool, scope_key, uid)
        .await?
        .is_some_and(|s| s.claimed_starter);
    let mut tab = InfoTab::Basics;

    let inv_id = ctx.id();
    let select_id = format!("tinfo_tab_{inv_id}");
    let claim_id = format!("tinfo_claim_{inv_id}");

    let card = render_tomato_info_card(tab, starter_claimed, Some((&select_id, &claim_id)));
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let (s_f, c_f) = (select_id.clone(), claim_id.clone());
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == s_f || cid == c_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(TOMATO_UI_IDLE_SECS);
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
                "Run `/tomato-info` to open your own guide!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == select_id {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
            {
                tab = InfoTab::from_key(val);
            }
            let updated =
                render_tomato_info_card(tab, starter_claimed, Some((&select_id, &claim_id)));
            let _ =
                update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new()).await;
        } else if cid == claim_id {
            if state
                .is_privacy_restricted(gid, uid, "game_participation")
                .await
            {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
                );
                continue;
            }
            let (notice, refresh) = match db::tomato::claim_starter_tomatoes(
                &state.pool,
                scope_key,
                uid,
            )
            .await
            {
                Ok(true) => {
                    starter_claimed = true;
                    (
                        format!(
                            "🍅 Claimed **5 Regular Tomatoes**, **2 Fresh Basil**, and **{STARTER_COINS} Tomato Coins**! Check `/inventory`, garnish with `/basil`, or toss one with `/tomato`."
                        ),
                        true,
                    )
                }
                Ok(false) => {
                    starter_claimed = true;
                    ("You already claimed your starter pack!".to_string(), true)
                }
                Err(_) => (
                    "Couldn't claim your starter pack right now. Try again in a moment!"
                        .to_string(),
                    false,
                ),
            };
            spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, notice);
            if refresh {
                let updated =
                    render_tomato_info_card(tab, starter_claimed, Some((&select_id, &claim_id)));
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
        }
    }

    let final_card = render_tomato_info_card(tab, starter_claimed, None);
    edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    Ok(())
}

pub(super) fn render_lootbox_reveal_card<'a>(
    qty: i64,
    items: &[(&'static str, i64)],
    new_balance: i64,
    new_pity: i64,
    controls: Option<(&str, &str, Option<&str>, Option<&str>)>,
) -> Vec<CreateComponent<'a>> {
    let best_kind = items
        .first()
        .and_then(|(name, _)| TomatoKind::from_item_name(name))
        .unwrap_or(TomatoKind::Regular);

    let title = if qty == 1 {
        format!("## 🎁 Lootbox Opened ({}!)", best_kind.rarity_label())
    } else {
        format!("## 🎁 Opened {qty} Lootboxes!")
    };

    let pulls = items
        .iter()
        .map(|(name, n)| {
            let kind = TomatoKind::from_item_name(name);
            let emoji = kind.map(|k| k.emoji()).unwrap_or("🍅");
            let rarity = kind.map(|k| k.rarity_label()).unwrap_or("Item");
            format!("{emoji} **{n}× {name}** *({rarity})*")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let pity_bar = render_pity_bar(new_pity);
    let coin_word = if new_balance == 1 { "coin" } else { "coins" };
    let mut children = vec![
        text(title),
        divider(),
        text(pulls),
        divider(),
        text(format!(
            "✨ **Golden Pity:** `{pity_bar}` **{new_pity}/{GOLDEN_PITY_THRESHOLD}**\n💰 **Balance:** **{} {coin_word}**",
            crate::bot::levels::format_with_commas(new_balance)
        )),
    ];

    if let Some((open1_id, open5_id, back_id, bag_id)) = controls {
        let mut btns = vec![
            CreateButton::new(open1_id.to_string())
                .label(format!("Open 1 More ({LOOTBOX_COST}c)"))
                .emoji(unicode_emoji("🎁"))
                .style(ButtonStyle::Primary)
                .disabled(new_balance < LOOTBOX_COST),
            CreateButton::new(open5_id.to_string())
                .label(format!("Open 5 ({}c)", LOOTBOX_COST * 5))
                .emoji(unicode_emoji("✨"))
                .style(ButtonStyle::Secondary)
                .disabled(new_balance < LOOTBOX_COST * 5),
        ];
        if new_balance < LOOTBOX_COST {
            btns.truncate(1);
        }
        if let Some(bg_id) = bag_id {
            btns.push(
                CreateButton::new(bg_id.to_string())
                    .label("View Bag")
                    .emoji(unicode_emoji("🎒"))
                    .style(ButtonStyle::Secondary),
            );
        }
        if let Some(bid) = back_id {
            btns.push(
                CreateButton::new(bid.to_string())
                    .label("◀ Back to Wallet")
                    .style(ButtonStyle::Secondary),
            );
        }
        children.push(button_row(btns));
        children.push(text(
            "-# Check `/inventory` or `/tomato-shop` anytime · Buttons expire after 2m.",
        ));
    } else {
        children.push(text(
            "-# Run `/lootbox` to open more, or `/inventory` to check your bag.",
        ));
    }

    vec![container(best_kind.embed_color(), children)]
}

pub(super) async fn roll_and_sort_lootboxes(
    pool: &sqlx::PgPool,
    scope_key: &str,
    user_id: u64,
    qty: i64,
) -> Result<LootboxRollResult, BotError> {
    let rolls: Vec<f64> = (0..qty).map(|_| roll_unit()).collect();
    let mut result =
        db::tomato::purchase_lootboxes_with_pity(pool, scope_key, user_id, LOOTBOX_COST, &rolls)
            .await?;
    if let LootboxRollResult::Purchased { ref mut items, .. } = result {
        items.sort_by(|a, b| {
            let ra = TomatoKind::from_item_name(a.0)
                .map(|k| k.rarity_rank())
                .unwrap_or(0);
            let rb = TomatoKind::from_item_name(b.0)
                .map(|k| k.rarity_rank())
                .unwrap_or(0);
            rb.cmp(&ra).then_with(|| a.0.cmp(b.0))
        });
    }
    Ok(result)
}

/// Open tomato lootboxes (100 coins each, Golden guaranteed every 15!).
#[poise::command(slash_command, guild_only, user_cooldown = 3)]
pub async fn lootbox(
    ctx: BotContext<'_>,
    #[description = "Number of lootboxes to open (1–25, defaults to 1)"]
    #[min = 1]
    #[max = 25]
    count: Option<i64>,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    let mut qty = count.unwrap_or(1).clamp(1, 25);
    let uid = ctx.author().id.get();
    let state = ctx.data();
    if state
        .is_privacy_restricted(gid, uid, "game_participation")
        .await
    {
        super::refund_user_cooldown(ctx);
        ctx.say(
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
        )
        .await?;
        return Ok(());
    }

    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();

    let (mut last_items, mut last_balance, mut last_pity) = match roll_and_sort_lootboxes(
        &state.pool,
        scope_key,
        uid,
        qty,
    )
    .await?
    {
        LootboxRollResult::Purchased {
            items,
            new_balance,
            new_pity,
        } => (items, new_balance, new_pity),
        LootboxRollResult::InsufficientFunds { current_balance } => {
            super::refund_user_cooldown(ctx);
            let total_cost = qty * LOOTBOX_COST;
            let box_word = if qty == 1 { "lootbox" } else { "lootboxes" };
            ctx.say(format!(
                "Not enough coins! Opening {qty} {box_word} costs **{} coins**, and you have **{}**.",
                format_with_commas(total_cost),
                format_with_commas(current_balance)
            ))
            .await?;
            return Ok(());
        }
    };

    let inv_id = ctx.id();
    let open1_id = format!("lbox_open1_{inv_id}");
    let open5_id = format!("lbox_open5_{inv_id}");
    let bag_id = format!("lbox_bag_{inv_id}");
    let display_name = crate::bot::moderation::invoker_display_name(ctx).await;
    let avatar_url = ctx
        .author_member()
        .await
        .map(|m| m.face())
        .unwrap_or_else(|| ctx.author().face());
    let card = render_lootbox_reveal_card(
        qty,
        &last_items,
        last_balance,
        last_pity,
        Some((&open1_id, &open5_id, None, Some(&bag_id))),
    );
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let (o1_f, o5_f, bg_f) = (open1_id.clone(), open5_id.clone(), bag_id.clone());
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == o1_f || cid == o5_f || cid == bg_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut showing_bag = false;
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(TOMATO_UI_IDLE_SECS);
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
                "Run `/lootbox` to open your own boxes!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == bag_id {
            match super::bag::render_bag_card(
                &state.pool,
                scope_key,
                uid,
                &display_name,
                &avatar_url,
                None,
                None,
            )
            .await
            {
                Ok(bag_card) => {
                    showing_bag = true;
                    if update_v2_component(
                        ctx.http(),
                        &comp,
                        bag_card.clone(),
                        CreateAllowedMentions::new(),
                    )
                    .await
                    .is_err()
                    {
                        edit_v2_deferred(ctx, bag_card, CreateAllowedMentions::new()).await;
                    }
                    break;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Failed to render bag from lootbox reveal");
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Couldn't load your bag right now. Try `/inventory` in a moment!",
                    );
                    continue;
                }
            }
        }
        if state
            .is_privacy_restricted(gid, uid, "game_participation")
            .await
        {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable game features.",
            );
            continue;
        }
        let next_qty = if cid == open5_id { 5 } else { 1 };
        match roll_and_sort_lootboxes(&state.pool, scope_key, uid, next_qty).await {
            Ok(LootboxRollResult::Purchased {
                items,
                new_balance,
                new_pity,
            }) => {
                qty = next_qty;
                last_items = items;
                last_balance = new_balance;
                last_pity = new_pity;
                let updated = render_lootbox_reveal_card(
                    qty,
                    &last_items,
                    last_balance,
                    last_pity,
                    Some((&open1_id, &open5_id, None, Some(&bag_id))),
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
            }
            Ok(LootboxRollResult::InsufficientFunds { current_balance }) => {
                last_balance = current_balance;
                let need = next_qty * LOOTBOX_COST;
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    format!(
                        "Not enough coins! That costs **{} coins**, and you have **{}**.",
                        format_with_commas(need),
                        format_with_commas(current_balance)
                    ),
                );
                let updated = render_lootbox_reveal_card(
                    qty,
                    &last_items,
                    last_balance,
                    last_pity,
                    Some((&open1_id, &open5_id, None, Some(&bag_id))),
                );
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
            Err(_) => {
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't open that lootbox right now. Try again in a moment!",
                );
            }
        }
    }

    if !showing_bag {
        let final_card =
            render_lootbox_reveal_card(qty, &last_items, last_balance, last_pity, None);
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
