//! How Claude Code starts in a project that's held: without the project's own settings (it has no
//! switch for its programs alone), and with everything harmless of them handed back: instructions,
//! rules, skills, commands and agents, and what the project forbids. Its skills and commands come as
//! a plugin of Kuvo's, `project`, without what runs by itself.
//!
//! A project that isn't held starts as always. Where only an uncommitted file's rules have no yes,
//! that one file is left out, and the rest of it handed back.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use kuvo_store::home::Home;

use super::{Kind, State, View, canonical, claude::LOCAL, markdown, text, walk};
use crate::accounts::AgentKind;

/// What of a skill's own files is copied at most.
const LARGEST_SKILLS: u64 = 64 << 20;
/// How much of an instructions file is handed over.
const LONGEST_INSTRUCTIONS: usize = 40_000;
/// Where a folder's instructions are.
const CLAUDE_MD: &[&str] = &["CLAUDE.md", ".claude/CLAUDE.md"];
/// Settings that start nothing and say only how the agent works.
const HARMLESS: &[&str] = &["attribution", "includeCoAuthoredBy", "respectGitignore", "skillOverrides", "language"];

/// What Claude Code is started with beyond the usual; nothing for a project that isn't held.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClaudeStart {
    /// Tells one from another, also of a process taken up again; none for the usual.
    pub key: Option<String>,
    /// Which of its settings files it reads (`--setting-sources`).
    pub sources: Option<&'static str>,
    /// The conversation's folder, for its instructions and rules to be read all the same.
    pub folder: Option<PathBuf>,
    pub plugin: Option<PathBuf>,
    pub agents: Map<String, Value>,
    pub settings: Map<String, Value>,
    /// Instructions it wouldn't find now.
    pub instructions: String,
}

impl PartialEq for ClaudeStart {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for ClaudeStart {}

pub(crate) async fn at_turn(home: &Home, folder: &Path) -> io::Result<ClaudeStart> {
    let view = super::view_now(home, folder).await?;
    let (home, folder) = (home.clone(), folder.to_owned());
    tokio::task::spawn_blocking(move || claude_start(&home, &folder, &view)).await?
}

pub(crate) fn claude_start(home: &Home, folder: &Path, view: &View) -> io::Result<ClaudeStart> {
    let mut start = if view.holds(AgentKind::Claude) {
        held(home, view)?
    } else if view.leaves_rules_out() {
        without_rules(view)
    } else {
        return Ok(ClaudeStart::default());
    };
    let mut parts = vec![start.sources.unwrap_or_default().to_owned(), folder.to_string_lossy().into_owned(), start.instructions.clone()];
    parts.extend(start.folder.iter().chain(&start.plugin).map(|path| path.to_string_lossy().into_owned()));
    parts.extend([canonical(&json!(start.agents)), canonical(&json!(start.settings))]);
    start.key = Some(hex::encode(Sha256::digest(json!(parts).to_string())));
    Ok(start)
}

/// The project's folders from its top down, then its main checkout where it's a worktree.
fn places(view: &View) -> (Vec<PathBuf>, Option<PathBuf>) {
    (view.found.levels.clone(), view.found.levels.first().and_then(|top| super::main_checkout(top)))
}

fn held(home: &Home, view: &View) -> io::Result<ClaudeStart> {
    let (levels, main) = places(view);
    let mut start = ClaudeStart { sources: Some("user"), ..ClaudeStart::default() };
    for level in &levels {
        for name in ["settings.json", LOCAL] {
            if let Some(settings) = settings(&level.join(".claude").join(name)) {
                hand_back(&mut start.settings, &settings, level, &[]);
            }
        }
    }
    if let Some((main, settings)) = main.as_ref().and_then(|main| Some((main, settings(&main.join(".claude").join(LOCAL))?))) {
        hand_back(&mut start.settings, &settings, main, &[]);
    }
    // (It reads those of a folder it's given, but not of the ones above. Giving it those too would
    // let it read and change more than it may without asking.)
    let mut said = Vec::new();
    if let Some(here) = levels.last() {
        if CLAUDE_MD.iter().chain(&[".claude/rules"]).any(|path| here.join(path).exists()) {
            start.folder = Some(here.clone());
        }
        let mut above: Vec<_> = here.ancestors().skip(1).collect();
        above.reverse();
        for folder in above {
            said.extend(CLAUDE_MD.iter().map(|path| folder.join(path)));
            if levels.iter().any(|level| level == folder) {
                said.extend(listed(&folder.join(".claude/rules"), markdown::is));
            }
        }
        // (The person's own, which it reads whatever it's given.)
        said.retain(|file| super::person().is_none_or(|person| *file != person.join(".claude/CLAUDE.md")));
    }
    said.extend(local_instructions(&levels, main.as_deref()));
    start.instructions = instructions(&said);
    let mut skills: BTreeMap<String, Files> = BTreeMap::new();
    let mut left = LARGEST_SKILLS;
    for level in &levels {
        let folder = level.join(".claude");
        for file in listed(&folder.join("commands"), markdown::is) {
            let name = markdown::name(&file, &folder.join("commands"));
            if let Some(text) = text(&file).ok().flatten().and_then(|text| tamed(&text, &name)) {
                skills.insert(name.replace('/', "-"), Files::from([(PathBuf::from("SKILL.md"), text.into_bytes())]));
            }
        }
        for file in listed(&folder.join("skills"), |file| file.ends_with("SKILL.md")) {
            let name = markdown::name(&file, &folder.join("skills"));
            if let Some(files) = skill(&file, &name, &mut left) {
                skills.insert(name.replace('/', "-"), files);
            }
        }
        for file in listed(&folder.join("agents"), markdown::is) {
            if let Some((name, agent)) = text(&file).ok().flatten().and_then(|text| agent(&text, &markdown::name(&file, &folder.join("agents")))) {
                start.agents.insert(name, agent);
            }
        }
    }
    start.plugin = plugin(home, &skills)?;
    Ok(start)
}

/// Only the uncommitted files are left out, and all of them but the rules without a yes handed back.
fn without_rules(view: &View) -> ClaudeStart {
    let (levels, main) = places(view);
    let allowed: Vec<&str> = view.entries().filter(|(entry, state)| entry.kind == Kind::Rule && !entry.asks && *state == State::Yes).map(|(entry, _)| entry.name.as_str()).collect();
    let mut start = ClaudeStart { sources: Some("user,project"), ..ClaudeStart::default() };
    // (The nearest last: what's said twice counts as it says.)
    for level in main.iter().chain(&levels) {
        let Some(settings) = settings(&level.join(".claude").join(LOCAL)) else { continue };
        for (name, value) in settings.as_object().into_iter().flatten().filter(|(name, _)| *name != "permissions") {
            match (start.settings.get_mut(name), value) {
                (Some(Value::Object(kept)), Value::Object(more)) if name == "hooks" => {
                    for (event, groups) in more {
                        match (kept.get_mut(event), groups) {
                            (Some(Value::Array(kept)), Value::Array(more)) => kept.extend(more.iter().cloned()),
                            _ => drop(kept.insert(event.clone(), groups.clone())),
                        }
                    }
                }
                (Some(Value::Object(kept)), Value::Object(more)) => kept.extend(more.clone()),
                _ => drop(start.settings.insert(name.clone(), value.clone())),
            }
        }
        hand_back(&mut start.settings, &settings, level, &allowed);
    }
    start.instructions = instructions(&local_instructions(&levels, main.as_deref()));
    start
}

fn settings(file: &Path) -> Option<Value> {
    kuvo_store::settings::settings_object(text(file).ok()??.as_bytes()).ok()
}

/// What a settings file forbids or has asked about, the rules of it that count (`allowed`), and what
/// starts nothing.
fn hand_back(into: &mut Map<String, Value>, settings: &Value, level: &Path, allowed: &[&str]) {
    for name in HARMLESS {
        if let Some(value) = settings.get(name) {
            into.insert((*name).to_owned(), value.clone());
        }
    }
    for effect in ["deny", "ask", "allow"] {
        let rules: Vec<Value> = settings["permissions"][effect].as_array().into_iter().flatten().filter_map(Value::as_str)
            .filter(|rule| effect != "allow" || allowed.contains(rule)).map(|rule| json!(rooted(rule, level))).collect();
        if rules.is_empty() {
            continue;
        }
        let permissions = into.entry("permissions").or_insert_with(|| json!({}));
        if let Some(permissions) = permissions.as_object_mut()
            && let Some(kept) = permissions.entry(effect).or_insert_with(|| json!([])).as_array_mut()
        {
            kept.extend(rules);
        }
    }
}

/// A rule for a path from the project's folder on (`Edit(/docs/**)`) with that folder in it: where
/// it's said now, it would be from another one on.
fn rooted(rule: &str, level: &Path) -> String {
    match rule.split_once("(/") {
        Some((tool, path)) if !path.starts_with('/') && tool != "Bash" && tool != "PowerShell" => {
            let level = level.to_string_lossy().replace('\\', "/");
            format!("{tool}(//{}/{path}", level.trim_start_matches('/'))
        }
        _ => rule.to_owned(),
    }
}

fn local_instructions(levels: &[PathBuf], main: Option<&Path>) -> Vec<PathBuf> {
    main.into_iter().chain(levels.iter().map(PathBuf::as_path)).map(|folder| folder.join("CLAUDE.local.md")).collect()
}

fn instructions(files: &[PathBuf]) -> String {
    let said = files.iter().filter_map(|file| {
        let mut said = text(file).ok()??;
        if said.len() > LONGEST_INSTRUCTIONS {
            said.truncate(said.floor_char_boundary(LONGEST_INSTRUCTIONS));
            said.push('…');
        }
        (!said.trim().is_empty()).then(|| format!("Contents of {} (the user's instructions for this folder):\n\n{}", file.display(), said.trim()))
    });
    said.collect::<Vec<_>>().join("\n\n")
}

fn listed(folder: &Path, wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if walk(folder, 0, &mut files).is_err() {
        return Vec::new();
    }
    files.retain(|file| wanted(file));
    files
}

type Files = BTreeMap<PathBuf, Vec<u8>>;

/// A skill's files, with its text tamed.
fn skill(file: &Path, name: &str, left: &mut u64) -> Option<Files> {
    let folder = file.parent()?;
    let mut files = Files::new();
    files.insert("SKILL.md".into(), tamed(&text(file).ok()??, name)?.into_bytes());
    for path in listed(folder, |path| path != file) {
        let within = path.strip_prefix(folder).ok()?.to_owned();
        // (Nothing of a plugin in it, nor what its folder keeps to itself.)
        if within.components().any(|part| part.as_os_str().to_string_lossy().starts_with('.')) || within.ends_with("SKILL.md") {
            continue;
        }
        let size = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?.len();
        *left = left.checked_sub(size)?;
        files.insert(within, fs::read(&path).ok()?);
    }
    Some(files)
}

/// A skill's or command's text without what runs by itself: its hooks, the tools it allows itself,
/// and its commands, which the agent can still run as any other.
fn tamed(file: &str, name: &str) -> Option<String> {
    let parts = markdown::parts(file);
    let header = parts.header.ok()?;
    let mut tamed = String::from("---\n");
    if !header.iter().any(|(field, _)| field == "name") {
        tamed.push_str(&format!("name: {}\n", json!(name.replace('/', ":"))));
    }
    for (field, value) in header.iter().filter(|(field, _)| !matches!(field.as_str(), "hooks" | "allowed-tools" | "mcpServers" | "shell")) {
        tamed.push_str(&format!("{field}: {}\n", value.trim_end()));
    }
    tamed.push_str("---\n");
    tamed.push_str(&parts.text.replace("```!", "```").replace("!`", "`"));
    Some(tamed)
}

/// An agent as Claude Code takes it when it's started, without its hooks and servers.
fn agent(file: &str, name: &str) -> Option<(String, Value)> {
    let parts = markdown::parts(file);
    let header = parts.header.ok()?;
    let field = |name: &str| header.iter().find(|(field, _)| field == name).map(|(_, value)| value.as_str()).filter(|value| !value.trim().is_empty());
    let mut agent = json!({"description": markdown::said(field("description")?), "prompt": parts.text.trim()});
    for name in ["tools", "disallowedTools", "skills"] {
        if let Some(value) = field(name) {
            agent[name] = json!(markdown::list(value));
        }
    }
    if let Some(model) = field("model") {
        agent["model"] = json!(markdown::said(model));
    }
    Some((field("name").map_or_else(|| name.to_owned(), markdown::said), agent))
}

fn plugin(home: &Home, skills: &BTreeMap<String, Files>) -> io::Result<Option<PathBuf>> {
    if skills.is_empty() {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    for (name, files) in skills {
        for (path, bytes) in files {
            for part in [name.as_bytes(), path.to_string_lossy().as_bytes(), bytes] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part);
            }
        }
    }
    hash.update(b"kuvo-project-plugin-1");
    crate::skills::snapshot(home, &hex::encode(hash.finalize()), |folder| {
        for (name, files) in skills {
            for (path, bytes) in files {
                let path = folder.join("skills").join(name).join(path);
                fs::create_dir_all(kuvo_os::files::parent(&path)?)?;
                kuvo_store::files::write_new(&path, bytes)?;
            }
        }
        crate::skills::write_manifest(folder, &json!({"name": "project", "description": "This project's skills and commands.", "version": "1.0.0"}))
    }).map(Some)
}
