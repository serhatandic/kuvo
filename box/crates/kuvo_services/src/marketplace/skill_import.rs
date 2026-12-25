//! Importing skills from the other coding agents installed on this computer:
//! read only their own skill folders, copy the chosen skills into Kuvo's library,
//! and never touch the originals.

use super::*;
use crate::marketplace::skill_sources::plain_store_root;
use crate::skills::store::{SkillFailureReason, SkillPackage, import_package, pack_file};
use kuvo_agents::accounts::{Account, Accounts, AgentKind};
use kuvo_os::platform::{Environment, Platform, env_value, which};
use kuvo_store::home::Home;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportState {
    Ready,
    Linked,
    TooLarge,
    ContainsLink,
    Unreadable,
}

impl ImportState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Linked => "linked",
            Self::TooLarge => "tooLarge",
            Self::ContainsLink => "containsLink",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SourceSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub synced: bool,
    root: PathBuf,
    pub folder: PathBuf,
    pub state: ImportState,
}

impl SourceSkill {
    fn package(&self) -> Result<SkillPackage, SkillFailure> {
        import_package(&self.root, &self.folder)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SourceAgent {
    pub kind: AgentKind,
    pub skills: Vec<SourceSkill>,
}

fn host_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| kuvo_os::files::plain_directory(path, &meta))
}

fn program_on_path(name: &str, env: &Environment, account_home: &Path, extra: &[&str]) -> bool {
    let platform = Platform::current();
    let mut folders: Vec<PathBuf> = extra.iter().map(|place| account_home.join(place)).collect();
    if env_value(platform, env, "KUVO_TEST_PATH_ONLY") != Some(OsStr::new("1")) {
        folders.extend([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]);
    }
    which(OsStr::new(name), env, &folders).is_some()
}

/// Which of the five coding agents are installed here. The same places each agent's own
/// adapter finds its program.
pub(crate) fn installed_agents_with(
    account_home: &Path,
    env: &Environment,
    has_dir: &dyn Fn(&Path) -> bool,
) -> Vec<AgentKind> {
    let mut installed = Vec::new();
    for kind in AgentKind::ALL {
        let found = match kind {
            AgentKind::Claude => program_on_path("claude", env, account_home, &[".local/bin", ".claude/local"]),
            AgentKind::Codex => program_on_path("codex", env, account_home, &[".local/bin", ".codex/bin"]),
            AgentKind::Cursor => {
                has_dir(&account_home.join(".cursor"))
                    || has_dir(Path::new("/Applications/Cursor.app"))
                    || has_dir(Path::new("/Applications/Cursor.app/Contents"))
            }
            AgentKind::Antigravity => program_on_path("agy", env, account_home, &[".local/bin"]),
            AgentKind::OpenCode => program_on_path("opencode", env, account_home, &[".opencode/bin"]),
        };
        if found {
            installed.push(kind);
        }
    }
    installed
}

pub(crate) fn installed_agents(account_home: &Path, env: &Environment) -> Vec<AgentKind> {
    installed_agents_with(account_home, env, &host_dir)
}

fn env_dir(env: &Environment, key: &str, box_home: &Path) -> Option<PathBuf> {
    env_value(Platform::current(), env, key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| if path.is_absolute() { path } else { box_home.join(path) })
}

fn agent_roots(
    kind: AgentKind,
    home: &Path,
    account_home: &Path,
    accounts: Option<(&Accounts, &[Account])>,
    env: &Environment,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match kind {
        AgentKind::Claude => {
            roots.push(env_dir(env, "CLAUDE_CONFIG_DIR", home).unwrap_or_else(|| account_home.join(".claude")).join("skills"));
        }
        AgentKind::Codex => {
            roots.push(env_dir(env, "CODEX_HOME", home).unwrap_or_else(|| account_home.join(".codex")).join("skills"));
        }
        AgentKind::Cursor => roots.push(account_home.join(".cursor/skills")),
        AgentKind::Antigravity => {
            let profile = home.join("agents/antigravity/profile");
            roots.push(profile.join("antigravity-cli/skills"));
            roots.push(profile.join("config/skills"));
        }
        AgentKind::OpenCode => {
            let config = env_value(Platform::current(), env, "XDG_CONFIG_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| account_home.join(".config"));
            roots.push(config.join("opencode/skills"));
            roots.push(account_home.join(".opencode/skills"));
        }
    }
    if let Some((accounts, roster)) = accounts {
        for account in roster.iter().filter(|account| account.kind == kind && account.id != "default") {
            let Some(folder) = accounts.home(account) else { continue };
            match kind {
                AgentKind::Antigravity => {
                    roots.push(folder.join("profile/antigravity-cli/skills"));
                    roots.push(folder.join("profile/config/skills"));
                }
                _ => roots.push(folder.join("skills")),
            }
        }
    }
    roots
}

fn shown_folder(account_home: &Path, folder: &Path) -> String {
    match folder.strip_prefix(account_home) {
        Ok(relative) if !relative.as_os_str().is_empty() => format!("~/{}", relative.display()),
        _ => folder.display().to_string(),
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_ENTRY_TYPE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn entry_file_type(entry: &std::fs::DirEntry) -> std::io::Result<std::fs::FileType> {
    #[cfg(test)]
    {
        let name = entry.file_name();
        let failing = FAIL_ENTRY_TYPE.with(|slot| slot.borrow().as_deref().is_some_and(|wanted| name.to_str() == Some(wanted)));
        if failing {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "entry type failed"));
        }
    }
    entry.file_type()
}

fn insert_blocked(
    root: &Path,
    folder: &Path,
    id: String,
    name: String,
    state: ImportState,
    seen: &mut BTreeMap<String, SourceSkill>,
) {
    if id.is_empty() || seen.contains_key(&id) {
        return;
    }
    let relative = folder.strip_prefix(root).unwrap_or(folder);
    let synced = relative.components().any(|part| part.as_os_str() == "synced");
    seen.insert(
        id.clone(),
        SourceSkill {
            id,
            name,
            description: String::new(),
            synced,
            root: root.to_owned(),
            folder: folder.to_owned(),
            state,
        },
    );
}

fn walk_skills(
    root: &Path,
    folder: &Path,
    depth: usize,
    seen: &mut BTreeMap<String, SourceSkill>,
    names: &mut HashSet<String>,
) -> Result<(), (u16, String)> {
    let base = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let readme = folder.join("SKILL.md");
    let candidate = match std::fs::symlink_metadata(&readme) {
        Ok(meta) => meta.is_file() || meta.is_symlink(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => {
            insert_blocked(root, folder, base.clone(), base, ImportState::Unreadable, seen);
            return Ok(());
        }
    };
    if candidate {
        let pkg = match import_package(root, folder) {
            Ok(pkg) => pkg,
            Err(error) => {
                let Some(reason) = error.reason else { return Ok(()) };
                let state = match reason {
                    SkillFailureReason::TooLarge => ImportState::TooLarge,
                    SkillFailureReason::ContainsLink => ImportState::ContainsLink,
                    SkillFailureReason::Unreadable => ImportState::Unreadable,
                    // (Of GitHub, never of a folder here.)
                    SkillFailureReason::GitHubLimit { .. } | SkillFailureReason::GitHubUnreached => return Ok(()),
                };
                insert_blocked(root, folder, base.clone(), base.clone(), state, seen);
                if state == ImportState::TooLarge && let Some(skill) = seen.get_mut(&base) {
                    skill.description = error.message;
                }
                return Ok(());
            }
        };
        let id = if base.is_empty() { pkg.name.clone() } else { base };
        if seen.contains_key(&id) || !names.insert(pkg.name.clone()) {
            return Ok(());
        }
        // Use the same no-follow read for both the name and the preview.
        let description = pkg.files.iter().find(|file| file.path == "SKILL.md")
            .and_then(|file| STANDARD.decode(&file.data).ok())
            .and_then(|bytes| kuvo_store::skills::skill_about(&String::from_utf8_lossy(&bytes)).description)
            .unwrap_or_default();
        let relative = folder.strip_prefix(root).unwrap_or(folder);
        let synced = relative.components().any(|part| part.as_os_str() == "synced");
        seen.insert(
            id.clone(),
            SourceSkill {
                id,
                name: pkg.name,
                description,
                root: root.to_owned(),
                synced,
                folder: folder.to_owned(),
                state: ImportState::Ready,
            },
        );
        return Ok(());
    }
    if depth >= 4 {
        return Ok(());
    }
    let entries = match std::fs::read_dir(folder).and_then(|entries| entries.collect::<Result<Vec<_>, _>>()) {
        Ok(entries) => entries,
        Err(_) => {
            insert_blocked(root, folder, base.clone(), base, ImportState::Unreadable, seen);
            return Ok(());
        }
    };
    let mut entries = entries;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let Some(name) = name.to_str().map(str::to_owned) else { continue };
        if name.starts_with('.') {
            continue;
        }
        let child = entry.path();
        let kind = match entry_file_type(&entry) {
            Ok(kind) => kind,
            Err(_) => {
                insert_blocked(root, &child, name.clone(), name, ImportState::Unreadable, seen);
                continue;
            }
        };
        // entry.file_type() doesn't follow links: linked folders are listed but never entered.
        if kind.is_symlink() || (kind.is_dir() && !host_dir(&child)) {
            if std::fs::metadata(&child).is_ok_and(|meta| meta.is_dir()) {
                insert_blocked(root, &child, name.clone(), name, ImportState::Linked, seen);
            }
            continue;
        }
        if !kind.is_dir() {
            continue;
        }
        walk_skills(root, &child, depth + 1, seen, names)?;
    }
    Ok(())
}

fn collect_root(
    root: &Path,
    account_home: &Path,
    seen: &mut BTreeMap<String, SourceSkill>,
    names: &mut HashSet<String>,
) -> Result<(), (u16, String)> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            let label = shown_folder(account_home, root);
            insert_blocked(root, root, label.clone(), label, ImportState::Unreadable, seen);
            return Ok(());
        }
    };
    if !kuvo_os::files::plain_directory(root, &meta) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            let label = shown_folder(account_home, root);
            insert_blocked(root, root, label.clone(), label, ImportState::Linked, seen);
        }
        return Ok(());
    }
    let mut entries: Vec<_> = match std::fs::read_dir(root).and_then(|entries| entries.collect::<Result<Vec<_>, _>>()) {
        Ok(entries) => entries,
        Err(_) => {
            let label = shown_folder(account_home, root);
            insert_blocked(root, root, label.clone(), label, ImportState::Unreadable, seen);
            return Ok(());
        }
    };
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if name.starts_with('.') {
            continue;
        }
        let child = entry.path();
        let kind = match entry_file_type(&entry) {
            Ok(kind) => kind,
            Err(_) => {
                insert_blocked(root, &child, name.clone(), name, ImportState::Unreadable, seen);
                continue;
            }
        };
        if kind.is_symlink() || (kind.is_dir() && !host_dir(&child)) {
            if std::fs::metadata(&child).is_ok_and(|meta| meta.is_dir()) {
                insert_blocked(root, &child, name.clone(), name, ImportState::Linked, seen);
            }
            continue;
        }
        if !kind.is_dir() {
            continue;
        }
        walk_skills(root, &child, 0, seen, names)?;
    }
    Ok(())
}

/// Reads the skill folders of exactly `installed` agents. Nothing outside those folders is
/// looked at; links in or for a folder are not followed.
pub(crate) fn scan_local(
    home: &Path,
    account_home: &Path,
    accounts: Option<(&Accounts, &[Account])>,
    installed: &[AgentKind],
    env: &Environment,
) -> Result<Vec<SourceAgent>, (u16, String)> {
    let mut agents = Vec::new();
    for &kind in installed {
        let mut seen = BTreeMap::new();
        let mut names = HashSet::new();
        for root in agent_roots(kind, home, account_home, accounts, env) {
            collect_root(&root, account_home, &mut seen, &mut names)?;
        }
        let mut skills: Vec<SourceSkill> = seen.into_values().collect();
        skills.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        agents.push(SourceAgent { kind, skills });
    }
    Ok(agents)
}

/// The name a kept-both copy gets: the original name with the agent's, then a number if
/// that's taken too. Kuvo skill ids are short lowercase names with hyphens.
pub(crate) fn alternative_name(name: &str, agent: &str, taken: &HashSet<String>) -> String {
    let suffix = format!("-{agent}");
    let max_base = 64usize.saturating_sub(suffix.len());
    let mut base = if name.len() > max_base { &name[..max_base] } else { name };
    base = base.trim_end_matches('-');
    if base.is_empty() {
        base = agent;
    }
    let first = format!("{base}{suffix}");
    if !taken.contains(&first) {
        return first;
    }
    let mut n = 2u32;
    loop {
        let tail = format!("-{agent}-{n}");
        let max = 64usize.saturating_sub(tail.len());
        let base = if name.len() > max { &name[..max] } else { name }.trim_end_matches('-');
        let base = if base.is_empty() { agent } else { base };
        let candidate = format!("{base}{tail}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// The SKILL.md of a kept-both copy names the copy, so every agent sees it by its new name.
fn rewrite_skill_name(text: &str, new_name: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else { return text.to_owned() };
    let Some(end) = rest.find("\n---") else { return text.to_owned() };
    let mut lines = Vec::new();
    let mut found = false;
    for line in rest[..end].split('\n') {
        if !found && !line.starts_with([' ', '\t'])
            && let Some((key, _)) = line.split_once(':')
            && key.trim() == "name"
        {
            lines.push(format!("name: {new_name}"));
            found = true;
            continue;
        }
        lines.push(line.to_owned());
    }
    if !found {
        lines.insert(0, format!("name: {new_name}"));
    }
    format!("---\n{}{}", lines.join("\n"), &rest[end..])
}

pub(super) fn renamed_files(package: &SkillPackage, target: &str) -> Result<Vec<SkillFile>, SkillFailure> {
    let bad = || SkillFailure::new(422, "SKILL.md of the chosen skill isn’t readable text.");
    let mut files = Vec::with_capacity(package.files.len());
    for file in &package.files {
        if file.path == "SKILL.md" {
            let bytes = STANDARD.decode(&file.data).map_err(|_| bad())?;
            let text = String::from_utf8(bytes).map_err(|_| bad())?;
            let updated = rewrite_skill_name(&text, target);
            if updated == text {
                files.push(file.clone());
            } else {
                files.push(pack_file("SKILL.md", updated.as_bytes()));
            }
        } else {
            files.push(file.clone());
        }
    }
    Ok(files)
}

fn refshape(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

impl MarketplaceService {
    async fn accounts_here(&self) -> Option<(Accounts, Vec<Account>)> {
        let home = Home::new(self.home.clone()).ok()?;
        let accounts = Accounts::for_home(&home);
        let roster = accounts.all().await.unwrap_or_default();
        Some((accounts, roster))
    }

    async fn scan_here(&self, env: Environment) -> Result<Vec<SourceAgent>, (u16, Value)> {
        let home = self.home.clone();
        let account_home = self.account_home.clone();
        let accounts = self.accounts_here().await;
        tokio::task::spawn_blocking(move || {
            let installed = installed_agents(&account_home, &env);
            let pair = accounts.as_ref().map(|(accounts, roster)| (accounts, roster.as_slice()));
            scan_local(&home, &account_home, pair, &installed, &env)
                .map_err(|(status, message)| refshape(status, &message))
        })
        .await
        .map_err(|error| refshape(502, &error.to_string()))?
    }

    async fn existing_skill_names(&self, state: &Installations) -> HashSet<String> {
        let mut names: HashSet<String> = state.skills.iter().map(|skill| skill.name.clone()).collect();
        names.extend(
            state
                .removed_skills
                .iter()
                .flatten()
                .filter(|removed| removed.restored != Some(true))
                .map(|removed| removed.name.clone()),
        );
        names.extend(self.catalog.catalog().skills.iter().map(|skill| skill.id.clone()));
        names.extend(stored_skills(&self.home, &self.skills.skills_dir, None).into_iter().map(|skill| skill.id));
        names.extend(
            kuvo_store::files::list_of(&self.skills.skills_dir)
                .into_iter()
                .filter_map(|name| name.into_string().ok())
                .filter(|name| !name.starts_with('.')),
        );
        names.extend(
            engine_skill_offers(&self.skills.engine)
                .await
                .into_iter()
                .map(|offer| offer.skill.id),
        );
        names
    }

    pub(super) async fn skill_import_scan(&self) -> (u16, Value) {
        let env = kuvo_agents::login_path::environment();
        self.skill_import_scan_with_env(env).await
    }

    async fn skill_import_scan_with_env(&self, env: Environment) -> (u16, Value) {
        let state = match self.read_state() {
            Ok(state) => state,
            Err(error) => return error,
        };
        let existing = self.existing_skill_names(&state).await;
        let scanned = match self.scan_here(env).await {
            Ok(agents) => agents,
            Err(error) => return error,
        };
        let agents: Vec<Value> = scanned
            .into_iter()
            .map(|agent| {
                let id = agent.kind.name();
                let title = agent.kind.display_name();
                let (skills, blocked): (Vec<_>, Vec<_>) = agent
                    .skills
                    .into_iter()
                    .partition(|skill| skill.state == ImportState::Ready);
                let skills: Vec<Value> = skills
                    .into_iter()
                    .map(|skill| {
                        let clash = existing.contains(&skill.name);
                        let mut value = json!({
                            "id": skill.id,
                            "name": skill.name,
                            "title": plain_title(&skill.name),
                            "description": skill.description,
                            "synced": skill.synced,
                            "clash": clash,
                        });
                        if clash {
                            let other = alternative_name(&skill.name, id, &existing);
                            value["alternativeTitle"] = json!(plain_title(&other));
                            value["alternative"] = json!(other);
                        }
                        value
                    })
                    .collect();
                let blocked: Vec<Value> = blocked
                    .into_iter()
                    .map(|skill| {
                        let mut blocked = json!({ "name": skill.name, "title": plain_title(&skill.name), "state": skill.state.as_str() });
                        if skill.state == ImportState::TooLarge { blocked["reason"] = json!(skill.description); }
                        blocked
                    })
                    .collect();
                json!({ "id": id, "title": title, "skills": skills, "blocked": blocked })
            })
            .collect();
        (200, json!({ "agents": agents }))
    }

    pub(super) async fn skill_import_apply(&self, body: &Value) -> (u16, Value) {
        let env = kuvo_agents::login_path::environment();
        self.skill_import_apply_with_env(body, env).await
    }

    pub(super) async fn skill_import_apply_with_env(&self, body: &Value, env: Environment) -> (u16, Value) {
        if !plain_store_root(&self.home, &self.skills.skills_dir) {
            return refshape(409, "Kuvo’s skills folder points outside its own directory.");
        }
        let Some(picks) = body.get("picks").and_then(Value::as_array) else {
            return refshape(400, "Choose at least one skill to import.");
        };
        if picks.is_empty() {
            return refshape(400, "Choose at least one skill to import.");
        }
        if picks.len() > 256 {
            return refshape(400, "Choose fewer skills to import at once.");
        }
        let state = match self.read_state() {
            Ok(state) => state,
            Err(error) => return error,
        };
        let mut existing = self.existing_skill_names(&state).await;
        let scanned = match self.scan_here(env).await {
            Ok(agents) => agents,
            Err(error) => return error,
        };
        let mut sources: HashMap<&'static str, (AgentKind, HashMap<String, SourceSkill>)> = HashMap::new();
        for agent in scanned {
            let skills: HashMap<String, SourceSkill> = agent
                .skills
                .into_iter()
                .filter(|skill| skill.state == ImportState::Ready)
                .map(|skill| (skill.id.clone(), skill))
                .collect();
            sources.insert(agent.kind.name(), (agent.kind, skills));
        }
        let mut seen_picks = HashSet::new();
        let mut reserved: HashSet<String> = existing.clone();
        let mut planned: Vec<(AgentKind, SourceSkill, String, Vec<SkillFile>)> = Vec::new();
        let mut skipped: Vec<Value> = Vec::new();
        for pick in picks {
            let Some(agent_id) = pick.get("agent").and_then(Value::as_str) else {
                return refshape(400, "Choose a skill from an installed agent.");
            };
            let Some(skill_id) = pick.get("skill").and_then(Value::as_str) else {
                return refshape(400, "Choose a skill from an installed agent.");
            };
            let choice = pick.get("choice").and_then(Value::as_str);
            if let Some(choice) = choice
                && !matches!(choice, "keepBoth" | "skip")
            {
                return refshape(400, "Choose Keep Both or Skip for a clashing name.");
            }
            let Some((kind, skills)) = sources.get(agent_id) else {
                return refshape(404, "That coding agent isn’t installed on this computer.");
            };
            if !seen_picks.insert((agent_id.to_owned(), skill_id.to_owned())) {
                return refshape(400, "Each skill can be chosen once.");
            }
            let Some(source) = skills.get(skill_id) else {
                return refshape(409, "A chosen skill is no longer in that agent’s folder. Open Import again.");
            };
            let title = kind.name();
            let source_title = kind.display_name();
            if choice == Some("skip") {
                skipped.push(json!({
                    "agent": title,
                    "source": source_title,
                    "name": source.name,
                }));
                continue;
            }
            let package = match source.package() {
                Ok(package) => package,
                Err(error) => return refshape(error.status, &error.message),
            };
            let name = package.name.clone();
            let clash = existing.contains(&name);
            let target = match (clash, choice) {
                (true, Some("keepBoth")) => alternative_name(&name, agent_id, &reserved),
                (true, _) => {
                    return refshape(
                        409,
                        &format!("A skill named {name} already exists in Kuvo. Choose Keep Both or Skip for it."),
                    );
                }
                (false, Some("keepBoth")) => alternative_name(&name, agent_id, &reserved),
                // (Two agents each have one by this name: both come, the second named after its agent.)
                (false, _) if reserved.contains(&name) => alternative_name(&name, agent_id, &reserved),
                (false, _) => name.clone(),
            };
            if reserved.contains(&target) || std::fs::symlink_metadata(self.skills.skills_dir.join(&target)).is_ok() {
                return refshape(409, &format!("A skill named {target} already exists in Kuvo."));
            }
            let files = if target != name {
                match renamed_files(&package, &target) {
                    Ok(files) => files,
                    Err(error) => return refshape(error.status, &error.message),
                }
            } else {
                package.files.clone()
            };
            reserved.insert(target.clone());
            planned.push((*kind, source.clone(), target, files));
        }

        let mut copied = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        let mut not_tried: Vec<Value> = Vec::new();
        let mut problems: Vec<Value> = Vec::new();
        let mut planned = planned.into_iter();
        while let Some((kind, source, target, files)) = planned.next() {
            let skill = InstalledSkill {
                name: target.clone(),
                files,
                origin: "folder".into(),
                source: None,
                version: None,
            };
            let (status, out) = self
                .save("save-skill", json!({ "skill": skill, "rejectTaken": true }), &[])
                .await;
            if status != 200 {
                let reason = out
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty())
                    .unwrap_or("The skill couldn’t be copied.");
                failed.push(json!({
                    "agent": kind.name(),
                    "source": kind.display_name(),
                    "name": target,
                    "title": plain_title(&target),
                    "reason": reason,
                }));
                // (Its own file names are at fault: the others can still come.)
                if status == 422 { continue; }
                for (kind, _source, target, _files) in planned.by_ref() {
                    not_tried.push(json!({
                        "agent": kind.name(),
                        "source": kind.display_name(),
                        "name": target,
                    }));
                }
                break;
            }
            if let Some(list) = out.get("problems").and_then(Value::as_array) {
                problems.extend(list.iter().cloned());
            }
            existing.insert(target.clone());
            copied.push(json!({
                "agent": kind.name(),
                "source": kind.display_name(),
                "name": target,
                "title": plain_title(&target),
                "from": source.name,
            }));
        }
        (
            200,
            json!({
                "copied": copied,
                "skipped": skipped,
                "failed": failed,
                "notTried": not_tried,
                "problems": problems,
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marketplace::catalog::CatalogStore;
    use crate::marketplace::connections::Connections;
    use crate::marketplace::installations::InstallationsStore;
    use crate::skills::library::SkillLibrary;
    use crate::skills::store::SkillStore;
    use crate::vault::Resident as VaultResident;
    use std::sync::Arc;

    fn write_skill(folder: &Path, name: &str, description: &str, extra: &[(&str, &[u8])]) {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\nInstructions for {name}.\n"),
        )
        .unwrap();
        for (path, bytes) in extra {
            let file = folder.join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(file, bytes).unwrap();
        }
    }

    fn clean_env() -> Environment {
        Environment::new()
    }

    fn with_failing_entry_type<T>(name: &str, run: impl FnOnce() -> T) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_ENTRY_TYPE.with(|slot| *slot.borrow_mut() = None);
            }
        }
        FAIL_ENTRY_TYPE.with(|slot| *slot.borrow_mut() = Some(name.to_owned()));
        let _reset = Reset;
        run()
    }

    fn service(root: &Path) -> Arc<MarketplaceService> {
        let home = root.join("box");
        let account = root.join("home");
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::create_dir_all(&account).unwrap();
        std::fs::write(home.join("box/opencode.json"), "{}").unwrap();
        let config = ConfigPaths::for_home(&home, false);
        let skills = Arc::new(SkillStore::for_home(&home, &account));
        let library = Arc::new(SkillLibrary::for_store(&skills));
        let vault = VaultResident::new_fixture(&home, account.clone(), &account, Some("Test".into()));
        let installs = Arc::new(InstallationsStore::new(&home, &account, None, skills.clone(), config.clone()));
        let connections = Arc::new(Connections::new(installs.clone(), vault.clone(), config.clone(), "Test".into()));
        Arc::new(MarketplaceService::new(
            &home,
            &account,
            false,
            "Test".into(),
            Arc::new(CatalogStore::new(&home, &account)),
            installs,
            connections,
            skills,
            library,
            config,
            Arc::new(StandalonePeers),
        ))
    }

    #[test]
    fn scan_lists_only_installed_agents_and_only_their_skill_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        write_skill(&account.join(".claude/skills/claude-skill"), "claude-skill", "From Claude", &[("notes.txt", b"claude")]);
        write_skill(
            &account.join(".claude/skills/synced/bucket/plugin-skill"),
            "plugin-skill",
            "Synced plugin",
            &[("notes.txt", b"plugin")],
        );
        write_skill(&account.join(".codex/skills/codex-skill"), "codex-skill", "From Codex", &[]);
        write_skill(&account.join(".cursor/skills/cursor-skill"), "cursor-skill", "From Cursor", &[]);
        // A skill elsewhere in the agent's home, not in its skills folder.
        write_skill(&account.join(".claude/elsewhere/outside-skill"), "outside-skill", "Outside", &[]);
        write_skill(&tmp.path().join("random/random-skill"), "random-skill", "Random", &[]);

        let agents = scan_local(&home, &account, None, &[AgentKind::Claude, AgentKind::Antigravity], &clean_env()).unwrap();
        assert_eq!(agents.iter().map(|agent| agent.kind).collect::<Vec<_>>(), [AgentKind::Claude, AgentKind::Antigravity]);
        let claude = &agents[0];
        assert_eq!(
            claude.skills.iter().map(|skill| (skill.id.as_str(), skill.name.as_str(), skill.synced)).collect::<Vec<_>>(),
            [("claude-skill", "claude-skill", false), ("plugin-skill", "plugin-skill", true)]
        );
        assert!(claude.skills.iter().all(|skill| !skill.name.contains("codex") && !skill.name.contains("cursor") && !skill.name.contains("outside") && !skill.name.contains("random")));
        assert!(agents[1].skills.is_empty(), "an installed agent with no skills is still listed");
    }

    #[cfg(unix)]
    #[test]
    fn scan_does_not_follow_links_out_of_the_agents_folder() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        let outside = tmp.path().join("outside");
        write_skill(&outside.join("linked-skill"), "linked-skill", "Outside", &[("secret.txt", b"secret")]);
        let skills = account.join(".claude/skills");
        std::fs::create_dir_all(&skills).unwrap();
        // A linked skill folder is not entered.
        symlink(outside.join("linked-skill"), skills.join("linked-skill")).unwrap();
        // A real skill folder carrying a link to a file outside is not read.
        let escaping = skills.join("escaping-skill");
        write_skill(&escaping, "escaping-skill", "Escaping", &[]);
        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
        symlink(outside.join("secret.txt"), escaping.join("secret.txt")).unwrap();
        let linked = skills.join("linked-readme");
        std::fs::create_dir_all(&linked).unwrap();
        symlink(outside.join("linked-skill/SKILL.md"), linked.join("SKILL.md")).unwrap();
        // A real skill stays listed.
        write_skill(&skills.join("real-skill"), "real-skill", "Real", &[]);

        let agents = scan_local(&home, &account, None, &[AgentKind::Claude], &clean_env()).unwrap();
        let listed: Vec<_> = agents[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect();
        assert_eq!(
            listed,
            [
                ("escaping-skill", ImportState::ContainsLink),
                ("linked-readme", ImportState::ContainsLink),
                ("linked-skill", ImportState::Linked),
                ("real-skill", ImportState::Ready),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_nested_skill_cannot_be_copied_through_a_replaced_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let account = tmp.path().join("home");
        let group = account.join(".cursor/skills/group");
        let outside = tmp.path().join("outside");
        write_skill(&group.join("notes"), "notes", "Original", &[]);
        write_skill(&outside.join("notes"), "notes", "Outside", &[("private.txt", b"private")]);
        let agents = scan_local(&tmp.path().join("box"), &account, None, &[AgentKind::Cursor], &clean_env()).unwrap();
        let source = &agents[0].skills[0];
        assert_eq!(source.package().unwrap().files.len(), 1);
        std::fs::rename(&group, tmp.path().join("original")).unwrap();
        std::os::unix::fs::symlink(&outside, &group).unwrap();
        assert!(source.package().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn scan_lists_a_linked_skills_folder_and_too_large_skills_as_cannot_import() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        let outside = tmp.path().join("outside-skills");
        write_skill(&outside.join("outside-skill"), "outside-skill", "Outside", &[]);
        std::fs::create_dir_all(account.join(".claude")).unwrap();
        symlink(&outside, account.join(".claude/skills")).unwrap();

        let cursor = account.join(".cursor/skills");
        let many = cursor.join("many-files");
        write_skill(&many, "many-files", "Many", &[]);
        for index in 0..kuvo_store::skills::SKILL_FILES {
            std::fs::write(many.join(format!("file-{index}.txt")), b"x").unwrap();
        }
        let big = vec![b'x'; kuvo_store::skills::SKILL_BYTES];
        write_skill(&cursor.join("big-file"), "big-file", "Big", &[("notes.txt", &big)]);
        write_skill(&cursor.join("real-skill"), "real-skill", "Real", &[]);

        let agents = scan_local(&home, &account, None, &[AgentKind::Claude, AgentKind::Cursor], &clean_env()).unwrap();
        assert_eq!(agents[0].skills.len(), 1);
        assert_eq!(agents[0].skills[0].name, "~/.claude/skills");
        assert_eq!(agents[0].skills[0].state, ImportState::Linked);
        let states: BTreeMap<_, _> = agents[1].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect();
        assert_eq!(states.get("many-files"), Some(&ImportState::TooLarge));
        assert_eq!(states.get("big-file"), Some(&ImportState::TooLarge));
        assert_eq!(states.get("real-skill"), Some(&ImportState::Ready));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scan_puts_cannot_import_skills_in_blocked_not_skills() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let outside = tmp.path().join("outside");
        write_skill(&outside.join("linked-notes"), "linked-notes", "Linked", &[]);
        let root = tmp.path().join("home/.cursor/skills");
        write_skill(&root.join("real-notes"), "real-notes", "Real", &[]);
        symlink(outside.join("linked-notes"), root.join("linked-notes")).unwrap();
        let (status, scanned) = scan(&svc).await;
        assert_eq!(status, 200, "{scanned}");
        let cursor = scanned["agents"].as_array().unwrap().iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        assert_eq!(
            cursor["skills"].as_array().unwrap().iter().map(|skill| skill["id"].as_str()).collect::<Vec<_>>(),
            [Some("real-notes")]
        );
        assert!(cursor["skills"][0].get("state").is_none());
        assert_eq!(cursor["blocked"], json!([{ "name": "linked-notes", "title": "Linked notes", "state": "linked" }]));
    }

    #[cfg(unix)]
    #[test]
    fn scan_skips_an_unreadable_folder_and_lists_it_as_cannot_import() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        let skills = account.join(".cursor/skills");
        write_skill(&skills.join("real-skill"), "real-skill", "Real", &[]);
        let locked = skills.join("locked-folder");
        write_skill(&locked, "locked-folder", "Locked", &[]);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = scan_local(&home, &account, None, &[AgentKind::Cursor], &clean_env());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agents = result.expect("one unreadable folder must not fail the whole scan");
        let states: BTreeMap<_, _> = agents[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect();
        assert_eq!(states.get("real-skill"), Some(&ImportState::Ready));
        assert_eq!(states.get("locked-folder"), Some(&ImportState::Unreadable));
    }

    #[cfg(unix)]
    #[test]
    fn scan_lists_an_unreadable_skills_root_and_continues() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        write_skill(&account.join(".claude/skills/claude-skill"), "claude-skill", "Claude", &[]);
        let locked = account.join(".cursor/skills");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = scan_local(&home, &account, None, &[AgentKind::Claude, AgentKind::Cursor], &clean_env());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agents = result.expect("an unreadable root must not fail the scan");
        assert_eq!(agents[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect::<Vec<_>>(), [("claude-skill", ImportState::Ready)]);
        assert_eq!(agents[1].skills.len(), 1);
        assert_eq!(agents[1].skills[0].name, "~/.cursor/skills");
        assert_eq!(agents[1].skills[0].state, ImportState::Unreadable);
    }

    #[test]
    fn scan_lists_an_entry_whose_type_cannot_be_read_as_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        let skills = account.join(".cursor/skills");
        write_skill(&skills.join("real-skill"), "real-skill", "Real", &[]);
        std::fs::create_dir_all(skills.join("top-mystery")).unwrap();
        std::fs::create_dir_all(skills.join("group/nested-mystery")).unwrap();
        let top = with_failing_entry_type("top-mystery", || scan_local(&home, &account, None, &[AgentKind::Cursor], &clean_env())).unwrap();
        assert_eq!(
            top[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect::<Vec<_>>(),
            [("real-skill", ImportState::Ready), ("top-mystery", ImportState::Unreadable)]
        );
        let nested = with_failing_entry_type("nested-mystery", || scan_local(&home, &account, None, &[AgentKind::Cursor], &clean_env())).unwrap();
        assert_eq!(
            nested[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect::<Vec<_>>(),
            [("nested-mystery", ImportState::Unreadable), ("real-skill", ImportState::Ready)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn scan_lists_a_skill_folder_it_cannot_open_as_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("box");
        let account = tmp.path().join("home");
        let locked = account.join(".cursor/skills/locked-skill");
        write_skill(&locked, "locked-skill", "Locked", &[]);
        let no_search = account.join(".cursor/skills/no-search");
        write_skill(&no_search, "no-search", "Locked", &[]);
        std::fs::set_permissions(&no_search, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o111)).unwrap();
        let result = scan_local(&home, &account, None, &[AgentKind::Cursor], &clean_env());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&no_search, std::fs::Permissions::from_mode(0o755)).unwrap();
        let agents = result.expect("a skill folder that can't be opened must not fail the scan");
        let states: BTreeMap<_, _> = agents[0].skills.iter().map(|skill| (skill.id.as_str(), skill.state)).collect();
        assert_eq!(states.get("locked-skill"), Some(&ImportState::Unreadable));
        assert_eq!(states.get("no-search"), Some(&ImportState::Unreadable));
    }

    #[cfg(unix)]
    #[test]
    fn installed_agents_are_found_by_their_own_programs_and_cursor_folder() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["claude", "opencode"] {
            let file = bin.join(name);
            std::fs::write(&file, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut env = Environment::new();
        env.insert("PATH".into(), bin.into_os_string());
        env.insert("KUVO_TEST_PATH_ONLY".into(), "1".into());
        let account = tmp.path().join("home");
        std::fs::create_dir_all(account.join(".cursor")).unwrap();
        let cursor = account.join(".cursor");
        let installed = installed_agents_with(&account, &env, &|path: &Path| path == cursor);
        assert_eq!(installed, [AgentKind::Claude, AgentKind::Cursor, AgentKind::OpenCode]);
        assert_eq!(
            installed_agents_with(&account, &env, &|_| false),
            [AgentKind::Claude, AgentKind::OpenCode]
        );
    }

    #[tokio::test]
    async fn an_over_limit_skill_has_a_refusal_and_no_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let source = tmp.path().join("home/.cursor/skills/notes");
        write_skill(&source, "notes", "Writes notes", &[]);
        let extra = std::fs::File::create(source.join("sample.bin")).unwrap();
        extra.set_len(kuvo_store::skills::SKILL_BYTES as u64 + 1).unwrap();
        drop(extra);
        let (status, found) = scan(&svc).await;
        assert_eq!(status, 200);
        let agent = found["agents"].as_array().unwrap().iter().find(|a| a["id"] == "cursor").unwrap();
        assert_eq!(agent["skills"], json!([]));
        let blocked = &agent["blocked"][0];
        assert_eq!(blocked["name"], "notes");
        assert_eq!(blocked["state"], "tooLarge");
        assert!(blocked["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
        assert!(!svc.skills.skills_dir.join("notes").exists());
    }

    #[tokio::test]
    async fn import_five_mib_with_many_files() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let source = tmp.path().join("home/.cursor/skills/notes");
        write_skill(&source, "notes", "Writes notes", &[]);
        for index in 0..128u8 {
            std::fs::write(source.join(format!("{index}.bin")), vec![index; 40 * 1024]).unwrap();
        }
        let (status, out) = apply(&svc, json!({"picks":[{"agent":"cursor","skill":"notes"}]})).await;
        assert_eq!(status, 200);
        assert_eq!(out["copied"][0]["name"], "notes", "{out}");
        let mut copied = walk_bytes(&svc.skills.skills_dir.join("notes"));
        copied.remove(Path::new(".kuvo-marketplace.json"));
        assert!(copied == walk_bytes(&source));
    }

    #[tokio::test]
    async fn copy_imports_the_chosen_skill_with_the_original_untouched_byte_for_byte() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        // Cursor is installed by its own folder here, whatever programs this test machine has.
        let source = tmp.path().join("home/.cursor/skills/notes");
        let binary: &[u8] = &[0, 1, 2, 159, 254, 10, 13];
        write_skill(&source, "notes", "Writes notes", &[("scripts/data.bin", binary), ("docs/help.md", b"# Help\n")]);
        let before: BTreeMap<PathBuf, Vec<u8>> = walk_bytes(&source);
        let source_mtime = std::fs::metadata(source.join("SKILL.md")).unwrap().modified().unwrap();

        let (status, scan) = scan(&svc).await;
        assert_eq!(status, 200, "{scan}");
        let agents = scan["agents"].as_array().unwrap();
        let cursor = agents.iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        assert_eq!(cursor["skills"][0]["id"], "notes");
        assert_eq!(cursor["skills"][0]["clash"], false);

        let (status, out) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "notes" }] })).await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(out["copied"], json!([{ "agent": "cursor", "source": "Grok Build", "name": "notes", "title": "Notes", "from": "notes" }]));
        assert_eq!(out["skipped"], json!([]));
        assert_eq!(out["failed"], json!([]));
        let destination = tmp.path().join("box/config/opencode/skills/notes");
        let mut copied = walk_bytes(&destination);
        copied.remove(Path::new(".kuvo-marketplace.json"));
        assert_eq!(copied, before, "the copy has the same files byte for byte");
        assert_eq!(walk_bytes(&source), before, "the original is untouched");
        assert_eq!(std::fs::metadata(source.join("SKILL.md")).unwrap().modified().unwrap(), source_mtime);
        let state = svc.installations.read().unwrap();
        assert!(state.skills.iter().any(|skill| skill.name == "notes" && skill.origin == "folder"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_skill_with_a_hard_linked_file_imports_fine() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let shared = tmp.path().join("shared.txt");
        std::fs::write(&shared, b"shared bytes").unwrap();
        let source = tmp.path().join("home/.cursor/skills/hardlinked-notes");
        write_skill(&source, "hardlinked-notes", "Notes", &[]);
        std::fs::hard_link(&shared, source.join("shared.txt")).unwrap();
        let (status, scan) = scan(&svc).await;
        assert_eq!(status, 200, "{scan}");
        let cursor = scan["agents"].as_array().unwrap().iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        assert_eq!(cursor["skills"][0]["id"], "hardlinked-notes");
        let (status, out) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "hardlinked-notes" }] })).await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(out["copied"][0]["name"], "hardlinked-notes");
        assert_eq!(
            std::fs::read(tmp.path().join("box/config/opencode/skills/hardlinked-notes/shared.txt")).unwrap(),
            b"shared bytes"
        );
    }

    #[tokio::test]
    async fn clash_keep_both_renames_skip_copies_nothing_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let existing_md = b"---\nname: frontend-design\ndescription: Existing Kuvo skill\n---\n\nKeep this.\n";
        let existing = InstalledSkill {
            name: "frontend-design".into(),
            files: vec![pack_file("SKILL.md", existing_md)],
            origin: "created".into(),
            source: None,
            version: None,
        };
        assert_eq!(svc.save("save-skill", json!({ "skill": existing, "was": null }), &[]).await.0, 200);
        let kuvo_folder = tmp.path().join("box/config/opencode/skills/frontend-design");
        assert_eq!(std::fs::read(kuvo_folder.join("SKILL.md")).unwrap(), existing_md);

        let source = tmp.path().join("home/.cursor/skills/frontend-design");
        write_skill(&source, "frontend-design", "Grok Build's version", &[("theme.txt", b"blue")]);
        let source_before = walk_bytes(&source);
        let (status, scan) = scan(&svc).await;
        assert_eq!(status, 200, "{scan}");
        let cursor = scan["agents"].as_array().unwrap().iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        let skill = &cursor["skills"][0];
        assert_eq!((skill["clash"].as_bool(), skill["alternative"].as_str()), (Some(true), Some("frontend-design-cursor")));

        // Without a choice, a clash is refused and nothing is overwritten.
        let (status, refused) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design" }] })).await;
        assert_eq!(status, 409, "{refused}");
        assert_eq!(std::fs::read(kuvo_folder.join("SKILL.md")).unwrap(), existing_md);
        assert!(!tmp.path().join("box/config/opencode/skills/frontend-design-cursor").exists());

        // Skip copies nothing at all.
        let (status, skipped) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design", "choice": "skip" }] })).await;
        assert_eq!(status, 200, "{skipped}");
        assert_eq!(skipped["copied"], json!([]));
        assert_eq!(skipped["skipped"], json!([{ "agent": "cursor", "source": "Grok Build", "name": "frontend-design" }]));
        assert_eq!(std::fs::read(kuvo_folder.join("SKILL.md")).unwrap(), existing_md);
        assert!(!tmp.path().join("box/config/opencode/skills/frontend-design-cursor").exists());

        // Keep Both adds the copy under the new name; the existing and original stay as they were.
        let (status, kept) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design", "choice": "keepBoth" }] })).await;
        assert_eq!(status, 200, "{kept}");
        assert_eq!(
            kept["copied"],
            json!([{ "agent": "cursor", "source": "Grok Build", "name": "frontend-design-cursor", "title": "Frontend design cursor", "from": "frontend-design" }])
        );
        assert_eq!(std::fs::read(kuvo_folder.join("SKILL.md")).unwrap(), existing_md);
        assert_eq!(walk_bytes(&source), source_before);
        let renamed = tmp.path().join("box/config/opencode/skills/frontend-design-cursor");
        let renamed_md = std::fs::read_to_string(renamed.join("SKILL.md")).unwrap();
        assert!(renamed_md.contains("name: frontend-design-cursor\n"), "{renamed_md}");
        assert!(renamed_md.contains("Instructions for frontend-design."), "{renamed_md}");
        assert_eq!(std::fs::read(renamed.join("theme.txt")).unwrap(), b"blue");

        // A second import never writes over the skill now living under either name.
        let (status, again) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design", "choice": "skip" }] })).await;
        assert_eq!(status, 200, "{again}");
        assert_eq!(std::fs::read(kuvo_folder.join("SKILL.md")).unwrap(), existing_md);
        assert_eq!(std::fs::read(renamed.join("SKILL.md")).unwrap(), renamed_md.as_bytes());
    }

    #[tokio::test]
    async fn a_skill_windows_cannot_keep_is_refused_only_when_it_is_added() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let with = |name: &str, files: &[&str]| {
            let mut skill = saved_skill(name, format!("---\nname: {name}\ndescription: Notes\n---\n\nWrite.\n").as_bytes());
            skill.files.extend(files.iter().map(|path| pack_file(path, b"x")));
            skill
        };
        for (files, said) in [
            (&["why?.md"][..], "“why?.md”"), (&["docs/a:b.md"], "“docs/a:b.md”"), (&["con.txt"], "“con.txt”"), (&["docs./a.md"], "“docs./a.md”"),
            (&["docs/Read.md", "docs/read.md"], "“docs/Read.md” and “docs/read.md” are the same file"),
        ] {
            let (status, answer) = svc.save("save-skill", json!({ "skill": with("notes", files), "rejectTaken": true }), &[]).await;
            assert_eq!(status, 422, "{answer}");
            let words = answer["message"].as_str().unwrap();
            assert!(words.starts_with("This skill can’t be added: ") && words.contains(said), "{words}");
        }
        assert!(svc.read_state().unwrap().skills.is_empty());
        assert_eq!(svc.save("save-skill", json!({ "skill": with("notes", &["docs/console.md", "a b.txt"]) }), &[]).await.0, 200);

        // One an earlier version added keeps working, and updates, whatever its files are called.
        let old = with("old", &["docs/Read.md", "docs/read.md"]);
        let mut state = svc.read_state().unwrap();
        state.skills.push(old.clone());
        assert!(matches!(svc.installations.save(|_| Ok(state.clone())).await, crate::marketplace::routes::SaveOutcome::Saved { .. }));
        let update = with("old", &["docs/Read.md", "docs/read.md", "docs/new.md"]);
        let (status, answer) = svc.save("save-skill", json!({ "skill": update, "was": skill_revision(&old) }), &[]).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(svc.read_state().unwrap().skills.iter().find(|skill| skill.name == "old").unwrap().files.len(), 4);
    }

    // (A Windows disk can't hold such a skill to begin with.)
    #[cfg(unix)]
    #[tokio::test]
    async fn one_skill_windows_cannot_keep_does_not_hold_back_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let skills = tmp.path().join("home/.cursor/skills");
        write_skill(&skills.join("asks"), "asks", "Asks", &[("why?.md", b"x")]);
        write_skill(&skills.join("notes"), "notes", "Notes", &[]);
        let (status, out) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "asks" }, { "agent": "cursor", "skill": "notes" }] })).await;
        assert_eq!((status, &out["copied"][0]["name"], &out["failed"][0]["name"]), (200, &json!("notes"), &json!("asks")), "{out}");
        assert!(out["failed"][0]["reason"].as_str().unwrap().contains("“why?.md”"), "{out}");
    }

    async fn scan(svc: &MarketplaceService) -> (u16, Value) {
        svc.skill_import_scan_with_env(clean_env()).await
    }

    async fn apply(svc: &MarketplaceService, body: Value) -> (u16, Value) {
        svc.skill_import_apply_with_env(&body, clean_env()).await
    }

    fn saved_skill(name: &str, markdown: &[u8]) -> InstalledSkill {
        InstalledSkill {
            name: name.into(),
            files: vec![pack_file("SKILL.md", markdown)],
            origin: "created".into(),
            source: None,
            version: None,
        }
    }

    #[tokio::test]
    async fn recently_deleted_skill_name_is_a_clash_and_survives_keep_both() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let existing = saved_skill(
            "frontend-design",
            b"---\nname: frontend-design\ndescription: Deleted yesterday\n---\n\nKeep this.\n",
        );
        let was = skill_revision(&existing);
        assert_eq!(svc.save("save-skill", json!({ "skill": existing, "was": null }), &[]).await.0, 200);
        let (status, removed) = svc
            .save("remove-skill-everywhere", json!({ "id": "frontend-design", "was": was, "managed": true }), &[])
            .await;
        assert_eq!(status, 200, "{removed}");
        assert!(svc.installations.read().unwrap().removed_skills.iter().flatten().any(|r| r.name == "frontend-design" && r.restored != Some(true)));

        let source = tmp.path().join("home/.cursor/skills/frontend-design");
        write_skill(&source, "frontend-design", "Grok Build's version", &[]);
        let (status, scanned) = scan(&svc).await;
        assert_eq!(status, 200, "{scanned}");
        let cursor = scanned["agents"].as_array().unwrap().iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        let skill = &cursor["skills"][0];
        assert_eq!((skill["clash"].as_bool(), skill["alternative"].as_str()), (Some(true), Some("frontend-design-cursor")), "a deleted name still needs a decision");

        // Without a decision it is refused, and nothing is overwritten or un-deleted.
        let (status, refused) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design" }] })).await;
        assert_eq!(status, 409, "{refused}");
        assert!(!tmp.path().join("box/config/opencode/skills/frontend-design-cursor").exists());

        // Keep Both copies under the new name and leaves the deletion record to restore later.
        let (status, kept) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design", "choice": "keepBoth" }] })).await;
        assert_eq!(status, 200, "{kept}");
        assert_eq!(kept["copied"][0]["name"], "frontend-design-cursor");
        let state = svc.installations.read().unwrap();
        assert!(state.skills.iter().any(|s| s.name == "frontend-design-cursor"));
        assert!(!state.skills.iter().any(|s| s.name == "frontend-design"));
        let record = state.removed_skills.iter().flatten().find(|r| r.name == "frontend-design").expect("the deletion record stays");
        assert_eq!(record.restored, None);
    }

    #[tokio::test]
    async fn two_picks_with_the_same_name_are_both_added_under_names_of_their_own() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        assert_eq!(
            svc.save("save-skill", json!({ "skill": saved_skill("frontend-design", b"---\nname: frontend-design\n---\n\nOld.\n"), "was": null }), &[])
                .await
                .0,
            200
        );
        // Keep Both renames the first to frontend-design-cursor, the name the second already has.
        write_skill(&tmp.path().join("home/.cursor/skills/frontend-design"), "frontend-design", "First", &[]);
        write_skill(&tmp.path().join("home/.cursor/skills/frontend-design-cursor"), "frontend-design-cursor", "Second", &[]);
        let (status, done) = apply(
            &svc,
            json!({ "picks": [
                { "agent": "cursor", "skill": "frontend-design", "choice": "keepBoth" },
                { "agent": "cursor", "skill": "frontend-design-cursor" },
            ] }),
        )
        .await;
        assert_eq!(status, 200, "{done}");
        let names: Vec<&str> = done["copied"].as_array().unwrap().iter().map(|copied| copied["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["frontend-design-cursor", "frontend-design-cursor-cursor"]);
        let kept = |name: &str| std::fs::read_to_string(tmp.path().join(format!("box/config/opencode/skills/{name}/SKILL.md"))).unwrap();
        assert!(kept("frontend-design-cursor").contains("First") && kept("frontend-design-cursor-cursor").contains("Second"));
    }

    #[tokio::test]
    async fn keep_both_when_the_suffix_is_taken_gets_the_next_free_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        for name in ["frontend-design", "frontend-design-cursor"] {
            let markdown = format!("---\nname: {name}\n---\n\nExisting {name}.\n");
            assert_eq!(
                svc.save("save-skill", json!({ "skill": saved_skill(name, markdown.as_bytes()), "was": null }), &[]).await.0,
                200
            );
        }
        write_skill(&tmp.path().join("home/.cursor/skills/frontend-design"), "frontend-design", "Cursor's version", &[]);
        let (status, scanned) = scan(&svc).await;
        assert_eq!(status, 200, "{scanned}");
        let cursor = scanned["agents"].as_array().unwrap().iter().find(|agent| agent["id"] == "cursor").expect("Grok Build is installed");
        assert_eq!(cursor["skills"][0]["alternative"], "frontend-design-cursor-2");
        let (status, kept) = apply(&svc, json!({ "picks": [{ "agent": "cursor", "skill": "frontend-design", "choice": "keepBoth" }] })).await;
        assert_eq!(status, 200, "{kept}");
        assert_eq!(kept["copied"][0]["name"], "frontend-design-cursor-2");
        let renamed = tmp.path().join("box/config/opencode/skills/frontend-design-cursor-2/SKILL.md");
        assert!(std::fs::read_to_string(renamed).unwrap().contains("name: frontend-design-cursor-2\n"));
        assert!(tmp.path().join("box/config/opencode/skills/frontend-design-cursor/SKILL.md").is_file());
    }

    #[tokio::test]
    async fn partial_batch_answers_with_copied_skills_and_the_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path());
        let long = "A".repeat(1800);
        let alpha_source = tmp.path().join("home/.cursor/skills/alpha");
        let beta_source = tmp.path().join("home/.cursor/skills/beta");
        let gamma_source = tmp.path().join("home/.cursor/skills/gamma");
        write_skill(&alpha_source, "alpha", &long, &[]);
        write_skill(&beta_source, "beta", &long, &[]);
        write_skill(&gamma_source, "gamma", &long, &[]);
        // Fill the manifest budget with actual removal records. Leave room
        // for one compact file reference, irrespective of Markdown length.
        let max = crate::marketplace::installations::MAX_BYTES;
        let mut state = Installations::default();
        state.removed_apps = (0..((max - 290) / 67)).map(|i| format!("{i:064}")).collect();
        let marketplace = tmp.path().join("box/box/marketplace");
        std::fs::create_dir_all(&marketplace).unwrap();
        let bytes = serde_json::to_vec(&serde_json::to_value(&state).unwrap()).unwrap();
        assert!(bytes.len() <= max);
        std::fs::write(marketplace.join("standalone-v1.json"), bytes).unwrap();

        let (status, out) = apply(
            &svc,
            json!({ "picks": [
                { "agent": "cursor", "skill": "alpha" },
                { "agent": "cursor", "skill": "beta" },
                { "agent": "cursor", "skill": "gamma" },
            ] }),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(out["copied"], json!([{ "agent": "cursor", "source": "Grok Build", "name": "alpha", "title": "Alpha", "from": "alpha" }]));
        assert_eq!(out["failed"].as_array().unwrap().len(), 1);
        assert_eq!(out["failed"][0]["agent"], "cursor");
        assert_eq!(out["failed"][0]["source"], "Grok Build");
        assert_eq!(out["failed"][0]["name"], "beta");
        assert!(out["failed"][0]["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
        assert_eq!(out["notTried"], json!([{ "agent": "cursor", "source": "Grok Build", "name": "gamma" }]));
        assert_eq!(out["skipped"], json!([]));
        let saved = svc.installations.read().unwrap();
        assert!(saved.skills.iter().any(|skill| skill.name == "alpha"));
        assert!(!saved.skills.iter().any(|skill| skill.name == "beta"));
        assert!(!saved.skills.iter().any(|skill| skill.name == "gamma"));
        assert!(tmp.path().join("box/config/opencode/skills/alpha/SKILL.md").is_file());
        assert!(!tmp.path().join("box/config/opencode/skills/beta").exists());
        assert!(!tmp.path().join("box/config/opencode/skills/gamma").exists());
        drop(saved);
        assert!(std::fs::metadata(marketplace.join("standalone-v1.json")).unwrap().len() <= max as u64);
    }

    fn walk_bytes(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(root: &Path, folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    visit(root, &path, found);
                } else {
                    found.insert(path.strip_prefix(root).unwrap().to_owned(), std::fs::read(&path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        visit(folder, folder, &mut found);
        found
    }
}
