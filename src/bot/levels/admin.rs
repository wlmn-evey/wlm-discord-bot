use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateModal, Role, User};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::moderation::{
    ModLogCard, invoker_display_name, resolve_live_member, send_mod_log_v2,
};
use crate::bot::ui::{
    ModalValues, container, defer_modal_ephemeral, divider, modal_checkbox, modal_note,
    open_command_modal, reply_modal_ephemeral, safe_v2_text, send_v2_deferred, text,
};
use crate::bot::{BotContext, BotError, audit_entry, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::levels::{MAX_USER_XP, XpAdjustment};
use crate::db::xp_ledger::XpError;
use crate::serde_snowflake::normalize_reason;

use super::exclusions::{xp_exclude, xp_settings};
use super::rewards::{
    format_with_commas, grant_level_rewards_with_handles, xp_reward_add, xp_reward_remove,
    xp_rewards,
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

fn resolve_target_name(
    cache: &serenity::Cache,
    guild_id: serenity::GuildId,
    user: &User,
) -> String {
    cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string())
}

async fn sync_milestone_rewards_after_admin_change(
    ctx: ActionCtx<'_>,
    guild_id: serenity::GuildId,
    user: &User,
    adj: &XpAdjustment,
) -> String {
    if adj.new_level > adj.old_level {
        let unlocked = grant_level_rewards_with_handles(
            ctx.http(),
            ctx.cache(),
            guild_id,
            user.id,
            adj.old_level,
            adj.new_level,
            ctx.data(),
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

/// Record an XP change in the server's history and post it to `#mod-log`.
#[allow(clippy::too_many_arguments)]
async fn audit_xp_change(
    ctx: ActionCtx<'_>,
    guild_id: serenity::GuildId,
    actor: &User,
    actor_name: &str,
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
        actor.id.get(),
        &detail,
    )
    .await;

    let target_name = resolve_target_name(ctx.cache(), guild_id, user);
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            actor,
            guild_id.get(),
            AuditCategory::Xp,
            "xp.member_adjusted",
            format!(
                "Adjusted XP for {target_name} ({action_label}): {} -> {}",
                adj.old_xp, adj.new_xp
            ),
        )
        .target_member(user.id.get(), &target_name)
        .details(serde_json::json!({
            "action_label": action_label,
            "old_xp": adj.old_xp,
            "new_xp": adj.new_xp,
            "old_level": adj.old_level,
            "new_level": adj.new_level,
            "reason": reason,
        })),
    )
    .await;
    let card = ModLogCard::new("✨ XP Adjusted", Color::from_rgb(99, 102, 241))
        .field("Member", format!("{target_name} (<@{}>)", user.id.get()))
        .field("Admin", format!("{actor_name} (<@{}>)", actor.id.get()))
        .field("Action", action_label)
        .field(
            "XP / Level",
            format!(
                "`{} XP` (Lv {}) → **`{} XP`** (Lv {})",
                adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
            ),
        )
        .block("Reason", reason);
    send_mod_log_v2(ctx.http(), ctx.data(), guild_id, card).await;
}

/// Manage server XP, role multipliers, immutable ledger, level rewards, and settings (Admin)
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
        "xp_reward_remove",
        "xp_multipliers",
        "xp_ledger"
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
    if amount > 0
        && ctx
            .data()
            .is_privacy_restricted(guild_id.get(), user.id.get(), "xp_tracking")
            .await
    {
        ctx.send(
            poise::CreateReply::default()
                .content("This member has opted out of XP tracking (`xp_tracking` privacy restriction). Only XP reductions or resets are permitted.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let adj = match db::xp_ledger::admin_adjust_xp_audited(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        amount,
        &safe_reason,
        Utc::now(),
    )
    .await
    {
        Ok(adj) => adj,
        Err(XpError::DailyCapExceeded {
            cap,
            used,
            remaining,
        }) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "⚠️ Daily admin XP award cap reached (`{}` XP/UTC day). Used `{}` XP today (`{}` XP remaining for this member).",
                        format_with_commas(cap),
                        format_with_commas(used),
                        format_with_commas(remaining)
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let state = ctx.data();
    let action = ActionCtx::from_command(ctx, &state);
    let reward_note =
        sync_milestone_rewards_after_admin_change(action, guild_id, &user, &adj).await;
    let label = if amount > 0 {
        format!("add +{amount}")
    } else {
        format!("remove {}", amount.abs())
    };
    audit_xp_change(
        action,
        guild_id,
        ctx.author(),
        &invoker_display_name(ctx).await,
        &user,
        &label,
        &adj,
        &safe_reason,
    )
    .await;

    let target_name = resolve_target_name(ctx.cache(), guild_id, &user);
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Updated **{target_name}**: `{}` XP (Lv {}) → **`{}` XP** (Lv {}).{reward_note}",
                format_with_commas(adj.old_xp),
                adj.old_level,
                format_with_commas(adj.new_xp),
                adj.new_level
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
    let current_xp = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get())
        .await?
        .map(|u| u.xp)
        .unwrap_or(0);
    if clamped > current_xp
        && ctx
            .data()
            .is_privacy_restricted(guild_id.get(), user.id.get(), "xp_tracking")
            .await
    {
        ctx.send(
            poise::CreateReply::default()
                .content("This member has opted out of XP tracking (`xp_tracking` privacy restriction). Only XP reductions or resets are permitted.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let adj = match db::xp_ledger::admin_set_xp_audited(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        clamped,
        &safe_reason,
        Utc::now(),
    )
    .await
    {
        Ok(adj) => adj,
        Err(XpError::DailyCapExceeded {
            cap,
            used,
            remaining,
        }) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "⚠️ Daily admin XP award cap reached (`{}` XP/UTC day). Used `{}` XP today (`{}` XP remaining for this member).",
                        format_with_commas(cap),
                        format_with_commas(used),
                        format_with_commas(remaining)
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let state = ctx.data();
    let action = ActionCtx::from_command(ctx, &state);
    let reward_note =
        sync_milestone_rewards_after_admin_change(action, guild_id, &user, &adj).await;
    audit_xp_change(
        action,
        guild_id,
        ctx.author(),
        &invoker_display_name(ctx).await,
        &user,
        &format!("set {clamped}"),
        &adj,
        &safe_reason,
    )
    .await;

    let target_name = resolve_target_name(ctx.cache(), guild_id, &user);
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Set **{target_name}** to **`{} XP`** (Lv {}, was `{} XP` / Lv {}).{reward_note}",
                format_with_commas(adj.new_xp),
                adj.new_level,
                format_with_commas(adj.old_xp),
                adj.old_level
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
    let current_xp = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get())
        .await?
        .map(|u| u.xp)
        .unwrap_or(0);
    if target_xp > current_xp
        && ctx
            .data()
            .is_privacy_restricted(guild_id.get(), user.id.get(), "xp_tracking")
            .await
    {
        ctx.send(
            poise::CreateReply::default()
                .content("This member has opted out of XP tracking (`xp_tracking` privacy restriction). Only XP reductions or resets are permitted.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let adj = match db::xp_ledger::admin_set_xp_audited(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        target_xp,
        &safe_reason,
        Utc::now(),
    )
    .await
    {
        Ok(adj) => adj,
        Err(XpError::DailyCapExceeded {
            cap,
            used,
            remaining,
        }) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "⚠️ Daily admin XP award cap reached (`{}` XP/UTC day). Used `{}` XP today (`{}` XP remaining for this member).",
                        format_with_commas(cap),
                        format_with_commas(used),
                        format_with_commas(remaining)
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let state = ctx.data();
    let action = ActionCtx::from_command(ctx, &state);
    let reward_note =
        sync_milestone_rewards_after_admin_change(action, guild_id, &user, &adj).await;
    audit_xp_change(
        action,
        guild_id,
        ctx.author(),
        &invoker_display_name(ctx).await,
        &user,
        &format!("set-level {}", adj.new_level),
        &adj,
        &safe_reason,
    )
    .await;

    let target_name = resolve_target_name(ctx.cache(), guild_id, &user);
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
    let target_name = resolve_target_name(ctx.cache(), guild_id, &user);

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
        let adj = match db::xp_ledger::admin_reset_user_xp_audited(
            &state.pool,
            guild_id.get(),
            user.id.get(),
            ctx.author().id.get(),
            &safe_reason,
            Utc::now(),
        )
        .await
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
        let reward_note = sync_milestone_rewards_after_admin_change(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            &user,
            &adj,
        )
        .await;
        audit_xp_change(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            ctx.author(),
            &invoker_display_name(ctx).await,
            &user,
            "reset",
            &adj,
            &safe_reason,
        )
        .await;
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
    let adj = db::xp_ledger::admin_reset_user_xp_audited(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        &safe_reason,
        Utc::now(),
    )
    .await?;
    let state = ctx.data();
    let action = ActionCtx::from_command(ctx, &state);
    let reward_note =
        sync_milestone_rewards_after_admin_change(action, guild_id, &user, &adj).await;
    audit_xp_change(
        action,
        guild_id,
        ctx.author(),
        &invoker_display_name(ctx).await,
        &user,
        "reset",
        &adj,
        &safe_reason,
    )
    .await;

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

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum XpMultiplierAction {
    #[name = "List role XP multipliers"]
    List,
    #[name = "Set or update a role XP multiplier"]
    Set,
    #[name = "Remove a role XP multiplier"]
    Remove,
}

/// View, add, update, or remove per-role XP multipliers (highest matching role wins) (Admin)
#[poise::command(slash_command, guild_only, rename = "multipliers")]
pub async fn xp_multipliers(
    ctx: BotContext<'_>,
    #[description = "List, set, or remove a role multiplier"] action: XpMultiplierAction,
    #[description = "Role to configure (required for set/remove)"] role: Option<Role>,
    #[description = "Multiplier between 0.1 and 10.0 (required for set, e.g. 1.5)"]
    #[min = 0.1]
    #[max = 10.0]
    multiplier: Option<f64>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can manage role XP multipliers.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    match action {
        XpMultiplierAction::List => {
            let rows =
                db::xp_ledger::list_role_multipliers(&ctx.data().pool, guild_id.get()).await?;
            let body = if rows.is_empty() {
                "No role XP multipliers are configured yet (every member earns `1.0×` base XP).\nUse `/xp multipliers action:Set role:@Role multiplier:1.5` to add one.".to_string()
            } else {
                rows.iter()
                    .map(|r| format!("• <@&{}> — **`{:.2}×`**", r.role_id, r.multiplier))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let card = vec![container(
                Color::from_rgb(99, 102, 241),
                vec![
                    text("## ⚡ Role XP Multipliers"),
                    divider(),
                    text(safe_v2_text(&body, 3_400)),
                    text(
                        "-# When a member holds multiple multiplier roles, the highest matching multiplier applies.",
                    ),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        XpMultiplierAction::Set => {
            let Some(role) = role else {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Please pick a `role` to assign a multiplier to.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            if role.id.get() == guild_id.get() {
                ctx.send(
                    poise::CreateReply::default()
                        .content("You can't set a role multiplier on `@everyone` — adjust base XP settings in the dashboard instead.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            }
            let Some(mult) = multiplier else {
                ctx.send(
                    poise::CreateReply::default()
                        .content(
                            "Please provide a `multiplier` between `0.1` and `10.0` (e.g. `1.5`).",
                        )
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };

            let saved = match db::xp_ledger::upsert_role_multiplier(
                &ctx.data().pool,
                guild_id.get(),
                role.id.get(),
                mult,
            )
            .await
            {
                Ok(row) => row,
                Err(XpError::Validation(msg)) => {
                    ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                        .await?;
                    return Ok(());
                }
                Err(err) => return Err(err.into()),
            };
            ctx.data().invalidate_xp_role_multipliers(guild_id.get());

            let _ = db::moderation::record_action(
                &ctx.data().pool,
                guild_id.get(),
                "config_updated",
                None,
                None,
                ctx.author().id.get(),
                &format!(
                    "Set XP multiplier for role @{} ({}) to {:.2}x",
                    role.name,
                    role.id.get(),
                    saved.multiplier
                ),
            )
            .await;
            let _ = db::admin_audit::record(
                &ctx.data().pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Xp,
                    "xp.multiplier_upserted",
                    format!(
                        "Set XP multiplier for role @{} to {:.2}x",
                        role.name, saved.multiplier
                    ),
                )
                .target(
                    AuditTargetType::Role,
                    role.id.get().to_string(),
                    role.name.as_str(),
                )
                .details(serde_json::json!({
                    "role_id": role.id.get().to_string(),
                    "multiplier": saved.multiplier,
                })),
            )
            .await;

            let actor_name = invoker_display_name(ctx).await;
            let log_card = ModLogCard::new(
                "⚡ Role XP Multiplier Updated",
                Color::from_rgb(99, 102, 241),
            )
            .field(
                "Admin",
                format!("{actor_name} (<@{}>)", ctx.author().id.get()),
            )
            .field("Role", format!("<@&{}>", role.id.get()))
            .field("Multiplier", format!("**{:.2}×**", saved.multiplier));
            send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

            let card = vec![container(
                Color::from_rgb(99, 102, 241),
                vec![
                    text("## ✅ Role XP Multiplier Saved"),
                    divider(),
                    text(format!(
                        "Members with <@&{}> now earn **`{:.2}×`** passive XP (highest matching role wins).",
                        role.id.get(),
                        saved.multiplier
                    )),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        XpMultiplierAction::Remove => {
            let Some(role) = role else {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Please pick a `role` whose multiplier you want to remove.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            let removed = db::xp_ledger::delete_role_multiplier(
                &ctx.data().pool,
                guild_id.get(),
                role.id.get(),
            )
            .await?;
            if removed {
                ctx.data().invalidate_xp_role_multipliers(guild_id.get());
                let _ = db::moderation::record_action(
                    &ctx.data().pool,
                    guild_id.get(),
                    "config_updated",
                    None,
                    None,
                    ctx.author().id.get(),
                    &format!(
                        "Removed XP multiplier for role @{} ({})",
                        role.name,
                        role.id.get()
                    ),
                )
                .await;
                let _ = db::admin_audit::record(
                    &ctx.data().pool,
                    audit_entry(
                        ctx,
                        guild_id.get(),
                        AuditCategory::Xp,
                        "xp.multiplier_deleted",
                        format!("Removed XP multiplier for role @{}", role.name),
                    )
                    .target(
                        AuditTargetType::Role,
                        role.id.get().to_string(),
                        role.name.as_str(),
                    )
                    .details(serde_json::json!({
                        "role_id": role.id.get().to_string(),
                    })),
                )
                .await;
                let actor_name = invoker_display_name(ctx).await;
                let log_card = ModLogCard::new(
                    "⚡ Role XP Multiplier Removed",
                    Color::from_rgb(99, 102, 241),
                )
                .field(
                    "Admin",
                    format!("{actor_name} (<@{}>)", ctx.author().id.get()),
                )
                .field("Role", format!("<@&{}>", role.id.get()));
                send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
            }
            let msg = if removed {
                format!("✅ Removed the XP multiplier for <@&{}>.", role.id.get())
            } else {
                format!(
                    "ℹ️ <@&{}> didn't have a custom XP multiplier.",
                    role.id.get()
                )
            };
            ctx.send(
                poise::CreateReply::default()
                    .content(msg)
                    .ephemeral(true)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await?;
        }
    }

    Ok(())
}

/// Inspect a member's immutable XP ledger history and today's UTC daily cap usage (Admin)
#[poise::command(slash_command, guild_only, rename = "ledger")]
pub async fn xp_ledger(
    ctx: BotContext<'_>,
    #[description = "Member whose XP ledger to inspect"] user: User,
    #[description = "Number of recent entries to display (1-25, default 15)"]
    #[min = 1]
    #[max = 25]
    limit: Option<i64>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can inspect the XP ledger.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;
    let take = limit.unwrap_or(15).clamp(1, 25);
    let now = Utc::now();
    let (rows, total) = db::xp_ledger::list_xp_ledger(
        &ctx.data().pool,
        guild_id.get(),
        Some(user.id.get()),
        None,
        take,
        0,
    )
    .await?;
    let usage = db::xp_ledger::get_member_daily_xp_usage(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        now,
    )
    .await?;
    let profile = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get()).await?;
    let target_name = resolve_target_name(ctx.cache(), guild_id, &user);

    let cap_fmt = |used: i64, cap: i64| -> String {
        if cap <= 0 {
            format!("`{}` / ∞", format_with_commas(used))
        } else {
            format!(
                "`{}` / `{}`",
                format_with_commas(used),
                format_with_commas(cap)
            )
        }
    };

    let summary = format!(
        "**Total:** `{}` XP (Lv {}) · **Ledger Entries:** {}\n**UTC Daily Caps ({}):** Msg {} · Voice {} · React {} · Admin {}",
        format_with_commas(profile.as_ref().map(|p| p.xp).unwrap_or(0)),
        profile.as_ref().map(|p| p.level).unwrap_or(1),
        format_with_commas(total),
        usage.utc_date,
        cap_fmt(usage.message_used, usage.message_cap),
        cap_fmt(usage.voice_used, usage.voice_cap),
        cap_fmt(usage.reaction_used, usage.reaction_cap),
        cap_fmt(usage.admin_used, usage.admin_cap),
    );

    let history_body = if rows.is_empty() {
        "*No ledger entries recorded for this member yet.*".to_string()
    } else {
        rows.iter()
            .map(|r| {
                let sign = if r.amount >= 0 { "+" } else { "" };
                let ts = chrono::DateTime::parse_from_rfc3339(&r.created_at)
                    .map(|dt| format!("<t:{}:R>", dt.timestamp()))
                    .unwrap_or_else(|_| r.created_at.clone());
                let reason = crate::serde_snowflake::truncate_chars(&r.reason, 80);
                format!(
                    "• **`{sign}{}` XP** · `{}` · {ts} — {}",
                    format_with_commas(r.amount),
                    r.source,
                    if reason.is_empty() { "—" } else { &reason }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let card = vec![container(
        Color::from_rgb(99, 102, 241),
        vec![
            text(format!("## 📒 XP Ledger — {target_name}")),
            divider(),
            text(safe_v2_text(&summary, 1_000)),
            divider(),
            text(safe_v2_text(&history_body, 2_800)),
            text(
                "-# Append-only audit log · Full filterable ledger & CSV export available in the Staff Dashboard.",
            ),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}
