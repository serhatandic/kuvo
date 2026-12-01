//! The subagents from a project's effective settings, expressed in each
//! coding agent's native configuration. A settings model belongs to its own
//! maker, never to a different maker's account.

use crate::{
    accounts::{AgentKind, Provider},
    permissions::{ConfigLocation, Effect, Rule},
    tool_relay::EngineApi,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const BUILT_IN: &[&str] = &[
    "build",
    "plan",
    "general",
    "explore",
    "compaction",
    "title",
    "summary",
];

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    id: String,
}

impl Model {
    fn parse(value: &Value) -> Option<Self> {
        if let Some(text) = value.as_str() {
            let (provider, id) = text.split_once('/')?;
            if provider.is_empty() || id.is_empty() {
                return None;
            }
            return Some(Self {
                provider: provider.into(),
                id: id.into(),
            });
        }
        serde_json::from_value(value.clone()).ok()
    }
}

#[derive(Clone, Debug)]
struct Definition {
    name: String,
    description: String,
    prompt: String,
    model: Option<Model>,
    rules: Vec<Rule>,
}

#[derive(Clone, Debug, Default)]
pub struct Subagents {
    agents: Vec<Definition>,
    model: Option<Model>,
    opencode: Value,
}

#[derive(Clone)]
pub struct Source {
    home: PathBuf,
    location: ConfigLocation,
    engine: Arc<dyn EngineApi>,
    last: Arc<Mutex<HashMap<PathBuf, Vec<Value>>>>,
}

impl Source {
    pub fn new(home: PathBuf, location: ConfigLocation, engine: Arc<dyn EngineApi>) -> Self {
        Self {
            home,
            location,
            engine,
            last: Arc::default(),
        }
    }

    pub async fn for_directory(&self, directory: &Path) -> Subagents {
        let source = self.clone();
        let folder = directory.to_owned();
        let Some((setting, from_files)) =
            tokio::task::spawn_blocking(move || source.settings(&folder))
                .await
                .ok()
                .flatten()
        else {
            return Subagents::default();
        };
        let model = Model::parse(&setting["subagent_model"]);
        // OpenCode may know more about its own Markdown roles while running.
        // Only those file names are candidates; a stale server cannot restore
        // a deleted Kuvo definition, or replace a freshly edited one.
        let mut rows = if from_files.is_empty() {
            Vec::new()
        } else {
            let path = format!(
                "/api/agent?location%5Bdirectory%5D={}",
                percent_encoding::utf8_percent_encode(
                    &directory.to_string_lossy(),
                    percent_encoding::NON_ALPHANUMERIC
                )
            );
            let listed = self
                .engine
                .call(http::Method::GET, &path, None, Duration::from_secs(10))
                .await
                .ok()
                .and_then(|answer| {
                    answer
                        .as_array()
                        .cloned()
                        .or_else(|| answer["data"].as_array().cloned())
                });
            let mut last = self.last.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(listed) = listed {
                last.insert(directory.to_owned(), listed);
            }
            last.get(directory)
                .into_iter()
                .flatten()
                .filter(|row| {
                    row["id"]
                        .as_str()
                        .is_some_and(|name| from_files.contains(name))
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        if let Some(configured) = setting["agents"].as_object() {
            for (name, entry) in configured {
                if let Some(fields) = entry.as_object() {
                    let mut fields = fields.clone();
                    fields.insert("id".into(), name.clone().into());
                    if let Some(listed) = rows.iter_mut().find(|row| row["id"] == name.as_str()) {
                        *listed = Value::Object(fields);
                    } else {
                        rows.push(Value::Object(fields));
                    }
                }
            }
        }
        let agents = rows
            .into_iter()
            .filter_map(|row| {
                let name = row["id"].as_str()?;
                if BUILT_IN.contains(&name)
                    || row["hidden"] == true
                    || row["disabled"] == true
                    || !matches!(row["mode"].as_str(), Some("subagent" | "all"))
                {
                    return None;
                }
                let description = row["description"]
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .unwrap_or(name)
                    .to_owned();
                let prompt = row["system"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let configured = setting["agents"].get(name);
                let given = configured.is_none_or(|value| value.get("model").is_some());
                let own = given.then(|| Model::parse(&row["model"])).flatten();
                let rules = row["permissions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|rule| serde_json::from_value(rule.clone()).ok())
                    .collect();
                Some(Definition {
                    name: name.into(),
                    description,
                    prompt,
                    model: own.or_else(|| model.clone()),
                    rules,
                })
            })
            .collect();
        let opencode = opencode_layer(&setting);
        Subagents {
            agents,
            model,
            opencode,
        }
    }

    fn settings(&self, directory: &Path) -> Option<(Value, BTreeSet<String>)> {
        let mut settings = kuvo_store::settings::load(
            &self.home,
            matches!(self.location, ConfigLocation::Desktop),
        )
        .ok()?
        .unwrap_or_default();
        let layers = crate::permissions::turn::project_layers(directory);
        let mut folders = BTreeSet::from([self.home.join("config/opencode")]);
        for file in layers {
            if let Some(folder) = file.parent() {
                folders.insert(folder.to_owned());
            }
            let Some(bytes) = kuvo_store::files::read(&file).ok()? else {
                continue;
            };
            let layer = crate::permissions::settings_object(&bytes).ok()?;
            if let Some(agents) = layer["agents"].as_object() {
                let entry = settings.entry("agents").or_insert_with(|| json!({}));
                let configured = entry.as_object_mut()?;
                for (name, agent) in agents {
                    let entry = configured.entry(name.clone()).or_insert_with(|| json!({}));
                    if let (Some(old), Some(new)) = (entry.as_object_mut(), agent.as_object()) {
                        old.extend(new.clone());
                    }
                }
            }
            if let Some(model) = layer.get("subagent_model") {
                settings.insert("subagent_model".into(), model.clone());
            }
        }
        let mut markdown = BTreeSet::new();
        for folder in folders {
            for name in ["agent", "agents"] {
                for entry in fs::read_dir(folder.join(name))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext == "md")
                        && let Some(name) = path.file_stem().and_then(|name| name.to_str())
                    {
                        markdown.insert(name.to_owned());
                    }
                }
            }
        }
        Some((Value::Object(settings), markdown))
    }
}

fn native(model: Option<&Model>, kind: AgentKind) -> Option<&str> {
    let model = model?;
    if model.id.is_empty()
        || model.id == "default"
        || Provider::of_model(&model.provider)?.kind != kind
    {
        return None;
    }
    Some(&model.id)
}

fn wholly(rules: &[Rule], action: &str) -> bool {
    rules
        .iter()
        .rev()
        .find(|rule| crate::permissions::matches_glob(&rule.action, action))
        .is_some_and(|rule| rule.resource == "*" && rule.effect == Effect::Deny)
}

fn disallowed(rules: &[Rule]) -> Vec<&'static str> {
    const TOOLS: &[(&str, &[&str])] = &[
        ("edit", &["Edit", "MultiEdit", "Write", "NotebookEdit"]),
        ("shell", &["Bash"]),
        ("read", &["Read", "Glob", "Grep", "LS"]),
        ("webfetch", &["WebFetch"]),
        ("websearch", &["WebSearch"]),
        ("subagent", &["Agent", "Task"]),
    ];
    TOOLS
        .iter()
        .filter(|(action, _)| wholly(rules, action))
        .flat_map(|(_, tools)| tools.iter().copied())
        .collect()
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClaudeSettings {
    #[serde(skip)]
    pub rules: BTreeMap<String, Vec<Rule>>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub agents: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Subagents {
    pub fn opencode(&self) -> Value {
        if self.opencode.is_object() {
            self.opencode.clone()
        } else {
            json!({})
        }
    }

    pub fn claude(&self) -> ClaudeSettings {
        let agents = self
            .agents
            .iter()
            .filter(|agent| !agent.name.contains(':'))
            .map(|agent| {
                let mut settings =
                    json!({"description": agent.description, "prompt": prompt(agent)});
                if let Some(model) = native(agent.model.as_ref(), AgentKind::Claude) {
                    settings["model"] = json!(model);
                }
                let tools = disallowed(&agent.rules);
                if !tools.is_empty() {
                    settings["disallowedTools"] = json!(tools);
                }
                (agent.name.clone(), settings)
            })
            .collect();
        ClaudeSettings {
            agents,
            rules: self
                .agents
                .iter()
                .map(|agent| (agent.name.clone(), agent.rules.clone()))
                .collect(),
            model: native(self.model.as_ref(), AgentKind::Claude).map(str::to_owned),
        }
    }

    pub fn cursor(&self) -> Map<String, Value> {
        self.agents
            .iter()
            .map(|agent| {
                let model = native(agent.model.as_ref(), AgentKind::Cursor)
                    .map_or_else(|| json!("inherit"), |model| json!({"id":model}));
                (
                    agent.name.clone(),
                    json!({"description":agent.description,"prompt":prompt(agent),"model":model}),
                )
            })
            .collect()
    }

    pub fn codex(&self, home: &Path) -> io::Result<Map<String, Value>> {
        const RESERVED: &[&str] = &[
            "enabled",
            "max_threads",
            "max_concurrent_threads_per_session",
            "max_depth",
            "default_subagent_model",
            "default_subagent_reasoning_effort",
            "interrupt_message",
            "job_max_runtime_seconds",
        ];
        let mut files = BTreeMap::new();
        let mut roles = Vec::new();
        for (agent, name) in named(&self.agents, '_') {
            let role = if RESERVED.contains(&name.as_str()) {
                format!("{name}_agent")
            } else {
                name
            };
            let mut lines = format!("developer_instructions = {}\n", quoted(prompt(agent)));
            if let Some(model) = native(agent.model.as_ref(), AgentKind::Codex) {
                lines.push_str(&format!("model = {}\n", quoted(model)));
            }
            if wholly(&agent.rules, "shell") {
                lines.push_str("\n[features]\nshell_tool = false\n");
            }
            let file = format!("{role}.toml");
            files.insert(PathBuf::from(&file), lines);
            roles.push((role, file, &agent.description));
        }
        let mut config = Map::new();
        if let Some(folder) = set_folder(home, "codex", files)? {
            for (role, file, description) in roles {
                config.insert(format!("agents.{role}.description"), json!(description));
                config.insert(
                    format!("agents.{role}.config_file"),
                    json!(folder.join(file)),
                );
            }
        }
        if let Some(model) = native(self.model.as_ref(), AgentKind::Codex) {
            config.insert("agents.default_subagent_model".into(), json!(model));
        }
        Ok(config)
    }

    pub fn grok(&self, home: &Path) -> io::Result<Option<PathBuf>> {
        let mut files = BTreeMap::new();
        for (agent, name) in named(&self.agents, '-') {
            let mut front = vec![
                ("name", json!(agent.name)),
                ("description", json!(agent.description)),
            ];
            if let Some(model) = native(agent.model.as_ref(), AgentKind::Grok) {
                front.push(("model", json!(model)));
            }
            files.insert(
                PathBuf::from("agents").join(format!("{name}.md")),
                front_matter(front, &agent.prompt),
            );
        }
        if !files.is_empty() {
            files.insert(PathBuf::from(".claude-plugin/plugin.json"), serde_json::to_string_pretty(&json!({"name":"kuvo","description":"The subagents in Kuvo Code's Settings › Agents.","version":"1.0.0"}))? + "\n");
        }
        set_folder(home, "grok", files)
    }

    pub fn antigravity(&self, account: &Path) -> io::Result<BTreeMap<String, String>> {
        let mut files = BTreeMap::new();
        for (agent, name) in named(&self.agents, '-') {
            let mut front = vec![
                ("name", json!(agent.name)),
                ("description", json!(agent.description)),
                ("subagent", json!(true)),
                ("mainAgent", json!(false)),
            ];
            if let Some(tier) = tier(agent.model.as_ref()) {
                front.push(("model", json!(tier)));
            }
            files.insert(format!("{name}.md"), front_matter(front, &agent.prompt));
        }
        let config = account.join("config");
        let folder = config.join("agents");
        if config
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(io::Error::other(
                "The agent's settings folder isn't its own.",
            ));
        }
        fs::create_dir_all(&config)?;
        if folder
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(io::Error::other(
                "The agent's settings folder isn't its own.",
            ));
        }
        fs::create_dir_all(&folder)?;
        if config.symlink_metadata()?.file_type().is_symlink()
            || folder.symlink_metadata()?.file_type().is_symlink()
            || folder.canonicalize()? != account.canonicalize()?.join("config/agents")
        {
            return Err(io::Error::other(
                "The agent's settings folder isn't its own.",
            ));
        }
        let record = folder.join(".kuvo-code");
        let before: BTreeMap<String, String> = record
            .symlink_metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .and_then(|_| fs::read(&record).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let stamps: BTreeMap<_, _> = files
            .iter()
            .map(|(name, text)| {
                (
                    name.clone(),
                    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_owned(),
                )
            })
            .collect();
        if stamps != before {
            for name in before
                .keys()
                .filter(|name| owned_name(name) && !stamps.contains_key(*name))
            {
                match fs::remove_file(folder.join(name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            for (name, text) in files {
                kuvo_store::files::write_atomic(&folder.join(name), text.as_bytes())?;
            }
            kuvo_store::files::write_atomic(&record, &serde_json::to_vec(&stamps)?)?;
        }
        Ok(stamps)
    }
}

fn prompt(agent: &Definition) -> &str {
    if agent.prompt.is_empty() {
        &agent.description
    } else {
        &agent.prompt
    }
}

fn tier(model: Option<&Model>) -> Option<&'static str> {
    let model = native(model, AgentKind::Antigravity)?.to_lowercase();
    if model.contains("flash") {
        Some("flash")
    } else if model
        .split(|c: char| !c.is_alphanumeric())
        .any(|piece| piece == "pro")
        || model.contains("-pro")
    {
        Some("pro")
    } else {
        None
    }
}

fn named(agents: &[Definition], separator: char) -> Vec<(&Definition, String)> {
    let mut taken = BTreeSet::new();
    agents
        .iter()
        .map(|agent| {
            let mut slug = String::new();
            let mut replaced = false;
            for c in agent.name.to_lowercase().chars() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' && separator == '-' {
                    slug.push(c);
                    replaced = false;
                } else if !replaced {
                    slug.push(separator);
                    replaced = true;
                }
            }
            let slug = slug.trim_matches(['-', '_']);
            let root = if slug.is_empty() { "agent" } else { slug };
            let mut unique = root.to_owned();
            let mut suffix = 2;
            while !taken.insert(unique.clone()) {
                unique = format!("{root}{separator}{suffix}");
                suffix += 1;
            }
            (agent, unique)
        })
        .collect()
}

fn quoted(text: &str) -> String {
    json!(text).to_string().replace('\u{7f}', "\\u007f")
}

fn front_matter(fields: Vec<(&str, Value)>, body: &str) -> String {
    let mut out = "---\n".to_owned();
    for (key, value) in fields {
        out.push_str(&format!("{key}: {value}\n"));
    }
    out.push_str("---\n\n");
    out.push_str(body);
    out.push('\n');
    out
}

fn owned_name(name: &str) -> bool {
    name.strip_suffix(".md").is_some_and(|slug| {
        !slug.is_empty()
            && slug.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    })
}

fn set_folder(
    home: &Path,
    kind: &str,
    files: BTreeMap<PathBuf, String>,
) -> io::Result<Option<PathBuf>> {
    if files.is_empty() {
        return Ok(None);
    }
    let root = home.join("agents/subagents");
    fs::create_dir_all(&root)?;
    let mut hash = Sha256::new();
    for (name, text) in &files {
        let name = name.to_string_lossy();
        for bytes in [name.as_bytes(), text.as_bytes()] {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
    }
    let set = hex::encode(hash.finalize());
    let folder = root.join(format!("{kind}-{}", &set[..24]));
    if folder.join(".complete").is_file() {
        if let Ok(file) = fs::File::open(folder.join(".complete")) {
            let _ = file.set_modified(SystemTime::now());
        }
        return Ok(Some(folder));
    }
    // Keep immutable sets for running processes. Only completed old sets in
    // this owned folder are eligible for cleanup.
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir())
                && path
                    .join(".complete")
                    .metadata()
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(86400))
            {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
    let staging = tempfile::tempdir_in(&root)?;
    for (name, text) in files {
        let path = staging.path().join(name);
        fs::create_dir_all(path.parent().expect("set folder"))?;
        kuvo_store::files::write_new(&path, text.as_bytes())?;
    }
    kuvo_store::files::write_new(&staging.path().join(".complete"), b"")?;
    match fs::rename(staging.path(), &folder) {
        Ok(()) => {}
        Err(_error) if folder.join(".complete").is_file() => {}
        Err(error) => return Err(error),
    }
    Ok(Some(folder))
}

/// OpenCode reads these settings for its built-in and custom subagents.
/// Native providers are not API models that it can call.
pub fn opencode_layer(settings: &Value) -> Value {
    let Some(model) = settings["subagent_model"].as_str() else {
        return json!({});
    };
    let Some(parsed) = Model::parse(&json!(model)) else {
        return json!({});
    };
    if [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Cursor,
        AgentKind::Grok,
        AgentKind::Antigravity,
    ]
    .iter()
    .any(|kind| parsed.provider.split('@').next() == Some(kind.provider()))
    {
        return json!({});
    }
    let entries = settings["agents"].as_object();
    let mut agents = Map::new();
    for name in ["general", "explore"].into_iter().chain(
        entries
            .into_iter()
            .flatten()
            .filter(|(name, entry)| {
                !BUILT_IN.contains(&name.as_str())
                    && matches!(entry["mode"].as_str(), Some("subagent" | "all"))
            })
            .map(|(name, _)| name.as_str()),
    ) {
        let entry = entries.and_then(|entries| entries.get(name));
        if entry.is_none_or(|entry| entry.get("model").is_none() && entry["disabled"] != true) {
            agents.insert(name.into(), json!({"model":model}));
        }
    }
    if agents.is_empty() {
        json!({})
    } else {
        json!({"agents":agents})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, rules: Value) -> Definition {
        Definition {
            name: name.into(),
            description: format!("{name}'s words"),
            prompt: format!("You are {name}."),
            model: None,
            rules: serde_json::from_value(rules).unwrap(),
        }
    }

    #[test]
    fn only_entirely_disallowed_tools_are_removed() {
        let make = |rules| agent("review", rules);
        let denied = make(
            json!([{"action":"*","resource":"*","effect":"allow"},{"action":"edit","resource":"*","effect":"deny"}]),
        );
        assert_eq!(
            disallowed(&denied.rules),
            ["Edit", "MultiEdit", "Write", "NotebookEdit"]
        );
        let except = make(
            json!([{"action":"edit","resource":"*","effect":"deny"},{"action":"edit","resource":"docs/*","effect":"allow"}]),
        );
        assert!(disallowed(&except.rules).is_empty());
        assert!(
            disallowed(&make(json!([{"action":"shell","resource":"*","effect":"ask"}])).rules)
                .is_empty()
        );
        assert!(
            disallowed(&make(json!([{"action":"*","resource":"*","effect":"deny"}])).rules)
                .contains(&"Bash")
        );
    }

    #[test]
    fn models_belong_to_their_makers() {
        let model = |name| Model::parse(&json!(name)).unwrap();
        assert_eq!(
            native(
                Some(&model("claude-code@5348f21e/haiku")),
                AgentKind::Claude
            ),
            Some("haiku")
        );
        for name in [
            "anthropic/claude-sonnet-4-5",
            "github-copilot/claude-sonnet-4.5",
            "claude-code/default",
        ] {
            assert_eq!(native(Some(&model(name)), AgentKind::Claude), None);
        }
        assert_eq!(
            native(Some(&model("openai/gpt-4.1")), AgentKind::Codex),
            None
        );
        assert_eq!(
            native(Some(&model("codex-cli/gpt-5")), AgentKind::Codex),
            Some("gpt-5")
        );
        assert_eq!(
            native(Some(&model("openai/gpt-5")), AgentKind::Cursor),
            None
        );
        assert_eq!(tier(Some(&model("antigravity/gemini-3-pro"))), Some("pro"));
        assert_eq!(
            tier(Some(&model("antigravity/gemini-3-flash"))),
            Some("flash")
        );
        assert_eq!(tier(Some(&model("openai/gpt-5"))), None);
    }

    #[test]
    fn codex_roles_have_distinct_native_files_and_no_shell_when_denied() {
        let home = tempfile::tempdir().unwrap();
        let subagents = Subagents {
            agents: vec![
                agent(
                    "Bug Hunter",
                    json!([{"action":"shell","resource":"*","effect":"deny"}]),
                ),
                agent("bug-hunter", json!([])),
                agent("enabled", json!([])),
            ],
            model: None,
            ..Subagents::default()
        };
        let config = subagents.codex(home.path()).unwrap();
        for role in ["bug_hunter", "bug_hunter_2", "enabled_agent"] {
            assert!(config.contains_key(&format!("agents.{role}.description")));
        }
        let read = |role| {
            fs::read_to_string(
                config[&format!("agents.{role}.config_file")]
                    .as_str()
                    .unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            read("bug_hunter"),
            concat!(
                "developer_instructions = \"You are Bug Hunter.\"\n",
                "\n[features]\nshell_tool = false\n"
            )
        );
        assert!(!read("bug_hunter_2").contains("shell_tool"));
        assert_eq!(subagents.codex(home.path()).unwrap(), config);
    }

    #[test]
    fn opencode_models_dont_override_explicit_or_disabled_agents() {
        assert_eq!(
            opencode_layer(
                &json!({"subagent_model":"openai/gpt-5","agents":{"explore":{"model":"x/y"},"general":{"disabled":true}}})
            ),
            json!({})
        );
        assert_eq!(
            opencode_layer(&json!({"subagent_model":"codex-cli@work/gpt-5"})),
            json!({})
        );
        assert_eq!(
            opencode_layer(&json!({"subagent_model":"gpt-5"})),
            json!({})
        );
        assert_eq!(
            opencode_layer(
                &json!({"subagent_model":"openai/gpt-5","agents":{"plan":{"mode":"subagent"}}})
            ),
            json!({"agents":{"general":{"model":"openai/gpt-5"},"explore":{"model":"openai/gpt-5"}}})
        );
    }
}
