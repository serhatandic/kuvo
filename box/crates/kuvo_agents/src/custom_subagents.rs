//! The setup's subagents, expressed in each
//! coding agent's native configuration. A settings model belongs to its own
//! maker, never to a different maker's account.

use crate::{
    accounts::{AgentKind, Provider},
    permissions::{ConfigLocation, Effect, Rule},
};
use kuvo_protocol::settings_pages::models::SUBAGENT_LEVEL;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    #[serde(rename = "providerID")]
    provider: String,
    #[serde(alias = "modelID")]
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
    /// How hard that model thinks, where somebody picked it.
    level: Option<String>,
    opencode: Value,
}

#[derive(Clone)]
pub struct Source {
    home: PathBuf,
    location: ConfigLocation,
}

impl Source {
    pub fn new(home: PathBuf, location: ConfigLocation) -> Self {
        Self { home, location }
    }

    pub async fn read(&self) -> io::Result<Subagents> {
        let source = self.clone();
        let setting = tokio::task::spawn_blocking(move || source.settings()).await??;
        let model = Model::parse(&setting["subagent_model"]);
        let level = SUBAGENT_LEVEL.picked(&setting).map(str::to_owned);
        let rows = setting["agents"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, entry)| {
                let mut fields = entry.as_object()?.clone();
                fields.insert("id".into(), name.clone().into());
                Some(Value::Object(fields))
            });
        let agents = rows
            .into_iter()
            .filter_map(|row| {
                let name = row["id"].as_str()?;
                if kuvo_store::subagents::reserved(name)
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
                let own = Model::parse(&row["model"]);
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
        let opencode = opencode_layer(&setting, self.opencode_providers().as_ref());
        Ok(Subagents {
            agents,
            model,
            level,
            opencode,
        })
    }

    /// The providers whose models OpenCode last listed on this computer (`run/engine/catalog.json`, the
    /// engine's). None: it hasn't yet.
    pub(crate) fn opencode_providers(&self) -> Option<BTreeSet<String>> {
        let kept: Value = serde_json::from_slice(&fs::read(self.home.join("run/engine/catalog.json")).ok()?).ok()?;
        Some(kept["raw"]["models"].as_array()?.iter().filter_map(|model| model["providerID"].as_str()).map(str::to_owned).collect())
    }

    pub(crate) fn settings(&self) -> io::Result<Value> {
        let mut settings = kuvo_store::settings::load(
            &self.home,
            matches!(self.location, ConfigLocation::Desktop),
        )?
        .unwrap_or_default();
        let agents = kuvo_store::subagents::initialize(
            &self.home,
            matches!(self.location, ConfigLocation::Desktop),
            None,
        )?;
        settings.insert("agents".into(), Value::Object(agents));
        Ok(Value::Object(settings))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Subagents {
    /// The same role rules used by an agent's native permission asks.
    pub(crate) fn rules_for(&self, role: &str) -> Option<Vec<Rule>> {
        self.agents.iter().find(|agent| agent.name == role).map(|agent| agent.rules.clone())
    }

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
            effort: native(self.model.as_ref(), AgentKind::Claude).and(self.level.clone()),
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
                    json!({"description":agent.description,"prompt":told(agent),"model":model}),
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
            let mut lines = format!("developer_instructions = {}\n", quoted(&told(agent)));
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
            if let Some(level) = &self.level {
                config.insert("agents.default_subagent_reasoning_effort".into(), json!(level));
            }
        }
        Ok(config)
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
            files.insert(format!("{name}.md"), front_matter(front, &told(agent)));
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

/// What an agent that takes no rules for one role is told, for a role that may change nothing: it
/// can't be held to it.
pub(crate) const READS: &str = "You only read: change, create and delete no file, and run no command that does.";

/// `agent`'s prompt for an agent that can only be told what the role may do.
fn told(agent: &Definition) -> String {
    if wholly(&agent.rules, "edit") { format!("{}\n\n{READS}", prompt(agent)) } else { prompt(agent).to_owned() }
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

pub(crate) fn quoted(text: &str) -> String {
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

pub(crate) fn set_folder(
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
            // Setting the cache marker modification time requires SystemTime.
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
/// Native providers are not API models that it can call. A subagent whose model's provider isn't set up on
/// this computer (`providers`) runs on its session's model: the choice is one for every computer.
pub fn opencode_layer(settings: &Value, providers: Option<&BTreeSet<String>>) -> Value {
    let model = |value: &Value| {
        let parsed = Model::parse(value)?;
        (Provider::of_model(&parsed.provider)?.kind == AgentKind::OpenCode
            && parsed.provider != AgentKind::OpenCode.provider()
            && !parsed.id.is_empty()
            && parsed.id != "default"
            && providers.is_none_or(|providers| providers.contains(&parsed.provider)))
            .then(|| format!("{}/{}", parsed.provider, parsed.id))
    };
    let default = model(&settings["subagent_model"]).map(|model| match SUBAGENT_LEVEL.picked(settings) {
        Some(level) => format!("{model}#{level}"),
        None => model,
    });
    let mut agents: Map<String, Value> = settings["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, entry)| !kuvo_store::subagents::reserved(name) && entry.is_object())
        .map(|(name, entry)| (name.clone(), entry.clone()))
        .collect();
    if let Some(default) = &default {
        for name in ["general", "explore"] {
            agents.insert(name.into(), json!({"model":default}));
        }
    }
    for (name, entry) in &mut agents {
        if kuvo_store::subagents::reserved(name) {
            continue;
        }
        let model = model(&entry["model"]).or_else(|| default.clone());
        let fields = entry.as_object_mut().expect("object checked above");
        fields.shift_remove("model");
        fields.shift_remove("migrationNeedsPermissionsReview");
        if !entry_disabled(fields)
            && let Some(model) = model
        {
            fields.insert("model".into(), json!(model));
        }
    }
    if agents.is_empty() {
        json!({})
    } else {
        json!({"agents": agents})
    }
}

fn entry_disabled(entry: &Map<String, Value>) -> bool {
    entry.get("disabled") == Some(&Value::Bool(true))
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
    fn the_level_picked_for_subagents_goes_with_their_model_to_its_own_agent() {
        let home = tempfile::tempdir().unwrap();
        let on = |provider: &str| Subagents { model: Some(Model { provider: provider.into(), id: "one".into() }), level: Some("high".into()), ..Subagents::default() };
        let effort = |subagents: &Subagents| (subagents.claude().effort, subagents.codex(home.path()).unwrap().get("agents.default_subagent_reasoning_effort").cloned());
        assert_eq!(effort(&on("claude-code@work")), (Some("high".into()), None));
        assert_eq!(effort(&on("codex-cli")), (None, Some(json!("high"))));
        assert_eq!(effort(&on("openai")), (None, None));
    }

    /// One that only reads is held to it where an agent takes its rules, and told so elsewhere.
    #[test]
    fn one_that_only_reads_is_held_to_it_or_told() {
        let home = tempfile::tempdir().unwrap();
        let subagents = Subagents { agents: vec![agent("reviewer", kuvo_protocol::settings_pages::agents::read_only()), agent("writer", json!([]))], ..Subagents::default() };
        let claude = subagents.claude();
        assert_eq!(claude.agents["reviewer"]["disallowedTools"], json!(["Edit", "MultiEdit", "Write", "NotebookEdit"]));
        assert_eq!(claude.agents["reviewer"]["prompt"], "You are reviewer.");
        assert_eq!(claude.rules["reviewer"], subagents.agents[0].rules, "its commands are asked of Kuvo");
        let cursor = subagents.cursor();
        let codex = subagents.codex(home.path()).unwrap();
        let codex = |role: &str| fs::read_to_string(codex[&format!("agents.{role}.config_file")].as_str().unwrap()).unwrap();
        let account = home.path().join("account");
        fs::create_dir_all(&account).unwrap();
        subagents.antigravity(&account).unwrap();
        let antigravity = |role: &str| fs::read_to_string(account.join("config/agents").join(format!("{role}.md"))).unwrap();
        for (told, says) in [
            (cursor["reviewer"]["prompt"].as_str().unwrap().to_owned(), true), (cursor["writer"]["prompt"].as_str().unwrap().to_owned(), false),
            (codex("reviewer"), true), (codex("writer"), false), (antigravity("reviewer"), true), (antigravity("writer"), false),
        ] {
            assert_eq!(told.contains(READS), says, "{told}");
        }
        // The commands that show what changed stay, so its shell does too.
        assert!(!codex("reviewer").contains("shell_tool"));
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
    fn opencode_projects_custom_roles_and_only_its_own_models() {
        let settings = json!({"subagent_model":"openai/gpt-5","agents":{
            "reviewer":{"mode":"subagent","model":{"providerID":"x","id":"y"},"system":"Review"},
            "disabled":{"mode":"subagent","disabled":true},
            "native":{"mode":"subagent","model":"codex-cli/gpt-5"},
            "plan":{"mode":"primary"}
        }});
        assert_eq!(
            opencode_layer(&settings, None),
            json!({"agents":{
                "reviewer":{"mode":"subagent","model":"x/y","system":"Review"},
                "disabled":{"mode":"subagent","disabled":true},
                "native":{"mode":"subagent","model":"openai/gpt-5"},
                "general":{"model":"openai/gpt-5"},
                "explore":{"model":"openai/gpt-5"}
            }})
        );
        assert_eq!(
            opencode_layer(&json!({"subagent_model":"codex-cli@work/gpt-5"}), None),
            json!({})
        );
        assert_eq!(
            opencode_layer(&json!({"subagent_model":"gpt-5"}), None),
            json!({})
        );
        // How hard it thinks, on that model alone.
        let level = |level: &str| opencode_layer(&json!({"subagent_model":"openai/gpt-5","subagent_thinking":level}), None)["agents"]["general"]["model"].clone();
        assert_eq!((level("openai/gpt-5#high"), level("openai/gpt-4#high")), (json!("openai/gpt-5#high"), json!("openai/gpt-5")));
        // Chosen for every computer, and this one hasn't got either's provider.
        assert_eq!(
            opencode_layer(&settings, Some(&BTreeSet::from(["mistral".to_owned()])))["agents"],
            json!({
                "reviewer":{"mode":"subagent","system":"Review"},
                "disabled":{"mode":"subagent","disabled":true},
                "native":{"mode":"subagent"}
            })
        );
    }
}
