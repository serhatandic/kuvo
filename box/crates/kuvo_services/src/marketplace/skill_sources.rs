//! Kuvo skill discovery, read-only project skills, and archiving/restoring.

use std::{collections::{BTreeMap, HashSet}, fs, io, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use kuvo_store::files;

use crate::{
    integrations::routes::EngineClient,
    skills::{names::{is_item_id, is_skill_folder, skill_about, skill_trash_entry}, store::{MARKETPLACE_SKILL, now_secs}},
};

pub const AGENT_PLACES: &[&str] = &[".claude", ".codex", ".agents", ".cursor", ".grok", ".gemini", ".opencode"];

#[derive(Debug, Clone)]
pub struct FolderSkill { pub id: String, pub title: String, pub summary: String, pub folder: PathBuf, pub text: String }

impl FolderSkill {
    /// By its SKILL.md's name or its folder's.
    pub fn is_named(&self, name: &str) -> bool {
        self.id == name || self.folder.file_name().is_some_and(|base| base == name)
    }
}

pub use kuvo_setup::marketplace_data::BuiltinSkill;

#[derive(Debug, Clone)]
pub struct BuiltinOffer { pub skill: BuiltinSkill, pub text: Option<String> }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedSkill {
    pub name: String,
    /// Empty for a local deletion, which no shared restore can match.
    pub key: String,
    pub folder: String,
    #[serde(default)]
    pub managed: bool,
}

pub fn builtin_path(place: &str) -> bool { place.starts_with("skill://") || place.starts_with("/builtin/") }
fn trash_record(trash_dir: &Path, id: &str) -> PathBuf { trash_dir.join(format!(".{id}.json")) }

async fn native_agent_skill_roots(home: &Path) -> Vec<PathBuf> {
    use kuvo_agents::accounts::{Accounts, AgentKind};
    let bridge = home.join("agents");
    let profile = bridge.join("antigravity/profile");
    let mut out = vec![profile.join("antigravity-cli/skills"), profile.join("config/skills")];
    let Ok(home) = kuvo_store::home::Home::new(home.to_owned()) else { return out; };
    let accounts = Accounts::for_home(&home);
    for account in accounts.all().await.unwrap_or_default() {
        if let Some(folder) = accounts.home(&account) {
            if account.kind == AgentKind::Antigravity {
                out.extend([folder.join("profile/antigravity-cli/skills"), folder.join("profile/config/skills")]);
            } else {
                out.push(folder.join("skills"));
            }
        }
    }
    out
}

/// The folders every agent finds skills in wherever it works: the agents' own homes and yours
/// (not a project's, nor places you added).
pub async fn global_skill_roots(home: &Path, account_home: &Path) -> Vec<PathBuf> {
    let mut roots = native_agent_skill_roots(home).await;
    roots.extend(AGENT_PLACES.iter().map(|agent| account_home.join(agent).join("skills")));
    for var in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GROK_HOME"] {
        if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()) { roots.push(p.join("skills")); }
    }
    roots
}

// Project skill roots are considered only for an explicit import. Never
// treat the user’s home (or a parent of it) as a project skill source.
fn project_skill_roots(home: &Path, account_home: &Path) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Ok(projects) = crate::git::projects::read_projects(home) {
        for proj in projects {
            if let Some(d) = proj.get("directory").and_then(Value::as_str) { bases.push(PathBuf::from(d)); }
            if let Some(fs) = proj.get("folders").and_then(Value::as_array) {
                bases.extend(fs.iter().filter_map(Value::as_str).map(PathBuf::from));
            }
        }
    }
    let account = fs::canonicalize(account_home).unwrap_or_else(|_| account_home.to_owned());
    let managed = fs::canonicalize(home.join("agents")).unwrap_or_else(|_| home.join("agents"));
    let external = AGENT_PLACES.iter().map(|agent| account.join(agent)).collect::<Vec<_>>();
    bases.into_iter().filter(|base| base.is_absolute()).filter_map(|base| fs::canonicalize(base).ok())
        .filter(|base| !account.starts_with(base) && !base.starts_with(&managed) && !external.iter().any(|agent| base.starts_with(agent)))
        .flat_map(|base| AGENT_PLACES.iter().filter_map(move |agent| {
            let root = fs::canonicalize(base.join(agent).join("skills")).ok()?;
            root.starts_with(&base).then_some(root)
        }))
        .collect()
}

/// An explicit import can read a named folder in an agent's skill tree, including
/// a synced folder which is a link. Imports use the package reader; they do not
/// move or edit the original folder.
pub async fn importable_skill(home: &Path, account_home: &Path, folder: &Path) -> Option<PathBuf> {
    let mut roots = global_skill_roots(home, account_home).await;
    roots.extend(project_skill_roots(home,account_home));
    let valid = roots.iter().any(|root| folder.strip_prefix(root).is_ok_and(|rel| {
        !rel.as_os_str().is_empty() && rel.components().all(|part| matches!(part, std::path::Component::Normal(_)))
    }));
    valid.then(|| fs::canonicalize(folder).ok()).flatten()
}

pub use kuvo_store::skills::plain_store_root;
use kuvo_store::skills::real_directory;

/// COMPAT(2027-03-11): Archive records from older versions may refer to an external tool's skill.
/// Only paths under the store, with real directories in between, are mutable.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub fn owned_skill_path(home: &Path, skills: &Path, folder: &Path) -> bool {
    if !plain_store_root(home, skills) { return false; }
    let root = fs::canonicalize(skills).unwrap_or_else(|_| skills.to_owned());
    if fs::symlink_metadata(skills).is_ok_and(|m| !m.is_dir()) { return false; }
    let Ok(rel) = folder.strip_prefix(skills).or_else(|_| folder.strip_prefix(&root)) else { return false; };
    if rel.as_os_str().is_empty() { return false; }
    let mut path = root;
    for part in rel.components() {
        let std::path::Component::Normal(name) = part else { return false; };
        if !name.to_str().is_some_and(is_skill_folder) { return false; }
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if real_directory(&meta) => {},
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            _ => return false,
        }
    }
    true
}

fn read_skill_folder(folder: &Path) -> Option<FolderSkill> {
    let meta = fs::symlink_metadata(folder).ok()?;
    if !meta.file_type().is_dir() && !meta.file_type().is_symlink() { return None; }
    let file = folder.join("SKILL.md");
    let info = fs::symlink_metadata(&file).ok()?;
    if !info.is_file() || info.len() > 1024 * 1024 { return None; }
    let text = kuvo_store::files::text_of(&file)?;
    let about = skill_about(&text);
    let base = folder.file_name()?.to_string_lossy().into_owned();
    let id = about.name.as_deref().filter(|n| is_skill_folder(n)).map(str::to_owned).unwrap_or(base);
    if !is_skill_folder(&id) { return None; }
    Some(FolderSkill { title: about.name.filter(|s| !s.is_empty()).unwrap_or_else(|| id.clone()), id, summary: about.description.unwrap_or_default(), folder: folder.to_path_buf(), text })
}

pub async fn engine_skill_offers(engine: &EngineClient) -> Vec<BuiltinOffer> {
    let mut builtins = Vec::new();
    let Some(t) = engine.target().await else { return builtins };
    let _ = engine.call(&t, reqwest::Method::GET, "/api/provider", None).await;
    let Some(Value::Array(list)) = engine.call(&t, reqwest::Method::GET, "/api/skill", None).await else { return builtins };
    for entry in list {
        let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| is_skill_folder(s)) else { continue };
        if !entry.get("path").and_then(Value::as_str).is_some_and(builtin_path) { continue; }
        builtins.push(BuiltinOffer {
            skill: BuiltinSkill { id: id.into(), title: entry.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(id).into(), summary: entry.get("description").and_then(Value::as_str).unwrap_or("").into() },
            text: entry.get("content").and_then(Value::as_str).map(str::to_owned),
        });
    }
    builtins
}

fn scan_skills(roots: &[PathBuf], only: Option<&HashSet<String>>) -> Vec<FolderSkill> {
    let (mut found, mut seen) = (BTreeMap::new(), HashSet::new());
    fn visit(folder: &Path, depth: usize, only: Option<&HashSet<String>>, seen: &mut HashSet<PathBuf>, found: &mut BTreeMap<PathBuf, FolderSkill>) {
        let (Some(parent), Some(base)) = (folder.parent(), folder.file_name()) else { return };
        let Ok(real_parent) = fs::canonicalize(parent) else { return };
        let canonical = real_parent.join(base);
        let Ok(info) = fs::symlink_metadata(&canonical) else { return };
        if !real_directory(&info) || !seen.insert(canonical.clone()) { return; }
        if let Some(skill) = read_skill_folder(&canonical) {
            if only.is_none_or(|set| set.contains(&skill.id) || set.contains(base.to_string_lossy().as_ref())) { found.insert(canonical, skill); }
            return;
        }
        if depth == 0 { return; }
        if let Ok(entries) = fs::read_dir(&canonical) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_skill_folder(&name) && e.file_type().is_ok_and(|ft| ft.is_dir()) { visit(&canonical.join(name), depth - 1, only, seen, found); }
            }
        }
    }
    for root in roots {
        if fs::symlink_metadata(root).is_ok_and(|m| real_directory(&m)) && let Ok(entries) = fs::read_dir(root) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_skill_folder(&name) { visit(&root.join(name), 7, only, &mut seen, &mut found); }
            }
        }
    }
    found.into_values().collect()
}

pub fn stored_skills(home: &Path, skills: &Path, only: Option<&HashSet<String>>) -> Vec<FolderSkill> {
    if !plain_store_root(home, skills) { return Vec::new(); }
    scan_skills(&[skills.to_owned()], only)
        .into_iter().filter(|skill| owned_skill_path(home, skills, &skill.folder)).collect()
}

pub fn archived_skill(trash_dir: &Path, id: &str) -> Option<ArchivedSkill> {
    archived_skill_checked(trash_dir, id).ok().flatten()
}

pub fn archived_skill_checked(trash_dir: &Path, id: &str) -> io::Result<Option<ArchivedSkill>> {
    let Some(entry) = skill_trash_entry(id) else { return Ok(None) };
    let Some(raw) = files::read(&trash_record(trash_dir, id))? else { return Ok(None) };
    let parsed: ArchivedSkill = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    if entry.folder != parsed.name || !Path::new(&parsed.folder).is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid skill archive record"));
    }
    Ok(Some(parsed))
}

fn copy_tree_verbatim(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        return kuvo_os::files::symlink(&target, to, fs::metadata(from).is_ok_and(|m| m.is_dir()));
    }
    if meta.file_type().is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? { let e = entry?; copy_tree_verbatim(&e.path(), &to.join(e.file_name()))?; }
        return Ok(());
    }
    if !meta.is_file() { return Err(io::ErrorKind::InvalidData.into()); }
    fs::copy(from, to)?;
    Ok(())
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

// The public .<id>.json record keeps its released format. This private intent
// survives the move (including a cross-volume copy) until both names and the
// archive record have settled.
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum MovePhase { Moving, Staged, Copied }

#[derive(Deserialize, Serialize)]
struct ArchiveMove {
    record: ArchivedSkill,
    restore: bool,
    phase: MovePhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage: Option<String>,
}

fn move_record(trash: &Path, id: &str) -> PathBuf {
    trash.join(format!(".{id}.move.json"))
}

fn save_move(trash: &Path, id: &str, intent: &ArchiveMove) -> io::Result<()> {
    files::write_atomic(&move_record(trash, id), &serde_json::to_vec(intent).map_err(io::Error::other)?)
}

fn seal_tree(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    files::sync_tree(path, parent)?;
    files::sync_parent(path)
}

// Reserve an exclusive staging container on the destination volume. Its name
// is private to this move, not derived from the skill or the trash ID.
fn reserve_stage(parent: &Path, id: &str) -> io::Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let name = format!(".kuvo-skill-{}", hex::encode(nonce));
    let folder = parent.join(&name);
    fs::create_dir(&folder)?;
    files::private_folder(&folder)?;
    files::write_new(&folder.join("owner"), id.as_bytes())?;
    Ok(name)
}

fn stage_path(parent: &Path, intent: &ArchiveMove) -> io::Result<Option<PathBuf>> {
    let Some(name) = &intent.stage else { return Ok(None) };
    if !name.strip_prefix(".kuvo-skill-").is_some_and(|nonce| nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid archive staging name"));
    }
    Ok(Some(parent.join(name)))
}

fn check_stage(stage: &Path, id: &str) -> io::Result<()> {
    let owner = stage.join("owner");
    if !fs::symlink_metadata(stage)?.is_dir() || !fs::symlink_metadata(&owner)?.is_file() || files::read(&owner)?.as_deref() != Some(id.as_bytes()) {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "The archive staging folder belongs to another operation"));
    }
    Ok(())
}

fn retire_stage(stage: &Path, id: &str) -> io::Result<()> {
    if !exists(stage)? { return files::remove_empty_dir_synced(stage) }
    // An empty container left after removing its owner can still be retired.
    // Never recursively delete a name whose ownership is now ambiguous.
    if !fs::symlink_metadata(stage)?.is_dir() { return Err(io::ErrorKind::InvalidData.into()); }
    let entries = files::list_checked(stage)?;
    if !entries.is_empty() {
        check_stage(stage, id)?;
        if entries.len() != 1 || entries[0] != "owner" {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Unexpected archive staging contents"));
        }
        files::remove_file_synced(&stage.join("owner"))?;
    }
    files::remove_empty_dir_synced(stage)
}

fn finish_move(trash: &Path, id: &str, mut intent: ArchiveMove) -> io::Result<()> {
    if skill_trash_entry(id).is_none_or(|entry| entry.folder != intent.record.name)
        || !Path::new(&intent.record.folder).is_absolute() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid skill archive move"));
    }
    let away = trash.join(id);
    let folder = Path::new(&intent.record.folder).to_owned();
    let (from, to) = if intent.restore { (&away, &folder) } else { (&folder, &away) };
    let rec_path = trash_record(trash, id);
    if !intent.restore {
        files::write_atomic(&rec_path, &serde_json::to_vec(&intent.record).map_err(io::Error::other)?)?;
    }
    let parent = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let collision = || io::Error::new(io::ErrorKind::AlreadyExists, format!("A skill folder already exists at {}.", to.display()));
    if intent.phase == MovePhase::Moving {
        match (exists(from)?, exists(to)?) {
            (true, true) => return Err(collision()),
            (false, false) => return Err(io::ErrorKind::NotFound.into()),
            // A same-volume rename already happened; re-seal both names below.
            (false, true) if intent.stage.is_none() => {},
            (false, true) => return Err(collision()),
            (true, false) => {
                if intent.stage.is_none() {
                    seal_tree(from)?;
                    match files::replace_synced(from, to) {
                        Ok(()) => {},
                        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                            intent.stage = Some(reserve_stage(parent, id)?);
                            save_move(trash, id, &intent)?;
                        }
                        Err(err) => return Err(err),
                    }
                }
                if let Some(stage) = stage_path(parent, &intent)? {
                    check_stage(&stage, id)?;
                    let payload = stage.join("payload");
                    // A partial copy under our reserved container is not yet
                    // an authoritative copy.
                    files::remove_tree_synced(&payload)?;
                    copy_tree_verbatim(from, &payload)?;
                    seal_tree(&payload)?;
                    intent.phase = MovePhase::Staged;
                    save_move(trash, id, &intent)?;
                }
            }
        }
    }
    if intent.phase == MovePhase::Staged {
        let stage = stage_path(parent, &intent)?.ok_or(io::ErrorKind::InvalidData)?;
        check_stage(&stage, id)?;
        let payload = stage.join("payload");
        match (exists(&payload)?, exists(to)?) {
            (true, false) => files::replace_synced(&payload, to)?,
            (false, true) => files::sync_parent(&payload)?,
            (true, true) => return Err(collision()),
            (false, false) => return Err(io::ErrorKind::NotFound.into()),
        }
        seal_tree(to)?;
        intent.phase = MovePhase::Copied;
        save_move(trash, id, &intent)?;
    }
    // Only the durable "copied" phase authorizes retiring a remaining source.
    // On retry this may be a partially deleted tree, so never copy it again.
    seal_tree(to)?;
    if intent.phase == MovePhase::Copied {
        files::remove_tree_synced(from)?;
    } else {
        files::sync_parent(from)?;
    }
    if let Some(stage) = stage_path(parent, &intent)? {
        retire_stage(&stage, id)?;
    }
    if intent.restore {
        files::remove_file_synced(&rec_path)?;
    }
    files::remove_file_synced(&move_record(trash, id))
}

/// Restore unfinished namespace changes before discovering/projecting skills.
/// An unreadable intent is not an empty set of moves.
pub fn recover_archives(home: &Path, skills: &Path, trash: &Path) -> io::Result<()> {
    if !plain_store_root(home, trash) { return Err(io::ErrorKind::PermissionDenied.into()); }
    for name in files::list_checked(trash)? {
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix('.').and_then(|s| s.strip_suffix(".move.json")) else { continue };
        let path = trash.join(name);
        let intent: ArchiveMove = serde_json::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
        if !owned_skill_path(home, skills, Path::new(&intent.record.folder)) { continue; }
        files::seal_file(&path)?;
        finish_move(trash, id, intent)?;
    }
    Ok(())
}

pub fn archive_skill(home: &Path, skills: &Path, trash_dir: &Path, folder: &Path, name: &str, key: &str) -> io::Result<()> {
    if !plain_store_root(home, trash_dir) || !owned_skill_path(home, skills, folder) { return Err(io::ErrorKind::PermissionDenied.into()); }
    files::create_private_dirs(trash_dir)?;
    let mut when = now_secs();
    let mut id = format!("{name}-{when}");
    while exists(&trash_dir.join(&id))? || exists(&trash_record(trash_dir, &id))? || exists(&move_record(trash_dir, &id))? {
        when += 1;
        id = format!("{name}-{when}");
    }
    let record = ArchivedSkill {
        folder: folder.to_string_lossy().into_owned(), name: name.into(), key: key.into(),
        managed: files::read(&folder.join(MARKETPLACE_SKILL))?.is_some(),
    };
    let intent = ArchiveMove { record, restore: false, phase: MovePhase::Moving, stage: None };
    save_move(trash_dir, &id, &intent)?;
    finish_move(trash_dir, &id, intent)
}

pub(crate) fn local_only(home: &Path, name: &str) -> PathBuf {
    home.join("box/marketplace/local-skills").join(name)
}

pub fn restore_archive(home: &Path, skills: &Path, trash_dir: &Path, id: &str, rec: &ArchivedSkill) -> io::Result<()> {
    let dest = Path::new(&rec.folder);
    if !plain_store_root(home, trash_dir) || !owned_skill_path(home, skills, dest) { return Err(io::ErrorKind::PermissionDenied.into()); }
    if !real_directory(&fs::symlink_metadata(trash_dir.join(id))?) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if exists(dest)? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("A skill folder already exists at {}.", rec.folder)));
    }
    if !rec.managed {
        // A new skill in an ancestor would include these files in its package.
        // The scanner can give us either the configured or canonical store path.
        let root = if dest.starts_with(skills) { skills.to_owned() } else { fs::canonicalize(skills)? };
        let mut top = dest;
        while let Some(parent) = top.parent().filter(|p| *p != root) {
            if exists(&parent.join("SKILL.md"))? || exists(&parent.join(MARKETPLACE_SKILL))? {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Another skill is using the parent folder."));
            }
            top = parent;
        }
        // A restored private folder must never be taken for a legacy skill
        // on the next startup or page read, even after the removal is gone.
        if let Some(name) = top.file_name().and_then(|n| n.to_str()).filter(|n| is_item_id(n)) {
            files::write_atomic(&local_only(home, name), b"1")?;
        }
        // With unknown scope even a leftover marker cannot authorize
        // retirement or replacement by the shared library.
        let marker = trash_dir.join(id).join(MARKETPLACE_SKILL);
        if exists(&marker)? {
            let saved = marker.with_file_name(".kuvo-local-revision");
            if exists(&saved)? { return Err(io::ErrorKind::AlreadyExists.into()); }
            files::replace_synced(&marker, &saved)?;
        }
    }
    let intent = ArchiveMove { record: rec.clone(), restore: true, phase: MovePhase::Moving, stage: None };
    save_move(trash_dir, id, &intent)?;
    finish_move(trash_dir, id, intent)
}
