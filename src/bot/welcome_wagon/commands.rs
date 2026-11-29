use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, CreateMessage, Member, RoleId,
};
use tracing::{error, info};

use crate::bot::moderation::resolve_live_member;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, revoked_access_card,
    safe_v2_text, send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;

use super::{has_welcome_wagon_permission, member_has_welcome_wagon_permission};

const NEW_MEMBERS_PER_PAGE: usize = 12;

fn render_newmembers_card<'a>(
    all_members: &[(u64, String, i64, Option<i64>)],
    threshold: i64,
    ready_only: bool,
    page: usize,
    controls: Option<(&str, &str, &str, &str)>,
) -> (Vec<CreateComponent<'a>>, usize, usize) {
    let total_all = all_members.len();
    let ready_count = all_members.iter().filter(|m| m.2 >= threshold).count();
    let filtered: Vec<&(u64, String, i64, Option<i64>)> = all_members
        .iter()
        .filter(|m| !ready_only || m.2 >= threshold)
        .collect();

    let total_pages = filtered.len().div_ceil(NEW_MEMBERS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * NEW_MEMBERS_PER_PAGE;
    let slice = &filtered[start.min(filtered.len())..];
    let page_items = &slice[..slice.len().min(NEW_MEMBERS_PER_PAGE)];

    let body = if page_items.is_empty() {
        if ready_only {
            format!(
                "None of the **{total_all}** New In Town members have reached the **{threshold}-message** threshold yet."
            )
        } else {
            "No members are currently \"New In Town\".".to_string()
        }
    } else {
        let joined = page_items
            .iter()
            .map(|(uid, name, msg_count, joined)| {
                let badge = if *msg_count >= threshold { "✅ " } else { "" };
                let joined_str = joined
                    .map(|ts| format!(" · joined <t:{ts}:R>"))
                    .unwrap_or_default();
                format!(
                    "{badge}**{name}** (<@{uid}>) — **{msg_count}/{threshold}** msgs{joined_str}"
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_300)
    };

    let mode_tag = if ready_only {
        "Ready for Graduation"
    } else {
        "All New Members"
    };
    let mut children = vec![
        text(format!(
            "## 🌱 New Members Activity — {mode_tag}\n**{ready_count} / {total_all}** ready · Graduation threshold: **{threshold} msgs**"
        )),
        divider(),
        text(body),
    ];

    if let Some((toggle_id, prev_id, ind_id, next_id)) = controls {
        let mut row = vec![
            CreateButton::new(toggle_id.to_string())
                .label(if ready_only { "Show All" } else { "Ready Only" })
                .style(if ready_only {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                }),
        ];
        if total_pages > 1 {
            row.push(
                CreateButton::new(prev_id.to_string())
                    .label("◀ Prev")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page <= 1),
            );
            row.push(
                CreateButton::new(ind_id.to_string())
                    .label(format!("Page {current_page} / {total_pages}"))
                    .style(ButtonStyle::Secondary)
                    .disabled(true),
            );
            row.push(
                CreateButton::new(next_id.to_string())
                    .label("Next ▶")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page >= total_pages),
            );
        }
        children.push(divider());
        children.push(button_row(row));
        children.push(text(
            "-# Use `/graduate @member` to graduate ready members · Controls close after 2m idle.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Use `/graduate @member` to graduate ready members."
        )));
    }

    (
        vec![container(Color::DARK_GREEN, children)],
        current_page,
        total_pages,
    )
}

/// List "New In Town" members with interactive V2 pagination and Ready filter.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(
    ctx: BotContext<'_>,
    #[description = "Show only members who have reached the graduation threshold"]
    ready_only: Option<bool>,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(ctx.data().config.welcome_graduation_threshold);

    let role_id = RoleId::new(new_in_town_id);
    let members: Vec<(u64, String, Option<i64>)> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            guild
                .members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| {
                    (
                        m.user.id.get(),
                        m.display_name().to_string(),
                        m.joined_at.map(|ts| ts.unix_timestamp()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    if members.is_empty() {
        ctx.say("No members are currently \"New In Town\".").await?;
        return Ok(());
    }

    let counts = db::activity::get_all_message_counts(&ctx.data().pool).await?;
    let mut enriched: Vec<(u64, String, i64, Option<i64>)> = members
        .into_iter()
        .map(|(uid, name, joined)| {
            let msg_count = counts.get(&uid).copied().unwrap_or(0);
            (uid, name, msg_count, joined)
        })
        .collect();
    enriched.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });

    let inv_id = ctx.id();
    let toggle_id = format!("newm_toggle_{inv_id}");
    let prev_id = format!("newm_prev_{inv_id}");
    let ind_id = format!("newm_ind_{inv_id}");
    let next_id = format!("newm_next_{inv_id}");

    let mut only_ready = ready_only.unwrap_or(false);
    let (components, mut current_page, mut total_pages) = render_newmembers_card(
        &enriched,
        threshold,
        only_ready,
        1,
        Some((&toggle_id, &prev_id, &ind_id, &next_id)),
    );
    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let t_f = toggle_id.clone();
    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == t_f || cid == p_f || cid == n_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let state = ctx.data();
    let mut revoked = false;
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the staff member who ran `/newmembers` can use these controls.",
            );
            continue;
        }
        let still_allowed = comp.guild_id == Some(guild_id)
            && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                .await
                .is_some_and(|m| {
                    member_has_welcome_wagon_permission(ctx.cache(), guild_id, &m, &state)
                });
        if !still_allowed {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Your Welcome Wagon permissions changed; please run `/newmembers` again.",
            );
            revoked = true;
            break;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == toggle_id {
            only_ready = !only_ready;
            current_page = 1;
        } else if cid == prev_id {
            current_page = current_page.saturating_sub(1).max(1);
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
        }

        let (updated, p, tp) = render_newmembers_card(
            &enriched,
            threshold,
            only_ready,
            current_page,
            Some((&toggle_id, &prev_id, &ind_id, &next_id)),
        );
        current_page = p;
        total_pages = tp;
        let _ = update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new()).await;
    }

    let still_allowed_on_exit = !revoked
        && ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| g.members.get(&caller_id).cloned())
            .is_some_and(|m| {
                member_has_welcome_wagon_permission(ctx.cache(), guild_id, &m, &state)
            });

    if !still_allowed_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card(
                "Your Welcome Wagon permissions changed; this view has been closed.",
            ),
            CreateAllowedMentions::new(),
        )
        .await;
    } else {
        let (final_card, _, _) =
            render_newmembers_card(&enriched, threshold, only_ready, current_page, None);
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

/// Graduate a member by removing their "New In Town" role.
#[poise::command(slash_command, guild_only)]
pub async fn graduate(
    ctx: BotContext<'_>,
    #[description = "Member to graduate from New In Town"] member: Member,
    #[description = "Post a public celebration in this channel (default: false)"] announce: Option<
        bool,
    >,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let role_id = RoleId::new(new_in_town_id);
    if !member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "{} is not currently in the \"New In Town\" program.",
                    member.display_name()
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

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
        ctx.say(
            "Could not remove the New In Town role—please verify the bot's Manage Roles permission and role hierarchy.",
        )
        .await?;
        return Ok(());
    }

    let _ = db::graduations::remove_from_queue(&ctx.data().pool, member.user.id.get() as i64).await;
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

    info!(
        graduated = %member.display_name(),
        by = %ctx.author().name,
        "Member graduated via slash command"
    );

    if announce.unwrap_or(false) {
        let _ = ctx
            .channel_id()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(format!(
                        "🎓 Congratulations <@{}> (**{}**) on graduating from New In Town!",
                        member.user.id.get(),
                        member.display_name()
                    ))
                    .allowed_mentions(CreateAllowedMentions::new().users(vec![member.user.id])),
            )
            .await;
    }

    ctx.say(format!(
        "🎓 **{}** (<@{}>) has been successfully graduated!",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

/// Restore the "New In Town" role to a member (undo an accidental graduation).
#[poise::command(slash_command, guild_only)]
pub async fn ungraduate(
    ctx: BotContext<'_>,
    #[description = "Member to restore to the New In Town program"] member: Member,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("Bot accounts cannot be enrolled in the New In Town program.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if ctx
        .data()
        .config
        .approval_unapproved_role_id
        .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Cannot assign New In Town to an unapproved member—approve them first.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let role_id = RoleId::new(new_in_town_id);
    if member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** already has the \"New In Town\" role.",
                    member.display_name()
                ))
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
            Some("Restored to New In Town via /ungraduate."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to ungraduate member");
        ctx.say("Could not restore the New In Town role—please verify bot permissions.")
            .await?;
        return Ok(());
    }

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

    ctx.say(format!(
        "↩️ Restored **{}** (<@{}>) to **New In Town**.",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}
