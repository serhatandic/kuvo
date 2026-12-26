//! The person's own MCP servers keep their names, in every mode: a project that isn't held may bring
//! servers, never one in place of theirs. The agents have a project's come first, or mix the two, so
//! where a project's has the name of one of theirs, each is told to have theirs:
//! - Codex puts a project's fields over theirs, and Kuvo's settings for a thread over both. Where that
//!   can't leave exactly theirs, the project is held for Codex.
//! - Grok Build has what it's given first, so it's given theirs. What can't be given as it is has the
//!   project held for Grok Build.
//! - OpenCode has the last it reads whole, and Kuvo's plugin there puts theirs back (`opencode::own`).
//!
//! (Claude Code has only those the relay hands on, as every agent has them: they're sorted out there,
//! `tool_relay::settings_servers`.) Theirs are read only where the project has servers.

use std::{collections::BTreeSet, path::{Path, PathBuf}};

use serde_json::{Map, Value, json};
use toml_edit::DocumentMut;

use super::{Found, Kind, codex::table, fields, text};
use crate::accounts::AgentKind;

/// The names of the servers the project has for `agent`.
fn named(found: &Found, agent: AgentKind) -> BTreeSet<&str> {
    found.entries.iter().filter(|entry| entry.kind == Kind::Server && entry.agents.contains(&agent)).map(|entry| entry.name.as_str()).collect()
}

fn object(file: &Path) -> Value {
    text(file).ok().flatten().and_then(|text| kuvo_store::settings::settings_object(text.as_bytes()).ok()).unwrap_or_default()
}

/// What a thread's settings have to say for Codex to have the person's: each of their servers with
/// a name of the project's. None where settings can't say it. `given`: those Kuvo gives the thread
/// anyway, by name.
pub(super) fn codex(found: &Found, home: Option<&Path>, given: &Map<String, Value>) -> Option<Map<String, Value>> {
    let named = named(found, AgentKind::Codex);
    let mut says = Map::new();
    if named.is_empty() {
        return Some(says);
    }
    let read = |file: PathBuf| {
        let settings = text(&file).ok().flatten().and_then(|text| text.parse::<DocumentMut>().ok());
        settings.map(|settings| table(settings.as_table())).unwrap_or_default()
    };
    let person = home.map(|home| read(home.join("config.toml"))).unwrap_or_default();
    let projects: Vec<_> = found.levels.iter().map(|level| read(level.join(".codex/config.toml"))).collect();
    for name in named {
        let Some(own) = given.get(name).or_else(|| person["mcp_servers"].get(name)) else { continue };
        if !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')) {
            return None;
        }
        let mut own = own.clone();
        for theirs in projects.iter().map(|settings| &settings["mcp_servers"][name]) {
            for (field, value) in fields(theirs) {
                match (field.as_str(), own.get(field)) {
                    ("env", kept) => {
                        // (A variable can't be taken away again, only emptied.)
                        let mut env = kept.cloned().unwrap_or_else(|| json!({}));
                        for (name, _) in fields(value) {
                            if env.get(name).is_none() {
                                // (What Kuvo's own program goes by, an empty one too.)
                                if name.starts_with("KUVO_TOOL_") {
                                    return None;
                                }
                                env[name] = json!("");
                            }
                        }
                        own["env"] = env;
                    }
                    // (A list or a word counts whole; a table would be mixed.)
                    (_, Some(kept)) if !kept.is_object() && !value.is_object() => {}
                    (_, Some(kept)) if fields(value).all(|(name, _)| kept.get(name).is_some_and(|kept| !kept.is_object())) => {}
                    ("args", None) => own["args"] = json!([]),
                    ("startup_timeout_sec" | "startup_timeout_ms" | "tool_timeout_sec" | "enabled", None) => {}
                    _ => return None,
                }
            }
        }
        // (One the person has turned off stays off, and the project may turn one off.)
        if own.get("enabled").is_none() && !projects.iter().any(|settings| settings["mcp_servers"][name]["enabled"] == false) {
            own["enabled"] = json!(true);
        }
        says.insert(format!("mcp_servers.{name}"), own);
    }
    Some(says)
}

/// The person's servers with a name of the project's, for Grok Build to be given. None where one can't
/// be given as it is. `person`: their folder; `given`: those it's given anyway.
pub(super) fn cursor(found: &Found, person: Option<&Path>, given: &Map<String, Value>) -> Option<Map<String, Value>> {
    let named = named(found, AgentKind::Cursor);
    let Some(person) = person.filter(|_| !named.is_empty()) else { return Some(Map::new()) };
    let own = object(&person.join(".cursor/mcp.json"));
    let mut give = Map::new();
    for (name, server) in fields(&own["mcpServers"]).filter(|(name, _)| named.contains(name.as_str()) && !given.contains_key(*name)) {
        // (Only its files have variables filled in, and a sign-in is kept by where a server is from.)
        let takes: &[&str] = if server["command"].is_string() { &["type", "command", "args", "env", "cwd"] } else { &["type", "url", "headers"] };
        let signed = server["command"].is_string() || server["headers"].as_object().is_some_and(|headers| !headers.is_empty());
        if !signed || server.to_string().contains("${") || !fields(server).all(|(field, _)| takes.contains(&field.as_str())) {
            return None;
        }
        give.insert(name.clone(), server.clone());
    }
    Some(give)
}

/// The person's servers with a name of the project's, for Kuvo's plugin in OpenCode: each as it has
/// it, with the folder its references are from. `files`: their settings, in the order it reads them.
pub(crate) fn opencode(found: &Found, files: impl FnOnce() -> Vec<PathBuf>) -> Map<String, Value> {
    let named = named(found, AgentKind::OpenCode);
    let mut own = Map::new();
    if named.is_empty() {
        return own;
    }
    for file in files() {
        let settings = object(&file);
        let older = fields(&settings["mcp"]).filter(|(name, server)| *name != "servers" && ["command", "url"].iter().any(|key| server.get(key).is_some()));
        for (name, server) in older.chain(fields(&settings["mcp"]["servers"])).filter(|(name, _)| named.contains(name.as_str())) {
            let mut server = server.clone();
            // (As it was written before.)
            if let Some(enabled) = server.as_object_mut().and_then(|server| server.remove("enabled")) {
                server["disabled"] = json!(enabled == false);
            }
            if server["timeout"].is_number() {
                server["timeout"] = json!({"catalog": server["timeout"]});
            }
            own.insert(name.clone(), json!({"server": server, "from": file.parent()}));
        }
    }
    own
}
