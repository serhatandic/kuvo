//! Permission rules checked by the resident before any native policy runs.

mod allowance;
mod settings;
mod resources;
pub use resources::Resources;
mod shell;
#[cfg(test)]
mod tests;
pub(crate) mod turn;

pub(crate) use allowance::kinds;
pub use allowance::{covers, remember};
pub(crate) use settings::{read_mcp_rules, settings_object, read_blocks};
pub use settings::ConfigLocation;

use crate::session::PermissionAsk;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

/// What an agent hears of what a rule doesn't allow it.
pub const NOT_ALLOWED: &str = "Kuvo's settings don't allow this (Settings › Permissions, or this session's rules).";

/// A rule for nothing that says some of what its resource names, an action, is never allowed.
pub(crate) const SOME_NEVER: &str = "kuvo_some_never";

/// Whether Kuvo can tell all that `ask` would run.
pub(crate) fn understood(ask: &PermissionAsk) -> bool {
    !is_shell(&ask.action) || ask.resources.iter().all(|line| shell::split(line).known)
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Ask,
    #[serde(other)]
    Deny,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: Effect,
}

impl Rule {
    pub fn new(action: impl Into<String>, resource: impl Into<String>, effect: Effect) -> Self {
        Self {
            action: action.into(),
            resource: resource.into(),
            effect,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Allowance {
    pub action: String,
    pub patterns: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Policy {
    /// Missing when the resident could not establish which Blocks apply.
    pub blocks: Option<Vec<Rule>>,
    pub agent_rules: Vec<Rule>,
    pub session_rules: Vec<Rule>,
    pub allowed: Vec<Allowance>,
    pub directory: PathBuf,
    pub real_directory: Option<PathBuf>,
    pub person_home: Option<PathBuf>,
    pub own_folders: Vec<PathBuf>,
    pub attachments: BTreeSet<PathBuf>,
    /// A bot's folder of its own skills, which it reads without asking.
    pub own_skills: Option<PathBuf>,
    reads_own_skill: bool,
    path_types: std::collections::BTreeMap<PathBuf, bool>,
    /// Auto relies on a sandbox. The caller supplies whether one applies to
    /// the process which asked.
    pub auto_without_sandbox: bool,
}

impl Policy {
    pub fn new(directory: PathBuf, blocks: Option<Vec<Rule>>) -> Self {
        Self {
            blocks,
            agent_rules: vec![
                Rule::new("read", "*.env", Effect::Ask),
                Rule::new("read", "*.env.*", Effect::Ask),
                Rule::new("read", "*.env.example", Effect::Allow),
                Rule::new("external_directory", "*", Effect::Ask),
            ],
            session_rules: Vec::new(),
            allowed: Vec::new(),
            directory,
            real_directory: None,
            person_home: None,
            own_folders: Vec::new(),
            attachments: BTreeSet::new(),
            own_skills: None,
            reads_own_skill: false,
            path_types: Default::default(),
            auto_without_sandbox: false,
        }
    }

    /// Whether an agent may run on its own, asking nothing (Approve All): no
    /// rule of the session's or the agent's holds anything back, and Blocks
    /// are known and stop nothing. Plan, and Auto outside the sandbox, never.
    pub fn approves_all(&self, plan: bool) -> bool {
        const AGENT_ACTIONS: [&str; 10] = [
            "*",
            "edit",
            "write",
            "patch",
            "shell",
            "bash",
            "read",
            "webfetch",
            "websearch",
            "external_directory",
        ];
        let defaults = Self::new(PathBuf::new(), None).agent_rules;
        !plan
            && !self.auto_without_sandbox
            && self
                .session_rules
                .iter()
                .all(|rule| rule.effect == Effect::Allow)
            && !self.agent_rules.iter().any(|rule| {
                rule.effect != Effect::Allow
                    && AGENT_ACTIONS.contains(&rule.action.as_str())
                    && !defaults.contains(rule)
            })
            && self
                .blocks
                .as_ref()
                .is_some_and(|blocks| blocks.iter().all(|rule| rule.effect != Effect::Deny))
    }

    fn refuses_path(&self, ask: &PermissionAsk) -> bool {
        (on_files(&ask.action) || ask.action == "external_directory")
            && ask.resources.iter().any(|raw| {
                let refused = |path: &Path| kuvo_os::given_path::check(path, Some(&self.directory)).is_err();
                refused(Path::new(raw)) || resolved(self, raw).as_deref().is_some_and(refused)
            })
    }

    /// Capture file information at the resident's I/O boundary before
    /// evaluating a question about paths.
    pub fn observe_paths(&mut self, ask: &PermissionAsk) {
        if self.refuses_path(ask) {
            return;
        }
        self.real_directory = self.directory.canonicalize().ok();
        self.reads_own_skill = reads_own_skill(self, ask);
        self.path_types = outside_paths(self, ask, |_| false)
            .into_iter()
            .filter_map(|path| Some((path.clone(), path.metadata().ok()?.is_dir())))
            .collect();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Ask,
    Deny,
}

/// Evaluate the resident's preflight policy for the asking agent. An absent
/// decision lets that agent continue with its own policy.
pub fn check(
    policy: &Policy,
    ask: &PermissionAsk,
    plan: bool,
    owns: impl Fn(&Path) -> bool,
) -> Option<Decision> {
    if policy.refuses_path(ask) {
        return Some(Decision::Deny);
    }
    let action = &ask.action;
    let command = is_shell(action);
    let analyzed = command.then(|| {
        ask.resources
            .iter()
            .map(|line| shell::split(line))
            .collect::<Vec<_>>()
    });
    let parts = match &analyzed {
        Some(commands) => commands
            .iter()
            .flat_map(|command| command.parts().iter())
            .map(String::as_str)
            .collect::<Vec<_>>(),
        None => ask.resources.iter().map(String::as_str).collect(),
    };
    let blocks = policy.blocks.as_deref().unwrap_or_default();
    let named = if on_files(action) {
        ask.resources.iter().map(|file| file_names(policy, file)).collect()
    } else {
        parts.iter().map(|part| vec![(*part).to_owned()]).collect::<Vec<_>>()
    };
    if strictest_named(blocks.iter(), action, &named) == Some(Effect::Deny) || (plan && changes(action)) {
        return Some(Decision::Deny);
    }
    let rules = policy.agent_rules.iter().chain(&policy.session_rules);
    let effect = strictest_named(rules.clone(), action, &named);
    if effect == Some(Effect::Deny) {
        return Some(Decision::Deny);
    }
    let rules_for_lines = rules.clone();
    let outside = outside_paths(policy, ask, owns);
    if !outside.is_empty() {
        let (folders, files) = outside_targets(policy, &outside, action);
        let folders = folders.iter().map(String::as_str).collect::<Vec<_>>();
        let mut refusable = files.iter().map(String::as_str).collect::<Vec<_>>();
        refusable.extend(folders.iter().copied());
        if strictest(blocks.iter(), "external_directory", &refusable) == Some(Effect::Deny)
            || strictest(rules.clone(), "external_directory", &refusable) == Some(Effect::Deny)
        {
            return Some(Decision::Deny);
        }
        let rules_ask = strictest(rules, "external_directory", &folders) == Some(Effect::Ask);
        if !policy.reads_own_skill
            && (outside.iter().any(|file| policy_name(file).contains('\\'))
                || (rules_ask
                    && !previously_allowed(
                        &policy.allowed,
                        "external_directory",
                        folders.iter().copied(),
                    )))
        {
            return Some(Decision::Ask);
        }
    }
    if policy.blocks.is_none() && !looks(action) {
        return Some(Decision::Ask);
    }
    if analyzed
        .as_ref()
        .is_some_and(|runs| runs.iter().any(|run| !run.known))
        && blocks
            .iter()
            .any(|rule| rule.effect == Effect::Deny && is_shell(&rule.action))
    {
        return Some(Decision::Ask);
    }
    let asks = effect == Some(Effect::Ask) && !(command && each_command_allowed(rules_for_lines, action, &ask.resources));
    let policy_asks = (asks && !policy.reads_own_skill) || (command && policy.auto_without_sandbox);
    (policy_asks
        && !previously_allowed(
            &policy.allowed,
            action,
            ask.resources.iter().map(String::as_str),
        ))
    .then_some(Decision::Ask)
}

/// Where a command one of Kuvo's own tools runs for a conversation (the vault's `vault_run`)
/// stands, by the check its agent's own shell commands go through: this computer's Blocks with
/// the project's, the agent's rules and the conversation's own (`session`, as it's kept, with yours as they are now).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    /// A Block or rule refuses it, in every mode.
    Refused,
    /// A rule asks before it, whatever the mode.
    Asks,
    /// Rules allow every part of it, or none says and the conversation is set to Full Access.
    Allowed,
    /// None says, and the conversation runs without asking as it's from before there were modes:
    /// nobody chose Full Access for it, so what hands out something of the person's asks.
    AsBefore,
}

async fn loaded_policy(
    home: &Path,
    location: ConfigLocation,
    folder: &Path,
    session: &serde_json::Value,
) -> std::io::Result<Policy> {
    let layers = {
        let folder = folder.to_owned();
        tokio::task::spawn_blocking(move || turn::project_layers(&folder)).await?
    };
    let blocks = read_blocks(home, location, layers).await?;
    let mut policy = Policy::new(folder.to_owned(), Some(blocks));
    policy.session_rules = settings::rules_now(home, location, session.clone()).await?;
    Ok(policy)
}

/// Whether `folder` lies outside the conversation's `conversation_folder`, by its spelling or
/// its real path.
pub fn folder_outside(conversation_folder: &Path, folder: &Path) -> bool {
    if kuvo_os::given_path::check(folder, Some(conversation_folder)).is_err() {
        return true;
    }
    if normalized(folder).starts_with(normalized(conversation_folder)) {
        return false;
    }
    match (conversation_folder.canonicalize(), folder.canonicalize()) {
        (Ok(conversation), Ok(folder)) => !folder.starts_with(conversation),
        _ => true,
    }
}

/// The folder pattern `external_directory` rules are matched against for `folder`.
pub fn external_directory_pattern(folder: &Path) -> String {
    policy_name(&normalized(folder).join("*"))
}

/// Where running a command in `folder` stands for a conversation whose own folder is
/// `conversation_folder`: inside it asks nothing, while outside it goes by the same
/// `external_directory` Blocks and rules the shell tool uses. Its Blocks and project layers come
/// from `conversation_folder`, never from `folder`.
pub async fn folder_standing(
    home: &Path,
    location: ConfigLocation,
    conversation_folder: &Path,
    session: &serde_json::Value,
    folder: &Path,
) -> std::io::Result<Standing> {
    if kuvo_os::given_path::check(folder, Some(conversation_folder)).is_err() {
        return Ok(Standing::Refused);
    }
    if !folder_outside(conversation_folder, folder) {
        return Ok(Standing::Allowed);
    }
    let policy = loaded_policy(home, location, conversation_folder, session).await?;
    let pattern = external_directory_pattern(folder);
    let names = [pattern.as_str()];
    let blocks = policy.blocks.as_deref().unwrap_or_default();
    let rules = policy.agent_rules.iter().chain(&policy.session_rules);
    if strictest(blocks.iter(), "external_directory", &names) == Some(Effect::Deny)
        || strictest(rules.clone(), "external_directory", &names) == Some(Effect::Deny)
    {
        return Ok(Standing::Refused);
    }
    match strictest(rules, "external_directory", &names) {
        Some(Effect::Allow) => Ok(Standing::Allowed),
        Some(Effect::Ask) | None => Ok(Standing::Asks),
        Some(Effect::Deny) => Ok(Standing::Refused),
    }
}

/// Whether `session`'s agent may run `command` in `folder` on its own here now: the one check of
/// whoever runs a command for it (the Vault, a watch, the background). `session` is the
/// conversation as it's kept; a subagent goes by the one that started it.
pub async fn command_standing(
    home: &Path,
    location: ConfigLocation,
    folder: &Path,
    session: &serde_json::Value,
    command: &str,
) -> std::io::Result<Standing> {
    let mut policy = loaded_policy(home, location, folder, session).await?;
    let mode = settings::mode_now(home, location, session.clone()).await?;
    let ask = PermissionAsk {
        id: String::new(),
        tool_call_id: None,
        action: "shell".into(),
        resources: vec![command.to_owned()],
        save: Vec::new(),
        message: None,
        metadata: Default::default(),
        already_weighed: false,
        unclassified: false,
    };
    tokio::task::spawn_blocking(move || {
        policy.observe_paths(&ask);
        match check(&policy, &ask, false, |_| false) {
            Some(Decision::Deny) => Standing::Refused,
            Some(Decision::Ask) => Standing::Asks,
            None => {
                let run = shell::split(command_of(&ask));
                let rules = policy.agent_rules.iter().chain(&policy.session_rules);
                let parts: Vec<&str> = run.parts().iter().map(String::as_str).collect();
                if !parts.is_empty() && run.known && parts.iter().all(|part| strictest(rules.clone(), "shell", &[part]) == Some(Effect::Allow)) {
                    Standing::Allowed
                } else if mode.now == kuvo_store::session_rules::Approval::FullAccess {
                    if mode.applied.is_some() { Standing::Allowed } else { Standing::AsBefore }
                } else {
                    Standing::Asks
                }
            }
        }
    })
    .await
    .map_err(Into::into)
}

fn command_of(ask: &PermissionAsk) -> &str {
    ask.resources.first().map_or("", String::as_str)
}

/// The card for an ask about paths outside the project, where your rules for
/// working there ask and the action itself wouldn't: asked as that
/// (`external_directory`, its paths, their folders to save). None leaves the
/// ask as it is.
pub fn outside_card(
    policy: &Policy,
    ask: &PermissionAsk,
    owns: impl Fn(&Path) -> bool,
) -> Option<PermissionAsk> {
    if ask.already_weighed {
        return None;
    }
    let outside = outside_paths(policy, ask, owns);
    if outside.is_empty() {
        return None;
    }
    let (folders, _) = outside_targets(policy, &outside, &ask.action);
    let rules = policy.agent_rules.iter().chain(&policy.session_rules);
    let asks = outside.iter().any(|file| policy_name(file).contains('\\'))
        || strictest(
            rules.clone(),
            "external_directory",
            &folders.iter().map(String::as_str).collect::<Vec<_>>(),
        ) == Some(Effect::Ask);
    let parts = ask.resources.iter().map(String::as_str).collect::<Vec<_>>();
    let named = parts.iter().map(|file| file_names(policy, file)).collect::<Vec<_>>();
    let own = strictest_named(rules, &ask.action, &named).unwrap_or(Effect::Allow);
    let allowed_before = previously_allowed(&policy.allowed, &ask.action, parts.iter().copied());
    let allowed_outside = previously_allowed(
        &policy.allowed,
        "external_directory",
        folders.iter().map(String::as_str),
    );
    (asks && own != Effect::Deny && (own == Effect::Allow || allowed_before) && !allowed_outside)
        .then(|| PermissionAsk {
            action: "external_directory".into(),
            // The paths as the computer writes them; the folders to save, as your rules do.
            resources: outside
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            save: folders,
            unclassified: false,
            ..ask.clone()
        })
}

pub(crate) fn strictest<'a>(
    rules: impl DoubleEndedIterator<Item = &'a Rule> + Clone,
    action: &str,
    names: &[&str],
) -> Option<Effect> {
    let names = names.iter().map(|name| vec![(*name).to_owned()]).collect::<Vec<_>>();
    strictest_named(rules, action, &names)
}

/// The same for things that go by several names each: a rule for any of them is for the thing.
fn strictest_named<'a>(
    rules: impl DoubleEndedIterator<Item = &'a Rule> + Clone,
    action: &str,
    things: &[Vec<String>],
) -> Option<Effect> {
    let every = [vec!["*".to_owned()]];
    let things = if things.is_empty() { &every } else { things };
    things
        .iter()
        .filter_map(|names| {
            rules
                .clone()
                .rev()
                .find(|rule| {
                    same_action(&rule.action, action)
                        && names.iter().any(|name| matches_glob(&rule.resource, name))
                })
                .map(|rule| rule.effect)
        })
        .max()
}

/// Whether rules allow each command that `lines` run, where only what's asked for every command
/// stands against the line as a whole. Going to a folder is no command to ask about, as with an
/// approval given before (`covered`); a line that isn't understood isn't allowed.
fn each_command_allowed<'a>(
    rules: impl DoubleEndedIterator<Item = &'a Rule> + Clone,
    action: &str,
    lines: &[String],
) -> bool {
    let decides = |name: &str| rules.clone().rev().find(|rule| same_action(&rule.action, action) && matches_glob(&rule.resource, name));
    let allows = |rule: Option<&Rule>| rule.is_some_and(|rule| rule.effect == Effect::Allow);
    let is_for_all = |rule: Option<&Rule>| rule.is_none_or(|rule| rule.resource.bytes().all(|each| each == b'*'));
    !lines.is_empty() && lines.iter().all(|line| {
        let whole = decides(line.trim());
        let found = shell::commands(line);
        found.known
            && (allows(whole) || is_for_all(whole))
            && found.parts().iter().any(|command| !only_moves(command))
            && found.parts().iter().all(|command| {
                let rule = decides(command);
                allows(rule) || only_moves(command) && is_for_all(rule)
            })
    })
}

/// Whether `command` only goes to a folder.
fn only_moves(command: &str) -> bool {
    command.split_whitespace().next() == Some("cd")
}

/// Every name a rule can have `file` by: as the agent wrote it, in full, within the conversation's
/// folder, and from the person's home. One agent asks with the full path, another with the short
/// one, and a rule holds for both.
fn file_names(policy: &Policy, file: &str) -> Vec<String> {
    let mut names = vec![file.to_owned()];
    let Some(path) = resolved(policy, file) else {
        return names;
    };
    let mut add = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    add(policy_name(&path));
    for folder in std::iter::once(&policy.directory).chain(&policy.real_directory) {
        if let Ok(within) = path.strip_prefix(folder) {
            add(policy_name(within));
        }
    }
    if let Some(from_home) = policy.person_home.as_ref().and_then(|home| path.strip_prefix(home).ok()) {
        add(format!("~/{}", policy_name(from_home)));
    }
    names
}

/// Where the file an agent names is. None for a pattern or no file at all.
fn resolved(policy: &Policy, file: &str) -> Option<PathBuf> {
    if file.is_empty() || file == "*" {
        return None;
    }
    let original = Path::new(file);
    if let Some(relative) = file.strip_prefix("~/") {
        return Some(policy.person_home.as_ref().map_or_else(
            || original.to_path_buf(),
            |home| normalized(&home.join(relative)),
        ));
    }
    if !original.is_absolute() && file.contains(['*', '?', '[']) {
        return None;
    }
    Some(normalized(&policy.directory.join(original)))
}

fn on_files(action: &str) -> bool {
    matches!(action, "read" | "edit" | "write" | "patch" | "list" | "grep" | "glob")
}

/// Whether a rule's action covers `action`. A rule saved when Kuvo's tools went by their old
/// server name (`kuvo-browser_watch_for_change`) still holds for them by the new one.
fn same_action(pattern: &str, action: &str) -> bool {
    matches_glob(pattern, action)
        || pattern
            .strip_prefix(kuvo_store::own_tools::OLD_SERVER)
            .and_then(|rest| rest.strip_prefix('_'))
            .is_some_and(|rest| matches_glob(&kuvo_store::own_tools::named(rest), action))
}

pub(crate) fn matches_glob(pattern: &str, name: &str) -> bool {
    kuvo_store::skills::matches_glob(pattern, name)
}

fn previously_allowed<'a>(
    allowed: &[Allowance],
    action: &str,
    resources: impl Iterator<Item = &'a str> + Clone,
) -> bool {
    allowed.iter().any(|allowed| {
        (allowed.action == action || changes(&allowed.action) && changes(action))
            && resources
                .clone()
                .all(|name| covered(&allowed.patterns, action, name))
    })
}

fn covered(patterns: &[String], action: &str, name: &str) -> bool {
    if patterns.iter().any(|pattern| pattern == name) {
        return true;
    }
    let matches = |name: &str| patterns.iter().any(|pattern| matches_glob(pattern, name));
    if !is_shell(action) {
        return matches(name);
    }
    let found = shell::commands(name);
    found.known
        && if found.parts().is_empty() {
            matches(name.trim())
        } else {
            found.parts().iter().all(|command| {
                only_moves(command) || matches(command)
            })
        }
}

/// Whether all an agent asks for is to read files of its bot's own skills, by where they really
/// are. A folder of skills that's a link isn't the bot's, and a path that goes up (`..`) may lead
/// elsewhere through one.
fn reads_own_skill(policy: &Policy, ask: &PermissionAsk) -> bool {
    let own = |folder: &PathBuf| {
        folder.symlink_metadata().is_ok_and(|meta| kuvo_store::skills::real_directory(&meta))
    };
    let Some(skills) = policy.own_skills.as_ref().filter(|folder| own(folder)).and_then(|folder| folder.canonicalize().ok()) else {
        return false;
    };
    ask.action == "read"
        && !ask.resources.is_empty()
        && ask.resources.iter().all(|file| {
            !Path::new(file).components().any(|part| part == Component::ParentDir)
                && resolved(policy, file)
                    .and_then(|path| path.canonicalize().ok())
                    .is_some_and(|path| path.starts_with(&skills) && path.is_file())
        })
}

fn outside_paths(
    policy: &Policy,
    ask: &PermissionAsk,
    owns: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    if !on_files(&ask.action) {
        return Vec::new();
    }
    ask.resources
        .iter()
        .filter_map(|resource| resolved(policy, resource))
        .filter(|path| {
            !path.starts_with(&policy.directory)
                && !policy
                    .real_directory
                    .as_ref()
                    .is_some_and(|real| path.starts_with(real))
                && !policy
                    .own_folders
                    .iter()
                    .any(|folder| path.starts_with(folder))
                && !policy.attachments.contains(path)
                && !owns(path)
        })
        .collect()
}

fn outside_targets(
    policy: &Policy,
    outside: &[PathBuf],
    action: &str,
) -> (Vec<String>, Vec<String>) {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for path in outside {
        let directory = policy
            .path_types
            .get(path)
            .copied()
            .unwrap_or(matches!(action, "list" | "glob"));
        let parent = if directory {
            path.as_path()
        } else {
            path.parent().unwrap_or(path)
        };
        let pattern = policy_name(&parent.join("*"));
        if !folders.contains(&pattern) {
            folders.push(pattern);
        }
        if !directory {
            files.push(policy_name(path));
        }
    }
    (folders, files)
}

fn normalized(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            item => clean.push(item.as_os_str()),
        }
    }
    clean
}

fn policy_name(path: &Path) -> String {
    let name = path.to_string_lossy();
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.into_owned()
    }
}

fn changes(action: &str) -> bool {
    matches!(action, "edit" | "write" | "patch")
}

pub(crate) fn looks(action: &str) -> bool {
    matches!(
        action,
        "read" | "glob" | "grep" | "list" | "websearch" | "todowrite" | "todoread" | "question"
    )
}

fn is_shell(action: &str) -> bool {
    matches!(action, "shell" | "bash")
}
