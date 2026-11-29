use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, ComponentInteraction, CreateActionRow, CreateAllowedMentions,
    CreateButton, CreateEmbed, CreateEmbedFooter, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, EditInteractionResponse, EditMember, GuildId,
    Member, Permissions, RoleId, Timestamp, User, UserId,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::db::warnings::{FlagType, WarningFilter};
use crate::serde_snowflake::{
    format_discord_timestamp, from_db_id, normalize_reason, parse_snowflake, tail_chars,
    truncate_chars,
};
use crate::state::AppState;

pub const BTN_RESOLVE_FLAG_PREFIX: &str = "resolve_flag_";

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

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum TimeoutUnit {
    #[name = "Minutes"]
    Minutes,
    #[name = "Hours"]
    Hours,
    #[name = "Days"]
    Days,
}

impl TimeoutUnit {
    /// Convert to duration in seconds (up to Discord's 28-day ceiling, clamping exact `28 Days`
    /// slightly under 28 days so clock/network latency never triggers a Discord 400).
    fn to_seconds(self, amount: i64) -> Option<i64> {
        let factor = match self {
            TimeoutUnit::Minutes => 60,
            TimeoutUnit::Hours => 3_600,
            TimeoutUnit::Days => 86_400,
        };
        let total = amount.checked_mul(factor)?;
        const MAX_28_DAYS_SECS: i64 = 28 * 86_400;
        if !(60..=MAX_28_DAYS_SECS).contains(&total) {
            return None;
        }
        Some(total.min(MAX_28_DAYS_SECS - 30))
    }

    fn format_human(self, amount: i64) -> String {
        let label = match self {
            TimeoutUnit::Minutes => {
                if amount == 1 {
                    "minute"
                } else {
                    "minutes"
                }
            }
            TimeoutUnit::Hours => {
                if amount == 1 {
                    "hour"
                } else {
                    "hours"
                }
            }
            TimeoutUnit::Days => {
                if amount == 1 {
                    "day"
                } else {
                    "days"
                }
            }
        };
        format!("{amount} {label}")
    }
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagStatusFilter {
    #[name = "Active Only"]
    Active,
    #[name = "Resolved Only"]
    Resolved,
    #[name = "All"]
    All,
}

/// Check whether a guild member is a configured moderator, Guild Owner, Administrator,
/// or holds Discord's `MODERATE_MEMBERS` permission.
pub fn member_is_staff_moderator(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &Member,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }

    let has_discord_mod = cache
        .guild(guild_id)
        .map(|g| {
            let perms = g.member_permissions(member);
            g.owner_id == member.user.id
                || perms.administrator()
                || perms.contains(Permissions::MODERATE_MEMBERS)
        })
        .unwrap_or(false);
    if has_discord_mod {
        return true;
    }

    let allowed = &state.config.flag_moderator_role_ids;
    member.roles.iter().any(|r| allowed.contains(&r.get()))
}

/// Check whether the invoking user is a configured moderator or server administrator.
pub async fn is_staff_moderator(ctx: BotContext<'_>) -> bool {
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    member_is_staff_moderator(ctx.cache(), guild_id, &member, ctx.data())
}

/// Resolve the invoker's server nickname (falling back to global display name).
pub async fn invoker_display_name(ctx: BotContext<'_>) -> String {
    ctx.author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string())
}

/// Persistent one-click `"Resolve Flag"` action row for mod-log and alert embeds.
pub fn resolve_flag_button_row(flag_id: i64) -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}"))
            .label(format!("Resolve Flag #{flag_id}"))
            .style(ButtonStyle::Success),
    ])
}

/// Pure cached role-hierarchy check shared by Discord slash commands and Dashboard API endpoints.
pub(crate) fn check_member_hierarchy_in_guild(
    guild: &serenity::Guild,
    actor_id: UserId,
    target: &Member,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    if target.user.id == actor_id {
        return Err("You cannot run moderation actions on yourself.");
    }
    if target.user.bot {
        return Err("You cannot issue moderation warnings against a bot.");
    }
    if target.user.id == guild.owner_id {
        return Err("You cannot moderate the server owner.");
    }

    // Match Discord's exact role-hierarchy tie-breaker: higher `position` wins; on equal
    // `position` (common for freshly created roles), lower `RoleId` (older role) ranks higher.
    let top_rank = |roles: &[RoleId]| -> (u16, std::cmp::Reverse<u64>) {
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
    let actor_is_owner = actor_id == guild.owner_id || bot_owner_ids.contains(&actor_id.get());
    if !actor_is_owner {
        let Some(actor_member) = guild.members.get(&actor_id) else {
            return Err("Could not verify your server roles.");
        };
        if top_rank(&actor_member.roles) <= target_rank {
            return Err("You cannot moderate a member with an equal or higher role.");
        }
    }

    Ok(())
}

/// Verify hierarchy safety before taking action against a target member.
/// Fails CLOSED if guild cache metadata is temporarily unavailable.
pub(crate) async fn check_hierarchy(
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
        let top_rank = |roles: &[RoleId]| -> (u16, std::cmp::Reverse<u64>) {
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

/// Resolve effective `mod_log_channel_id` respecting DB overrides and explicit admin clearing.
pub async fn resolve_mod_log_channel(state: &AppState, guild_id: GuildId) -> Option<ChannelId> {
    let settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let id = match &settings {
        Some(s) => s.resolve_opt_u64(
            s.mod_log_channel_id,
            "mod_log_channel_id",
            state.config.mod_log_channel_id,
        ),
        None => state.config.mod_log_channel_id,
    };
    id.and_then(std::num::NonZeroU64::new).map(ChannelId::from)
}

/// Post an audit embed to the guild's configured `mod_log_channel_id` (if valid & set).
pub async fn send_mod_log(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    embed: CreateEmbed,
) {
    send_mod_log_with_components(http, state, guild_id, embed, vec![]).await;
}

/// Post an audit embed with optional interactive components (e.g., Resolve Flag button) to `#mod-log`.
pub async fn send_mod_log_with_components(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    embed: CreateEmbed,
    components: Vec<CreateActionRow>,
) {
    if let Some(ch_id) = resolve_mod_log_channel(state, guild_id).await {
        let mut msg = CreateMessage::new()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new());
        if !components.is_empty() {
            msg = msg.components(components);
        }
        if let Err(err) = ch_id.send_message(http, msg).await {
            warn!(channel_id = ch_id.get(), error = %err, "Failed to post to mod log channel");
        }
    }
}

/// Handle one-click `resolve_flag_<id>` button interactions from `#mod-log` or `/red` alerts.
pub async fn handle_resolve_flag_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    state: &AppState,
) {
    let Some(id_str) = component
        .data
        .custom_id
        .strip_prefix(BTN_RESOLVE_FLAG_PREFIX)
    else {
        return;
    };
    let Ok(flag_id) = id_str.parse::<i64>() else {
        return;
    };
    let Some(guild_id_raw) = state.config.guild_id else {
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);

    if let Err(err) = component
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer resolve-flag button");
        return;
    }

    // Verify the clicking user is a moderator in the configured guild (works in both guild & DM clicks!).
    let member = match guild_id.member(&ctx.http, component.user.id).await {
        Ok(m) => m,
        Err(_) => {
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content("You must be a staff moderator in the server to resolve flags."),
                )
                .await;
            return;
        }
    };
    if !member_is_staff_moderator(&ctx.cache, guild_id, &member, state) {
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("You do not have permission to resolve flags."),
            )
            .await;
        return;
    }

    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content(format!("Flag/warning `#{flag_id}` was not found.")),
                )
                .await;
            return;
        }
        Err(err) => {
            error!(error = %err, "Failed to load flag during button resolve");
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new().content("Database error resolving flag."),
                )
                .await;
            return;
        }
    };

    let disable_stale_button = |label: String| {
        CreateActionRow::Buttons(vec![
            CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}_done"))
                .label(truncate_chars(&label, 80))
                .style(ButtonStyle::Secondary)
                .disabled(true),
        ])
    };

    if !existing.is_active {
        let _ = component
            .message
            .clone()
            .edit(
                &ctx.http,
                serenity::EditMessage::new()
                    .components(vec![disable_stale_button("Already Resolved".to_string())]),
            )
            .await;
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content(format!(
                    "ℹ️ Flag/warning **#{flag_id}** is already resolved."
                )),
            )
            .await;
        return;
    }

    let updated = db::warnings::resolve_warning(
        &state.pool,
        guild_id_raw,
        flag_id,
        component.user.id.get(),
        Some("Resolved via alert button"),
    )
    .await
    .unwrap_or(false);

    if !updated {
        let _ = component
            .message
            .clone()
            .edit(
                &ctx.http,
                serenity::EditMessage::new()
                    .components(vec![disable_stale_button("Already Resolved".to_string())]),
            )
            .await;
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content(format!(
                    "ℹ️ Flag/warning **#{flag_id}** was already resolved."
                )),
            )
            .await;
        return;
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id_raw,
        "flag_resolved",
        target_uid,
        target_cid,
        component.user.id.get(),
        &format!("Resolved flag/warning #{flag_id} via alert button"),
    )
    .await;

    // Disable the button on the alert message so other staff immediately see it was handled.
    let disabled_row = disable_stale_button(format!("Resolved by {}", member.display_name()));
    let _ = component
        .message
        .clone()
        .edit(
            &ctx.http,
            serenity::EditMessage::new().components(vec![disabled_row]),
        )
        .await;

    let mut log_embed = CreateEmbed::new()
        .title(format!("✅ Flag/Warning #{flag_id} Resolved"))
        .color(Color::DARK_GREEN)
        .field(
            "Resolved By",
            format!("<@{}>", component.user.id.get()),
            true,
        );
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed.field(
        "Original Reason",
        normalize_reason(&existing.reason, 400),
        false,
    );
    send_mod_log(&ctx.http, state, guild_id, log_embed).await;

    let _ = component
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(format!(
                "✅ Marked flag/warning **#{flag_id}** as resolved."
            )),
        )
        .await;
}

async fn autocomplete_active_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let rows = db::warnings::list_warnings(&ctx.data().pool, guild_id.get(), true, 25)
        .await
        .unwrap_or_default();
    let needle = partial.trim().to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice> = rows
        .into_iter()
        .filter(|w| {
            needle.is_empty()
                || w.id.to_string().contains(&needle)
                || w.reason.to_lowercase().contains(&needle)
        })
        .take(25)
        .map(|w| {
            let label = truncate_chars(
                &format!("#{} [{}] {}", w.id, w.warning_type.to_uppercase(), w.reason),
                95,
            );
            serenity::AutocompleteChoice::new(label, w.id)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Issue a yellow or red warning to a member, record it, show prior warning counts, and DM them.
#[poise::command(slash_command, guild_only)]
pub async fn warn(
    ctx: BotContext<'_>,
    #[description = "Member to warn"] member: Member,
    #[description = "Warning severity"] severity: WarningSeverity,
    #[description = "Reason for the warning"]
    #[max_length = 450]
    reason: String,
    #[description = "Send a DM notification to the member (default: true)"] notify: Option<bool>,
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

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&ctx.data().pool, guild_id.get(), member.user.id.get())
            .await
            .unwrap_or((1, 1));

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

    let should_notify = notify.unwrap_or(true);
    let dm_status = if !should_notify {
        "Skipped (notify=false)"
    } else {
        let dm_embed = CreateEmbed::new()
            .title(format!(
                "Notice from {guild_name} ({} Warning)",
                flag_type.as_str().to_uppercase()
            ))
            .description(format!("**Reason:** {safe_reason}"))
            .color(dm_color);
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .send_message(ctx.http(), CreateMessage::new().embed(dm_embed))
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    let log_embed = CreateEmbed::new()
        .title(format!("⚠️ Member Warned (#{warn_id})"))
        .color(dm_color)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Severity", flag_type.as_str().to_uppercase(), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
            true,
        )
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log_with_components(
        ctx.http(),
        ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_flag_button_row(warn_id)],
    )
    .await;

    let escalation_hint = if active_warns >= 3 {
        format!(
            " ⚠️ **Escalation notice:** member now has **{active_warns} active** ({total_warns} total) warnings."
        )
    } else {
        format!(" (History: {active_warns} active / {total_warns} total.)")
    };

    ctx.say(format!(
        "Logged **{}** warning **#{warn_id}** for **{}**. {dm_status}.{escalation_hint}",
        flag_type.as_str(),
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// View warnings for yourself, or (for moderators) for any specified user (including departed members).
#[poise::command(slash_command, guild_only)]
pub async fn warnings(
    ctx: BotContext<'_>,
    #[description = "User to inspect (moderators only; defaults to yourself)"] user: Option<User>,
    #[description = "Page number (10 warnings per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let is_mod = is_staff_moderator(ctx).await;
    if let Some(ref target) = user
        && target.id != ctx.author().id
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

    let target_id = user
        .as_ref()
        .map(|u| u.id)
        .unwrap_or_else(|| ctx.author().id);
    let display_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&target_id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| {
            user.as_ref()
                .map(|u| u.display_name().to_string())
                .unwrap_or_else(|| ctx.author().display_name().to_string())
        });

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            user_id: Some(target_id.get()),
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        if page_num == 1 {
            format!("**{display_name}** has no recorded warnings.")
        } else {
            format!("No warnings on page {page_num} (total pages: {total_pages}).")
        }
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let status = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                let mod_info = if is_mod {
                    format!(" · by <@{}>", w.moderator_id)
                } else {
                    String::new()
                };
                let res_info = match (&w.resolved_by, &w.resolution_note) {
                    (Some(rb), Some(note)) if is_mod => {
                        format!("\n  ↳ Resolved by <@{rb}>: _{}_", truncate_chars(note, 120))
                    }
                    (Some(rb), None) if is_mod => format!("\n  ↳ Resolved by <@{rb}>"),
                    _ => String::new(),
                };
                format!(
                    "**#{}** [{} · {}] {ts}{mod_info} — {}{res_info}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    status,
                    truncate_chars(&w.reason, 200)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("Warnings for {display_name} ({total} total)"))
        .description(description)
        .color(Color::ORANGE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// List channel flags and user warnings with optional filters and pagination.
#[poise::command(slash_command, guild_only)]
pub async fn flags(
    ctx: BotContext<'_>,
    #[description = "Filter by status (default: Active Only)"] status: Option<FlagStatusFilter>,
    #[description = "Filter by severity"] severity: Option<WarningSeverity>,
    #[description = "Page number (15 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let active_only = match status.unwrap_or(FlagStatusFilter::Active) {
        FlagStatusFilter::Active => Some(true),
        FlagStatusFilter::Resolved => Some(false),
        FlagStatusFilter::All => None,
    };
    let sev_str = severity.map(|s| FlagType::from(s).as_str());
    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 15i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            active_only,
            severity: sev_str,
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        "✅ No matching flags or warnings found!".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let scope = match (w.user_id, w.channel_id) {
                    (Some(uid), Some(cid)) => format!("User <@{uid}> in <#{cid}>"),
                    (Some(uid), None) => format!("User <@{uid}>"),
                    (None, Some(cid)) => format!("Channel <#{cid}>"),
                    _ => "Server".to_string(),
                };
                let state_tag = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                format!(
                    "**#{}** [{} · {state_tag}] {scope} · by <@{}> ({ts}) — {}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    w.moderator_id,
                    truncate_chars(&w.reason, 140),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("🚩 Flags & Warnings ({total} matching)"))
        .description(description)
        .color(Color::RED)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages} · Use /resolve-flag or /reopen-flag"
        )));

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
#[poise::command(slash_command, guild_only, rename = "resolve-flag")]
pub async fn resolve_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the active flag or warning to resolve"]
    #[autocomplete = "autocomplete_active_flags"]
    id: i64,
    #[description = "Optional resolution note explaining what action was taken"]
    #[max_length = 300]
    note: Option<String>,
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

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("No flag or warning exists with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    if !existing.is_active {
        ctx.say(format!("Flag/warning **#{id}** is already resolved."))
            .await?;
        return Ok(());
    }

    let cleaned_note = note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    let resolved = db::warnings::resolve_warning(
        &ctx.data().pool,
        guild_id.get(),
        id,
        ctx.author().id.get(),
        cleaned_note.as_deref(),
    )
    .await?;

    if !resolved {
        ctx.say(format!("Flag/warning **#{id}** was already resolved."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_reason = match &cleaned_note {
        Some(n) => format!("Resolved flag/warning #{id}: {n}"),
        None => format!("Resolved flag/warning #{id}"),
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_resolved",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &audit_reason,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("✅ Flag/Warning #{id} Resolved"))
        .color(Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", ctx.author().id.get()), true)
        .field(
            "Original Reason",
            truncate_chars(&existing.reason, 400),
            false,
        );
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    if let Some(n) = &cleaned_note {
        log_embed = log_embed.field("Resolution Note", n, false);
    }
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("✅ Marked flag/warning **#{id}** as resolved."))
        .await?;
    Ok(())
}

/// Reopen a previously resolved channel flag or user warning by its ID.
#[poise::command(slash_command, guild_only, rename = "reopen-flag")]
pub async fn reopen_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the resolved flag or warning to reopen"] id: i64,
    #[description = "Optional reason for reopening"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to reopen flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("No flag or warning exists with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    if existing.is_active {
        ctx.say(format!("Flag/warning **#{id}** is already active."))
            .await?;
        return Ok(());
    }

    let reopened = db::warnings::reopen_warning(&ctx.data().pool, guild_id.get(), id).await?;
    if !reopened {
        ctx.say(format!("Could not reopen flag/warning **#{id}**."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let note = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Reopened flag/warning #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| format!("Reopened flag/warning #{id}"));

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_reopened",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &note,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("🔁 Flag/Warning #{id} Reopened"))
        .color(Color::ORANGE)
        .field("Reopened By", format!("<@{}>", ctx.author().id.get()), true);
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed
        .field(
            "Original Reason",
            normalize_reason(&existing.reason, 400),
            false,
        )
        .field("Details", &note, false);
    send_mod_log_with_components(
        ctx.http(),
        ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_flag_button_row(id)],
    )
    .await;

    ctx.say(format!("🔁 Reopened flag/warning **#{id}**."))
        .await?;
    Ok(())
}

/// Remove (expunge) a mistaken warning or flag by its ID.
#[poise::command(slash_command, guild_only)]
pub async fn delwarn(
    ctx: BotContext<'_>,
    #[description = "ID of the warning or flag to delete"] id: i64,
    #[description = "Reason for removing this record"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to delete warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(deleted) =
        db::warnings::soft_delete_warning(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("No warning or flag found with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    let target_uid = deleted.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = deleted.channel_id.and_then(from_db_id).map(|n| n.get());
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Removed warning #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| {
            format!(
                "Removed warning #{id} ({})",
                truncate_chars(&deleted.reason, 200)
            )
        });

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "warn_deleted",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &why,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("🗑️ Warning/Flag #{id} Removed"))
        .color(Color::DARK_GREY)
        .field("Removed By", format!("<@{}>", ctx.author().id.get()), true);
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed.field(
        "Original Reason",
        normalize_reason(&deleted.reason, 400),
        false,
    );
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "🗑️ Removed warning/flag **#{id}** from active records."
    ))
    .await?;
    Ok(())
}

/// Temporarily time out a member (e.g., 10 Minutes, 2 Hours, or 7 Days; max 28 days).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MODERATE_MEMBERS",
    required_bot_permissions = "MODERATE_MEMBERS",
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn timeout(
    ctx: BotContext<'_>,
    #[description = "Member to time out"] member: Member,
    #[description = "Duration amount (e.g. 10, 2, 7)"]
    #[min = 1]
    #[max = 40320]
    duration: i64,
    #[description = "Time unit (defaults to Minutes)"] unit: Option<TimeoutUnit>,
    #[description = "Reason for the timeout"]
    #[max_length = 450]
    reason: String,
    #[description = "Send a DM notification to the member (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let unit = unit.unwrap_or(TimeoutUnit::Minutes);
    let Some(total_seconds) = unit.to_seconds(duration) else {
        ctx.send(
            poise::CreateReply::default()
                .content("Timeout duration must be between 1 minute and 28 days.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let human_dur = unit.format_human(duration);
    let until_dt = Utc::now() + Duration::seconds(total_seconds);
    let until_unix = until_dt.timestamp();
    let until_ts = Timestamp::from_unix_timestamp(until_unix)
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

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    let dm_status = if !notify.unwrap_or(true) {
        "Skipped (notify=false)"
    } else {
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .say(
                    ctx.http(),
                    format!(
                        "You have been timed out in **{guild_name}** for **{human_dur}** (expires <t:{until_unix}:R>).\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("{human_dur} — {safe_reason}"),
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔇 Member Timed Out")
        .color(Color::ORANGE)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field(
            "Duration",
            format!("{human_dur} (ends <t:{until_unix}:R>)"),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    info!(target = %member.display_name(), total_seconds, by = %ctx.author().name, "Timed out member");
    ctx.say(format!(
        "🔇 Timed out **{}** for **{human_dur}** (expires <t:{until_unix}:R>). {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Remove an active timeout from a member early.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MODERATE_MEMBERS",
    required_bot_permissions = "MODERATE_MEMBERS",
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn untimeout(
    ctx: BotContext<'_>,
    #[description = "Member whose timeout should be lifted"] member: Member,
    #[description = "Optional reason for lifting the timeout"]
    #[max_length = 450]
    reason: Option<String>,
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
    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Timeout lifted early".to_string());

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .enable_communication()
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to lift timeout");
        ctx.say("Could not remove timeout—verify the bot has Moderate Members permission.")
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "untimeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔊 Member Timeout Lifted")
        .color(Color::DARK_GREEN)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "🔊 Removed timeout from **{}**.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Kick a member from the server (DMs member before kicking so the notice can actually be delivered).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "KICK_MEMBERS",
    required_bot_permissions = "KICK_MEMBERS",
    default_member_permissions = "KICK_MEMBERS"
)]
pub async fn kick(
    ctx: BotContext<'_>,
    #[description = "Member to kick"] member: Member,
    #[description = "Reason for kicking the member"]
    #[max_length = 450]
    reason: String,
    #[description = "Send a DM before kicking (default: true)"] notify: Option<bool>,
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

    // DM BEFORE kicking so the bot still shares a mutual guild with the member.
    let dm_status = if !notify.unwrap_or(true) {
        "Skipped (notify=false)"
    } else {
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .say(
                    ctx.http(),
                    format!(
                        "You have been kicked from **{guild_name}**.\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    if let Err(err) = guild_id
        .kick_with_reason(ctx.http(), member.user.id, &safe_reason)
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to kick member");
        ctx.say("Could not kick member—verify the bot has Kick Members permission.")
            .await?;
        return Ok(());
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
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "👢 Kicked **{}**. {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Ban a user from the server (works even if the user has already left the server).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn ban(
    ctx: BotContext<'_>,
    #[description = "User to ban (supports users who already left via ID)"] user: User,
    #[description = "Reason for banning the user"]
    #[max_length = 450]
    reason: String,
    #[description = "Days of recent messages to delete (0–7)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
    #[description = "Attempt to DM before banning if still in server (default: true)"]
    notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You cannot ban yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.id == ctx.framework().bot_id() {
        ctx.send(
            poise::CreateReply::default()
                .content("You cannot ban the bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    // If the user is currently in the guild, enforce full role hierarchy checks.
    // Fail CLOSED on any transient Discord error (only treat HTTP 404 Not Found as a hackban!).
    let current_member = match guild_id.member(ctx.http(), user.id).await {
        Ok(member) => Some(member),
        Err(serenity::Error::Http(ref http_err))
            if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            None
        }
        Err(err) => {
            warn!(user_id = user.id.get(), error = %err, "Failed to verify target membership before /ban");
            ctx.say("Could not verify that user's current server membership and role hierarchy due to a Discord API error. Please try again.")
                .await?;
            return Ok(());
        }
    };
    if let Some(ref m) = current_member
        && let Err(msg) = check_hierarchy(ctx, guild_id, m).await
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let safe_reason = normalize_reason(&reason, 450);
    let dmd = delete_days.unwrap_or(0);
    let display_name = current_member
        .as_ref()
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| user.display_name().to_string());
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    let dm_status = if !notify.unwrap_or(true) || current_member.is_none() {
        if current_member.is_none() {
            "User not in server (hackban)"
        } else {
            "Skipped (notify=false)"
        }
    } else {
        let sent = match user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .say(
                    ctx.http(),
                    format!(
                        "You have been banned from **{guild_name}**.\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    if let Err(err) = guild_id
        .ban_with_reason(ctx.http(), user.id, dmd, &safe_reason)
        .await
    {
        error!(user_id = user.id.get(), error = %err, "Failed to ban user");
        ctx.say("Could not ban user—verify the bot has Ban Members permission.")
            .await?;
        return Ok(());
    }

    let audit_reason = if dmd > 0 {
        format!("{safe_reason} (deleted {dmd}d of messages)")
    } else {
        safe_reason.clone()
    };
    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "ban",
        Some(user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &audit_reason,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title("🔨 User Banned")
        .color(Color::DARK_RED)
        .field(
            "User",
            format!("{display_name} (`{}`)", user.id.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    if dmd > 0 {
        log_embed = log_embed.field("Message Purge", format!("{dmd} day(s)"), true);
    }
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    let purge_note = if dmd > 0 {
        format!(" (purged {dmd}d of messages)")
    } else {
        String::new()
    };
    ctx.say(format!(
        "🔨 Banned **{display_name}** (`{}`){purge_note}. {dm_status}.",
        user.id.get()
    ))
    .await?;
    Ok(())
}

/// Unban a user by their Discord user ID.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn unban(
    ctx: BotContext<'_>,
    #[description = "Discord User ID to unban"] user_id: String,
    #[description = "Reason for unbanning"]
    #[max_length = 450]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let uid_nz = match parse_snowflake(&user_id) {
        Ok(id) => id,
        Err(msg) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!("Invalid user ID: {msg}"))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.defer_ephemeral().await?;
    let uid = UserId::from(uid_nz);
    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Unbanned by staff".to_string());

    if let Err(err) = ctx
        .http()
        .remove_ban(guild_id, uid, Some(&safe_reason))
        .await
    {
        error!(user_id = uid.get(), error = %err, "Failed to unban user");
        ctx.say(format!(
            "Could not unban `{}` — verify the user is currently banned and the bot has Ban Members permission.",
            uid.get()
        ))
        .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "unban",
        Some(uid.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔓 User Unbanned")
        .color(Color::DARK_GREEN)
        .field(
            "User ID",
            format!("`{}` (<@{}>)", uid.get(), uid.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("🔓 Unbanned user `{}`.", uid.get()))
        .await?;
    Ok(())
}

/// Add a private staff note to any user's profile (including departed members).
#[poise::command(slash_command, guild_only)]
pub async fn note(
    ctx: BotContext<'_>,
    #[description = "User to annotate"] user: User,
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

    let trimmed = text.trim();
    if trimmed.is_empty() {
        ctx.send(
            poise::CreateReply::default()
                .content("Staff note text cannot be blank.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_text = truncate_chars(trimmed, 450);
    let author_name = invoker_display_name(ctx).await;
    let target_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string());

    let inserted = db::notes::add_note(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        &author_name,
        &safe_text,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note",
        Some(user.id.get()),
        None,
        ctx.author().id.get(),
        &safe_text,
    )
    .await?;

    ctx.say(format!(
        "📝 Added staff note **#{}** to **{target_name}**.",
        inserted.id
    ))
    .await?;
    Ok(())
}

/// View private staff notes for any user (including departed members).
#[poise::command(slash_command, guild_only)]
pub async fn notes(
    ctx: BotContext<'_>,
    #[description = "User whose staff notes to inspect"] user: User,
    #[description = "Page number (10 notes per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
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

    let target_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string());

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let rows = db::notes::list_notes(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        per_page,
        offset,
    )
    .await?;
    let total = db::notes::count_notes(&ctx.data().pool, guild_id.get(), user.id.get()).await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let legacy_notes = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get())
        .await?
        .map(|p| p.notes)
        .filter(|s| !s.trim().is_empty());

    let mut sections = Vec::new();
    if !rows.is_empty() {
        let formatted = rows
            .iter()
            .map(|n| {
                let ts = format_discord_timestamp(&n.created_at);
                format!(
                    "**#{}** ({ts} by <@{}>): {}",
                    n.id,
                    n.author_id,
                    truncate_chars(&n.content, 300)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(formatted);
    }
    if page_num == 1
        && let Some(legacy) = legacy_notes
    {
        sections.push(format!("**Legacy Notes:**\n{}", tail_chars(&legacy, 1200)));
    }

    let description = if sections.is_empty() {
        format!("No staff notes recorded for **{target_name}**.")
    } else {
        truncate_chars(&sections.join("\n\n"), 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("Staff Notes: {target_name} ({total} total)"))
        .description(description)
        .color(Color::BLUE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages} · Use /delnote <id> to remove a note"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Delete a staff note by its numeric ID.
#[poise::command(slash_command, guild_only)]
pub async fn delnote(
    ctx: BotContext<'_>,
    #[description = "ID of the staff note to delete"] id: i64,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to delete staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(deleted) = db::notes::delete_note(&ctx.data().pool, guild_id.get(), id).await? else {
        ctx.say(format!("No staff note found with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note_deleted",
        from_db_id(deleted.user_id).map(|n| n.get()),
        None,
        ctx.author().id.get(),
        &format!("Deleted staff note #{id}"),
    )
    .await?;

    ctx.say(format!("🗑️ Deleted staff note **#{id}**.")).await?;
    Ok(())
}

/// View combined moderation history (warnings, timeouts, kicks, bans, flags) in Discord.
#[poise::command(slash_command, guild_only)]
pub async fn modlogs(
    ctx: BotContext<'_>,
    #[description = "Optional user to filter history by"] user: Option<User>,
    #[description = "Optional action filter (e.g., warn_red, timeout, kick, ban, flag_red)"]
    #[max_length = 40]
    action: Option<String>,
    #[description = "Page number (15 entries per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view moderation logs.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 15i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::moderation::list_actions_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &ModerationLogFilter {
            action: action.as_deref(),
            target_user_id: user.as_ref().map(|u| u.id.get()),
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        "No matching moderation logs found.".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|r| {
                let ts = format_discord_timestamp(&r.created_at);
                let target = match (r.target_user_id, r.channel_id) {
                    (Some(uid), _) => format!(" <@{uid}>"),
                    (None, Some(cid)) => format!(" <#{cid}>"),
                    _ => String::new(),
                };
                format!(
                    "**`{}`**{target} · by <@{}> ({ts}) — {}",
                    r.action,
                    r.moderator_id,
                    truncate_chars(&r.reason, 130)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let title = match &user {
        Some(u) => format!("📋 Mod History: {} ({total} total)", u.display_name()),
        None => format!("📋 Server Moderation Logs ({total} total)"),
    };

    let embed = CreateEmbed::new()
        .title(title)
        .description(description)
        .color(Color::DARK_BLUE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
