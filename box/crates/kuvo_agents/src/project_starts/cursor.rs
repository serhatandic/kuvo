//! Grok Build: `.cursor/hooks.json`, `mcp.json`, `permissions.json` and `plugins`. The hooks and plugins of
//! Claude Code's settings are its too (`claude.rs`). (Of its `sandbox.json` the SDK takes only what
//! narrows the sandbox. An agent's file says no servers or hooks to it.)

use serde_json::{Value, json};

use super::{Item, Kind, Reader, Servers, fields, hooks, servers, settings_besides};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Cursor];
/// (No field turns one off: the SDK knows neither `enabled` nor `disabled`.)
const SERVERS: Servers = Servers { agents: AGENTS, key: "mcpServers", off: None, by_type: false };

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".cursor");
    let file = folder.join("hooks.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        hooks(reader, AGENTS, &settings["hooks"], &file);
        settings_besides(reader, AGENTS, &settings, &["$schema", "version", "hooks"], &file);
    }
    let file = folder.join("mcp.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        servers(reader, &SERVERS, &settings["mcpServers"], &file);
        settings_besides(reader, AGENTS, &settings, &["$schema", "mcpServers"], &file);
    }
    let file = folder.join("permissions.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        // (`terminalAllowlist`, `mcpAllowlist` and `permissions.allow`. What only forbids isn't one.)
        for (at, part) in [("", &settings), ("permissions", &settings["permissions"])] {
            for (name, value) in fields(part).filter(|(name, _)| at != "" || *name != "permissions") {
                let lower = name.to_lowercase();
                if let Some(rules) = value.as_array().filter(|rules| lower.contains("allow") && rules.iter().all(Value::is_string)) {
                    for rule in rules.iter().filter_map(Value::as_str) {
                        reader.add(Item { agents: AGENTS, kind: Kind::Rule, name: rule, what: rule.to_owned(), definition: json!([name, rule]), file: &file });
                    }
                } else if !["$schema", "version"].contains(&name.as_str()) && !["deny", "block", "ask"].iter().any(|start| lower.starts_with(start)) && !super::idle(value) {
                    super::setting(reader, AGENTS, name, value, &file);
                }
            }
        }
    }
    let plugins = folder.join("plugins");
    let mut roots: Vec<_> = reader.listed(AGENTS, &plugins, |_| true).iter()
        .filter_map(|file| Some(plugins.join(file.strip_prefix(&plugins).ok()?.components().next()?))).collect();
    roots.dedup();
    for root in roots.into_iter().filter(|root| root.is_dir()) {
        let name = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let what = reader.relative(&root);
        super::plugin(reader, AGENTS, &name, what, Value::Null, &root, &root);
    }
}
