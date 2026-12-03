//! Local skill discovery across agent roots, projects and Other Places, plus archiving/restoring.

use std::{collections::{BTreeMap, HashSet}, fs, io, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use kuvo_store::files;

use crate::{
    config::{ConfigPaths, SettingsRead},
    integrations::routes::EngineClient,
    skills::{names::{is_skill_folder, skill_about, skill_trash_entry}, store::{MARKETPLACE_SKILL, now_secs}},
};

pub(crate) const AGENT_PLACES: &[&str] = &[".claude", ".codex", ".agents", ".cursor", ".grok", ".gemini", ".opencode"];

#[derive(Debug, Clone)]
pub struct FolderSkill { pub id: String, pub title: String, pub summary: String, pub folder: PathBuf, pub text: String }

pub use kuvo_setup::marketplace_data::BuiltinSkill;

#[derive(Debug, Clone)]
pub struct BuiltinOffer { pub skill: BuiltinSkill, pub text: Option<String> }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedSkill { pub name: String, pub key: String, pub folder: String, pub managed: bool }

pub(crate) fn builtin_path(place: &str) -> bool { place.starts_with("skill://") || place.starts_with("/builtin/") }
fn trash_record(trash_dir: &Path, id: &str) -> PathBuf { trash_dir.join(format!(".{id}.json")) }

fn expand_tilde(raw: &str, account_home: &Path) -> Option<PathBuf> {
    if let Some(rest) = raw.strip_prefix("~/") { Some(account_home.join(rest)) }
    else if raw == "~" { Some(account_home.to_path_buf()) }
    else if Path::new(raw).is_absolute() { Some(PathBuf::from(raw)) }
    else { None }
}

fn native_agent_skill_roots(home: &Path) -> Vec<PathBuf> {
    let bridge = crate::config::box_env(home, "KUVO_AGENTS_HOME").map(PathBuf::from)
        .unwrap_or_else(|| if crate::config::box_env(home, "KUVO_BOX").as_deref() == Some("mac") { home.parent().unwrap_or(home).join("agents") } else { home.join("agents") });
    let mut out = vec![bridge.join("antigravity").join("profile").join("antigravity-cli").join("skills")];
    let Some(items) = fs::read_to_string(bridge.join("accounts.json")).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("accounts")?.as_array().cloned()) else { return out };
    for acc in items {
        let Some(kind) = acc.get("kind").and_then(Value::as_str) else { continue };
        let id = acc.get("id").and_then(Value::as_str).unwrap_or("");
        let folder = acc.get("home").and_then(Value::as_str).map(PathBuf::from).or_else(|| (!id.is_empty()).then(|| bridge.join(kind).join(id)));
        if kind == "antigravity" { out.push(folder.map_or_else(|| bridge.join("antigravity").join("profile"), |f| f.join("profile")).join("antigravity-cli").join("skills")); }
        else if let Some(f) = folder { out.push(f.join("skills")); }
    }
    out
}

/// The folders every agent finds skills in wherever it works: the agents' own homes and yours
/// (not a project's, nor places you added).
pub(crate) fn global_skill_roots(home: &Path, account_home: &Path) -> Vec<PathBuf> {
    let mut roots = native_agent_skill_roots(home);
    roots.extend(AGENT_PLACES.iter().map(|agent| account_home.join(agent).join("skills")));
    for var in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GROK_HOME"] {
        if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()) { roots.push(p.join("skills")); }
    }
    roots
}

pub(crate) fn skill_roots(home: &Path, account_home: &Path, skills_dir: &Path, config: &ConfigPaths) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut roots = vec![skills_dir.to_path_buf()];
    roots.extend(native_agent_skill_roots(home));
    let mut bases = vec![account_home.to_path_buf()];
    if let Ok(projects) = crate::git::projects::read_projects(home) {
        for proj in projects {
            if let Some(d) = proj.get("directory").and_then(Value::as_str).filter(|s| Path::new(s).is_absolute()) { bases.push(PathBuf::from(d)); }
            if let Some(fs) = proj.get("folders").and_then(Value::as_array) {
                bases.extend(fs.iter().filter_map(Value::as_str).filter(|s| Path::new(s).is_absolute()).map(PathBuf::from));
            }
        }
    }
    for base in bases { for agent in AGENT_PLACES { roots.push(base.join(agent).join("skills")); } }
    for var in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GROK_HOME"] {
        if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute()) { roots.push(p.join("skills")); }
    }
    let places: Vec<PathBuf> = match config.read_settings() {
        SettingsRead::Ok(map) => map.get("skills").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
            .filter_map(|p| expand_tilde(p, account_home)).filter(|p| p != account_home && !account_home.starts_with(p) && p.parent().is_some()).collect(),
        SettingsRead::Problem(_) => Vec::new(),
    };
    let mut seen = HashSet::new();
    roots.retain(|p| seen.insert(p.clone()));
    (roots, places)
}

fn read_skill_folder(folder: &Path) -> Option<FolderSkill> {
    let meta = fs::symlink_metadata(folder).ok()?;
    if !meta.file_type().is_dir() && !meta.file_type().is_symlink() { return None; }
    let file = folder.join("SKILL.md");
    let info = fs::metadata(&file).ok()?;
    if !info.is_file() || info.len() > 1024 * 1024 { return None; }
    let text = kuvo_store::files::text_of(&file)?;
    let about = skill_about(&text);
    let base = folder.file_name()?.to_string_lossy().into_owned();
    let id = about.name.as_deref().filter(|n| is_skill_folder(n)).map(str::to_owned).unwrap_or(base);
    if !is_skill_folder(&id) { return None; }
    Some(FolderSkill { title: about.name.filter(|s| !s.is_empty()).unwrap_or_else(|| id.clone()), id, summary: about.description.unwrap_or_default(), folder: folder.to_path_buf(), text })
}

fn discovered_folder(file: &str) -> Option<PathBuf> {
    let p = Path::new(file);
    if !p.is_absolute() || p.file_name().and_then(|n| n.to_str()) != Some("SKILL.md") { return None; }
    let folder = p.parent()?.to_path_buf();
    let parts: Vec<String> = folder.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.iter().enumerate().any(|(i, part)| part == "skills" && i > 0 && i + 1 < parts.len() && AGENT_PLACES.contains(&parts[i - 1].as_str())).then_some(folder)
}

pub(crate) async fn engine_skill_offers(engine: &EngineClient, places: &[PathBuf]) -> (Vec<BuiltinOffer>, Vec<PathBuf>) {
    let (mut builtins, mut folders) = (Vec::new(), Vec::new());
    let Some(t) = engine.target().await else { return (builtins, folders) };
    let _ = engine.call(&t, reqwest::Method::GET, "/api/provider", None).await;
    let Some(Value::Array(list)) = engine.call(&t, reqwest::Method::GET, "/api/skill", None).await else { return (builtins, folders) };
    for entry in list {
        let Some(id) = entry.get("id").and_then(Value::as_str).filter(|s| is_skill_folder(s)) else { continue };
        let Some(path) = entry.get("path").and_then(Value::as_str) else { continue };
        if builtin_path(path) {
            builtins.push(BuiltinOffer {
                skill: BuiltinSkill { id: id.into(), title: entry.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(id).into(), summary: entry.get("description").and_then(Value::as_str).unwrap_or("").into() },
                text: entry.get("content").and_then(Value::as_str).map(str::to_owned),
            });
        } else {
            let p = PathBuf::from(path);
            let f = discovered_folder(path).or_else(|| (p.is_absolute() && p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") && places.iter().any(|pl| p.starts_with(pl))).then(|| p.parent().map(Path::to_path_buf)).flatten());
            if let Some(f) = f { folders.push(f); }
        }
    }
    (builtins, folders)
}

pub(crate) fn folder_skills(home: &Path, account_home: &Path, skills_dir: &Path, config: &ConfigPaths, discovered: &[PathBuf], only: Option<&HashSet<String>>) -> Vec<FolderSkill> {
    let (mut found, mut seen) = (BTreeMap::new(), HashSet::new());
    fn visit(folder: &Path, depth: usize, only: Option<&HashSet<String>>, seen: &mut HashSet<PathBuf>, found: &mut BTreeMap<PathBuf, FolderSkill>) {
        let (Some(parent), Some(base)) = (folder.parent(), folder.file_name()) else { return };
        let Ok(real_parent) = fs::canonicalize(parent) else { return };
        let canonical = real_parent.join(base);
        let Ok(info) = fs::symlink_metadata(&canonical) else { return };
        if !seen.insert(canonical.clone()) { return; }
        if let Some(skill) = read_skill_folder(&canonical) {
            if only.is_none_or(|set| set.contains(&skill.id) || set.contains(base.to_string_lossy().as_ref())) { found.insert(canonical, skill); }
            return;
        }
        if !info.file_type().is_dir() || depth == 0 { return; }
        if let Ok(entries) = fs::read_dir(&canonical) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_skill_folder(&name) && e.file_type().is_ok_and(|ft| ft.is_dir() || ft.is_symlink()) { visit(&canonical.join(name), depth - 1, only, seen, found); }
            }
        }
    }
    for folder in discovered { visit(folder, 0, only, &mut seen, &mut found); }
    let (mut all_roots, places) = skill_roots(home, account_home, skills_dir, config);
    for place in &places { visit(place, 0, only, &mut seen, &mut found); }
    for p in places { if !all_roots.contains(&p) { all_roots.push(p); } }
    for root in all_roots {
        if !found.contains_key(&root) && fs::metadata(&root).is_ok_and(|m| m.is_dir()) && let Ok(entries) = fs::read_dir(&root) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_skill_folder(&name) { visit(&root.join(name), 7, only, &mut seen, &mut found); }
            }
        }
    }
    found.into_values().collect()
}

pub(crate) fn archived_skill(trash_dir: &Path, id: &str) -> Option<ArchivedSkill> {
    archived_skill_checked(trash_dir, id).ok().flatten()
}

pub(crate) fn archived_skill_checked(trash_dir: &Path, id: &str) -> io::Result<Option<ArchivedSkill>> {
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
pub(crate) fn recover_archives(trash: &Path) -> io::Result<()> {
    for name in files::list_checked(trash)? {
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix('.').and_then(|s| s.strip_suffix(".move.json")) else { continue };
        let path = trash.join(name);
        let intent = serde_json::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
        files::seal_file(&path)?;
        finish_move(trash, id, intent)?;
    }
    Ok(())
}

pub(crate) fn archive_skill(trash_dir: &Path, folder: &Path, name: &str, key: &str) -> io::Result<()> {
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

pub(crate) fn restore_archive(trash_dir: &Path, id: &str, rec: &ArchivedSkill) -> io::Result<()> {
    let dest = Path::new(&rec.folder);
    if exists(dest)? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("A skill folder already exists at {}.", rec.folder)));
    }
    let intent = ArchiveMove { record: rec.clone(), restore: true, phase: MovePhase::Moving, stage: None };
    save_move(trash_dir, id, &intent)?;
    finish_move(trash_dir, id, intent)
}
