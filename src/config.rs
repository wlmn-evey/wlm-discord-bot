use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};

use regex::Regex;

pub const PLACEHOLDER_ID: u64 = 1_234_567_890;
pub const DEFAULT_PRONOUN_REGEX: &str = r"\([^()]*\/[^()]*\)";
pub const DEFAULT_BOT_NAME: &str = "WLMNOP";
pub const DEFAULT_ORGANIZATION_NAME: &str = "this community";
pub const MAX_BOT_NICKNAME_LEN: usize = 32;
pub const DEFAULT_DB_MAX_CONNECTIONS: u32 = 16;
pub const MIN_DB_MAX_CONNECTIONS: u32 = 4;
pub const MAX_DB_MAX_CONNECTIONS: u32 = 40;

/// IPv4 or IPv6 address / CIDR block for `TRUSTED_PROXY_IPS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNetwork {
    network: IpAddr,
    prefix_len: u8,
}

impl IpNetwork {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
            let ip: IpAddr = ip_part.trim().parse().ok()?;
            let prefix_len: u8 = prefix_part.trim().parse().ok()?;
            let max_bits = match ip {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            if prefix_len > max_bits {
                return None;
            }
            Some(Self {
                network: ip,
                prefix_len,
            })
        } else {
            let ip: IpAddr = trimmed.parse().ok()?;
            let prefix_len = match ip {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            Some(Self {
                network: ip,
                prefix_len,
            })
        }
    }

    pub fn contains(&self, candidate: IpAddr) -> bool {
        match (self.network, candidate.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask = u32::MAX << (32 - self.prefix_len);
                (u32::from(net) & mask) == (u32::from(ip) & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask = u128::MAX << (128 - self.prefix_len);
                (u128::from(net) & mask) == (u128::from(ip) & mask)
            }
            (IpAddr::V6(net), IpAddr::V4(ip)) => {
                // Handle broader IPv6 ranges (e.g. `::/0`) or explicit IPv4-mapped IPv6 CIDRs
                // (e.g. `::ffff:10.0.0.0/104`) against both IPv4-mapped IPv6 and plain IPv4 peers.
                if let IpAddr::V6(orig_v6) = candidate {
                    if self.prefix_len == 0 {
                        return true;
                    }
                    let mask = u128::MAX << (128 - self.prefix_len);
                    return (u128::from(net) & mask) == (u128::from(orig_v6) & mask);
                }
                if self.prefix_len >= 96
                    && let Some(net_v4) = net.to_ipv4_mapped()
                {
                    let v4_prefix = self.prefix_len - 96;
                    if v4_prefix == 0 {
                        return true;
                    }
                    let mask = u32::MAX << (32 - v4_prefix);
                    return (u32::from(net_v4) & mask) == (u32::from(ip) & mask);
                }
                false
            }
            (IpAddr::V4(_), IpAddr::V6(_)) => false,
        }
    }
}

#[derive(Clone)]
pub struct AppConfig {
    // Discord Bot
    pub discord_bot_token: Option<String>,
    /// Optional primary guild ID (loaded from `PRIMARY_GUILD_ID` or legacy `GUILD_ID`).
    /// Used as the default target for public portals / legacy single-guild `.env` seeding.
    pub guild_id: Option<u64>,
    /// Optional allowlist of Discord guild IDs (`ALLOWED_GUILD_IDS`).
    /// When unset/empty, any server the bot is invited to is allowed.
    /// If `ALLOWED_GUILD_IDS` is set to a non-empty value with invalid tokens or zero valid IDs,
    /// `validate()` reports an error and `is_guild_allowed()` fails closed rather than allowing all.
    pub allowed_guild_ids: HashSet<u64>,
    pub allowed_guild_ids_configured: bool,
    pub invalid_allowed_guild_ids: Vec<String>,
    pub bot_owner_ids: HashSet<u64>,

    // Member Approval
    pub approval_waiting_room_channel_id: Option<u64>,
    pub approval_unapproved_role_id: Option<u64>,
    pub approval_member_role_id: Option<u64>,
    pub pronoun_regex: String,

    // Welcome Wagon
    pub welcome_wagon_role_id: Option<u64>,
    pub welcome_new_in_town_role_id: Option<u64>,
    pub welcome_wagon_report_channel_id: Option<u64>,
    pub welcome_graduation_threshold: i64,

    // Flag Moderation & Logging
    pub flag_moderator_role_ids: HashSet<u64>,
    pub flag_notify_user_ids: Vec<u64>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,

    // Database & Logging
    pub database_url: String,
    /// Maximum PostgreSQL pool connections (`DB_MAX_CONNECTIONS`, default `16`, valid `4..=40`).
    pub db_max_connections: u32,
    pub invalid_db_max_connections: Option<String>,
    pub log_dir: String,

    // Dashboard HTTP API
    pub api_bind_addr: SocketAddr,
    pub dashboard_origin: String,
    pub public_api_origins: Vec<String>,
    pub trusted_proxy_ips: Vec<IpNetwork>,
    pub public_qa_api_key: Option<String>,
    pub public_dsr_form_url: Option<String>,
    pub privacy_archive_hash_secret: Option<String>,
    pub static_frontend_dir: Option<String>,
    /// Optional deployment-level community / organization display name (`ORGANIZATION_NAME`).
    pub default_organization_name: Option<String>,

    // Dashboard Discord OAuth2 Auth
    pub discord_api_base_url: String,
    pub discord_client_id: Option<String>,
    pub discord_client_secret: Option<String>,
    pub discord_redirect_uri: Option<String>,
    pub session_secret: Option<String>,
    pub dashboard_allow_unauthenticated_local: bool,

    // Givebutter Donor Integration & Claim Verification Email
    pub givebutter_api_key: Option<String>,
    pub givebutter_webhook_secret: Option<String>,
    pub givebutter_api_base_url: String,
    pub givebutter_donation_url: String,
    pub givebutter_donation_url_configured: bool,
    pub donation_claim_hash_secret: Option<String>,
    pub supporter_role_id: Option<u64>,
    pub resend_api_key: Option<String>,
    pub resend_api_base_url: String,
    pub donation_email_from: Option<String>,
    pub donation_email_webhook_url: Option<String>,
    pub donation_email_webhook_token: Option<String>,
    pub public_donate_claim_url: Option<String>,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field(
                "discord_bot_token",
                &self.discord_bot_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("guild_id", &self.guild_id)
            .field("allowed_guild_ids", &self.allowed_guild_ids)
            .field(
                "allowed_guild_ids_configured",
                &self.allowed_guild_ids_configured,
            )
            .field("invalid_allowed_guild_ids", &self.invalid_allowed_guild_ids)
            .field("bot_owner_ids", &self.bot_owner_ids)
            .field("db_max_connections", &self.db_max_connections)
            .field(
                "invalid_db_max_connections",
                &self.invalid_db_max_connections,
            )
            .field("api_bind_addr", &self.api_bind_addr)
            .field("dashboard_origin", &self.dashboard_origin)
            .field("public_api_origins", &self.public_api_origins)
            .field("trusted_proxy_ips", &self.trusted_proxy_ips)
            .field(
                "public_qa_api_key",
                &self.public_qa_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "privacy_archive_hash_secret",
                &self
                    .privacy_archive_hash_secret
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("discord_api_base_url", &self.discord_api_base_url)
            .field("discord_client_id", &self.discord_client_id)
            .field(
                "discord_client_secret",
                &self.discord_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "session_secret",
                &self.session_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("oauth_configured", &self.oauth_configured())
            .field(
                "givebutter_api_key",
                &self.givebutter_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "givebutter_webhook_secret",
                &self
                    .givebutter_webhook_secret
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("givebutter_api_base_url", &self.givebutter_api_base_url)
            .field("givebutter_donation_url", &self.givebutter_donation_url)
            .field(
                "givebutter_donation_url_configured",
                &self.givebutter_donation_url_configured,
            )
            .field("default_organization_name", &self.default_organization_name)
            .field(
                "donation_claim_hash_secret",
                &self
                    .donation_claim_hash_secret
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("supporter_role_id", &self.supporter_role_id)
            .field(
                "resend_api_key",
                &self.resend_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("donation_email_from", &self.donation_email_from)
            .field(
                "donation_email_webhook_token",
                &self
                    .donation_email_webhook_token
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl AppConfig {
    /// Load configuration from process environment variables.
    pub fn from_env() -> Self {
        let env_map: HashMap<String, String> = std::env::vars().collect();
        Self::from_map(&env_map)
    }

    /// Deterministic constructor for unit tests.
    pub fn from_map(env: &HashMap<String, String>) -> Self {
        let get = |key: &str| -> Option<String> {
            env.get(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        let discord_bot_token = get("DISCORD_BOT_TOKEN").filter(|t| t != "your_bot_token_here");

        let guild_id = parse_valid_id(
            get("PRIMARY_GUILD_ID")
                .or_else(|| get("GUILD_ID"))
                .as_deref(),
        );
        let raw_allowed_guild_ids = get("ALLOWED_GUILD_IDS");
        let allowed_guild_ids_configured = raw_allowed_guild_ids.is_some();
        let mut allowed_guild_ids = HashSet::new();
        let mut invalid_allowed_guild_ids = Vec::new();
        if let Some(raw) = raw_allowed_guild_ids.as_deref() {
            for part in raw.split(',') {
                let token = part.trim();
                if token.is_empty() {
                    continue;
                }
                match crate::serde_snowflake::parse_snowflake(token) {
                    Ok(nz) => {
                        allowed_guild_ids.insert(nz.get());
                    }
                    Err(_) => {
                        invalid_allowed_guild_ids.push(token.to_string());
                    }
                }
            }
        }
        let bot_owner_ids: HashSet<u64> = parse_id_list(get("BOT_OWNER_IDS").as_deref())
            .into_iter()
            .collect();

        let approval_waiting_room_channel_id =
            parse_valid_id(get("APPROVAL_WAITING_ROOM_CHANNEL_ID").as_deref());
        let approval_unapproved_role_id =
            parse_valid_id(get("APPROVAL_UNAPPROVED_ROLE_ID").as_deref());
        let approval_member_role_id = parse_valid_id(get("APPROVAL_MEMBER_ROLE_ID").as_deref());
        let pronoun_regex = get("PRONOUN_REGEX")
            .or_else(|| get("APPROVAL_PRONOUN_REGEX"))
            .unwrap_or_else(|| DEFAULT_PRONOUN_REGEX.to_string());

        let welcome_wagon_role_id = parse_valid_id(get("WELCOME_WAGON_ROLE_ID").as_deref());
        let welcome_new_in_town_role_id =
            parse_valid_id(get("WELCOME_NEW_IN_TOWN_ROLE_ID").as_deref());
        let welcome_wagon_report_channel_id =
            parse_valid_id(get("WELCOME_WAGON_REPORT_CHANNEL_ID").as_deref());
        let welcome_graduation_threshold = get("WELCOME_GRADUATION_THRESHOLD")
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(50);

        let flag_moderator_role_ids: HashSet<u64> =
            parse_id_list(get("FLAG_MODERATOR_ROLE_IDS").as_deref())
                .into_iter()
                .collect();
        let flag_notify_user_ids = parse_id_list(get("FLAG_NOTIFY_USER_IDS").as_deref());
        let mod_log_channel_id = parse_valid_id(get("MOD_LOG_CHANNEL_ID").as_deref());
        let flag_alert_channel_id = parse_valid_id(get("FLAG_ALERT_CHANNEL_ID").as_deref());

        let database_url = get("DATABASE_URL")
            .unwrap_or_else(|| "postgres://wlm:wlm@127.0.0.1:5432/wlm_bot".to_string());
        let (db_max_connections, invalid_db_max_connections) =
            parse_db_max_connections(get("DB_MAX_CONNECTIONS").as_deref());
        let log_dir = get("LOG_DIR").unwrap_or_else(|| "data".to_string());

        let api_bind_addr = get("API_BIND_ADDR")
            .and_then(|v| v.parse::<SocketAddr>().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8080)));
        let dashboard_origin =
            get("DASHBOARD_ORIGIN").unwrap_or_else(|| "http://localhost:5173".to_string());
        let public_api_origins: Vec<String> = get("PUBLIC_API_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let trusted_proxy_ips: Vec<IpNetwork> = get("TRUSTED_PROXY_IPS")
            .unwrap_or_default()
            .split(',')
            .filter_map(IpNetwork::parse)
            .collect();
        let public_qa_api_key = get("PUBLIC_QA_API_KEY");
        let public_dsr_form_url = get("PUBLIC_DSR_FORM_URL");
        let privacy_archive_hash_secret = get("PRIVACY_ARCHIVE_HASH_SECRET");
        let static_frontend_dir = get("STATIC_FRONTEND_DIR");
        let default_organization_name = get("ORGANIZATION_NAME");

        let discord_api_base_url = get("DISCORD_API_BASE_URL")
            .unwrap_or_else(|| "https://discord.com/api/v10".to_string())
            .trim_end_matches('/')
            .to_string();
        let discord_client_id = get("DISCORD_CLIENT_ID");
        let discord_client_secret = get("DISCORD_CLIENT_SECRET");
        let discord_redirect_uri = get("DISCORD_REDIRECT_URI");
        let session_secret = get("SESSION_SECRET");

        let dashboard_allow_unauthenticated_local = get("DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);

        let givebutter_api_key = get("GIVEBUTTER_API_KEY");
        let givebutter_webhook_secret = get("GIVEBUTTER_WEBHOOK_SECRET");
        let givebutter_api_base_url = get("GIVEBUTTER_API_BASE_URL")
            .unwrap_or_else(|| "https://api.givebutter.com/v1".to_string())
            .trim_end_matches('/')
            .to_string();
        let raw_donation_url = get("GIVEBUTTER_DONATION_URL");
        let givebutter_donation_url_configured = raw_donation_url.is_some();
        let givebutter_donation_url = raw_donation_url
            .unwrap_or_else(|| crate::db::donations::DEFAULT_DONATION_URL.to_string());
        let donation_claim_hash_secret = get("DONATION_CLAIM_HASH_SECRET");
        let supporter_role_id = parse_valid_id(get("SUPPORTER_ROLE_ID").as_deref());
        let resend_api_key = get("RESEND_API_KEY");
        let resend_api_base_url = get("RESEND_API_BASE_URL")
            .unwrap_or_else(|| "https://api.resend.com".to_string())
            .trim_end_matches('/')
            .to_string();
        let donation_email_from = get("DONATION_EMAIL_FROM");
        let donation_email_webhook_url = get("DONATION_EMAIL_WEBHOOK_URL");
        let donation_email_webhook_token = get("DONATION_EMAIL_WEBHOOK_TOKEN");
        let public_donate_claim_url = get("PUBLIC_DONATE_CLAIM_URL");

        Self {
            discord_bot_token,
            guild_id,
            allowed_guild_ids,
            allowed_guild_ids_configured,
            invalid_allowed_guild_ids,
            bot_owner_ids,
            approval_waiting_room_channel_id,
            approval_unapproved_role_id,
            approval_member_role_id,
            pronoun_regex,
            welcome_wagon_role_id,
            welcome_new_in_town_role_id,
            welcome_wagon_report_channel_id,
            welcome_graduation_threshold,
            flag_moderator_role_ids,
            flag_notify_user_ids,
            mod_log_channel_id,
            flag_alert_channel_id,
            database_url,
            db_max_connections,
            invalid_db_max_connections,
            log_dir,
            api_bind_addr,
            dashboard_origin,
            public_api_origins,
            trusted_proxy_ips,
            public_qa_api_key,
            public_dsr_form_url,
            privacy_archive_hash_secret,
            static_frontend_dir,
            default_organization_name,
            discord_api_base_url,
            discord_client_id,
            discord_client_secret,
            discord_redirect_uri,
            session_secret,
            dashboard_allow_unauthenticated_local,
            givebutter_api_key,
            givebutter_webhook_secret,
            givebutter_api_base_url,
            givebutter_donation_url,
            givebutter_donation_url_configured,
            donation_claim_hash_secret,
            supporter_role_id,
            resend_api_key,
            resend_api_base_url,
            donation_email_from,
            donation_email_webhook_url,
            donation_email_webhook_token,
            public_donate_claim_url,
        }
    }

    /// Return a list of missing or invalid global configuration keys preventing bot startup.
    /// Per-server roles, channels, and feature toggles are now configured per guild in PostgreSQL
    /// via the dashboard Setup Wizard (with legacy `.env` values still honored as primary-guild seeds).
    pub fn validate(&self) -> Vec<String> {
        let mut missing = Vec::new();

        if self.discord_bot_token.is_none() {
            missing.push("DISCORD_BOT_TOKEN".to_string());
        }
        if Regex::new(&self.pronoun_regex).is_err() {
            missing.push("PRONOUN_REGEX (invalid regex)".to_string());
        }
        if !self.invalid_allowed_guild_ids.is_empty() {
            let sample: Vec<String> = self
                .invalid_allowed_guild_ids
                .iter()
                .take(5)
                .map(|t| crate::serde_snowflake::truncate_chars(t, 40))
                .collect();
            missing.push(format!(
                "ALLOWED_GUILD_IDS (invalid guild ID token(s): {})",
                sample.join(", ")
            ));
        } else if self.allowed_guild_ids_configured && self.allowed_guild_ids.is_empty() {
            missing.push(
                "ALLOWED_GUILD_IDS (set to non-empty value with no valid guild IDs)".to_string(),
            );
        }
        if let Some(raw) = self.invalid_db_max_connections.as_deref() {
            missing.push(format!(
                "DB_MAX_CONNECTIONS (must be an integer between {MIN_DB_MAX_CONNECTIONS} and {MAX_DB_MAX_CONNECTIONS}, got '{}')",
                crate::serde_snowflake::truncate_chars(raw, 40)
            ));
        }

        missing
    }

    /// Returns `true` when `guild_id` is permitted to run on this bot instance.
    /// When `ALLOWED_GUILD_IDS` is unset/empty, any invited server is allowed.
    /// When `ALLOWED_GUILD_IDS` was set to a non-empty value that contains invalid tokens or
    /// parses to empty, this fails closed (`false`) instead of silently allowing every server.
    pub fn is_guild_allowed(&self, guild_id: u64) -> bool {
        if !self.allowed_guild_ids_configured && self.allowed_guild_ids.is_empty() {
            return true;
        }
        if !self.invalid_allowed_guild_ids.is_empty() || self.allowed_guild_ids.is_empty() {
            return false;
        }
        self.allowed_guild_ids.contains(&guild_id) || self.guild_id == Some(guild_id)
    }

    /// Returns `true` if `user_id` is listed in `BOT_OWNER_IDS`.
    pub fn is_bot_owner(&self, user_id: u64) -> bool {
        self.bot_owner_ids.contains(&user_id)
    }

    pub fn oauth_configured(&self) -> bool {
        self.discord_client_id.is_some()
            && self.discord_client_secret.is_some()
            && self.discord_redirect_uri.is_some()
    }

    pub fn is_loopback_bind(&self) -> bool {
        self.api_bind_addr.ip().is_loopback()
    }

    /// True only in debug builds when explicitly enabled AND bound strictly to a loopback interface.
    pub fn local_unauthenticated_bypass_enabled(&self) -> bool {
        cfg!(debug_assertions)
            && self.dashboard_allow_unauthenticated_local
            && self.is_loopback_bind()
    }

    /// Configured Staff Dashboard origins (the ONLY cross-origins allowed on privileged staff/admin routes).
    pub fn dashboard_origins(&self) -> Vec<String> {
        let mut out = Vec::new();
        for origin in self
            .dashboard_origin
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
        {
            if !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&origin))
            {
                out.push(origin);
            }
        }
        out
    }

    /// Combined list of configured dashboard origins and optional public API origins
    /// (mounted strictly on `/api/public/*`, `/api/member/*`, and member session/logout routes).
    pub fn all_allowed_origins(&self) -> Vec<String> {
        let mut out = self.dashboard_origins();
        for origin in &self.public_api_origins {
            if !out
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(origin))
            {
                out.push(origin.clone());
            }
        }
        out
    }

    /// True if `peer_ip` belongs to a configured `TRUSTED_PROXY_IPS` entry.
    pub fn is_trusted_proxy(&self, peer_ip: IpAddr) -> bool {
        self.trusted_proxy_ips
            .iter()
            .any(|net| net.contains(peer_ip))
    }

    /// Return the configured `PRIVACY_ARCHIVE_HASH_SECRET` only if it meets the 32-char minimum.
    pub fn valid_privacy_archive_hash_secret(&self) -> Option<&str> {
        self.privacy_archive_hash_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() >= 32)
    }

    /// Return the configured `DONATION_CLAIM_HASH_SECRET` only if it meets the 32-char minimum.
    pub fn valid_donation_hash_secret(&self) -> Option<&str> {
        self.donation_claim_hash_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() >= 32)
    }

    /// Report which transactional email backend is configured for self-service donation claims.
    pub fn donation_email_provider(&self) -> &'static str {
        if self.resend_api_key.is_some() && self.donation_email_from.is_some() {
            "resend"
        } else if self
            .donation_email_webhook_url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://") || cfg!(debug_assertions))
        {
            "webhook"
        } else {
            "unconfigured"
        }
    }

    /// Resolve the member-facing self-service donation claim URL (`/donate`).
    pub fn resolved_public_donate_claim_url(&self) -> Option<String> {
        if let Some(explicit) = self
            .public_donate_claim_url
            .as_deref()
            .map(str::trim)
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        {
            return Some(explicit.to_string());
        }
        // Prefer the public HTTPS redirect origin if OAuth2 is configured on a public host,
        // else fall back to the first configured dashboard origin.
        if let Some(redirect) = self.discord_redirect_uri.as_deref()
            && let Ok(parsed) = url::Url::parse(redirect)
            && matches!(parsed.scheme(), "https" | "http")
            && let Some(host) = parsed.host_str()
        {
            let authority = match parsed.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.to_string(),
            };
            return Some(format!("{}://{authority}/donate", parsed.scheme()));
        }
        self.website_page("/donate")
    }

    /// The address of a page of the website, for a link in a Discord message. `page` starts with a
    /// slash and may have a query. `None` if no public address is set: a link to the computer the
    /// bot runs on helps nobody else.
    pub fn website_page(&self, page: &str) -> Option<String> {
        let website = self.dashboard_origin.split(',').find_map(|address| {
            let address = url::Url::parse(address.trim()).ok()?;
            let is_public = match address.host()? {
                url::Host::Domain(name) => name != "localhost" && !name.ends_with(".localhost"),
                url::Host::Ipv4(ip) => !ip.is_loopback() && !ip.is_unspecified(),
                url::Host::Ipv6(ip) => !ip.is_loopback() && !ip.is_unspecified(),
            };
            (matches!(address.scheme(), "https" | "http") && is_public).then_some(address)
        })?;
        website.join(page).ok().map(String::from)
    }
}

/// Parse `DB_MAX_CONNECTIONS` within the validated `4..=40` range (default `16`).
/// Returns `(effective_max_connections, invalid_raw_value)`.
pub fn parse_db_max_connections(raw: Option<&str>) -> (u32, Option<String>) {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (DEFAULT_DB_MAX_CONNECTIONS, None);
    };
    match trimmed.parse::<u32>() {
        Ok(val) if (MIN_DB_MAX_CONNECTIONS..=MAX_DB_MAX_CONNECTIONS).contains(&val) => (val, None),
        _ => (DEFAULT_DB_MAX_CONNECTIONS, Some(trimmed.to_string())),
    }
}

/// Resolve `DB_MAX_CONNECTIONS` from the current process environment using the same validated
/// `4..=40` envelope (falling back to `DEFAULT_DB_MAX_CONNECTIONS = 16` when unset or invalid).
pub fn resolve_db_max_connections_from_env() -> u32 {
    let raw = std::env::var("DB_MAX_CONNECTIONS").ok();
    parse_db_max_connections(raw.as_deref()).0
}

fn parse_valid_id(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|s| crate::serde_snowflake::parse_snowflake(s).ok())
        .map(|nz| nz.get())
}

fn parse_id_list(raw: Option<&str>) -> Vec<u64> {
    raw.unwrap_or_default()
        .split(',')
        .filter_map(|part| parse_valid_id(Some(part)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_env_reports_missing_bot_token() {
        let cfg = AppConfig::from_map(&HashMap::new());
        let missing = cfg.validate();
        assert_eq!(missing, vec!["DISCORD_BOT_TOKEN".to_string()]);
    }

    #[test]
    fn placeholder_values_are_treated_as_missing() {
        let mut map = HashMap::new();
        map.insert("DISCORD_BOT_TOKEN".into(), "your_bot_token_here".into());
        map.insert("GUILD_ID".into(), PLACEHOLDER_ID.to_string());
        map.insert("FLAG_MODERATOR_ROLE_IDS".into(), PLACEHOLDER_ID.to_string());
        let cfg = AppConfig::from_map(&map);
        let missing = cfg.validate();
        assert!(missing.contains(&"DISCORD_BOT_TOKEN".to_string()));
        assert!(cfg.guild_id.is_none());
        assert!(cfg.flag_moderator_role_ids.is_empty());
    }

    #[test]
    fn links_lead_to_the_first_public_address_of_the_website() {
        let page = |addresses: &str| {
            let map = HashMap::from([("DASHBOARD_ORIGIN".to_string(), addresses.to_string())]);
            AppConfig::from_map(&map).website_page("/appeals?guild_id=7&case=42")
        };
        for addresses in [
            "https://bot.example.org",
            "https://bot.example.org/",
            // Whatever else is in the address isn't part of the link.
            "https://bot.example.org/old?guild_id=123#old, https://other.example.org",
            "http://localhost:5173, https://bot.example.org",
        ] {
            assert_eq!(
                page(addresses).as_deref(),
                Some("https://bot.example.org/appeals?guild_id=7&case=42"),
                "{addresses}"
            );
        }
        // These all lead to the reader's own computer, or nowhere.
        for addresses in [
            "",
            "http://localhost:5173",
            "http://LOCALHOST:5173",
            "http://bot.localhost",
            "http://127.0.0.1:5173",
            "http://0.0.0.0:5173",
            "http://[::1]:5173",
            "ftp://bot.example.org",
            "bot.example.org",
        ] {
            assert_eq!(page(addresses), None, "{addresses}");
        }
    }

    #[test]
    fn allowed_guild_ids_and_primary_guild_alias_work() {
        let mut map = HashMap::new();
        map.insert("DISCORD_BOT_TOKEN".into(), "valid-token".into());
        map.insert("PRIMARY_GUILD_ID".into(), "111111111111111111".into());
        map.insert("ALLOWED_GUILD_IDS".into(), "222222222222222222".into());
        let cfg = AppConfig::from_map(&map);
        assert!(cfg.validate().is_empty());
        assert_eq!(cfg.guild_id, Some(111_111_111_111_111_111));
        assert!(cfg.is_guild_allowed(111_111_111_111_111_111));
        assert!(cfg.is_guild_allowed(222_222_222_222_222_222));
        assert!(!cfg.is_guild_allowed(333_333_333_333_333_333));
    }

    #[test]
    fn valid_config_passes_validation_and_redacts_secrets_in_debug() {
        let mut map = HashMap::new();
        map.insert("DISCORD_BOT_TOKEN".into(), "super-secret-token".into());
        map.insert("DISCORD_CLIENT_SECRET".into(), "oauth-secret".into());
        map.insert("SESSION_SECRET".into(), "session-secret".into());
        map.insert("GUILD_ID".into(), "111111111111111111".into());
        map.insert("APPROVAL_WAITING_ROOM_CHANNEL_ID".into(), "222".into());
        map.insert("APPROVAL_UNAPPROVED_ROLE_ID".into(), "333".into());
        map.insert("APPROVAL_MEMBER_ROLE_ID".into(), "444".into());
        map.insert("WELCOME_WAGON_ROLE_ID".into(), "555".into());
        map.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "666".into());
        map.insert("FLAG_MODERATOR_ROLE_IDS".into(), "777,888".into());
        map.insert("FLAG_NOTIFY_USER_IDS".into(), "999".into());
        map.insert("GIVEBUTTER_API_KEY".into(), "gb_live_secret_123".into());
        map.insert("GIVEBUTTER_WEBHOOK_SECRET".into(), "gb_whsec_456".into());
        map.insert(
            "DONATION_CLAIM_HASH_SECRET".into(),
            "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6".into(),
        );
        map.insert("RESEND_API_KEY".into(), "re_secret_789".into());
        map.insert(
            "DONATION_EMAIL_WEBHOOK_TOKEN".into(),
            "wh_email_bearer_000".into(),
        );

        let cfg = AppConfig::from_map(&map);
        assert!(cfg.validate().is_empty());
        assert!(cfg.valid_donation_hash_secret().is_some());
        let debug_str = format!("{cfg:?}");
        assert!(!debug_str.contains("super-secret-token"));
        assert!(!debug_str.contains("oauth-secret"));
        assert!(!debug_str.contains("session-secret"));
        assert!(!debug_str.contains("gb_live_secret_123"));
        assert!(!debug_str.contains("gb_whsec_456"));
        assert!(!debug_str.contains("a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6"));
        assert!(!debug_str.contains("re_secret_789"));
        assert!(!debug_str.contains("wh_email_bearer_000"));
        assert!(debug_str.contains("[REDACTED]"));
    }

    #[test]
    fn invalid_pronoun_regex_is_rejected() {
        let mut map = HashMap::new();
        map.insert("PRONOUN_REGEX".into(), "[unclosed".into());
        let cfg = AppConfig::from_map(&map);
        assert!(
            cfg.validate()
                .contains(&"PRONOUN_REGEX (invalid regex)".to_string())
        );
    }

    #[test]
    fn invalid_or_empty_parsed_allowed_guild_ids_fails_closed() {
        for raw in [
            "not-a-snowflake",
            "1234567890",
            "0",
            ",,,",
            "222222222222222222,bad-token",
        ] {
            let mut map = HashMap::new();
            map.insert("DISCORD_BOT_TOKEN".into(), "valid-token".into());
            map.insert("PRIMARY_GUILD_ID".into(), "111111111111111111".into());
            map.insert("ALLOWED_GUILD_IDS".into(), raw.into());
            let cfg = AppConfig::from_map(&map);
            let errors = cfg.validate();
            assert!(
                errors.iter().any(|e| e.starts_with("ALLOWED_GUILD_IDS")),
                "expected ALLOWED_GUILD_IDS validation error for {raw:?}, got {errors:?}"
            );
            assert!(
                !cfg.is_guild_allowed(111_111_111_111_111_111),
                "primary guild must fail closed when ALLOWED_GUILD_IDS={raw:?} is invalid"
            );
            assert!(
                !cfg.is_guild_allowed(222_222_222_222_222_222),
                "listed guild must fail closed when ALLOWED_GUILD_IDS={raw:?} is invalid"
            );
            assert!(
                !cfg.is_guild_allowed(999_999_999_999_999_999),
                "arbitrary guild must fail closed when ALLOWED_GUILD_IDS={raw:?} is invalid"
            );
        }
    }

    #[test]
    fn ip_network_canonicalizes_ipv4_mapped_ipv6_addresses() {
        let net_v4 = IpNetwork::parse("10.0.0.0/8").unwrap();
        let host_v4 = IpNetwork::parse("127.0.0.1").unwrap();
        let net_mapped_v6 = IpNetwork::parse("::ffff:10.0.0.0/104").unwrap();
        let any_v6 = IpNetwork::parse("::/0").unwrap();

        let mapped_in: IpAddr = "::ffff:10.42.0.7".parse().unwrap();
        let mapped_out: IpAddr = "::ffff:192.168.1.5".parse().unwrap();
        let mapped_lo: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let native_lo6: IpAddr = "::1".parse().unwrap();
        let plain_in: IpAddr = "10.42.0.7".parse().unwrap();

        assert!(net_v4.contains(mapped_in));
        assert!(!net_v4.contains(mapped_out));
        assert!(host_v4.contains(mapped_lo));
        assert!(!host_v4.contains(native_lo6));
        assert!(net_mapped_v6.contains(mapped_in));
        assert!(net_mapped_v6.contains(plain_in));
        assert!(!net_mapped_v6.contains(mapped_out));
        assert!(any_v6.contains(mapped_in));
        assert!(!any_v6.contains(plain_in));
    }

    #[test]
    fn discord_api_base_url_defaults_and_trims_trailing_slashes() {
        let default_cfg = AppConfig::from_map(&HashMap::new());
        assert_eq!(
            default_cfg.discord_api_base_url,
            "https://discord.com/api/v10"
        );

        let mut env = HashMap::new();
        env.insert(
            "DISCORD_API_BASE_URL".into(),
            "http://127.0.0.1:43210/api/v10///".into(),
        );
        let custom_cfg = AppConfig::from_map(&env);
        assert_eq!(
            custom_cfg.discord_api_base_url,
            "http://127.0.0.1:43210/api/v10"
        );
    }

    #[test]
    fn db_max_connections_defaults_validates_bounds_and_rejects_invalid() {
        let default_cfg = AppConfig::from_map(&HashMap::new());
        assert_eq!(default_cfg.db_max_connections, DEFAULT_DB_MAX_CONNECTIONS);
        assert!(default_cfg.invalid_db_max_connections.is_none());

        for valid in ["4", "16", "24", "40"] {
            let mut env = HashMap::new();
            env.insert("DISCORD_BOT_TOKEN".into(), "valid-token".into());
            env.insert("DB_MAX_CONNECTIONS".into(), valid.into());
            let cfg = AppConfig::from_map(&env);
            assert_eq!(cfg.db_max_connections, valid.parse::<u32>().unwrap());
            assert!(cfg.invalid_db_max_connections.is_none());
            assert!(cfg.validate().is_empty(), "expected valid for {valid}");
        }

        for invalid in ["0", "3", "41", "100", "-4", "not-a-number"] {
            let mut env = HashMap::new();
            env.insert("DISCORD_BOT_TOKEN".into(), "valid-token".into());
            env.insert("DB_MAX_CONNECTIONS".into(), invalid.into());
            let cfg = AppConfig::from_map(&env);
            assert_eq!(cfg.db_max_connections, DEFAULT_DB_MAX_CONNECTIONS);
            assert_eq!(
                cfg.invalid_db_max_connections.as_deref(),
                Some(invalid),
                "expected invalid tracking for {invalid}"
            );
            let errors = cfg.validate();
            assert!(
                errors.iter().any(|e| e.starts_with("DB_MAX_CONNECTIONS")),
                "expected DB_MAX_CONNECTIONS validation error for {invalid}, got {errors:?}"
            );
        }
    }
}
