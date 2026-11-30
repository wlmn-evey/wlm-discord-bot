use rand::Rng;

use crate::db::tomato::TomatoStats;

use super::TomatoKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MysteryOutcome {
    DoubleSplat,
    CoinPinata,
    Boomerang,
    GoldenJackpot,
    ConfettiDud,
}

/// Deterministic Mystery Tomato wildcard mapper:
/// 30% Double Splat, 25% Coin Piñata, 20% Boomerang, 15% Golden Jackpot, 10% Confetti Dud.
pub fn roll_mystery_from_unit(unit: f64) -> MysteryOutcome {
    if unit < 0.30 {
        MysteryOutcome::DoubleSplat
    } else if unit < 0.55 {
        MysteryOutcome::CoinPinata
    } else if unit < 0.75 {
        MysteryOutcome::Boomerang
    } else if unit < 0.90 {
        MysteryOutcome::GoldenJackpot
    } else {
        MysteryOutcome::ConfettiDud
    }
}

fn pick_idx(len: usize) -> usize {
    let mut rng = rand::rng();
    rng.random_range(0..len)
}

pub fn windup_line(
    thrower: &str,
    target_id: u64,
    kind: TomatoKind,
    deadline_unix: i64,
    rally_round: usize,
) -> String {
    let secs = kind.dodge_window_secs();
    let emoji = kind.emoji();
    let item = kind.as_str();
    let rally_tag = if rally_round > 1 {
        format!(" **[Rally ×{rally_round}!]**")
    } else {
        String::new()
    };

    let verbs: &[&str] = match kind {
        TomatoKind::Regular => &[
            "winds up and hurls",
            "launches",
            "fires a fastball with",
            "lobs",
        ],
        TomatoKind::Rotten => &[
            "grimaces and flings",
            "heaves a suspiciously squishy",
            "catapults",
        ],
        TomatoKind::Spicy => &[
            "ignites and rockets",
            "whips a blazing-fast",
            "slings a sizzling",
        ],
        TomatoKind::Mystery => &[
            "tosses a rattling",
            "spins and throws",
            "lobs a chaotically glowing",
        ],
        TomatoKind::Golden => &[
            "unleashes a shimmering",
            "launches a sparkling",
            "flings a gleaming",
        ],
    };
    let verb = verbs[pick_idx(verbs.len())];

    format!(
        "{emoji} **{thrower}** {verb} a **{item}** at <@{target_id}>!{rally_tag} Dodge in **{secs}s** (<t:{deadline_unix}:R>)!"
    )
}

pub fn splat_line(thrower: &str, target: &str, kind: TomatoKind) -> String {
    let item = kind.as_str();
    match kind {
        TomatoKind::Regular => match pick_idx(5) {
            0 => {
                format!("Splat! 🍅 **{target}** took **{thrower}**'s **{item}** right to the face!")
            }
            1 => format!("Direct hit! 🍅 **{thrower}** painted **{target}** in fresh marinara!"),
            2 => format!(
                "Bullseye! 🍅 **{target}** zigged when they should've zagged against **{thrower}**!"
            ),
            3 => format!("Squish! 🍅 **{target}** is now 40% salsa courtesy of **{thrower}**!"),
            _ => format!("Bonk! 🍅 **{thrower}** landed a textbook **{item}** on **{target}**!"),
        },
        TomatoKind::Rotten => match pick_idx(4) {
            0 => format!(
                "SPLAT!! 🤢 **{target}** got drenched by **{thrower}**'s **{item}**! Somebody open a window!"
            ),
            1 => {
                format!("Ew! 🤢 **{thrower}**'s **{item}** nailed **{target}** with maximum funk!")
            }
            2 => format!(
                "Biohazard hit! 🤢 **{target}** couldn't escape **{thrower}**'s flying compost!"
            ),
            _ => format!("Gross! 🤢 **{target}** got slimed by **{thrower}**'s **{item}**!"),
        },
        TomatoKind::Spicy => match pick_idx(4) {
            0 => format!(
                "SIZZLE!! 🌶️ **{thrower}**'s **{item}** blitzed right past **{target}**'s reflexes!"
            ),
            1 => format!(
                "Too hot to handle! 🌶️ **{target}** got scorched by **{thrower}**'s **{item}**!"
            ),
            2 => format!(
                "Blazing fastball! 🌶️ **{target}** never stood a chance against **{thrower}**'s **{item}**!"
            ),
            _ => format!(
                "Fireball splat! 🌶️ **{thrower}** turned **{target}** into instant arrabbiata!"
            ),
        },
        TomatoKind::Golden => match pick_idx(3) {
            0 => format!(
                "✨ GLORIOUS SPLAT!! **{thrower}**'s legendary **{item}** crowned **{target}** in sparkling sauce!"
            ),
            1 => format!(
                "✨ 24-karat bullseye! **{target}** got gilded by **{thrower}**'s **{item}**!"
            ),
            _ => format!(
                "✨ Pure luxury mess! **{thrower}** landed a dazzling **{item}** on **{target}**!"
            ),
        },
        TomatoKind::Mystery => {
            format!("🎲 **{thrower}**'s **Mystery Tomato** struck **{target}**!")
        }
    }
}

pub fn dodge_line(thrower: &str, target: &str, kind: TomatoKind, clutch: bool) -> String {
    let item = kind.as_str();
    if clutch {
        match pick_idx(3) {
            0 => format!(
                "⚡ MATRIX DODGE! **{target}** leaned back at the very last split-second as **{thrower}**'s **{item}** whizzed past!"
            ),
            1 => format!(
                "⚡ PHOTO FINISH! **{target}** ducked under **{thrower}**'s **{item}** with milliseconds to spare!"
            ),
            _ => format!(
                "⚡ CLUTCH! **{target}** barely sidestepped **{thrower}**'s **{item}** right before impact!"
            ),
        }
    } else {
        match pick_idx(5) {
            0 => format!("💨 Whoosh! **{target}** gracefully dodged **{thrower}**'s **{item}**!"),
            1 => format!(
                "💨 Smooth moves! **{target}** sidestepped **{thrower}**'s **{item}** and let it splat the wall instead!"
            ),
            2 => format!(
                "💨 Too slow, **{thrower}**! **{target}** ducked right under the **{item}**!"
            ),
            3 => format!(
                "💨 Effortless! **{target}** juked **{thrower}**'s **{item}** out of its shoes!"
            ),
            _ => format!("💨 Swish! **{target}** twirled away from **{thrower}**'s **{item}**!"),
        }
    }
}

pub fn perfect_catch_line(
    thrower: &str,
    target: &str,
    kind: TomatoKind,
    elapsed_ms: i64,
    is_new_pb: bool,
) -> String {
    let secs = elapsed_ms as f64 / 1000.0;
    let item = kind.as_str();
    let pb = if is_new_pb { " 🏆 **NEW PB!**" } else { "" };
    match pick_idx(3) {
        0 => format!(
            "🧤 **PERFECT CATCH!** **{target}** snatched **{thrower}**'s **{item}** clean out of mid-air in **`{secs:.2}s`** and pocketed it!{pb}"
        ),
        1 => format!(
            "🧤 **SNAGGED!** In just **`{secs:.2}s`**, **{target}** caught **{thrower}**'s **{item}** one-handed. Finders keepers!{pb}"
        ),
        _ => format!(
            "🧤 **INSANE REFLEXES!** **{target}** plucked **{thrower}**'s **{item}** out of the sky in **`{secs:.2}s`** and kept it!{pb}"
        ),
    }
}

pub fn backfire_line(thrower: &str) -> String {
    match pick_idx(4) {
        0 => format!(
            "🤢 Oh no! **{thrower}**'s **Rotten Tomato** was so mushy it exploded in their own hand!"
        ),
        1 => format!(
            "🤢 Backfire! **{thrower}** tried to wind up a **Rotten Tomato** and it melted through their fingers!"
        ),
        2 => format!(
            "🤢 Oops! **{thrower}**'s **Rotten Tomato** fell apart before liftoff. What a mess!"
        ),
        _ => {
            format!("🤢 Splat... on yourself! **{thrower}**'s **Rotten Tomato** popped mid-windup!")
        }
    }
}

pub fn umbrella_block_line(thrower: &str, target: &str, kind: TomatoKind) -> String {
    let item = kind.as_str();
    match pick_idx(3) {
        0 => format!(
            "☂️ **BLOCKED!** **{target}**'s **Tomato Umbrella** popped open just in time to deflect **{thrower}**'s **{item}**!"
        ),
        1 => format!(
            "☂️ **NICE TRY!** **{thrower}**'s **{item}** bounced harmlessly off **{target}**'s **Tomato Umbrella**!"
        ),
        _ => format!(
            "☂️ **SPLASH SHIELD!** **{target}** stayed spotless as their **Tomato Umbrella** sacrificed itself against **{thrower}**'s **{item}**!"
        ),
    }
}

pub fn mystery_outcome_line(
    thrower: &str,
    target: &str,
    outcome: MysteryOutcome,
    coins_earned: i64,
) -> String {
    match outcome {
        MysteryOutcome::DoubleSplat => format!(
            "🎲 **DOUBLE SPLAT!!** **{thrower}**'s **Mystery Tomato** split in two mid-air and drenched **{target}**!"
        ),
        MysteryOutcome::CoinPinata => format!(
            "🎲 **COIN PIÑATA!!** **{thrower}**'s **Mystery Tomato** burst into candy and coins all over **{target}**!\n💰 **{thrower}** earned **+{coins_earned} coins** · **{target}** earned **+{coins_earned} coins**"
        ),
        MysteryOutcome::Boomerang => format!(
            "🎲 **BOOMERANG!!** **{thrower}**'s **Mystery Tomato** pulled a U-turn mid-air and splatted **{thrower}** right in the face!\n💥 **{thrower}** splatted themselves (0 coins, hit streak reset)"
        ),
        MysteryOutcome::GoldenJackpot => format!(
            "🎲✨ **GOLDEN JACKPOT!!** **{thrower}**'s **Mystery Tomato** transmuted into pure gold on impact with **{target}**!"
        ),
        MysteryOutcome::ConfettiDud => format!(
            "🎲 **CONFETTI DUD!** **{thrower}**'s **Mystery Tomato** popped into harmless party glitter on **{target}**!\n💰 **{thrower}** got **+{coins_earned} consolation coins** · **{target}** stayed clean"
        ),
    }
}

/// Pure player title resolver for `/tomatostats`.
pub fn player_title(stats: &TomatoStats) -> &'static str {
    let accuracy = if stats.tomatoes_thrown > 0 {
        stats.tomatoes_landed as f64 / stats.tomatoes_thrown as f64
    } else {
        0.0
    };
    let incoming = stats.tomatoes_dodged + stats.times_hit;
    let dodge_rate = if incoming > 0 {
        stats.tomatoes_dodged as f64 / incoming as f64
    } else {
        0.0
    };

    if stats.coins >= 2_500 {
        "👑 Tomato Tycoon"
    } else if stats.perfect_catches >= 15 {
        "🧤 Quickdraw Legend"
    } else if stats.duels_won >= 10 {
        "🤠 High-Noon Champion"
    } else if stats.caprese_plated >= 15 {
        "🥗 Caprese Maestro"
    } else if stats.basil_given >= 15 {
        "🌿 Herb Gardener"
    } else if stats.tomatoes_thrown >= 20 && accuracy >= 0.75 {
        "🎯 Deadeye Sniper"
    } else if stats.tomatoes_dodged >= 20 && dodge_rate >= 0.70 {
        "💨 Untouchable"
    } else if stats.times_hit >= 25 && stats.times_hit > stats.tomatoes_dodged {
        "🧲 Human Target"
    } else if stats.tomatoes_thrown >= 50 {
        "🍅 Tomato Menace"
    } else if stats.best_daily_streak >= 7 {
        "🔥 Faithful Farmer"
    } else {
        "🌱 Freshly Picked"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_stats() -> TomatoStats {
        TomatoStats {
            user_id: 1,
            tomatoes_thrown: 0,
            tomatoes_landed: 0,
            tomatoes_dodged: 0,
            times_hit: 0,
            claimed_starter: false,
            coins: 0,
            last_daily_claim: None,
            message_count: 0,
            next_milestone: None,
            daily_streak: 0,
            best_daily_streak: 0,
            lootbox_pity: 0,
            current_hit_streak: 0,
            best_hit_streak: 0,
            current_dodge_streak: 0,
            best_dodge_streak: 0,
            perfect_catches: 0,
            fastest_dodge_ms: None,
            duels_won: 0,
            duels_lost: 0,
            opted_out: false,
            basil_only: false,
            basil_given: 0,
            basil_received: 0,
            basil_buff_charges: 0,
            caprese_plated: 0,
            splatted_until: None,
        }
    }

    #[test]
    fn mystery_distribution_and_titles_work() {
        assert_eq!(roll_mystery_from_unit(0.10), MysteryOutcome::DoubleSplat);
        assert_eq!(roll_mystery_from_unit(0.40), MysteryOutcome::CoinPinata);
        assert_eq!(roll_mystery_from_unit(0.60), MysteryOutcome::Boomerang);
        assert_eq!(roll_mystery_from_unit(0.80), MysteryOutcome::GoldenJackpot);
        assert_eq!(roll_mystery_from_unit(0.95), MysteryOutcome::ConfettiDud);

        let mut s = empty_stats();
        assert_eq!(player_title(&s), "🌱 Freshly Picked");
        s.tomatoes_thrown = 25;
        s.tomatoes_landed = 20;
        assert_eq!(player_title(&s), "🎯 Deadeye Sniper");
        s.perfect_catches = 15;
        assert_eq!(player_title(&s), "🧤 Quickdraw Legend");
        s.coins = 3000;
        assert_eq!(player_title(&s), "👑 Tomato Tycoon");

        // Nickname containing template tokens is never double-substituted
        let line = splat_line("{target}", "Alice", TomatoKind::Regular);
        assert!(line.contains("{target}"));
        assert!(line.contains("Alice"));
    }
}
