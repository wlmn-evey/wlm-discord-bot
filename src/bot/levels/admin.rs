use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, User};

use crate::bot::moderation::{invoker_display_name, send_mod_log};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::levels::{MAX_USER_XP, XpAdjustment};
use crate::serde_snowflake::normalize_reason;

async fn is_admin_or_owner(ctx: BotContext<'_>) -> bool {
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
    let embed = CreateEmbed::new()
        .title("✨ XP Adjusted")
        .color(Color::from_rgb(99, 102, 241))
        .field(
            "Member",
            format!("{target_name} (<@{}>)", user.id.get()),
            true,
        )
        .field(
            "Admin",
            format!("{actor} (<@{}>)", ctx.author().id.get()),
            true,
        )
        .field("Operation", action_label, true)
        .field(
            "XP / Level",
            format!(
                "`{} XP` (Lv {}) → **`{} XP`** (Lv {})",
                adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
            ),
            false,
        )
        .field("Reason", reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, embed).await;
}

/// Admin tools to adjust, set, or reset a member's server XP (Administrator or Bot Owner).
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "ADMINISTRATOR",
    subcommands("xp_add", "xp_set", "xp_reset"),
    subcommand_required
)]
pub async fn xp(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Add or subtract XP from a member (use a negative amount to deduct XP).
#[poise::command(slash_command, guild_only, rename = "add")]
pub async fn xp_add(
    ctx: BotContext<'_>,
    #[description = "Member whose XP to adjust"] user: User,
    #[description = "XP to add (or negative value to subtract)"]
    #[min = -1_000_000]
    #[max = 1_000_000]
    amount: i64,
    #[description = "Optional reason for the audit log"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Administrator or Bot Owner permissions are required to adjust XP.")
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
                .content("Please enter a non-zero XP amount.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let safe_reason = normalize_reason(reason.as_deref().unwrap_or(""), 200);
    let adj =
        db::levels::adjust_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), amount).await?;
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
                "✅ Updated **{target_name}**: `{}` XP (Lv {}) → **`{}` XP** (Lv {}).",
                adj.old_xp, adj.old_level, adj.new_xp, adj.new_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Set a member's exact total XP and recalculate their level.
#[poise::command(slash_command, guild_only, rename = "set")]
pub async fn xp_set(
    ctx: BotContext<'_>,
    #[description = "Member whose XP to set"] user: User,
    #[description = "Exact total XP value (0 to 100,000,000)"]
    #[min = 0]
    #[max = 100_000_000]
    amount: i64,
    #[description = "Optional reason for the audit log"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Administrator or Bot Owner permissions are required to set XP.")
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
                "✅ Set **{target_name}** to **`{} XP`** (Lv {}, was `{} XP` / Lv {}).",
                adj.new_xp, adj.new_level, adj.old_xp, adj.old_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Reset a member's XP back to 0 (Level 1).
#[poise::command(slash_command, guild_only, rename = "reset")]
pub async fn xp_reset(
    ctx: BotContext<'_>,
    #[description = "Member whose XP to reset to 0"] user: User,
    #[description = "Optional reason for the audit log"]
    #[max_length = 200]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Administrator or Bot Owner permissions are required to reset XP.")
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
    let adj = db::levels::set_user_xp(&ctx.data().pool, user.id.get(), guild_id.get(), 0).await?;
    audit_xp_change(ctx, guild_id, &user, "reset", &adj, &safe_reason).await;

    let target_name = resolve_target_name(ctx, guild_id, &user).await;
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ Reset **{target_name}**'s XP to **`0 XP`** (Level 1; was `{} XP` / Lv {}).",
                adj.old_xp, adj.old_level
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
