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

/// Manage channels and categories excluded from SAM appraisals (Administrator or Bot Owner).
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

/// Exclude a text/announcement channel or category from SAM appraisals.
#[poise::command(slash_command, guild_only, rename = "add")]
pub async fn sam_exclude_add(
    ctx: BotContext<'_>,
    #[description = "Text channel, announcement channel, or category to exclude"]
    channel: GuildChannel,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Administrator or Bot Owner permissions are required to manage SAM exclusions.",
                )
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
                .content("Please select a channel or category from this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some((target, kind_label)) = classify_exclusion_target(&channel) else {
        ctx.send(
            poise::CreateReply::default()
                .content("SAM only appraises text/announcement channels and categories—voice, stage, and forum channels are already skipped automatically.")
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
            "ℹ️ {kind_label} **{}** (<#{}>) is already excluded from SAM appraisals.",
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
            "Excluded {kind_label} #{} ({}) from SAM appraisals",
            channel.base.name,
            channel.id.get()
        ),
    )
    .await;

    ctx.say(format!(
        "✅ Excluded {kind_label} **{}** (<#{}>) from future SAM appraisals. Run `/sam-update` to prune it from the current report.",
        channel.base.name,
        channel.id.get()
    ))
    .await?;
    Ok(())
}

/// Re-include a previously excluded channel or category in SAM appraisals.
#[poise::command(slash_command, guild_only, rename = "remove")]
pub async fn sam_exclude_remove(
    ctx: BotContext<'_>,
    #[description = "Channel or category to remove from the SAM exclusion list"]
    channel: GuildChannel,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Administrator or Bot Owner permissions are required to manage SAM exclusions.",
                )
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
                .content("Please select a channel or category from this server.")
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
            "ℹ️ {kind_label} **{}** (<#{}>) is not currently on the SAM exclusion list.",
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
            "Re-included {kind_label} #{} ({}) in SAM appraisals",
            channel.base.name,
            channel.id.get()
        ),
    )
    .await;

    ctx.say(format!(
        "✅ Removed {kind_label} **{}** (<#{}>) from the SAM exclusion list. Run `/sam-update` to appraise it.",
        channel.base.name,
        channel.id.get()
    ))
    .await?;
    Ok(())
}

/// List all channels and categories currently excluded from SAM appraisals.
#[poise::command(slash_command, guild_only, rename = "list")]
pub async fn sam_exclude_list(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Administrator or Bot Owner permissions are required to manage SAM exclusions.",
                )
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
        .title("🚫 SAM Appraisal Exclusions")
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
