use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, ChannelType, Color, CreateAllowedMentions, Permissions, RoleId};

use crate::bot::approval::{
    ExistingMemberPolicy, is_member_stranded_roleless, is_restricted_role,
    resolve_effective_grandfather_cutoff,
};
use crate::bot::moderation::is_staff_moderator;
use crate::bot::setup_cmd::compute_bot_hierarchy_preflight;
use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id};

/// Check bot health, permissions, configured channels, role order, and active staff queues.
#[poise::command(slash_command, guild_only)]
pub async fn status(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    if !is_staff_moderator(ctx).await {
        ctx.say("Only moderators or admins can run `/status`.")
            .await?;
        return Ok(());
    }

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

    let policy = ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, &gcfg).await;

    let ask_mod_cfg = db::ask_mod::settings::get_settings(&state.pool, gid)
        .await
        .ok();
    let qa_cfg = db::qa::get_settings(&state.pool, gid).await.ok();
    let suggest_cfg = db::suggestions::get_settings(&state.pool, gid).await.ok();
    let env_supporter = if gcfg.is_primary {
        cfg.supporter_role_id
    } else {
        None
    };
    let supporter_role_id = db::donations::get_settings(&state.pool, gid, "", env_supporter)
        .await
        .ok()
        .and_then(|s| s.supporter_role_id)
        .and_then(from_db_id)
        .map(|nz| nz.get())
        .or(env_supporter);
    let level_rewards = db::levels::list_level_role_rewards(&state.pool, gid)
        .await
        .unwrap_or_default();

    struct ChannelCheckSpec {
        label: &'static str,
        channel_id: Option<u64>,
        important: bool,
        required_perms: Permissions,
        perm_hint: &'static str,
    }

    let base_send = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
    let mut channels_to_check: Vec<ChannelCheckSpec> = vec![
        ChannelCheckSpec {
            label: "Waiting Room",
            channel_id: gcfg.approval_waiting_room_channel_id,
            important: gcfg.approval_enabled,
            required_perms: base_send | Permissions::EMBED_LINKS,
            perm_hint: "View/Send/Embed",
        },
        ChannelCheckSpec {
            label: "Mod Log",
            channel_id: gcfg.mod_log_channel_id,
            important: false,
            required_perms: base_send,
            perm_hint: "View/Send",
        },
        ChannelCheckSpec {
            label: "Flag Alerts",
            channel_id: gcfg.flag_alert_channel_id,
            important: false,
            required_perms: base_send,
            perm_hint: "View/Send",
        },
        ChannelCheckSpec {
            label: "Welcome Suggestions",
            channel_id: gcfg.welcome_wagon_report_channel_id,
            important: false,
            required_perms: base_send,
            perm_hint: "View/Send",
        },
        ChannelCheckSpec {
            label: "Level-Up Channel",
            channel_id: gcfg.level_up_channel_id,
            important: false,
            required_perms: base_send,
            perm_hint: "View/Send",
        },
        ChannelCheckSpec {
            label: "SAM Digest",
            channel_id: gcfg.sam_report_channel_id,
            important: false,
            required_perms: base_send,
            perm_hint: "View/Send",
        },
    ];
    if let Some(ref am) = ask_mod_cfg
        && am.enabled
    {
        channels_to_check.push(ChannelCheckSpec {
            label: "Ask a Mod Host",
            channel_id: am.parent_channel_id.and_then(from_db_id).map(|n| n.get()),
            important: true,
            required_perms: Permissions::VIEW_CHANNEL
                | Permissions::CREATE_PRIVATE_THREADS
                | Permissions::MANAGE_THREADS
                | Permissions::SEND_MESSAGES_IN_THREADS,
            perm_hint: "View + Create Private/Manage/Send Threads",
        });
    }
    if let Some(ref qc) = qa_cfg
        && qc.enabled
        && qc.forum_sync_enabled
        && let Some(forum_id) = qc.default_forum_channel_id.and_then(from_db_id)
    {
        channels_to_check.push(ChannelCheckSpec {
            label: "Q&A Forum",
            channel_id: Some(forum_id.get()),
            important: true,
            required_perms: Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES_IN_THREADS
                | Permissions::MANAGE_THREADS,
            perm_hint: "View + Send/Manage Threads",
        });
    }
    if let Some(ref sc) = suggest_cfg
        && sc.enabled
        && let Some(board_id) = sc.board_channel_id.and_then(from_db_id)
    {
        channels_to_check.push(ChannelCheckSpec {
            label: "Suggestion Board",
            channel_id: Some(board_id.get()),
            important: true,
            required_perms: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS,
            perm_hint: "View + Send/Threads",
        });
    }

    let threads_feature_enabled = ask_mod_cfg.as_ref().is_some_and(|c| c.enabled)
        || qa_cfg
            .as_ref()
            .is_some_and(|c| c.enabled && c.forum_sync_enabled)
        || suggest_cfg.as_ref().is_some_and(|c| c.enabled);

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
        if bot_member.is_none() {
            issues += 1;
            perm_lines.push(
                "⚠️ Bot member record not cached yet — channel permissions, role hierarchy, and core permissions cannot be verified."
                    .to_string(),
            );
        }
        for spec in &channels_to_check {
            match spec.channel_id {
                None => {
                    if spec.important {
                        issues += 1;
                        channel_lines.push(format!("⚠️ **{}:** Not set", spec.label));
                    } else {
                        channel_lines.push(format!("⚪ **{}:** Not set (optional)", spec.label));
                    }
                }
                Some(cid_raw) => {
                    let cid = ChannelId::new(cid_raw);
                    match guild.viewable_channels.get(&cid) {
                        Some(ch) => match bot_member {
                            Some(bm) => {
                                let p = guild.user_permissions_in(ch, bm);
                                // For Forum channels, SEND_MESSAGES_IN_THREADS/SEND_MESSAGES suffice.
                                let needed = if ch.base.kind == ChannelType::Forum {
                                    spec.required_perms - Permissions::SEND_MESSAGES
                                } else {
                                    spec.required_perms
                                };
                                if p.contains(needed) {
                                    channel_lines
                                        .push(format!("✅ **{}:** <#{cid_raw}>", spec.label));
                                } else {
                                    issues += 1;
                                    channel_lines.push(format!(
                                        "❌ **{}:** <#{cid_raw}> *(missing {} permission)*",
                                        spec.label, spec.perm_hint
                                    ));
                                }
                            }
                            None => {
                                channel_lines.push(format!(
                                    "⚠️ **{}:** <#{cid_raw}> *(bot cache warming — permissions unverified)*",
                                    spec.label
                                ));
                            }
                        },
                        None => {
                            issues += 1;
                            channel_lines.push(format!(
                                "❌ **{}:** `{cid_raw}` *(deleted or hidden from bot)*",
                                spec.label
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
        let bot_top = bot_member.map(|bm| top_rank(&bm.roles));

        if let Some(bm) = bot_member {
            let roles_meta: Vec<(RoleId, &str, i16)> = guild
                .roles
                .iter()
                .map(|r| (r.id, r.name.as_str(), r.position))
                .collect();
            let h = compute_bot_hierarchy_preflight(gid, &bm.roles, &roles_meta);
            if h.is_compressed {
                issues += 1;
                role_lines.push(format!(
                    "⚠️ **Bot Hierarchy Compressed:** {} roles sit above bot ({} manageable below) — drag the bot's role higher in Discord Server Settings.",
                    h.roles_above_bot, h.manageable_roles
                ));
            }
        }

        let mut roles_to_check: Vec<(&str, Option<u64>, bool, bool)> = vec![
            (
                "Member Role",
                gcfg.approval_member_role_id,
                gcfg.approval_enabled,
                true,
            ),
            (
                "Unapproved Role",
                gcfg.approval_unapproved_role_id,
                gcfg.approval_enabled,
                true,
            ),
            (
                "Newcomer Role",
                gcfg.welcome_new_in_town_role_id,
                gcfg.welcome_wagon_enabled,
                true,
            ),
            (
                "Welcome Host Role",
                gcfg.welcome_wagon_role_id,
                gcfg.welcome_wagon_enabled,
                false,
            ),
        ];
        if supporter_role_id.is_some() {
            roles_to_check.push(("Supporter Role", supporter_role_id, false, true));
        }
        if gcfg.tomato_splatted_role_id.is_some() {
            roles_to_check.push(("Splatted Role", gcfg.tomato_splatted_role_id, false, true));
        }

        for (label, opt_rid, required, check_order) in roles_to_check {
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
                            match bot_top {
                                Some(top) if check_order && top <= role_rank => {
                                    issues += 1;
                                    role_lines.push(format!(
                                        "❌ **{label}:** <@&{rid_raw}> *(at/above bot's highest role!)*"
                                    ));
                                }
                                None if check_order => {
                                    role_lines.push(format!(
                                        "⚠️ **{label}:** <@&{rid_raw}> *(bot cache warming — hierarchy unverified)*"
                                    ));
                                }
                                _ => {
                                    role_lines.push(format!("✅ **{label}:** <@&{rid_raw}>"));
                                }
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

        // Check configured XP level reward roles against hierarchy & existence.
        let mut reward_conflicts = Vec::new();
        for reward in &level_rewards {
            if let Some(rid_nz) = from_db_id(reward.role_id) {
                let rid = RoleId::new(rid_nz.get());
                match guild.roles.get(&rid) {
                    Some(role) => {
                        let role_rank = (role.position, std::cmp::Reverse(role.id.get()));
                        if bot_top.is_some_and(|top| top <= role_rank) {
                            reward_conflicts.push(format!(
                                "Lvl {} (<@&{}>)",
                                reward.level,
                                rid.get()
                            ));
                        }
                    }
                    None => {
                        reward_conflicts.push(format!(
                            "Lvl {} (deleted `{}`)",
                            reward.level,
                            rid.get()
                        ));
                    }
                }
            }
        }
        if !reward_conflicts.is_empty() {
            issues += reward_conflicts.len();
            role_lines.push(format!(
                "❌ **XP Reward Roles Unmanageable:** {}",
                reward_conflicts.join(", ")
            ));
        }

        if let Some(bm) = bot_member {
            let gp = guild.member_permissions(bm);
            let mut required_perms = vec![
                ("Manage Roles", Permissions::MANAGE_ROLES),
                ("Manage Nicknames", Permissions::MANAGE_NICKNAMES),
                ("Manage Channels", Permissions::MANAGE_CHANNELS),
                ("Manage Messages", Permissions::MANAGE_MESSAGES),
                ("Embed Links", Permissions::EMBED_LINKS),
            ];
            if threads_feature_enabled {
                required_perms.push((
                    "Create Private Threads",
                    Permissions::CREATE_PRIVATE_THREADS,
                ));
                required_perms.push(("Manage Threads", Permissions::MANAGE_THREADS));
                required_perms.push((
                    "Send Messages in Threads",
                    Permissions::SEND_MESSAGES_IN_THREADS,
                ));
            }
            let missing: Vec<&str> = required_perms
                .iter()
                .filter(|(_, p)| !gp.contains(*p))
                .map(|(n, _)| *n)
                .collect();
            if missing.is_empty() {
                perm_lines.push("✅ All core permissions granted.".to_string());
            } else {
                issues += missing.len();
                perm_lines.push(format!("⚠️ Missing: **{}**", missing.join(", ")));
            }
            let optional_mod_missing: Vec<&str> = [
                ("Moderate Members", Permissions::MODERATE_MEMBERS),
                ("Kick Members", Permissions::KICK_MEMBERS),
                ("Ban Members", Permissions::BAN_MEMBERS),
                ("View Audit Log", Permissions::VIEW_AUDIT_LOG),
            ]
            .iter()
            .filter(|(_, p)| !gp.contains(*p))
            .map(|(n, _)| *n)
            .collect();
            if !optional_mod_missing.is_empty() {
                perm_lines.push(format!(
                    "ℹ️ Optional mod perms not granted: {}",
                    optional_mod_missing.join(", ")
                ));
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
                    is_restricted_role(
                        rid.get(),
                        guild.roles.get(rid).map(|r| r.name.as_str()),
                        &gcfg,
                    )
                });
                if has_restricted {
                    continue;
                }
                let has_unapp = unapp_r.is_some_and(|r| m.roles.contains(&r));
                let has_member = member_r.is_some_and(|r| m.roles.contains(&r));
                if has_unapp {
                    waiting_count += 1;
                } else if member_r.is_some() {
                    let is_staff = crate::bot::approval::is_staff_member(
                        cfg,
                        &gcfg,
                        m.user.id.get(),
                        &m.roles,
                        guild.member_permissions(m),
                    );
                    let joined_dt = m
                        .joined_at
                        .and_then(|ts| chrono::DateTime::from_timestamp(ts.unix_timestamp(), 0));
                    if is_member_stranded_roleless(
                        has_unapp,
                        has_member,
                        m.roles.is_empty(),
                        is_staff,
                        has_restricted,
                        joined_dt,
                        policy,
                        grandfather_cutoff,
                    ) {
                        stranded_count += 1;
                    }
                }
            }
        }
    } else {
        issues += 1;
    }

    let mut db_error_count = 0usize;
    let active_flags_str = match db::warnings::count_active_flags(&state.pool, gid).await {
        Ok(n) => format!("**{n}**"),
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "/status DB error counting active flags");
            issues += 1;
            db_error_count += 1;
            "⚠️ DB error".to_string()
        }
    };
    let active_locks_str = match db::channel_locks::count_locked_channels(&state.pool, gid).await {
        Ok(n) => format!("**{n}**"),
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "/status DB error counting locked channels");
            issues += 1;
            db_error_count += 1;
            "⚠️ DB error".to_string()
        }
    };
    let pending_grads_str = match db::graduations::list_pending_graduations(&state.pool, gid).await
    {
        Ok(v) => format!("**{}**", v.len()),
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "/status DB error listing pending graduations");
            issues += 1;
            db_error_count += 1;
            "⚠️ DB error".to_string()
        }
    };
    let tomato_players_part = match db::tomato::get_economy_summary(
        &state.pool,
        &gcfg.tomato_scope_key,
    )
    .await
    {
        Ok(s) => format!(" ({} players)", s.total_players),
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "/status DB error loading tomato economy summary");
            issues += 1;
            db_error_count += 1;
            " (⚠️ DB error)".to_string()
        }
    };
    let jobs_text = match db::jobs::list_guild_runs(&state.pool, gid).await {
        Ok(job_runs) => {
            let find_job = |name: &str| {
                job_runs
                    .iter()
                    .find(|j| j.job_name == name)
                    .map(|j| format_discord_timestamp(&j.last_run_at))
                    .unwrap_or_else(|| "Never yet".to_string())
            };
            format!(
                "• **Pronoun Check (`{}`):** {}\n• **Welcome Suggestions:** {}\n• **Daily SAM Check ({}):** {}",
                policy.as_str(),
                find_job("enforce_pronouns"),
                find_job("suggest_graduates"),
                if gcfg.sam_enabled { "on" } else { "off" },
                find_job("daily_sam_appraisal"),
            )
        }
        Err(err) => {
            tracing::warn!(guild_id = gid, error = %err, "/status DB error listing guild job runs");
            issues += 1;
            db_error_count += 1;
            "❌ **Database error:** Couldn't query scheduled task history right now.".to_string()
        }
    };

    let (accent, status_headline) = if db_error_count > 0 {
        let word = if issues == 1 { "item" } else { "items" };
        (
            Color::RED,
            format!("❌ Database degraded — {issues} {word} need attention"),
        )
    } else if issues == 0 {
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
    let tomato_scope_label = if !gcfg.tomato_enabled {
        "off"
    } else if gcfg.share_tomato_economy {
        "shared network"
    } else {
        "server-only"
    };
    let scope_line =
        format!("🌐 {network_label} · 🍅 Tomato: **{tomato_scope_label}**{tomato_players_part}");
    let rehearsal_line = if gcfg.rehearsal_mode {
        let (staged_res, shadow_res) = tokio::join!(
            db::rehearsal::count_pending_staged_actions(&state.pool, gid),
            db::rehearsal::summarize_shadow_events(&state.pool, gid),
        );
        let staged_pending = staged_res.unwrap_or(0);
        let shadow_total = shadow_res.map(|s| s.total_events).unwrap_or(0);
        let rehearsal_url = crate::bot::dashboard_guild_url(&state, gid, "rehearsal");
        format!(
            "\n{}",
            crate::bot::rehearsal::format_rehearsal_diagnostic_line(
                shadow_total,
                staged_pending,
                rehearsal_url.as_deref(),
            )
        )
    } else {
        String::new()
    };
    let queue_line = format!(
        "🚩 {active_flags_str} open flags · 🔒 {active_locks_str} locked channels · ⏳ **{waiting_count}** waiting (+{stranded_count} roleless) · 🎓 {pending_grads_str} queued grads"
    );

    let bot_name = state.bot_display_name(Some(gid)).await;
    let footer_hint = crate::bot::dashboard_guild_url(&state, gid, "configuration")
        .map(|u| format!("-# Run `/setup` for a full preflight check or manage channels/roles in [Setup & Settings]({u})."))
        .unwrap_or_else(|| "-# Run `/setup` for a full preflight check or visit the Staff Dashboard Setup & Settings page.".to_string());

    let card = vec![container(
        accent,
        vec![
            text(format!(
                "## 🩺 {bot_name} & Server Health\n{status_headline}\n**Uptime:** `{uptime_str}` · **Ping:** `{ping_str}` · **Member Sync:** {cache_line}\n{scope_line}{rehearsal_line}"
            )),
            divider(),
            text(format!(
                "**Configured Channels**\n{}",
                safe_v2_text(&channel_lines.join("\n"), 950)
            )),
            text(format!(
                "**Roles & Hierarchy**\n{}\n{}",
                safe_v2_text(&role_lines.join("\n"), 850),
                perm_lines.join("\n")
            )),
            divider(),
            text(format!("**Scheduled Tasks**\n{jobs_text}")),
            text(format!("**Live Staff Queues**\n{queue_line}")),
            text(footer_hint),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}
