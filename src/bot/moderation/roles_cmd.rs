use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member, Permissions, Role};
use tracing::{error, info};

use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy, invoker_display_name};
use super::mod_log::{ModLogCard, send_mod_log_v2, send_promotion_dm_v2};
use super::role_guard::evaluate_role_in_guild;
use super::role_order_cmd::{role_hierarchy, role_move, role_organize};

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

async fn role_parent_check(ctx: BotContext<'_>) -> Result<bool, BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(false);
    };
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    if is_owner {
        return Ok(true);
    }
    let allowed = ctx
        .author_member()
        .await
        .and_then(|m| {
            ctx.cache().guild(guild_id).map(|g| {
                let perms = g.member_permissions(&m);
                g.owner_id == m.user.id
                    || perms.administrator()
                    || perms.contains(Permissions::MANAGE_ROLES)
            })
        })
        .unwrap_or(false);
    if !allowed {
        let _ = ctx
            .send(
                poise::CreateReply::default()
                    .content("You'll need Discord's **Manage Roles** permission to use `/role`.")
                    .ephemeral(true),
            )
            .await;
        return Ok(false);
    }
    Ok(true)
}

/// Manage member roles and server role hierarchy order (respecting role hierarchy and admin gates).
#[poise::command(
    slash_command,
    guild_only,
    check = "role_parent_check",
    default_member_permissions = "MANAGE_ROLES",
    subcommands(
        "role_add",
        "role_remove",
        "role_hierarchy",
        "role_move",
        "role_organize"
    )
)]
pub async fn role(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Assign a server role to a member.
#[poise::command(slash_command, guild_only, rename = "add")]
pub async fn role_add(
    ctx: BotContext<'_>,
    #[description = "Member to add the role to"] member: Member,
    #[description = "Role to assign"] role: Role,
    #[description = "Optional reason for the audit log"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    apply_single_role_change(ctx, member, role, true, reason).await
}

/// Remove a server role from a member.
#[poise::command(slash_command, guild_only, rename = "remove")]
pub async fn role_remove(
    ctx: BotContext<'_>,
    #[description = "Member to remove the role from"] member: Member,
    #[description = "Role to remove"] role: Role,
    #[description = "Optional reason for the audit log"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    apply_single_role_change(ctx, member, role, false, reason).await
}

async fn apply_single_role_change(
    ctx: BotContext<'_>,
    member: Member,
    role: Role,
    add: bool,
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You cannot manage roles for a bot with this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let splatted_id = gcfg.tomato_splatted_role_id;
    let is_admin = is_admin_or_owner(ctx).await;
    let bot_id = ctx.framework().bot_id();
    let role_check = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            let bot_ok = guild.members.get(&bot_id).is_some_and(|bm| {
                let p = guild.member_permissions(bm);
                p.administrator() || p.contains(Permissions::MANAGE_ROLES)
            });
            if !bot_ok {
                return Err("I need Discord's Manage Roles permission to update member roles.");
            }
            evaluate_role_in_guild(
                &guild,
                bot_id,
                ctx.author().id.get(),
                is_admin,
                &role,
                splatted_id,
                &ctx.data().config,
                &gcfg,
            )
        })
        .unwrap_or(Err(
            "Server role cache is temporarily unavailable. Try again in a moment.",
        ));
    if let Err(msg) = role_check {
        ctx.say(msg).await?;
        return Ok(());
    }

    let live_member = match guild_id.member(ctx.http(), member.user.id).await {
        Ok(m) => m,
        Err(_) => {
            ctx.say("Could not load that member from Discord right now.")
                .await?;
            return Ok(());
        }
    };

    let has_role = live_member.roles.contains(&role.id);
    if add && has_role {
        ctx.say(format!(
            "**{}** already has the **{}** role.",
            live_member.display_name(),
            role.name
        ))
        .await?;
        return Ok(());
    }
    if !add && !has_role {
        ctx.say(format!(
            "**{}** doesn't have the **{}** role.",
            live_member.display_name(),
            role.name
        ))
        .await?;
        return Ok(());
    }

    let safe_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| {
            if add {
                format!("Added role @{} via /role", role.name)
            } else {
                format!("Removed role @{} via /role", role.name)
            }
        });

    let discord_res = if add {
        ctx.http()
            .add_member_role(guild_id, member.user.id, role.id, Some(&safe_reason))
            .await
    } else {
        ctx.http()
            .remove_member_role(guild_id, member.user.id, role.id, Some(&safe_reason))
            .await
    };

    if let Err(err) = discord_res {
        error!(user_id = member.user.id.get(), role_id = role.id.get(), error = %err, "Failed to update role via /role");
        ctx.say("Discord rejected that role change. Make sure my role sits above the target role and I have Manage Roles.")
            .await?;
        return Ok(());
    }

    let verb = if add { "Added" } else { "Removed" };
    let db_detail = format!("{verb} @{} ({}): {safe_reason}", role.name, role.id.get());
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "role_update",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &db_detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Roles,
            "roles.member_roles_updated",
            format!(
                "{verb} role @{} {} {}",
                role.name,
                if add { "for" } else { "from" },
                live_member.display_name()
            ),
        )
        .target_member(member.user.id.get(), live_member.display_name())
        .details(serde_json::json!({
            "op": if add { "add" } else { "remove" },
            "role_id": role.id.get().to_string(),
            "role_name": role.name,
            "reason": safe_reason,
        })),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new(
        if add {
            "🏷️ Role Added"
        } else {
            "🏷️ Role Removed"
        },
        if add {
            Color::from_rgb(99, 102, 241)
        } else {
            Color::ORANGE
        },
    )
    .field("Member", format!("<@{}>", member.user.id.get()))
    .field("Role", format!("<@&{}>", role.id.get()))
    .field(
        "Staff",
        format!("{actor_name} (<@{}>)", ctx.author().id.get()),
    )
    .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    info!(
        user_id = member.user.id.get(),
        role_id = role.id.get(),
        add,
        by = ctx.author().id.get(),
        "Updated member role via /role"
    );

    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "✅ {verb} <@&{}> {} **{}**.",
                role.id.get(),
                if add { "for" } else { "from" },
                live_member.display_name()
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Promote a member to a staff or community role (Admin).
#[poise::command(
    slash_command,
    guild_only,
    required_bot_permissions = "MANAGE_ROLES",
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn promote(
    ctx: BotContext<'_>,
    #[description = "Member to promote"] member: Member,
    #[description = "Role to promote them into (e.g. Welcome Wagon, Moderator)"] role: Role,
    #[description = "Optional note/reason (included in DM & mod log)"]
    #[max_length = 300]
    reason: Option<String>,
    #[description = "Send a congratulatory DM to the member (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server administrators can run `/promote`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots cannot be promoted.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let splatted_id = gcfg.tomato_splatted_role_id;
    let bot_id = ctx.framework().bot_id();
    let role_check = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            // Double-check bot actually has MANAGE_ROLES too
            let bot_ok = guild.members.get(&bot_id).is_some_and(|bm| {
                let p = guild.member_permissions(bm);
                p.administrator() || p.contains(Permissions::MANAGE_ROLES)
            });
            if !bot_ok {
                return Err("I need the Manage Roles permission to promote members.");
            }
            evaluate_role_in_guild(
                &guild,
                bot_id,
                ctx.author().id.get(),
                true,
                &role,
                splatted_id,
                &ctx.data().config,
                &gcfg,
            )
        })
        .unwrap_or(Err(
            "Server role cache is temporarily unavailable. Try again in a moment.",
        ));
    if let Err(msg) = role_check {
        ctx.say(msg).await?;
        return Ok(());
    }

    let live_member = match guild_id.member(ctx.http(), member.user.id).await {
        Ok(m) => m,
        Err(_) => {
            ctx.say("Could not load that member from Discord right now.")
                .await?;
            return Ok(());
        }
    };
    if live_member.roles.contains(&role.id) {
        ctx.say(format!(
            "**{}** already has the **{}** role.",
            live_member.display_name(),
            role.name
        ))
        .await?;
        return Ok(());
    }

    let raw_note = reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let safe_reason = raw_note
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| format!("Promoted to @{} via /promote", role.name));

    if let Err(err) = ctx
        .http()
        .add_member_role(guild_id, member.user.id, role.id, Some(&safe_reason))
        .await
    {
        error!(user_id = member.user.id.get(), role_id = role.id.get(), error = %err, "Failed to promote member");
        ctx.say("Discord rejected granting that role. Verify my role hierarchy and Manage Roles permission.")
            .await?;
        return Ok(());
    }

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let should_dm = notify.unwrap_or(true);
    let dm_status = if !should_dm {
        "Skipped"
    } else if send_promotion_dm_v2(
        ctx.http(),
        member.user.id,
        &guild_name,
        &role.name,
        raw_note,
    )
    .await
    {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    let db_detail = format!(
        "Promoted to @{} ({}): {safe_reason}",
        role.name,
        role.id.get()
    );
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "promote",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &db_detail,
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Roles,
            "roles.member_promoted",
            format!(
                "Promoted {} to @{} via /promote",
                live_member.display_name(),
                role.name
            ),
        )
        .target_member(member.user.id.get(), live_member.display_name())
        .details(serde_json::json!({
            "role_id": role.id.get().to_string(),
            "role_name": role.name,
            "reason": safe_reason,
        })),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let card = ModLogCard::new("🎖️ Member Promoted", Color::from_rgb(16, 185, 129))
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("New Role", format!("<@&{}>", role.id.get()))
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;

    info!(
        user_id = member.user.id.get(),
        role_id = role.id.get(),
        by = ctx.author().id.get(),
        "Promoted member via /promote"
    );

    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "🎖️ Promoted **{}** to <@&{}> · {dm_status}.",
                live_member.display_name(),
                role.id.get()
            ))
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
