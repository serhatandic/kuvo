//! Grok Build: `.cursor/hooks.json`, `mcp.json` and `permissions.json`. (Of its `sandbox.json` the SDK takes
//! only what narrows the sandbox.)

use serde_json::{Value, json};

use super::{Item, Kind, Reader, fields, hooks, servers};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Cursor];

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".cursor");
    let file = folder.join("hooks.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        hooks(reader, AGENTS, &settings["hooks"], &file);
    }
    let file = folder.join("mcp.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        servers(reader, AGENTS, &settings["mcpServers"], &file);
    }
    let file = folder.join("permissions.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        // (`terminalAllowlist`, `mcpAllowlist` and `permissions.allow`.)
        for (name, value) in fields(&settings).chain(fields(&settings["permissions"])).filter(|(name, _)| name.to_lowercase().contains("allow")) {
            for rule in value.as_array().into_iter().flatten().filter_map(Value::as_str) {
                reader.add(Item { agents: AGENTS, kind: Kind::Rule, name: rule, what: rule.to_owned(), definition: json!([name, rule]), file: &file });
            }
        }
    }
}
