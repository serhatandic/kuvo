//! What OpenCode has of a project that's held. It has one switch for all of a project's settings, for
//! the whole server, so a held project's conversations run on a server of their own
//! (`opencode::held`), and what's harmless of the project is handed over: its instructions with
//! Kuvo's, its skills, commands and agents through Kuvo's plugin there.

use std::{collections::BTreeMap, path::{Path, PathBuf}};

use serde_json::{Map, Value, json};

use super::{Found, command_text, fields, instructions, listed, markdown, path_from, plain, text};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OpenCodeStart {
    /// Said with Kuvo's own.
    pub instructions: String,
    /// For the plugin: `agents` by name, `skills`, `commands`, and the `rules` that forbid. The person's
    /// rules are apart (`own`, an agent's too), so none of the project's takes one back.
    pub parts: Value,
}

pub(crate) fn opencode_start(found: &Found) -> OpenCodeStart {
    let mut said = Vec::new();
    let mut agents = Map::new();
    let (mut skills, mut commands) = (BTreeMap::new(), BTreeMap::new());
    let (mut rules, mut persons) = (Vec::new(), Vec::new());
    // (The person's own folder is read as one above the project, which this server does without too.)
    for level in found.persons.iter().chain(&found.above).chain(&found.levels) {
        let is_persons = found.persons.as_ref() == Some(level);
        let rules = if is_persons { &mut persons } else { &mut rules };
        // (Instructions it looks for up to the person's folder, in a project that's there.)
        if !found.above.contains(level) || found.persons.as_ref().is_some_and(|persons| level.starts_with(persons)) {
            said.extend(["AGENTS.md", "CLAUDE.md", "CONTEXT.md"].iter().map(|name| level.join(name)).find(|file| file.is_file()));
        }
        let within = if found.levels.contains(level) { &found.levels[0] } else { level };
        let own = level.join(".opencode");
        for file in [level.join("opencode.json"), level.join("opencode.jsonc"), own.join("opencode.json"), own.join("opencode.jsonc")] {
            let settings = text(&file).ok().flatten().and_then(|text| match is_persons {
                true => kuvo_store::settings::settings_object(text.as_bytes()).ok(),
                false => plain::settings(&text).ok(),
            });
            let Some(settings) = settings else { continue };
            // (Within the project, and no pattern: OpenCode's own look for those stays off.)
            let paths = settings["instructions"].as_array().into_iter().flatten().filter_map(Value::as_str);
            said.extend(paths.map(|path| path_from(level, path)).filter(|path| path.starts_with(within)));
            for (name, agent) in ["agent", "agents"].iter().flat_map(|key| fields(&settings[*key])) {
                let system = agent["system"].as_str().or_else(|| agent["prompt"].as_str()).unwrap_or_default();
                if agent["disable"] != true && agent["disabled"] != true {
                    add_agent(&mut agents, is_persons, plain_agent(name, |field| agent[field].as_str().map(str::to_owned), system, all_forbidden(agent)));
                }
            }
            for (name, command) in ["command", "commands"].iter().flat_map(|key| fields(&settings[*key])) {
                let template = command["template"].as_str().unwrap_or_default();
                commands.insert(name.clone(), plain_command(name, command["description"].as_str().unwrap_or_default(), template));
            }
            rules.extend(all_forbidden(&settings));
        }
        for folder in ["agent", "agents"].map(|name| own.join(name)) {
            for (name, header, body) in files(&folder, markdown::is) {
                // (One whose own rules can't be read isn't handed over: it would have more than it may.)
                let Some(permissions) = forbidden_in(&header) else { continue };
                add_agent(&mut agents, is_persons, plain_agent(&name, |field| said_in(&header, field), &body, permissions));
            }
        }
        for folder in ["command", "commands"].map(|name| own.join(name)) {
            for (name, header, body) in files(&folder, markdown::is) {
                commands.insert(name.clone(), plain_command(&name, &said_in(&header, "description").unwrap_or_default(), &body));
            }
        }
        for folder in [level.join(".claude/skills"), level.join(".agents/skills"), own.join("skill"), own.join("skills")] {
            for file in listed(&folder, markdown::is_skill) {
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
        parts: json!({"agents": agents, "skills": list(skills), "commands": list(commands), "rules": rules, "own": persons}),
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

/// Adds `agent` in the place of one of its name from farther up, whose rules stay.
fn add_agent(agents: &mut Map<String, Value>, is_persons: bool, mut agent: Value) {
    let name = agent["name"].as_str().unwrap_or_default().to_owned();
    let before = agents.remove(&name).unwrap_or_default();
    let new = agent["permissions"].take();
    let mut lists = [before["permissions"].clone(), before["own"].clone()].map(|rules| rules.as_array().cloned().unwrap_or_default());
    lists[usize::from(is_persons)].extend(new.as_array().cloned().unwrap_or_default());
    let [permissions, own] = lists;
    agent["permissions"] = permissions.into();
    if !own.is_empty() {
        agent["own"] = own.into();
    }
    agents.insert(name, agent);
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

/// All that settings or an agent there forbid: by their rules, and as a tool that's off.
fn all_forbidden(settings: &Value) -> Vec<Value> {
    let off = fields(&settings["tools"]).filter(|(_, on)| *on == false).map(|(tool, _)| json!({"action": tool, "resource": "*", "effect": "deny"}));
    off.chain(forbids(&settings["permission"])).chain(forbids(&settings["permissions"])).collect()
}

/// The same of an agent's header. None where its rules are written in another way than on lines of
/// their own.
fn forbidden_in(header: &Header) -> Option<Vec<Value>> {
    let mut settings = json!({});
    for (name, value) in header.iter().filter(|(name, _)| ["permission", "permissions", "tools"].contains(&name.as_str())) {
        settings[name] = markdown::tree(value)?;
    }
    Some(all_forbidden(&settings))
}

/// The rules that forbid something or have it asked about: `{"bash": {"rm *": "deny"}}`,
/// `{"read": "ask"}`, or a list of `{action, resource, effect}`.
fn forbids(rules: &Value) -> Vec<Value> {
    let strict = |effect: &Value| effect == "deny" || effect == "ask";
    if let Some(rules) = rules.as_array() {
        return rules.iter().filter(|rule| strict(&rule["effect"]) && rule["action"].is_string())
            .map(|rule| json!({"action": rule["action"], "resource": rule["resource"].as_str().unwrap_or("*"), "effect": rule["effect"]})).collect();
    }
    if strict(rules) {
        return vec![json!({"action": "*", "resource": "*", "effect": rules})];
    }
    let rule = |action: &str, resource: &str, effect: &Value| strict(effect).then(|| json!({"action": action, "resource": resource, "effect": effect}));
    fields(rules).flat_map(|(action, value)| match value {
        Value::Object(resources) => resources.iter().filter_map(|(resource, effect)| rule(action, resource, effect)).collect::<Vec<_>>(),
        effect => rule(action, "*", effect).into_iter().collect(),
    }).collect()
}
