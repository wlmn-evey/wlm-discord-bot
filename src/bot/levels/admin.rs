use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateModal, User};
use tracing::warn;

use crate::bot::moderation::{
    ModLogCard, invoker_display_name, resolve_live_member, send_mod_log_v2,
};
use crate::bot::ui::{
    ModalValues, defer_modal_ephemeral, modal_checkbox, modal_note, open_command_modal,
    reply_modal_ephemeral,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::levels::{MAX_USER_XP, XpAdjustment};
use crate::serde_snowflake::normalize_reason;

use super::exclusions::{xp_exclude, xp_settings};
use super::rewards::{
    format_with_commas, grant_level_rewards, xp_reward_add, xp_reward_remove, xp_rewards,
};

const FIELD_RESET_CONFIRM: &str = "xp_reset_confirm";
const RESET_MODAL_WAIT_SECS: u64 = 90;

pub(super) async fn is_admin_or_owner(ctx: BotContext<'_>) -> bool {
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    is_owner
        || ctx
            .guild_id()
            .zip(ctx.author_member().await)
            .and_then(|(gid, m)| {
                ctx.cache()
                    .guild(gid)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false)
}

async fn resolve_target_name(
    ctx: BotContext<'_>,
    guild_id: serenity::GuildId,
    user: &User,
) -> String {
    ctx.cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string())
}

async fn sync_milestone_rewards_after_admin_change(
    ctx: BotContext<'_>,
    guild_id: serenity::GuildId,
    user: &User,
    adj: &XpAdjustment,
) -> String {
    if adj.new_level > adj.old_level {
        let unlocked = grant_level_rewards(
            ctx.serenity_context(),
            guild_id,
            user.id,
            adj.old_level,
            adj.new_level,
            &ctx.data(),
        )
        .await;
        if unlocked.is_empty() {
            String::new()
        } else {
            format!("\n{}", unlocked.join("\n"))
        }
    } else if adj.new_level < adj.old_level {
        let crossed_down = db::levels::get_level_rewards_in_range(
            &ctx.data().pool,
            guild_id.get(),
            adj.new_level,
            adj.old_level,
        )
        .await
        .map(|rows| !rows.is_empty())
        .unwrap_or(false);
        if crossed_down {
            "\n-# Note: previously earned milestone roles are not automatically removed."
                .to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    }
}

async fn audit_xp_change(
    ctx: BotContext<'_>,
    guild_id: serenity::GuildId,
    user: &User,
    action_label: &str,
    adj: &XpAdjustment,
    reason: &str,
) {
    let detail = format!(
        "{action_label}: {} XP (Lv {}) -> {} XP (Lv {}) | {reason}",
        adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
    );
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "xp_adjust",
        Some(user.id.get()),
        None,
        ctx.author().id.get(),
        &detail,
    )
    .await;

    let actor = invoker_display_name(ctx).await;
    let target_name = resolve_target_name(ctx, guild_id, user).await;
    let card = ModLogCard::new("✨ XP Adjusted", Color::from_rgb(99, 102, 241))
        .field("Member", format!("{target_name} (<@{}>)", user.id.get()))
        .field("Admin", format!("{actor} (<@{}>)", ctx.author().id.get()))
        .field("Action", action_label)
        .field(
            "XP / Level",
            format!(
                "`{} XP` (Lv {}) → **`{} XP`** (Lv {})",
                adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
            ),
        )
        .block("Reason", reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;
}

/// Manage server XP, level rewards, no-XP channels, and level-up settings (Admin)
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "ADMINISTRATOR",
    subcommands(
        "xp_add",
        "xp_set",
        "xp_set_level",
        "xp_reset",
        "xp_exclude",
        "xp_settings",
        "xp_rewards",
        "xp_reward_add",
        "xp_reward_remove"
    ),
    subcommand_required
)]
pub async fn xp(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Add or remove XP from a member (use a negative number to subtract)
#[poise::command(slash_command, guild_only, rename = "add")]
pub async fn xp_add(
    ctx: BotContext<'_>,
    #[description = "Member to update"] user: User,
    #[description = "XP to add (negative to subtract)"]
    #[min = -1_000_000]
    #[max = 1_000_000]
    amount: i64,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can change server XP.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if amount == 0 {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick an amount other than 0!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let adj =
        db::levels::adjust_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), amount).await?;
    let reward_note = sync_milestone_rewards_after_admin_change(ctx, guild_id, &user, &adj).await;
    let label = if amount > 0 {
        format!("add +{amount}")
    } else {
        format!("remove {}", amount.abs())
    };
    audit_xp_change(ctx, guild_id, &user, &label, &adj, &safe_reason).await;

    let target_name = resolve_target_name(ctx, guild_id, &user).await;
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Updated **{target_name}**: `{}` XP (Lv {}) → **`{}` XP** (Lv {}).{reward_note}",
                adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Set a member's exact total XP
#[poise::command(slash_command, guild_only, rename = "set")]
pub async fn xp_set(
    ctx: BotContext<'_>,
    #[description = "Member to update"] user: User,
    #[description = "Exact total XP (0 to 100,000,000)"]
    #[min = 0]
    #[max = 100_000_000]
    amount: i64,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can change server XP.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let clamped = amount.clamp(0, MAX_USER_XP);
    let adj =
        db::levels::set_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), clamped).await?;
    let reward_note = sync_milestone_rewards_after_admin_change(ctx, guild_id, &user, &adj).await;
    audit_xp_change(
        ctx,
        guild_id,
        &user,
        &format!("set {clamped}"),
        &adj,
        &safe_reason,
    )
    .await;

    let target_name = resolve_target_name(ctx, guild_id, &user).await;
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Set **{target_name}** to **`{} XP`** (Lv {}, was `{} XP` / Lv {}).{reward_note}",
                adj.new_xp, adj.new_level, adj.old_xp, adj.old_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Jump a member directly to a target level
#[poise::command(slash_command, guild_only, rename = "set-level")]
pub async fn xp_set_level(
    ctx: BotContext<'_>,
    #[description = "Member to update"] user: User,
    #[description = "Target level (1 to 386)"]
    #[min = 1]
    #[max = 386]
    level: i64,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can change server XP.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let clamped_level = level.clamp(1, db::levels::MAX_ACHIEVABLE_LEVEL);
    let target_xp = db::levels::cumulative_xp_for_level(clamped_level).clamp(0, MAX_USER_XP);
    let adj =
        db::levels::set_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), target_xp).await?;
    let reward_note = sync_milestone_rewards_after_admin_change(ctx, guild_id, &user, &adj).await;
    audit_xp_change(
        ctx,
        guild_id,
        &user,
        &format!("set-level {}", adj.new_level),
        &adj,
        &safe_reason,
    )
    .await;

    let target_name = resolve_target_name(ctx, guild_id, &user).await;
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Set **{target_name}** to **Level {}** (`{} XP`, was Lv {} / `{} XP`).{reward_note}",
                adj.new_level,
                format_with_commas(adj.new_xp),
                adj.old_level,
                format_with_commas(adj.old_xp)
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Reset a member's XP back to 0 (Level 1) with confirmation
#[poise::command(slash_command, guild_only, rename = "reset")]
pub async fn xp_reset(
    ctx: BotContext<'_>,
    #[description = "Member to reset"] user: User,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 200]
    reason: Option<String>,
    #[description = "Skip confirmation prompt (set to true to confirm right away)"] confirm: Option<
        bool,
    >,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can change server XP.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let target_name = resolve_target_name(ctx, guild_id, &user).await;

    if !confirm.unwrap_or(false) {
        let current = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get())
            .await?
            .map(|u| (u.xp, u.level))
            .unwrap_or((0, 1));
        let modal_id = format!("xp_reset_modal_{}", ctx.id());
        let modal = CreateModal::new(&modal_id, "Confirm XP Reset").components(vec![
            modal_note(format!(
                "You're about to reset **{target_name}** from **Level {}** (`{} XP`) back to **Level 1 (`0 XP`)**.\nThis can't be undone automatically.",
                current.1,
                format_with_commas(current.0)
            )),
            modal_checkbox(
                "Confirm Reset",
                "Yes, wipe this member's XP back to 0.",
                FIELD_RESET_CONFIRM,
                false,
            ),
        ]);
        let Some(modal_sub) =
            open_command_modal(ctx, &modal_id, modal, RESET_MODAL_WAIT_SECS).await?
        else {
            return Ok(());
        };
        if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
            return Ok(());
        }
        let state = ctx.data();
        let still_admin = modal_sub.guild_id == Some(guild_id)
            && (state.config.bot_owner_ids.contains(&ctx.author().id.get())
                || resolve_live_member(
                    ctx,
                    guild_id,
                    ctx.author().id,
                    modal_sub.member.as_deref(),
                )
                .await
                .is_some_and(|m| {
                    ctx.cache().guild(guild_id).is_some_and(|g| {
                        g.owner_id == m.user.id || g.member_permissions(&m).administrator()
                    })
                }));
        if !still_admin {
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "Your admin permissions changed, so nothing was reset.",
            )
            .await;
            return Ok(());
        }
        let vals = ModalValues::extract(&modal_sub.data.components);
        if !vals.checkbox(FIELD_RESET_CONFIRM).unwrap_or(false) {
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "Cancelled! Tick the confirmation box if you want to reset their XP.",
            )
            .await;
            return Ok(());
        }
        let adj = match db::levels::set_user_xp(&state.pool, user.id.get(), guild_id.get(), 0).await
        {
            Ok(adj) => adj,
            Err(err) => {
                warn!(user_id = user.id.get(), error = %err, "Failed to reset user XP from confirmation modal");
                reply_modal_ephemeral(
                    ctx.http(),
                    &modal_sub,
                    "Something went wrong resetting that member's XP. Please try again in a moment.",
                )
                .await;
                return Ok(());
            }
        };
        let reward_note =
            sync_milestone_rewards_after_admin_change(ctx, guild_id, &user, &adj).await;
        audit_xp_change(ctx, guild_id, &user, "reset", &adj, &safe_reason).await;
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            format!(
                "✅ Reset **{target_name}** back to **`0 XP`** (Lv 1, was `{} XP` / Lv {}).{reward_note}",
                format_with_commas(adj.old_xp),
                adj.old_level
            ),
        )
        .await;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let adj = db::levels::set_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), 0).await?;
    let reward_note = sync_milestone_rewards_after_admin_change(ctx, guild_id, &user, &adj).await;
    audit_xp_change(ctx, guild_id, &user, "reset", &adj, &safe_reason).await;

    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Reset **{target_name}** back to **`0 XP`** (Lv 1, was `{} XP` / Lv {}).{reward_note}",
                format_with_commas(adj.old_xp),
                adj.old_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
