use std::time::Duration;

use chrono::DateTime;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateButton, CreateComponent};
use tracing::{info, warn};

use crate::bot::ui::{button_row, container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::privacy::{self, OPT_OUT_PERSISTENCE_NOTICE, consent_label, restriction_label};
use crate::state::AppState;

pub const JOB_PRIVACY_RETENTION: &str = "privacy_retention_cleanup";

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
}

impl RestrictionChoice {
    fn as_key(self) -> &'static str {
        match self {
            Self::XpTracking => "xp_tracking",
            Self::GameParticipation => "game_participation",
            Self::QaParticipation => "qa_participation",
            Self::BirthdayAnnouncements => "birthday_announcements",
        }
    }
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum ConsentChoice {
    #[name = "General data processing"]
    DataProcessing,
    #[name = "XP & leveling tracking"]
    XpTracking,
    #[name = "Community game participation"]
    GameParticipation,
    #[name = "Community Q&A participation"]
    QaParticipation,
    #[name = "Profile details"]
    ProfileData,
}

impl ConsentChoice {
    fn as_key(self) -> &'static str {
        match self {
            Self::DataProcessing => "data_processing",
            Self::XpTracking => "xp_tracking",
            Self::GameParticipation => "game_participation",
            Self::QaParticipation => "qa_participation",
            Self::ProfileData => "profile_data",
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

    // Fail-open lookups so a single DB error never hides the member's privacy rights information.
    let restrictions_line = match privacy::list_active_restrictions(&state.pool, uid).await {
        Ok(rows) if rows.is_empty() => "None active right now.".to_string(),
        Ok(rows) => rows
            .into_iter()
            .map(|r| {
                let label = restriction_label(&r.restriction_type).unwrap_or("Unknown");
                format!(
                    "• **{label}** (since {})",
                    format_discord_rel_time(&r.created_at)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(_) => "Couldn't load your active opt-outs right now.".to_string(),
    };

    let consents_line = match privacy::list_active_consents(&state.pool, uid).await {
        Ok(rows) if rows.is_empty() => "None recorded right now.".to_string(),
        Ok(rows) => rows
            .into_iter()
            .map(|c| {
                let label = consent_label(&c.consent_type).unwrap_or("Unknown");
                format!(
                    "• **{label}** (granted {})",
                    format_discord_rel_time(&c.granted_at)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(_) => "Couldn't load your active consents right now.".to_string(),
    };

    let dsr_url = if let Some(gid) = ctx.guild_id().map(|g| g.get()).or(state.config.guild_id) {
        privacy::resolve_effective_dsr_url(
            &state.pool,
            gid,
            state.config.public_dsr_form_url.as_deref(),
        )
        .await
    } else {
        state.config.public_dsr_form_url.clone()
    };

    let mut cards: Vec<CreateComponent<'static>> = vec![
        // Card 1: Your Current State
        container(
            Color::BLURPLE,
            vec![
                text("### 🛡️ Your Privacy Status"),
                divider(),
                text(safe_v2_text(
                    &format!("**Your active opt-outs**\n{restrictions_line}"),
                    1_500,
                )),
                text(safe_v2_text(
                    &format!("**Your active consents**\n{consents_line}"),
                    1_500,
                )),
            ],
        ),
        // Card 2: Quick Actions
        container(
            Color::BLURPLE,
            vec![
                text("### ⚡ Quick Privacy Actions"),
                divider(),
                text(
                    "• `/privacy opt-out` — Pause future tracking for XP, games, or Q&A\n\
                     • `/privacy opt-in` — Resume a feature you previously opted out of\n\
                     • `/privacy consent` / `/privacy revoke-consent` — Manage your consents\n\
                     • `/privacy view-consent` — Review active consents and timestamps",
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
                    "• **Onboarding & Activity:** Approval status, server message counts for Welcome Wagon graduation\n\
                     • **Levels & Games:** XP, level, Tomato Game stats and bag inventory\n\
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
                text(
                    "• **Get a copy:** Download everything we hold about you in JSON or CSV\n\
                     • **Delete your data:** Erase your personal data and redact/anonymize your submissions\n\
                     • **Pause tracking:** Opt out of XP, games, or Q&A at any time\n\
                     • **Correct or object:** Ask staff to fix inaccurate records or stop a specific use\n\
                     -# We respond to all formal requests within 30 days.",
                ),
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
        && let Ok(mut parsed) = url::Url::parse(url.trim())
        && matches!(parsed.scheme(), "https" | "http")
    {
        let mut buttons =
            vec![CreateButton::new_link(parsed.to_string()).label("Open Data Rights Form")];
        if is_dashboard_origin_url(&parsed, &state) {
            parsed.set_path("/privacy");
            parsed.set_query(None);
            parsed.set_fragment(None);
            buttons.insert(
                0,
                CreateButton::new_link(parsed.to_string()).label("Privacy Settings"),
            );
            parsed.set_path("/legal/privacy");
            buttons.push(CreateButton::new_link(parsed.to_string()).label("Privacy Policy"));
        }
        card5_children.push(divider());
        card5_children.push(button_row(buttons));
    }
    cards.push(container(Color::BLURPLE, card5_children));

    send_v2_deferred(ctx, cards, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Opt out of future data collection for a specific feature.
#[poise::command(slash_command, rename = "opt-out")]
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
    let key = category.as_key();
    let label = restriction_label(key).unwrap_or(key);

    let (_, created) = privacy::add_restriction(&state.pool, uid, key, reason.as_deref()).await?;

    let headline = if created {
        format!("### ✅ Opted Out of {label}")
    } else {
        format!("### ℹ️ Already Opted Out of {label}")
    };

    let card = vec![container(
        Color::DARK_GREEN,
        vec![
            text(headline),
            divider(),
            text(format!(
                "We will not collect or process new **{label}** data for your account while this opt-out is active.\n\n\
                 {OPT_OUT_PERSISTENCE_NOTICE}\n\n\
                 -# Run `/privacy opt-in` anytime if you change your mind."
            )),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Resume data collection for a feature you previously opted out of.
#[poise::command(slash_command, rename = "opt-in")]
pub async fn opt_in(
    ctx: BotContext<'_>,
    #[description = "Feature to opt back into"] category: RestrictionChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let key = category.as_key();
    let label = restriction_label(key).unwrap_or(key);

    let lifted = privacy::lift_restriction(&state.pool, uid, key, uid).await?;

    let (color, title, body) = if lifted {
        (
            Color::DARK_GREEN,
            format!("### ✅ Opted Back In — {label}"),
            format!(
                "Your opt-out for **{label}** has been lifted. You can participate normally again."
            ),
        )
    } else {
        (
            Color::BLURPLE,
            format!("### ℹ️ No Active Opt-Out — {label}"),
            format!("You didn't have an active opt-out for **{label}**."),
        )
    };

    let card = vec![container(color, vec![text(title), divider(), text(body)])];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Record your explicit consent for a processing category.
#[poise::command(slash_command)]
pub async fn consent(
    ctx: BotContext<'_>,
    #[description = "Consent category to grant"] category: ConsentChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let key = category.as_key();
    let label = consent_label(key).unwrap_or(key);

    let (row, created) = privacy::grant_consent(&state.pool, uid, key, "bot_command").await?;

    let title = if created {
        format!("### ✅ Consent Recorded — {label}")
    } else {
        format!("### ℹ️ Consent Already Active — {label}")
    };
    let card = vec![container(
        Color::DARK_GREEN,
        vec![
            text(title),
            divider(),
            text(format!(
                "Consent for **{label}** is active (recorded {}).\n\n\
                 -# You can revoke it anytime with `/privacy revoke-consent`.",
                format_discord_rel_time(&row.granted_at)
            )),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Revoke a previously granted consent.
#[poise::command(slash_command, rename = "revoke-consent")]
pub async fn revoke_consent(
    ctx: BotContext<'_>,
    #[description = "Consent category to revoke"] category: ConsentChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();
    let key = category.as_key();
    let label = consent_label(key).unwrap_or(key);

    let revoked = privacy::revoke_consent(&state.pool, uid, key).await?;

    let (color, title, body) = if revoked {
        (
            Color::ORANGE,
            format!("### ✅ Consent Revoked — {label}"),
            format!(
                "Your recorded consent for **{label}** has been revoked.\n\n\
                 -# Note: consent records are kept for transparency and accountability. To immediately pause XP tracking, Tomato/Goose games, or Community Q&A collection, run `/privacy opt-out`."
            ),
        )
    } else {
        (
            Color::BLURPLE,
            format!("### ℹ️ No Active Consent — {label}"),
            format!("You did not have an active consent grant for **{label}**."),
        )
    };

    let card = vec![container(color, vec![text(title), divider(), text(body)])];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// List all of your currently active consents.
#[poise::command(slash_command, rename = "view-consent")]
pub async fn view_consent(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();

    let rows = privacy::list_active_consents(&state.pool, uid).await?;
    let body = if rows.is_empty() {
        "You have no active consent grants recorded right now.\n\n-# Use `/privacy consent` to grant consent for a category."
            .to_string()
    } else {
        rows.into_iter()
            .map(|r| {
                let label = consent_label(&r.consent_type).unwrap_or("Unknown");
                format!(
                    "• **{label}** — granted {} via `{}`",
                    format_discord_rel_time(&r.granted_at),
                    r.source
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let card = vec![container(
        Color::BLURPLE,
        vec![
            text("### 📋 Your Active Consents"),
            divider(),
            text(safe_v2_text(&body, 3_000)),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Daily background worker that archives expired DSRs (with integrity verification),
/// anonymizes aged privacy metadata, and prunes stale sessions.
pub fn spawn_privacy_retention_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(120)) => {}
        }

        loop {
            if let Some(gid) = state.config.guild_id
                && db::jobs::is_due(
                    &state.pool,
                    JOB_PRIVACY_RETENTION,
                    chrono::Duration::hours(24),
                )
                .await
                .unwrap_or(false)
            {
                let Some(secret) = state.config.valid_privacy_archive_hash_secret() else {
                    warn!(
                        "Skipping daily GDPR privacy retention sweep: PRIVACY_ARCHIVE_HASH_SECRET (min 32 chars) is not configured"
                    );
                    tokio::select! {
                        _ = state.shutdown.cancelled() => {
                            info!("Stopping daily privacy retention task");
                            break;
                        }
                        _ = interval.tick() => continue,
                    }
                };
                match privacy::run_retention_cleanup(&state.pool, gid, secret).await {
                    Ok(report) => {
                        info!(
                            dsrs_archived = report.dsrs_archived,
                            dsrs_skipped = report.dsrs_skipped_integrity,
                            lifted_restrictions_anonymized = report.lifted_restrictions_anonymized,
                            revoked_consents_scrubbed = report.revoked_consents_scrubbed,
                            stale_sessions_pruned = report.stale_sessions_pruned,
                            "Completed daily GDPR privacy retention sweep"
                        );
                        let _ = db::jobs::record_run(&state.pool, JOB_PRIVACY_RETENTION).await;
                    }
                    Err(err) => {
                        warn!(error = %err, "Daily GDPR privacy retention sweep failed; will retry");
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
