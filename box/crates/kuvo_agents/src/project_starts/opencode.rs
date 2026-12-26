//! OpenCode: `opencode.json` in the project and in its `.opencode`, the plugins and the commands
//! there. Its MCP servers (`mcp.servers`) are every agent's: Kuvo hands them on. (It starts no
//! language server, and none of a project's custom tools.)

use std::path::Path;

use serde_json::{Value, json};

use super::{Item, Kind, Reader, fields, markdown, servers};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::OpenCode];

pub(super) fn read(reader: &mut Reader) {
    let (level, own) = (reader.level.clone(), reader.level.join(".opencode"));
    for file in [level.join("opencode.json"), level.join("opencode.jsonc"), own.join("opencode.json"), own.join("opencode.jsonc")] {
        // (Any agent's: a server for all of them could be in it.)
        let Some(settings) = reader.object(&AgentKind::ALL, &file) else { continue };
        servers(reader, &AgentKind::ALL, &settings["mcp"]["servers"], &file);
        let mut others = settings["mcp"].clone();
        if let Some(others) = others.as_object_mut() {
            others.retain(|name, server| name != "servers" && ["command", "url", "type"].iter().any(|key| server.get(key).is_some()));
        }
        servers(reader, AGENTS, &others, &file);
        for key in ["plugin", "plugins"] {
            for given in settings[key].as_array().into_iter().flatten() {
                named_plugin(reader, given, &file);
            }
        }
        for (name, provider) in fields(&settings["provider"]).chain(fields(&settings["providers"])) {
            if provider_changes(provider) {
                let mut addresses = Vec::new();
                addresses_in(provider, &mut addresses);
                let what = if addresses.is_empty() { provider.to_string() } else { addresses.join("\n") };
                reader.add(Item { agents: AGENTS, kind: Kind::Address, name, what, definition: provider.clone(), file: &file });
            }
        }
        match &settings["formatter"] {
            Value::Bool(true) => reader.add(Item { agents: AGENTS, kind: Kind::Formatter, name: "formatter", what: "true".into(), definition: json!(true), file: &file }),
            formatters => for (name, formatter) in fields(formatters).filter(|(_, formatter)| formatter["disabled"] != true) {
                let what = super::command_line(&formatter["command"], &Value::Null, &formatter["environment"]);
                let what = if what.is_empty() { formatter.to_string() } else { what };
                reader.add(Item { agents: AGENTS, kind: Kind::Formatter, name, what, definition: formatter.clone(), file: &file });
            },
        }
        if let Some(shell) = settings["shell"].as_str() {
            reader.add(Item { agents: AGENTS, kind: Kind::Shell, name: "shell", what: shell.to_owned(), definition: json!(shell), file: &file });
        }
        for key in ["command", "commands"] {
            for (name, command) in fields(&settings[key]) {
                inline(reader, name, command["template"].as_str().unwrap_or_default(), &file);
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
        reader.add(Item { agents: AGENTS, kind: Kind::Inline, name, what: commands.join("\n"), definition: json!(commands), file });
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
        _ => reader.add(Item { agents: AGENTS, kind: Kind::Plugin, name: &name, what: name.clone(), definition: given.clone(), file }),
    }
}

/// Whether a provider is more than names and limits of models: where its requests go, what's sent
/// with them, or the package that sends them.
fn provider_changes(provider: &Value) -> bool {
    let plain = |value: &Value, names: &[&str]| fields(value).all(|(name, _)| names.contains(&name.as_str()));
    !plain(provider, &["name", "models", "whitelist", "blacklist"])
        || fields(&provider["models"]).any(|(_, model)| ["provider", "options", "headers", "api", "variants", "request"].iter().any(|key| model.get(key).is_some()))
}

fn addresses_in(value: &Value, into: &mut Vec<String>) {
    let mut texts = Vec::new();
    super::strings(value, &mut texts);
    into.extend(texts.into_iter().filter(|text| text.contains("://") || text.starts_with("{env:") || text.starts_with("{file:")).map(str::to_owned));
}
