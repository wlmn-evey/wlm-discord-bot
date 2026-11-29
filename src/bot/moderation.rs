use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateMessage, EditMember, GuildId,
    Member, Timestamp,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::{from_db_id, normalize_reason, tail_chars, truncate_chars};

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum WarningSeverity {
    #[name = "Yellow (Gentle Warning)"]
    Yellow,
    #[name = "Red (Serious Warning)"]
    Red,
}

impl From<WarningSeverity> for FlagType {
    fn from(val: WarningSeverity) -> Self {
        match val {
            WarningSeverity::Yellow => FlagType::Yellow,
            WarningSeverity::Red => FlagType::Red,
        }
    }
}

/// Check whether the invoking user is a configured moderator or server administrator.
pub async fn is_staff_moderator(ctx: BotContext<'_>) -> bool {
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };

    let is_admin = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.owner_id == member.user.id || g.member_permissions(&member).administrator())
        .unwrap_or(false);
    if is_admin {
        return true;
    }

    let allowed = &ctx.data().config.flag_moderator_role_ids;
    member.roles.iter().any(|r| allowed.contains(&r.get()))
}

/// Verify hierarchy safety before taking action against a target member.
/// Fails CLOSED if guild cache metadata is temporarily unavailable.
async fn check_hierarchy(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target: &Member,
) -> Result<(), &'static str> {
    let invoker_id = ctx.author().id;
    if target.user.id == invoker_id {
        return Err("You cannot run moderation actions on yourself.");
    }
    if target.user.id == ctx.framework().bot_id() {
        return Err("You cannot run moderation actions on the bot.");
    }

    let Some(invoker) = ctx.author_member().await else {
        return Err("Could not verify your server roles.");
    };

    let check = ctx.cache().guild(guild_id).map(|guild| {
        if target.user.id == guild.owner_id {
            return Err("You cannot moderate the server owner.");
        }

        // Match Discord's exact role-hierarchy tie-breaker: higher `position` wins; on equal
        // `position` (common for freshly created roles), lower `RoleId` (older role) ranks higher.
        let top_rank = |roles: &[serenity::RoleId]| -> (u16, std::cmp::Reverse<u64>) {
            roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
                })
                .max()
                .unwrap_or((0, std::cmp::Reverse(u64::MAX)))
        };

        let target_rank = top_rank(&target.roles);

        if invoker.user.id != guild.owner_id {
            let invoker_rank = top_rank(&invoker.roles);
            if invoker_rank <= target_rank {
                return Err("You cannot moderate a member with an equal or higher role.");
            }
        }

        let bot_rank = guild
            .members
            .get(&ctx.framework().bot_id())
            .map(|bm| top_rank(&bm.roles))
            .unwrap_or((0, std::cmp::Reverse(u64::MAX)));
        if bot_rank <= target_rank {
            return Err("My highest role is not above that member's highest role.");
        }

        Ok(())
    });

    // Fail CLOSED if the guild is not cached.
    check.unwrap_or(Err(
        "Server role hierarchy is temporarily unavailable; please try again shortly.",
    ))
}

/// Post an audit embed to the guild's configured `mod_log_channel_id` (if valid & set).
pub async fn send_mod_log(
    http: &serenity::Http,
    state: &crate::state::AppState,
    guild_id: GuildId,
    embed: CreateEmbed,
) {
    let channel_id = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten()
        .and_then(|s| s.mod_log_channel_id)
        .and_then(from_db_id)
        .map(ChannelId::from);

    if let Some(ch_id) = channel_id
        && let Err(err) = ch_id
            .send_message(
                http,
                CreateMessage::new()
                    .embed(embed)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
    {
        warn!(channel_id = ch_id.get(), error = %err, "Failed to post to mod log channel");
    }
}

/// Issue a yellow or red warning to a member, record it, and DM them respectfully.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn warn(
    ctx: BotContext<'_>,
    #[description = "Member to warn"] member: Member,
    #[description = "Warning severity"] severity: WarningSeverity,
    #[description = "Reason for the warning"]
    #[max_length = 450]
    reason: String,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to issue warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let flag_type: FlagType = severity.into();
    let warn_id = db::warnings::add_user_warning(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
        flag_type,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    let dm_color = match flag_type {
        FlagType::Yellow => Color::from_rgb(250, 204, 21),
        FlagType::Red => Color::RED,
    };
    let dm_embed = CreateEmbed::new()
        .title(format!(
            "Notice from {guild_name} ({} Warning)",
            flag_type.as_str().to_uppercase()
        ))
        .description(format!("**Reason:** {safe_reason}"))
        .color(dm_color);

    let dm_sent = match member.user.id.create_dm_channel(ctx.http()).await {
        Ok(dm) => dm
            .send_message(ctx.http(), CreateMessage::new().embed(dm_embed))
            .await
            .is_ok(),
        Err(_) => false,
    };

    let log_embed = CreateEmbed::new()
        .title(format!("⚠️ Member Warned (#{warn_id})"))
        .color(dm_color)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Severity", flag_type.as_str().to_uppercase(), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    let dm_note = if dm_sent {
        "Member was notified via DM."
    } else {
        "Could not DM member (DMs may be disabled)."
    };
    ctx.say(format!(
        "Logged **{}** warning **#{warn_id}** for **{}**. {dm_note}",
        flag_type.as_str(),
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// View warnings for yourself, or (for moderators) for any specified member.
#[poise::command(slash_command, guild_only)]
pub async fn warnings(
    ctx: BotContext<'_>,
    #[description = "Member to inspect (moderators only; defaults to yourself)"] member: Option<
        Member,
    >,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let is_mod = is_staff_moderator(ctx).await;
    if let Some(ref target) = member
        && target.user.id != ctx.author().id
        && !is_mod
    {
        ctx.send(
            poise::CreateReply::default()
                .content("You can only view your own warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let (target_id, display_name) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string()),
        None => (
            ctx.author().id.get(),
            ctx.author().display_name().to_string(),
        ),
    };

    let rows =
        db::warnings::list_user_warnings(&ctx.data().pool, guild_id.get(), target_id, 15).await?;

    let description = if rows.is_empty() {
        format!("**{display_name}** has no recorded warnings.")
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let status = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                format!(
                    "**#{}** [{} · {}] `{}` — {}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    status,
                    w.created_at,
                    truncate_chars(&w.reason, 200)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("Warnings for {display_name}"))
        .description(description)
        .color(Color::ORANGE);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// List currently active channel flags and user warnings.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn flags(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view active flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let active = db::warnings::list_warnings(&ctx.data().pool, guild_id.get(), true, 20).await?;
    let description = if active.is_empty() {
        "✅ No active flags or warnings right now!".to_string()
    } else {
        let joined = active
            .iter()
            .map(|w| {
                let scope = match (w.user_id, w.channel_id) {
                    (Some(uid), _) => format!("User <@{uid}>"),
                    (None, Some(cid)) => format!("Channel <#{cid}>"),
                    _ => "Server".to_string(),
                };
                format!(
                    "**#{}** [{}] {} — {} (`{}`)",
                    w.id,
                    w.warning_type.to_uppercase(),
                    scope,
                    truncate_chars(&w.reason, 160),
                    w.created_at
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title("🚩 Active Flags & Warnings")
        .description(description)
        .color(Color::RED);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Resolve (close) an active channel flag or user warning by its ID.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS",
    rename = "resolve-flag"
)]
pub async fn resolve_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the flag or warning to resolve"] id: i64,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to resolve flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let resolved =
        db::warnings::resolve_warning(&ctx.data().pool, guild_id.get(), id, ctx.author().id.get())
            .await?;

    if !resolved {
        ctx.say(format!("No active flag or warning found with ID `#{id}`."))
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_resolved",
        None,
        None,
        ctx.author().id.get(),
        &format!("Resolved flag/warning #{id}"),
    )
    .await?;

    ctx.say(format!("✅ Marked flag/warning **#{id}** as resolved."))
        .await?;
    Ok(())
}

/// Temporarily time out a member (1 minute to 28 days minus 1 minute).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MODERATE_MEMBERS",
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn timeout(
    ctx: BotContext<'_>,
    #[description = "Member to time out"] member: Member,
    #[description = "Duration in minutes (1 to 40319)"]
    #[min = 1]
    #[max = 40319]
    minutes: i64,
    #[description = "Reason for the timeout"]
    #[max_length = 450]
    reason: String,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let until_dt = Utc::now() + Duration::minutes(minutes);
    let until_ts = Timestamp::from_unix_timestamp(until_dt.timestamp())
        .map_err(|err| anyhow::anyhow!("invalid timeout timestamp: {err}"))?;

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .disable_communication_until_datetime(until_ts)
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to timeout member");
        ctx.say("Could not apply timeout—verify the bot has Moderate Members permission.")
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("{minutes}m — {safe_reason}"),
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔇 Member Timed Out")
        .color(Color::ORANGE)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Duration", format!("{minutes} minutes"), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    info!(target = %member.display_name(), minutes, by = %ctx.author().name, "Timed out member");
    ctx.say(format!(
        "🔇 Timed out **{}** for **{minutes} minute(s)**.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Kick a member from the server.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "KICK_MEMBERS",
    default_member_permissions = "KICK_MEMBERS"
)]
pub async fn kick(
    ctx: BotContext<'_>,
    #[description = "Member to kick"] member: Member,
    #[description = "Reason for kicking the member"]
    #[max_length = 450]
    reason: String,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    if let Err(err) = guild_id
        .kick_with_reason(ctx.http(), member.user.id, &safe_reason)
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to kick member");
        ctx.say("Could not kick member—verify the bot has Kick Members permission.")
            .await?;
        return Ok(());
    }

    // Attempt DM best-effort after the kick succeeds (prevents false kick notices if kick fails).
    if let Ok(dm) = member.user.id.create_dm_channel(ctx.http()).await {
        let _ = dm
            .say(
                ctx.http(),
                format!("You have been kicked from **{guild_name}**.\n**Reason:** {safe_reason}"),
            )
            .await;
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "kick",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("👢 Member Kicked")
        .color(Color::DARK_ORANGE)
        .field(
            "Member",
            format!("{} (`{}`)", member.display_name(), member.user.id.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("👢 Kicked **{}**.", member.display_name()))
        .await?;
    Ok(())
}

/// Ban a member from the server.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn ban(
    ctx: BotContext<'_>,
    #[description = "Member to ban"] member: Member,
    #[description = "Reason for banning the member"]
    #[max_length = 450]
    reason: String,
    #[description = "Days of recent messages to delete (0–7)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let dmd = delete_days.unwrap_or(0);

    if let Err(err) = guild_id
        .ban_with_reason(ctx.http(), member.user.id, dmd, &safe_reason)
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to ban member");
        ctx.say("Could not ban member—verify the bot has Ban Members permission.")
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "ban",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔨 Member Banned")
        .color(Color::DARK_RED)
        .field(
            "Member",
            format!("{} (`{}`)", member.display_name(), member.user.id.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("🔨 Banned **{}**.", member.display_name()))
        .await?;
    Ok(())
}

/// Add a private staff note to a member's profile.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn note(
    ctx: BotContext<'_>,
    #[description = "Member to annotate"] member: Member,
    #[description = "Staff note content"]
    #[max_length = 450]
    text: String,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to add staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let safe_text = normalize_reason(&text, 450);
    db::levels::append_user_note(
        &ctx.data().pool,
        member.user.id.get(),
        guild_id.get(),
        &ctx.author().name,
        &safe_text,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note",
        Some(member.user.id.get()),
        None,
        ctx.author().id.get(),
        &safe_text,
    )
    .await?;

    ctx.say(format!(
        "📝 Added staff note to **{}**.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// View private staff notes for a member.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn notes(
    ctx: BotContext<'_>,
    #[description = "Member whose staff notes to inspect"] member: Member,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let profile =
        db::levels::get_user(&ctx.data().pool, member.user.id.get(), guild_id.get()).await?;

    let content = match profile {
        Some(p) if !p.notes.trim().is_empty() => tail_chars(&p.notes, 3800),
        _ => format!("No staff notes recorded for **{}**.", member.display_name()),
    };

    let embed = CreateEmbed::new()
        .title(format!("Staff Notes: {}", member.display_name()))
        .description(content)
        .color(Color::BLUE);

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}
