//! How Codex starts in a project that's held, and in one that's allowed. Codex takes a project's own
//! settings, servers and rules where it holds the folder for trusted, and by itself notes a folder as
//! that in the person's settings when a thread there may write. So Kuvo says which it is for each
//! thread, whatever is noted: the person's settings aren't written to. A folder that isn't trusted
//! also loses its instructions and agents, which are handed over.

use std::{collections::BTreeMap, io, path::{Path, PathBuf}};

use serde_json::{Map, Value, json};
use toml_edit::DocumentMut;

use kuvo_store::home::Home;

use super::{Found, codex::table, instructions, listed, text, view_at_turn};
use crate::{accounts::AgentKind, custom_subagents::{quoted, set_folder}};

/// What an agent's file says that starts nothing.
const PLAIN: &[&str] = &["developer_instructions", "model", "model_reasoning_effort"];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CodexStart {
    /// Whether Codex is to hold the project for trusted; none where it has nothing for Codex, which
    /// starts as always.
    pub trusted: Option<bool>,
    /// Settings for the thread alone.
    pub config: Map<String, Value>,
    /// Said with Kuvo's own.
    pub instructions: String,
}

/// For the next turn in `folder`: a yes or a change counts from that one. `own`: Codex's folder with
/// the person's settings; `given`: the servers Kuvo gives the thread, by name.
pub(crate) async fn at_turn(home: &Home, folder: &Path, session: &str, own: Option<PathBuf>, given: Map<String, Value>) -> io::Result<CodexStart> {
    let view = view_at_turn(home, folder, session).await?;
    if !view.concerns(AgentKind::Codex) {
        return Ok(CodexStart::default());
    }
    let (home, folder) = (home.root().to_owned(), folder.to_owned());
    tokio::task::spawn_blocking(move || {
        let servers = if view.held() { None } else { super::own_servers::codex(&view.found, own.as_deref(), &given) };
        let mut start = codex_start(&home, &folder, &view.found, servers.is_some())?;
        start.config.extend(servers.unwrap_or_default());
        Ok(start)
    }).await?
}

pub(super) fn codex_start(home: &Path, folder: &Path, found: &Found, trusted: bool) -> io::Result<CodexStart> {
    let mut start = CodexStart { trusted: Some(trusted), ..CodexStart::default() };
    // (Codex goes by the nearest folder it's told of, so each is said: a line for one of them, or for
    // the checkout a worktree is of, counts for none.)
    let level = if trusted { "trusted" } else { "untrusted" };
    let mut projects = Map::new();
    for folder in found.levels.iter().map(PathBuf::as_path).chain([folder]) {
        let name = folder.to_string_lossy().into_owned();
        // (Codex compares names in lower case there.)
        if cfg!(windows) {
            projects.insert(name.to_lowercase(), json!({"trust_level": level}));
        }
        projects.insert(name, json!({"trust_level": level}));
    }
    start.config.insert("projects".into(), projects.into());
    if trusted {
        return Ok(start);
    }
    // (Without a repository Codex looks in its own folder alone, which is the first.)
    let levels = match found.levels.first() {
        Some(top) if top.join(".git").symlink_metadata().is_ok() => &found.levels[..],
        Some(_) => &found.levels[..1],
        None => &[],
    };
    let said: Vec<_> = levels.iter()
        .filter_map(|level| ["AGENTS.override.md", "AGENTS.md"].map(|name| level.join(name)).into_iter().find(|file| file.is_file())).collect();
    start.instructions = instructions(&said);
    let mut files = BTreeMap::new();
    let mut agents = BTreeMap::new();
    for level in levels {
        for file in listed(&level.join(".codex/agents"), |file| file.extension().is_some_and(|end| end == "toml")) {
            let Some(settings) = text(&file).ok().flatten().and_then(|text| text.parse::<DocumentMut>().ok()) else { continue };
            let settings = table(settings.as_table());
            let Some(name) = settings["name"].as_str().or_else(|| file.file_stem()?.to_str()).filter(|name| plain(name)) else { continue };
            let own = PLAIN.iter().filter_map(|field| Some(format!("{field} = {}\n", quoted(settings[*field].as_str()?))));
            files.insert(PathBuf::from(format!("{name}.toml")), own.collect());
            agents.insert(name.to_owned(), settings["description"].as_str().unwrap_or_default().to_owned());
        }
    }
    if let Some(folder) = set_folder(home, "codex-project", files)? {
        for (name, description) in agents {
            start.config.insert(format!("agents.{name}.description"), json!(description));
            start.config.insert(format!("agents.{name}.config_file"), json!(folder.join(format!("{name}.toml"))));
        }
    }
    Ok(start)
}

/// A name that's one key of Codex's settings, and one file.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
