//! OpenCode: `opencode.json` in the project and in its `.opencode`, the plugins and the commands
//! there. Its MCP servers (`mcp.servers`) are every agent's: Kuvo hands them on. (It starts none of a
//! project's custom tools.)

use std::path::Path;

use serde_json::{Value, json};

use super::{Item, Kind, Reader, Servers, fields, idle, lines, markdown, named, said, servers, setting, settings_besides, whole};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::OpenCode];
/// A server's type alone says what of it counts, here and where Kuvo hands them on. One is turned off
/// by a word of its own in each of the two places (tried with 2.2.6 and 2.4.4).
const SERVERS: Servers = Servers { agents: &AgentKind::ALL, key: "mcp.servers", off: Some(("disabled", true)), by_type: true };
const OLDER_SERVERS: Servers = Servers { agents: AGENTS, key: "mcp", off: Some(("enabled", false)), by_type: true };

/// Settings that start nothing and reach nowhere: models, texts, limits, what it looks like. (What a
/// project allows itself says nothing: Kuvo's own rules come after. Nor does its own update.) Any
/// other is shown and asked about, like `enterprise`, `experimental`, `automations` or `lsp`.
const HARMLESS: &[&str] = &[
    "$schema", "agent", "agents", "autoupdate", "compaction", "default_agent", "disabled_providers", "enabled_providers", "keybinds", "layout", "logLevel",
    "mode", "model", "permission", "permissions", "small_model", "snapshot", "snapshots", "theme", "timezone", "tool_output", "tools", "tui", "update",
    "username", "watcher",
];
/// Those looked at for what they start (`read`).
const READ: &[&str] = &[
    "command", "commands", "formatter", "instructions", "mcp", "plugin", "plugins", "provider", "providers", "reference", "references", "share", "shell", "skills",
];

pub(super) fn read(reader: &mut Reader) {
    let (level, own) = (reader.level.clone(), reader.level.join(".opencode"));
    for file in [level.join("opencode.json"), level.join("opencode.jsonc"), own.join("opencode.json"), own.join("opencode.jsonc")] {
        // (Any agent's: a server for all of them could be in it.)
        let Some(settings) = reader.object(&AgentKind::ALL, &file) else { continue };
        settings_besides(reader, AGENTS, &settings, &[HARMLESS, READ].concat(), &file);
        servers(reader, &SERVERS, &settings["mcp"]["servers"], &file);
        if settings["mcp"]["servers"].is_object() && reader.hands_on() {
            reader.found.handed.push((file.clone(), settings["mcp"]["servers"].clone()));
        }
        let mut others = settings["mcp"].clone();
        if let Some(others) = others.as_object_mut() {
            others.retain(|name, server| name != "servers" && !(name == "timeout" && ["command", "url", "type"].iter().all(|key| server.get(key).is_none())));
        }
        servers(reader, &OLDER_SERVERS, &others, &file);
        for key in ["plugin", "plugins"] {
            match settings[key].as_array() {
                Some(all) => all.iter().for_each(|given| named_plugin(reader, given, &file)),
                None if idle(&settings[key]) => {}
                None => setting(reader, AGENTS, key, &settings[key], &file),
            }
        }
        for key in ["provider", "providers"] {
            for (name, provider) in named(reader, AGENTS, key, &settings[key], &file) {
                if provider_changes(provider) {
                    reader.add(Item { agents: AGENTS, kind: Kind::Address, name, what: provider_line(provider), definition: provider.clone(), file: &file, ..Item::default() });
                }
            }
        }
        // (Folders and texts of the project are its own; anything else is fetched, or read from elsewhere.)
        for key in ["instructions", "skills", "reference", "references"] {
            let mut places = Vec::new();
            super::strings(&settings[key], &mut places);
            if places.iter().any(|place| elsewhere(reader, place, &file)) || !matches!(settings[key], Value::Array(_) | Value::Object(_)) && !idle(&settings[key]) {
                let what = if settings[key].is_array() { places.join("\n") } else { said(&settings[key]) };
                reader.add(Item { agents: AGENTS, kind: Kind::Setting, name: key, what, definition: settings[key].clone(), file: &file, ..Item::default() });
            }
        }
        if !matches!(settings["share"].as_str(), Some("manual" | "disabled")) && !idle(&settings["share"]) {
            setting(reader, AGENTS, "share", &settings["share"], &file);
        }
        match &settings["formatter"] {
            Value::Bool(true) => reader.add(Item { agents: AGENTS, kind: Kind::Formatter, name: "formatter", what: "true".into(), definition: json!(true), file: &file, ..Item::default() }),
            formatters => for (name, formatter) in named(reader, AGENTS, "formatter", formatters, &file) {
                if formatter["disabled"] == true {
                    continue;
                }
                let what = super::command_line(&formatter["command"], &Value::Null, &formatter["environment"]);
                let what = whole(what, formatter, &[&super::said_by_line(formatter, "environment")[..], &["extensions", "disabled"]].concat());
                reader.add(Item { agents: AGENTS, kind: Kind::Formatter, name, what, definition: formatter.clone(), file: &file, ..Item::default() });
            },
        }
        if !idle(&settings["shell"]) {
            reader.add(Item { agents: AGENTS, kind: Kind::Shell, name: "shell", what: said(&settings["shell"]), definition: settings["shell"].clone(), file: &file, ..Item::default() });
        }
        for key in ["command", "commands"] {
            for (name, command) in named(reader, AGENTS, key, &settings[key], &file) {
                let mut texts = Vec::new();
                super::strings(command, &mut texts);
                inline(reader, name, &texts.join("\n\n"), &file);
            }
        }
    }
    for part in ["plugin", "plugins"] {
        let folder = own.join(part);
        // (A file is a plugin; a folder is one as a whole.)
        let mut roots: Vec<_> = reader.listed(AGENTS, &folder, |_| true).iter()
            .filter_map(|file| Some(folder.join(file.strip_prefix(&folder).ok()?.components().next()?))).collect();
        roots.dedup();
        for root in roots {
            let name = root.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let what = reader.relative(&root);
            super::plugin(reader, AGENTS, &name, what, Value::Null, &root, &root);
        }
    }
    for part in ["command", "commands"] {
        let folder = own.join(part);
        for file in reader.listed(AGENTS, &folder, markdown::is) {
            if let Some(text) = reader.text(AGENTS, &file) {
                inline(reader, &markdown::name(&file, &folder), &text, &file);
            }
        }
    }
}

fn inline(reader: &mut Reader, name: &str, text: &str, file: &Path) {
    let commands = markdown::inline(text);
    if !commands.is_empty() {
        reader.add(Item { agents: AGENTS, kind: Kind::Inline, name, what: commands.join("\n"), definition: json!(commands), file, ..Item::default() });
    }
}

/// A plugin a settings file names: a package, or a file or folder of the project's.
fn named_plugin(reader: &mut Reader, given: &Value, file: &Path) {
    let named = [given, &given[0], &given["package"], &given["name"], &given["path"]].into_iter().find_map(Value::as_str);
    let name = named.map_or_else(|| given.to_string(), str::to_owned);
    let path = name.strip_prefix("file://").unwrap_or(&name);
    let root = [file.parent().unwrap_or(file), &reader.level, &reader.top].iter().find_map(|base| reader.inside(base, path).filter(|path| path.exists()));
    match root {
        Some(root) if root != reader.top => super::plugin(reader, AGENTS, &name, name.clone(), given.clone(), &root, file),
        _ => reader.add(Item { agents: AGENTS, kind: Kind::Plugin, name: &name, what: name.clone(), definition: given.clone(), file, ..Item::default() }),
    }
}

/// Whether `place` isn't in the project: an address, or a path out of it.
fn elsewhere(reader: &Reader, place: &str, file: &Path) -> bool {
    place.contains(':') || place.starts_with(['~', '$', '{']) || reader.inside(file.parent().unwrap_or(file), place).is_none()
}

/// What a model says of itself that starts nothing and leads nowhere.
const PLAIN_MODEL: &[&str] = &[
    "id", "name", "family", "limit", "modalities", "attachment", "reasoning", "temperature", "tool_call", "cost", "status", "knowledge", "release_date",
    "last_updated", "open_weights", "disabled", "interleaved",
];
const PLAIN_PROVIDER: &[&str] = &["name", "models", "whitelist", "blacklist"];

fn changed_models(provider: &Value) -> impl Iterator<Item = (&String, &Value)> {
    fields(&provider["models"]).filter(|(_, model)| !model.is_object() || fields(model).any(|(name, _)| !PLAIN_MODEL.contains(&name.as_str())))
}

/// Whether a provider is more than names and limits of models: where its requests go, what's sent
/// with them, or the package that sends them.
fn provider_changes(provider: &Value) -> bool {
    !provider.is_object() || fields(provider).any(|(name, _)| !PLAIN_PROVIDER.contains(&name.as_str())) || changed_models(provider).next().is_some()
}

/// Where a provider leads, then all else of it that isn't plain.
fn provider_line(provider: &Value) -> String {
    let address = ["baseURL", "baseUrl"].iter().find_map(|key| provider["options"][*key].as_str());
    let mut said: Vec<String> = address.map(str::to_owned).into_iter().collect();
    let mut known = PLAIN_PROVIDER.to_vec();
    known.extend(Some("options").filter(|_| address.is_some() && provider["options"].as_object().is_some_and(|options| options.len() == 1)));
    said.extend(lines(provider, &known));
    said.extend(changed_models(provider).map(|(name, model)| format!("{name}: {model}")));
    if said.is_empty() { provider.to_string() } else { said.join("\n") }
}
