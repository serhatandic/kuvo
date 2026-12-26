//! Antigravity: `.agents/hooks.json`, `mcp_config.json`, `environment.json` and its plugins. Kuvo has
//! no way to start it without them.

use serde_json::Value;

use super::{Item, Kind, Reader, Servers, fields, hooks, said, servers};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Antigravity];
const SERVERS: Servers = Servers { agents: AGENTS, key: "mcpServers", off: Some(("disabled", true)), by_type: false };

pub(super) fn read(reader: &mut Reader) {
    let folder = reader.level.join(".agents");
    let file = folder.join("hooks.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        hooks(reader, AGENTS, if settings["hooks"].is_object() { &settings["hooks"] } else { &settings }, &file);
    }
    let file = folder.join("mcp_config.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        servers(reader, &SERVERS, &settings["mcpServers"], &file);
    }
    let file = folder.join("environment.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        for (name, value) in fields(&settings).filter(|(name, _)| !name.starts_with('$')) {
            reader.add(Item { agents: AGENTS, kind: Kind::Environment, name, what: said(value), definition: value.clone(), file: &file });
        }
    }
    let plugins = folder.join("plugins");
    for file in reader.listed(AGENTS, &plugins, |file| file.ends_with("plugin.json")) {
        let Some(root) = file.parent().map(std::path::Path::to_owned) else { continue };
        let name = root.strip_prefix(&plugins).unwrap_or(&root).to_string_lossy().into_owned();
        let what = reader.relative(&root);
        super::plugin(reader, AGENTS, &name, what, Value::Null, &root, &file);
    }
}
