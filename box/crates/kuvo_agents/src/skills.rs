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

const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_FILES: usize = 2_000;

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
                .rev()
                .find(|rule| {
                    matches_glob(&rule.action, "skill") && matches_glob(&rule.resource, name)
                })
                .is_some_and(|rule| rule.effect == Effect::Deny)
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
/// own (Grok, Cursor, Antigravity).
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
                let mut options = fs::OpenOptions::new();
                kuvo_os::files::not_through_link(options.read(true));
                let file = options.open(entry.path())?;
                let metadata = file.metadata()?;
                let len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
                if !kuvo_store::skills::real_file(&metadata)
                    || files.len() >= MAX_FILES
                    || total.saturating_add(len) > MAX_BYTES
                {
                    return Err(io::Error::other("Skill is too large to deliver."));
                }
                let mut bytes = Vec::with_capacity(len);
                file.take((MAX_BYTES - *total + 1) as u64)
                    .read_to_end(&mut bytes)?;
                *total += bytes.len();
                if *total > MAX_BYTES {
                    return Err(io::Error::other("Skill is too large to deliver."));
                }
                files.insert(
                    path,
                    SkillFile {
                        bytes,
                        permissions: metadata.permissions(),
                    },
                );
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

fn fingerprint(files: &Files) -> String {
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
    let files = read_files(&skill.folder)?;
    if fingerprint(&files) != skill.stamp {
        return Err(io::Error::other(
            "A skill changed while it was being delivered.",
        ));
    }
    write_files(folder, &files)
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
        let root = home.run().join("agents/skills");
        if !kuvo_store::skills::plain_store_root(home.root(), &root) {
            return Err(io::Error::other(
                "Skill cache folder isn't managed by Kuvo.",
            ));
        }
        files::private_folder(&root)?;
        let _guard = kuvo_store::locks::file_lock(&root.join(".lock"))?;
        let folder = root.join(self.fingerprint(manifest));
        if reuse_snapshot(&folder)? {
            return Ok(Some(folder));
        }
        let staging = tempfile::Builder::new()
            .prefix(".kuvo-skill-set-")
            .tempdir_in(&root)?;
        files::write_new(&staging.path().join(".staging"), b"")?;
        for skill in &self.enabled {
            let name = &skill.delivery_name;
            write_skill(&staging.path().join("skills").join(name), skill)?;
        }
        let cursor = staging.path().join(".cursor");
        fs::create_dir(&cursor)?;
        // Cursor sees a workspace folder. Use a relative link as on the TS
        // bridge; on Windows without symlink privileges give it real files.
        if kuvo_os::files::symlink(Path::new("../skills"), &cursor.join("skills"), true).is_err() {
            for skill in &self.enabled {
                write_skill(&cursor.join("skills").join(&skill.delivery_name), skill)?;
            }
        }
        let manifest_path = staging.path().join(".claude-plugin/plugin.json");
        fs::create_dir_all(manifest_path.parent().expect("manifest folder"))?;
        files::write_new(&manifest_path, &serde_json::to_vec(manifest)?)?;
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
        Ok(Some(folder))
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

    pub(crate) fn grok_plugin(&self, home: &Home) -> io::Result<Option<PathBuf>> {
        // Grok already gets a separate plugin named "kuvo" for custom subagents.
        self.plugin_sync(
            home,
            &json!({"name":"kuvo-code","description":"Skills in Kuvo Code.","version":"1.0.0"}),
        )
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

    /// Antigravity reads the managed profile's config/skills. Only generated
    /// copies with an ownership marker belong to us. The profile is shared by
    /// concurrent conversations: project only the computer-wide switch, never
    /// remove another conversation’s skills because a turn restricts its own tools.
    /// Even after an interrupted
    /// publication or edits to those copies. Native entries are left alone.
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
        // Beside the profile, so `agy` doesn't look there.
        let retired = profile.with_file_name("retired-skills");
        if kuvo_store::skills::plain_store_root(home.root(), &retired) {
            retire_legacy_projection(&folder, &retired)?;
        }
        let mut wanted = BTreeMap::new();
        for skill in &self.global_enabled {
            // Never overwrite a same-named native skill. Pick a distinct
            // delivery folder if the native profile already uses the name.
            let mut name = skill.delivery_name.clone();
            let mut suffix = 2;
            while wanted.contains_key(&name)
                || (folder.join(&name).symlink_metadata().is_ok()
                    && generated_stamp(&folder.join(&name)).is_none())
            {
                name = format!("{}-kuvo-{suffix}", skill.delivery_name);
                suffix += 1;
            }
            let target = folder.join(&name);
            if generated_stamp(&target).as_deref() != Some(&skill.stamp) {
                let staging = tempfile::Builder::new()
                    .prefix(".kuvo-skill-")
                    .tempdir_in(&folder)?;
                files::write_new(&staging.path().join(COPY_MARKER), skill.stamp.as_bytes())?;
                write_skill(staging.path(), skill)?;
                if generated_stamp(&target).is_some() {
                    fs::remove_dir_all(&target)?;
                }
                fs::rename(staging.path(), &target)?;
            }
            wanted.insert(name, skill.stamp.clone());
        }
        for child in fs::read_dir(&folder)? {
            let child = child?;
            if !wanted.contains_key(&child.file_name().to_string_lossy().into_owned())
                && generated_stamp(&child.path()).is_some()
            {
                fs::remove_dir_all(child.path())?;
            }
        }
        if wanted.is_empty() {
            return Ok(String::new());
        }
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&wanted)?)))
    }
}

const COPY_MARKER: &str = ".kuvo-delivered-skill";
fn generated_stamp(path: &Path) -> Option<String> {
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| kuvo_store::skills::real_directory(&meta))
    {
        return None;
    }
    let marker = path.join(COPY_MARKER);
    if !marker
        .symlink_metadata()
        .is_ok_and(|meta| kuvo_store::skills::real_file(&meta) && meta.len() == 64)
    {
        return None;
    }
    fs::read_to_string(marker)
        .ok()
        .filter(|stamp| stamp.len() == 64 && stamp.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// COMPAT(2027-03-11): Older bridges copied skills here unmarked and kept a directory-name ->
/// source and stamp map. They listed a folder that already had the name without copying over it,
/// so an entry alone doesn't say whose the folder is. One that is shown to be their copy (the
/// same files as its source, or unchanged since it was copied) moves to `retired`, whole and
/// never deleted; moving it back makes it the profile's own. Any other stays, with its entry.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn retire_legacy_projection(folder: &Path, retired: &Path) -> io::Result<()> {
    let record = folder.join(".kuvo-code");
    if !record
        .symlink_metadata()
        .is_ok_and(|meta| kuvo_store::skills::real_file(&meta) && meta.len() < 1024 * 1024)
    {
        return Ok(());
    }
    let Ok(before) = fs::read(&record).and_then(|bytes| {
        serde_json::from_slice::<BTreeMap<String, String>>(&bytes).map_err(Into::into)
    }) else {
        // COMPAT(2027-03-11): A corrupt/unreadable legacy record must not prevent a new, verified
        // projection. Leave the unverified entries and record untouched.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        return Ok(());
    };
    let mut kept = before.clone();
    for (name, descriptor) in &before {
        // Only names the older bridges could have written.
        if !safe_name(name)
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            continue;
        }
        let Some((source, stamp)) = descriptor.split_once('\0') else {
            continue;
        };
        let source = Path::new(source);
        let target = folder.join(name);
        match target.symlink_metadata() {
            Ok(meta) if kuvo_store::skills::real_directory(&meta) => {}
            Err(error) if error.kind() != io::ErrorKind::NotFound => continue,
            _ => {
                kept.remove(name);
                continue;
            }
        }
        if generated_stamp(&target).is_some() {
            kept.remove(name);
            continue;
        }
        if !source.is_absolute() || source.starts_with(folder) {
            continue;
        }
        if !same_files(source, &target) && !unchanged_since_copied(&target, stamp).unwrap_or(false)
        {
            continue;
        }
        // One that can't move now (a file in it open, on Windows) is tried again next turn.
        match retire_copy(&target, retired, name) {
            Ok(()) => {
                kept.remove(name);
            }
            Err(error) => eprintln!("{} isn't retired yet: {error}", target.display()),
        }
    }
    if kept.is_empty() {
        fs::remove_file(record)?;
    } else if kept != before {
        files::write_atomic(&record, &serde_json::to_vec(&kept)?)?;
    }
    Ok(())
}

fn same_files(source: &Path, copy: &Path) -> bool {
    source.join("SKILL.md").is_file()
        && matches!(
            (read_files(source), read_files(copy)),
            (Ok(source), Ok(copy)) if fingerprint(&source) == fingerprint(&copy)
        )
}

/// How far apart the times within one copied folder may be.
const COPIED_WITHIN_MS: u128 = 10_000;

/// Whether `folder` is still what an older bridge copied, for a source that has changed or gone
/// since. Its stamp is the source's number of files, their size, and when the newest entry
/// changed (ms). The copy must have the same files and size, and everything in it must date from
/// one moment after that, the moment the folder itself was made: a later edit, addition or
/// removal has a later time. Where the disk doesn't say when a folder was made, it isn't shown.
fn unchanged_since_copied(folder: &Path, stamp: &str) -> io::Result<bool> {
    struct Seen {
        files: u64,
        size: u64,
        times: Vec<u128>,
    }
    fn at(time: io::Result<std::time::SystemTime>) -> io::Result<u128> {
        time?
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis())
            .map_err(io::Error::other)
    }
    /// False for a link, a special file, or more than a copy could hold.
    fn visit(folder: &Path, depth: usize, seen: &mut Seen) -> io::Result<bool> {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let meta = path.symlink_metadata()?;
            seen.times.push(at(meta.modified())?);
            if kuvo_store::skills::real_directory(&meta) {
                // (The older bridges counted no deeper.)
                if depth >= 8 || !visit(&path, depth + 1, seen)? {
                    return Ok(false);
                }
            } else if kuvo_store::skills::real_file(&meta) {
                seen.files += 1;
                seen.size = seen.size.saturating_add(meta.len());
                if seen.files > MAX_FILES as u64 || seen.size > MAX_BYTES as u64 {
                    return Ok(false);
                }
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }
    let numbers: Result<Vec<u64>, _> = stamp.split(':').map(str::parse).collect();
    let Ok(&[files, size, changed]) = numbers.as_deref() else {
        return Ok(false);
    };
    let mut seen = Seen {
        files: 0,
        size: 0,
        times: Vec::new(),
    };
    if files == 0 || !visit(folder, 0, &mut seen)? || (seen.files, seen.size) != (files, size) {
        return Ok(false);
    }
    let meta = folder.symlink_metadata()?;
    let made = at(meta.created())?;
    let changed = u128::from(changed) + 1; // (It was rounded.)
    if made <= changed {
        return Ok(false);
    }
    // A large file can keep its source's time when it's copied.
    seen.times.retain(|time| *time > changed);
    seen.times.extend([made, at(meta.modified())?]);
    let (first, last) = seen
        .times
        .iter()
        .fold((made, made), |(first, last), time| (first.min(*time), last.max(*time)));
    Ok(last - first <= COPIED_WITHIN_MS)
}

/// Moves a copy out of the agent's skills under a name not taken there.
fn retire_copy(copy: &Path, retired: &Path, name: &str) -> io::Result<()> {
    files::create_private_dirs(retired)?;
    let mut to = retired.join(name);
    let mut n = 2;
    while to.symlink_metadata().is_ok() {
        to = retired.join(format!("{name}-{n}"));
        n += 1;
    }
    files::replace_synced(copy, &to)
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
mod retired_copy_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const DAY: Duration = Duration::from_secs(86_400);

    /// A computer whose Antigravity profile an older bridge copied skills into.
    struct Computer {
        _temp: tempfile::TempDir,
        home: Home,
        /// Claude's synced skills, in the user's own folder.
        synced: PathBuf,
        profile: PathBuf,
        record: BTreeMap<String, String>,
    }

    impl Computer {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            // (macOS's temporary folder is behind a link.)
            let root = temp.path().canonicalize().unwrap();
            let home = Home::new(root.join("kuvo")).unwrap();
            let profile = home.root().join("agents/antigravity/profile");
            fs::create_dir_all(profile.join("config/skills")).unwrap();
            Self {
                synced: root.join("user/.claude/skills/synced"),
                _temp: temp,
                home,
                profile,
                record: BTreeMap::new(),
            }
        }

        fn native(&self, name: &str) -> PathBuf {
            self.profile.join("config/skills").join(name)
        }

        fn retired(&self) -> PathBuf {
            self.home.root().join("agents/antigravity/retired-skills")
        }

        fn own(&self, name: &str, text: &str) -> PathBuf {
            let folder = kuvo_store::skills::store(self.home.root()).join(name);
            put(&folder, name, text);
            folder
        }

        /// What an older bridge noted for a source changed a day ago.
        fn note(&mut self, name: &str, source: &Path) {
            let changed = (SystemTime::now() - DAY)
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            let files = read_files(source).unwrap();
            let size: usize = files.values().map(|file| file.bytes.len()).sum();
            let stamp = format!("{}:{size}:{changed}", files.len());
            self.record
                .insert(name.into(), format!("{}\0{stamp}", source.display()));
            self.write_record();
        }

        fn write_record(&self) {
            fs::write(self.native(".kuvo-code"), serde_json::to_vec(&self.record).unwrap()).unwrap();
        }

        /// A skill of Claude's, as an older bridge copied it into the profile.
        fn copied(&mut self, name: &str) -> PathBuf {
            let source = self.synced.join(name);
            put(&source, name, "synced");
            put(&self.native(name), name, "synced");
            self.note(name, &source);
            source
        }

        /// A turn's delivery, as the box makes it after each start too.
        fn deliver(&self) {
            let set = SkillSet {
                global_enabled: discover(self.home.root()).unwrap(),
                removed: removed_names(self.home.root()).unwrap(),
                ..SkillSet::default()
            };
            set.antigravity(&self.home, &self.profile).unwrap();
        }

        fn recorded(&self) -> Vec<String> {
            fs::read(self.native(".kuvo-code")).map_or_else(
                |_| Vec::new(),
                |bytes| {
                    let record: BTreeMap<String, String> = serde_json::from_slice(&bytes).unwrap();
                    record.into_keys().collect()
                },
            )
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

    /// Same length as before, saved an hour after the copy.
    fn edit_later(file: &Path, text: &str) {
        fs::write(file, text).unwrap();
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(3_600))
            .unwrap();
    }

    #[test]
    fn untouched_copies_of_changed_gone_and_unchanged_sources_are_retired_whole() {
        let mut computer = Computer::new();
        let gone = computer.copied("pdf");
        fs::remove_dir_all(gone).unwrap();
        let changed = computer.copied("docx");
        fs::write(changed.join("SKILL.md"), "A newer version, synced since.").unwrap();
        let same = computer.copied("pptx");
        computer.deliver();
        for name in ["pdf", "docx", "pptx"] {
            assert!(!computer.native(name).exists(), "{name} is still the agent's");
            let kept = computer.retired().join(name);
            assert_eq!(text(&kept), words(name, "synced"));
            assert_eq!(fs::read_to_string(kept.join("scripts/helper.txt")).unwrap(), "synced");
        }
        assert!(!computer.native(".kuvo-code").exists());
        // The user's own folders are as they were.
        assert_eq!(text(&changed), "A newer version, synced since.");
        assert_eq!(text(&same), words("pptx", "synced"));

        // One moved back is the profile's own from then on.
        fs::rename(computer.retired().join("pdf"), computer.native("pdf")).unwrap();
        computer.deliver();
        assert_eq!(text(&computer.native("pdf")), words("pdf", "synced"));
        assert!(!computer.retired().join("pdf").exists());
    }

    #[test]
    fn changed_custom_and_unrelated_folders_stay_through_every_start() {
        let mut computer = Computer::new();
        // The same size, saved later.
        let source = computer.copied("edited");
        fs::remove_dir_all(source).unwrap();
        edit_later(&computer.native("edited").join("SKILL.md"), &words("edited", "SYNCED"));
        // A file added, also where the source is still there.
        computer.copied("added");
        fs::write(computer.native("added").join("mine.md"), "My notes.").unwrap();
        // The older bridge listed a folder that already had the name.
        let source = computer.synced.join("native");
        put(&source, "native", "from Claude");
        put(&computer.native("native"), "native", "my own words");
        computer.note("native", &source);
        // Never in the record.
        put(&computer.native("unrelated"), "unrelated", "mine");
        for _ in 0..3 {
            computer.deliver();
        }
        assert_eq!(text(&computer.native("edited")), words("edited", "SYNCED"));
        assert_eq!(
            fs::read_to_string(computer.native("added").join("mine.md")).unwrap(),
            "My notes."
        );
        assert_eq!(text(&computer.native("native")), words("native", "my own words"));
        assert_eq!(text(&computer.native("unrelated")), words("unrelated", "mine"));
        assert_eq!(computer.recorded(), ["added", "edited", "native"]);
        assert!(!computer.retired().exists());
    }

    #[test]
    fn a_removed_skills_old_copy_goes_and_a_same_named_one_gives_its_name_back() {
        let mut computer = Computer::new();
        // Copied from Kuvo's own skills, then removed in Marketplace.
        let removed = computer.own("removed", "old words");
        put(&computer.native("removed"), "removed", "old words");
        computer.note("removed", &removed);
        fs::remove_dir_all(removed).unwrap();
        // Copied, then changed in Kuvo: the current version takes the old one's place.
        let changed = computer.own("changed", "old words");
        put(&computer.native("changed"), "changed", "old words");
        computer.note("changed", &changed);
        put(&changed, "changed", "new words, and more");
        // A name already taken among the retired ones.
        put(&computer.retired().join("removed"), "removed", "retired before");
        computer.deliver();
        computer.deliver();
        assert!(!computer.native("removed").exists());
        assert_eq!(text(&computer.retired().join("removed")), words("removed", "retired before"));
        assert_eq!(text(&computer.retired().join("removed-2")), words("removed", "old words"));
        assert_eq!(text(&computer.native("changed")), words("changed", "new words, and more"));
        assert!(!computer.native("changed-kuvo-2").exists());
        assert_eq!(text(&computer.retired().join("changed")), words("changed", "old words"));
    }

    #[test]
    fn a_name_removed_in_marketplace_takes_kuvos_copy_and_leaves_the_profiles_own() {
        let computer = Computer::new();
        let shared = computer.own("shared", "from Marketplace");
        put(&computer.native("theirs"), "theirs", "the user's");
        computer.deliver();
        assert_eq!(text(&computer.native("shared")), words("shared", "from Marketplace"));
        fs::remove_dir_all(shared).unwrap();
        let removed = computer.home.root().join("box/marketplace/removed-skills.json");
        fs::create_dir_all(removed.parent().unwrap()).unwrap();
        fs::write(removed, r#"["shared","theirs"]"#).unwrap();
        computer.deliver();
        assert!(!computer.native("shared").exists());
        assert_eq!(text(&computer.native("theirs")), words("theirs", "the user's"));
        assert!(!computer.retired().exists());
    }

    #[test]
    fn malformed_records_and_entries_move_nothing() {
        let mut computer = Computer::new();
        let source = computer.copied("pdf");
        fs::remove_dir_all(&source).unwrap();
        let valid = computer.record["pdf"].clone();
        let stamp = valid.split_once('\0').unwrap().1.to_owned();
        for entry in [
            source.display().to_string(),
            format!("relative/pdf\0{stamp}"),
            format!("{}\0", source.display()),
            format!("{}\0two:files:old", source.display()),
            format!("{}\0{stamp}:1", source.display()),
            format!("{}\0{stamp}", computer.native("other").display()),
        ] {
            computer.record.insert("pdf".into(), entry.clone());
            computer.write_record();
            computer.deliver();
            assert_eq!(text(&computer.native("pdf")), words("pdf", "synced"), "{entry:?}");
            assert_eq!(computer.recorded(), ["pdf"], "{entry:?}");
        }
        // A name that leads out of the folder.
        let outside = computer.profile.join("config/outside");
        put(&outside, "pdf", "synced");
        computer.record = BTreeMap::from([("../outside".into(), valid)]);
        computer.write_record();
        computer.deliver();
        assert!(outside.join("SKILL.md").exists());
        for bytes in [&b"{not json"[..], br#"{"pdf":3}"#, b"[]"] {
            fs::write(computer.native(".kuvo-code"), bytes).unwrap();
            computer.deliver();
            assert_eq!(fs::read(computer.native(".kuvo-code")).unwrap(), bytes);
            assert!(computer.native("pdf").exists());
        }
        assert!(!computer.retired().exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_never_followed_or_moved() {
        use std::os::unix::fs::symlink;
        let mut computer = Computer::new();
        // The skill itself is a link to the user's folder.
        let linked = computer.copied("linked");
        fs::remove_dir_all(computer.native("linked")).unwrap();
        symlink(&linked, computer.native("linked")).unwrap();
        // A file in it is.
        let inside = computer.copied("inside");
        let helper = computer.native("inside").join("scripts/helper.txt");
        fs::remove_file(&helper).unwrap();
        symlink(inside.join("scripts/helper.txt"), &helper).unwrap();
        computer.deliver();
        assert_eq!(fs::read_link(computer.native("linked")).unwrap(), linked);
        assert!(fs::symlink_metadata(&helper).unwrap().is_symlink());
        assert!(!computer.retired().exists());

        // Nor is anything moved through a link where the retired ones go.
        computer.copied("pdf");
        let elsewhere = computer.synced.with_file_name("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        symlink(&elsewhere, computer.retired()).unwrap();
        computer.deliver();
        assert!(computer.native("pdf").join("SKILL.md").exists());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
}
