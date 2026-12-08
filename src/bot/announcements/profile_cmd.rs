use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateButton, CreateModal, GuildId, InputTextStyle};
use tracing::warn;

use crate::bot::privacy::humanize_restriction_type;
use crate::bot::ui::{
    ModalValues, button_row, container, defer_modal_ephemeral, divider, modal_checkbox, modal_note,
    modal_text_input, open_command_modal, reply_modal_ephemeral, safe_v2_text, section_thumb,
    send_v2_deferred, text,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::profiles::{
    UpsertMemberProfileInput, UpsertProfileModalInput, format_birthday_display,
    parse_birthday_mmdd, validate_optional_timezone_db,
};

const FIELD_DISPLAY_NAME: &str = "prof_display_name";
const FIELD_PRONOUNS: &str = "prof_pronouns";
const FIELD_BIO: &str = "prof_bio";
const FIELD_LOCATION: &str = "prof_location";
const FIELD_BIRTHDAY: &str = "prof_birthday";
const FIELD_CLEAR_CONFIRM: &str = "prof_clear_confirm";
const MODAL_WAIT_SECS: u64 = 180;

const COMMON_TIMEZONES: &[&str] = &[
    "UTC",
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/Phoenix",
    "America/Anchorage",
    "Pacific/Honolulu",
    "America/Toronto",
    "America/Vancouver",
    "America/Sao_Paulo",
    "Europe/London",
    "Europe/Paris",
    "Europe/Berlin",
    "Europe/Madrid",
    "Europe/Rome",
    "Europe/Warsaw",
    "Europe/Helsinki",
    "Asia/Dubai",
    "Asia/Kolkata",
    "Asia/Singapore",
    "Asia/Tokyo",
    "Asia/Seoul",
    "Australia/Sydney",
    "Pacific/Auckland",
];

async fn autocomplete_timezone<'a>(
    _ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let needle = partial.trim().to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = COMMON_TIMEZONES
        .iter()
        .filter(|tz| needle.is_empty() || tz.to_lowercase().contains(&needle))
        .take(25)
        .map(|&tz| serenity::AutocompleteChoice::new(tz, tz))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

fn web_profile_url(
    state: &crate::state::AppState,
    guild_id: u64,
    is_primary: bool,
) -> Option<String> {
    let base = state
        .config
        .dashboard_origin
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))?;
    let mut parsed = url::Url::parse(base).ok()?;
    parsed.set_path("/profile");
    parsed.set_query(None);
    parsed.set_fragment(None);
    if !is_primary {
        parsed
            .query_pairs_mut()
            .append_pair("guild_id", &guild_id.to_string());
    }
    Some(parsed.to_string())
}

async fn check_profile_community_access(
    ctx: BotContext<'_>,
    guild_id: GuildId,
) -> Result<(), &'static str> {
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let Some(member) = ctx.author_member().await else {
        if gcfg.approval_enabled {
            return Err(
                "Could not verify your server membership right now. Please try again in a moment.",
            );
        }
        return Ok(());
    };
    crate::bot::approval::is_member_approved_for_community(
        ctx.cache(),
        guild_id,
        &member,
        &state.config,
        &gcfg,
    )
}

/// View or manage your private community profile and optional birthday.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("view", "edit", "timezone", "clear"),
    subcommand_required
)]
pub async fn profile(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// View your saved community profile (private to you).
#[poise::command(slash_command, guild_only)]
pub async fn view(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();

    if let Err(msg) = check_profile_community_access(ctx, guild_id).await {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(format!("## ⏳ Not Yet Available\n{msg}"))],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    if state
        .is_privacy_restricted(guild_id.get(), uid, "profile_data")
        .await
    {
        let profile_label = humanize_restriction_type("profile_data");
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(format!(
                    "## 🛡️ Community Profile Paused\nYou have paused or revoked **{profile_label}** consent for this server. Your profile is hidden from views and birthday announcements, and edits are blocked.\n\nRe-enable **{profile_label}** in **Privacy Settings** or via `/privacy consent` to view or edit your profile again (you can still permanently delete it anytime with `/profile clear`)."
                ))],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let existing = db::profiles::get_profile(&state.pool, guild_id.get(), uid).await?;
    let bday_opted_out = state
        .is_privacy_restricted(guild_id.get(), uid, "birthday_announcements")
        .await;
    let gcfg = state.guild_config(guild_id.get()).await;
    let web_url = web_profile_url(&state, guild_id.get(), gcfg.is_primary);

    let Some(prof) = existing else {
        let mut children = vec![
            text("## 🪪 Your Community Profile"),
            divider(),
            text(
                "You haven't set up a community profile yet!\n\n\
                 Use `/profile edit` right here in Discord to add your name, pronouns, bio, location, or optional birthday (month & day only), or open the web editor below.",
            ),
        ];
        if let Some(url) = web_url {
            children.push(divider());
            children.push(button_row(vec![
                CreateButton::new_link(url).label("Open Profile Editor"),
            ]));
        }
        send_v2_deferred(
            ctx,
            vec![container(Color::BLURPLE, children)],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    };

    let avatar = prof
        .avatar_url
        .clone()
        .unwrap_or_else(|| ctx.author().face());
    let pronouns_line = prof
        .pronouns
        .as_deref()
        .map(|p| format!("• **Pronouns:** {p}"))
        .unwrap_or_else(|| "• **Pronouns:** *Not set*".to_string());
    let location_line = prof
        .location
        .as_deref()
        .map(|l| format!("• **Location:** {l}"))
        .unwrap_or_else(|| "• **Location:** *Not set*".to_string());
    let tz_line = prof
        .timezone
        .as_deref()
        .map(|t| format!("• **Timezone:** `{t}`"))
        .unwrap_or_else(|| "• **Timezone:** *Not set*".to_string());
    let bday_line = match (prof.birthday_month, prof.birthday_day) {
        (Some(m), Some(d)) => {
            let opt_note = if bday_opted_out {
                " *(announcements paused via `/privacy opt-out`)*"
            } else {
                ""
            };
            format!(
                "• **Birthday:** {}{opt_note}",
                format_birthday_display(m, d)
            )
        }
        _ => "• **Birthday:** *Not set*".to_string(),
    };

    let mut children = vec![
        section_thumb(
            vec![
                format!("## 🪪 {}", prof.display_name),
                "Only you can see this card.".to_string(),
            ],
            avatar,
            Some("Profile avatar".into()),
        ),
        divider(),
        text(safe_v2_text(
            &format!("{pronouns_line}\n{location_line}\n{tz_line}\n{bday_line}"),
            1_800,
        )),
    ];

    if let Some(bio) = prof.bio.as_deref() {
        children.push(divider());
        children.push(text(safe_v2_text(&format!("**Bio**\n{bio}"), 1_200)));
    }

    children.push(text(
        "-# Edit anytime with `/profile edit` · Set timezone with `/profile timezone` · Pause birthday posts with `/privacy opt-out`.",
    ));

    if let Some(url) = web_url {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new_link(url).label("Edit Profile on Web"),
        ]));
    }

    send_v2_deferred(
        ctx,
        vec![container(Color::BLURPLE, children)],
        CreateAllowedMentions::new(),
    )
    .await?;
    Ok(())
}

/// Create or update your profile via an interactive form (private to you).
#[poise::command(slash_command, guild_only)]
pub async fn edit(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let uid = ctx.author().id.get();

    if let Err(msg) = check_profile_community_access(ctx, guild_id).await {
        ctx.send(
            poise::CreateReply::default()
                .content(format!("⏳ {msg}"))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if state
        .is_privacy_restricted(guild_id.get(), uid, "profile_data")
        .await
    {
        let profile_label = humanize_restriction_type("profile_data");
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "🛡️ Profile editing is disabled while **{profile_label}** is paused. Re-enable it via `/privacy consent` or **Privacy Settings** first."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let existing = match db::profiles::get_profile(&state.pool, guild_id.get(), uid).await {
        Ok(prof) => prof,
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to load member profile before opening edit modal");
            ctx.send(
                poise::CreateReply::default()
                    .content(format!("❌ {}", err.user_message()))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    let default_name = existing
        .as_ref()
        .map(|p| p.display_name.clone())
        .unwrap_or_else(|| {
            ctx.cache()
                .guild(guild_id)
                .and_then(|g| {
                    g.members
                        .get(&ctx.author().id)
                        .map(|m| m.display_name().to_string())
                })
                .unwrap_or_else(|| ctx.author().display_name().to_string())
        });
    let default_bday = existing
        .as_ref()
        .and_then(|p| match (p.birthday_month, p.birthday_day) {
            (Some(m), Some(d)) => Some(format!("{m:02}/{d:02}")),
            _ => None,
        });

    let modal_id = format!("profile_edit_modal_{}", ctx.id());
    let modal = CreateModal::new(&modal_id, "Edit Your Community Profile").components(vec![
        modal_text_input(
            "Display Name",
            "How you want to be known in the community (1–100 chars).",
            FIELD_DISPLAY_NAME,
            InputTextStyle::Short,
            Some("Your preferred name".into()),
            Some(default_name),
            true,
            100,
        ),
        modal_text_input(
            "Pronouns (optional)",
            "Leave blank if you prefer not to set pronouns here.",
            FIELD_PRONOUNS,
            InputTextStyle::Short,
            Some("e.g. she/her, they/them".into()),
            existing.as_ref().and_then(|p| p.pronouns.clone()),
            false,
            50,
        ),
        modal_text_input(
            "Bio (optional)",
            "Share a bit about yourself (up to 500 chars).",
            FIELD_BIO,
            InputTextStyle::Paragraph,
            Some("Tell folks what you're into...".into()),
            existing.as_ref().and_then(|p| p.bio.clone()),
            false,
            500,
        ),
        modal_text_input(
            "Location (optional)",
            "City, region, or country (kept private from public lists).",
            FIELD_LOCATION,
            InputTextStyle::Short,
            Some("e.g. Seattle, WA".into()),
            existing.as_ref().and_then(|p| p.location.clone()),
            false,
            100,
        ),
        modal_text_input(
            "Birthday MM/DD (optional)",
            "Month and day only (e.g. 04/19). Never include your birth year.",
            FIELD_BIRTHDAY,
            InputTextStyle::Short,
            Some("MM/DD (leave blank to clear)".into()),
            default_bday,
            false,
            10,
        ),
    ]);

    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, MODAL_WAIT_SECS).await? else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let display_name = vals.text(FIELD_DISPLAY_NAME).unwrap_or("").to_string();
    let pronouns = vals.text(FIELD_PRONOUNS).map(str::to_string);
    let bio = vals.text(FIELD_BIO).map(str::to_string);
    let location = vals.text(FIELD_LOCATION).map(str::to_string);
    let bday_raw = vals.text_raw(FIELD_BIRTHDAY).unwrap_or("");

    let (birthday_month, birthday_day) = match parse_birthday_mmdd(bday_raw) {
        Ok(pair) => pair,
        Err(err) => {
            reply_modal_ephemeral(ctx.http(), &modal_sub, format!("❌ {}", err.user_message()))
                .await;
            return Ok(());
        }
    };

    let input = UpsertProfileModalInput {
        display_name,
        pronouns,
        bio,
        location,
        birthday_month,
        birthday_day,
    };

    match db::profiles::upsert_profile_modal_fields(&state.pool, guild_id.get(), uid, &input).await
    {
        Ok(saved) => {
            let bday_note = match (saved.birthday_month, saved.birthday_day) {
                (Some(m), Some(d)) => {
                    format!(
                        "\n🎂 Birthday saved as **{}** (opt out of announcements anytime via `/privacy opt-out`).",
                        format_birthday_display(m, d)
                    )
                }
                _ => String::new(),
            };
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                format!(
                    "✅ Saved your profile for **{}**!{bday_note}\n-# Run `/profile view` to review it or `/profile timezone` to set your timezone.",
                    saved.display_name
                ),
            )
            .await;
        }
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to save member profile from modal");
            reply_modal_ephemeral(ctx.http(), &modal_sub, format!("❌ {}", err.user_message()))
                .await;
        }
    }
    Ok(())
}

/// Set or clear your timezone (for example, America/New_York, Europe/London, or UTC).
#[poise::command(slash_command, guild_only)]
pub async fn timezone(
    ctx: BotContext<'_>,
    #[description = "Timezone name, e.g. America/New_York or UTC (leave blank to clear)"]
    #[autocomplete = "autocomplete_timezone"]
    #[max_length = 50]
    timezone: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let uid = ctx.author().id.get();

    if let Err(msg) = check_profile_community_access(ctx, guild_id).await {
        ctx.say(format!("⏳ {msg}")).await?;
        return Ok(());
    }

    if state
        .is_privacy_restricted(guild_id.get(), uid, "profile_data")
        .await
    {
        let profile_label = humanize_restriction_type("profile_data");
        ctx.say(format!(
            "🛡️ Profile timezone updates are disabled while **{profile_label}** is paused. Re-enable it via `/privacy consent` or **Privacy Settings** first."
        ))
        .await?;
        return Ok(());
    }

    let validated = match validate_optional_timezone_db(&state.pool, timezone.as_deref()).await {
        Ok(tz) => tz,
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to validate profile timezone");
            ctx.say(format!("❌ {}", err.user_message())).await?;
            return Ok(());
        }
    };

    let existing = match db::profiles::get_profile(&state.pool, guild_id.get(), uid).await {
        Ok(p) => p,
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to load profile for timezone update");
            ctx.say(format!("❌ {}", err.user_message())).await?;
            return Ok(());
        }
    };
    let fallback_name = ctx
        .author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string());

    let input = match existing {
        Some(p) => UpsertMemberProfileInput {
            display_name: p.display_name,
            pronouns: p.pronouns,
            bio: p.bio,
            location: p.location,
            timezone: validated.clone(),
            birthday_month: p.birthday_month,
            birthday_day: p.birthday_day,
            avatar_url: p.avatar_url,
        },
        None => UpsertMemberProfileInput {
            display_name: fallback_name,
            timezone: validated.clone(),
            ..Default::default()
        },
    };

    if let Err(err) = db::profiles::upsert_profile(&state.pool, guild_id.get(), uid, &input).await {
        warn!(user_id = uid, error = %err, "Failed to save profile timezone");
        ctx.say(format!("❌ {}", err.user_message())).await?;
        return Ok(());
    }
    let msg = match validated {
        Some(tz) => format!("✅ Your profile timezone is now set to `{tz}`."),
        None => "✅ Cleared your saved profile timezone.".to_string(),
    };
    ctx.send(
        poise::CreateReply::default()
            .content(msg)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Permanently remove your saved community profile.
#[poise::command(slash_command, guild_only)]
pub async fn clear(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let uid = ctx.author().id.get();

    let modal_id = format!("profile_clear_modal_{}", ctx.id());
    let modal = CreateModal::new(&modal_id, "Clear Community Profile").components(vec![
        modal_note(
            "This removes your saved display name, pronouns, bio, location, timezone, avatar URL, and birthday from your community profile.",
        ),
        modal_checkbox(
            "Confirm Removal",
            "Yes, delete my community profile.",
            FIELD_CLEAR_CONFIRM,
            false,
        ),
    ]);

    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, 90).await? else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    if !vals.checkbox(FIELD_CLEAR_CONFIRM).unwrap_or(false) {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Cancelled. Your profile was not changed.",
        )
        .await;
        return Ok(());
    }

    match db::profiles::delete_profile(&state.pool, guild_id.get(), uid).await {
        Ok(true) => {
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "✅ Your community profile has been removed.",
            )
            .await;
        }
        Ok(false) => {
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "ℹ️ You didn't have a saved community profile.",
            )
            .await;
        }
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to delete member profile");
            reply_modal_ephemeral(
                ctx.http(),
                &modal_sub,
                "❌ Couldn't remove your profile right now. Please try again in a moment.",
            )
            .await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_timezones_fit_discord_25_option_limit_including_auckland() {
        assert!(
            COMMON_TIMEZONES.len() <= 25,
            "COMMON_TIMEZONES has {} entries, exceeding Discord's 25-option autocomplete limit",
            COMMON_TIMEZONES.len()
        );
        assert!(COMMON_TIMEZONES.contains(&"Pacific/Auckland"));
        assert!(COMMON_TIMEZONES.contains(&"UTC"));
    }
}
