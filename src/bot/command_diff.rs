//! Pure diff engine comparing compiled Poise application command specs against
//! live global commands registered in Discord (`http.get_global_commands()`).
//!
//! Performs zero network or database writes; used by `/sync dry_run:true` and
//! `GET /api/owner/commands/diff` to preview pending slash-command changes safely.

use std::collections::{BTreeMap, HashMap};

use poise::serenity_prelude as serenity;
use serde::{Deserialize, Serialize};
use serenity::{
    ChannelType, Color, Command, CommandOption, CommandOptionChoice, CommandOptionType,
    CommandType, CreateComponent, Permissions,
};

use crate::bot::ui::{container, divider, enforce_v2_text_budget, text};

/// Normalized choice for a String, Integer, or Number slash-command option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandChoiceSpec {
    pub name: String,
    pub value: String,
}

/// Normalized option or subcommand definition (recursive for subcommands / subcommand groups).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOptionSpec {
    pub name: String,
    pub kind: String,
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub autocomplete: bool,
    #[serde(default)]
    pub choices: Vec<CommandChoiceSpec>,
    #[serde(default)]
    pub options: Vec<CommandOptionSpec>,
    #[serde(default)]
    pub channel_types: Vec<String>,
    #[serde(default)]
    pub min_value: Option<String>,
    #[serde(default)]
    pub max_value: Option<String>,
    #[serde(default)]
    pub min_length: Option<u16>,
    #[serde(default)]
    pub max_length: Option<u16>,
}

/// Normalized top-level application command (slash command or user/message context menu).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub name: String,
    pub kind: String,
    pub description: String,
    #[serde(default)]
    pub default_member_permissions: Option<u64>,
    #[serde(default)]
    pub options: Vec<CommandOptionSpec>,
}

/// Single field-level difference between a live registered command and a compiled command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFieldDiff {
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// Summary descriptor for an added or removed command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDiffEntry {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub option_count: usize,
    pub default_member_permissions: Option<String>,
}

/// Field-level diff record for a command present in both compiled and live sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedCommandDiff {
    pub name: String,
    pub kind: String,
    pub changes: Vec<CommandFieldDiff>,
}

/// Aggregate counters for a slash-command dry-run diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDiffSummary {
    pub compiled_count: usize,
    pub live_count: usize,
    pub added_count: usize,
    pub removed_count: usize,
    pub changed_count: usize,
    pub unchanged_count: usize,
    pub in_sync: bool,
}

/// Full structured dry-run diff report comparing compiled commands vs. live Discord global commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDiffReport {
    pub summary: CommandDiffSummary,
    pub added: Vec<CommandDiffEntry>,
    pub removed: Vec<CommandDiffEntry>,
    pub changed: Vec<ChangedCommandDiff>,
    pub unchanged: Vec<String>,
}

fn command_type_name(kind: CommandType) -> String {
    match kind {
        CommandType::ChatInput => "chat_input".to_string(),
        CommandType::User => "user".to_string(),
        CommandType::Message => "message".to_string(),
        CommandType::PrimaryEntryPoint => "primary_entry_point".to_string(),
        other => format!("unknown({})", other.0),
    }
}

fn command_type_name_from_u8(raw: u8) -> String {
    command_type_name(CommandType::Unknown(raw))
}

fn option_type_name(kind: CommandOptionType) -> String {
    match kind {
        CommandOptionType::SubCommand => "sub_command".to_string(),
        CommandOptionType::SubCommandGroup => "sub_command_group".to_string(),
        CommandOptionType::String => "string".to_string(),
        CommandOptionType::Integer => "integer".to_string(),
        CommandOptionType::Boolean => "boolean".to_string(),
        CommandOptionType::User => "user".to_string(),
        CommandOptionType::Channel => "channel".to_string(),
        CommandOptionType::Role => "role".to_string(),
        CommandOptionType::Mentionable => "mentionable".to_string(),
        CommandOptionType::Number => "number".to_string(),
        CommandOptionType::Attachment => "attachment".to_string(),
        other => format!("unknown({})", other.0),
    }
}

fn option_type_name_from_u8(raw: u8) -> String {
    option_type_name(CommandOptionType::Unknown(raw))
}

fn channel_type_name(ct: ChannelType) -> String {
    match ct {
        ChannelType::Text => "text".to_string(),
        ChannelType::Private => "dm".to_string(),
        ChannelType::Voice => "voice".to_string(),
        ChannelType::GroupDm => "group_dm".to_string(),
        ChannelType::Category => "category".to_string(),
        ChannelType::News => "news".to_string(),
        ChannelType::NewsThread => "news_thread".to_string(),
        ChannelType::PublicThread => "public_thread".to_string(),
        ChannelType::PrivateThread => "private_thread".to_string(),
        ChannelType::Stage => "stage".to_string(),
        ChannelType::Directory => "directory".to_string(),
        ChannelType::Forum => "forum".to_string(),
        other if other.0 == 16 => "media".to_string(),
        other => format!("channel_type({})", other.0),
    }
}

fn channel_type_name_from_u8(raw: u8) -> String {
    channel_type_name(ChannelType::Unknown(raw))
}

fn canonicalize_number(num: &serde_json::Number) -> String {
    if let Some(i) = num.as_i64() {
        return i.to_string();
    }
    if let Some(u) = num.as_u64() {
        return u.to_string();
    }
    if let Some(f) = num.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
            return (f as i64).to_string();
        }
        return format!("{f}");
    }
    num.to_string()
}

fn canonicalize_json_choice_value(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => canonicalize_number(n),
        serde_json::Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

fn parse_permissions_bits(val: Option<&serde_json::Value>) -> Option<u64> {
    match val {
        Some(serde_json::Value::String(s)) => s.trim().parse::<u64>().ok(),
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        _ => None,
    }
}

/// Render a Discord permission bitfield in readable form (e.g. `ADMINISTRATOR` or `None (everyone)`).
pub fn format_permissions(bits: Option<u64>) -> String {
    match bits {
        None => "None (everyone)".to_string(),
        Some(0) => "Administrators only by default".to_string(),
        Some(raw) => {
            let perms = Permissions::from_bits_retain(raw);
            let names: Vec<String> = perms.iter_names().map(|(n, _)| n.to_string()).collect();
            if names.is_empty() {
                format!("bits({raw})")
            } else {
                names.join(" | ")
            }
        }
    }
}

fn display_command_name(name: &str, kind: &str) -> String {
    match kind {
        "chat_input" => format!("/{name}"),
        "user" => format!("{name} (user menu)"),
        "message" => format!("{name} (message menu)"),
        other => format!("{name} ({other})"),
    }
}

fn option_spec_from_json(val: &serde_json::Value) -> Option<CommandOptionSpec> {
    let obj = val.as_object()?;
    let raw_kind = obj.get("type")?.as_u64()? as u8;
    let kind = option_type_name_from_u8(raw_kind);
    let name = obj.get("name")?.as_str()?.to_string();
    let description = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let is_container = matches!(kind.as_str(), "sub_command" | "sub_command_group");
    let required = if is_container {
        false
    } else {
        obj.get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };
    let autocomplete = obj
        .get("autocomplete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let choices = obj
        .get("choices")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    let c_obj = c.as_object()?;
                    let c_name = c_obj.get("name")?.as_str()?.to_string();
                    let c_val = canonicalize_json_choice_value(c_obj.get("value")?);
                    Some(CommandChoiceSpec {
                        name: c_name,
                        value: c_val,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let options = obj
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(option_spec_from_json).collect())
        .unwrap_or_default();

    let mut channel_types: Vec<String> = obj
        .get("channel_types")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|ct| ct.as_u64().map(|n| channel_type_name_from_u8(n as u8)))
                .collect()
        })
        .unwrap_or_default();
    channel_types.sort();
    channel_types.dedup();

    let min_value = obj
        .get("min_value")
        .and_then(|v| v.as_number())
        .map(canonicalize_number);
    let max_value = obj
        .get("max_value")
        .and_then(|v| v.as_number())
        .map(canonicalize_number);
    let min_length = obj
        .get("min_length")
        .and_then(|v| v.as_u64())
        .and_then(|n| u16::try_from(n).ok());
    let max_length = obj
        .get("max_length")
        .and_then(|v| v.as_u64())
        .and_then(|n| u16::try_from(n).ok());

    Some(CommandOptionSpec {
        name,
        kind,
        description,
        required,
        autocomplete,
        choices,
        options,
        channel_types,
        min_value,
        max_value,
        min_length,
        max_length,
    })
}

/// Convert a serialized Discord application command JSON object (either `CreateCommand`
/// or a Discord REST payload) into a canonical [`CommandSpec`].
pub fn spec_from_json_value(val: &serde_json::Value) -> Option<CommandSpec> {
    let obj = val.as_object()?;
    let name = obj.get("name")?.as_str()?.to_string();
    let raw_kind = obj
        .get("type")
        .and_then(|v| v.as_u64())
        .map(|n| n as u8)
        .unwrap_or(1);
    let kind = command_type_name_from_u8(raw_kind);
    let description = if kind == "chat_input" {
        obj.get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    } else {
        String::new()
    };
    let default_member_permissions = parse_permissions_bits(obj.get("default_member_permissions"));
    let options = obj
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(option_spec_from_json).collect())
        .unwrap_or_default();

    Some(CommandSpec {
        name,
        kind,
        description,
        default_member_permissions,
        options,
    })
}

/// Build canonical [`CommandSpec`]s from compiled Poise commands using the exact
/// `poise::builtins::create_application_commands` registration builder.
pub fn specs_from_poise_commands<U, E>(commands: &[poise::Command<U, E>]) -> Vec<CommandSpec> {
    let builders = poise::builtins::create_application_commands(commands);
    builders
        .iter()
        .filter_map(|builder| {
            let val = serde_json::to_value(builder).ok()?;
            spec_from_json_value(&val)
        })
        .collect()
}

fn option_spec_from_live(opt: &CommandOption) -> CommandOptionSpec {
    let kind = option_type_name(opt.kind);
    let is_container = matches!(
        opt.kind,
        CommandOptionType::SubCommand | CommandOptionType::SubCommandGroup
    );
    let required = if is_container { false } else { opt.required() };

    let choices: Vec<CommandChoiceSpec> = opt
        .choices
        .iter()
        .map(|c: &CommandOptionChoice| CommandChoiceSpec {
            name: c.name.to_string(),
            value: canonicalize_json_choice_value(&c.value),
        })
        .collect();

    let options: Vec<CommandOptionSpec> = opt.options.iter().map(option_spec_from_live).collect();

    let mut channel_types: Vec<String> = opt
        .channel_types
        .iter()
        .copied()
        .map(channel_type_name)
        .collect();
    channel_types.sort();
    channel_types.dedup();

    CommandOptionSpec {
        name: opt.name.to_string(),
        kind,
        description: opt.description.to_string(),
        required,
        autocomplete: opt.autocomplete(),
        choices,
        options,
        channel_types,
        min_value: opt.min_value.as_ref().map(canonicalize_number),
        max_value: opt.max_value.as_ref().map(canonicalize_number),
        min_length: opt.min_length,
        max_length: opt.max_length,
    }
}

/// Build canonical [`CommandSpec`]s from live Discord global commands returned by
/// `http.get_global_commands()`.
pub fn specs_from_live_commands(commands: &[Command]) -> Vec<CommandSpec> {
    commands
        .iter()
        .map(|cmd| {
            let kind = command_type_name(cmd.kind);
            let description = if cmd.kind == CommandType::ChatInput {
                cmd.description.to_string()
            } else {
                String::new()
            };
            let default_member_permissions = cmd.default_member_permissions.map(|p| p.bits());
            let options = cmd.options.iter().map(option_spec_from_live).collect();
            CommandSpec {
                name: cmd.name.to_string(),
                kind,
                description,
                default_member_permissions,
                options,
            }
        })
        .collect()
}

fn format_choices(choices: &[CommandChoiceSpec]) -> String {
    if choices.is_empty() {
        return "none".to_string();
    }
    choices
        .iter()
        .map(|c| {
            if c.name == c.value {
                c.name.clone()
            } else {
                format!("{}={}", c.name, c.value)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_option_summary(opt: &CommandOptionSpec) -> String {
    let mut parts = vec![format!("type: {}", opt.kind)];
    if !matches!(opt.kind.as_str(), "sub_command" | "sub_command_group") {
        parts.push(format!("required: {}", opt.required));
    }
    if !opt.choices.is_empty() {
        parts.push(format!("choices: [{}]", format_choices(&opt.choices)));
    }
    if !opt.options.is_empty() {
        parts.push(format!("{} nested option(s)", opt.options.len()));
    }
    parts.join(", ")
}

fn diff_options_recursive(
    prefix: &str,
    live_opts: &[CommandOptionSpec],
    compiled_opts: &[CommandOptionSpec],
    changes: &mut Vec<CommandFieldDiff>,
) {
    let live_map: HashMap<&str, &CommandOptionSpec> =
        live_opts.iter().map(|o| (o.name.as_str(), o)).collect();
    let compiled_map: HashMap<&str, &CommandOptionSpec> =
        compiled_opts.iter().map(|o| (o.name.as_str(), o)).collect();

    // Detect removed options (sorted deterministically by name)
    let mut removed_names: Vec<&str> = live_opts
        .iter()
        .map(|o| o.name.as_str())
        .filter(|name| !compiled_map.contains_key(name))
        .collect();
    removed_names.sort_unstable();
    for name in removed_names {
        let old = live_map[name];
        changes.push(CommandFieldDiff {
            field: format!("{prefix}.{name}"),
            before: Some(format_option_summary(old)),
            after: None,
        });
    }

    // Detect added options (preserving compiled order)
    for new in compiled_opts {
        if !live_map.contains_key(new.name.as_str()) {
            changes.push(CommandFieldDiff {
                field: format!("{prefix}.{name}", name = new.name),
                before: None,
                after: Some(format_option_summary(new)),
            });
        }
    }

    // Compare shared options field-by-field
    for new in compiled_opts {
        let Some(&old) = live_map.get(new.name.as_str()) else {
            continue;
        };
        let path = format!("{prefix}.{}", new.name);
        if old.kind != new.kind {
            changes.push(CommandFieldDiff {
                field: format!("{path}.type"),
                before: Some(old.kind.clone()),
                after: Some(new.kind.clone()),
            });
        }
        if old.description != new.description {
            changes.push(CommandFieldDiff {
                field: format!("{path}.description"),
                before: Some(old.description.clone()),
                after: Some(new.description.clone()),
            });
        }
        if old.required != new.required {
            changes.push(CommandFieldDiff {
                field: format!("{path}.required"),
                before: Some(old.required.to_string()),
                after: Some(new.required.to_string()),
            });
        }
        if old.autocomplete != new.autocomplete {
            changes.push(CommandFieldDiff {
                field: format!("{path}.autocomplete"),
                before: Some(old.autocomplete.to_string()),
                after: Some(new.autocomplete.to_string()),
            });
        }
        if old.choices != new.choices {
            changes.push(CommandFieldDiff {
                field: format!("{path}.choices"),
                before: Some(format_choices(&old.choices)),
                after: Some(format_choices(&new.choices)),
            });
        }
        if old.channel_types != new.channel_types {
            changes.push(CommandFieldDiff {
                field: format!("{path}.channel_types"),
                before: Some(if old.channel_types.is_empty() {
                    "any".to_string()
                } else {
                    old.channel_types.join(", ")
                }),
                after: Some(if new.channel_types.is_empty() {
                    "any".to_string()
                } else {
                    new.channel_types.join(", ")
                }),
            });
        }
        if old.min_value != new.min_value {
            changes.push(CommandFieldDiff {
                field: format!("{path}.min_value"),
                before: old.min_value.clone(),
                after: new.min_value.clone(),
            });
        }
        if old.max_value != new.max_value {
            changes.push(CommandFieldDiff {
                field: format!("{path}.max_value"),
                before: old.max_value.clone(),
                after: new.max_value.clone(),
            });
        }
        if old.min_length != new.min_length {
            changes.push(CommandFieldDiff {
                field: format!("{path}.min_length"),
                before: old.min_length.map(|n| n.to_string()),
                after: new.min_length.map(|n| n.to_string()),
            });
        }
        if old.max_length != new.max_length {
            changes.push(CommandFieldDiff {
                field: format!("{path}.max_length"),
                before: old.max_length.map(|n| n.to_string()),
                after: new.max_length.map(|n| n.to_string()),
            });
        }
        if old.options != new.options {
            diff_options_recursive(
                &format!("{path}.options"),
                &old.options,
                &new.options,
                changes,
            );
        }
    }

    // Check relative ordering of shared options (Discord cares about option order, e.g. required before optional)
    let live_shared: Vec<&str> = live_opts
        .iter()
        .map(|o| o.name.as_str())
        .filter(|name| compiled_map.contains_key(name))
        .collect();
    let compiled_shared: Vec<&str> = compiled_opts
        .iter()
        .map(|o| o.name.as_str())
        .filter(|name| live_map.contains_key(name))
        .collect();
    if live_shared != compiled_shared {
        changes.push(CommandFieldDiff {
            field: format!("{prefix}.order"),
            before: Some(live_shared.join(", ")),
            after: Some(compiled_shared.join(", ")),
        });
    }
}

fn diff_single_command(live: &CommandSpec, compiled: &CommandSpec) -> Vec<CommandFieldDiff> {
    let mut changes = Vec::new();
    if live.description != compiled.description {
        changes.push(CommandFieldDiff {
            field: "description".to_string(),
            before: Some(live.description.clone()),
            after: Some(compiled.description.clone()),
        });
    }
    if live.default_member_permissions != compiled.default_member_permissions {
        changes.push(CommandFieldDiff {
            field: "default_member_permissions".to_string(),
            before: Some(format_permissions(live.default_member_permissions)),
            after: Some(format_permissions(compiled.default_member_permissions)),
        });
    }
    if live.options != compiled.options {
        diff_options_recursive("options", &live.options, &compiled.options, &mut changes);
    }
    changes
}

fn to_diff_entry(spec: &CommandSpec) -> CommandDiffEntry {
    CommandDiffEntry {
        name: spec.name.clone(),
        kind: spec.kind.clone(),
        description: spec.description.clone(),
        option_count: spec.options.len(),
        default_member_permissions: spec
            .default_member_permissions
            .map(|b| format_permissions(Some(b))),
    }
}

/// Compare compiled application command specs against live Discord global command specs.
///
/// Commands are uniquely keyed by `(name, kind)` matching Discord's application command rules.
pub fn diff_command_specs(compiled: &[CommandSpec], live: &[CommandSpec]) -> CommandDiffReport {
    let compiled_map: BTreeMap<(String, String), &CommandSpec> = compiled
        .iter()
        .map(|spec| ((spec.name.clone(), spec.kind.clone()), spec))
        .collect();
    let live_map: BTreeMap<(String, String), &CommandSpec> = live
        .iter()
        .map(|spec| ((spec.name.clone(), spec.kind.clone()), spec))
        .collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();

    for (key, spec) in &compiled_map {
        match live_map.get(key) {
            None => added.push(to_diff_entry(spec)),
            Some(live_spec) => {
                let field_diffs = diff_single_command(live_spec, spec);
                if field_diffs.is_empty() {
                    unchanged.push(display_command_name(&spec.name, &spec.kind));
                } else {
                    changed.push(ChangedCommandDiff {
                        name: spec.name.clone(),
                        kind: spec.kind.clone(),
                        changes: field_diffs,
                    });
                }
            }
        }
    }

    for (key, live_spec) in &live_map {
        if !compiled_map.contains_key(key) {
            removed.push(to_diff_entry(live_spec));
        }
    }

    let summary = CommandDiffSummary {
        compiled_count: compiled_map.len(),
        live_count: live_map.len(),
        added_count: added.len(),
        removed_count: removed.len(),
        changed_count: changed.len(),
        unchanged_count: unchanged.len(),
        in_sync: added.is_empty() && removed.is_empty() && changed.is_empty(),
    };

    CommandDiffReport {
        summary,
        added,
        removed,
        changed,
        unchanged,
    }
}

/// Render a Components V2 dry-run diff preview card for `/sync dry_run:true`.
///
/// Enforces Discord's 4,000-character combined TextDisplay budget and uses explicit
/// non-color status glyphs (`✅`, `🔍`, `➕`, `✏️`, `➖`).
pub fn render_diff_v2_card<'a>(report: &CommandDiffReport) -> Vec<CreateComponent<'a>> {
    let s = &report.summary;

    if s.in_sync {
        return vec![container(
            Color::DARK_GREEN,
            vec![
                text("## ✅ Slash Command Sync Preview (Dry Run)"),
                divider(),
                text(format!(
                    "**Status:** In sync\nAll **{}** compiled global command(s) already match Discord's live registry.",
                    s.compiled_count
                )),
                text(
                    "-# This preview covers global commands. Running /sync also clears guild-specific registrations.",
                ),
            ],
        )];
    }

    let accent = if s.removed_count > 0 {
        Color::ORANGE
    } else {
        Color::from_rgb(59, 130, 246)
    };

    let header = "## 🔍 Slash Command Sync Preview (Dry Run)".to_string();
    let overview = format!(
        "**Compiled:** `{}` · **Live on Discord:** `{}`\n\
         ➕ `{}` added · ✏️ `{}` changed · ➖ `{}` removed · ✅ `{}` unchanged",
        s.compiled_count,
        s.live_count,
        s.added_count,
        s.changed_count,
        s.removed_count,
        s.unchanged_count
    );

    let mut sections: Vec<String> = vec![header, overview];

    if !report.added.is_empty() {
        let max_show = 12usize;
        let mut lines = vec![format!("**➕ Added ({})**", report.added.len())];
        for entry in report.added.iter().take(max_show) {
            let label = display_command_name(&entry.name, &entry.kind);
            if entry.description.is_empty() {
                lines.push(format!("- `{label}`"));
            } else {
                lines.push(format!("- `{label}`: {}", entry.description));
            }
        }
        if report.added.len() > max_show {
            lines.push(format!(
                "- ... and {} more added command(s)",
                report.added.len() - max_show
            ));
        }
        sections.push(lines.join("\n"));
    }

    if !report.changed.is_empty() {
        let max_show = 10usize;
        let mut lines = vec![format!("**✏️ Changed ({})**", report.changed.len())];
        for entry in report.changed.iter().take(max_show) {
            let label = display_command_name(&entry.name, &entry.kind);
            let fields: Vec<String> = entry
                .changes
                .iter()
                .take(4)
                .map(|c| format!("`{}`", c.field))
                .collect();
            let extra = if entry.changes.len() > 4 {
                format!(" (+{} more)", entry.changes.len() - 4)
            } else {
                String::new()
            };
            lines.push(format!("- `{label}`: {}{extra}", fields.join(", ")));
        }
        if report.changed.len() > max_show {
            lines.push(format!(
                "- ... and {} more changed command(s)",
                report.changed.len() - max_show
            ));
        }
        sections.push(lines.join("\n"));
    }

    if !report.removed.is_empty() {
        let max_show = 12usize;
        let mut lines = vec![format!("**➖ Removed ({})**", report.removed.len())];
        for entry in report.removed.iter().take(max_show) {
            let label = display_command_name(&entry.name, &entry.kind);
            lines.push(format!("- `{label}`"));
        }
        if report.removed.len() > max_show {
            lines.push(format!(
                "- ... and {} more removed command(s)",
                report.removed.len() - max_show
            ));
        }
        sections.push(lines.join("\n"));
    }

    sections.push(
        "-# This preview covers global commands. Running /sync also clears guild-specific registrations. Run `/sync` without `dry_run` to apply."
            .to_string(),
    );

    enforce_v2_text_budget(&mut sections, 3_800);

    let mut children = Vec::with_capacity(sections.len() + 2);
    children.push(text(sections[0].clone()));
    children.push(divider());
    for block in sections.into_iter().skip(1) {
        children.push(text(block));
    }

    vec![container(accent, children)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_zero_permissions_are_distinct_from_an_absent_default() {
        assert_eq!(
            parse_permissions_bits(Some(&serde_json::json!("0"))),
            Some(0)
        );
        assert_eq!(parse_permissions_bits(None), None);
        assert_ne!(format_permissions(Some(0)), format_permissions(None));
    }

    fn sample_slash(name: &str, desc: &str) -> CommandSpec {
        CommandSpec {
            name: name.to_string(),
            kind: "chat_input".to_string(),
            description: desc.to_string(),
            default_member_permissions: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn compiled_all_commands_convert_cleanly_and_diff_in_sync_against_self() {
        let cmds = crate::bot::all_commands();
        let specs = specs_from_poise_commands(&cmds);
        assert!(
            !specs.is_empty(),
            "compiled all_commands() should produce specs"
        );
        // Verify /sync includes dry_run option after update or at least /ping exists
        assert!(
            specs
                .iter()
                .any(|s| s.name == "ping" && s.kind == "chat_input"),
            "expected /ping in compiled specs"
        );
        assert!(
            specs
                .iter()
                .any(|s| s.kind == "user" || s.kind == "message"),
            "expected context menu commands in compiled specs"
        );

        let report = diff_command_specs(&specs, &specs);
        assert!(report.summary.in_sync);
        assert_eq!(report.summary.added_count, 0);
        assert_eq!(report.summary.removed_count, 0);
        assert_eq!(report.summary.changed_count, 0);
        assert_eq!(report.summary.unchanged_count, specs.len());
    }

    #[test]
    fn diff_classifies_added_removed_changed_and_unchanged() {
        let mut live_warn = sample_slash("warn", "Warn a member");
        live_warn.default_member_permissions = Some(Permissions::MODERATE_MEMBERS.bits());
        live_warn.options.push(CommandOptionSpec {
            name: "reason".to_string(),
            kind: "string".to_string(),
            description: "Old desc".to_string(),
            required: false,
            autocomplete: false,
            choices: vec![CommandChoiceSpec {
                name: "Spam".to_string(),
                value: "spam".to_string(),
            }],
            options: Vec::new(),
            channel_types: Vec::new(),
            min_value: None,
            max_value: None,
            min_length: None,
            max_length: None,
        });

        let mut compiled_warn = live_warn.clone();
        compiled_warn.description = "Issue a formal warning to a member".to_string();
        compiled_warn.default_member_permissions = Some(Permissions::ADMINISTRATOR.bits());
        compiled_warn.options[0].required = true;
        compiled_warn.options[0].choices.push(CommandChoiceSpec {
            name: "Harassment".to_string(),
            value: "harassment".to_string(),
        });

        let live = vec![
            sample_slash("ping", "Check latency"),
            live_warn,
            sample_slash("legacy", "Removed command"),
        ];
        let compiled = vec![
            sample_slash("ping", "Check latency"),
            compiled_warn,
            sample_slash("fresh", "Brand new command"),
        ];

        let report = diff_command_specs(&compiled, &live);
        assert!(!report.summary.in_sync);
        assert_eq!(report.summary.added_count, 1);
        assert_eq!(report.added[0].name, "fresh");
        assert_eq!(report.summary.removed_count, 1);
        assert_eq!(report.removed[0].name, "legacy");
        assert_eq!(report.summary.changed_count, 1);
        assert_eq!(report.changed[0].name, "warn");
        let fields: Vec<&str> = report.changed[0]
            .changes
            .iter()
            .map(|c| c.field.as_str())
            .collect();
        assert!(fields.contains(&"description"));
        assert!(fields.contains(&"default_member_permissions"));
        assert!(fields.contains(&"options.reason.required"));
        assert!(fields.contains(&"options.reason.choices"));
        assert_eq!(report.summary.unchanged_count, 1);
        assert_eq!(report.unchanged, vec!["/ping"]);
    }
}
