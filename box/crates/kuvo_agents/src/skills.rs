//! Kuvo-owned skills, frozen into complete sets at the start of a turn. Native
//! account and project skill folders are never scanned or copied here.
use crate::{
    permissions::{Effect, Rule, matches_glob},
    session::{PermissionAsk, Preflight, TurnSink},
};
use kuvo_store::{
    files,
    home::Home,
    settings,
    skills::{CLAUDE_SKILL_PLUGIN, skill_about},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

use kuvo_store::skills::{SKILL_BYTES as MAX_BYTES, SKILL_FILES as MAX_FILES};

#[derive(Clone)]
struct SkillFile {
    bytes: Vec<u8>,
    permissions: fs::Permissions,
}
type Files = BTreeMap<PathBuf, SkillFile>;

#[derive(Clone)]
struct Skill {
    folder: PathBuf,
    name: String,
    delivery_name: String,
    stamp: String,
}

#[derive(Clone, Default)]
pub(crate) struct SkillSet {
    enabled: Vec<Skill>,
    global_enabled: Vec<Skill>,
    /// Original SKILL.md paths, for agents that support explicit disable rules.
    pub disabled: Vec<PathBuf>,
    /// Skills removed in Marketplace, by name: an agent that finds skills of its own (Claude
    /// Code's built-in ones, ~/.claude/skills) is told to leave them out too.
    pub removed: std::collections::BTreeSet<String>,
}

pub(crate) async fn for_turn(
    home: &Home,
    directory: &Path,
    sink: &dyn TurnSink,
) -> io::Result<SkillSet> {
    sweep(home).await;
    let home = home.clone();
    let directory = directory.to_owned();
    let (skills, rules, scope, removed) = tokio::task::spawn_blocking(move || {
        let global = settings::value(home.root(), kuvo_os::mac_box::mac_home(home.root()))?;
        let rules: Vec<Rule> = global["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect();
        let scope = fs::read(directory.join(".kuvo-marketplace.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|scope| scope["skills"].as_array().cloned());
        Ok::<_, io::Error>((
            discover(home.root())?,
            rules,
            scope,
            removed_names(home.root())?,
        ))
    })
    .await??;
    let mut result = SkillSet {
        removed: removed.clone(),
        ..SkillSet::default()
    };
    for skill in skills {
        let folder_name = skill
            .folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let denied = [&skill.name[..], folder_name].into_iter().any(|name| {
            if removed.contains(name) {
                return true;
            }
            rules
                .iter()
                .any(|rule| rule.effect == Effect::Deny && matches_glob(&rule.action, "skill") && matches_glob(&rule.resource, name))
        });
        if !denied {
            result.global_enabled.push(skill.clone());
        }
        let outside_scope = skill.folder.join(".kuvo-marketplace.json").is_file()
            && scope
                .as_ref()
                .is_some_and(|names| !names.iter().any(|name| name == &skill.name));
        if denied || outside_scope {
            result.disabled.push(skill.folder.join("SKILL.md"));
            continue;
        }
        let mut resources = vec![skill.name.clone()];
        if folder_name != skill.name {
            resources.push(folder_name.to_owned());
        }
        let asked = sink
            .preflight(
                PermissionAsk {
                    id: String::new(),
                    tool_call_id: None,
                    action: "skill".into(),
                    resources,
                    save: Vec::new(),
                    message: None,
                    metadata: Default::default(),
                    already_weighed: false,
                    unclassified: false,
                },
                false,
            )
            .await?;
        if asked == Preflight::Deny {
            result.disabled.push(skill.folder.join("SKILL.md"));
        } else {
            result.enabled.push(skill);
        }
    }
    Ok(result)
}

/// A change of Kuvo's own skills or their global rules changes OpenCode's
/// settings generation. Project/session rules are applied by the engine.
pub(crate) async fn native_fingerprint(home: &Home) -> io::Result<Option<String>> {
    let home = home.clone();
    tokio::task::spawn_blocking(move || {
        let skills = discover(home.root())?;
        let global = settings::value(home.root(), kuvo_os::mac_box::mac_home(home.root()))?;
        let rules: Vec<_> = global["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| {
                v["action"]
                    .as_str()
                    .is_some_and(|action| matches_glob(action, "skill"))
            })
            .collect();
        let removed = removed_names(home.root())?;
        if skills.is_empty() && rules.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        let rows: Vec<_> = skills
            .iter()
            .map(|s| (&s.folder, &s.delivery_name, &s.stamp))
            .collect();
        Ok(Some(hex::encode(Sha256::digest(serde_json::to_vec(&(
            rows, rules, removed,
        ))?))))
    })
    .await?
}

/// What every agent is told, the same for each, where the user added skills in Kuvo that it may
/// use on this computer (not removed, not switched off here). Their names and descriptions are
/// in the agent's own list of skills, so they aren't said again.
pub const SKILLS_TOLD: &str = "The user added skills in Kuvo Code for work like this: when one fits the task, use it without being asked, before you call the work done.";

/// A read of one of the skills Kuvo delivers (its SKILL.md): the skill's name, for the step that
/// says it was used, for agents that load a skill by reading it rather than with a tool of their
/// own (Grok Build, Antigravity).
pub(crate) fn read_skill(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let (folder, name) = path.strip_suffix("/SKILL.md")?.rsplit_once('/')?;
    let delivered = folder.ends_with("skills")
        && (folder.contains("/agents/skills/") || folder.ends_with("/profile/config/skills"));
    (delivered && kuvo_store::skills::safe_name(name)).then(|| name.to_owned())
}

/// `SKILLS_TOLD`, where there's a skill for it; none without.
pub fn told(home: &Path) -> Option<&'static str> {
    (!kuvo_store::skills::usable(home).is_empty()).then_some(SKILLS_TOLD)
}

fn removed_names(home: &Path) -> io::Result<std::collections::BTreeSet<String>> {
    match files::read(&home.join("box/marketplace/removed-skills.json"))? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(Into::into),
        None => Ok(Default::default()),
    }
}

/// Read bounded regular files only: a link in a Kuvo skill must not turn into
/// an implicit copy of a tool's native skills or any other outside files.
fn discover(home: &Path) -> io::Result<Vec<Skill>> {
    let root = kuvo_store::skills::store(home);
    if !kuvo_store::skills::plain_store_root(home, &root) {
        return Ok(Vec::new());
    }

    fn visit(root: &Path, depth: usize, skills: &mut Vec<Skill>) -> io::Result<()> {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let Some(base) = entry
                .file_name()
                .to_str()
                .filter(|name| safe_name(name))
                .map(str::to_owned)
            else {
                continue;
            };
            if !kuvo_store::skills::real_directory(&fs::symlink_metadata(entry.path())?) {
                continue;
            }
            let folder = entry.path();
            if !folder.join("SKILL.md").is_file() {
                if depth > 0 {
                    visit(&folder, depth - 1, skills)?;
                }
                continue;
            }
            let Ok(files) = read_files(&folder) else {
                continue;
            };
            let Some(readme) = files.get(Path::new("SKILL.md")) else {
                continue;
            };
            let name = skill_about(&String::from_utf8_lossy(&readme.bytes))
                .name
                .filter(|name| safe_name(name))
                .unwrap_or(base);
            let stamp = fingerprint(&files);
            skills.push(Skill {
                folder,
                name,
                delivery_name: String::new(),
                stamp,
            });
        }
        Ok(())
    }
    let mut skills = Vec::new();
    visit(&root, 7, &mut skills)?;
    skills.sort_by(|a, b| a.folder.cmp(&b.folder));
    let names = kuvo_store::skills::delivery_names(skills.iter().map(|skill| skill.name.as_str()));
    for (skill, name) in skills.iter_mut().zip(names) {
        skill.delivery_name = name;
    }
    Ok(skills)
}

fn read_files(folder: &Path) -> io::Result<Files> {
    fn visit(
        root: &Path,
        relative: &Path,
        depth: usize,
        total: &mut usize,
        files: &mut Files,
    ) -> io::Result<()> {
        if depth > 12 {
            return Err(io::Error::other("Skill is nested too deeply."));
        }
        for entry in fs::read_dir(root.join(relative))? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = relative.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir()
                && kuvo_store::skills::real_directory(&fs::symlink_metadata(entry.path())?)
            {
                visit(root, &path, depth + 1, total, files)?;
            } else if kind.is_file() {
                if files.len() >= MAX_FILES {
                    return Err(io::Error::other("Skill is too large to deliver."));
                }
                let file = read_file(&entry.path(), MAX_BYTES - *total)?;
                *total += file.bytes.len();
                files.insert(path, file);
            } else {
                return Err(io::Error::other("Skill contains a non-regular file."));
            }
        }
        Ok(())
    }
    let mut result = BTreeMap::new();
    visit(folder, Path::new(""), 0, &mut 0, &mut result)?;
    Ok(result)
}

fn read_file(path: &Path, limit: usize) -> io::Result<SkillFile> {
    let mut options = fs::OpenOptions::new();
    kuvo_os::files::not_through_link(options.read(true));
    read_open_file(&options.open(path)?, limit)
}

fn read_open_file(file: &fs::File, limit: usize) -> io::Result<SkillFile> {
    let metadata = file.metadata()?;
    if !kuvo_store::skills::real_file(&metadata) || metadata.len() > limit as u64 {
        return Err(io::Error::other("Skill is too large to deliver."));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("Skill is too large to deliver."));
    }
    Ok(SkillFile { bytes, permissions: metadata.permissions() })
}

fn fingerprint<'a>(files: impl IntoIterator<Item = (&'a PathBuf, &'a SkillFile)>) -> String {
    let mut hash = Sha256::new();
    for (path, file) in files {
        let name = path.to_string_lossy();
        for bytes in [name.as_bytes(), file.bytes.as_slice()] {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            hash.update(file.permissions.mode().to_le_bytes());
        }
    }
    hex::encode(hash.finalize())
}

fn write_files(folder: &Path, files: &Files) -> io::Result<()> {
    for (relative, file) in files {
        let path = folder.join(relative);
        fs::create_dir_all(path.parent().expect("skill file has a parent"))?;
        files::write_new(&path, &file.bytes)?;
        fs::set_permissions(path, file.permissions.clone())?;
    }
    Ok(())
}

fn write_skill(folder: &Path, skill: &Skill) -> io::Result<()> {
    write_files(folder, &checked_files(skill)?)
}

fn checked_files(skill: &Skill) -> io::Result<Files> {
    let files = read_files(&skill.folder)?;
    if fingerprint(&files) != skill.stamp {
        return Err(io::Error::other(
            "A skill changed while it was being delivered.",
        ));
    }
    Ok(files)
}

impl SkillSet {
    fn fingerprint(&self, manifest: &Value) -> String {
        let rows: Vec<_> = self
            .enabled
            .iter()
            .map(|s| (&s.folder, &s.delivery_name, &s.stamp))
            .collect();
        hex::encode(Sha256::digest(
            serde_json::to_vec(&(manifest, rows, &self.disabled)).expect("skill set serializes"),
        ))
    }

    /// A complete immutable plugin, shared by agents with the same enabled skills.
    fn plugin_sync(&self, home: &Home, manifest: &Value) -> io::Result<Option<PathBuf>> {
        if self.enabled.is_empty() {
            return Ok(None);
        }
        snapshot(home, &self.fingerprint(manifest), |staging| {
            for skill in &self.enabled {
                let name = &skill.delivery_name;
                write_skill(&staging.join("skills").join(name), skill)?;
            }
            let cursor = staging.join(".cursor");
            fs::create_dir(&cursor)?;
            // Cursor sees a workspace folder. Use a relative link as on the TS
            // bridge; on Windows without symlink privileges give it real files.
            if kuvo_os::files::symlink(Path::new("../skills"), &cursor.join("skills"), true).is_err() {
                for skill in &self.enabled {
                    write_skill(&cursor.join("skills").join(&skill.delivery_name), skill)?;
                }
            }
            write_manifest(staging, manifest)
        }).map(Some)
    }

    pub(crate) async fn plugin(&self, home: &Home) -> io::Result<Option<PathBuf>> {
        let set = self.clone();
        let home = home.clone();
        tokio::task::spawn_blocking(move || {
            set.plugin_sync(
                &home,
                &json!({"name":CLAUDE_SKILL_PLUGIN,"description":"Skills in Kuvo.","version":"1.0.0"}),
            )
        })
        .await?
    }

    /// Codex's app-server shares extra roots between threads. Give it the
    /// global set, plus the thread's own denied paths (both originals and
    /// the matching copies in that set).
    pub(crate) async fn codex_plugin(
        &self,
        home: &Home,
    ) -> io::Result<(Option<PathBuf>, Vec<PathBuf>)> {
        let globals = Self {
            enabled: self.global_enabled.clone(),
            ..Self::default()
        };
        let root = globals.plugin(home).await?;
        let mut disabled = self.disabled.clone();
        if let Some(root) = &root {
            for skill in &self.global_enabled {
                if !self
                    .enabled
                    .iter()
                    .any(|enabled| enabled.folder == skill.folder)
                {
                    disabled.push(
                        root.join("skills")
                            .join(&skill.delivery_name)
                            .join("SKILL.md"),
                    );
                }
            }
        }
        Ok((root, disabled))
    }

    /// The profile is shared by concurrent conversations. Project only the
    /// computer-wide switch. The older bridge's .kuvo-code list includes
    /// native folders too, so it cannot establish ownership.
    pub(crate) fn antigravity(&self, home: &Home, profile: &Path) -> io::Result<String> {
        let folder = profile.join("config/skills");
        if self.global_enabled.is_empty() && !folder.exists() {
            return Ok(String::new());
        }
        if !kuvo_store::skills::plain_store_root(home.root(), &folder) {
            return Err(io::Error::other("Skill profile isn't managed by Kuvo."));
        }
        if !folder.starts_with(home.root()) {
            return Err(io::Error::other("Skill profile isn't managed by Kuvo."));
        }
        files::create_private_dirs(&folder)?;
        if !kuvo_store::skills::plain_store_root(home.root(), &folder) {
            return Err(io::Error::other("Skill profile isn't managed by Kuvo."));
        }
        let _guard = kuvo_store::locks::file_lock(&folder.join(".kuvo-skills.lock"))?;
        let mut wanted = BTreeMap::new();
        for skill in &self.global_enabled {
            // Never overwrite a same-named native skill. Pick a distinct
            // delivery folder if the native profile already uses the name.
            let mut name = skill.delivery_name.clone();
            let mut suffix = 2;
            let previous = loop {
                if !wanted.contains_key(&name) {
                    let target = folder.join(&name);
                    match target.symlink_metadata() {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => break None,
                        Err(e) => return Err(e),
                        Ok(_) => {
                            if let Some(copy) = antigravity::ManagedCopy::load(&target) {
                                break Some(copy);
                            }
                        }
                    }
                }
                name = format!("{}-kuvo-{suffix}", skill.delivery_name);
                suffix += 1;
            };
            antigravity::deliver(&folder, &name, skill, previous)?;
            wanted.insert(name, skill.stamp.clone());
        }
        for child in fs::read_dir(&folder)? {
            let child = child?;
            if !wanted.contains_key(&child.file_name().to_string_lossy().into_owned())
                && let Some(copy) = antigravity::ManagedCopy::load(&child.path())
            {
                copy.remove(&child.path())?;
            }
        }
        if wanted.is_empty() {
            return Ok(String::new());
        }
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&wanted)?)))
    }
}

mod antigravity;

const COPY_MARKER: &str = ".kuvo-delivered-skill";
/// A folder for an agent to be started with, made whole by `write` or not at all, and only once for
/// `name` (64 hex digits, of what's in it). It's kept while an agent that names it in
/// `kuvoSkillSets` runs (`sweep`).
pub(crate) fn snapshot(home: &Home, name: &str, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let root = home.run().join("agents/skills");
    if !kuvo_store::skills::plain_store_root(home.root(), &root) {
        return Err(io::Error::other(
            "Skill cache folder isn't managed by Kuvo.",
        ));
    }
    files::private_folder(&root)?;
    let _guard = kuvo_store::locks::file_lock(&root.join(".lock"))?;
    let folder = root.join(name);
    if reuse_snapshot(&folder)? {
        return Ok(folder);
    }
    let staging = tempfile::Builder::new()
        .prefix(".kuvo-skill-set-")
        .tempdir_in(&root)?;
    files::write_new(&staging.path().join(".staging"), b"")?;
    write(staging.path())?;
    files::write_new(&staging.path().join(".complete"), b"")?;
    fs::remove_file(staging.path().join(".staging"))?;
    match fs::rename(staging.path(), &folder) {
        Ok(()) => {}
        Err(e) => {
            if !reuse_snapshot(&folder)? {
                return Err(e);
            }
        }
    }
    Ok(folder)
}

/// Says what a folder is as a Claude Code plugin.
pub(crate) fn write_manifest(folder: &Path, manifest: &Value) -> io::Result<()> {
    let path = folder.join(".claude-plugin/plugin.json");
    fs::create_dir_all(path.parent().expect("manifest folder"))?;
    files::write_new(&path, &serde_json::to_vec(manifest)?)
}

fn reuse_snapshot(folder: &Path) -> io::Result<bool> {
    match folder.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Ok(meta) if kuvo_store::skills::real_directory(&meta) => {}
        Err(e) => return Err(e),
        _ => return Err(io::Error::other("A cached skill set is not a real folder.")),
    }
    let marker = folder.join(".complete");
    if !marker
        .symlink_metadata()
        .is_ok_and(|meta| kuvo_store::skills::real_file(&meta) && meta.len() == 0)
    {
        return Err(io::Error::other("A cached skill set is incomplete."));
    }
    let mut options = fs::OpenOptions::new();
    kuvo_os::files::not_through_link(options.read(true).write(true));
    let marker = options.open(marker)?;
    let meta = marker.metadata()?;
    if !kuvo_store::skills::real_file(&meta) || meta.len() != 0 {
        return Err(io::Error::other("A cached skill set is incomplete."));
    }
    // Setting file modification times requires SystemTime.
    marker.set_modified(std::time::SystemTime::now())?;
    Ok(true)
}

fn old_snapshot(entry: &Path) -> bool {
    if !entry
        .symlink_metadata()
        .is_ok_and(|meta| kuvo_store::skills::real_directory(&meta))
    {
        return false;
    }
    let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let completed = name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
    let staging = name.starts_with(".kuvo-skill-set-");
    let marker = if completed {
        entry.join(".complete")
    } else if staging
        && entry
            .join(".complete")
            .symlink_metadata()
            .is_ok_and(|meta| kuvo_store::skills::real_file(&meta))
    {
        entry.join(".complete")
    } else if staging {
        entry.join(".staging")
    } else {
        return false;
    };
    marker
        .symlink_metadata()
        .ok()
        .filter(|meta| kuvo_store::skills::real_file(&meta) && meta.len() == 0)
        .and_then(|meta| meta.modified().ok())
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age > std::time::Duration::from_secs(86_400))
}

/// Retain snapshots that any live holder uses, including after a box update.
/// The age grace also pins newly materialized sets until holder start/note
/// has published its reference. Unknown holder state defers collection.
async fn sweep(home: &Home) {
    let root = home.run().join("agents/skills");
    if !kuvo_store::skills::plain_store_root(home.root(), &root) {
        return;
    }
    let probe = root.clone();
    if !tokio::task::spawn_blocking(move || {
        fs::read_dir(probe)
            .ok()
            .is_some_and(|entries| entries.flatten().any(|entry| old_snapshot(&entry.path())))
    })
    .await
    .unwrap_or(false)
    {
        return;
    }
    let Ok(records) = crate::hold::Directory::for_home(home)
        .retention_records()
        .await
    else {
        return;
    };
    let keep: std::collections::HashSet<PathBuf> = records
        .iter()
        .flat_map(|record| {
            ["kuvoSkillSets", "codexSkills"]
                .into_iter()
                .flat_map(move |key| {
                    record
                        .meta
                        .get(key)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
        })
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .collect();
    let _ = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let _guard = kuvo_store::locks::file_lock(&root.join(".lock"))?;
        for child in fs::read_dir(&root)? {
            let child = child?;
            let path = child.path();
            // Only old verified snapshots without a live holder are eligible.
            if !keep.contains(&path) && old_snapshot(&path) {
                fs::remove_dir_all(path)?;
            }
        }
        Ok(())
    })
    .await;
}

fn safe_name(name: &str) -> bool {
    (1..=128).contains(&name.encode_utf16().count())
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
}

#[cfg(test)]
mod read_tests {
    use super::read_skill;

    #[test]
    fn reading_a_delivered_skill_is_using_it_and_other_files_are_reads() {
        let set = "/Users/me/.kuvo-code/run/agents/skills/0a1b";
        assert_eq!(read_skill(&format!("{set}/skills/ux-copy/SKILL.md")).as_deref(), Some("ux-copy"));
        assert_eq!(read_skill(&format!("{set}/.cursor/skills/ux-copy/SKILL.md")).as_deref(), Some("ux-copy"));
        assert_eq!(
            read_skill("/Users/me/.kuvo-code/agents/antigravity/profile/config/skills/ux-copy/SKILL.md").as_deref(),
            Some("ux-copy")
        );
        assert_eq!(read_skill(&format!("{set}/skills/ux-copy/notes.md")), None);
        assert_eq!(read_skill("/work/app/docs/SKILL.md"), None);
    }
}

#[cfg(test)]
mod plugin_tests {
    use super::*;

    #[tokio::test]
    async fn an_existing_plugin_with_the_old_manifest_gets_a_new_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let home = Home::new(temp.path().to_owned()).unwrap();
        let source = kuvo_store::skills::store(home.root()).join("ux-copy");
        fs::create_dir_all(&source).unwrap();
        let markdown = "---\nname: ux-copy\ndescription: Write interface copy.\n---\n";
        fs::write(source.join("SKILL.md"), markdown).unwrap();
        let set = SkillSet {
            enabled: discover(home.root()).unwrap(),
            ..SkillSet::default()
        };

        // The previous build hashed the skills and disabled paths alone.
        let [skill] = set.enabled.as_slice() else {
            panic!("expected one installed skill");
        };
        let rows = [(&skill.folder, &skill.delivery_name, &skill.stamp)];
        let old_hash = hex::encode(Sha256::digest(
            serde_json::to_vec(&(rows, &set.disabled)).unwrap(),
        ));
        let old = home.run().join("agents/skills").join(old_hash);
        let manifest = ".claude-plugin/plugin.json";
        let old_manifest =
            br#"{"name":"kuvo-code","description":"Skills in Kuvo Code.","version":"1.0.0"}"#;
        fs::create_dir_all(old.join(".claude-plugin")).unwrap();
        fs::write(old.join(manifest), old_manifest).unwrap();
        fs::create_dir_all(old.join("skills/ux-copy")).unwrap();
        fs::write(old.join("skills/ux-copy/SKILL.md"), markdown).unwrap();
        fs::write(old.join(".complete"), b"").unwrap();

        let plugin = set.plugin(&home).await.unwrap().unwrap();
        assert_ne!(plugin, old, "the previous manifest was reused");
        let current: Value =
            serde_json::from_slice(&fs::read(plugin.join(manifest)).unwrap()).unwrap();
        assert_eq!(
            current,
            json!({"name":"kuvo","description":"Skills in Kuvo.","version":"1.0.0"})
        );
        assert_eq!(
            fs::read_to_string(plugin.join("skills/ux-copy/SKILL.md")).unwrap(),
            markdown
        );
        assert_eq!(fs::read(old.join(manifest)).unwrap(), old_manifest);
        assert_eq!(set.plugin(&home).await.unwrap(), Some(plugin));
    }
}

#[cfg(test)]
mod antigravity_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// A computer with an Antigravity profile an older bridge delivered skills into.
    struct Computer {
        _temp: tempfile::TempDir,
        home: Home,
        /// Claude's synced skills, in the user's own folder.
        synced: PathBuf,
        profile: PathBuf,
    }

    impl Computer {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            // (macOS's temporary folder is behind a link.)
            let root = temp.path().canonicalize().unwrap();
            let home = Home::new(root.join("kuvo")).unwrap();
            let profile = home.root().join("agents/antigravity/profile");
            fs::create_dir_all(profile.join("config/skills")).unwrap();
            let synced = root.join("user/.claude/skills/synced");
            fs::create_dir_all(&synced).unwrap();
            Self { _temp: temp, home, synced, profile }
        }

        fn native(&self, name: &str) -> PathBuf {
            self.profile.join("config/skills").join(name)
        }

        fn own(&self, name: &str, text: &str) -> PathBuf {
            let folder = kuvo_store::skills::store(self.home.root()).join(name);
            put(&folder, name, text);
            folder
        }

        /// The older bridge's entry: it wrote the same one whether it copied the folder or found
        /// the name taken and left it.
        fn list(&self, name: &str, source: &Path) {
            let files: Vec<Vec<u8>> = tree(&source.canonicalize().unwrap())
                .into_values()
                .flatten()
                .collect();
            let size: usize = files.iter().map(Vec::len).sum();
            let changed = (SystemTime::now() - Duration::from_secs(86_400))
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let entry = format!("{}\0{}:{size}:{changed}", source.display(), files.len());
            let record = BTreeMap::from([(name, entry)]);
            fs::write(self.native(".kuvo-code"), serde_json::to_vec(&record).unwrap()).unwrap();
        }

        /// A turn's delivery, as the box makes it after each start too.
        fn deliver(&self) {
            let set = SkillSet {
                global_enabled: discover(self.home.root()).unwrap(),
                ..SkillSet::default()
            };
            set.antigravity(&self.home, &self.profile).unwrap();
        }

        /// The profile's unmarked folder and the old record stay as they are while Kuvo delivers a
        /// skill of its own by that name, changes it and removes it.
        fn keeps(&self, name: &str) {
            let before = tree(&self.native(name));
            // Where the folder is itself a link, what it points to.
            let link = fs::read_link(self.native(name)).ok();
            let record = fs::read(self.native(".kuvo-code")).unwrap();
            let unchanged = |when: &str| {
                assert_eq!(fs::read_link(self.native(name)).ok(), link, "{name} {when}");
                assert_eq!(tree(&self.native(name)), before, "{name} {when}");
                assert_eq!(fs::read(self.native(".kuvo-code")).unwrap(), record, "{name} {when}");
                let beside: Vec<_> = fs::read_dir(self.profile.parent().unwrap())
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name())
                    .collect();
                assert_eq!(beside, ["profile"], "{name} {when}");
            };
            for _ in 0..3 {
                self.deliver();
                unchanged("with nothing of Kuvo's by that name");
            }
            let other = self.native(&format!("{name}-kuvo-2"));
            let mut own = PathBuf::new();
            for words_now in ["Kuvo's words", "Kuvo's words, changed"] {
                own = self.own(name, words_now);
                for _ in 0..3 {
                    self.deliver();
                    unchanged("beside Kuvo's");
                    assert_eq!(text(&other), words(name, words_now));
                }
            }
            fs::remove_dir_all(own).unwrap();
            for _ in 0..3 {
                self.deliver();
                unchanged("after Kuvo's is removed");
                assert!(!other.exists());
            }
        }
    }

    fn words(name: &str, text: &str) -> String {
        format!("---\nname: {name}\ndescription: Test skill\n---\n{text}\n")
    }

    fn put(folder: &Path, name: &str, text: &str) {
        fs::create_dir_all(folder.join("scripts")).unwrap();
        fs::write(folder.join("SKILL.md"), words(name, text)).unwrap();
        fs::write(folder.join("scripts/helper.txt"), text).unwrap();
    }

    fn text(folder: &Path) -> String {
        fs::read_to_string(folder.join("SKILL.md")).unwrap()
    }

    /// Everything in a folder, hidden too: a file's bytes, a link's target, none for a folder.
    fn tree(folder: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(root: &Path, folder: &Path, found: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let meta = path.symlink_metadata().unwrap();
                let held = if meta.is_dir() {
                    visit(root, &path, found);
                    None
                } else if meta.is_symlink() {
                    let target = fs::read_link(&path).unwrap();
                    Some(format!("link to {}", target.display()).into_bytes())
                } else {
                    Some(fs::read(&path).unwrap())
                };
                found.insert(path.strip_prefix(root).unwrap().to_owned(), held);
            }
        }
        let mut found = BTreeMap::new();
        visit(folder, folder, &mut found);
        found
    }

    fn date(file: &Path, at: SystemTime) {
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    #[test]
    fn a_listed_folder_with_the_same_files_as_its_source_stays() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        put(&computer.native("pdf"), "pdf", "synced");
        computer.list("pdf", &source);
        computer.keeps("pdf");
    }

    #[test]
    fn a_listed_folder_with_the_same_files_as_kuvos_own_skill_stays_after_its_removal() {
        let computer = Computer::new();
        let own = computer.own("notes", "the same");
        put(&computer.native("notes"), "notes", "the same");
        computer.list("notes", &own);
        let before = tree(&computer.native("notes"));
        let record = fs::read(computer.native(".kuvo-code")).unwrap();
        for _ in 0..3 {
            computer.deliver();
            assert_eq!(tree(&computer.native("notes")), before);
            assert_eq!(text(&computer.native("notes-kuvo-2")), words("notes", "the same"));
        }
        fs::remove_dir_all(own).unwrap();
        for _ in 0..3 {
            computer.deliver();
            assert_eq!(tree(&computer.native("notes")), before);
            assert!(!computer.native("notes-kuvo-2").exists());
        }
        assert_eq!(fs::read(computer.native(".kuvo-code")).unwrap(), record);
    }

    #[test]
    fn a_listed_folder_with_hidden_files_added_stays() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        let native = computer.native("pdf");
        put(&native, "pdf", "synced");
        fs::write(native.join(".env"), "KEY=made-up").unwrap();
        fs::create_dir(native.join(".git")).unwrap();
        fs::write(native.join(".git/config"), "[core]").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../../agents", native.join(".beside")).unwrap();
        computer.list("pdf", &source);
        computer.keeps("pdf");
    }

    #[cfg(unix)]
    #[test]
    fn a_listed_folder_its_source_links_to_stays_and_the_link_opens() {
        use std::os::unix::fs::symlink;
        let computer = Computer::new();
        put(&computer.native("pdf"), "pdf", "the only copy");
        let source = computer.synced.join("pdf");
        symlink(computer.native("pdf"), &source).unwrap();
        computer.list("pdf", &source);
        computer.keeps("pdf");
        assert_eq!(text(&source), words("pdf", "the only copy"));
    }

    #[cfg(unix)]
    #[test]
    fn a_listed_folder_that_is_itself_a_link_stays_with_what_it_points_to() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        // The user's own folder, neither the source nor in the profile.
        let target = computer.synced.with_file_name("my-pdf");
        put(&target, "pdf", "synced");
        fs::write(target.join(".env"), "KEY=made-up").unwrap();
        std::os::unix::fs::symlink(&target, computer.native("pdf")).unwrap();
        computer.list("pdf", &source);
        let before = tree(&target);
        computer.keeps("pdf");
        assert_eq!(fs::read_link(computer.native("pdf")).unwrap(), target);
        assert_eq!(tree(&target), before);
    }

    #[test]
    fn a_listed_folder_with_only_the_same_count_and_size_stays() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        put(&computer.native("pdf"), "pdf", "my own");
        computer.list("pdf", &source);
        fs::write(source.join("SKILL.md"), "A newer version, synced since.").unwrap();
        computer.keeps("pdf");
        fs::remove_dir_all(source).unwrap();
        computer.keeps("pdf");
    }

    #[test]
    fn a_listed_folder_edited_under_an_older_date_stays() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        let native = computer.native("pdf");
        put(&native, "pdf", "synced");
        computer.list("pdf", &source);
        fs::remove_dir_all(source).unwrap();
        fs::write(native.join("SKILL.md"), words("pdf", "my own")).unwrap();
        date(
            &native.join("SKILL.md"),
            SystemTime::now() - Duration::from_secs(30 * 86_400),
        );
        computer.keeps("pdf");
    }

    #[test]
    fn a_listed_folder_edited_and_then_restored_at_one_moment_stays() {
        let computer = Computer::new();
        let source = computer.synced.join("pdf");
        put(&source, "pdf", "synced");
        let native = computer.native("pdf");
        put(&native, "pdf", "synced");
        computer.list("pdf", &source);
        fs::remove_dir_all(source).unwrap();
        fs::write(native.join("SKILL.md"), words("pdf", "my own")).unwrap();
        let restored = SystemTime::now();
        for file in ["SKILL.md", "scripts/helper.txt"] {
            date(&native.join(file), restored);
        }
        computer.keeps("pdf");
    }

    #[test]
    fn added_and_edited_files_survive_skill_updates_and_removal() {
        let computer = Computer::new();
        let own = computer.own("notes", "v1");
        computer.deliver();
        let copy = computer.native("notes");
        fs::write(copy.join(".local"), [1]).unwrap();
        fs::write(copy.join("scripts/mine"), [2]).unwrap();
        fs::write(copy.join("scripts/helper.txt"), [3]).unwrap();
        let mut expected = tree(&copy);
        expected.retain(|path, _| path.starts_with("scripts") || path == Path::new(".local"));
        // A later version starts shipping a file with the same name.
        fs::write(own.join("scripts/mine"), [4]).unwrap();
        for version in ["v2", "v3"] {
            computer.own("notes", version);
            computer.deliver();
            computer.deliver();
            assert_eq!(text(&copy), words("notes", version));
            let actual = tree(&copy);
            for (path, bytes) in &expected {
                assert_eq!(actual.get(path), Some(bytes));
            }
        }
        fs::remove_dir_all(own).unwrap();
        computer.deliver();
        computer.deliver();
        assert_eq!(tree(&copy), expected);
    }

    #[test]
    fn only_verified_files_are_cleaned_up_from_older_marked_copies() {
        let computer = Computer::new();
        for name in ["clean", "edited", "hidden"] {
            let own = computer.own(name, "v1");
            let copy = computer.native(name);
            put(&copy, name, "v1");
            let stamp = fingerprint(&read_files(&own).unwrap());
            fs::write(copy.join(COPY_MARKER), stamp).unwrap();
            fs::remove_dir_all(own).unwrap();
        }
        fs::write(computer.native("edited/SKILL.md"), [5]).unwrap();
        fs::write(computer.native("hidden/.local"), [6]).unwrap();
        computer.deliver();
        assert!(!computer.native("clean").exists());
        assert_eq!(fs::read(computer.native("edited/SKILL.md")).unwrap(), [5]);
        assert_eq!(fs::read(computer.native("hidden/.local")).unwrap(), [6]);
        assert!(!computer.native("hidden/SKILL.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_copied_marker_and_a_link_in_a_delivered_skill_stay() {
        let computer = Computer::new();
        let own = computer.own("notes", "v1");
        computer.deliver();
        let copy = computer.native("notes");
        let other = computer.native("notes-backup");
        put(&other, "notes", "v1");
        fs::copy(copy.join(COPY_MARKER), other.join(COPY_MARKER)).unwrap();
        let before = tree(&other);
        fs::remove_dir_all(copy.join("scripts")).unwrap();
        std::os::unix::fs::symlink(other.join("scripts"), copy.join("scripts")).unwrap();
        computer.own("notes", "v2");
        computer.deliver();
        assert_eq!(tree(&other), before);
        assert_eq!(text(&copy), words("notes", "v2"));
        fs::remove_dir_all(own).unwrap();
        computer.deliver();
        assert_eq!(tree(&other), before);
        assert_eq!(fs::read_link(copy.join("scripts")).unwrap(), other.join("scripts"));
    }

    #[test]
    fn an_editor_save_after_the_first_read_survives_removal() {
        let computer = Computer::new();
        let own = computer.own("saving", "v1");
        computer.deliver();
        fs::remove_dir_all(own).unwrap();
        antigravity::AFTER_READ.set(Some(|path| {
            if path.ends_with("scripts/helper.txt") {
                files::write_atomic(path, &[7, 8]).unwrap();
            }
        }));
        computer.deliver();
        antigravity::AFTER_READ.set(None);
        assert_eq!(fs::read(computer.native("saving/scripts/helper.txt")).unwrap(), [7, 8]);
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_link_swapped_in_after_the_first_read_cannot_redirect_cleanup() {
        let computer = Computer::new();
        let own = computer.own("moving", "v1");
        computer.deliver();
        let outside = computer.profile.join("outside");
        fs::create_dir(&outside).unwrap();
        // Matching bytes ensure a second path-based digest alone cannot pass.
        fs::write(outside.join("helper.txt"), "v1").unwrap();
        fs::remove_dir_all(own).unwrap();
        antigravity::AFTER_READ.set(Some(|path| {
            if path.ends_with("scripts/helper.txt") {
                let parent = path.parent().unwrap();
                fs::rename(parent, parent.with_file_name("old-scripts")).unwrap();
                std::os::unix::fs::symlink("../../../outside", parent).unwrap();
            }
        }));
        computer.deliver();
        antigravity::AFTER_READ.set(None);
        assert_eq!(fs::read(outside.join("helper.txt")).unwrap(), b"v1");
        assert!(computer.native("moving/scripts").is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_lock_file_never_creates_a_file_outside_the_profile() {
        let computer = Computer::new();
        computer.own("notes", "v1");
        let outside = computer.profile.parent().unwrap().join("outside-lock");
        let lock = computer.profile.join("config/skills/.kuvo-skills.lock");
        std::os::unix::fs::symlink(&outside, &lock).unwrap();
        let set = SkillSet {
            global_enabled: discover(computer.home.root()).unwrap(),
            ..SkillSet::default()
        };
        let result = set.antigravity(&computer.home, &computer.profile);
        assert!(result.is_err(), "a linked lock file must be refused: {result:?}");
        assert!(!outside.exists(), "delivery created the file the lock linked to");
        assert!(lock.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    fn swap_skill_folder(update: bool) {
        let computer = Computer::new();
        let own = computer.own("moving", "v1");
        computer.deliver();
        let before = tree(&computer.native("moving"));
        let outside = computer.profile.join("outside");
        fs::create_dir(&outside).unwrap();
        for name in [".kuvo-delivered-files.json", COPY_MARKER] {
            fs::write(outside.join(name), [7, 8]).unwrap();
        }
        let untouched = tree(&outside);
        if update {
            computer.own("moving", "v2");
        } else {
            fs::remove_dir_all(own).unwrap();
        }
        let set = SkillSet {
            global_enabled: discover(computer.home.root()).unwrap(),
            ..SkillSet::default()
        };
        antigravity::AFTER_READ.set(Some(|path| {
            if path.ends_with("moving/SKILL.md") {
                let folder = path.parent().unwrap();
                fs::rename(folder, folder.with_file_name("old-moving")).unwrap();
                std::os::unix::fs::symlink("../../outside", folder).unwrap();
            }
        }));
        let result = set.antigravity(&computer.home, &computer.profile);
        antigravity::AFTER_READ.set(None);
        assert!(computer.native("moving").is_symlink());
        assert_eq!(tree(&outside), untouched);
        assert_eq!(tree(&computer.native("old-moving")), before);
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn swapping_the_skill_folder_for_a_link_stops_removal() {
        swap_skill_folder(false);
    }

    #[cfg(unix)]
    #[test]
    fn swapping_the_skill_folder_for_a_link_stops_update() {
        swap_skill_folder(true);
    }

    #[test]
    fn kuvos_marked_copies_are_delivered_replaced_and_removed() {
        let computer = Computer::new();
        // Whatever the old record says, or holds.
        let record = b"{not json";
        fs::write(computer.native(".kuvo-code"), record).unwrap();
        put(&computer.native("unrelated"), "unrelated", "the user's");
        let own = computer.own("notes", "first");
        for _ in 0..2 {
            computer.deliver();
            assert_eq!(text(&computer.native("notes")), words("notes", "first"));
            assert!(antigravity::ManagedCopy::load(&computer.native("notes")).is_some());
        }
        // Also where an older bridge listed the name.
        computer.list("notes", &own);
        let record = fs::read(computer.native(".kuvo-code")).unwrap();
        computer.own("notes", "second");
        computer.deliver();
        assert_eq!(text(&computer.native("notes")), words("notes", "second"));
        assert!(!computer.native("notes-kuvo-2").exists());
        fs::remove_dir_all(own).unwrap();
        computer.deliver();
        assert!(!computer.native("notes").exists());
        assert_eq!(text(&computer.native("unrelated")), words("unrelated", "the user's"));
        assert_eq!(fs::read(computer.native(".kuvo-code")).unwrap(), record);
    }

    #[test]
    fn an_interrupted_update_recovers_its_files_without_claiming_a_users_edit() {
        let computer = Computer::new();
        let own = computer.own("notes", "v1");
        computer.deliver();
        let copy = computer.native("notes");
        // The update to v2 wrote SKILL.md, then stopped before replacing the manifest.
        fs::write(copy.join("SKILL.md"), words("notes", "v2")).unwrap();
        // Meanwhile the user edited another file of the managed copy.
        fs::write(copy.join("scripts/helper.txt"), "mine").unwrap();
        computer.own("notes", "v2");
        computer.deliver();
        assert_eq!(text(&copy), words("notes", "v2"));
        fs::remove_dir_all(&own).unwrap();
        computer.deliver();
        assert!(!copy.join("SKILL.md").exists());
        assert_eq!(fs::read_to_string(copy.join("scripts/helper.txt")).unwrap(), "mine");
    }

    #[test]
    fn an_interrupted_manifest_publish_keeps_ownership_and_removes_the_copy() {
        let computer = Computer::new();
        let own = computer.own("notes", "v1");
        computer.deliver();
        let copy = computer.native("notes");
        let old_stamp = fs::read_to_string(copy.join(COPY_MARKER)).unwrap();
        computer.own("notes", "v2");
        computer.deliver();
        // A stop between the new manifest and its marker leaves the old marker beside it.
        fs::write(copy.join(COPY_MARKER), old_stamp).unwrap();
        computer.deliver();
        assert!(!computer.native("notes-kuvo-2").exists());
        assert_eq!(text(&copy), words("notes", "v2"));
        fs::remove_dir_all(&own).unwrap();
        computer.deliver();
        assert!(!copy.exists());
    }
}
