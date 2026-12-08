pub mod email;
pub mod givebutter;
pub mod reconcile;
pub mod roles;

use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateInteractionResponse, CreateInteractionResponseFollowup, EditInteractionResponse, GuildId,
    MessageFlags, RoleId,
};

use crate::bot::ui::{button_row, container, divider, send_v2_deferred, text, unicode_emoji};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;

pub use reconcile::{run_donation_reconciliation, spawn_donation_reconciliation_task};
pub use roles::{
    SupporterRevocationOutcome, grant_supporter_role_across_participating_guilds,
    grant_supporter_role_and_notify, grant_supporter_role_with_options, is_reserved_supporter_role,
    member_has_role_in_cache, resync_supporter_role_on_join,
    revoke_supporter_role_across_participating_guilds,
    revoke_supporter_role_across_participating_guilds_checked, revoke_supporter_role_and_notify,
    validate_supporter_role,
};

const RESYNC_BUTTON_TIMEOUT_SECS: u64 = 120;

fn is_valid_http_link(raw: &str) -> bool {
    let trimmed = raw.trim();
    match url::Url::parse(trimmed) {
        Ok(parsed) => matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        Err(_) => false,
    }
}

/// Returns `true` when `raw` is a configured donation link (not empty, invalid, or the bare
/// unconfigured `https://givebutter.com` root placeholder).
pub(crate) fn is_configured_donation_url(raw: &str) -> bool {
    let trimmed = raw.trim().trim_end_matches('/');
    if !is_valid_http_link(trimmed) {
        return false;
    }
    if let Ok(parsed) = url::Url::parse(trimmed)
        && parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("givebutter.com"))
        && parsed.path().trim_matches('/').is_empty()
    {
        return false;
    }
    true
}

/// Support this community on Givebutter and optionally claim your Discord Supporter role
#[poise::command(slash_command, guild_only)]
pub async fn donate(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let Some(guild_id) = ctx.guild_id().map(|g| g.get()) else {
        let mut children = vec![
            text("## 💛 Run Inside a Server or Use the Web Portal"),
            divider(),
            text(
                "Please run `/donate` inside the server whose Supporter perks you want to view or re-sync.\n\n\
                 You can also donate or manage your Supporter role anytime on the web portal.",
            ),
        ];
        if let Some(claim_base) = state
            .config
            .resolved_public_donate_claim_url()
            .filter(|u| is_valid_http_link(u))
        {
            children.push(divider());
            children.push(button_row(vec![
                CreateButton::new_link(claim_base)
                    .label("Open Donation Portal")
                    .emoji(unicode_emoji("💛")),
            ]));
        }
        let card = container(Color::GOLD, children);
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    };

    let gcfg = state.guild_config(guild_id).await;
    if !gcfg.share_givebutter_supporters {
        let card = container(
            Color::DARK_GREY,
            vec![
                text("## 💛 Donations Not Enabled Here"),
                divider(),
                text(
                    "Givebutter donations and Supporter roles aren't enabled for this server. If you're a server admin and want to join the shared Community Network, contact the bot owner.",
                ),
            ],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let fallback_supporter_role = if gcfg.is_primary {
        state.config.supporter_role_id
    } else {
        None
    };
    let settings = db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        fallback_supporter_role,
    )
    .await
    .unwrap_or_else(|_| {
        db::donations::DonationSettingsRow::default_for_guild(
            guild_id,
            &state.config.givebutter_donation_url,
            fallback_supporter_role,
        )
    });

    let primary_guild_id = state.primary_guild_id().await;
    let ledger_guild_id = primary_guild_id.unwrap_or(guild_id);
    // Authoritative shared donation policy (URL, self-service claim toggle, code TTL) always comes
    // from the Primary Guild row, while Supporter role & confirmation DM stay local to this guild.
    let policy_settings = if ledger_guild_id == guild_id {
        settings.clone()
    } else {
        db::donations::get_settings(
            &state.pool,
            ledger_guild_id,
            &state.config.givebutter_donation_url,
            state.config.supporter_role_id,
        )
        .await
        .unwrap_or_else(|_| settings.clone())
    };
    let mut existing_links =
        db::donations::list_links_for_member(&state.pool, guild_id, ctx.author().id.get())
            .await
            .unwrap_or_default();
    if !existing_links.iter().any(|l| l.status == "verified")
        && let Some(pgid) = primary_guild_id
        && pgid != guild_id
    {
        let primary_links =
            db::donations::list_links_for_member(&state.pool, pgid, ctx.author().id.get())
                .await
                .unwrap_or_default();
        existing_links.extend(primary_links);
    }
    let active_verified = existing_links
        .iter()
        .find(|l| l.status == "verified")
        .cloned();

    if !policy_settings.enabled || !is_configured_donation_url(&policy_settings.donation_url) {
        let setup_hint = crate::bot::dashboard_guild_url(&state, guild_id, "configuration")
            .map(|u| format!(" Admins can configure a donation URL in [Setup & Settings]({u})."))
            .unwrap_or_else(|| {
                " Admins can configure a donation URL in the Staff Dashboard.".to_string()
            });
        let card = container(
            Color::DARK_GREY,
            vec![
                text("## 💛 Donations Not Configured Yet"),
                divider(),
                text(format!(
                    "Donations aren't configured for this server yet.{setup_hint}"
                )),
            ],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let safe_donation_url = policy_settings.donation_url.trim().to_string();
    let org_name = gcfg.effective_organization_name(&state.config);
    let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;

    let claim_url = if policy_settings.self_service_claim_enabled {
        state
            .config
            .resolved_public_donate_claim_url()
            .filter(|u| is_valid_http_link(u))
            .map(|base| {
                if gcfg.is_primary {
                    base
                } else if let Ok(mut parsed) = url::Url::parse(&base) {
                    parsed
                        .query_pairs_mut()
                        .append_pair("guild_id", &guild_id.to_string());
                    parsed.to_string()
                } else {
                    format!("{base}?guild_id={guild_id}")
                }
            })
    } else {
        None
    };

    let missing_supporter_role = if active_verified.is_some()
        && guild_id > 0
        && let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id)
    {
        let rid = RoleId::new(role_nz.get());
        if let Some(member) = ctx.author_member().await {
            !member.roles.contains(&rid)
        } else if let Some(handle) = state.discord_handle().await {
            member_has_role_in_cache(&handle, GuildId::new(guild_id), ctx.author().id, rid)
                == Some(false)
        } else {
            false
        }
    } else {
        false
    };

    let resync_custom_id = format!("donate_resync_{}_{}", ctx.id(), ctx.author().id.get());

    let build_card = |show_resync_button: bool, resync_status: Option<&str>| {
        let help_channel_hint = if ask_mod_ready {
            "open `/ask-a-mod open`"
        } else {
            "reach out to a moderator"
        };
        let mut children = vec![
            text(format!("## 💛 Support {org_name}")),
            divider(),
            text(
                "Your donation helps sustain the community and fund programs that support our members.\n\
                 *Donating anonymously is always welcome — claiming the Discord Supporter role is 100% optional.*",
            ),
        ];

        if let Some(ref link) = active_verified {
            children.push(divider());
            let mut verified_line = format!(
                "✅ **You're already a verified Supporter!** Linked privately via `{}`.",
                link.masked_email
            );
            if let Some(status_msg) = resync_status {
                verified_line.push_str("\n\n");
                verified_line.push_str(status_msg);
            } else if show_resync_button {
                verified_line.push_str(
                    "\n\n⚠️ Your Supporter role isn't currently applied in this server (for example, if you left and rejoined). Click **Re-sync Supporter Role** below to re-apply it.",
                );
            }
            children.push(text(verified_line));
        }

        children.push(divider());
        if let Some(ref url) = claim_url {
            let email_ready = state.config.donation_email_provider() != "unconfigured"
                && state.config.valid_donation_hash_secret().is_some();
            let instructions = if email_ready {
                format!(
                    "**How to claim your Supporter role (optional):**\n\
                     1. Donate any amount (one-time or recurring) using **Donate via Givebutter** below.\n\
                     2. Open **Claim Supporter Role** and sign in with Discord.\n\
                     3. Enter the **exact email address** you used on Givebutter — we'll email you a **6-digit verification code** (valid for {} minutes).\n\
                     4. Enter your 6-digit code to apply your Supporter role automatically!\n\n\
                     -# 🔒 Privacy first: we never save your plaintext email — only an irreversible cryptographic hash. Need help? {help_channel_hint}.",
                    policy_settings.code_ttl_minutes
                )
            } else {
                format!(
                    "**How to claim your Supporter role (optional):**\n\
                     1. Donate any amount using **Donate via Givebutter** below.\n\
                     2. Visit **Claim Supporter Role** ({url}) or {help_channel_hint} with the email you donated with so an admin can verify your Supporter role.\n\n\
                     -# 🔒 Privacy first: we never store plaintext donor emails — only a one-way cryptographic hash."
                )
            };
            children.push(text(instructions));
        } else {
            children.push(text(format!(
                "**How to claim your Supporter role (optional):**\n\
                 1. Donate any amount using **Donate via Givebutter** below.\n\
                 2. Please {help_channel_hint} and share the email address you donated with so an admin can confirm and apply your Supporter role.\n\n\
                 -# 🔒 Privacy first: we never store plaintext donor emails — only a one-way cryptographic hash."
            )));
        }

        let mut buttons = vec![
            CreateButton::new_link(&safe_donation_url)
                .label("Donate via Givebutter")
                .emoji(unicode_emoji("💛")),
        ];
        if let Some(ref url) = claim_url {
            buttons.push(
                CreateButton::new_link(url)
                    .label("Claim Supporter Role")
                    .emoji(unicode_emoji("✨")),
            );
        }
        if show_resync_button {
            buttons.push(
                CreateButton::new(&resync_custom_id)
                    .label("Re-sync Supporter Role")
                    .style(ButtonStyle::Primary)
                    .emoji(unicode_emoji("🔄")),
            );
        }
        children.push(button_row(buttons));

        container(Color::GOLD, children)
    };

    let initial_card = build_card(missing_supporter_role, None);
    send_v2_deferred(ctx, vec![initial_card], CreateAllowedMentions::new()).await?;

    if !missing_supporter_role {
        return Ok(());
    }
    let Some(verified_link) = active_verified.as_ref() else {
        return Ok(());
    };

    let caller_id = ctx.author().id;
    let filter_id = resync_custom_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == filter_id)
        .timeout(Duration::from_secs(RESYNC_BUTTON_TIMEOUT_SECS))
        .stream();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(RESYNC_BUTTON_TIMEOUT_SECS);
    while let Some(comp) = tokio::select! {
        _ = state.shutdown.cancelled() => None,
        res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
    } {
        if comp.user.id != caller_id {
            continue;
        }
        let _ = comp
            .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
            .await;

        let mut still_verified =
            db::donations::member_has_active_verified_link(&state.pool, guild_id, caller_id.get())
                .await
                .unwrap_or(false);
        if !still_verified
            && let Some(pgid) = primary_guild_id
            && pgid != guild_id
        {
            still_verified =
                db::donations::member_has_active_verified_link(&state.pool, pgid, caller_id.get())
                    .await
                    .unwrap_or(false);
        }
        let help_fallback = if ask_mod_ready {
            "open `/ask-a-mod open`"
        } else {
            "message a moderator"
        };
        let status_msg: String = if !still_verified {
            format!(
                "⚠️ Your verified donor link is no longer active. Please re-claim or {help_fallback} for help."
            )
        } else if grant_supporter_role_with_options(
            &state,
            guild_id,
            caller_id.get(),
            verified_link.id,
            &settings,
            "Member re-synced verified Supporter role via /donate",
            false,
        )
        .await
        {
            format!(
                "✅ **Supporter role re-applied!** Welcome back and thank you for supporting {org_name}."
            )
        } else {
            format!(
                "⚠️ Couldn't re-apply the Supporter role right now (the role may be misconfigured or above the bot). Please {help_fallback} so staff can help."
            )
        };

        let updated_card = build_card(false, Some(&status_msg));
        if comp
            .edit_response(
                ctx.http(),
                EditInteractionResponse::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(vec![updated_card])
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
            .is_err()
        {
            let _ = comp
                .create_followup(
                    ctx.http(),
                    CreateInteractionResponseFollowup::new()
                        .content(status_msg)
                        .ephemeral(true),
                )
                .await;
        }
        break;
    }

    Ok(())
}
