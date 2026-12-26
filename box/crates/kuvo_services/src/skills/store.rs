//! Local skills folder (`config/opencode/skills`), Recently Deleted (`trash/skills`), atomic
//! skill package staging, and `kuvo/skills*` + `kuvo/skill-trash*` routes.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::BTreeMap,
    fs, io::{self, Read}, path::{Path, PathBuf}, sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::StatusCode;
use kuvo_protocol::routes::{
    delete_kuvo_skills_name, get_kuvo_skill_trash, get_kuvo_skills, get_kuvo_skills_name,
    post_kuvo_skill_trash_id_restore, put_kuvo_skills_name,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::integrations::routes::EngineClient;
use crate::marketplace::skill_sources::{ArchivedSkill, LOCAL_SKILL, archive_skill, archived_skill_checked, owned_skill_path, restore_archive};

use super::names::{
    decode_uri_component, is_item_id, is_relative_file, is_skill_folder,
    skill_about, skill_name, skill_trash_entry,
};

pub const MARKETPLACE_SKILL: &str = ".kuvo-marketplace.json";
pub const SKILL_SOURCE_FILE: &str = ".kuvo-source.json";
pub const SKILL_TRASH_DAYS: i64 = 30;
pub use kuvo_setup::marketplace_data::{SkillFile, SkillSource};
pub use kuvo_store::skills::{SKILL_BYTES as SKILL_FILE_LIMIT, SKILL_FILES as SKILL_MAX_FILES};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillPackage {
    pub name: String, pub files: Vec<SkillFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source: Option<SkillSource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillFailureReason {
    TooLarge,
    ContainsLink,
    Unreadable,
    /// GitHub takes no more requests from this computer until then (milliseconds).
    GitHubLimit { until: i64 },
    /// GitHub didn't answer.
    GitHubUnreached,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct SkillFailure { pub status: u16, pub message: String, pub reason: Option<SkillFailureReason> }

impl SkillFailure {
    pub fn new(status: u16, message: impl Into<String>) -> Self { Self { status, message: message.into(), reason: None } }
    pub(super) fn because(mut self, reason: SkillFailureReason) -> Self {
        self.reason = Some(reason);
        self
    }
    /// What a client is told: its words, and of GitHub's limit when it ends, for the client to
    /// say in the person's own clock and to go on by itself then.
    pub(crate) fn told(&self) -> Value {
        if self.message.is_empty() { return json!({}); }
        match self.reason {
            Some(SkillFailureReason::GitHubLimit { until }) => json!({ "message": self.message, "reason": "githubLimit", "until": until }),
            Some(SkillFailureReason::GitHubUnreached) => json!({ "message": self.message, "reason": "githubUnreached" }),
            _ => json!({ "message": self.message }),
        }
    }
    pub fn into_refusal(self) -> Refusal {
        Refusal::json(StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY), self.told())
    }
}

pub use kuvo_setup::marketplace_data::{sha256_hex, pack_file, is_commit_id, is_repo_id, valid_skill_source};
pub fn valid_skill_files(files: &[SkillFile]) -> bool {
    kuvo_setup::marketplace_data::valid_files(files, SKILL_MAX_FILES, SKILL_FILE_LIMIT)
}

/// A size as people read it: "2.8 MB", "20 MB", "769 KB".
pub(crate) fn megabytes(bytes: u64) -> String {
    let (kb, mb) = (bytes.div_ceil(1024), bytes as f64 / (1024.0 * 1024.0));
    if kb < 1000 { format!("{kb} KB") } else if mb < 9.95 && (mb * 10.0).round() % 10.0 != 0.0 { format!("{mb:.1} MB") } else { format!("{mb:.0} MB") }
}

pub(crate) fn too_large(size: Option<u64>) -> SkillFailure {
    let most = megabytes(SKILL_FILE_LIMIT as u64);
    SkillFailure::new(422, match size {
        Some(size) => format!("This skill is {}. Kuvo takes one of up to {most}.", megabytes(size)),
        None => format!("This skill is larger than {most}, the most Kuvo takes."),
    })
}

pub(crate) fn too_many_files(count: usize) -> SkillFailure {
    SkillFailure::new(422, format!("This skill has {count} files. Kuvo takes one with up to {SKILL_MAX_FILES}."))
}

pub fn named_package(fallback: &str, files: Vec<SkillFile>) -> Result<SkillPackage, SkillFailure> {
    let bad = || SkillFailure::new(422, "That folder does not contain a complete skill.");
    if !valid_skill_files(&files) { return Err(bad()); }
    let readme = files.iter().find(|f| f.path == "SKILL.md").ok_or_else(bad)?;
    let bytes = STANDARD.decode(&readme.data).map_err(|_| bad())?;
    let about = skill_about(&String::from_utf8_lossy(&bytes));
    let name = skill_name(about.name.as_deref().filter(|s| !s.is_empty()).unwrap_or(fallback));
    if !is_item_id(&name) { return Err(SkillFailure::new(422, "Give the skill a name in SKILL.md.")); }
    Ok(SkillPackage { name, files, source: None })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadKind { Folder, Legacy, GitHubArchive, Managed }

pub fn local_skill(folder: &Path) -> Result<SkillPackage, SkillFailure> {
    read_package(folder, ReadKind::Folder)
}

pub(crate) fn github_archive(folder: &Path) -> Result<SkillPackage, SkillFailure> {
    read_package(folder, ReadKind::GitHubArchive)
}

/// A marker identifies the last installed revision, not necessarily the bytes
/// on disk. Only replace a copy we can verify against it or the restored files.
pub(crate) fn replaceable_copy(folder: &Path, wanted: &kuvo_setup::marketplace_data::InstalledSkill) -> bool {
    let Ok(mut package) = read_package(folder, ReadKind::Managed) else { return false };
    if legacy_source(folder) != wanted.source { return false; }
    package.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut previous = wanted.clone();
    previous.files.sort_by(|a, b| a.path.cmp(&b.path));
    if package.files == previous.files { return true; }
    previous.files = package.files;
    let revision = kuvo_setup::marketplace_data::skill_revision(&previous);
    files::text_of(&folder.join(MARKETPLACE_SKILL)).as_deref() == Some(revision.as_str())
}

fn read_package(folder: &Path, kind: ReadKind) -> Result<SkillPackage, SkillFailure> {
    if !folder.is_absolute() || !fs::symlink_metadata(folder).is_ok_and(|m| m.file_type().is_dir()) {
        return Err(SkillFailure::new(400, "Choose a folder on this computer that contains SKILL.md."));
    }
    let dir = kuvo_os::files::PinnedDirectory::open(folder).map_err(|error| {
        if error.kind() == io::ErrorKind::PermissionDenied {
            SkillFailure::new(400, format!("Could not read skill folder: {error}")).because(SkillFailureReason::Unreadable)
        } else {
            SkillFailure::new(400, "Choose a folder on this computer that contains SKILL.md.")
        }
    })?;
    read_pinned_package(&dir, folder, kind)
}

/// Walk from the recognized agent root again for each read. Keep every
/// parent pinned until the last file has been read, including on Windows.
pub(crate) fn import_package(root: &Path, folder: &Path) -> Result<SkillPackage, SkillFailure> {
    use kuvo_os::files::PinnedDirectory;
    let changed = || SkillFailure::new(409, "The skill folder changed. Open Import again.")
        .because(SkillFailureReason::Unreadable);
    let relative = folder.strip_prefix(root).map_err(|_| changed())?;
    if !root.is_absolute() || relative.as_os_str().is_empty() { return Err(changed()); }
    let mut dirs = vec![PinnedDirectory::open(root).map_err(|_| changed())?];
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else { return Err(changed()) };
        let name = name.to_str().ok_or_else(changed)?;
        let dir = dirs.last().unwrap().open_dir(name).map_err(|_| changed())?;
        dirs.push(dir);
    }
    read_pinned_package(dirs.last().unwrap(), folder, ReadKind::Folder)
}

fn read_pinned_package(dir: &kuvo_os::files::PinnedDirectory, folder: &Path, kind: ReadKind) -> Result<SkillPackage, SkillFailure> {
    let (mut files, mut size) = (Vec::new(), 0usize);
    read_local_dir(dir, Some(folder), "", &mut files, &mut size, kind)?;
    let fb = folder.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    named_package(&fb, files)
}

fn read_local_dir(dir: &kuvo_os::files::PinnedDirectory, folder: Option<&Path>, prefix: &str, files: &mut Vec<SkillFile>, size: &mut usize, kind: ReadKind) -> Result<(), SkillFailure> {
    use kuvo_os::files::EntryKind;
    let entries = dir.entries()
        .map_err(|e| SkillFailure::new(400, format!("Could not read skill folder: {e}")).because(SkillFailureReason::Unreadable))?;
    for (raw_name, entry_kind) in entries {
        let name = raw_name.into_string().map_err(|_| SkillFailure::new(422, "A skill file has an unsupported name."))?;
        if name.starts_with('.') {
            // A local skill can have been moved inside a shared folder.
            // Never package any part of it, even on a managed restore.
            if name.eq_ignore_ascii_case(LOCAL_SKILL) {
                return Err(SkillFailure::new(422, "This folder contains a skill restored only on this computer."));
            }
            // An older skill's own: where it came from (read apart), and Finder's folder notes.
            let file = entry_kind == EntryKind::File;
            let known = file && ((prefix.is_empty() && name == SKILL_SOURCE_FILE) || name == ".DS_Store");
            if kind == ReadKind::Managed && !(file && prefix.is_empty() && matches!(name.as_str(), MARKETPLACE_SKILL | SKILL_SOURCE_FILE)) {
                return Err(SkillFailure::new(422, "The skill has additional hidden files."));
            }
            if kind == ReadKind::Legacy && !known { return Err(SkillFailure::new(422, "This old skill has hidden files. Kuvo cannot share it without losing files.")); }
            continue;
        }
        let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        if !is_relative_file(&rel) || (!matches!(kind, ReadKind::GitHubArchive | ReadKind::Managed) && rel.split('/').count() > 12) || !matches!(entry_kind, EntryKind::File | EntryKind::Directory) {
            let error = SkillFailure::new(422, "Skill folders can contain regular files and folders only.");
            return Err(if entry_kind == EntryKind::Link { error.because(SkillFailureReason::ContainsLink) } else { error });
        }
        if let Some(folder) = folder { super::look::check_file(&folder.join(&rel))?; }
        if entry_kind == EntryKind::Directory {
            let child = dir.open_dir(&name).map_err(|error| {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    SkillFailure::new(400, format!("Could not read skill folder: {error}")).because(SkillFailureReason::Unreadable)
                } else {
                    SkillFailure::new(422, "Skill folders cannot contain links.").because(SkillFailureReason::ContainsLink)
                }
            })?;
            read_local_dir(&child, folder, &rel, files, size, kind)?;
            continue;
        }
        let file = dir.open_entry_allowing_links(&name).map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied => {
                SkillFailure::new(400, format!("Could not read skill folder: {error}")).because(SkillFailureReason::Unreadable)
            }
            _ => SkillFailure::new(422, "Skill folders can contain regular files and folders only."),
        })?;
        let bytes = read_regular_nofollow(file, files.len(), *size, kind)?;
        if rel == "SKILL.md" && bytes.len() > kuvo_setup::marketplace_data::README_BYTES {
            return Err(SkillFailure::new(422, format!("SKILL.md is {} bytes. Reduce it to 1 MiB or less.", bytes.len())).because(SkillFailureReason::TooLarge));
        }
        *size += bytes.len();
        files.push(pack_file(&rel, &bytes));
    }
    Ok(())
}

fn read_regular_nofollow(mut file: fs::File, count: usize, size: usize, kind: ReadKind) -> Result<Vec<u8>, SkillFailure> {
    let only = || SkillFailure::new(422, "Skill folders can contain regular files and folders only.");
    let meta = file.metadata().map_err(|_| only())?;
    let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
    let (max_files, max_bytes) = if kind == ReadKind::GitHubArchive {
        (kuvo_store::skills::SKILL_FILES, kuvo_store::skills::SKILL_BYTES)
    } else { (SKILL_MAX_FILES, SKILL_FILE_LIMIT) };
    if !meta.is_file() {
        return Err(only());
    }
    if count >= max_files || size.saturating_add(len) > max_bytes {
        let reason = if count >= max_files {
            format!("At least {} files. Remove files to fit the {max_files} file limit.", count + 1)
        } else {
            format!("At least {} bytes. Reduce to {} MiB or less.", size.saturating_add(len), max_bytes / (1024 * 1024))
        };
        return Err(SkillFailure::new(422, reason).because(SkillFailureReason::TooLarge));
    }
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).map_err(|_| SkillFailure::new(409, "A skill file changed while it was read."))?;
    if file.read(&mut [0u8;1]).map_err(|_| SkillFailure::new(409,"A skill file changed while it was read."))? != 0 {
        return Err(SkillFailure::new(409,"A skill file changed while it was read."));
    }
    Ok(buf)
}

#[derive(Debug, Clone)]
pub struct EngineSkill { pub id: String, pub path: Option<String> }

pub struct SkillStore {
    pub home: PathBuf, pub account_home: PathBuf, pub skills_dir: PathBuf,
    pub trash_dir: PathBuf, pub engine: EngineClient,
}

impl SkillStore {
    pub fn for_home(home: &Path, account_home: &Path) -> Self {
        let skills_dir = kuvo_store::skills::store(home);
        Self { home: home.to_owned(), account_home: account_home.to_owned(), skills_dir, trash_dir: home.join("trash").join("skills"), engine: EngineClient::new(None) }
    }
    /// The skills OpenCode found, read from its one server while it runs.
    pub fn with_engine(mut self, engine: kuvo_engine::Engine) -> Self {
        self.engine = EngineClient::new(Some(engine));
        self
    }
    pub fn trash_record_path(&self, id: &str) -> PathBuf { self.trash_dir.join(format!(".{id}.json")) }

    pub(crate) fn projection_lock(&self) -> PathBuf { self.home.join("box/marketplace/skills.lock") }

    pub(crate) fn mutation_lock(&self) -> io::Result<kuvo_store::locks::OwnedLock> {
        let guard = kuvo_store::locks::OwnedLock::acquire(&self.projection_lock(), Duration::from_secs(15))?;
        self.recover_swaps()?;
        crate::marketplace::skill_sources::recover_archives(&self.home, &self.skills_dir, &self.trash_dir)?;
        Ok(guard)
    }

    pub fn skill_folders(&self) -> Vec<String> {
        if !crate::marketplace::skill_sources::plain_store_root(&self.home, &self.skills_dir) { return Vec::new(); }
        let mut list: Vec<String> = kuvo_store::files::list_of(&self.skills_dir).into_iter().filter_map(|o| o.into_string().ok())
            .filter(|n| !n.starts_with('.') && crate::marketplace::skill_sources::owned_skill_path(&self.home, &self.skills_dir, &self.skills_dir.join(n)) && fs::symlink_metadata(self.skills_dir.join(n)).is_ok_and(|m| m.is_dir())).collect();
        list.sort();
        list
    }

    pub fn skill_sources(&self) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        if !crate::marketplace::skill_sources::plain_store_root(&self.home, &self.skills_dir) { return out; }
        for name in kuvo_store::files::list_of(&self.skills_dir).into_iter().filter_map(|o| o.into_string().ok()) {
            if !crate::marketplace::skill_sources::owned_skill_path(&self.home, &self.skills_dir, &self.skills_dir.join(&name)) { continue; }
            let Some(Value::Object(obj)) = fs::read_to_string(self.skills_dir.join(&name).join(SKILL_SOURCE_FILE)).ok().and_then(|t| serde_json::from_str(&t).ok()) else { continue };
            let Some(repo) = obj.get("repository").and_then(Value::as_str) else { continue };
            let mut m = Map::from_iter([("repository".into(), json!(repo)), ("path".into(), json!(obj.get("path").and_then(Value::as_str).unwrap_or("")))]);
            if let Some(c) = obj.get("commit").and_then(Value::as_str).filter(|c| is_commit_id(c)) { m.insert("commit".into(), json!(c)); }
            out.insert(name, Value::Object(m));
        }
        out
    }

    pub fn clear_skill_trash(&self, now: i64) {
        self.sweep_skill_trash(now);
    }

    fn sweep_skill_trash(&self, now: i64) -> Option<i64> {
        if !crate::marketplace::skill_sources::plain_store_root(&self.home, &self.trash_dir) { return None; }
        let mut next = None;
        for id in kuvo_store::files::list_of(&self.trash_dir).into_iter().filter_map(|o| o.into_string().ok()) {
            let Some(entry) = skill_trash_entry(&id) else { continue; };
            let expires = entry.deleted.saturating_add(SKILL_TRASH_DAYS * 86_400);
            let due = if expires <= now {
                let p = self.trash_dir.join(&id);
                let in_move = self.trash_dir.join(format!(".{id}.move.json"));
                // Never retire an archive whose move is still being recovered.
                if let Ok(_guard) = kuvo_store::locks::OwnedLock::acquire(&self.projection_lock(), Duration::ZERO)
                    && matches!(fs::symlink_metadata(&in_move), Err(e) if e.kind() == io::ErrorKind::NotFound)
                    && files::remove_tree_synced(&p).and_then(|()| files::remove_file_synced(&self.trash_record_path(&id))).is_ok()
                { continue; }
                now.saturating_add(86_400)
            } else { expires };
            next = Some(next.map_or(due, |old: i64| old.min(due)));
        }
        next
    }

    pub fn skill_trash_entries(&self) -> Vec<Value> {
        if !crate::marketplace::skill_sources::plain_store_root(&self.home, &self.trash_dir) { return Vec::new(); }
        let mut entries: Vec<(i64, String, Value)> = Vec::new();
        for id in kuvo_store::files::list_of(&self.trash_dir).into_iter().filter_map(|o| o.into_string().ok()) {
            let Some(e) = skill_trash_entry(&id) else { continue };
            let away = self.trash_dir.join(&id);
            if !fs::metadata(&away).is_ok_and(|m| m.is_dir()) && !fs::symlink_metadata(&away).is_ok_and(|m| m.file_type().is_symlink()) { continue; }
            let about = skill_about(&kuvo_store::files::text_of(&away.join("SKILL.md")).unwrap_or_default());
            let mut m = Map::from_iter([
                ("id".into(), json!(id)), ("folder".into(), json!(e.folder)),
                ("name".into(), json!(about.name.filter(|s| !s.is_empty()).unwrap_or_else(|| e.folder.clone()))),
                ("deleted".into(), json!(e.deleted)), ("goes".into(), json!(e.deleted + SKILL_TRASH_DAYS * 86_400)),
            ]);
            if let Some(d) = about.description.filter(|s| !s.is_empty()) { m.insert("description".into(), json!(d)); }
            entries.push((e.deleted, id, Value::Object(m)));
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        entries.into_iter().map(|(_, _, v)| v).collect()
    }

    /// The old package stays named beside the new one until the replacement
    /// is durable. This is also the rollback rule on platforms without an
    /// atomic directory exchange. Only the marketplace projection lock runs
    /// managed swaps and recovery.
    pub(crate) fn recover_swaps(&self) -> io::Result<()> {
        if !crate::marketplace::skill_sources::plain_store_root(&self.home, &self.skills_dir) { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Kuvo’s skills folder points outside its own directory.")); }
        for entry in files::list_checked(&self.skills_dir)? {
            let Some(name) = entry.to_str().and_then(|n| n.strip_prefix('.')) else { continue };
            if let Some(skill) = name.strip_suffix(".kuvo-retiring").filter(|name| is_item_id(name)) {
                let marker = self.skills_dir.join(&entry);
                require_intent(&marker)?;
                self.finish_retirement(skill, &marker)?;
                continue;
            }
            let Some(skill) = name.strip_suffix(".kuvo-installing").filter(|name| is_item_id(name)) else { continue };
            let marker = self.skills_dir.join(&entry);
            require_intent(&marker)?;
            let target = self.skills_dir.join(skill);
            let prior = self.skills_dir.join(format!(".{skill}.kuvo-before"));
            let stage = self.skills_dir.join(format!(".{skill}.kuvo-next"));
            let has_prior = match fs::symlink_metadata(&prior) {
                Ok(meta) if meta.is_dir() => true,
                Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            match fs::symlink_metadata(&target) {
                Ok(meta) if meta.is_dir() && files::read(&target.join(MARKETPLACE_SKILL))?.is_some() => {
                    seal_package(&target)?;
                }
                Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("A skill named {skill} is already installed."))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if has_prior {
                        seal_package(&prior)?;
                        files::replace_synced(&prior, &target)?;
                    }
                }
                Err(error) => return Err(error),
            }
            files::remove_tree_synced(&prior)?;
            files::remove_tree_synced(&stage)?;
            files::remove_file_synced(&marker)?;
        }
        Ok(())
    }

    /// Retire the published name first. A partial recursive removal can never
    /// leave a package without its managed marker visible as an unmanaged skill.
    pub(crate) fn retire_managed(&self, name: &str) -> io::Result<()> {
        let target = self.skills_dir.join(name);
        let retired = self.skills_dir.join(format!(".{name}.kuvo-retired"));
        let marker = self.skills_dir.join(format!(".{name}.kuvo-retiring"));
        require_absent(&retired)?;
        files::write_new(&marker, b"1")?;
        files::replace_synced(&target, &retired)?;
        self.finish_retirement(name, &marker)
    }

    fn finish_retirement(&self, name: &str, marker: &Path) -> io::Result<()> {
        let retired = self.skills_dir.join(format!(".{name}.kuvo-retired"));
        // A failed rename barrier may have published the hidden name already.
        // Seal it (and the absence of the visible name) before cleanup.
        files::sync_parent(&retired)?;
        files::remove_tree_synced(&retired)?;
        files::remove_file_synced(marker)
    }

    /// A pre-library, Kuvo-owned package. Never guess at external folders,
    /// silently omit hidden files or flatten links when adopting old work.
    pub(crate) fn legacy_package(&self, name: &str) -> Result<Option<SkillPackage>, SkillFailure> {
        if !is_item_id(name) { return Err(SkillFailure::new(422, "This old skill has an unsupported folder name.")); }
        let folder = self.skills_dir.join(name);
        if !crate::marketplace::skill_sources::owned_skill_path(&self.home, &self.skills_dir, &folder) {
            return Err(SkillFailure::new(409, "Kuvo’s skills folder points outside its own directory."));
        }
        match fs::symlink_metadata(&folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if kuvo_store::skills::real_directory(&meta) => {},
            _ => return Err(SkillFailure::new(409, "This old skill is not a regular folder.")),
        }
        if fs::symlink_metadata(folder.join(MARKETPLACE_SKILL)).is_ok() { return Ok(None); }
        let mut list = Vec::new();
        let mut size = 0;
        let dir = kuvo_os::files::PinnedDirectory::open(&folder)
            .map_err(|_| SkillFailure::new(409, "This old skill is not a regular folder."))?;
        read_local_dir(&dir, None, "", &mut list, &mut size, ReadKind::Legacy)?;
        list.sort_by(|a,b| a.path.cmp(&b.path));
        if !kuvo_setup::marketplace_data::valid_catalog_skill_files(&list) {
            return Err(SkillFailure::new(422, "This old skill cannot be shared without losing files."));
        }
        let text = list.iter().find(|f| f.path == "SKILL.md").and_then(|f| STANDARD.decode(&f.data).ok())
            .and_then(|b| String::from_utf8(b).ok()).filter(|t| !t.contains('\0'))
            .ok_or_else(|| SkillFailure::new(422, "This old skill’s SKILL.md is not text."))?;
        if skill_about(&text).name.as_deref() != Some(name) {
            return Err(SkillFailure::new(422, "This old skill’s name and folder name disagree. Kuvo cannot share it safely."));
        }
        Ok(Some(SkillPackage {name:name.into(), files:list, source:legacy_source(&folder)}))
    }

    pub(crate) fn matching_legacy(&self, skill: &SkillPackage) -> bool {
        let Ok(Some(legacy)) = self.legacy_package(&skill.name) else { return false; };
        let mut files = skill.files.clone();
        files.sort_by(|a,b| a.path.cmp(&b.path));
        legacy.files == files && legacy.source == skill.source
    }

    pub fn write_skill_package(&self, skill: &SkillPackage, managed: Option<&str>) -> Result<(), SkillFailure> {
        let ok = if managed.is_some() { is_item_id(&skill.name) && valid_skill_files(&skill.files) }
            else { is_skill_folder(&skill.name) && skill.files.iter().any(|f| f.path == "SKILL.md") };
        if !ok { return Err(SkillFailure::new(422, "That skill’s files could not be verified.")); }
        // Managed callers already serialize through the Marketplace projector.
        let _guard = if managed.is_none() {
            let guard = self.mutation_lock().map_err(|e| SkillFailure::new(502, e.to_string()))?;
            Some(guard)
        } else { None };
        let target = self.skills_dir.join(&skill.name);
        let replacing = match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_dir() => true,
            Ok(_) => return Err(SkillFailure::new(409, format!("A skill named {} is already installed on this computer.", skill.name))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(SkillFailure::new(502, e.to_string())),
        };
        if replacing && (managed.is_none() || files::read(&target.join(MARKETPLACE_SKILL)).map_err(|e| SkillFailure::new(502, e.to_string()))?.is_none()) {
            // Once the signed library contains exactly these bytes, adopt the
            // folder in place by marking it. No local file is rewritten.
            if let Some(rev) = managed && self.matching_legacy(skill) {
                files::write_atomic(&target.join(MARKETPLACE_SKILL), rev.as_bytes()).map_err(|e| SkillFailure::new(502, e.to_string()))?;
                return Ok(());
            }
            return Err(SkillFailure::new(409, format!("A skill named {} is already installed on this computer.", skill.name)));
        }
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|e| SkillFailure::new(502, e.to_string()))?;
        let staging = self.skills_dir.join(if managed.is_some() {
            format!(".{}.kuvo-next", skill.name)
        } else {
            format!(".{}.kuvo-new-{}", skill.name, hex::encode(nonce))
        });
        let prev = self.skills_dir.join(format!(".{}.kuvo-before", skill.name));
        let marker = self.skills_dir.join(format!(".{}.kuvo-installing", skill.name));
        let res = (|| -> io::Result<()> {
            if managed.is_some() {
                require_absent(&staging)?;
                require_absent(&prev)?;
                files::write_new(&marker, b"1")?;
            }
            for f in &skill.files {
                let bytes = STANDARD.decode(&f.data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                kuvo_store::files::write_atomic(&staging.join(&f.path), &bytes)?;
            }
            if let Some(src) = &skill.source {
                kuvo_store::files::write_atomic(&staging.join(SKILL_SOURCE_FILE), &serde_json::to_vec(src).map_err(io::Error::other)?)?;
            }
            if let Some(m) = managed { kuvo_store::files::write_atomic(&staging.join(MARKETPLACE_SKILL), m.as_bytes())?; }
            seal_package(&staging)?;
            if replacing {
                seal_package(&target)?;
                files::replace_synced(&target, &prev)?;
            }
            files::replace_synced(&staging, &target)?;
            if replacing { files::remove_tree_synced(&prev)?; }
            if managed.is_some() { files::remove_file_synced(&marker)?; }
            Ok(())
        })();
        // A managed swap's staged/previous names are its recovery evidence.
        // Never clean them on an ambiguous publication failure.
        if managed.is_none() && res.is_err() { let _ = files::remove_tree_synced(&staging); }
        res.map_err(|e| SkillFailure::new(502, e.to_string()))
    }

    /// One of this computer's own skills into its Recently Deleted, with no setup-wide record:
    /// it's restored as it was, on this computer only. The mutation lock is held.
    fn put_away(&self, folder: &Path, name: &str) -> io::Result<()> {
        archive_skill(&self.home, &self.skills_dir, &self.trash_dir, folder, name, "")
    }

    /// `put_away` for a skill kept after a shared one of its name was removed.
    pub(crate) fn trash_own(&self, folder: &Path) -> Result<(), SkillFailure> {
        let failed = |e: io::Error| SkillFailure::new(502, e.to_string());
        let guard = self.mutation_lock().map_err(failed)?;
        let name = folder.file_name().and_then(|name| name.to_str()).filter(|name| is_skill_folder(name));
        let Some(name) = name.filter(|_| crate::marketplace::skill_sources::owned_skill_path(&self.home, &self.skills_dir, folder)) else {
            return Err(SkillFailure::new(409, "That skill is not a regular folder in Kuvo’s skills."));
        };
        if fs::symlink_metadata(folder.join(MARKETPLACE_SKILL)).is_ok() {
            return Err(SkillFailure::new(409, "The installed skill changed. Read it again first."));
        }
        self.put_away(folder, name).map_err(failed)?;
        drop(guard);
        self.clear_skill_trash(now_secs());
        Ok(())
    }

    pub async fn engine_skills(&self) -> Vec<EngineSkill> {
        let Some(t) = self.engine.target().await else { return Vec::new() };
        let _ = self.engine.call(&t, reqwest::Method::GET, "/api/provider", None).await;
        let Some(Value::Array(items)) = self.engine.call(&t, reqwest::Method::GET, "/api/skill", None).await else { return Vec::new() };
        items.into_iter().filter_map(|i| {
            let o = i.as_object()?;
            Some(EngineSkill { id: o.get("id")?.as_str()?.into(), path: o.get("path").and_then(Value::as_str).map(str::to_owned) })
        }).collect()
    }

    /// A folder skill from Recently Deleted (`id`, its entry) put back under its name: never over
    /// one by that name now, nor beside one found elsewhere by it, which it would hide: one the
    /// engine lists (the one put away, which it can list a moment longer, doesn't count), or one
    /// in a folder every agent reads skills from, which is how they're found while it's stopped.
    pub async fn restore_trashed(self: &Arc<Self>, id: &str) -> Result<String, (StatusCode, Value)> {
        let Some(parsed) = skill_trash_entry(id) else { return Err(refused(StatusCode::BAD_REQUEST, "That isn’t an entry in Recently Deleted.")); };
        let away = self.trash_dir.join(id);
        if !fs::symlink_metadata(&away).is_ok_and(|m| kuvo_store::skills::real_directory(&m)) { return Err((StatusCode::NOT_FOUND, json!({}))); }
        let name = parsed.folder;
        let id = id.to_owned();
        if self.skills_dir.join(&name).exists() { return Err(refused(StatusCode::CONFLICT, format!("There’s a skill called {name} now. Delete it first to restore this one."))); }
        let prefix = format!("{}{}", self.skills_dir.display(), std::path::MAIN_SEPARATOR);
        if let Some(other) = self.engine_skills().await.into_iter().find(|e| e.id == name && !e.path.as_deref().is_some_and(|p| p.starts_with(&prefix))) {
            return Err(refused(StatusCode::CONFLICT, format!("There’s a skill called {name} {}, so this one can’t be restored under that name.", self.skill_place(other.path.as_deref()))));
        }
        let found = crate::marketplace::skill_sources::global_skill_roots(&self.home, &self.account_home).await.into_iter()
            .filter(|root| !root.starts_with(&self.skills_dir))
            .map(|root| root.join(&name).join("SKILL.md"))
            .find(|file| file.is_file());
        if let Some(file) = found {
            return Err(refused(StatusCode::CONFLICT, format!("There’s a skill called {name} {}, so this one can’t be restored under that name.", self.skill_place(file.to_str()))));
        }
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = store.mutation_lock().map_err(|e| refused(StatusCode::BAD_GATEWAY, e.to_string()))?;
            let bad_record = || refused(StatusCode::CONFLICT, "This skill’s record in Recently Deleted can’t be read, so it can’t be restored.");
            // Older local entries have only a name and deletion time.
            let record = archived_skill_checked(&store.trash_dir, &id).map_err(|_| bad_record())?
                .unwrap_or_else(|| ArchivedSkill {
                    name: name.clone(), folder: store.skills_dir.join(&name).to_string_lossy().into_owned(),
                    key: String::new(), managed: false,
                });
            if record.managed && !record.key.is_empty() {
                return Err(refused(StatusCode::CONFLICT, "Restore this shared skill in Marketplace."));
            }
            let back = Path::new(&record.folder);
            if !owned_skill_path(&store.home, &store.skills_dir, back)
                || require_absent(back).is_err() || require_absent(&store.skills_dir.join(&name)).is_err()
            {
                return Err(refused(StatusCode::CONFLICT, format!("There’s a skill called {name} now. Delete it first to restore this one.")));
            }
            restore_archive(&store.home, &store.skills_dir, &store.trash_dir, &id, &record)
                .map_err(|e| {
                    let status = if e.kind() == io::ErrorKind::AlreadyExists { StatusCode::CONFLICT } else { StatusCode::BAD_GATEWAY };
                    refused(status, e.to_string())
                })?;
            Ok(name)
        }).await.map_err(|e| refused(StatusCode::BAD_GATEWAY, e.to_string()))?
    }

    /// Where a skill's file is, in words: "built in", "in ~/.claude/skills", or elsewhere.
    pub fn skill_place(&self, file: Option<&str>) -> String {
        let Some(f) = file.filter(|s| !s.is_empty()) else { return "elsewhere".into() };
        if f.starts_with("/builtin/") { return "built in".into(); }
        let dir = Path::new(f).parent().and_then(Path::parent).unwrap_or_else(|| Path::new(f));
        match dir.strip_prefix(&self.account_home) {
            Ok(rel) if rel.as_os_str().is_empty() => "in ~".into(),
            Ok(rel) => format!("in ~/{}", rel.to_string_lossy()),
            Err(_) => format!("in {}", dir.display()),
        }
    }

    pub fn start_trash_sweeper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let s = self.clone();
        tokio::spawn(async move {
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            files.set_targets(Vec::new(), vec![(s.trash_dir.clone(), false)]);
            loop {
                let store = s.clone();
                let due = match tokio::task::spawn_blocking(move || store.sweep_skill_trash(now_secs())).await {
                    Ok(next) => next,
                    Err(_) => return,
                };
                tokio::select! {
                    _ = files.changed() => {},
                    _ = async {
                        match due {
                            Some(at) => timer_fires::sleep(Timer::SkillsDaily, Duration::from_secs(at.saturating_sub(now_secs()).max(0) as u64)).await,
                            None => std::future::pending().await,
                        }
                    } => {},
                }
            }
        })
    }

}

/// COMPAT(2027-03-11): Where an older skill came from on GitHub (`.kuvo-source.json`), where that's complete enough to
/// share: its repository, folder and exact commit. Older installs that kept no commit have none.
/// Goes when all supported peers, clients and rollback releases use the replacement.
fn legacy_source(folder: &Path) -> Option<SkillSource> {
    let path = folder.join(SKILL_SOURCE_FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !kuvo_store::skills::real_file(&meta) || meta.len() > 16 * 1024 { return None; }
    let source: SkillSource = serde_json::from_slice(&files::read(&path).ok()??).ok()?;
    kuvo_setup::marketplace_data::valid_skill_source(&source).then_some(source)
}

fn require_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("A skill staging entry already exists at {}.", path.display()))),
    }
}

fn require_intent(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() || files::read(path)?.as_deref() != Some(b"1") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid skill operation marker"));
    }
    files::seal_file(path)
}

fn seal_package(path: &Path) -> io::Result<()> {
    files::sync_tree(path, path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    files::sync_parent(path)
}

pub use kuvo_store::now_secs;
fn decode_param(raw: Option<&str>) -> Result<String, Refusal> {
    decode_uri_component(raw.unwrap_or("")).ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a path."))
}
fn check_guards(folder: &Path, file: &Path, body: &Value) -> Result<(), Refusal> {
    if fs::symlink_metadata(folder).is_ok_and(|m| !m.is_dir()) || fs::symlink_metadata(file).is_ok_and(|m| !m.is_file()) {
        return Err(Refusal::new(StatusCode::CONFLICT, "That skill is not a regular folder in Kuvo’s skills."));
    }
    if kuvo_store::files::text_of(&folder.join(MARKETPLACE_SKILL)).is_some() {
        return Err(Refusal::new(StatusCode::CONFLICT, "Change this setup-wide skill in Marketplace."));
    }
    if let Some(was) = body.as_object().and_then(|o| o.get("was"))
        && kuvo_store::files::text_of(file).map(Value::String).unwrap_or(Value::Null) != *was
    { return Err(Refusal::new(StatusCode::CONFLICT, "It changed since you read it.")); }
    Ok(())
}

pub fn register(routes: &mut Registry, store: Arc<SkillStore>) {
    let s = store.clone();
    routes.register::<get_kuvo_skills::Spec, _, _>(Access::Any, move |_| {
        let s = s.clone();
        async move { Ok(RouteReply::json_as_kept::<200>(json!({ "folder": s.skills_dir.to_string_lossy(), "folders": s.skill_folders(), "github": s.skill_sources() }))) }
    });
    let s = store.clone();
    routes.register::<get_kuvo_skills_name::Spec, _, _>(Access::Any, move |call| {
        let (s, raw) = (s.clone(), call.param("name").map(str::to_owned));
        async move {
            let name = decode_param(raw.as_deref())?;
            if !is_skill_folder(&name) { return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a skill’s name.")); }
            let folder = s.skills_dir.join(&name);
            if !crate::marketplace::skill_sources::owned_skill_path(&s.home, &s.skills_dir, &folder) { return Err(Refusal::json(StatusCode::NOT_FOUND, json!({}))); }
            kuvo_store::files::text_of(&folder.join("SKILL.md"))
                .map(|text| RouteReply::json::<200>(get_kuvo_skills_name::Status200 { text }))
                .ok_or_else(|| Refusal::json(StatusCode::NOT_FOUND, json!({})))
        }
    });
    let s = store.clone();
    routes.register::<put_kuvo_skills_name::Spec, _, _>(Access::Any, move |call| {
        let (s, raw, bytes) = (s.clone(), call.param("name").map(str::to_owned), call.request.body.clone());
        async move {
            let name = decode_param(raw.as_deref())?;
            if !is_skill_folder(&name) { return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a skill’s name.")); }
            let (folder, body) = (s.skills_dir.join(&name), serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null));
            let file = folder.join("SKILL.md");
            let text = body.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty())
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, r#"Send the skill's SKILL.md as {"text": …}."#))?.to_owned();
            let is_new = body.get("new").and_then(Value::as_bool) == Some(true);
            let engine_conflict = is_new && s.engine_skills().await.iter().any(|e| e.id == name);
            tokio::task::spawn_blocking(move || {
                let _guard = s.mutation_lock().map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
                if !crate::marketplace::skill_sources::owned_skill_path(&s.home, &s.skills_dir, &folder) { return Err(Refusal::new(StatusCode::CONFLICT, "That skill is not a regular folder in Kuvo’s skills.")); }
                check_guards(&folder, &file, &body)?;
                if is_new {
                    if skill_name(&name) != name { return Err(Refusal::new(StatusCode::BAD_REQUEST, "Names use lowercase letters a to z, digits and hyphens.")); }
                    if folder.exists() || engine_conflict { return Err(Refusal::new(StatusCode::CONFLICT, format!("There’s a skill called {name} already."))); }
                } else if !folder.exists() { return Err(Refusal::json(StatusCode::NOT_FOUND, json!({}))); }
                else if s.skill_sources().contains_key(&name) { return Err(Refusal::new(StatusCode::CONFLICT, format!("{name} came from GitHub, so it isn’t edited here."))); }
                fs::create_dir_all(&folder).map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
                kuvo_store::files::write_atomic(&file, text.as_bytes()).map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
                Ok(RouteReply::json::<200>(put_kuvo_skills_name::Status200 {}))
            }).await.map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?
        }
    });
    let s = store.clone();
    routes.register::<delete_kuvo_skills_name::Spec, _, _>(Access::Any, move |call| {
        let (s, raw, bytes) = (s.clone(), call.param("name").map(str::to_owned), call.request.body.clone());
        async move {
            let name = decode_param(raw.as_deref())?;
            if !is_skill_folder(&name) { return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn’t a skill’s name.")); }
            let (folder, body) = (s.skills_dir.join(&name), serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null));
            tokio::task::spawn_blocking(move || {
                let guard = s.mutation_lock().map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
                if !crate::marketplace::skill_sources::owned_skill_path(&s.home, &s.skills_dir, &folder) { return Err(Refusal::new(StatusCode::CONFLICT, "That skill is not a regular folder in Kuvo’s skills.")); }
                check_guards(&folder, &folder.join("SKILL.md"), &body)?;
                if !folder.exists() { return Err(Refusal::json(StatusCode::NOT_FOUND, json!({}))); }
                s.put_away(&folder, &name).map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
                drop(guard);
                s.clear_skill_trash(now_secs());
                Ok(RouteReply::json::<200>(delete_kuvo_skills_name::Status200 {}))
            }).await.map_err(|e| Refusal::new(StatusCode::BAD_GATEWAY, e.to_string()))?
        }
    });
    let s = store.clone();
    routes.register::<get_kuvo_skill_trash::Spec, _, _>(Access::Any, move |_| {
        let s = s.clone();
        async move { s.clear_skill_trash(now_secs()); Ok(RouteReply::json_as_kept::<200>(json!({ "entries": s.skill_trash_entries() }))) }
    });
    routes.register::<post_kuvo_skill_trash_id_restore::Spec, _, _>(Access::Any, move |call| {
        let (s, raw) = (store.clone(), call.param("id").map(str::to_owned));
        async move {
            s.clear_skill_trash(now_secs());
            let id = decode_param(raw.as_deref())?;
            if archived_skill_checked(&s.trash_dir, &id).is_ok_and(|record| record.is_some_and(|r| !r.key.is_empty())) {
                return Err(Refusal::new(StatusCode::CONFLICT, "Restore this setup-wide skill in Marketplace."));
            }
            let name = s.restore_trashed(&id).await.map_err(|(status, body)| Refusal::json(status, body))?;
            Ok(RouteReply::json::<200>(post_kuvo_skill_trash_id_restore::Status200 { name }))
        }
    });
}

fn refused(status: StatusCode, message: impl Into<String>) -> (StatusCode, Value) {
    (status, json!({ "message": message.into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_folder_swapped_for_a_link_is_not_followed() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"secret").unwrap();
        let parent = tmp.path().join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();
        let pinned = kuvo_os::files::PinnedDirectory::open(&parent).unwrap();
        let kind = pinned.entries().unwrap().into_iter().find(|(name, _)| name == "child").unwrap().1;
        assert_eq!(kind, kuvo_os::files::EntryKind::Directory);
        fs::remove_dir(&child).unwrap();
        symlink(&outside, &child).unwrap();
        assert!(pinned.open_dir("child").is_err(), "a swapped folder link is not followed");
    }
}
