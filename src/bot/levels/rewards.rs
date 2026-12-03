use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, GuildId, Role, RoleId, UserId};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, invoker_display_name, send_mod_log_v2};
use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::admin::is_admin_or_owner;

/// Format an integer with ASCII thousand separators (e.g., `12450` -> `"12,450"`).
pub fn format_with_commas(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Grant any milestone level role rewards (and optional Tomato Coin bonuses) crossed between
/// `old_level` (exclusive) and `new_level` (inclusive). Never fails level-up on missing perms.
pub(super) async fn grant_level_rewards(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    old_level: i64,
    new_level: i64,
    state: &AppState,
) -> Vec<String> {
    grant_level_rewards_with_handles(
        &ctx.http, &ctx.cache, guild_id, user_id, old_level, new_level, state,
    )
    .await
}

/// Atomically claim a level milestone's Tomato Coin bonus once per `(guild_id, user_id, level)`
/// and credit the coins to `tomato_stats` within `scope_key` inside one transaction.
async fn claim_level_bonus_coins_in_scope(
    pool: &sqlx::PgPool,
    guild_id: u64,
    scope_key: &str,
    user_id: u64,
    level: i64,
    bonus_coins: i64,
) -> sqlx::Result<bool> {
    if bonus_coins <= 0 {
        return Ok(false);
    }

    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"
        INSERT INTO level_coin_rewards_claimed (guild_id, user_id, level, coins_awarded)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (guild_id, user_id, level) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(level)
    .bind(bonus_coins)
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO tomato_stats (scope_key, user_id) VALUES ($1, $2) ON CONFLICT (scope_key, user_id) DO NOTHING",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(bonus_coins)
    .bind(db::tomato::MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Same as `grant_level_rewards`, accepting raw `&Http` and `&Cache` so background tasks and
/// cross-module bonus XP awards (e.g. Goose Blessings / Golden Goose Tomato) can trigger rewards.
pub(crate) async fn grant_level_rewards_with_handles(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    old_level: i64,
    new_level: i64,
    state: &AppState,
) -> Vec<String> {
    let rewards = match db::levels::get_level_rewards_in_range(
        &state.pool,
        guild_id.get(),
        old_level,
        new_level,
    )
    .await
    {
        Ok(r) if !r.is_empty() => r,
        _ => return Vec::new(),
    };

    let bot_id = cache.current_user().id;
    let game_restricted = state
        .is_privacy_restricted(guild_id.get(), user_id.get(), "game_participation")
        .await;
    let tomato_scope = if !game_restricted {
        Some(state.tomato_scope_key(guild_id.get()).await)
    } else {
        None
    };
    let mut unlocked = Vec::new();

    for reward in rewards {
        let mut parts = Vec::new();
        if let Some(role_nz) = from_db_id(reward.role_id) {
            let role_id = RoleId::new(role_nz.get());
            let role_assignable = cache.guild(guild_id).is_some_and(|guild| {
                let Some(role) = guild.roles.get(&role_id) else {
                    return false;
                };
                if role.id.get() == guild_id.get() || role.managed() {
                    return false;
                }
                let Some(bm) = guild.members.get(&bot_id) else {
                    return false;
                };
                let bot_top = bm
                    .roles
                    .iter()
                    .filter_map(|r| {
                        guild
                            .roles
                            .get(r)
                            .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                    })
                    .max()
                    .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
                let target_rank = (role.position, std::cmp::Reverse(role.id.get()));
                bot_top > target_rank
            });

            if role_assignable {
                let audit = format!("Reached Level {} milestone reward", reward.level);
                match http
                    .add_member_role(guild_id, user_id, role_id, Some(&audit))
                    .await
                {
                    Ok(()) => {
                        parts.push(format!("<@&{}>", role_id.get()));
                        info!(
                            user_id = user_id.get(),
                            level = reward.level,
                            role_id = role_id.get(),
                            "Granted level milestone role reward"
                        );
                    }
                    Err(err) => {
                        warn!(
                            user_id = user_id.get(),
                            role_id = role_id.get(),
                            error = %err,
                            "Failed to grant level milestone role"
                        );
                    }
                }
            } else {
                warn!(
                    role_id = role_id.get(),
                    level = reward.level,
                    "Skipping unassignable level milestone role (missing, managed, or above bot)"
                );
            }
        }

        if reward.bonus_coins > 0
            && let Some(scope) = tomato_scope.as_deref()
        {
            match claim_level_bonus_coins_in_scope(
                &state.pool,
                guild_id.get(),
                scope,
                user_id.get(),
                reward.level,
                reward.bonus_coins,
            )
            .await
            {
                Ok(true) => {
                    let word = if reward.bonus_coins == 1 {
                        "Tomato Coin"
                    } else {
                        "Tomato Coins"
                    };
                    parts.push(format!(
                        "**+{} {word}**",
                        format_with_commas(reward.bonus_coins)
                    ));
                }
                Ok(false) => {
                    // Already claimed on an earlier level-up; do not double-award coins.
                }
                Err(err) => {
                    warn!(
                        user_id = user_id.get(),
                        level = reward.level,
                        error = %err,
                        "Failed to grant level milestone bonus coins"
                    );
                }
            }
        }

        if !parts.is_empty() {
            unlocked.push(format!(
                "🎁 **Level {} Reward:** {}",
                reward.level,
                parts.join(" + ")
            ));
        }
    }

    unlocked
}

/// View all configured level role rewards (Admin)
#[poise::command(slash_command, guild_only, rename = "rewards")]
pub async fn xp_rewards(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can manage level rewards.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let rows = db::levels::list_level_role_rewards(&ctx.data().pool, guild_id.get()).await?;
    let bot_id = ctx.framework().bot_id();
    let role_status = |raw_role_id: i64| -> &'static str {
        let Some(role_nz) = from_db_id(raw_role_id) else {
            return " *(⚠️ invalid role ID)*";
        };
        let role_id = RoleId::new(role_nz.get());
        ctx.cache()
            .guild(guild_id)
            .map(|guild| {
                let Some(role) = guild.roles.get(&role_id) else {
                    return " *(⚠️ deleted role)*";
                };
                if role.id.get() == guild_id.get() || role.managed() {
                    return " *(⚠️ unassignable role)*";
                }
                let Some(bm) = guild.members.get(&bot_id) else {
                    return "";
                };
                let bot_top = bm
                    .roles
                    .iter()
                    .filter_map(|r| {
                        guild
                            .roles
                            .get(r)
                            .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                    })
                    .max()
                    .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
                if bot_top <= (role.position, std::cmp::Reverse(role.id.get())) {
                    " *(⚠️ above bot's highest role)*"
                } else {
                    ""
                }
            })
            .unwrap_or("")
    };

    let body = if rows.is_empty() {
        "No level rewards set up yet. Use `/xp reward-add` to award a role (and optional Tomato Coins!) when members hit a milestone level.".to_string()
    } else {
        let lines = rows
            .iter()
            .map(|r| {
                let coins_str = if r.bonus_coins > 0 {
                    let word = if r.bonus_coins == 1 {
                        "Tomato Coin"
                    } else {
                        "Tomato Coins"
                    };
                    format!(" + **{} {word}**", format_with_commas(r.bonus_coins))
                } else {
                    String::new()
                };
                let warn_note = role_status(r.role_id);
                format!(
                    "• **Level {}** → <@&{}>{coins_str}{warn_note}",
                    r.level, r.role_id
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 3_200)
    };

    let card = vec![container(
        Color::GOLD,
        vec![
            text("## 🎁 Level Milestone Rewards"),
            divider(),
            text(body),
            text("-# Add or update with `/xp reward-add` · Remove with `/xp reward-remove`."),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Add or update a role (and optional Tomato Coin bonus) granted at a milestone level (Admin)
#[poise::command(slash_command, guild_only, rename = "reward-add")]
pub async fn xp_reward_add(
    ctx: BotContext<'_>,
    #[description = "Level required to earn this reward (2–386)"]
    #[min = 2]
    #[max = 386]
    level: i64,
    #[description = "Role to grant when a member reaches this level"] role: Role,
    #[description = "Optional bonus Tomato Coins to award (0–50,000)"]
    #[min = 0]
    #[max = 50_000]
    bonus_coins: Option<i64>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can manage level rewards.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if role.id.get() == guild_id.get() || role.managed() {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick a regular server role (not `@everyone` or an integration role).")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let bot_id = ctx.framework().bot_id();
    let actor = ctx.author_member().await;
    let is_bot_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());

    let hierarchy_check: Result<(), &'static str> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            let top_rank = |roles: &[RoleId]| {
                roles
                    .iter()
                    .filter_map(|r| {
                        guild
                            .roles
                            .get(r)
                            .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                    })
                    .max()
                    .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
            };
            let target_rank = (role.position, std::cmp::Reverse(role.id.get()));
            let bot_top = guild
                .members
                .get(&bot_id)
                .map(|bm| top_rank(&bm.roles))
                .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
            if bot_top <= target_rank {
                return Err("My highest role needs to sit above that role so I can assign it.");
            }
            if !is_bot_owner {
                let Some(actor_member) = actor.as_ref() else {
                    return Err(
                        "Couldn't verify your server roles right now. Try again in a moment.",
                    );
                };
                if actor_member.user.id != guild.owner_id {
                    let actor_top = top_rank(&actor_member.roles);
                    if actor_top <= target_rank {
                        return Err(
                            "You can't configure a reward role equal to or above your highest role.",
                        );
                    }
                }
            }
            Ok(())
        })
        .unwrap_or(Err(
            "Couldn't verify server roles right now. Try again in a moment.",
        ));

    if let Err(msg) = hierarchy_check {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let coins = bonus_coins.unwrap_or(0).clamp(0, 50_000);
    db::levels::upsert_level_role_reward(
        &ctx.data().pool,
        guild_id.get(),
        level,
        role.id.get(),
        coins,
    )
    .await?;

    let detail = if coins > 0 {
        let coin_word = if coins == 1 { "coin" } else { "coins" };
        format!(
            "Level {level} reward -> role {} (+{coins} {coin_word})",
            role.name
        )
    } else {
        format!("Level {level} reward -> role {}", role.name)
    };
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "config_updated",
        None,
        None,
        ctx.author().id.get(),
        &detail,
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🎁 Level Reward Saved", Color::GOLD)
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Milestone", format!("Level {level}"))
        .field("Role", format!("<@&{}>", role.id.get()))
        .field("Bonus Coins", format_with_commas(coins));
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    let coins_note = if coins > 0 {
        let coin_word = if coins == 1 {
            "Tomato Coin"
        } else {
            "Tomato Coins"
        };
        format!(" and **+{} {coin_word}**", format_with_commas(coins))
    } else {
        String::new()
    };
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Saved! Reaching **Level {level}** now awards <@&{}>{coins_note}.",
                role.id.get()
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Remove a configured level milestone reward (Admin)
#[poise::command(slash_command, guild_only, rename = "reward-remove")]
pub async fn xp_reward_remove(
    ctx: BotContext<'_>,
    #[description = "Level milestone to remove (2–386)"]
    #[min = 2]
    #[max = 386]
    level: i64,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can manage level rewards.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let removed =
        db::levels::delete_level_role_reward(&ctx.data().pool, guild_id.get(), level).await?;
    if !removed {
        ctx.say(format!(
            "There's no reward configured for **Level {level}**."
        ))
        .await?;
        return Ok(());
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "config_updated",
        None,
        None,
        ctx.author().id.get(),
        &format!("Removed Level {level} role reward"),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🗑️ Level Reward Removed", Color::ORANGE)
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Milestone", format!("Level {level}"));
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    ctx.say(format!(
        "🗑️ Removed the **Level {level}** milestone reward."
    ))
    .await?;
    Ok(())
}
