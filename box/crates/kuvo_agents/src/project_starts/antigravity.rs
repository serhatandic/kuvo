//! Antigravity: `hooks.json`, `mcp_config.json`, `environment.json`, `plugins.json` and its plugins, in
//! each of the folders it takes for a project's. Kuvo has no way to start it without them.

use std::path::{Component, Path};

use serde_json::{Value, json};

use super::{Item, Kind, Reader, Servers, fields, hooks, idle, off, path_from, said, servers, setting, settings_besides};
use crate::accounts::AgentKind;

const AGENTS: &[AgentKind] = &[AgentKind::Antigravity];
const SERVERS: Servers = Servers { agents: AGENTS, key: "mcpServers", off: Some(("disabled", true)), by_type: false };
const FOLDERS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

pub(super) fn read(reader: &mut Reader) {
    for folder in FOLDERS {
        let folder = reader.level.join(folder);
        read_in(reader, &folder);
    }
}

fn read_in(reader: &mut Reader, folder: &Path) {
    let file = folder.join("hooks.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        // (By a name of their own each, or by what they wait for.)
        for (name, given) in fields(&settings).filter(|(name, _)| !["$schema", "version"].contains(&name.as_str())) {
            let mut given = if given.is_object() { given.clone() } else { json!({name: given}) };
            if off(&given, "enabled", false) {
                continue;
            }
            if let Some(given) = given.as_object_mut().filter(|given| given.get("enabled").is_some_and(Value::is_boolean)) {
                given.shift_remove("enabled");
            }
            hooks(reader, AGENTS, &given, &file);
        }
    }
    let file = folder.join("mcp_config.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        servers(reader, &SERVERS, &settings["mcpServers"], &file);
        settings_besides(reader, AGENTS, &settings, &["$schema", "mcpServers"], &file);
    }
    let file = folder.join("environment.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        for (name, value) in fields(&settings).filter(|(name, _)| !name.starts_with('$')) {
            reader.add(Item { agents: AGENTS, kind: Kind::Environment, name, what: said(value), definition: value.clone(), file: &file, ..Item::default() });
        }
    }
    let file = folder.join("plugins.json");
    if let Some(settings) = reader.object(AGENTS, &file) {
        for key in ["entries", "inherits"] {
            match settings[key].as_array() {
                Some(all) => all.iter().for_each(|given| named_plugins(reader, key, given, &file)),
                None if idle(&settings[key]) => {}
                None => setting(reader, AGENTS, key, &settings[key], &file),
            }
        }
        settings_besides(reader, AGENTS, &settings, &["$schema", "entries", "inherits"], &file);
    }
    let plugins = folder.join("plugins");
    let mut roots: Vec<_> = reader.listed(AGENTS, &plugins, |_| true).iter().filter_map(|file| {
        let mut within = file.strip_prefix(&plugins).ok()?.components();
        let Component::Normal(first) = within.next()? else { return None };
        within.next().map(|_| plugins.join(first))
    }).collect();
    roots.dedup();
    for root in roots {
        let name = root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let what = reader.relative(&root);
        super::plugin(reader, AGENTS, &name, what, Value::Null, &root, &root);
    }
}

/// What `plugins.json` names: a folder of plugins (`entries`), or another such file (`inherits`). Its
/// path is from the folder that has `.agents` on, or else from the project's.
fn named_plugins(reader: &mut Reader, key: &str, given: &Value, file: &Path) {
    let name = given["path"].as_str().map_or_else(|| given.to_string(), str::to_owned);
    let what = super::whole(name.clone(), given, if given["path"].is_string() { &["path"] } else { &[] });
    let definition = json!([key, given]);
    let bases = [reader.level.clone(), reader.top.clone()];
    let root = bases.iter().map(|base| path_from(base, &name)).find(|path| path.starts_with(&reader.top) && *path != reader.top && path.exists());
    match root {
        Some(root) => super::plugin(reader, AGENTS, &name, what, definition, &root, file),
        None => reader.add(Item { agents: AGENTS, kind: Kind::Plugin, name: &name, what, definition, file, ..Item::default() }),
    }
}
