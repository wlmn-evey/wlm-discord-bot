use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, Color, CreateAllowedMentions, Permissions, RoleId};

use crate::bot::moderation::is_staff_moderator;
use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::format_discord_timestamp;

/// Check bot health, permissions, configured channels, role order, and active staff queues.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn status(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators or admins can run `/status`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let cfg = &state.config;
    let gid = guild_id.get();
    let gcfg = state.guild_config(gid).await;
    let bot_id = ctx.framework().bot_id();
    let started_at = state.runtime.read().await.started_at;
    let uptime = Utc::now().signed_duration_since(started_at);
    let uptime_str = format!(
        "{}d {}h {}m",
        uptime.num_days(),
        uptime.num_hours() % 24,
        uptime.num_minutes() % 60
    );
    let ping_str = match ctx.ping() {
        Some(d) => format!("{}ms", d.as_millis()),
        None => "warming up".to_string(),
    };

    let channels_to_check: Vec<(&str, Option<u64>, bool)> = vec![
        (
            "Waiting Room",
            gcfg.approval_waiting_room_channel_id,
            gcfg.approval_enabled,
        ),
        ("Mod Log", gcfg.mod_log_channel_id, true),
        ("Flag Alerts", gcfg.flag_alert_channel_id, false),
        (
            "Welcome Suggestions",
            gcfg.welcome_wagon_report_channel_id,
            false,
        ),
        ("Level-Up Channel", gcfg.level_up_channel_id, false),
        ("SAM Digest", gcfg.sam_report_channel_id, false),
    ];

    let mut issues = 0usize;
    let mut channel_lines = Vec::new();
    let mut role_lines = Vec::new();
    let mut perm_lines = Vec::new();
    let mut cache_line = "Member list still loading".to_string();
    let mut waiting_count = 0usize;
    let mut stranded_count = 0usize;

    if let Some(guild) = ctx.cache().guild(guild_id) {
        let cached_n = guild.members.len();
        let total_n = guild.member_count.get() as usize;
        cache_line = format!("{cached_n}/{total_n} members loaded");
        if total_n > 0 && cached_n * 10 < total_n * 8 {
            issues += 1;
            cache_line.push_str(" ⚠️ *(still syncing)*");
        }

        let bot_member = guild.members.get(&bot_id);
        for (label, opt_id, important) in &channels_to_check {
            match opt_id {
                None => {
                    if *important {
                        issues += 1;
                        channel_lines.push(format!("⚠️ **{label}:** Not set"));
                    } else {
                        channel_lines.push(format!("⚪ **{label}:** Not set (optional)"));
                    }
                }
                Some(cid_raw) => {
                    let cid = ChannelId::new(*cid_raw);
                    match guild.viewable_channels.get(&cid) {
                        Some(ch) => {
                            let ok = bot_member.is_none_or(|bm| {
                                let p = guild.user_permissions_in(ch, bm);
                                p.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
                            });
                            if ok {
                                channel_lines.push(format!("✅ **{label}:** <#{cid_raw}>"));
                            } else {
                                issues += 1;
                                channel_lines.push(format!(
                                    "❌ **{label}:** <#{cid_raw}> *(missing View/Send permission)*"
                                ));
                            }
                        }
                        None => {
                            issues += 1;
                            channel_lines.push(format!(
                                "❌ **{label}:** `{cid_raw}` *(deleted or hidden from bot)*"
                            ));
                        }
                    }
                }
            }
        }

        let top_rank = |roles: &[RoleId]| -> (i16, std::cmp::Reverse<u64>) {
            roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
                })
                .max()
                .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
        };
        let bot_top = bot_member
            .map(|bm| top_rank(&bm.roles))
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));

        for (label, opt_rid, required) in [
            (
                "Member",
                gcfg.approval_member_role_id,
                gcfg.approval_enabled,
            ),
            (
                "Unapproved",
                gcfg.approval_unapproved_role_id,
                gcfg.approval_enabled,
            ),
            (
                "New In Town",
                gcfg.welcome_new_in_town_role_id,
                gcfg.welcome_wagon_enabled,
            ),
            (
                "Welcome Wagon",
                gcfg.welcome_wagon_role_id,
                gcfg.welcome_wagon_enabled,
            ),
        ] {
            match opt_rid {
                None => {
                    if required {
                        issues += 1;
                        role_lines.push(format!("⚠️ **{label}:** Not configured"));
                    } else {
                        role_lines.push(format!("⚪ **{label}:** Not set (feature off)"));
                    }
                }
                Some(rid_raw) => {
                    let rid = RoleId::new(rid_raw);
                    match guild.roles.get(&rid) {
                        Some(role) => {
                            let role_rank = (role.position, std::cmp::Reverse(role.id.get()));
                            let check_order = label != "Welcome Wagon";
                            if check_order && bot_top <= role_rank {
                                issues += 1;
                                role_lines.push(format!(
                                    "❌ **{label}:** <@&{rid_raw}> *(above bot's highest role!)*"
                                ));
                            } else {
                                role_lines.push(format!("✅ **{label}:** <@&{rid_raw}>"));
                            }
                        }
                        None => {
                            issues += 1;
                            role_lines
                                .push(format!("❌ **{label}:** `{rid_raw}` *(role missing)*"));
                        }
                    }
                }
            }
        }

        if let Some(bm) = bot_member {
            let gp = guild.member_permissions(bm);
            let required_perms = [
                ("Manage Roles", Permissions::MANAGE_ROLES),
                ("Manage Nicknames", Permissions::MANAGE_NICKNAMES),
                ("Manage Channels", Permissions::MANAGE_CHANNELS),
                ("Manage Messages", Permissions::MANAGE_MESSAGES),
                ("Moderate Members", Permissions::MODERATE_MEMBERS),
                ("Kick Members", Permissions::KICK_MEMBERS),
                ("Ban Members", Permissions::BAN_MEMBERS),
                ("View Audit Log", Permissions::VIEW_AUDIT_LOG),
            ];
            let missing: Vec<&str> = required_perms
                .iter()
                .filter(|(_, p)| !gp.contains(*p))
                .map(|(n, _)| *n)
                .collect();
            if missing.is_empty() {
                perm_lines.push("✅ All core staff permissions granted.".to_string());
            } else {
                issues += missing.len();
                perm_lines.push(format!("⚠️ Missing: **{}**", missing.join(", ")));
            }
        }

        if gcfg.approval_enabled {
            let unapp_r = gcfg.approval_unapproved_role_id.map(RoleId::new);
            let member_r = gcfg.approval_member_role_id.map(RoleId::new);
            for m in guild.members.iter() {
                if m.user.bot()
                    || m.user.id == guild.owner_id
                    || m.pending()
                    || m.flags.contains(serenity::GuildMemberFlags::IS_GUEST)
                {
                    continue;
                }
                let has_restricted = m.roles.iter().any(|rid| {
                    guild
                        .roles
                        .get(rid)
                        .is_some_and(|r| crate::bot::approval::is_restricted_role_name(&r.name))
                });
                if has_restricted {
                    continue;
                }
                if unapp_r.is_some_and(|r| m.roles.contains(&r)) {
                    waiting_count += 1;
                } else if member_r.is_some_and(|r| !m.roles.contains(&r))
                    && !crate::bot::approval::is_staff_member(
                        cfg,
                        &gcfg,
                        m.user.id.get(),
                        &m.roles,
                        guild.member_permissions(m),
                    )
                {
                    stranded_count += 1;
                }
            }
        }
    } else {
        issues += 1;
    }

    let active_flags = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .unwrap_or(0);
    let active_locks = db::channel_locks::count_locked_channels(&state.pool, gid)
        .await
        .unwrap_or(0);
    let pending_grads = db::graduations::list_pending_graduations(&state.pool, gid)
        .await
        .map(|v| v.len())
        .unwrap_or(0);
    let tomato_summary = db::tomato::get_economy_summary(&state.pool, &gcfg.tomato_scope_key)
        .await
        .ok();
    let job_runs = db::jobs::list_guild_runs(&state.pool, gid)
        .await
        .unwrap_or_default();
    let find_job = |name: &str| {
        job_runs
            .iter()
            .find(|j| j.job_name == name)
            .map(|j| format_discord_timestamp(&j.last_run_at))
            .unwrap_or_else(|| "Never yet".to_string())
    };
    let jobs_text = format!(
        "• **Pronoun Check:** {}\n• **Welcome Suggestions:** {}\n• **Daily SAM Check:** {}",
        find_job("enforce_pronouns"),
        find_job("suggest_graduates"),
        find_job("daily_sam_appraisal"),
    );

    let (accent, status_headline) = if issues == 0 {
        (Color::DARK_GREEN, "✅ All systems healthy".to_string())
    } else {
        let word = if issues == 1 { "item" } else { "items" };
        (Color::ORANGE, format!("⚠️ {issues} {word} need attention"))
    };

    let network_label = gcfg
        .network_name
        .as_deref()
        .map(|name| format!("Network: **{name}**"))
        .unwrap_or_else(|| "Standalone server".to_string());
    let tomato_scope_label = if gcfg.share_tomato_economy {
        "shared network"
    } else {
        "server-only"
    };
    let tomato_players_part = tomato_summary
        .map(|s| format!(" ({} players)", s.total_players))
        .unwrap_or_default();
    let scope_line =
        format!("🌐 {network_label} · 🍅 Tomato: **{tomato_scope_label}**{tomato_players_part}");
    let queue_line = format!(
        "🚩 **{active_flags}** open flags · 🔒 **{active_locks}** locked channels · ⏳ **{waiting_count}** waiting (+{stranded_count} roleless) · 🎓 **{pending_grads}** queued grads"
    );

    let bot_name = state.bot_display_name(Some(gid)).await;

    let card = vec![container(
        accent,
        vec![
            text(format!(
                "## 🩺 {bot_name} & Server Health\n{status_headline}\n**Uptime:** `{uptime_str}` · **Ping:** `{ping_str}` · **Member Sync:** {cache_line}\n{scope_line}"
            )),
            divider(),
            text(format!(
                "**Configured Channels**\n{}",
                safe_v2_text(&channel_lines.join("\n"), 900)
            )),
            text(format!(
                "**Roles & Hierarchy**\n{}\n{}",
                safe_v2_text(&role_lines.join("\n"), 600),
                perm_lines.join("\n")
            )),
            divider(),
            text(format!("**Scheduled Tasks**\n{jobs_text}")),
            text(format!("**Live Staff Queues**\n{queue_line}")),
            text(
                "-# Need to change channels or rules? Visit the Staff Dashboard Setup Configurator.",
            ),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}
