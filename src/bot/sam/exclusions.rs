use poise::serenity_prelude as serenity;
use serenity::{
    ChannelType, Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, GuildChannel,
};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::settings::SamExclusionTarget;
use crate::serde_snowflake::truncate_chars;

use super::commands::is_admin_or_owner;

fn classify_exclusion_target(channel: &GuildChannel) -> Option<(SamExclusionTarget, &'static str)> {
    match channel.base.kind {
        ChannelType::Category => Some((SamExclusionTarget::Category, "category")),
        ChannelType::Text | ChannelType::News => Some((SamExclusionTarget::Channel, "channel")),
        _ => None,
    }
}

/// Choose channels and categories for SAM to skip (Admin or Owner).
#[poise::command(
    slash_command,
    guild_only,
    rename = "sam-exclude",
    default_member_permissions = "ADMINISTRATOR",
    subcommands("sam_exclude_add", "sam_exclude_remove", "sam_exclude_list"),
    subcommand_required
)]
pub async fn sam_exclude(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Skip a text channel, announcement channel, or category in SAM checks.
#[poise::command(slash_command, guild_only, rename = "add")]
pub async fn sam_exclude_add(
    ctx: BotContext<'_>,
    #[description = "Channel or category for SAM to skip"] channel: GuildChannel,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server admins or the bot owner can change SAM exclusions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if channel.base.guild_id != guild_id {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick a channel or category in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some((target, kind_label)) = classify_exclusion_target(&channel) else {
        ctx.send(
            poise::CreateReply::default()
                .content("SAM only checks text and announcement channels (voice, stage, and forum channels are already skipped automatically).")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let result = db::settings::mutate_sam_exclusion(
        &ctx.data().pool,
        guild_id.get(),
        target,
        channel.id.get(),
        true,
    )
    .await?;

    if !result.changed {
        ctx.say(format!(
            "ℹ️ The {kind_label} **{}** (<#{}>) is already skipped in SAM checks.",
            channel.base.name,
            channel.id.get()
        ))
        .await?;
        return Ok(());
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "config_updated",
        None,
        Some(channel.id.get()),
        ctx.author().id.get(),
        &format!(
            "Excluded {kind_label} #{} ({}) from SAM checks",
            channel.base.name,
            channel.id.get()
        ),
    )
    .await;

    ctx.say(format!(
        "✅ SAM will now skip the {kind_label} **{}** (<#{}>). Run `/sam-update` to remove it from the current report.",
        channel.base.name,
        channel.id.get()
    ))
    .await?;
    Ok(())
}

/// Include a previously skipped channel or category in SAM again.
#[poise::command(slash_command, guild_only, rename = "remove")]
pub async fn sam_exclude_remove(
    ctx: BotContext<'_>,
    #[description = "Channel or category to include again"] channel: GuildChannel,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server admins or the bot owner can change SAM exclusions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if channel.base.guild_id != guild_id {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick a channel or category in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let (target, kind_label) =
        classify_exclusion_target(&channel).unwrap_or((SamExclusionTarget::Channel, "channel"));

    ctx.defer_ephemeral().await?;

    let result = db::settings::mutate_sam_exclusion(
        &ctx.data().pool,
        guild_id.get(),
        target,
        channel.id.get(),
        false,
    )
    .await?;

    if !result.changed {
        ctx.say(format!(
            "ℹ️ The {kind_label} **{}** (<#{}>) isn't on the skip list.",
            channel.base.name,
            channel.id.get()
        ))
        .await?;
        return Ok(());
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "config_updated",
        None,
        Some(channel.id.get()),
        ctx.author().id.get(),
        &format!(
            "Re-included {kind_label} #{} ({}) in SAM checks",
            channel.base.name,
            channel.id.get()
        ),
    )
    .await;

    ctx.say(format!(
        "✅ Removed the {kind_label} **{}** (<#{}>) from the skip list. Run `/sam-update` to include it in the report.",
        channel.base.name,
        channel.id.get()
    ))
    .await?;
    Ok(())
}

/// List channels and categories SAM is currently skipping.
#[poise::command(slash_command, guild_only, rename = "list")]
pub async fn sam_exclude_list(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only server admins or the bot owner can view SAM exclusions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await?
        .unwrap_or_default();
    let mut channels: Vec<u64> = settings.excluded_sam_channels().into_iter().collect();
    channels.sort_unstable();
    let mut categories: Vec<u64> = settings.excluded_sam_categories().into_iter().collect();
    categories.sort_unstable();

    let category_names: std::collections::HashMap<u64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.viewable_channels
                .iter()
                .filter(|c| c.base.kind == ChannelType::Category)
                .map(|c| (c.id.get(), c.base.name.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let ch_text = if channels.is_empty() {
        "None".to_string()
    } else {
        truncate_chars(
            &channels
                .iter()
                .map(|id| format!("• <#{id}> (`{id}`)"))
                .collect::<Vec<_>>()
                .join("\n"),
            1000,
        )
    };

    let cat_text = if categories.is_empty() {
        "None".to_string()
    } else {
        truncate_chars(
            &categories
                .iter()
                .map(|id| match category_names.get(id) {
                    Some(name) => format!("• **{name}** (`{id}`)"),
                    None => format!("• `<#{id}>` (`{id}`)"),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            1000,
        )
    };

    let embed = CreateEmbed::new()
        .title("🚫 SAM Skip List")
        .color(Color::DARK_GREY)
        .field(
            format!("Excluded Channels ({})", channels.len()),
            ch_text,
            false,
        )
        .field(
            format!("Excluded Categories ({})", categories.len()),
            cat_text,
            false,
        )
        .footer(CreateEmbedFooter::new(
            "Use /sam-exclude add or /sam-exclude remove to update",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
