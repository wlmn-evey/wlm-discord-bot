use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelType, Color, ComponentInteraction, ComponentInteractionCollector,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateModal, CreateRadioGroupOption,
    CreateSelectMenu, CreateSelectMenuKind, GuildChannel, GuildId, ModalInteraction,
};

use crate::bot::moderation::resolve_live_member;
use crate::bot::ui::{
    ModalValues, PendingModal, V2_COLLECTOR_MAX_SECS, button_row, container, defer_modal_ephemeral,
    divider, edit_v2_deferred, modal_note, modal_radio, modal_select_menu, reply_modal_ephemeral,
    revoked_access_card, safe_v2_text, send_v2_deferred, spawn_ephemeral_click_notice, text,
    unicode_emoji,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::settings::SamExclusionTarget;

use super::{is_admin_or_owner, member_is_admin_or_owner};

const FIELD_SKIP_ACTION: &str = "sam_skip_action";
const FIELD_SKIP_CHANNELS: &str = "sam_skip_channels";
const SKIP_LIST_IDLE_SECS: u64 = 120;
const SKIP_MODAL_WAIT_SECS: u64 = 120;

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

    if matches!(target, SamExclusionTarget::Channel) {
        let _ = db::sam::delete_channel_report(&ctx.data().pool, guild_id.get(), channel.id.get())
            .await;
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

    let extra = if matches!(target, SamExclusionTarget::Channel) {
        " and removed it from the current report."
    } else {
        ". Run `/sam-update` to refresh the current report."
    };
    ctx.say(format!(
        "✅ SAM will now skip the {kind_label} **{}** (<#{}>){extra}",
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

async fn render_skip_list_card<'a>(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    manage_btn_id: Option<&str>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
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
        safe_v2_text(
            &channels
                .iter()
                .map(|id| format!("• <#{id}> (`{id}`)"))
                .collect::<Vec<_>>()
                .join("\n"),
            1_400,
        )
    };

    let cat_text = if categories.is_empty() {
        "None".to_string()
    } else {
        safe_v2_text(
            &categories
                .iter()
                .map(|id| match category_names.get(id) {
                    Some(name) => format!("• **{name}** (`{id}`)"),
                    None => format!("• `<#{id}>` (`{id}`)"),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            1_400,
        )
    };

    let mut children = vec![
        text(
            "## 🚫 SAM Skip List\nChannels and categories listed here are left out of SAM health checks.",
        ),
        divider(),
        text(format!(
            "**Skipped Channels ({})**\n{ch_text}",
            channels.len()
        )),
        text(format!(
            "**Skipped Categories ({})**\n{cat_text}",
            categories.len()
        )),
    ];

    if let Some(btn_id) = manage_btn_id {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new(btn_id.to_string())
                .label("Manage Skip List")
                .emoji(unicode_emoji("⚙️"))
                .style(ButtonStyle::Primary),
        ]));
        children.push(text(
            "-# You can also use `/sam-exclude add` or `/sam-exclude remove` · Button expires after 2m.",
        ));
    } else {
        children.push(text(
            "-# Run `/sam-exclude list` again to manage channels interactively.",
        ));
    }

    Ok(vec![container(Color::DARK_GREY, children)])
}

fn build_skip_list_modal<'a>(modal_id: &'a str) -> CreateModal<'a> {
    CreateModal::new(modal_id, "Manage SAM Skip List").components(vec![
        modal_note(
            "Pick one or more text channels, announcement channels, or categories to add to or remove from the SAM skip list.",
        ),
        modal_radio(
            "Action",
            "Choose whether to skip these channels or bring them back.",
            FIELD_SKIP_ACTION,
            vec![
                CreateRadioGroupOption::new("Add to Skip List", "add").default_selection(true),
                CreateRadioGroupOption::new("Remove from Skip List", "remove"),
            ],
            true,
        ),
        modal_select_menu(
            "Channels or Categories",
            "Voice, stage, and forum channels are already skipped automatically.",
            CreateSelectMenu::new(
                FIELD_SKIP_CHANNELS,
                CreateSelectMenuKind::Channel {
                    channel_types: Some(
                        vec![ChannelType::Text, ChannelType::News, ChannelType::Category].into(),
                    ),
                    default_channels: None,
                },
            )
            .placeholder("Pick channels or categories...")
            .min_values(1)
            .max_values(10)
            .required(true),
        ),
    ])
}

enum SkipLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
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

    let inv_id = ctx.id();
    let manage_id = format!("sam_skip_manage_{inv_id}");
    let card = render_skip_list_card(ctx, guild_id, Some(&manage_id)).await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let m_f = manage_id.clone();
    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == m_f)
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(SKIP_LIST_IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => SkipLoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => SkipLoopEvent::Stop,
                c = comp_stream.next() => c.map_or(SkipLoopEvent::Stop, SkipLoopEvent::Component),
                m = pm.next() => m.map_or(SkipLoopEvent::ModalExpired, SkipLoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => SkipLoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, comp_stream.next()) => match res {
                    Ok(Some(c)) => SkipLoopEvent::Component(c),
                    _ => SkipLoopEvent::Stop,
                },
            },
        };

        match event {
            SkipLoopEvent::Stop => break,
            SkipLoopEvent::ModalExpired => pending_modal = None,
            SkipLoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the admin who opened this list can use it.",
                    );
                    continue;
                }
                let still_admin = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_is_admin_or_owner(ctx.cache(), guild_id, &m, &state)
                        });
                if !still_admin {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your admin permissions changed, so this list was closed.",
                    );
                    revoked = true;
                    break;
                }

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(SKIP_LIST_IDLE_SECS);
                seq = seq.wrapping_add(1);
                let modal_id = format!("sam_skip_modal_{inv_id}_{seq}");
                pending_modal = PendingModal::open(
                    ctx,
                    &comp,
                    &modal_id,
                    build_skip_list_modal(&modal_id),
                    (),
                    SKIP_MODAL_WAIT_SECS,
                )
                .await;
            }
            SkipLoopEvent::Modal(modal_sub) => {
                pending_modal = None;
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_admin_or_owner(ctx.cache(), guild_id, m, &state))
                    .filter(|_| modal_sub.guild_id == Some(guild_id))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your admin permissions changed, so nothing was updated.",
                    )
                    .await;
                    revoked = true;
                    break;
                };
                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(SKIP_LIST_IDLE_SECS);

                let vals = ModalValues::extract(&modal_sub.data.components);
                let add = vals.radio(FIELD_SKIP_ACTION) != Some("remove");
                let selected_ids: Vec<u64> = vals
                    .select_values(FIELD_SKIP_CHANNELS)
                    .iter()
                    .filter_map(|s| s.parse::<u64>().ok())
                    .collect();

                let mut changed = 0usize;
                let mut failed = 0usize;
                for raw_id in &selected_ids {
                    let classified = ctx.cache().guild(guild_id).and_then(|g| {
                        g.viewable_channels
                            .iter()
                            .find(|c| c.id.get() == *raw_id)
                            .and_then(|c| {
                                classify_exclusion_target(c)
                                    .map(|(t, lbl)| (t, lbl, c.base.name.to_string()))
                            })
                    });
                    let Some((target, kind_label, name)) = classified else {
                        continue;
                    };
                    match db::settings::mutate_sam_exclusion(
                        &state.pool,
                        guild_id.get(),
                        target,
                        *raw_id,
                        add,
                    )
                    .await
                    {
                        Ok(res) if res.changed => {
                            changed += 1;
                            let verb = if add { "Excluded" } else { "Re-included" };
                            let prep = if add { "from" } else { "in" };
                            let _ = db::moderation::record_action(
                                &state.pool,
                                guild_id.get(),
                                "config_updated",
                                None,
                                Some(*raw_id),
                                actor.user.id.get(),
                                &format!(
                                    "{verb} {kind_label} #{name} ({raw_id}) {prep} SAM checks"
                                ),
                            )
                            .await;
                        }
                        Ok(_) => {}
                        Err(_) => failed += 1,
                    }
                }

                let reply = if changed == 0 && failed > 0 {
                    "❌ Couldn't update the SAM skip list right now. Please try again in a moment."
                        .to_string()
                } else if changed == 0 {
                    if add {
                        "ℹ️ Everything you picked is already on the skip list.".to_string()
                    } else {
                        "ℹ️ None of those were on the skip list.".to_string()
                    }
                } else {
                    let item_word = if changed == 1 { "item" } else { "items" };
                    let fail_note = if failed > 0 {
                        format!(" ({failed} couldn't be saved.)")
                    } else {
                        String::new()
                    };
                    if add {
                        format!(
                            "✅ Added **{changed}** {item_word} to the SAM skip list and refreshed the list above.{fail_note} Run `/sam-update` to remove them from the current report."
                        )
                    } else {
                        format!(
                            "✅ Removed **{changed}** {item_word} from the SAM skip list and refreshed the list above.{fail_note} Run `/sam-update` to include them again."
                        )
                    }
                };
                reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
                if let Ok(updated) = render_skip_list_card(ctx, guild_id, Some(&manage_id)).await {
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
            }
        }
    }

    let still_admin_on_exit = !revoked
        && (state.config.bot_owner_ids.contains(&caller_id.get())
            || ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&caller_id).cloned())
                .is_some_and(|m| member_is_admin_or_owner(ctx.cache(), guild_id, &m, &state)));

    if !still_admin_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your admin permissions changed, so this list was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok(final_card) = render_skip_list_card(ctx, guild_id, None).await {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
