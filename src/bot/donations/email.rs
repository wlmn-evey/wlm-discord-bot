use chrono::{Duration, Utc};
use tracing::info;

use crate::state::AppState;

/// Deliver a 6-digit self-service donation verification code to `to_email` via Resend (primary)
/// or an optional HTTPS email webhook fallback. Plaintext email and code are NEVER logged.
pub async fn send_claim_verification_email(
    state: &AppState,
    guild_id: u64,
    to_email: &str,
    verification_code: &str,
    ttl_minutes: i64,
) -> Result<&'static str, String> {
    let ttl_minutes = ttl_minutes.clamp(5, 60);
    let org_name = resolve_email_org_name(state, guild_id).await;
    if let (Some(api_key), Some(from_addr)) = (
        state.config.resend_api_key.as_deref(),
        state.config.donation_email_from.as_deref(),
    ) {
        send_via_resend(
            &state.http_client,
            &state.config.resend_api_base_url,
            api_key,
            from_addr,
            to_email,
            verification_code,
            ttl_minutes,
            &org_name,
        )
        .await?;
        info!(
            provider = "resend",
            "Sent donation claim verification email"
        );
        return Ok("resend");
    }

    if let Some(webhook_url) = state.config.donation_email_webhook_url.as_deref() {
        let valid_scheme = webhook_url.starts_with("https://")
            || (cfg!(debug_assertions) && webhook_url.starts_with("http://"));
        if !valid_scheme {
            return Err("DONATION_EMAIL_WEBHOOK_URL must use https://.".to_string());
        }
        send_via_webhook(
            &state.http_client,
            webhook_url,
            state.config.donation_email_webhook_token.as_deref(),
            to_email,
            verification_code,
            ttl_minutes,
        )
        .await?;
        info!(
            provider = "webhook",
            "Sent donation claim verification email"
        );
        return Ok("webhook");
    }

    Err(
        "Email delivery is not configured. Set RESEND_API_KEY + DONATION_EMAIL_FROM (or DONATION_EMAIL_WEBHOOK_URL)."
            .to_string(),
    )
}

/// Resolve the organization display name for a claiming guild's verification email.
/// Uses the claiming guild's `effective_organization_name(&config)` (falling back to
/// `"our community"` only when no per-guild org name, env `ORGANIZATION_NAME`, or guild name exists).
pub fn resolve_email_org_name_from_config(
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
    config: &crate::config::AppConfig,
) -> String {
    let resolved = gcfg.effective_organization_name(config);
    if resolved != crate::config::DEFAULT_ORGANIZATION_NAME {
        resolved
    } else {
        "our community".to_string()
    }
}

async fn resolve_email_org_name(state: &AppState, guild_id: u64) -> String {
    let gcfg = state.guild_config(guild_id).await;
    resolve_email_org_name_from_config(&gcfg, &state.config)
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[allow(clippy::too_many_arguments)]
async fn send_via_resend(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    from: &str,
    to_email: &str,
    code: &str,
    ttl_minutes: i64,
    org_name: &str,
) -> Result<(), String> {
    let url = format!("{}/emails", base_url.trim_end_matches('/'));
    let subject = if org_name == "our community" {
        "Your Supporter Verification Code".to_string()
    } else {
        format!("Your {org_name} Supporter Verification Code")
    };
    let text = format!(
        "Thank you for supporting {org_name}!\n\n\
         Your 6-digit verification code is: {code}\n\n\
         Enter this code on the Supporter Claim page within {ttl_minutes} minutes to link your donation and receive your Discord Supporter role.\n\n\
         Privacy note: We never store your plaintext email address — only an irreversible cryptographic hash is saved.\n\n\
         If you didn't request this code, you can safely ignore this email."
    );
    let org_html = escape_html(org_name);
    let html = format!(
        r#"<div style="font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; max-width: 520px; margin: 0 auto; padding: 24px; color: #111827;">
  <h2 style="margin: 0 0 12px; color: #4f46e5;">Thank you for supporting {org_html}!</h2>
  <p style="font-size: 15px; line-height: 1.5; margin: 0 0 18px;">Enter this 6-digit verification code on the Supporter Claim page to receive your Discord Supporter role:</p>
  <div style="background: #f3f4f6; border: 1px solid #d1d5db; border-radius: 10px; padding: 16px; text-align: center; font-size: 32px; font-weight: 700; letter-spacing: 6px; font-family: monospace; color: #111827; margin-bottom: 18px;">{code}</div>
  <p style="font-size: 13px; color: #4b5563; margin: 0 0 10px;">This code expires in <strong>{ttl_minutes} minutes</strong>.</p>
  <p style="font-size: 12px; color: #6b7280; margin: 0;">We never store your plaintext email address — only a one-way cryptographic hash is kept. If you did not request this code, you can safely ignore this email.</p>
</div>"#
    );

    let payload = serde_json::json!({
        "from": from,
        "to": [to_email],
        "subject": subject,
        "text": text,
        "html": html,
    });

    let resp = client
        .post(&url)
        .bearer_auth(api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Resend HTTP request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(format!(
            "Resend API rejected email delivery (HTTP {status})."
        ));
    }

    Ok(())
}

async fn send_via_webhook(
    client: &reqwest::Client,
    webhook_url: &str,
    bearer_token: Option<&str>,
    to_email: &str,
    code: &str,
    ttl_minutes: i64,
) -> Result<(), String> {
    let expires_at = (Utc::now() + Duration::minutes(ttl_minutes))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let payload = serde_json::json!({
        "type": "donation_claim_verification_code",
        "message": {
            "toEmail": to_email,
            "verificationCode": code,
            "expiresAt": expires_at,
        }
    });

    let mut req = client.post(webhook_url).json(&payload);
    if let Some(tok) = bearer_token.map(str::trim).filter(|t| !t.is_empty()) {
        req = req.bearer_auth(tok);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Email webhook request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        return Err(format!(
            "Email delivery webhook rejected request (HTTP {status})."
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::config::AppConfig;
    use crate::db::guilds::ResolvedGuildConfig;

    #[test]
    fn resolve_email_org_name_resolves_per_guild_then_env_then_guild_name_then_default() {
        let empty_cfg = AppConfig::from_map(&HashMap::new());

        let guild_a = ResolvedGuildConfig {
            guild_id: 1,
            guild_name: Some("Primary Server".to_string()),
            organization_name: Some("Primary Org".to_string()),
            ..Default::default()
        };
        let guild_b = ResolvedGuildConfig {
            guild_id: 2,
            guild_name: Some("Cedar Grove Discord".to_string()),
            organization_name: Some("Cedar Grove Mutual Aid".to_string()),
            ..Default::default()
        };
        assert_eq!(
            resolve_email_org_name_from_config(&guild_a, &empty_cfg),
            "Primary Org"
        );
        assert_eq!(
            resolve_email_org_name_from_config(&guild_b, &empty_cfg),
            "Cedar Grove Mutual Aid"
        );

        // Falls back to env ORGANIZATION_NAME when per-guild organization_name is unset.
        let mut env_with_org = HashMap::new();
        env_with_org.insert("ORGANIZATION_NAME".into(), "Global Network".into());
        let env_cfg = AppConfig::from_map(&env_with_org);
        let guild_no_org = ResolvedGuildConfig {
            guild_id: 3,
            guild_name: Some("Oak Server".to_string()),
            organization_name: None,
            ..Default::default()
        };
        assert_eq!(
            resolve_email_org_name_from_config(&guild_no_org, &env_cfg),
            "Global Network"
        );
        // Per-guild organization_name still overrides env ORGANIZATION_NAME.
        assert_eq!(
            resolve_email_org_name_from_config(&guild_b, &env_cfg),
            "Cedar Grove Mutual Aid"
        );

        // Falls back to guild_name when both organization_name and env ORGANIZATION_NAME are unset.
        assert_eq!(
            resolve_email_org_name_from_config(&guild_no_org, &empty_cfg),
            "Oak Server"
        );

        // Falls back to neutral "our community" when all names are absent.
        let unnamed_guild = ResolvedGuildConfig::default();
        assert_eq!(
            resolve_email_org_name_from_config(&unnamed_guild, &empty_cfg),
            "our community"
        );
    }
}
