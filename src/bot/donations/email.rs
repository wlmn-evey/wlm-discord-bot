use chrono::{Duration, Utc};
use tracing::info;

use crate::state::AppState;

/// Deliver a 6-digit self-service donation verification code to `to_email` via Resend (primary)
/// or an optional HTTPS email webhook fallback. Plaintext email and code are NEVER logged.
pub async fn send_claim_verification_email(
    state: &AppState,
    to_email: &str,
    verification_code: &str,
    ttl_minutes: i64,
) -> Result<&'static str, String> {
    let ttl_minutes = ttl_minutes.clamp(5, 60);
    let org_name = resolve_email_org_name(state).await;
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

async fn resolve_email_org_name(state: &AppState) -> String {
    if let Some(pgid) = state.primary_guild_id().await {
        let gcfg = state.guild_config(pgid).await;
        let resolved = gcfg.effective_organization_name(&state.config);
        if resolved != crate::config::DEFAULT_ORGANIZATION_NAME {
            return resolved;
        }
    }
    state
        .config
        .default_organization_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "our community".to_string())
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
