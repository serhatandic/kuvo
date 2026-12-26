//! What OpenCode has of a project that's held. It has one switch for all of a project's settings, for
//! the whole server, so a held project's conversations run on a server of their own
//! (`opencode::held`), and what's harmless of the project is handed over: its instructions with
//! Kuvo's, its skills, commands and agents through Kuvo's plugin there.

use std::{collections::BTreeMap, path::{Path, PathBuf}};

use serde_json::{Map, Value, json};

use super::{Found, command_text, fields, instructions, listed, markdown, path_from, text};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OpenCodeStart {
    /// Said with Kuvo's own.
    pub instructions: String,
    /// For the plugin: `agents` by name, `skills`, `commands`, and the `rules` that forbid.
    pub parts: Value,
}

pub(crate) fn opencode_start(found: &Found) -> OpenCodeStart {
    let mut said = Vec::new();
    let mut agents = Map::new();
    let (mut skills, mut commands) = (BTreeMap::new(), BTreeMap::new());
    let mut rules = Vec::new();
    for level in &found.levels {
        said.extend(["AGENTS.md", "CLAUDE.md", "CONTEXT.md"].iter().map(|name| level.join(name)).find(|file| file.is_file()));
        let own = level.join(".opencode");
        for file in [level.join("opencode.json"), level.join("opencode.jsonc"), own.join("opencode.json"), own.join("opencode.jsonc")] {
            let Some(settings) = text(&file).ok().flatten().and_then(|text| kuvo_store::settings::settings_object(text.as_bytes()).ok()) else { continue };
            // (Within the project, and no pattern: OpenCode's own look for those stays off.)
            let paths = settings["instructions"].as_array().into_iter().flatten().filter_map(Value::as_str);
            said.extend(paths.map(|path| path_from(level, path)).filter(|path| path.starts_with(&found.levels[0])));
            for (name, agent) in ["agent", "agents"].iter().flat_map(|key| fields(&settings[*key])) {
                let system = agent["system"].as_str().or_else(|| agent["prompt"].as_str()).unwrap_or_default();
                let permissions = forbids(&agent["permission"]).into_iter().chain(forbids(&agent["permissions"])).collect::<Vec<_>>();
                if agent["disable"] != true && agent["disabled"] != true {
                    agents.insert(name.clone(), plain_agent(name, |field| agent[field].as_str().map(str::to_owned), system, permissions));
                }
            }
            for (name, command) in ["command", "commands"].iter().flat_map(|key| fields(&settings[*key])) {
                let template = command["template"].as_str().unwrap_or_default();
                commands.insert(name.clone(), plain_command(name, command["description"].as_str().unwrap_or_default(), template));
            }
            rules.extend(forbids(&settings["permission"]));
            rules.extend(forbids(&settings["permissions"]));
        }
        for folder in ["agent", "agents"].map(|name| own.join(name)) {
            for (name, header, body) in files(&folder, markdown::is) {
                agents.insert(name.clone(), plain_agent(&name, |field| said_in(&header, field), &body, Vec::new()));
            }
        }
        for folder in ["command", "commands"].map(|name| own.join(name)) {
            for (name, header, body) in files(&folder, markdown::is) {
                commands.insert(name.clone(), plain_command(&name, &said_in(&header, "description").unwrap_or_default(), &body));
            }
        }
        for folder in [level.join(".claude/skills"), level.join(".agents/skills"), own.join("skill"), own.join("skills")] {
            for file in listed(&folder, |file| file.ends_with("SKILL.md")) {
                let Some((name, header, body)) = file_parts(&file, &folder) else { continue };
                let id = said_in(&header, "name").unwrap_or(name);
                skills.insert(id.clone(), json!({
                    "id": id, "name": id, "description": said_in(&header, "description").unwrap_or_default(), "path": file, "content": body,
                }));
            }
        }
    }
    let list = |named: BTreeMap<String, Value>| named.into_values().collect::<Vec<_>>();
    OpenCodeStart {
        instructions: instructions(&said),
        parts: json!({"agents": agents, "skills": list(skills), "commands": list(commands), "rules": rules}),
    }
}

type Header = Vec<(String, String)>;

fn files(folder: &Path, wanted: fn(&Path) -> bool) -> Vec<(String, Header, String)> {
    listed(folder, wanted).iter().filter_map(|file| file_parts(file, folder)).collect()
}

fn file_parts(file: &PathBuf, folder: &Path) -> Option<(String, Header, String)> {
    let whole = text(file).ok()??;
    let parts = markdown::parts(&whole);
    let header = parts.header.ok()?.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    Some((markdown::name(file, folder), header, parts.text.trim().to_owned()))
}

fn said_in(header: &Header, field: &str) -> Option<String> {
    header.iter().find(|(name, _)| name == field).map(|(_, value)| markdown::said(value)).filter(|value| !value.is_empty())
}

fn plain_agent(name: &str, field: impl Fn(&str) -> Option<String>, system: &str, permissions: Vec<Value>) -> Value {
    let mut agent = json!({"name": name, "permissions": permissions});
    for key in ["description", "mode", "color"] {
        if let Some(value) = field(key) {
            agent[key] = json!(value);
        }
    }
    if !system.trim().is_empty() {
        agent["system"] = json!(system.trim());
    }
    if let Some((provider, model)) = field("model").as_deref().and_then(|model| model.split_once('/')) {
        agent["model"] = json!({"providerID": provider, "id": model});
    }
    agent
}

fn plain_command(name: &str, description: &str, template: &str) -> Value {
    json!({"name": name, "description": description, "template": command_text(template)})
}

/// The rules that forbid something or have it asked about: `{"bash": {"rm *": "deny"}}`,
/// `{"read": "ask"}`, or a list of `{action, resource, effect}`.
fn forbids(rules: &Value) -> Vec<Value> {
    let strict = |effect: &Value| effect == "deny" || effect == "ask";
    if let Some(rules) = rules.as_array() {
        return rules.iter().filter(|rule| strict(&rule["effect"]) && rule["action"].is_string())
            .map(|rule| json!({"action": rule["action"], "resource": rule["resource"].as_str().unwrap_or("*"), "effect": rule["effect"]})).collect();
    }
    let rule = |action: &str, resource: &str, effect: &Value| strict(effect).then(|| json!({"action": action, "resource": resource, "effect": effect}));
    fields(rules).flat_map(|(action, value)| match value {
        Value::Object(resources) => resources.iter().filter_map(|(resource, effect)| rule(action, resource, effect)).collect::<Vec<_>>(),
        effect => rule(action, "*", effect).into_iter().collect(),
    }).collect()
}
