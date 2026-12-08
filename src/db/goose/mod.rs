pub mod arsenal;
pub mod rampage;
pub mod settings;

use chrono::{DateTime, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};

pub use arsenal::{
    GooseAmmoConsumeResult, GooseArsenalRow, check_ammo_available, cleanup_expired_arsenal,
    cleanup_expired_arsenal_for_guild, consume_ammo, grant_ammo, grant_random_ammo,
    grant_random_ammo_from_pool, list_player_arsenal, refund_ammo,
};
pub use rampage::{
    GooseActionRow, GooseActivityRechargeOutcome, GooseAwardHolder, GooseFeedOutcome,
    GooseGazetteData, GooseNewMemberBonusOutcome, GoosePlayerStats, GooseRampageRow,
    GooseRampageWebhook, apply_new_member_bonus, attach_broadcast_targets, clear_user_activity,
    compute_player_stats, create_rampage, delete_rampage_webhook, feed_goose,
    feed_goose_for_rampage, finalize_rampage, force_clear_stuck_rampage, get_active_rampage,
    get_rampage, get_rampage_webhook, get_user_feed_cooldown_ready_unix, increment_end_failure,
    list_rampage_actions, list_rampage_history, list_recent_activity_candidates,
    record_activity_and_check_recharge, record_random_action, set_gazette_message,
    update_action_detail,
};
pub use settings::{GooseSettingsRow, UpdateGooseSettings, get_settings, upsert_settings};

// ── Domain Constants ────────────────────────────────────────────────────────

pub const DEFAULT_SPAWN_CHANCE: f64 = 0.025;
pub const DEFAULT_BASE_DURATION_MINUTES: i64 = 120;
pub const DEFAULT_MAX_DURATION_MINUTES: i64 = 360;
pub const DEFAULT_FEED_COOLDOWN_SECONDS: i64 = 300;
pub const DEFAULT_ACTION_INTERVAL_MIN_MINUTES: i64 = 5;
pub const DEFAULT_ACTION_INTERVAL_MAX_MINUTES: i64 = 15;
pub const DEFAULT_AMMO_EXPIRY_HOURS: i64 = 72;

pub const FEED_EXTENSION_MINUTES: f64 = 15.0;
pub const FEED_DIMINISHING_FACTOR: f64 = 0.85;

pub const ENERGIZED_FEEDING_THRESHOLD: i64 = 3;
pub const RAMPAGE_FEEDING_THRESHOLD: i64 = 8;
pub const LEGENDARY_FEEDING_THRESHOLD: i64 = 15;

pub const ACTIVITY_RECHARGE_UNIQUE_USERS: i64 = 5;
pub const ACTIVITY_RECHARGE_MINUTES: i64 = 10;
pub const ACTIVITY_WINDOW_SECONDS: i64 = 900;
pub const ACTIVITY_TARGET_WINDOW_SECONDS: i64 = 1_800;
pub const NEW_MEMBER_BONUS_MINUTES: i64 = 30;

pub const BOOMERANG_MAX_USES: i64 = 3;
pub const SPLAT_GRENADE_MAX_TARGETS: usize = 3;
pub const GOLDEN_TOMATO_XP_AWARD: i64 = 10;
pub const GOLDEN_TOMATO_FALLBACK_COINS: i64 = 15;
pub const GOOSE_BLESSING_XP_AWARD: i64 = 15;
pub const GOOSE_BLESSING_FALLBACK_COINS: i64 = 25;

pub const MAX_END_RAMPAGE_FAILURES: i64 = 5;

pub const GOOSE_TITLES: &[&str] = &[
    "Sir",
    "Dame",
    "Lord",
    "Lady",
    "Professor",
    "Captain",
    "Grand Duke",
    "Reverend",
    "Doctor",
    "Baron",
    "The Honorable",
    "Agent",
];

pub const GOOSE_NAMES: &[&str] = &[
    "Bartholomew",
    "Reginald",
    "Prudence",
    "Mortimer",
    "Gwendolyn",
    "Cornelius",
    "Beatrice",
    "Archibald",
    "Tabitha",
    "Percival",
    "Mildred",
    "Clementine",
    "Gertrude",
    "Rupert",
    "Agatha",
];

pub const GOOSE_ADJECTIVES: &[&str] = &[
    "Unreasonable",
    "Unhinged",
    "Magnificent",
    "Diabolical",
    "Unspeakable",
    "Flamboyant",
    "Merciless",
    "Inexplicable",
    "Ludicrous",
    "Tyrannical",
    "Suspicious",
    "Audacious",
    "Incomprehensible",
    "Tremendous",
    "Chaotic",
];

// ── Errors ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GooseError {
    Validation(String),
    Disabled(String),
    NotFound(String),
    AlreadyActive(String),
    Cooldown {
        retry_after_secs: i64,
        ready_unix: i64,
    },
    NoAmmo(String),
    AmmoExpired(String),
    Restricted(String),
    Database(String),
}

impl std::fmt::Display for GooseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m)
            | Self::Disabled(m)
            | Self::NotFound(m)
            | Self::AlreadyActive(m)
            | Self::NoAmmo(m)
            | Self::AmmoExpired(m)
            | Self::Restricted(m)
            | Self::Database(m) => f.write_str(m),
            Self::Cooldown {
                retry_after_secs, ..
            } => write!(
                f,
                "You need to wait {}s before feeding the goose again.",
                (*retry_after_secs).max(1)
            ),
        }
    }
}

impl GooseError {
    /// Sanitized message safe to show directly to Discord members (never leaks raw SQLx internals).
    pub fn user_message(&self) -> String {
        match self {
            Self::Database(_) => {
                "Something went wrong talking to the database. Please try again in a moment."
                    .to_string()
            }
            other => other.to_string(),
        }
    }
}

impl std::error::Error for GooseError {}

impl From<sqlx::Error> for GooseError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type GooseResult<T> = Result<T, GooseError>;

// ── Enums & Pure Helpers ────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GooseChaosLevel {
    Normal,
    Energized,
    Rampage,
    Legendary,
}

impl GooseChaosLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Energized => "energized",
            Self::Rampage => "rampage",
            Self::Legendary => "legendary",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "energized" => Self::Energized,
            "rampage" => Self::Rampage,
            "legendary" => Self::Legendary,
            _ => Self::Normal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Energized => "Energized",
            Self::Rampage => "Rampage",
            Self::Legendary => "LEGENDARY",
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            Self::Normal => "🪿",
            Self::Energized => "⚡",
            Self::Rampage => "🔥",
            Self::Legendary => "✨",
        }
    }

    /// Action weights `(splat, gift, blessing, honk)`.
    ///
    /// Intentional collaborative design: Legendary rewards the community with
    /// more Gifts (35%) and Blessings (30%) and *fewer* Splats (30%) than Rampage (35%).
    pub fn action_weights(self) -> (u32, u32, u32, u32) {
        match self {
            Self::Normal => (25, 30, 20, 25),
            Self::Energized => (30, 35, 20, 15),
            Self::Rampage => (35, 30, 25, 10),
            Self::Legendary => (30, 35, 30, 5),
        }
    }

    pub fn interval_scale(self) -> f64 {
        match self {
            Self::Normal => 1.0,
            Self::Energized => 0.8,
            Self::Rampage => 0.6,
            Self::Legendary => 0.4,
        }
    }

    /// Next chaos tier and total feeding threshold needed to reach it (`None` at Legendary).
    pub fn next_tier(self) -> Option<(Self, i64)> {
        match self {
            Self::Normal => Some((Self::Energized, ENERGIZED_FEEDING_THRESHOLD)),
            Self::Energized => Some((Self::Rampage, RAMPAGE_FEEDING_THRESHOLD)),
            Self::Rampage => Some((Self::Legendary, LEGENDARY_FEEDING_THRESHOLD)),
            Self::Legendary => None,
        }
    }

    pub fn opening_gazette_flavor(self) -> &'static str {
        match self {
            Self::Normal => "After a brief visit, the goose has waddled back into the shadows.",
            Self::Energized => {
                "Energized by the community, the goose departs with a satisfied honk."
            }
            Self::Rampage => "The goose tore through the server like a feathered tornado!",
            Self::Legendary => {
                "The LEGENDARY rampage has finally ended. The server may never be the same."
            }
        }
    }

    pub fn closing_gazette_flavor(self) -> &'static str {
        match self {
            Self::Normal => "Until next time... *distant honk*",
            Self::Energized => "The goose will remember your generosity. And your fear.",
            Self::Rampage => "Witnesses report hearing faint honking in their sleep.",
            Self::Legendary => "Legend says if you whisper \"goose\" three times, it returns.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GooseRandomActionType {
    Splat,
    Gift,
    Blessing,
    Honk,
}

impl GooseRandomActionType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Splat => "splat",
            Self::Gift => "gift",
            Self::Blessing => "blessing",
            Self::Honk => "honk",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GooseSpawnSource {
    TomatoThrow,
    Basil,
    Caprese,
    AdminForce,
}

impl GooseSpawnSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TomatoThrow => "tomato_throw",
            Self::Basil => "basil",
            Self::Caprese => "caprese",
            Self::AdminForce => "admin_force",
        }
    }

    pub fn friendly_label(self) -> &'static str {
        match self {
            Self::TomatoThrow => "a Tomato throw",
            Self::Basil => "a Fresh Basil garnish",
            Self::Caprese => "a Caprese dish",
            Self::AdminForce => "Staff summon",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GooseAmmoType {
    SplatGrenade,
    GoldenTomato,
    BoomerangTomato,
    StealthTomato,
    Honkinator,
}

impl GooseAmmoType {
    pub const ALL: [Self; 5] = [
        Self::SplatGrenade,
        Self::GoldenTomato,
        Self::BoomerangTomato,
        Self::StealthTomato,
        Self::Honkinator,
    ];

    /// Non-offensive Goose ammo safe to drop for Basil-Only cozy players.
    pub const NON_OFFENSIVE: [Self; 2] = [Self::GoldenTomato, Self::Honkinator];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SplatGrenade => "splat_grenade",
            Self::GoldenTomato => "golden_tomato",
            Self::BoomerangTomato => "boomerang_tomato",
            Self::StealthTomato => "stealth_tomato",
            Self::Honkinator => "honkinator",
        }
    }

    pub fn from_str_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "splat_grenade" | "splat grenade" | "grenade" => Some(Self::SplatGrenade),
            "golden_tomato" | "golden goose tomato" | "golden tomato" | "golden" => {
                Some(Self::GoldenTomato)
            }
            "boomerang_tomato" | "boomerang tomato" | "boomerang" => Some(Self::BoomerangTomato),
            "stealth_tomato" | "stealth tomato" | "stealth" => Some(Self::StealthTomato),
            "honkinator" | "the honkinator" | "honk" => Some(Self::Honkinator),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::SplatGrenade => "Splat Grenade",
            Self::GoldenTomato => "Golden Goose Tomato",
            Self::BoomerangTomato => "Boomerang Tomato",
            Self::StealthTomato => "Stealth Tomato",
            Self::Honkinator => "The Honkinator",
        }
    }

    pub fn emoji(self) -> &'static str {
        match self {
            Self::SplatGrenade => "💣",
            Self::GoldenTomato => "✨",
            Self::BoomerangTomato => "🪃",
            Self::StealthTomato => "🥷",
            Self::Honkinator => "🎺",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::SplatGrenade => "Splats up to 3 targets at once with tomato shrapnel.",
            Self::GoldenTomato => "Awards +10 XP to both the thrower and the target.",
            Self::BoomerangTomato => "Returns after throwing — reusable up to 3 times.",
            Self::StealthTomato => "Thrown anonymously — the channel never learns who threw it.",
            Self::Honkinator => "Honks loudly at someone. Pure acoustic chaos.",
        }
    }

    pub fn max_quantity_per_drop(self) -> i64 {
        match self {
            Self::SplatGrenade => 1,
            Self::GoldenTomato => 2,
            Self::BoomerangTomato => 1,
            Self::StealthTomato => 2,
            Self::Honkinator => 3,
        }
    }

    pub fn max_uses(self) -> Option<i64> {
        match self {
            Self::BoomerangTomato => Some(BOOMERANG_MAX_USES),
            _ => None,
        }
    }

    /// True if this ammo splats the target (applying the temporary `🍅 Splatted` role and blocked
    /// against `Basil-Only` cozy players).
    pub fn is_splat_offensive(self) -> bool {
        matches!(
            self,
            Self::SplatGrenade | Self::BoomerangTomato | Self::StealthTomato
        )
    }
}

pub fn format_utc_iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn parse_utc_iso(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn generate_goose_name_from_indices(
    title_idx: usize,
    name_idx: usize,
    adj_idx: usize,
) -> String {
    let title = GOOSE_TITLES
        .get(title_idx % GOOSE_TITLES.len())
        .copied()
        .unwrap_or("Sir");
    let name = GOOSE_NAMES
        .get(name_idx % GOOSE_NAMES.len())
        .copied()
        .unwrap_or("Bartholomew");
    let adj = GOOSE_ADJECTIVES
        .get(adj_idx % GOOSE_ADJECTIVES.len())
        .copied()
        .unwrap_or("Magnificent");
    format!("{title} {name} the {adj}")
}

pub fn generate_goose_name() -> String {
    let mut rng = rand::rng();
    let t = rng.random_range(0..GOOSE_TITLES.len());
    let n = rng.random_range(0..GOOSE_NAMES.len());
    let a = rng.random_range(0..GOOSE_ADJECTIVES.len());
    generate_goose_name_from_indices(t, n, a)
}

pub fn compute_chaos_level(total_feedings: i64) -> GooseChaosLevel {
    if total_feedings >= LEGENDARY_FEEDING_THRESHOLD {
        GooseChaosLevel::Legendary
    } else if total_feedings >= RAMPAGE_FEEDING_THRESHOLD {
        GooseChaosLevel::Rampage
    } else if total_feedings >= ENERGIZED_FEEDING_THRESHOLD {
        GooseChaosLevel::Energized
    } else {
        GooseChaosLevel::Normal
    }
}

/// Diminishing feed extension in whole minutes (`feed_number` is 1-indexed, minimum 1 min).
pub fn compute_feed_extension(feed_number: i64) -> i64 {
    if feed_number <= 0 {
        return 0;
    }
    let exp = (feed_number - 1).min(200) as i32;
    let raw = FEED_EXTENSION_MINUTES * FEED_DIMINISHING_FACTOR.powi(exp);
    (raw.floor() as i64).max(1)
}

/// Pick a random goose action using `unit_roll` in `[0.0, 1.0)`.
pub fn pick_goose_action(chaos_level: GooseChaosLevel, unit_roll: f64) -> GooseRandomActionType {
    let (splat, gift, blessing, honk) = chaos_level.action_weights();
    let total = (splat + gift + blessing + honk) as f64;
    let roll = unit_roll.clamp(0.0, 0.999_999_999) * total;

    let mut cursor = splat as f64;
    if roll < cursor {
        return GooseRandomActionType::Splat;
    }
    cursor += gift as f64;
    if roll < cursor {
        return GooseRandomActionType::Gift;
    }
    cursor += blessing as f64;
    if roll < cursor {
        return GooseRandomActionType::Blessing;
    }
    GooseRandomActionType::Honk
}

/// Compute next random action interval in minutes, scaled down as chaos increases.
pub fn compute_action_interval_minutes(
    chaos_level: GooseChaosLevel,
    min_minutes: i64,
    max_minutes: i64,
    unit_roll: f64,
) -> i64 {
    let min_m = min_minutes.max(1);
    let max_m = max_minutes.max(min_m);
    let range = (max_m - min_m) as f64;
    let scaled = min_m as f64 + range * chaos_level.interval_scale() * unit_roll.clamp(0.0, 1.0);
    (scaled.round() as i64).clamp(min_m, max_m)
}

pub fn format_duration_minutes(minutes: i64) -> String {
    let mins = minutes.max(0);
    if mins < 60 {
        return format!("{mins} minute{}", if mins == 1 { "" } else { "s" });
    }
    let hours = mins / 60;
    let rem = mins % 60;
    if rem == 0 {
        format!("{hours} hour{}", if hours == 1 { "" } else { "s" })
    } else {
        format!("{hours}h {rem}m")
    }
}

/// Format a cooldown duration in seconds compactly (e.g. `45s`, `5m`, `1m 30s`, `1h`).
pub fn format_cooldown_short(seconds: i64) -> String {
    let secs = seconds.max(1);
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs % 3600 == 0 {
        return format!("{}h", secs / 3600);
    }
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if rem_secs == 0 {
        format!("{mins}m")
    } else {
        format!("{mins}m {rem_secs}s")
    }
}

/// Render a formatted markdown body for **The Goose Gazette** using the default 72h ammo expiry label.
pub fn render_goose_gazette_markdown(data: &GooseGazetteData) -> String {
    render_goose_gazette_markdown_with_expiry(data, DEFAULT_AMMO_EXPIRY_HOURS)
}

/// Render a formatted markdown body for **The Goose Gazette** using the guild's configured ammo expiry.
pub fn render_goose_gazette_markdown_with_expiry(
    data: &GooseGazetteData,
    ammo_expiry_hours: i64,
) -> String {
    let peak = data.peak_chaos_level;
    let mut lines = vec![
        format!("**{}** visited the server!", data.rampage.goose_name),
        String::new(),
        peak.opening_gazette_flavor().to_string(),
        String::new(),
        "### 📊 Rampage Stats".to_string(),
        format!(
            "• **Duration:** {}",
            format_duration_minutes(data.duration_minutes)
        ),
        format!(
            "• **Peak Chaos Level:** {} **{}**",
            peak.emoji(),
            peak.label()
        ),
        format!("• **Feedings:** {}", data.rampage.total_feedings),
        format!("• **Actions Taken:** {}", data.rampage.total_actions),
        String::new(),
        "### 🪿 Chaos Breakdown".to_string(),
        format!(
            "• 🍅 People splatted: **{}**\n• 🎁 Gifts dropped: **{}**\n• ✨ Blessings bestowed: **{}**\n• 🎺 Thunderous honks: **{}**",
            data.total_splatted,
            data.total_gifts_dropped,
            data.total_blessings_given,
            data.total_honks
        ),
    ];

    if let Some(ref nemesis) = data.nemesis {
        lines.push(String::new());
        let nemesis_who = if nemesis.member_id > 0 {
            format!("<@{}>", nemesis.member_id)
        } else {
            "*A private member*".to_string()
        };
        lines.push(format!(
            "### 🎯 Goose Nemesis\n{nemesis_who} was splatted **{} time{}**. The goose chose its target well.",
            nemesis.count,
            if nemesis.count == 1 { "" } else { "s" }
        ));
    }

    if let Some(ref champion) = data.champion {
        lines.push(String::new());
        let champion_who = if champion.member_id > 0 {
            format!("<@{}>", champion.member_id)
        } else {
            "*A private member*".to_string()
        };
        lines.push(format!(
            "### 🏆 Champion Feeder\n{champion_who} fed the goose **{} time{}**. A true friend of chaos.",
            champion.count,
            if champion.count == 1 { "" } else { "s" }
        ));
    }

    let visible_crew: Vec<u64> = data
        .goose_crew_member_ids
        .iter()
        .copied()
        .filter(|&id| id > 0)
        .collect();
    if !visible_crew.is_empty() {
        let crew = visible_crew
            .iter()
            .take(25)
            .map(|id| format!("<@{id}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let overflow = if visible_crew.len() > 25 {
            format!(" *and {} more*", visible_crew.len() - 25)
        } else {
            String::new()
        };
        lines.push(String::new());
        lines.push(format!(
            "### 🤝 The Goose Crew\nBrave souls who fed the goose (and earned {}h special ammo!): {crew}{overflow}",
            ammo_expiry_hours.max(1)
        ));
    }

    lines.push(String::new());
    if data.rampage.harvester_id > 0 {
        lines.push(format!("*Unleashed by <@{}>*", data.rampage.harvester_id));
    } else {
        lines.push("*Unleashed by a private member*".to_string());
    }
    lines.push(format!("> {}", peak.closing_gazette_flavor()));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_goose_name_formats_royally() {
        assert_eq!(
            generate_goose_name_from_indices(0, 0, 2),
            "Sir Bartholomew the Magnificent"
        );
        assert!(!generate_goose_name().is_empty());
    }

    #[test]
    fn chaos_levels_escalate_at_spec_thresholds() {
        assert_eq!(compute_chaos_level(0), GooseChaosLevel::Normal);
        assert_eq!(compute_chaos_level(2), GooseChaosLevel::Normal);
        assert_eq!(compute_chaos_level(3), GooseChaosLevel::Energized);
        assert_eq!(compute_chaos_level(7), GooseChaosLevel::Energized);
        assert_eq!(compute_chaos_level(8), GooseChaosLevel::Rampage);
        assert_eq!(compute_chaos_level(14), GooseChaosLevel::Rampage);
        assert_eq!(compute_chaos_level(15), GooseChaosLevel::Legendary);
        assert_eq!(compute_chaos_level(99), GooseChaosLevel::Legendary);
    }

    #[test]
    fn feed_extension_diminishes_with_one_minute_floor() {
        assert_eq!(compute_feed_extension(0), 0);
        assert_eq!(compute_feed_extension(1), 15);
        assert_eq!(compute_feed_extension(2), 12);
        assert_eq!(compute_feed_extension(3), 10);
        assert_eq!(compute_feed_extension(4), 9);
        assert_eq!(compute_feed_extension(50), 1);
    }

    #[test]
    fn legendary_action_weights_reward_collaboration() {
        let (r_splat, r_gift, r_bless, _) = GooseChaosLevel::Rampage.action_weights();
        let (l_splat, l_gift, l_bless, _) = GooseChaosLevel::Legendary.action_weights();
        assert!(l_splat < r_splat);
        assert!(l_gift > r_gift);
        assert!(l_bless > r_bless);

        // Verify weighted boundary picks for Normal (25 / 30 / 20 / 25)
        assert_eq!(
            pick_goose_action(GooseChaosLevel::Normal, 0.0),
            GooseRandomActionType::Splat
        );
        assert_eq!(
            pick_goose_action(GooseChaosLevel::Normal, 0.24),
            GooseRandomActionType::Splat
        );
        assert_eq!(
            pick_goose_action(GooseChaosLevel::Normal, 0.25),
            GooseRandomActionType::Gift
        );
        assert_eq!(
            pick_goose_action(GooseChaosLevel::Normal, 0.55),
            GooseRandomActionType::Blessing
        );
        assert_eq!(
            pick_goose_action(GooseChaosLevel::Normal, 0.75),
            GooseRandomActionType::Honk
        );
    }

    #[test]
    fn higher_chaos_accelerates_action_interval() {
        let normal_max = compute_action_interval_minutes(GooseChaosLevel::Normal, 5, 15, 1.0);
        let legendary_max = compute_action_interval_minutes(GooseChaosLevel::Legendary, 5, 15, 1.0);
        assert_eq!(normal_max, 15);
        assert_eq!(legendary_max, 9);
    }

    #[test]
    fn format_duration_handles_minutes_and_hours() {
        assert_eq!(format_duration_minutes(1), "1 minute");
        assert_eq!(format_duration_minutes(45), "45 minutes");
        assert_eq!(format_duration_minutes(60), "1 hour");
        assert_eq!(format_duration_minutes(120), "2 hours");
        assert_eq!(format_duration_minutes(135), "2h 15m");
    }

    #[test]
    fn format_cooldown_short_formats_compactly() {
        assert_eq!(format_cooldown_short(30), "30s");
        assert_eq!(format_cooldown_short(60), "1m");
        assert_eq!(format_cooldown_short(90), "1m 30s");
        assert_eq!(format_cooldown_short(300), "5m");
        assert_eq!(format_cooldown_short(3600), "1h");
    }
}
