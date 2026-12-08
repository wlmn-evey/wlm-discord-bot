use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateModal, CreateRadioGroupOption,
    CreateSelectMenu, CreateSelectMenuKind, GenericChannelId, GuildChannel, GuildId, Permissions,
};
use tracing::warn;

use crate::bot::moderation::{
    ModLogCard, invoker_display_name, resolve_live_member, send_mod_log_v2,
};
use crate::bot::ui::{
    ModalValues, container, defer_modal_ephemeral, divider, modal_note, modal_radio,
    modal_select_menu, open_command_modal, reply_modal_ephemeral, safe_v2_text, send_v2_deferred,
    text,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::settings::SamExclusionTarget;
use crate::state::{current_epoch_secs, ensure_bounded_throttled_capacity_at};

use super::admin::is_admin_or_owner;

const FIELD_XP_EXCL_ACTION: &str = "xp_excl_action";
const FIELD_XP_EXCL_TARGET: &str = "xp_excl_target";
const EXCL_MODAL_WAIT_SECS: u64 = 120;
pub const THREAD_PARENT_CACHE_TTL: Duration = Duration::from_secs(300);
pub const THREAD_PARENT_CACHE_SOFT_PRUNE_THRESHOLD: usize = 2_000;
pub const THREAD_PARENT_CACHE_MAX_ENTRIES: usize = 4_096;
const THREAD_PARENT_CACHE_PRUNE_INTERVAL_SECS: u64 = 30;

/// Short-TTL cache mapping uncached channel/thread IDs to their resolved `parent_id` (channel for
/// threads, category for guild channels) so XP exclusion checks don't fail open on uncached threads.
static THREAD_PARENT_CACHE: LazyLock<DashMap<u64, (Option<u64>, Instant)>> =
    LazyLock::new(DashMap::new);
static THREAD_PARENT_CACHE_LAST_PRUNE: AtomicU64 = AtomicU64::new(0);

/// Insert a resolved channel/thread parent into `THREAD_PARENT_CACHE`, enforcing bounded capacity
/// and throttled TTL pruning across ALL insert arms (including `Ok(_)`).
pub fn insert_thread_parent_cache_entry_at(
    channel_id: u64,
    parent_id: Option<u64>,
    now: Instant,
    now_epoch_secs: u64,
) {
    ensure_bounded_throttled_capacity_at(
        &THREAD_PARENT_CACHE,
        &channel_id,
        &THREAD_PARENT_CACHE_LAST_PRUNE,
        now_epoch_secs,
        THREAD_PARENT_CACHE_PRUNE_INTERVAL_SECS,
        THREAD_PARENT_CACHE_SOFT_PRUNE_THRESHOLD,
        THREAD_PARENT_CACHE_MAX_ENTRIES,
        |(_, ts)| now.saturating_duration_since(*ts) < THREAD_PARENT_CACHE_TTL,
        |(_, ts)| *ts,
    );
    THREAD_PARENT_CACHE.insert(channel_id, (parent_id, now));
}

fn insert_thread_parent_cache_entry(channel_id: u64, parent_id: Option<u64>, now: Instant) {
    insert_thread_parent_cache_entry_at(channel_id, parent_id, now, current_epoch_secs());
}

/// Purge cached entries whose channel ID or parent ID belonged to a departed guild (`GuildDelete`).
pub fn cleanup_thread_parent_cache_channels(channel_ids: &[u64]) {
    if channel_ids.is_empty() || THREAD_PARENT_CACHE.is_empty() {
        return;
    }
    let departing: HashSet<u64> = channel_ids.iter().copied().collect();
    THREAD_PARENT_CACHE.retain(|cid, (pid, _)| {
        !departing.contains(cid) && pid.is_none_or(|p| !departing.contains(&p))
    });
}

/// Inspect current entry count in `THREAD_PARENT_CACHE` (used for diagnostics and tests).
pub fn thread_parent_cache_len() -> usize {
    THREAD_PARENT_CACHE.len()
}

/// Check whether `channel_id` is currently cached in `THREAD_PARENT_CACHE`.
pub fn thread_parent_cache_contains(channel_id: u64) -> bool {
    THREAD_PARENT_CACHE.contains_key(&channel_id)
}

/// Check whether a channel (or its thread parent / category) is excluded from earning XP using
/// already-cached `ResolvedGuildConfig` exclusion sets (zero DB queries) and cache-first +
/// short-TTL REST lookup for uncached threads (failing closed on HTTP error whenever exclusions exist).
pub(super) async fn is_channel_xp_excluded_for_config(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    is_channel_xp_excluded_sets_async(
        http,
        cache,
        guild_id,
        channel_id,
        &gcfg.xp_excluded_channel_ids,
        &gcfg.xp_excluded_category_ids,
    )
    .await
}

async fn is_channel_xp_excluded_sets_async(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    excl_channels: &HashSet<u64>,
    excl_categories: &HashSet<u64>,
) -> bool {
    if excl_channels.is_empty() && excl_categories.is_empty() {
        return false;
    }

    let raw_id = channel_id.get();
    if excl_channels.contains(&raw_id) {
        return true;
    }

    let cached_resolution: Option<bool> = cache.guild(guild_id).and_then(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&ChannelId::new(raw_id)) {
            return Some(
                ch.parent_id
                    .is_some_and(|cat| excl_categories.contains(&cat.get())),
            );
        }
        if let Some(th) = guild.threads.iter().find(|t| t.id.get() == raw_id) {
            if excl_channels.contains(&th.parent_id.get()) {
                return Some(true);
            }
            return Some(
                guild
                    .viewable_channels
                    .get(&th.parent_id)
                    .and_then(|parent| parent.parent_id)
                    .is_some_and(|cat| excl_categories.contains(&cat.get())),
            );
        }
        None
    });
    if let Some(excluded) = cached_resolution {
        return excluded;
    }

    // Channel/thread was not found in guild cache — resolve its parent via short-TTL cache or REST.
    let now = Instant::now();
    let parent_id_opt = if let Some(entry) = THREAD_PARENT_CACHE.get(&raw_id)
        && now.saturating_duration_since(entry.1) < THREAD_PARENT_CACHE_TTL
    {
        Some(entry.0)
    } else {
        match channel_id.to_channel(http, None).await {
            Ok(serenity::Channel::GuildThread(th)) => {
                let pid = Some(th.parent_id.get());
                insert_thread_parent_cache_entry(raw_id, pid, now);
                Some(pid)
            }
            Ok(serenity::Channel::GuildViewable(ch)) => {
                let pid = ch.parent_id.map(|p| p.get());
                insert_thread_parent_cache_entry(raw_id, pid, now);
                Some(pid)
            }
            Ok(_) => {
                insert_thread_parent_cache_entry(raw_id, None, now);
                Some(None)
            }
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    channel_id = raw_id,
                    error = %err,
                    "Could not resolve uncached channel/thread parent for XP exclusion check; failing closed"
                );
                None
            }
        }
    };

    let Some(parent_opt) = parent_id_opt else {
        // Fail closed when exclusions exist and we could not determine the uncached thread's parent.
        return true;
    };
    let Some(parent_id) = parent_opt else {
        return false;
    };
    if excl_channels.contains(&parent_id) || excl_categories.contains(&parent_id) {
        return true;
    }
    cache.guild(guild_id).is_some_and(|guild| {
        guild
            .viewable_channels
            .get(&ChannelId::new(parent_id))
            .and_then(|parent| parent.parent_id)
            .is_some_and(|cat| excl_categories.contains(&cat.get()))
    })
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum XpExcludeAction {
    #[name = "Add channel/category to no-XP list"]
    Add,
    #[name = "Remove channel/category from no-XP list"]
    Remove,
    #[name = "List all no-XP channels & categories"]
    List,
}

fn format_exclusion_list(channels: &[u64], categories: &[u64]) -> String {
    let mut parts = Vec::new();
    if !channels.is_empty() {
        let list = channels
            .iter()
            .map(|id| format!("<#{id}>"))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("**Excluded Channels:** {list}"));
    }
    if !categories.is_empty() {
        let list = categories
            .iter()
            .map(|id| format!("<#{id}>"))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("**Excluded Categories:** {list}"));
    }
    if parts.is_empty() {
        "No channels or categories are excluded from earning XP right now (only the waiting room is skipped automatically).".to_string()
    } else {
        parts.join("\n")
    }
}

/// Add, remove, or list channels & categories where chat messages won't award XP (Admin)
#[poise::command(slash_command, guild_only, rename = "exclude")]
pub async fn xp_exclude(
    ctx: BotContext<'_>,
    #[description = "Add, remove, or list no-XP channels (leave blank to open a form)"]
    action: Option<XpExcludeAction>,
    #[description = "Text channel or category to add or remove"] channel: Option<GuildChannel>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can change XP exclusion channels.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    if matches!(action, Some(XpExcludeAction::List)) {
        ctx.defer_ephemeral().await?;
        let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get()).await?;
        let mut chs: Vec<u64> = settings
            .as_ref()
            .map(|s| s.excluded_xp_channels().into_iter().collect())
            .unwrap_or_default();
        let mut cats: Vec<u64> = settings
            .as_ref()
            .map(|s| s.excluded_xp_categories().into_iter().collect())
            .unwrap_or_default();
        chs.sort();
        cats.sort();
        let card = vec![container(
            Color::from_rgb(99, 102, 241),
            vec![
                text("## 🚫 No-XP Channels & Categories"),
                divider(),
                text(safe_v2_text(&format_exclusion_list(&chs, &cats), 3_400)),
            ],
        )];
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    if let (Some(act), Some(ch)) = (action, channel.as_ref()) {
        if ch.base.guild_id != guild_id {
            ctx.send(
                poise::CreateReply::default()
                    .content("Please pick a channel or category in this server.")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        let target = if ch.base.kind == ChannelType::Category {
            SamExclusionTarget::Category
        } else {
            SamExclusionTarget::Channel
        };
        let add = matches!(act, XpExcludeAction::Add);
        ctx.defer_ephemeral().await?;
        let res = db::settings::mutate_xp_exclusion(
            &ctx.data().pool,
            guild_id.get(),
            target,
            ch.id.get(),
            add,
        )
        .await?;
        let verb = if add { "Added" } else { "Removed" };
        if res.changed {
            ctx.data().invalidate_guild_config(guild_id.get());
            let kind_label = match target {
                SamExclusionTarget::Category => "category",
                SamExclusionTarget::Channel => "channel",
            };
            let _ = db::moderation::record_action(
                &ctx.data().pool,
                guild_id.get(),
                "config_updated",
                None,
                Some(ch.id.get()),
                ctx.author().id.get(),
                &format!(
                    "{verb} XP exclusion {kind_label} #{} ({})",
                    ch.base.name,
                    ch.id.get()
                ),
            )
            .await;
            let _ = db::admin_audit::record(
                &ctx.data().pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Xp,
                    "xp.exclusion_updated",
                    format!("{verb} XP exclusion {kind_label} #{}", ch.base.name),
                )
                .target(
                    AuditTargetType::Channel,
                    ch.id.get().to_string(),
                    format!("#{}", ch.base.name),
                )
                .details(serde_json::json!({
                    "op": if add { "add" } else { "remove" },
                    "kind": kind_label,
                    "channel_id": ch.id.get().to_string(),
                })),
            )
            .await;
            let actor_name = invoker_display_name(ctx).await;
            let log_card =
                ModLogCard::new("🚫 XP Exclusions Updated", Color::from_rgb(99, 102, 241))
                    .field(
                        "Admin",
                        format!("{actor_name} (<@{}>)", ctx.author().id.get()),
                    )
                    .field("Action", if add { "Added" } else { "Removed" })
                    .field("Target", format!("<#{}> ({kind_label})", ch.id.get()));
            send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
        }
        let summary = if res.changed {
            format!(
                "✅ {verb} <#{}> {} the no-XP list.",
                ch.id.get(),
                if add { "to" } else { "from" }
            )
        } else {
            format!(
                "ℹ️ <#{}> was {} on the no-XP list.",
                ch.id.get(),
                if add { "already" } else { "not" }
            )
        };
        ctx.send(
            poise::CreateReply::default()
                .content(safe_v2_text(
                    &format!(
                        "{summary}\n\n{}",
                        format_exclusion_list(&res.channels, &res.categories)
                    ),
                    1_800,
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    // Open interactive Modals V2 dialog with ChannelSelect (Text + News + Forum + Voice + Stage + Category)
    let modal_id = format!("xp_excl_modal_{}", ctx.id());
    let default_add = !matches!(action, Some(XpExcludeAction::Remove));
    let default_channels = channel
        .as_ref()
        .filter(|ch| {
            ch.base.guild_id == guild_id
                && matches!(
                    ch.base.kind,
                    ChannelType::Text
                        | ChannelType::News
                        | ChannelType::Forum
                        | ChannelType::Voice
                        | ChannelType::Stage
                        | ChannelType::Category
                )
        })
        .map(|ch| vec![ch.id.widen()].into());
    let modal = CreateModal::new(&modal_id, "XP Excluded Channels").components(vec![
        modal_note("Messages, reactions, and voice activity in excluded channels, their threads, and excluded categories won't award XP."),
        modal_radio(
            "Action",
            "Choose whether to add or remove this channel/category from the no-XP list.",
            FIELD_XP_EXCL_ACTION,
            vec![
                CreateRadioGroupOption::new("Add to no-XP list", "add")
                    .default_selection(default_add),
                CreateRadioGroupOption::new("Remove from no-XP list", "remove")
                    .default_selection(!default_add),
            ],
            true,
        ),
        modal_select_menu(
            "Channel or Category",
            "Pick a text, voice, stage, forum, or category channel to update.",
            CreateSelectMenu::new(
                FIELD_XP_EXCL_TARGET,
                CreateSelectMenuKind::Channel {
                    channel_types: Some(
                        vec![
                            ChannelType::Text,
                            ChannelType::News,
                            ChannelType::Forum,
                            ChannelType::Voice,
                            ChannelType::Stage,
                            ChannelType::Category,
                        ]
                        .into(),
                    ),
                    default_channels,
                },
            )
            .placeholder("Choose a channel or category...")
            .min_values(1)
            .max_values(1)
            .required(true),
        ),
    ]);

    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, EXCL_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let state = ctx.data();
    let still_admin = modal_sub.guild_id == Some(guild_id)
        && (state.config.bot_owner_ids.contains(&ctx.author().id.get())
            || resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
                .await
                .is_some_and(|m| {
                    ctx.cache().guild(guild_id).is_some_and(|g| {
                        g.owner_id == m.user.id || g.member_permissions(&m).administrator()
                    })
                }));
    if !still_admin {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your admin permissions changed, so nothing was updated.",
        )
        .await;
        return Ok(());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let add = vals.radio(FIELD_XP_EXCL_ACTION).unwrap_or("add") == "add";
    let Some(target_id) = vals
        .select_values(FIELD_XP_EXCL_TARGET)
        .first()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&id| id > 0)
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Please pick a valid channel or category.",
        )
        .await;
        return Ok(());
    };

    let target_kind = ctx.cache().guild(guild_id).and_then(|g| {
        g.viewable_channels
            .get(&ChannelId::new(target_id))
            .map(|c| {
                if c.base.kind == ChannelType::Category {
                    SamExclusionTarget::Category
                } else {
                    SamExclusionTarget::Channel
                }
            })
    });
    let Some(target_kind) = target_kind else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "I couldn't find that channel or category in this server.",
        )
        .await;
        return Ok(());
    };

    let res = match db::settings::mutate_xp_exclusion(
        &state.pool,
        guild_id.get(),
        target_kind,
        target_id,
        add,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            warn!(target_id, error = %err, "Failed to update XP exclusions from modal");
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "Couldn't update the no-XP list right now. Please try again in a moment.",
            )
            .await;
            return Ok(());
        }
    };
    let verb = if add { "Added" } else { "Removed" };
    let prep = if add { "to" } else { "from" };
    if res.changed {
        state.invalidate_guild_config(guild_id.get());
        let kind_label = match target_kind {
            SamExclusionTarget::Category => "category",
            SamExclusionTarget::Channel => "channel",
        };
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            "config_updated",
            None,
            Some(target_id),
            ctx.author().id.get(),
            &format!("{verb} XP exclusion {kind_label} ({target_id})"),
        )
        .await;
        let _ = db::admin_audit::record(
            &state.pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Xp,
                "xp.exclusion_updated",
                format!("{verb} XP exclusion {kind_label} {target_id}"),
            )
            .target(
                AuditTargetType::Channel,
                target_id.to_string(),
                format!("#{target_id}"),
            )
            .details(serde_json::json!({
                "op": if add { "add" } else { "remove" },
                "kind": kind_label,
                "channel_id": target_id.to_string(),
            })),
        )
        .await;
        let actor_name = invoker_display_name(ctx).await;
        let log_card = ModLogCard::new("🚫 XP Exclusions Updated", Color::from_rgb(99, 102, 241))
            .field(
                "Admin",
                format!("{actor_name} (<@{}>)", ctx.author().id.get()),
            )
            .field("Action", if add { "Added" } else { "Removed" })
            .field("Target", format!("<#{target_id}> ({kind_label})"));
        send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;
    }
    let msg = if res.changed {
        format!("✅ {verb} <#{target_id}> {prep} the no-XP list.")
    } else {
        format!(
            "ℹ️ <#{target_id}> was {} on the no-XP list.",
            if add { "already" } else { "not" }
        )
    };
    reply_modal_ephemeral(
        ctx.http(),
        &modal_sub,
        safe_v2_text(
            &format!(
                "{msg}\n\n{}",
                format_exclusion_list(&res.channels, &res.categories)
            ),
            1_800,
        ),
    )
    .await;
    Ok(())
}

/// View or update level-up announcement settings right from Discord (Admin)
#[poise::command(slash_command, guild_only, rename = "settings")]
pub async fn xp_settings(
    ctx: BotContext<'_>,
    #[description = "Turn level-up announcements on or off"] announcements: Option<bool>,
    #[description = "Dedicated channel for level-up cards (optional)"]
    #[channel_types("Text", "News")]
    channel: Option<GuildChannel>,
    #[description = "Reset to announcing in whichever channel the member leveled up in?"]
    clear_channel: Option<bool>,
) -> Result<(), BotError> {
    if !is_admin_or_owner(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only admins can update leveling settings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    if channel.is_some() && clear_channel.unwrap_or(false) {
        ctx.send(
            poise::CreateReply::default()
                .content("Pick either a dedicated `channel` or `clear_channel: true` — not both at once.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if let Some(ref ch) = channel {
        if ch.base.guild_id != guild_id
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
        let bot_ok = ctx.cache().guild(guild_id).is_some_and(|g| {
            g.members.get(&ctx.framework().bot_id()).is_none_or(|bm| {
                g.user_permissions_in(ch, bm)
                    .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
            })
        });
        if !bot_ok {
            ctx.send(
                poise::CreateReply::default()
                    .content("I need View Channel and Send Messages in that channel first.")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    ctx.defer_ephemeral().await?;
    let existing = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get()).await?;
    let current_ann = existing
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);
    let current_ch = existing
        .as_ref()
        .and_then(|s| s.resolve_opt_u64(s.level_up_channel_id, "level_up_channel_id", None));

    let has_change = announcements.is_some() || channel.is_some() || clear_channel.unwrap_or(false);
    let (final_ann, final_ch) = if has_change {
        let next_ann = announcements.unwrap_or(current_ann);
        let next_ch = if clear_channel.unwrap_or(false) {
            None
        } else if let Some(ch) = channel {
            Some(ch.id.get())
        } else {
            current_ch
        };
        db::settings::update_level_up_settings(&ctx.data().pool, guild_id.get(), next_ann, next_ch)
            .await?;
        ctx.data().invalidate_guild_config(guild_id.get());
        let _ = db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Xp,
                "xp.settings_updated",
                format!(
                    "Updated level-up announcement settings (announcements={})",
                    if next_ann { "on" } else { "off" }
                ),
            )
            .target(AuditTargetType::Settings, "xp", "Leveling Settings")
            .details(serde_json::json!({
                "announcements": next_ann,
                "channel_id": next_ch.map(|c| c.to_string()),
            })),
        )
        .await;

        let actor_name = invoker_display_name(ctx).await;
        let ch_desc = next_ch
            .map(|id| format!("<#{id}>"))
            .unwrap_or_else(|| "Same channel as chat".to_string());
        let log_card = ModLogCard::new(
            "✨ Level-Up Settings Updated",
            Color::from_rgb(99, 102, 241),
        )
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Announcements", if next_ann { "On" } else { "Off" })
        .field("Channel", ch_desc);
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
        (next_ann, next_ch)
    } else {
        (current_ann, current_ch)
    };

    let overflow_only = existing
        .as_ref()
        .map(|s| s.level_up_overflow_only)
        .unwrap_or(false);
    let xp_cfg = db::xp_ledger::get_xp_settings(&ctx.data().pool, guild_id.get())
        .await
        .unwrap_or_else(|_| db::xp_ledger::XpSettingsRow::defaults_for(guild_id.get()));
    let multiplier_count = db::xp_ledger::list_role_multipliers(&ctx.data().pool, guild_id.get())
        .await
        .map(|rows| rows.len())
        .unwrap_or(0);
    let excluded_roles_count = xp_cfg.excluded_roles().len();

    let cap_str = |cap: i64| -> String {
        if cap <= 0 {
            "unlimited".to_string()
        } else {
            format!("{cap} XP/UTC day")
        }
    };

    let ch_line = final_ch
        .map(|id| format!("<#{id}>"))
        .unwrap_or_else(|| "Same channel where the member chats".to_string());
    let overflow_line = if overflow_only {
        "On (routes to dedicated channel only when chat is busy)"
    } else {
        "Off"
    };
    let heading = if has_change {
        "## ✅ Leveling Settings Updated"
    } else {
        "## ✨ Current Leveling Settings"
    };
    let msg_line = if xp_cfg.message_xp_enabled {
        format!(
            "On ({}–{} XP, {}s cooldown, min {} chars, cap {})",
            xp_cfg.message_xp_min,
            xp_cfg.message_xp_max,
            xp_cfg.message_cooldown_seconds,
            xp_cfg.message_min_length,
            cap_str(xp_cfg.message_daily_cap),
        )
    } else {
        "Off".to_string()
    };
    let voice_line = if xp_cfg.voice_xp_enabled {
        format!(
            "On ({} XP / {}m, min {} humans, cap {})",
            xp_cfg.voice_xp_per_interval,
            xp_cfg.voice_interval_minutes,
            xp_cfg.voice_min_channel_members,
            cap_str(xp_cfg.voice_daily_cap),
        )
    } else {
        "Off".to_string()
    };
    let react_line = if xp_cfg.reaction_xp_enabled {
        format!(
            "On ({}–{} XP, {}s cooldown, cap {})",
            xp_cfg.reaction_xp_min,
            xp_cfg.reaction_xp_max,
            xp_cfg.reaction_cooldown_seconds,
            cap_str(xp_cfg.reaction_daily_cap),
        )
    } else {
        "Off".to_string()
    };
    let card = vec![container(
        Color::from_rgb(99, 102, 241),
        vec![
            text(heading),
            divider(),
            text(format!(
                "• **Level-Up Announcements:** {}\n• **Announcement Channel:** {ch_line}\n• **Adaptive Overflow Mode:** {overflow_line}\n• **Message XP:** {msg_line}\n• **Voice XP:** {voice_line}\n• **Reaction XP:** {react_line}\n• **Admin Award Cap:** {} XP/member/UTC day\n• **Role Multipliers:** {} configured · **Excluded Roles:** {}",
                if final_ann { "On" } else { "Off" },
                xp_cfg.admin_daily_award_cap,
                multiplier_count,
                excluded_roles_count,
            )),
            text(
                "-# Use `/xp exclude` for no-XP channels · `/xp multipliers` for role multipliers · `/xp ledger` for audit history · Staff Dashboard for full XP engine tuning.",
            ),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}
