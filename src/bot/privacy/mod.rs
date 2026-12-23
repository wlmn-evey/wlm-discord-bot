use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateButton, CreateComponent};
use tracing::{info, warn};

use crate::bot::ui::{button_row, container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::privacy::{self, DAYS_TO_ANSWER, consent_label, restriction_label};
use crate::state::AppState;

pub const JOB_PRIVACY_RETENTION: &str = "privacy_retention_cleanup";
pub const JOB_GLOBAL_ADMIN_AUDIT_RETENTION: &str = "global_admin_audit_retention";
pub const JOB_GLOBAL_SESSION_PRUNE: &str = "global_session_prune";

fn title_case_snake(raw: &str) -> String {
    let mut out = String::new();
    for word in raw.split(['_', '-']).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Unknown".to_string()
    } else {
        out
    }
}

/// Convert a raw database consent source key (e.g. `"bot_command"`, `"web_dashboard"`)
/// into a plain-English label safe for member-facing responses.
pub fn humanize_consent_source(source: &str) -> Cow<'static, str> {
    let normalized = source.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" => Cow::Borrowed("Unknown"),
        "bot_command" | "discord" => Cow::Borrowed("Discord"),
        "web_dashboard" | "web_portal" | "member_portal" => Cow::Borrowed("Privacy Portal"),
        "onboarding" => Cow::Borrowed("Onboarding"),
        "api" => Cow::Borrowed("Web API"),
        "admin" | "staff_action" | "admin_dashboard" => Cow::Borrowed("Staff Console"),
        other => Cow::Owned(title_case_snake(other)),
    }
}

/// Convert a raw database restriction key (e.g. `"game_participation"`, `"profile_data"`)
/// into a plain-English label safe for member-facing commands and notices.
pub fn humanize_restriction_type(key: &str) -> Cow<'static, str> {
    let normalized = key.trim().to_ascii_lowercase();
    if let Some(label) = restriction_label(&normalized) {
        return Cow::Borrowed(label);
    }
    if normalized.is_empty() {
        return Cow::Borrowed("Privacy Preference");
    }
    Cow::Owned(title_case_snake(&normalized))
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum RestrictionChoice {
    #[name = "XP tracking"]
    XpTracking,
    #[name = "Game participation (Tomato & Goose)"]
    GameParticipation,
    #[name = "Community Q&A participation"]
    QaParticipation,
    #[name = "Birthday announcements"]
    BirthdayAnnouncements,
    #[name = "Onboarding check-in DMs"]
    CheckinDms,
    #[name = "Community profile & details"]
    ProfileData,
    #[name = "Onboarding census responses"]
    CensusData,
}

impl RestrictionChoice {
    fn as_key(self) -> &'static str {
        match self {
            Self::XpTracking => "xp_tracking",
            Self::GameParticipation => "game_participation",
            Self::QaParticipation => "qa_participation",
            Self::BirthdayAnnouncements => "birthday_announcements",
            Self::CheckinDms => "checkin_dms",
            Self::ProfileData => "profile_data",
            Self::CensusData => "census_data",
        }
    }
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ConsentChoice {
    #[name = "XP & leveling tracking"]
    XpTracking,
    #[name = "Community game participation"]
    GameParticipation,
    #[name = "Community Q&A participation"]
    QaParticipation,
    #[name = "Profile details"]
    ProfileData,
    #[name = "Community census responses"]
    CensusData,
}

impl ConsentChoice {
    fn as_key(self) -> &'static str {
        match self {
            Self::XpTracking => "xp_tracking",
            Self::GameParticipation => "game_participation",
            Self::QaParticipation => "qa_participation",
            Self::ProfileData => "profile_data",
            Self::CensusData => "census_data",
        }
    }
}

fn is_dashboard_origin_url(url: &url::Url, state: &AppState) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let origin = match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    };
    if state
        .config
        .dashboard_origins()
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&origin))
    {
        return true;
    }
    if let Some(redirect) = state.config.discord_redirect_uri.as_deref()
        && let Ok(parsed_redirect) = url::Url::parse(redirect)
        && let Some(r_host) = parsed_redirect.host_str()
    {
        let redirect_origin = match parsed_redirect.port() {
            Some(port) => format!("{}://{r_host}:{port}", parsed_redirect.scheme()),
            None => format!("{}://{r_host}", parsed_redirect.scheme()),
        };
        if redirect_origin.eq_ignore_ascii_case(&origin) {
            return true;
        }
    }
    false
}

fn format_discord_rel_time(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| format!("<t:{}:R>", dt.timestamp()))
        .unwrap_or_else(|_| iso.to_string())
}

async fn resolve_privacy_context(ctx: BotContext<'_>) -> Option<(u64, Arc<ResolvedGuildConfig>)> {
    let gid = ctx.guild_id()?.get();
    let gcfg = ctx.data().guild_config(gid).await;
    Some((gid, gcfg))
}

fn shared_privacy_network_note(gcfg: &ResolvedGuildConfig) -> Option<String> {
    if !gcfg.share_privacy_preferences {
        return None;
    }
    let net_name = gcfg
        .network_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("your shared Community Network");
    Some(format!(
        "-# 🌐 **Shared Community Network:** Your opt-outs and consents apply across all servers in **{net_name}**."
    ))
}

fn append_guild_id_query(url: &url::Url, guild_id: u64) -> String {
    let mut updated = url.clone();
    let existing: Vec<(String, String)> = updated
        .query_pairs()
        .filter(|(k, _)| k != "guild_id")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut qp = updated.query_pairs_mut();
        qp.clear();
        for (k, v) in existing {
            qp.append_pair(&k, &v);
        }
        qp.append_pair("guild_id", &guild_id.to_string());
    }
    updated.to_string()
}

async fn send_privacy_guild_required(ctx: BotContext<'_>) -> Result<(), BotError> {
    let state = ctx.data();
    let mut children = vec![
        text("### 🛡️ Run Inside a Server or Use the Web Portal"),
        divider(),
        text(
            "Please run `/privacy` inside the server whose privacy settings you want to view or manage so your preferences apply to the right server.\n\n\
             If you've left or been removed from a server, you can still export or delete your data anytime via the web Privacy Portal and Data Rights Form (with a server picker).",
        ),
    ];

    let mut buttons: Vec<CreateButton<'static>> = Vec::new();
    if let Some(origin) = state
        .config
        .dashboard_origin
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        && let Ok(mut parsed) = url::Url::parse(origin)
    {
        parsed.set_path("/privacy");
        parsed.set_query(None);
        parsed.set_fragment(None);
        buttons.push(CreateButton::new_link(parsed.to_string()).label("Privacy Portal"));
        parsed.set_path("/privacy/request");
        buttons.push(CreateButton::new_link(parsed.to_string()).label("Data Rights Form"));
    } else if let Some(dsr_url) = state
        .config
        .public_dsr_form_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
    {
        buttons.push(CreateButton::new_link(dsr_url.to_string()).label("Open Data Rights Form"));
    }
    if !buttons.is_empty() {
        children.push(divider());
        children.push(button_row(buttons));
    }

    let card = vec![container(Color::GOLD, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Manage your personal data, opt-outs, consents, and privacy rights.
#[poise::command(
    slash_command,
    subcommands(
        "info",
        "opt_out",
        "opt_in",
        "consent",
        "revoke_consent",
        "view_consent"
    ),
    subcommand_required
)]
pub async fn privacy(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// View your current privacy status, what data we store, and how to export or delete your data.
#[poise::command(slash_command)]
pub async fn info(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();

    let Some((gid, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let scope_key = gcfg.privacy_scope_key.as_str();

    // Fail-open lookups so a single DB error never hides the member's privacy rights information.
    let restrictions_line =
        match privacy::list_active_restrictions(&state.pool, scope_key, uid).await {
            Ok(rows) if rows.is_empty() => "None active right now.".to_string(),
            Ok(rows) => rows
                .into_iter()
                .map(|r| {
                    let label = humanize_restriction_type(&r.restriction_type);
                    format!(
                        "• **{label}** (since {})",
                        format_discord_rel_time(&r.created_at)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Err(_) => "Couldn't load your active opt-outs right now.".to_string(),
        };

    let consents_line = match privacy::list_active_consents(&state.pool, scope_key, uid).await {
        Ok(rows) if rows.is_empty() => "None recorded right now.".to_string(),
        Ok(rows) => rows
            .into_iter()
            .map(|c| {
                let label = consent_label(&c.consent_type)
                    .map(Cow::Borrowed)
                    .unwrap_or_else(|| humanize_restriction_type(&c.consent_type));
                format!(
                    "• **{label}** (granted {})",
                    format_discord_rel_time(&c.granted_at)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(_) => "Couldn't load your active consents right now.".to_string(),
    };

    let dsr_url = privacy::resolve_effective_dsr_url(
        &state.pool,
        gid,
        state.config.public_dsr_form_url.as_deref(),
    )
    .await;

    let mut status_children = vec![
        text("### 🛡️ Your Privacy Status"),
        divider(),
        text(safe_v2_text(
            &format!("**Your active opt-outs**\n{restrictions_line}"),
            900,
        )),
        text(safe_v2_text(
            &format!("**Your active consents**\n{consents_line}"),
            900,
        )),
    ];
    if let Some(net_note) = shared_privacy_network_note(&gcfg) {
        status_children.push(text(net_note));
    }

    let mut cards: Vec<CreateComponent<'static>> = vec![
        // Card 1: Your Current State
        container(Color::BLURPLE, status_children),
        // Card 2: Quick Actions
        container(
            Color::BLURPLE,
            vec![
                text("### ⚡ Quick Privacy Actions"),
                divider(),
                text(
                    "• `/privacy opt-out`: Pause XP tracking, Tomato & Goose games, Q&A, birthday announcements, or onboarding check-in DMs\n\
                     • `/privacy opt-in`: Resume a feature you previously opted out of\n\
                     • `/privacy consent` / `/privacy revoke-consent`: Manage your consents\n\
                     • `/privacy view-consent`: Review active consents and timestamps",
                ),
            ],
        ),
        // Card 3: Data We Collect
        container(
            Color::BLURPLE,
            vec![
                text("### 📦 Data We Store"),
                divider(),
                text(
                    "• **Onboarding, Census & Activity:** Approval status, Onboarding Census responses, welcome check-in history, and message counts\n\
                     • **Profile & Supporters:** Optional `/profile` details (bio, pronouns, timezone, birthday) and linked Givebutter Supporter claims\n\
                     • **Levels & Games:** XP, level, Tomato Game & Goose Chaos stats and bag inventory\n\
                     • **Community Contributions:** Q&A questions/answers/votes, Suggestions, and Ask a Mod threads\n\
                     • **Safety Records:** Moderation logs and safety flags (kept for community safety)",
                ),
            ],
        ),
        // Card 4: Your Rights (plain English)
        container(
            Color::BLURPLE,
            vec![
                text("### 📜 Your Data Rights"),
                divider(),
                text(format!(
                    "• **Get a copy:** Download everything we hold about you in JSON or CSV\n\
                     • **Delete your data:** Erase your personal data and redact/anonymize your submissions\n\
                     • **Pause tracking:** Opt out of XP, games, Q&A, birthday announcements, or check-in DMs anytime\n\
                     • **Correct or object:** Ask staff to fix inaccurate records or stop a specific use\n\
                     -# We respond to all formal requests within {DAYS_TO_ANSWER} days.",
                )),
            ],
        ),
    ];

    // Card 5: How to Exercise Your Rights (with optional link buttons)
    let mut card5_children = vec![
        text("### 🔗 How to Export or Delete Your Data"),
        divider(),
        text(
            "You can download a copy of your data, manage opt-outs, or delete your account data directly from Privacy Settings, or submit a request via the public form (which works even if you leave or are removed from the server).",
        ),
    ];
    if let Some(url) = dsr_url
        && let Ok(parsed) = url::Url::parse(url.trim())
        && matches!(parsed.scheme(), "https" | "http")
    {
        let is_dash = is_dashboard_origin_url(&parsed, &state);
        let dsr_link = if is_dash && !gcfg.is_primary {
            append_guild_id_query(&parsed, gid)
        } else {
            parsed.to_string()
        };
        let mut buttons = vec![CreateButton::new_link(dsr_link).label("Open Data Rights Form")];
        if is_dash {
            let mut settings_url = parsed.clone();
            settings_url.set_path("/privacy");
            settings_url.set_query(None);
            settings_url.set_fragment(None);
            let settings_link = if gcfg.is_primary {
                settings_url.to_string()
            } else {
                append_guild_id_query(&settings_url, gid)
            };
            buttons.insert(
                0,
                CreateButton::new_link(settings_link).label("Privacy Settings"),
            );
            let mut policy_url = parsed;
            policy_url.set_path("/legal/privacy");
            policy_url.set_query(None);
            policy_url.set_fragment(None);
            buttons.push(CreateButton::new_link(policy_url.to_string()).label("Privacy Policy"));
        }
        card5_children.push(divider());
        card5_children.push(button_row(buttons));
    }
    cards.push(container(Color::BLURPLE, card5_children));

    send_v2_deferred(ctx, cards, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Opt out of future data collection for a specific feature.
#[poise::command(slash_command, guild_only, rename = "opt-out")]
pub async fn opt_out(
    ctx: BotContext<'_>,
    #[description = "Feature to opt out of"] category: RestrictionChoice,
    #[description = "Optional note for your own reference"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let Some((gid, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let key = category.as_key();
    let label = humanize_restriction_type(key);

    let (_, created) =
        privacy::add_restriction_for_guild(&state.pool, gid, uid, key, reason.as_deref()).await?;

    let notice = privacy::opt_out_persistence_notice(key);
    let headline = if created {
        format!("### ✅ Opted Out of {label}")
    } else {
        format!("### ℹ️ Already Opted Out of {label}")
    };

    let mut children = vec![
        text(headline),
        divider(),
        text(format!(
            "We will not collect or process new **{label}** data for your account while this opt-out is active.\n\n\
             {notice}\n\n\
             -# Run `/privacy opt-in` anytime if you change your mind."
        )),
    ];
    if let Some(net_note) = shared_privacy_network_note(&gcfg) {
        children.push(text(net_note));
    }

    let card = vec![container(Color::DARK_GREEN, children)];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Resume data collection for a feature you previously opted out of.
#[poise::command(slash_command, guild_only, rename = "opt-in")]
pub async fn opt_in(
    ctx: BotContext<'_>,
    #[description = "Feature to opt back into"] category: RestrictionChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let Some((gid, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let key = category.as_key();
    let label = humanize_restriction_type(key);

    let lifted = privacy::lift_restriction_for_guild(&state.pool, gid, uid, key, uid).await?;

    let (color, title, body) = if lifted {
        (
            Color::DARK_GREEN,
            format!("### ✅ Opted Back In: {label}"),
            format!(
                "Your opt-out for **{label}** has been lifted. You can participate normally again."
            ),
        )
    } else {
        (
            Color::BLURPLE,
            format!("### ℹ️ No Active Opt-Out: {label}"),
            format!("You didn't have an active opt-out for **{label}**."),
        )
    };

    let mut children = vec![text(title), divider(), text(body)];
    if lifted && let Some(net_note) = shared_privacy_network_note(&gcfg) {
        children.push(text(net_note));
    }
    let card = vec![container(color, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Record your explicit consent for a processing category.
#[poise::command(slash_command, guild_only)]
pub async fn consent(
    ctx: BotContext<'_>,
    #[description = "Consent category to grant"] category: ConsentChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let Some((gid, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let key = category.as_key();
    let label = consent_label(key).unwrap_or(key);

    let (row, created) =
        privacy::grant_consent_for_guild(&state.pool, gid, uid, key, "bot_command").await?;

    let title = if created {
        format!("### ✅ Consent Recorded: {label}")
    } else {
        format!("### ℹ️ Consent Already Active: {label}")
    };
    let mut children = vec![
        text(title),
        divider(),
        text(format!(
            "Consent for **{label}** is active (recorded {}).\n\n\
             -# You can revoke it anytime with `/privacy revoke-consent`.",
            format_discord_rel_time(&row.granted_at)
        )),
    ];
    if let Some(net_note) = shared_privacy_network_note(&gcfg) {
        children.push(text(net_note));
    }
    let card = vec![container(Color::DARK_GREEN, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Revoke a previously granted consent.
#[poise::command(slash_command, guild_only, rename = "revoke-consent")]
pub async fn revoke_consent(
    ctx: BotContext<'_>,
    #[description = "Consent category to revoke"] category: ConsentChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let Some((gid, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let key = category.as_key();
    let label = consent_label(key).unwrap_or(key);

    let revoked = privacy::revoke_consent_for_guild(&state.pool, gid, uid, key).await?;

    let (color, title, body) = if revoked {
        let effect = match key {
            "census_data" => privacy::opt_out_persistence_notice(key),
            "profile_data" => {
                "Your community profile is now hidden, `/profile` editing is paused, and birthday announcements are skipped until you grant consent again."
            }
            _ => {
                "The corresponding feature opt-out has been activated immediately so new processing is paused until you opt back in or grant consent again."
            }
        };
        (
            Color::ORANGE,
            format!("### ✅ Consent Revoked: {label}"),
            format!(
                "Your consent for **{label}** has been revoked.\n\n{effect}\n\n\
                 -# Re-enable anytime with `/privacy consent` or `/privacy opt-in`."
            ),
        )
    } else {
        (
            Color::BLURPLE,
            format!("### ℹ️ Already Revoked: {label}"),
            format!("You did not have an active consent grant for **{label}**."),
        )
    };

    let mut children = vec![text(title), divider(), text(body)];
    if revoked && let Some(net_note) = shared_privacy_network_note(&gcfg) {
        children.push(text(net_note));
    }
    let card = vec![container(color, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// List all of your currently active consents.
#[poise::command(slash_command, guild_only, rename = "view-consent")]
pub async fn view_consent(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let Some((_, gcfg)) = resolve_privacy_context(ctx).await else {
        return send_privacy_guild_required(ctx).await;
    };
    let scope_key = gcfg.privacy_scope_key.as_str();

    let rows = privacy::list_active_consents(&state.pool, scope_key, uid).await?;
    let body = if rows.is_empty() {
        "You have no active consent grants recorded right now.\n\n-# Use `/privacy consent` to grant consent for a category."
            .to_string()
    } else {
        rows.into_iter()
            .map(|r| {
                let label = consent_label(&r.consent_type)
                    .map(Cow::Borrowed)
                    .unwrap_or_else(|| humanize_restriction_type(&r.consent_type));
                let source_label = humanize_consent_source(&r.source);
                format!(
                    "• **{label}**: granted {} via {source_label}",
                    format_discord_rel_time(&r.granted_at),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut children = vec![
        text("### 📋 Your Active Consents"),
        divider(),
        text(safe_v2_text(&body, 3_000)),
    ];
    if let Some(net_note) = shared_privacy_network_note(&gcfg) {
        children.push(text(net_note));
    }
    let card = vec![container(Color::BLURPLE, children)];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Collect all guild IDs that must undergo GDPR retention cleanup: both active guilds AND
/// inactive/departed guilds still present in PostgreSQL so retained PII never outlives its window.
pub async fn retention_target_guild_ids(state: &AppState) -> Vec<u64> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for gid in state.active_guild_ids().await {
        if seen.insert(gid) {
            out.push(gid);
        }
    }
    match db::guilds::list_guilds(&state.pool, false).await {
        Ok(rows) => {
            for row in rows {
                if let Some(gid) = crate::serde_snowflake::from_db_id(row.guild_id).map(|n| n.get())
                    && seen.insert(gid)
                {
                    out.push(gid);
                }
            }
        }
        Err(err) => {
            warn!(error = %err, "Failed listing all registered guilds for GDPR retention; continuing with active guilds");
        }
    }
    out
}

mod cleanup;
pub use cleanup::spawn_discord_cleanup_worker;

/// Daily background worker that archives expired DSRs (with integrity verification),
/// anonymizes aged privacy metadata, and prunes stale sessions across all registered guilds
/// (both active and inactive).
pub fn spawn_privacy_retention_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(120)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            for gid in retention_target_guild_ids(&state).await {
                if state.shutdown.is_cancelled() {
                    break;
                }
                if !db::jobs::try_claim_due_job(
                    &state.pool,
                    gid,
                    JOB_PRIVACY_RETENTION,
                    chrono::Duration::hours(24),
                )
                .await
                .unwrap_or(false)
                {
                    continue;
                }

                let secret = state.config.valid_privacy_archive_hash_secret();
                if secret.is_none() {
                    warn!(
                        guild_id = gid,
                        "PRIVACY_ARCHIVE_HASH_SECRET (min 32 chars) is not configured; skipping Step 1 (DSR compliance archiving) while running daily GDPR retention Steps 2–13"
                    );
                }

                match privacy::run_retention_cleanup(&state.pool, gid, secret).await {
                    Ok(report) => {
                        info!(
                            guild_id = gid,
                            dsrs_archived = report.dsrs_archived,
                            dsrs_skipped = report.dsrs_skipped_integrity,
                            dsr_archive_skipped_missing_secret =
                                report.dsr_archive_skipped_missing_secret,
                            abandoned_dsrs_scrubbed = report.abandoned_dsrs_scrubbed,
                            lifted_restrictions_anonymized = report.lifted_restrictions_anonymized,
                            revoked_consents_scrubbed = report.revoked_consents_scrubbed,
                            stale_sessions_pruned = report.stale_sessions_pruned,
                            revoked_donor_links_pruned = report.revoked_donor_links_pruned,
                            self_erasure_logs_pseudonymized =
                                report.self_erasure_logs_pseudonymized,
                            admin_audit_logs_pruned = report.admin_audit_logs_pruned,
                            "Completed daily GDPR privacy retention sweep"
                        );
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_PRIVACY_RETENTION).await;
                    }
                    Err(err) => {
                        warn!(
                            guild_id = gid,
                            error = %err,
                            "Daily GDPR privacy retention sweep failed; releasing claim for retry"
                        );
                        let _ = db::jobs::release_claim_for_retry(
                            &state.pool,
                            gid,
                            JOB_PRIVACY_RETENTION,
                            chrono::Duration::hours(24),
                        )
                        .await;
                    }
                }
            }

            if !state.shutdown.is_cancelled()
                && db::jobs::try_claim_due_job(
                    &state.pool,
                    db::jobs::GLOBAL_JOB_GUILD_ID,
                    JOB_GLOBAL_ADMIN_AUDIT_RETENTION,
                    chrono::Duration::hours(24),
                )
                .await
                .unwrap_or(false)
            {
                match privacy::prune_global_admin_audit_logs(&state.pool).await {
                    Ok(pruned) => {
                        if pruned > 0 {
                            info!(
                                admin_audit_logs_pruned = pruned,
                                "Pruned expired global (guild_id=0) admin audit logs"
                            );
                        }
                        let _ = db::jobs::record_run(
                            &state.pool,
                            db::jobs::GLOBAL_JOB_GUILD_ID,
                            JOB_GLOBAL_ADMIN_AUDIT_RETENTION,
                        )
                        .await;
                    }
                    Err(err) => {
                        warn!(
                            error = %err,
                            "Daily global admin audit log retention sweep failed; releasing claim for retry"
                        );
                        let _ = db::jobs::release_claim_for_retry(
                            &state.pool,
                            db::jobs::GLOBAL_JOB_GUILD_ID,
                            JOB_GLOBAL_ADMIN_AUDIT_RETENTION,
                            chrono::Duration::hours(24),
                        )
                        .await;
                    }
                }
            }

            // No active guild may still point to the old network key.
            if !state.shutdown.is_cancelled()
                && db::jobs::try_claim_due_job(
                    &state.pool, db::jobs::GLOBAL_JOB_GUILD_ID, "privacy_preference_history",
                    chrono::Duration::hours(24),
                ).await.unwrap_or(false)
            {
                match privacy::retention::scrub_historical_preferences(&state.pool).await {
                    Ok(rows) => {
                        info!(rows, "Completed global privacy preference retention");
                        let _ = db::jobs::record_run(&state.pool, db::jobs::GLOBAL_JOB_GUILD_ID, "privacy_preference_history").await;
                    }
                    Err(err) => {
                        warn!(error = %err, "Global privacy preference retention failed");
                        let _ = db::jobs::release_claim_for_retry(
                            &state.pool, db::jobs::GLOBAL_JOB_GUILD_ID, "privacy_preference_history", chrono::Duration::hours(24)
                        ).await;
                    }
                }
            }

            // Global daily stale session prune (`PRIV-14`): reclaims orphaned expired/revoked
            // sessions that have zero rows in `session_guild_access` / `session_guild_revocations`.
            if !state.shutdown.is_cancelled()
                && db::jobs::try_claim_due_job(
                    &state.pool,
                    db::jobs::GLOBAL_JOB_GUILD_ID,
                    JOB_GLOBAL_SESSION_PRUNE,
                    chrono::Duration::hours(24),
                )
                .await
                .unwrap_or(false)
            {
                match db::sessions::prune_stale_sessions(&state.pool).await {
                    Ok(pruned) => {
                        if pruned > 0 {
                            info!(
                                stale_sessions_pruned = pruned,
                                "Pruned expired and revoked global sessions (including orphans)"
                            );
                        }
                        let _ = db::jobs::record_run(
                            &state.pool,
                            db::jobs::GLOBAL_JOB_GUILD_ID,
                            JOB_GLOBAL_SESSION_PRUNE,
                        )
                        .await;
                    }
                    Err(err) => {
                        warn!(
                            error = %err,
                            "Daily global stale session prune failed; releasing claim for retry"
                        );
                        let _ = db::jobs::release_claim_for_retry(
                            &state.pool,
                            db::jobs::GLOBAL_JOB_GUILD_ID,
                            JOB_GLOBAL_SESSION_PRUNE,
                            chrono::Duration::hours(24),
                        )
                        .await;
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily privacy retention task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanize_consent_source_maps_db_keys_to_plain_labels() {
        assert_eq!(humanize_consent_source("bot_command"), "Discord");
        assert_eq!(humanize_consent_source("web_dashboard"), "Privacy Portal");
        assert_eq!(humanize_consent_source("web_portal"), "Privacy Portal");
        assert_eq!(humanize_consent_source("onboarding"), "Onboarding");
        assert_eq!(humanize_consent_source("api"), "Web API");
        assert_eq!(humanize_consent_source("admin"), "Staff Console");
        assert_eq!(humanize_consent_source("custom_import"), "Custom Import");
        assert_eq!(humanize_consent_source(""), "Unknown");
    }

    #[test]
    fn humanize_restriction_type_maps_known_keys_and_falls_back_cleanly() {
        assert_eq!(humanize_restriction_type("xp_tracking"), "XP tracking");
        assert_eq!(
            humanize_restriction_type("game_participation"),
            "Game participation (Tomato & Goose)"
        );
        assert_eq!(
            humanize_restriction_type("profile_data"),
            "Community profile & details"
        );
        assert_eq!(
            humanize_restriction_type("census_data"),
            "Onboarding census responses"
        );
        assert_eq!(
            humanize_restriction_type("future_feature"),
            "Future Feature"
        );
        assert_eq!(humanize_restriction_type(""), "Privacy Preference");
    }
}
