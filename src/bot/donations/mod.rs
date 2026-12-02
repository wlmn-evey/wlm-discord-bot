pub mod email;
pub mod givebutter;
pub mod reconcile;
pub mod roles;

use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateButton};

use crate::bot::ui::{button_row, container, divider, send_v2_deferred, text, unicode_emoji};
use crate::bot::{BotContext, BotError};
use crate::db;

pub use reconcile::{run_donation_reconciliation, spawn_donation_reconciliation_task};
pub use roles::{grant_supporter_role_and_notify, revoke_supporter_role_and_notify};

/// Support WLMN on Givebutter and optionally claim your Discord Supporter role
#[poise::command(slash_command)]
pub async fn donate(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let guild_id = ctx
        .guild_id()
        .map(|g| g.get())
        .or(state.config.guild_id)
        .unwrap_or(0);

    let settings = db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        state.config.supporter_role_id,
    )
    .await
    .unwrap_or_else(|_| {
        db::donations::DonationSettingsRow::default_for_guild(
            guild_id,
            &state.config.givebutter_donation_url,
            state.config.supporter_role_id,
        )
    });

    let existing_links = if guild_id > 0 {
        db::donations::list_links_for_member(&state.pool, guild_id, ctx.author().id.get())
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let active_verified = existing_links.iter().find(|l| l.status == "verified");

    let claim_url = if settings.self_service_claim_enabled {
        state.config.resolved_public_donate_claim_url()
    } else {
        None
    };

    let mut children = vec![
        text("## 💛 Support the Wanna Learn More Network"),
        divider(),
        text(
            "Your donation helps sustain the community and fund programs that support our members.\n\
             *Donating anonymously is always welcome — claiming the Discord Supporter role is 100% optional.*",
        ),
    ];

    if let Some(link) = active_verified {
        children.push(divider());
        children.push(text(format!(
            "✅ **You're already a verified Supporter!** Linked privately via `{}`.",
            link.masked_email
        )));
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
                 -# 🔒 Privacy first: we never save your plaintext email — only an irreversible cryptographic hash. Need help? Open `/ask-a-mod`.",
                settings.code_ttl_minutes
            )
        } else {
            format!(
                "**How to claim your Supporter role (optional):**\n\
                 1. Donate any amount using **Donate via Givebutter** below.\n\
                 2. Visit **Claim Supporter Role** ({url}) or reach out via `/ask-a-mod` with the email you donated with so an admin can verify your Supporter role.\n\n\
                 -# 🔒 Privacy first: we never store plaintext donor emails — only a one-way cryptographic hash."
            )
        };
        children.push(text(instructions));
    } else {
        children.push(text(
            "**How to claim your Supporter role (optional):**\n\
             1. Donate any amount using **Donate via Givebutter** below.\n\
             2. Open `/ask-a-mod` and share the email address you donated with so an admin can confirm and apply your Supporter role.\n\n\
             -# 🔒 Privacy first: we never store plaintext donor emails — only a one-way cryptographic hash.",
        ));
    }

    let mut buttons = vec![
        CreateButton::new_link(&settings.donation_url)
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
    children.push(button_row(buttons));

    let card = container(Color::GOLD, children);
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}
