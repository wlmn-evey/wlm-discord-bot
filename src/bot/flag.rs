use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent, CreateModal,
    CreateTextDisplay, GenericChannelId, GuildId, InputTextStyle, ModalInteraction, RoleId, UserId,
};
use tracing::{error, warn};

use crate::bot::moderation::{
    ModLogCard, invoker_display_name, is_staff_moderator, member_is_staff_moderator,
    resolve_item_button, resolve_live_member, send_mod_log_v2,
};
use crate::bot::ui::{
    ModalValues, button_row, container, defer_modal_ephemeral, divider, modal_checkbox, modal_note,
    modal_text_input, open_command_modal, reply_modal_ephemeral, safe_v2_text, text,
    v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;

const FIELD_FLAG_REASON: &str = "flag_modal_reason";
const FIELD_RED_PING: &str = "flag_modal_ping_roles";
const FLAG_MODAL_WAIT_SECS: u64 = 120;

async fn can_mod_flag_channel(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target: GenericChannelId,
) -> Result<(), &'static str> {
    if target == ctx.channel_id() {
        return Ok(());
    }
    let Some(invoker) = ctx.author_member().await else {
        return Err("Couldn't check your permissions in that channel right now.");
    };
    let can_view_parent = |guild: &serenity::Guild, ch: &serenity::GuildChannel| {
        let perms = guild.user_permissions_in(ch, &invoker);
        guild.owner_id == invoker.user.id
            || perms.administrator()
            || perms.contains(serenity::Permissions::VIEW_CHANNEL)
    };
    let cached_check = ctx.cache().guild(guild_id).and_then(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&ChannelId::new(target.get())) {
            if !matches!(
                ch.base.kind,
                serenity::ChannelType::Text | serenity::ChannelType::News
            ) {
                return Some(Err("Pick a text channel, announcement channel, or thread."));
            }
            return Some(if can_view_parent(&guild, ch) {
                Ok(())
            } else {
                Err("You don't have access to view that channel.")
            });
        }
        let th = guild.threads.iter().find(|t| t.id.get() == target.get())?;
        let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
            return Some(Err("Couldn't verify permissions on that thread's channel."));
        };
        Some(if can_view_parent(&guild, parent) {
            Ok(())
        } else {
            Err("You don't have access to view that thread.")
        })
    });
    if let Some(res) = cached_check {
        return res;
    }
    match ctx.http().get_channel(target).await {
        Ok(serenity::Channel::GuildThread(th)) if th.base.guild_id == guild_id => ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| {
                g.viewable_channels
                    .get(&th.parent_id)
                    .map(|p| can_view_parent(&g, p))
            })
            .map(|ok| {
                if ok {
                    Ok(())
                } else {
                    Err("You don't have access to view that thread.")
                }
            })
            .unwrap_or(Err("Couldn't verify permissions on that thread's channel.")),
        _ => Err("Pick a text channel or thread in this server that you can view."),
    }
}

async fn prompt_flag_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target_channel: GenericChannelId,
    is_red: bool,
) -> Result<Option<(ModalInteraction, String, bool)>, BotError> {
    let modal_id = format!(
        "flag_{}_modal_{}",
        if is_red { "red" } else { "yellow" },
        ctx.id()
    );
    let title = if is_red {
        "Post Red Flag"
    } else {
        "Post Yellow Flag"
    };
    let mut fields = vec![modal_note(format!(
        "Posting {} notice in <#{}>. Only staff see the reason you write below.",
        if is_red {
            "an urgent stop"
        } else {
            "a gentle reminder"
        },
        target_channel.get()
    ))];
    if is_red {
        fields.push(modal_checkbox(
            "Ping Staff Roles",
            "Notify moderator roles in the staff alert channel right away.",
            FIELD_RED_PING,
            true,
        ));
    }
    fields.push(modal_text_input(
        "Staff Reason",
        "Saved to #mod-log and staff alerts (never shown publicly in chat).",
        FIELD_FLAG_REASON,
        InputTextStyle::Paragraph,
        Some("What's happening in this channel?".into()),
        None,
        true,
        450,
    ));

    let modal = CreateModal::new(modal_id.clone(), title).components(fields);
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, FLAG_MODAL_WAIT_SECS).await?
    else {
        return Ok(None);
    };

    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(None);
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let still_mod = modal_sub.guild_id == Some(guild_id)
        && resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .is_some_and(|m| member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &gcfg));
    if !still_mod {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was posted.",
        )
        .await;
        return Ok(None);
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let Some(raw_reason) = vals.text(FIELD_FLAG_REASON) else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Please enter a reason for the flag.",
        )
        .await;
        return Ok(None);
    };
    let ping_roles = vals.checkbox(FIELD_RED_PING).unwrap_or(true);
    Ok(Some((modal_sub, raw_reason.to_string(), ping_roles)))
}

async fn execute_yellow_flag(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target_channel: GenericChannelId,
    reason: &str,
) -> Result<String, BotError> {
    let public_card = vec![container(
        Color::from_rgb(250, 204, 21),
        vec![text(
            "### 🟨 Gentle Reminder\nHey everyone, quick reminder to keep things kind and respectful in here. Let's take a breath and get the conversation back to a good place. Thanks!",
        )],
    )];

    let sent_msg = match target_channel
        .send_message(
            ctx.http(),
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post yellow flag card");
            return Ok("I couldn't post the reminder there. Make sure I have permission to send messages in that channel.".into());
        }
    };

    let safe_reason = normalize_reason(reason, 450);
    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
        ctx.author().id.get(),
        &safe_reason,
        FlagType::Yellow,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_yellow",
        None,
        Some(target_channel.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_card = ModLogCard::new(
        format!("🟨 Yellow Flag #{flag_id}"),
        Color::from_rgb(250, 204, 21),
    )
    .field("Channel", format!("<#{}>", target_channel.get()))
    .field("Moderator", format!("<@{}>", ctx.author().id.get()))
    .block("Reason", &safe_reason)
    .button(
        CreateButton::new_link(sent_msg.id.link(target_channel, Some(guild_id)).to_string())
            .label("Jump to Message"),
    )
    .button(resolve_item_button(flag_id, false));
    if let Some((ch_id, msg_id)) =
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await
    {
        let _ = db::warnings::set_warning_log_message(
            &ctx.data().pool,
            guild_id.get(),
            flag_id,
            ch_id.get(),
            msg_id.get(),
        )
        .await;
    }

    Ok(format!(
        "🟨 Posted yellow flag **#{flag_id}** in <#{}> and logged it.",
        target_channel.get()
    ))
}

async fn execute_red_flag(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target_channel: GenericChannelId,
    reason: &str,
    allow_role_ping: bool,
) -> Result<String, BotError> {
    let public_card = vec![container(
        Color::RED,
        vec![text(
            "### 🚨 Please Stop This Conversation\nThis conversation needs to stop right now. Staff have been alerted and a moderator will be here shortly.",
        )],
    )];

    let sent_msg = match target_channel
        .send_message(
            ctx.http(),
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post red flag card");
            return Ok("I couldn't post the notice there. Make sure I have permission to send messages in that channel.".into());
        }
    };

    let safe_reason = normalize_reason(reason, 450);
    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
        ctx.author().id.get(),
        &safe_reason,
        FlagType::Red,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_red",
        None,
        Some(target_channel.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let channel_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.viewable_channels
                .iter()
                .find(|c| c.id.get() == target_channel.get())
                .map(|c| c.base.name.to_string())
                .or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id.get() == target_channel.get())
                        .map(|t| t.base.name.to_string())
                })
        })
        .unwrap_or_else(|| target_channel.get().to_string());
    let invoker_name = invoker_display_name(ctx).await;

    let build_alert_container = || {
        container(
            Color::DARK_RED,
            vec![
                text(format!(
                    "### 🚨 Red Flag #{flag_id}\n**{invoker_name}** flagged <#{}> (`#{channel_name}`).",
                    target_channel.get()
                )),
                divider(),
                text(safe_v2_text(&format!("**Reason**\n{safe_reason}"), 1_500)),
                divider(),
                button_row(vec![
                    CreateButton::new_link(
                        sent_msg.id.link(target_channel, Some(guild_id)).to_string(),
                    )
                    .label("Jump to Message"),
                    resolve_item_button(flag_id, false),
                ]),
            ],
        )
    };

    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let mut notified = 0usize;
    let notify_ids = gcfg.flag_notify_user_ids.clone();
    for uid in &notify_ids {
        match UserId::new(*uid).create_dm_channel(ctx.http()).await {
            Ok(dm) => {
                if let Err(err) = dm
                    .id
                    .widen()
                    .send_message(
                        ctx.http(),
                        v2_channel_message(
                            vec![build_alert_container()],
                            CreateAllowedMentions::new(),
                        ),
                    )
                    .await
                {
                    warn!(user_id = uid, error = %err, "Could not DM staff member for red flag");
                } else {
                    notified += 1;
                }
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Could not open DM channel with staff member");
            }
        }
    }

    let alert_channel = match gcfg
        .flag_alert_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
    {
        Some(ch)
            if crate::bot::verify_channel_belongs_to_guild(
                ctx.http(),
                Some(ctx.cache()),
                guild_id.get(),
                ch.get(),
            )
            .await =>
        {
            Some(ch)
        }
        Some(ch) => {
            warn!(
                guild_id = guild_id.get(),
                channel_id = ch.get(),
                "Ignoring flag alert channel outside guild"
            );
            None
        }
        None => None,
    };
    let mod_log_channel = match gcfg
        .mod_log_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
    {
        Some(ch)
            if crate::bot::verify_channel_belongs_to_guild(
                ctx.http(),
                Some(ctx.cache()),
                guild_id.get(),
                ch.get(),
            )
            .await =>
        {
            Some(ch)
        }
        Some(ch) => {
            warn!(
                guild_id = guild_id.get(),
                channel_id = ch.get(),
                "Ignoring mod-log channel outside guild for red flag alert"
            );
            None
        }
        None => None,
    };

    let mod_roles: Vec<RoleId> = gcfg
        .flag_moderator_role_ids
        .iter()
        .copied()
        .map(RoleId::new)
        .collect();
    let should_ping_roles = allow_role_ping
        && (alert_channel.is_some() || notified < notify_ids.len() || notify_ids.is_empty());

    let build_alert_message = |with_ping: bool| {
        if with_ping && !mod_roles.is_empty() {
            let mentions = mod_roles
                .iter()
                .map(|r| format!("<@&{}>", r.get()))
                .collect::<Vec<_>>()
                .join(" ");
            let comps = vec![
                CreateComponent::TextDisplay(CreateTextDisplay::new(format!(
                    "🚨 Urgent Red Flag **#{flag_id}** needs attention: {mentions}"
                ))),
                build_alert_container(),
            ];
            v2_channel_message(comps, CreateAllowedMentions::new().roles(mod_roles.clone()))
        } else {
            v2_channel_message(vec![build_alert_container()], CreateAllowedMentions::new())
        }
    };

    let mut channel_posted = false;
    let mut role_pinged = false;
    let mut posted_to_mod_log = false;

    let mut saved_alert_msg: Option<(ChannelId, serenity::MessageId)> = None;
    let mut saved_log_msg: Option<(ChannelId, serenity::MessageId)> = None;
    if let Some(ch) = alert_channel {
        match ch
            .widen()
            .send_message(ctx.http(), build_alert_message(should_ping_roles))
            .await
        {
            Ok(sent_alert) => {
                channel_posted = true;
                role_pinged = should_ping_roles && !mod_roles.is_empty();
                if Some(ch) == mod_log_channel {
                    saved_log_msg = Some((ch, sent_alert.id));
                    posted_to_mod_log = true;
                } else {
                    saved_alert_msg = Some((ch, sent_alert.id));
                }
            }
            Err(err) => {
                warn!(channel_id = ch.get(), error = %err, "Failed to post red flag alert to dedicated alert channel");
            }
        }
    }

    if let Some(ml_ch) = mod_log_channel
        && !posted_to_mod_log
    {
        let fallback_ping = !channel_posted && should_ping_roles;
        match ml_ch
            .widen()
            .send_message(ctx.http(), build_alert_message(fallback_ping))
            .await
        {
            Ok(sent_ml) => {
                saved_log_msg = Some((ml_ch, sent_ml.id));
                if !channel_posted {
                    channel_posted = true;
                    role_pinged = fallback_ping && !mod_roles.is_empty();
                }
            }
            Err(err) => {
                warn!(channel_id = ml_ch.get(), error = %err, "Failed to post red flag alert to mod-log channel");
            }
        }
    }

    if let Some((alert_ch, alert_msg)) = saved_alert_msg {
        let _ = db::warnings::set_warning_alert_message(
            &ctx.data().pool,
            guild_id.get(),
            flag_id,
            alert_ch.get(),
            alert_msg.get(),
        )
        .await;
    }
    if let Some((log_ch, log_msg)) = saved_log_msg {
        let _ = db::warnings::set_warning_log_message(
            &ctx.data().pool,
            guild_id.get(),
            flag_id,
            log_ch.get(),
            log_msg.get(),
        )
        .await;
    }

    if notify_ids.is_empty() {
        return Ok(if channel_posted {
            if role_pinged {
                format!(
                    "🚨 Red flag **#{flag_id}** posted in <#{}>, logged, and pinged staff in the alert channel.",
                    target_channel.get()
                )
            } else {
                format!(
                    "🚨 Red flag **#{flag_id}** posted in <#{}> and posted in the staff channel.",
                    target_channel.get()
                )
            }
        } else {
            format!(
                "🚨 Red flag **#{flag_id}** posted in <#{}> and logged. ⚠️ Heads up: no staff DM recipients or staff alert channels are configured.",
                target_channel.get()
            )
        });
    }

    let fallback_note = if channel_posted && notified < notify_ids.len() {
        if role_pinged {
            " Pinged the staff channel too so it doesn't get missed."
        } else {
            " Posted in the staff channel too so it doesn't get missed."
        }
    } else if !channel_posted && notified == 0 {
        " ⚠️ Heads up: none of the staff DMs went through, and I couldn't reach a staff alert or mod-log channel."
    } else {
        ""
    };

    let staff_word = if notify_ids.len() == 1 {
        "staff member"
    } else {
        "staff members"
    };
    Ok(format!(
        "🚨 Red flag **#{flag_id}** posted in <#{}>, logged, and sent to {notified}/{} {staff_word}.{fallback_note}",
        target_channel.get(),
        notify_ids.len()
    ))
}

async fn run_flag_command(
    ctx: BotContext<'_>,
    is_red: bool,
    reason: Option<String>,
    channel: Option<GenericChannelId>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_channel = channel.unwrap_or_else(|| ctx.channel_id());
    if let Err(msg) = can_mod_flag_channel(ctx, guild_id, target_channel).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }
    if let Some(r) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let reply = if is_red {
            execute_red_flag(ctx, guild_id, target_channel, r, true).await?
        } else {
            execute_yellow_flag(ctx, guild_id, target_channel, r).await?
        };
        ctx.say(reply).await?;
        return Ok(());
    }
    if let Some((modal_sub, modal_reason, ping_roles)) =
        prompt_flag_modal(ctx, guild_id, target_channel, is_red).await?
    {
        let res = if is_red {
            execute_red_flag(ctx, guild_id, target_channel, &modal_reason, ping_roles).await
        } else {
            execute_yellow_flag(ctx, guild_id, target_channel, &modal_reason).await
        };
        let reply = res.unwrap_or_else(|err| {
            error!(error = %err, is_red, "Failed to post flag from modal");
            "Couldn't post the flag right now. Please try again in a moment.".into()
        });
        reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    }
    Ok(())
}

/// Post a gentle reminder in chat to help cool down a tense conversation.
#[poise::command(slash_command, guild_only)]
pub async fn yellow(
    ctx: BotContext<'_>,
    #[description = "Staff-only note for the log (leave blank to open a form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Channel or thread to flag (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
) -> Result<(), BotError> {
    run_flag_command(ctx, false, reason, channel).await
}

/// Post an urgent stop notice in chat and alert staff right away.
#[poise::command(slash_command, guild_only)]
pub async fn red(
    ctx: BotContext<'_>,
    #[description = "Staff-only reason for the alert (leave blank to open a form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Channel or thread to flag (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
) -> Result<(), BotError> {
    run_flag_command(ctx, true, reason, channel).await
}
