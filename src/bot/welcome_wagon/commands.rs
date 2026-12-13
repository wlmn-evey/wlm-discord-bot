use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateComponent, GenericChannelId,
    GuildChannel, GuildId, Member, Permissions, RoleId, UserId,
};
use tracing::{error, info};

use crate::bot::ui::{container, divider, safe_v2_text, section_thumb, text, v2_channel_message};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::truncate_chars;
use crate::state::AppState;

use super::{
    GraduationInFlightGuard, has_welcome_wagon_permission,
    verify_discord_welcome_wagon_target_authority,
};

/// Verify `actor` has View Channel + Send Messages (or Send Messages in Threads) in `channel_id`.
/// Fails closed if the guild or channel is not in cache.
pub(super) fn actor_can_send_in_channel(
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    actor: &Member,
) -> bool {
    cache.guild(guild_id).is_some_and(|g| {
        if g.owner_id == actor.user.id {
            return true;
        }
        if let Some(ch) = g.viewable_channels.get(&ChannelId::new(channel_id.get())) {
            let perms = g.user_permissions_in(ch, actor);
            return perms.administrator()
                || perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES);
        }
        if let Some(th) = g.threads.iter().find(|t| t.id.get() == channel_id.get())
            && let Some(parent) = g.viewable_channels.get(&th.parent_id)
        {
            let perms = g.user_permissions_in(parent, actor);
            return perms.administrator()
                || perms
                    .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS);
        }
        false
    })
}

/// Resolve the default Welcome Wagon celebration channel from per-guild config (if configured).
pub async fn resolve_celebration_channel(state: &AppState, guild_id: GuildId) -> Option<ChannelId> {
    state
        .guild_config(guild_id.get())
        .await
        .welcome_celebration_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
}

/// Build a celebratory Components V2 card for graduating a member from the server's newcomer role.
pub fn build_graduation_celebration_v2<'a>(
    user_id: UserId,
    display_name: &str,
    avatar_url: String,
    personal_note: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    build_graduation_celebration_v2_with_role(
        user_id,
        display_name,
        avatar_url,
        personal_note,
        "Newcomer",
    )
}

/// Build a celebratory Components V2 card using the server's live newcomer role label.
pub fn build_graduation_celebration_v2_with_role<'a>(
    user_id: UserId,
    display_name: &str,
    avatar_url: String,
    personal_note: Option<&str>,
    newcomer_role_label: &str,
) -> Vec<CreateComponent<'a>> {
    let mut children = vec![section_thumb(
        vec![
            format!("### 🎓 Congrats, <@{}>!", user_id.get()),
            format!(
                "**{display_name}** just graduated from **{newcomer_role_label}**! So glad you're part of the community!"
            ),
        ],
        avatar_url,
        Some("Member avatar".into()),
    )];
    if let Some(note) = personal_note.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("> {}", truncate_chars(note, 300)),
            400,
        )));
    }
    vec![container(Color::GOLD, children)]
}

/// Build a single grouped celebratory Components V2 card for graduating multiple members.
pub fn build_batch_graduation_celebration_v2<'a>(
    graduates: &[(UserId, String)],
    personal_note: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    build_batch_graduation_celebration_v2_with_role(graduates, personal_note, "Newcomer")
}

/// Build a grouped celebratory Components V2 card using the server's live newcomer role label.
pub fn build_batch_graduation_celebration_v2_with_role<'a>(
    graduates: &[(UserId, String)],
    personal_note: Option<&str>,
    newcomer_role_label: &str,
) -> Vec<CreateComponent<'a>> {
    let mentions = graduates
        .iter()
        .map(|(uid, name)| format!("• **{}** (<@{}>)", name, uid.get()))
        .collect::<Vec<_>>()
        .join("\n");
    let count = graduates.len();
    let heading = if count == 1 {
        format!("### 🎓 {newcomer_role_label} Graduate!")
    } else {
        format!("### 🎓 {newcomer_role_label} Graduates!")
    };
    let mut children = vec![
        text(heading),
        text(safe_v2_text(
            &format!(
                "Please join us in congratulating our newest {} from **{newcomer_role_label}**!\n\n{mentions}",
                if count == 1 { "graduate" } else { "graduates" }
            ),
            3_200,
        )),
    ];
    if let Some(note) = personal_note.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("> {}", truncate_chars(note, 300)),
            400,
        )));
    }
    children.push(text("-# So glad you're all part of the community!"));
    vec![container(Color::GOLD, children)]
}

/// Send a warm congratulations DM to a newly graduated member.
pub async fn send_graduation_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    newcomer_role_label: &str,
    host_role_label: &str,
    personal_note: Option<&str>,
) -> bool {
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    let mut children = vec![text(format!(
        "## 🎓 Congrats on Graduating in {guild_name}!\n\
         You've officially graduated from **{newcomer_role_label}**! Thank you for jumping into the community and helping make {guild_name} feel like home."
    ))];
    if let Some(note) = personal_note.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!(
                "**Note from {host_role_label}:**\n> {}",
                truncate_chars(note, 300)
            ),
            450,
        )));
    }
    let card = vec![container(Color::GOLD, children)];
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

/// Graduate a member from the server's newcomer role.
#[poise::command(slash_command, guild_only)]
pub async fn graduate(
    ctx: BotContext<'_>,
    #[description = "Member to graduate from the newcomer role"] member: Member,
    #[description = "Post a public congrats card? (on if you pick a channel or note)"]
    announce: Option<bool>,
    #[description = "Channel to post the congrats card in (defaults to celebration channel or here)"]
    channel: Option<GuildChannel>,
    #[description = "Optional personal welcome note to include on the celebration card"]
    #[max_length = 300]
    note: Option<String>,
    #[description = "Send them a congrats DM too? (off by default)"] dm_member: Option<bool>,
) -> Result<(), BotError> {
    let gcfg = ctx.data().guild_config(member.guild_id.get()).await;
    let host_label = crate::bot::role_display_name(
        ctx.cache(),
        member.guild_id,
        gcfg.welcome_wagon_role_id,
        "Welcome Team",
    );
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "Only **{host_label}** staff and admins can use this command."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Welcome Wagon isn't configured for this server yet. Ask an admin to enable it and set the Welcome host and Newcomer roles in the Staff Dashboard.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let newcomer_label = crate::bot::role_display_name(
        ctx.cache(),
        member.guild_id,
        Some(new_in_town_id),
        "Newcomer",
    );
    let newcomer_mention = format!("<@&{new_in_town_id}>");

    if let Some(ref ch) = channel {
        if ch.base.guild_id != member.guild_id
            || !matches!(ch.base.kind, ChannelType::Text | ChannelType::News)
        {
            ctx.send(
                poise::CreateReply::default()
                    .content("Please pick a text or announcement channel in this server.")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        let can_post = ctx.author_member().await.is_some_and(|actor| {
            actor_can_send_in_channel(ctx.cache(), member.guild_id, ch.id.widen(), &actor)
        });
        if !can_post {
            ctx.send(
                poise::CreateReply::default()
                    .content("You need View Channel and Send Messages permission in that channel.")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let role_id = RoleId::new(new_in_town_id);
    let Some(actor_member) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Could not verify your server roles right now. Try again in a moment.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if let Err(msg) = verify_discord_welcome_wagon_target_authority(
        ctx.cache(),
        &ctx.data(),
        &gcfg,
        member.guild_id,
        role_id,
        &actor_member,
        &member,
        true,
    ) {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    if !member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** doesn't have the {newcomer_mention} role right now.",
                    member.display_name()
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    let Some(_in_flight_guard) =
        GraduationInFlightGuard::try_acquire(member.guild_id.get(), member.user.id.get())
    else {
        ctx.send(
            poise::CreateReply::default()
                .content("⏳ That member is already being graduated right now.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    // Always defer ephemerally so permission errors never leak publicly into chat.
    ctx.defer_ephemeral().await?;

    if let Err(err) = ctx
        .http()
        .remove_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Graduated by Welcome Wagon."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to graduate member");
        ctx.say(format!(
            "I couldn't remove the {newcomer_mention} role. Make sure I have Manage Roles and sit above it in the role list."
        ))
        .await?;
        return Ok(());
    }

    let _ = db::graduations::remove_from_queue(
        &ctx.data().pool,
        member.guild_id.get(),
        member.user.id.get() as i64,
    )
    .await;
    let _ = db::onboarding::welcome_queue::mark_welcome_graduated(
        &ctx.data().pool,
        member.guild_id.get(),
        member.user.id.get(),
    )
    .await;
    let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
        &ctx.data().pool,
        member.guild_id.get(),
        member.user.id.get(),
        "cancelled",
    )
    .await;
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "graduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Graduated via /graduate command",
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            member.guild_id.get(),
            AuditCategory::Onboarding,
            "onboarding.member_graduated",
            "Graduated member via /graduate",
        )
        .target_member(member.user.id.get(), member.display_name()),
    )
    .await;

    info!(
        graduated = %member.display_name(),
        by = %ctx.author().name,
        "Member graduated via slash command"
    );

    let clean_note = note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));
    let should_announce = announce.unwrap_or(channel.is_some() || clean_note.is_some());
    let mut extras = Vec::new();

    if should_announce {
        let (target_ch, needs_sender_perm): (GenericChannelId, bool) = if let Some(ch) = channel {
            (ch.id.widen(), false)
        } else if let Some(cfg_ch) = resolve_celebration_channel(&ctx.data(), member.guild_id)
            .await
            .filter(|ch| {
                crate::bot::channel_belongs_to_guild(ctx.cache(), member.guild_id.get(), ch.get())
            })
        {
            (cfg_ch.widen(), false)
        } else {
            (ctx.channel_id(), true)
        };
        let allowed_to_post = !needs_sender_perm
            || ctx
                .data()
                .config
                .bot_owner_ids
                .contains(&ctx.author().id.get())
            || ctx.author_member().await.is_some_and(|a| {
                actor_can_send_in_channel(ctx.cache(), member.guild_id, target_ch, &a)
            });
        if !allowed_to_post {
            extras.push("skipped celebration (you need Send Messages in this channel)".to_string());
        } else {
            let card = build_graduation_celebration_v2_with_role(
                member.user.id,
                member.display_name(),
                member.face(),
                clean_note.as_deref(),
                &newcomer_label,
            );
            if target_ch
                .send_message(
                    ctx.http(),
                    v2_channel_message(
                        card,
                        CreateAllowedMentions::new().users(vec![member.user.id]),
                    ),
                )
                .await
                .is_ok()
            {
                extras.push(format!("celebrated in <#{}>", target_ch.get()));
            } else {
                extras.push("couldn't post celebration card".to_string());
            }
        }
    }

    if dm_member.unwrap_or(false) {
        let guild_name = ctx
            .cache()
            .guild(member.guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        if send_graduation_dm_v2(
            ctx.http(),
            member.user.id,
            &guild_name,
            &newcomer_label,
            &host_label,
            clean_note.as_deref(),
        )
        .await
        {
            extras.push("DM sent".to_string());
        } else {
            extras.push("couldn't DM (DMs off)".to_string());
        }
    }

    let suffix = if extras.is_empty() {
        String::new()
    } else {
        format!(" · {}", extras.join(" · "))
    };
    ctx.say(format!(
        "🎓 Graduated **{}** (<@{}>) from {newcomer_mention}!{suffix}",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

/// Give the newcomer role back to someone (undo a graduation).
#[poise::command(slash_command, guild_only)]
pub async fn ungraduate(
    ctx: BotContext<'_>,
    #[description = "Member to restore to the newcomer role"] member: Member,
) -> Result<(), BotError> {
    let gcfg = ctx.data().guild_config(member.guild_id.get()).await;
    let host_label = crate::bot::role_display_name(
        ctx.cache(),
        member.guild_id,
        gcfg.welcome_wagon_role_id,
        "Welcome Team",
    );
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "Only **{host_label}** staff and admins can use this command."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(new_in_town_id) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Welcome Wagon isn't configured for this server yet. Ask an admin to enable it and set the Welcome host and Newcomer roles in the Staff Dashboard.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let newcomer_mention = format!("<@&{new_in_town_id}>");

    let role_id = RoleId::new(new_in_town_id);
    let Some(actor_member) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Could not verify your server roles right now. Try again in a moment.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if let Err(msg) = verify_discord_welcome_wagon_target_authority(
        ctx.cache(),
        &ctx.data(),
        &gcfg,
        member.guild_id,
        role_id,
        &actor_member,
        &member,
        false,
    ) {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    if gcfg
        .approval_unapproved_role_id
        .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "Approve them first before giving them the {newcomer_mention} role."
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    if member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** already has the {newcomer_mention} role.",
                    member.display_name()
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    if let Err(reason) =
        crate::bot::approval::check_onboarding_grant(ctx.cache(), member.guild_id, role_id, &gcfg)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(reason)
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    if let Err(err) = ctx
        .http()
        .add_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Restored to newcomer role via /ungraduate."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to ungraduate member");
        ctx.say(format!(
            "I couldn't add the {newcomer_mention} role back. Please check my role permissions."
        ))
        .await?;
        return Ok(());
    }

    let _ = db::graduations::remove_from_queue(
        &ctx.data().pool,
        member.guild_id.get(),
        member.user.id.get() as i64,
    )
    .await;
    let _ = db::onboarding::welcome_queue::mark_welcome_ungraduated(
        &ctx.data().pool,
        member.guild_id.get(),
        member.user.id.get(),
    )
    .await;
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "ungraduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Restored New In Town role via /ungraduate",
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            member.guild_id.get(),
            AuditCategory::Onboarding,
            "onboarding.member_ungraduated",
            "Restored member to New In Town via /ungraduate",
        )
        .target_member(member.user.id.get(), member.display_name()),
    )
    .await;

    ctx.say(format!(
        "↩️ Restored **{}** (<@{}>) to {newcomer_mention}.",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}
