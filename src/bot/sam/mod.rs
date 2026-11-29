mod appraisal;
mod commands;
mod exclusions;
mod history_commands;

use poise::serenity_prelude::Color;

pub use appraisal::{
    ChannelScoreInputs, SamAppraisalOutcome, SamError, compute_health_score, run_sam_appraisal,
    spawn_daily_appraisal_task,
};
pub use commands::{sam_report, sam_update};
pub use exclusions::sam_exclude;
pub use history_commands::{sam_channel, sam_history};

pub(super) fn format_delta(delta: i64) -> String {
    if delta > 0 {
        format!(" (+{delta})")
    } else if delta < 0 {
        format!(" ({delta})")
    } else {
        String::new()
    }
}

pub(super) fn format_delta_f64(delta: f64) -> String {
    if delta.abs() < 0.05 {
        String::new()
    } else if delta > 0.0 {
        format!(" (+{delta:.1})")
    } else {
        format!(" ({delta:.1})")
    }
}

pub(super) fn score_color(score: i64) -> Color {
    if score >= 80 {
        Color::DARK_GREEN
    } else if score >= 50 {
        Color::GOLD
    } else {
        Color::RED
    }
}

pub(super) fn format_msg_count(n: i64) -> String {
    if n >= 100 {
        "100+".to_string()
    } else {
        n.to_string()
    }
}
