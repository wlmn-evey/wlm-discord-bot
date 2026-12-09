use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Guild, GuildId, Permissions, Role, RoleId, UserId};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, invoker_display_name, send_mod_log_v2};
use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::admin::is_admin_or_owner;

/// Discord permissions that must never be granted automatically via XP level milestone rewards.
/// Shared with the self-role / census role safety denylist so cosmetic rewards never confer
/// moderation, audit, voice-control, thread, event, or expression management powers.
pub fn dangerous_level_reward_permissions() -> Permissions {
    crate::bot::approval::dangerous_self_role_permissions()
}

async fn resolve_guild_supporter_role_id(
    state: &AppState,
    guild_id: u64,
    gcfg: &ResolvedGuildConfig,
) -> Option<u64> {
    let fallback = gcfg
        .is_primary
        .then_some(state.config.supporter_role_id)
        .flatten();
    db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        fallback,
    )
    .await
    .ok()
    .and_then(|s| s.supporter_role_id)
    .and_then(from_db_id)
    .map(|nz| nz.get())
    .or(fallback)
}

/// Pure, unit-testable validator for candidate XP level reward roles.
/// Rejects `@everyone`, managed/integration roles, configured staff/onboarding system roles,
/// the Supporter role, the Tomato Splatted role, any role carrying dangerous permissions, and
/// any role at or above the bot's highest role.
#[allow(clippy::too_many_arguments)]
pub fn validate_level_reward_role_attrs(
    guild_id: u64,
    role_id: u64,
    managed: bool,
    permissions: Permissions,
    role_position: i16,
    bot_top_rank: Option<(i16, std::cmp::Reverse<u64>)>,
    gcfg: &ResolvedGuildConfig,
    supporter_role_id: Option<u64>,
) -> Result<(), &'static str> {
    if role_id == guild_id || managed {
        return Err("Pick a regular server role (not `@everyone` or an integration role).");
    }
    if gcfg.is_system_role(role_id) {
        return Err(
            "Staff and onboarding system roles cannot be configured as automatic XP level rewards.",
        );
    }
    if supporter_role_id == Some(role_id) {
        return Err(
            "The Givebutter Supporter role cannot be configured as an automatic XP level reward.",
        );
    }
    if gcfg.tomato_splatted_role_id == Some(role_id) {
        return Err(
            "The cosmetic Tomato Splatted role cannot be configured as an automatic XP level reward.",
        );
    }
    if gcfg.restricted_role_ids.contains(&role_id) {
        return Err(
            "Moderation restriction roles cannot be self-assigned or granted as automatic rewards.",
        );
    }
    if permissions.intersects(dangerous_level_reward_permissions()) {
        return Err(
            "For safety, XP level reward roles cannot have administrative, moderation, or server/channel/message management permissions.",
        );
    }
    let Some(bot_top) = bot_top_rank else {
        return Err("My highest role needs to sit above that role so I can assign it.");
    };
    let target_rank = (role_position, std::cmp::Reverse(role_id));
    if bot_top <= target_rank {
        return Err("My highest role needs to sit above that role so I can assign it.");
    }
    Ok(())
}

fn validate_level_reward_role_in_guild(
    guild: &Guild,
    bot_id: UserId,
    role: &Role,
    gcfg: &ResolvedGuildConfig,
    supporter_role_id: Option<u64>,
) -> Result<(), &'static str> {
    if crate::bot::approval::is_restricted_role(role.id.get(), Some(&role.name), gcfg) {
        return Err(
            "Moderation restriction roles (such as Muted, Quarantine, or Jailed) cannot be self-assigned or granted as automatic rewards.",
        );
    }
    let bot_top_rank = guild.members.get(&bot_id).and_then(|bm| {
        bm.roles
            .iter()
            .filter_map(|r| {
                guild
                    .roles
                    .get(r)
                    .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
            })
            .max()
    });
    validate_level_reward_role_attrs(
        guild.id.get(),
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        bot_top_rank,
        gcfg,
        supporter_role_id,
    )
}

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

/// Read-only preview of milestone level role rewards (and optional Tomato Coin bonuses) crossed
/// between `old_level` (exclusive) and `new_level` (inclusive) for Rehearsal Mode shadow logging.
/// Performs ZERO Discord role mutations and ZERO database coin claims.
pub async fn preview_level_rewards_with_handles(
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    old_level: i64,
    new_level: i64,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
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
    let supporter_role_id = resolve_guild_supporter_role_id(state, guild_id.get(), gcfg).await;
    let game_restricted = state
        .is_privacy_restricted(guild_id.get(), user_id.get(), "game_participation")
        .await;
    let mut planned = Vec::new();

    for reward in rewards {
        if let Some(role_nz) = from_db_id(reward.role_id) {
            let role_id = RoleId::new(role_nz.get());
            let role_name_if_valid: Option<String> = cache.guild(guild_id).and_then(|guild| {
                let role = guild.roles.get(&role_id)?;
                validate_level_reward_role_in_guild(&guild, bot_id, role, gcfg, supporter_role_id)
                    .ok()
                    .map(|()| role.name.to_string())
            });
            if let Some(role_name) = role_name_if_valid {
                planned.push(format!(
                    "Grant Level {} milestone role @{role_name}",
                    reward.level
                ));
            }
        }
        if reward.bonus_coins > 0 && !game_restricted {
            let word = if reward.bonus_coins == 1 {
                "Tomato Coin"
            } else {
                "Tomato Coins"
            };
            planned.push(format!(
                "Award +{} {word} (Level {} milestone)",
                format_with_commas(reward.bonus_coins),
                reward.level
            ));
        }
    }

    planned
}

/// Same as `grant_level_rewards`, accepting raw `&Http` and `&Cache` so background tasks and
/// cross-module bonus XP awards (e.g. Goose Blessings / Golden Goose Tomato) can trigger rewards.
pub async fn grant_level_rewards_with_handles(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    old_level: i64,
    new_level: i64,
    state: &AppState,
) -> Vec<String> {
    let gcfg = state.guild_config(guild_id.get()).await;
    if gcfg.rehearsal_mode {
        return Vec::new();
    }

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
    let supporter_role_id = resolve_guild_supporter_role_id(state, guild_id.get(), &gcfg).await;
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
            let role_check: Result<(), &'static str> = cache
                .guild(guild_id)
                .ok_or("Guild cache unavailable")
                .and_then(|guild| {
                    let role = guild
                        .roles
                        .get(&role_id)
                        .ok_or("Reward role was not found in this server")?;
                    validate_level_reward_role_in_guild(
                        &guild,
                        bot_id,
                        role,
                        &gcfg,
                        supporter_role_id,
                    )
                });

            match role_check {
                Ok(()) => {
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
                }
                Err(reason) => {
                    warn!(
                        role_id = role_id.get(),
                        level = reward.level,
                        reason,
                        "Skipping unsafe or unassignable level milestone role"
                    );
                }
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
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let supporter_role_id =
        resolve_guild_supporter_role_id(&ctx.data(), guild_id.get(), &gcfg).await;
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
                if gcfg.is_system_role(role.id.get())
                    || supporter_role_id == Some(role.id.get())
                    || gcfg.tomato_splatted_role_id == Some(role.id.get())
                    || crate::bot::approval::is_restricted_role(
                        role.id.get(),
                        Some(&role.name),
                        &gcfg,
                    )
                    || role
                        .permissions
                        .intersects(dangerous_level_reward_permissions())
                {
                    return " *(⚠️ unsafe/reserved role — skipped on level-up)*";
                }
                if validate_level_reward_role_in_guild(
                    &guild,
                    bot_id,
                    role,
                    &gcfg,
                    supporter_role_id,
                )
                .is_err()
                {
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
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let supporter_role_id = resolve_guild_supporter_role_id(&state, guild_id.get(), &gcfg).await;
    let is_bot_owner = state.config.bot_owner_ids.contains(&ctx.author().id.get());

    let hierarchy_check: Result<(), &'static str> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            let live_role = guild.roles.get(&role.id).unwrap_or(&role);
            validate_level_reward_role_in_guild(&guild, bot_id, live_role, &gcfg, supporter_role_id)?;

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
            let target_rank = (live_role.position, std::cmp::Reverse(live_role.id.get()));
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
    let (used_in_self_service,): (bool,) = sqlx::query_as(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM self_role_options WHERE guild_id = $1 AND role_id = $2
        ) OR EXISTS(
            SELECT 1 FROM onboarding_census_options WHERE guild_id = $1 AND role_id = $2
        )
        "#,
    )
    .bind(guild_id.get() as i64)
    .bind(role.id.get() as i64)
    .fetch_one(&ctx.data().pool)
    .await?;
    if used_in_self_service {
        ctx.send(
            poise::CreateReply::default()
                .content("That role is already configured in `/roles` or `/census`. Pick a dedicated role for XP milestone rewards so members can't self-assign or remove an earned reward.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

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
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Xp,
            "xp.reward_added",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            role.id.get().to_string(),
            role.name.as_str(),
        )
        .details(serde_json::json!({
            "level": level,
            "role_id": role.id.get().to_string(),
            "bonus_coins": coins,
        })),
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
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Xp,
            "xp.reward_removed",
            format!("Removed Level {level} milestone reward"),
        )
        .target(
            AuditTargetType::Settings,
            format!("level_reward:{level}"),
            format!("Level {level} Reward"),
        )
        .details(serde_json::json!({ "level": level })),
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

#[cfg(test)]
mod tests {
    use std::cmp::Reverse;
    use std::collections::HashSet;

    use super::*;

    fn test_guild_config() -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id: 1000,
            guild_name: None,
            icon_hash: None,
            is_active: true,
            is_primary: true,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: "guild:1000".to_string(),
            privacy_scope_key: "guild:1000".to_string(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: true,
            bot_nickname: None,
            approval_enabled: true,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: Some(2001),
            approval_member_role_id: Some(2002),
            pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: true,
            welcome_wagon_role_id: Some(2003),
            welcome_new_in_town_role_id: Some(2004),
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 50,
            flag_moderator_role_ids: HashSet::from([2005]),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: true,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: HashSet::new(),
            sam_excluded_category_ids: HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "off".to_string(),
            xp_excluded_channel_ids: HashSet::new(),
            xp_excluded_category_ids: HashSet::new(),
            tomato_splatted_role_id: Some(2007),
            tomato_splatted_role_disabled: false,
            tomato_splatted_role_enabled: true,
            tomato_chat_drops_enabled: true,
            busy_mode: "balanced".to_string(),
            busy_exempt_channel_ids: HashSet::new(),
            busy_exempt_category_ids: HashSet::new(),
            ..Default::default()
        }
    }

    #[test]
    fn level_reward_validator_rejects_everyone_managed_system_supporter_splatted_and_dangerous_perms()
     {
        let gcfg = test_guild_config();
        let supporter_role = Some(2006u64);
        let bot_top = Some((20i16, Reverse(10u64)));

        // Safe cosmetic role strictly below the bot succeeds.
        assert!(
            validate_level_reward_role_attrs(
                1000,
                3000,
                false,
                Permissions::empty(),
                5,
                bot_top,
                &gcfg,
                supporter_role,
            )
            .is_ok()
        );

        // Rejects @everyone and managed/integration roles.
        assert!(
            validate_level_reward_role_attrs(
                1000,
                1000,
                false,
                Permissions::empty(),
                0,
                bot_top,
                &gcfg,
                supporter_role,
            )
            .is_err()
        );
        assert!(
            validate_level_reward_role_attrs(
                1000,
                3001,
                true,
                Permissions::empty(),
                5,
                bot_top,
                &gcfg,
                supporter_role,
            )
            .is_err()
        );

        // Rejects every system role, Supporter role, and Tomato Splatted role.
        for reserved_id in [2001u64, 2002, 2003, 2004, 2005, 2006, 2007] {
            assert!(
                validate_level_reward_role_attrs(
                    1000,
                    reserved_id,
                    false,
                    Permissions::empty(),
                    5,
                    bot_top,
                    &gcfg,
                    supporter_role,
                )
                .is_err(),
                "reserved role {reserved_id} must be rejected"
            );
        }

        // Rejects every dangerous permission bit.
        for perm in [
            Permissions::ADMINISTRATOR,
            Permissions::MANAGE_GUILD,
            Permissions::MANAGE_ROLES,
            Permissions::MANAGE_CHANNELS,
            Permissions::KICK_MEMBERS,
            Permissions::BAN_MEMBERS,
            Permissions::MODERATE_MEMBERS,
            Permissions::MANAGE_WEBHOOKS,
            Permissions::MANAGE_MESSAGES,
            Permissions::MENTION_EVERYONE,
            Permissions::VIEW_AUDIT_LOG,
            Permissions::MANAGE_THREADS,
            Permissions::MANAGE_NICKNAMES,
            Permissions::MUTE_MEMBERS,
            Permissions::DEAFEN_MEMBERS,
            Permissions::MOVE_MEMBERS,
            Permissions::MANAGE_EVENTS,
            Permissions::CREATE_EVENTS,
            Permissions::MANAGE_GUILD_EXPRESSIONS,
        ] {
            assert!(
                validate_level_reward_role_attrs(
                    1000,
                    3002,
                    false,
                    perm,
                    5,
                    bot_top,
                    &gcfg,
                    supporter_role,
                )
                .is_err(),
                "dangerous perm {perm:?} must be rejected"
            );
        }

        // Rejects roles at or above the bot's top role (including equal-position older ID tie).
        assert!(
            validate_level_reward_role_attrs(
                1000,
                5,
                false,
                Permissions::empty(),
                20,
                bot_top,
                &gcfg,
                supporter_role,
            )
            .is_err()
        );
        assert!(
            validate_level_reward_role_attrs(
                1000,
                3003,
                false,
                Permissions::empty(),
                5,
                None,
                &gcfg,
                supporter_role,
            )
            .is_err()
        );
    }
}
