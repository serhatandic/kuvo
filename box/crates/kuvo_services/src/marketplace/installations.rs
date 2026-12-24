//! Marketplace installations state (`standalone-v1.json` or setup-wide signed shared state)
//! and local skill projection (`project_skills`, `removed-skills.json`).

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use kuvo_setup::{SetupHandle, marketplace_data::blobs};
use kuvo_store::locks::OwnedLock;
use serde_json::{Value, json};

use crate::{
    config::ConfigPaths,
    skills::{
        names::is_item_id,
        store::{MARKETPLACE_SKILL, SkillPackage, SkillStore, replaceable_copy},
    },
};

use super::{
    skill_sources::{FolderSkill, archive_skill, archived_skill_checked, stored_skills, owned_skill_path, recover_archives, restore_archive},
};

const SAVE_ERR: &str = "The main computer couldn’t save the Marketplace change.";
pub use kuvo_setup::marketplace_data::{
    Installations, InstalledApp, InstalledSkill, RemovedManaged, RemovedSkill, MAX_BYTES, FULL, CORRUPT,
    parse_installations, removal_for, skill_revision, valid_headers, valid_installed_app, valid_installed_skill,
};

pub enum SaveOutcome { Saved { state: Installations, receipt: Option<Value> }, Done { status: u16, value: Value } }
fn done(status: u16, msg: &str) -> SaveOutcome { SaveOutcome::Done { status, value: json!({ "message": msg }) } }

pub struct InstallationsStore {
    pub(super) transfer: tokio::sync::Mutex<()>,
    pub home: PathBuf,
    pub account_home: PathBuf,
    pub marketplace_dir: PathBuf,
    standalone_file: PathBuf,
    install_lock: PathBuf,
    removed_file: PathBuf,
    setup: Option<SetupHandle>,
    pub skills: Arc<SkillStore>,
    pub config: ConfigPaths,
}

/// What this computer chose for itself, one file per integration.
const REMOVED_HERE: &str = "removed-here-v1";
const OFF_HERE: &str = "off-here-v1";

impl InstallationsStore {
    pub fn new(home: &Path, account_home: &Path, setup: Option<SetupHandle>, skills: Arc<SkillStore>, config: ConfigPaths) -> Self {
        let dir = home.join("box/marketplace");
        Self {
            transfer: Default::default(),
            home: home.to_owned(), account_home: account_home.to_owned(),
            standalone_file: dir.join("standalone-v1.json"), install_lock: dir.join("installations.lock"),
            removed_file: dir.join("removed-skills.json"),
            marketplace_dir: dir, setup, skills, config,
        }
    }

    pub(crate) fn setup_state(&self) -> Option<kuvo_setup::MarketplaceSetup> { self.setup.as_ref().and_then(SetupHandle::marketplace_setup) }

    pub fn has_setup_handle(&self) -> bool { self.setup.is_some() }

    pub(crate) fn setup_handle(&self) -> Option<SetupHandle> { self.setup.clone() }

    pub async fn confirm_removal(&self, id: &str, before: u64, receipt: Value) -> Result<(), kuvo_setup::Error> {
        self.setup.clone().ok_or(kuvo_setup::Error::Conflict)?
            .confirm_marketplace_removal(id, before, receipt).await
    }

    pub async fn snapshot(&self, after: Option<u64>) -> Result<Value, kuvo_setup::Error> {
        self.setup.as_ref().ok_or(kuvo_setup::Error::Conflict)?
            .marketplace_snapshot(after).await
    }

    pub async fn snapshot_for(&self, after: Option<u64>, known: &Value) -> Result<Value, kuvo_setup::Error> {
        self.setup.as_ref().ok_or(kuvo_setup::Error::Conflict)?
            .marketplace_snapshot_for(after, known.clone()).await
    }

    pub async fn accept_snapshot(&self, snapshot: Value) -> Result<(), kuvo_setup::Error> {
        self.setup.as_ref().ok_or(kuvo_setup::Error::Conflict)?
            .accept_marketplace_snapshot(snapshot).await
    }

    pub fn read(&self) -> Result<Installations, String> {
        let mut state = self.manifest()?;
        for skill in &mut state.skills { blobs::hydrate(&self.home, &mut skill.files)?; }
        Ok(state)
    }

    /// App lookups and change detection don't need to open any skill files.
    pub(super) fn manifest(&self) -> Result<Installations, String> {
        if let Some(shared) = self.setup_state() { return parse_installations(shared.value.as_ref()); }
        if self.setup.is_some() { return Err("Marketplace is waiting for your setup to reconnect.".into()); }
        match fs::read_to_string(&self.standalone_file) {
            Ok(text) => parse_installations(Some(&serde_json::from_str::<Value>(&text).map_err(|_| CORRUPT.to_owned())?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Installations::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// This computer can opt out of a shared installation without editing the
    /// setup's library. The marker is tied to the installation identity, so
    /// it cannot hide a new installation of the same app.
    fn local_choice(&self, kept_in: &str, app: &InstalledApp) -> (PathBuf, String) {
        let identity = kuvo_setup::marketplace_data::sha256_hex(
            serde_json::to_vec(&json!([app.id, app.url, app.installation])).unwrap_or_default().as_slice());
        (self.marketplace_dir.join(kept_in).join(&app.id), identity)
    }

    fn chosen_here(&self, kept_in: &str, app: &InstalledApp) -> bool {
        let (path, identity) = self.local_choice(kept_in, app);
        match fs::read_to_string(path) {
            Ok(text) => text == identity,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }

    /// Removed from this computer only: its sign-in here goes too.
    pub fn removed_here(&self, app: &InstalledApp) -> bool { self.chosen_here(REMOVED_HERE, app) }

    /// Turned off on this computer: no agent here uses it, and its sign-in stays. (Kept apart from
    /// a removal, which an older Kuvo cleans the sign-in up after.)
    pub fn off_here(&self, app: &InstalledApp) -> bool { self.chosen_here(OFF_HERE, app) }

    /// No agent on this computer uses it, for either reason.
    pub fn unused_here(&self, app: &InstalledApp) -> bool { self.off_here(app) || self.removed_here(app) }

    pub fn set_removed_here(&self, app: &InstalledApp, removed: bool) -> Result<(), String> { self.choose_here(REMOVED_HERE, app, removed) }

    pub fn set_off_here(&self, app: &InstalledApp, off: bool) -> Result<(), String> { self.choose_here(OFF_HERE, app, off) }

    /// Agents on this computer use it again.
    pub fn use_here(&self, app: &InstalledApp) -> Result<(), String> {
        self.set_removed_here(app, false)?;
        self.set_off_here(app, false)
    }

    fn choose_here(&self, kept_in: &str, app: &InstalledApp, chosen: bool) -> Result<(), String> {
        if !valid_installed_app(app) { return Err("The integration changed. Read it again.".into()); }
        let (path, identity) = self.local_choice(kept_in, app);
        if chosen {
            kuvo_store::files::write_atomic(&path, identity.as_bytes())
        } else {
            kuvo_store::files::remove_file_synced(&path).map(|_| ())
        }.map_err(|_| "Couldn’t keep the integration setting on this computer.".into())
    }

    pub async fn save<F>(&self, mut change: F) -> SaveOutcome where F: FnMut(Installations) -> Result<Installations, (u16, Value)> {
        let _transfer = self.transfer.lock().await;
        let store = |state: &Installations| blobs::store(&self.home, state)
            .map_err(|message| done(if message == FULL { 413 } else { 503 }, &message));
        if let Some(setup) = &self.setup && let Some(shared) = setup.marketplace_setup() {
            let before = match blobs::load(&self.home, shared.value.as_ref()) { Ok(v) => v, Err(m) => return done(503, &m) };
            let after = match change(before) { Ok(v) => v, Err((status, value)) => return SaveOutcome::Done { status, value } };
            let encoded = match store(&after) { Ok(v) => v, Err(answer) => return answer };
            return match setup.save_marketplace_installations(Some(shared.sequence), encoded).await {
                Ok(r) => {
                    self.retire_files(shared.value.as_ref(), &after);
                    SaveOutcome::Saved { state: after, receipt: Some(json!(r)) }
                }
                Err(_) => done(503, SAVE_ERR),
            };
        }
        if self.setup.is_some() { return done(503, "Marketplace is waiting for your setup to reconnect."); }
        let _ = kuvo_store::files::create_private_dirs(&self.marketplace_dir);
        let Ok(_guard) = OwnedLock::acquire(&self.install_lock, Duration::from_secs(15)) else { return done(503, SAVE_ERR); };
        if self.setup_state().is_some() { return done(409, "Your setup changed. Try again."); }
        let previous = kuvo_store::files::read_json::<Value>(&self.standalone_file).ok().flatten();
        let before = match self.read() { Ok(v) => v, Err(m) => return done(503, &m) };
        let after = match change(before) { Ok(v) => v, Err((status, value)) => return SaveOutcome::Done { status, value } };
        let manifest = match store(&after) { Ok(v) => v, Err(answer) => return answer };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        match kuvo_store::files::write_atomic(&self.standalone_file, &bytes) {
            Ok(()) => {
                self.retire_files(previous.as_ref(), &after);
                SaveOutcome::Saved { state: after, receipt: None }
            }
            Err(_) => done(503, SAVE_ERR),
        }
    }

    // Called under transfer after publication. Never sweep the directory:
    // a joining setup or an unfinished transfer may still own other bytes.
    pub(super) fn retire_files(&self, previous: Option<&Value>, current: &Installations) {
        let Some(doc) = previous else { return };
        let mut kept: HashSet<_> = current.skills.iter().flat_map(|s| &s.files).map(|f| f.sha256.clone()).collect();
        // Enrollment may leave the standalone list here. Its files still
        // belong to it even after this setup edits or removes its copy.
        if self.setup.is_some() {
            let Ok(standalone) = kuvo_store::files::read_json::<Value>(&self.standalone_file) else { return };
            if let Some(local) = standalone {
                let Ok(state) = parse_installations(Some(&local)) else { return };
                kept.extend(state.skills.into_iter().flat_map(|s| s.files).map(|f| f.sha256));
            }
        }
        for hash in blobs::references(doc).keys() {
            if !kept.contains(hash) && blobs::valid_digest(hash) {
                let _ = kuvo_store::files::remove_file_synced(&blobs::directory(&self.home).join(hash));
            }
        }
    }

    /// Migrate only on the writer, under the same revision check as a save.
    /// Any error leaves the complete inline revision available for a retry.
    pub(super) async fn migrate_inline(&self) {
        if let Some(setup) = self.setup_state() {
            if !setup.main_here || setup.value.as_ref().is_none_or(|doc|
                kuvo_setup::marketplace_data::lacks_skills(doc) ||
                !doc["skills"].as_array().is_some_and(|skills| skills.iter().any(|s| blobs::size(&s["files"][0]).is_none()))) {
                return;
            }
        } else if self.setup.is_some() || !self.standalone_file.exists() {
            return;
        } else if kuvo_store::files::read_json::<Value>(&self.standalone_file).ok().flatten()
            .is_none_or(|doc| blobs::has_refs(&doc) || doc["skills"].as_array().is_none_or(Vec::is_empty)) {
            return;
        }
        let _ = self.save(Ok).await;
    }

    /// This computer's own skills that share the name of a removed shared one. Every copy of the
    /// shared one carries Kuvo's marker, an edited copy too, so a folder without it is this
    /// computer's own and stays. A removal that wasn't of a shared skill (no `managed`) gives no
    /// such proof and goes by name.
    pub(crate) fn kept_own(&self, state: &Installations) -> Vec<FolderSkill> {
        let (shared, local): (Vec<&RemovedSkill>, Vec<&RemovedSkill>) = state.removed_skills.iter().flatten()
            .filter(|r| r.restored != Some(true)).partition(|r| r.managed.is_some());
        if shared.is_empty() { return Vec::new(); }
        let only: HashSet<String> = shared.iter().map(|r| r.name.clone()).collect();
        stored_skills(&self.home, &self.skills.skills_dir, Some(&only)).into_iter().filter(|skill| {
            !local.iter().any(|r| skill.is_named(&r.name))
                && matches!(fs::symlink_metadata(skill.folder.join(MARKETPLACE_SKILL)), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        }).collect()
    }

    pub fn project_skills(&self, bots_dir: Option<&Path>) -> Vec<String> {
        let _ = kuvo_store::files::create_private_dirs(&self.marketplace_dir);
        let Ok(_guard) = OwnedLock::acquire(&self.skills.projection_lock(), Duration::from_secs(15)) else {
            return vec!["Couldn’t lock Marketplace skill projection.".into()];
        };
        // A restore may have finished while this check waited for the lock.
        // Acting on the earlier list would archive the restored folder again.
        let state = match self.read() { Ok(s) => s, Err(e) => return vec![e] };
        let mut problems = self.project_skill_files(&state);
        // Keep the bots' skill permissions on the same list under the same lock.
        if let Some(dir) = bots_dir {
            problems.extend(super::bots::project_bot_scopes(dir, &state));
        }
        problems
    }

    fn project_skill_files(&self, state: &Installations) -> Vec<String> {
        // Resolve old namespace changes before scanning either side. In
        // particular, a copied source waiting for retirement is not a second
        // skill to archive (nor a conflict with a restore).
        if let Err(e) = self.skills.recover_swaps().and_then(|()| recover_archives(&self.home, &self.skills.skills_dir, &self.skills.trash_dir)) {
            return vec![format!("Couldn’t recover Marketplace skills: {e}")];
        }
        let mut problems = Vec::new();
        let removals: HashMap<&str, &RemovedSkill> = state.removed_skills.as_deref().into_iter().flatten()
            .filter(|r| r.restored != Some(true)).map(|r| (r.name.as_str(), r)).collect();
        // (A name this computer keeps its own skill by isn't off for its agents.)
        let kept = self.kept_own(state);
        let mut removed_names: Vec<&str> = removals.keys().copied().filter(|name| !kept.iter().any(|skill| skill.is_named(name))).collect();
        removed_names.sort();
        let names_json = serde_json::to_string(&removed_names).unwrap_or_else(|_| "[]".into());
        if (!removals.is_empty() || self.removed_file.exists()) && kuvo_store::files::text_of(&self.removed_file).as_deref() != Some(names_json.as_str()) {
            if let Err(e) = kuvo_store::files::write_atomic(&self.removed_file, names_json.as_bytes()) {
                return vec![format!("Couldn’t save removed skill names: {e}")];
            }
        }

        let restored: HashMap<&str, &RemovedSkill> = state.removed_skills.as_deref().into_iter().flatten()
            .filter(|r| r.restored == Some(true)).map(|r| (r.key.as_str(), r)).collect();
        if !restored.is_empty() {
            let names = match kuvo_store::files::list_checked(&self.skills.trash_dir) {
                Ok(names) => names,
                Err(e) => return vec![e.to_string()],
            };
            let mut archives = Vec::new();
            for id in names.into_iter().filter_map(|os| os.into_string().ok()) {
                match archived_skill_checked(&self.skills.trash_dir, &id) {
                    Ok(Some(record)) => archives.push((id, record)),
                    Ok(None) => {},
                    Err(e) => return vec![e.to_string()],
                }
            }
            archives.sort_by(|a, b| b.0.cmp(&a.0));
            let mut returned = HashSet::new();
            for (id, rec) in archives {
                if !restored.get(rec.key.as_str()).is_some_and(|r| r.name == rec.name)
                    || !owned_skill_path(&self.home, &self.skills.skills_dir, Path::new(&rec.folder))
                    || !returned.insert(rec.folder.clone()) { continue; }
                // A by-name removal can catch a different marked skill. Without
                // a library entry it would be retired immediately. A separately
                // edited copy would be overwritten. Leave both in Recently Deleted.
                let wanted = state.skills.iter().find(|s| s.name == rec.name);
                if rec.managed {
                    let Some(skill) = wanted else { continue };
                    if !replaceable_copy(&self.skills.trash_dir.join(&id), skill) { continue; }
                } else if wanted.is_some() {
                    // An older computer archived a private folder by name.
                    continue;
                }
                if restore_archive(&self.home, &self.skills.skills_dir, &self.skills.trash_dir, &id, &rec).is_err() {
                    problems.push(format!("Couldn’t restore {} on this computer.", rec.name));
                    // An older archive can still refer to a location already
                    // restored from a newer one. Keep the other projections
                    // going, unless a real move is waiting for settlement.
                    let intent = self.skills.trash_dir.join(format!(".{id}.move.json"));
                    if !matches!(fs::symlink_metadata(intent), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                        return problems;
                    }
                }
            }
        }

        // A removed shared skill's own copies go below, by their marker.
        let by_name: HashMap<&str, &RemovedSkill> = removals.iter().filter(|(_, r)| r.managed.is_none()).map(|(name, r)| (*name, *r)).collect();
        if !by_name.is_empty() {
            let only: HashSet<String> = by_name.keys().map(|s| (*s).to_owned()).collect();
            for skill in stored_skills(&self.home, &self.skills.skills_dir, Some(&only)) {
                let base = skill.folder.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let Some(rem) = by_name.get(skill.id.as_str()).or_else(|| by_name.get(base.as_str())) else { continue };
                if archive_skill(&self.home, &self.skills.skills_dir, &self.skills.trash_dir, &skill.folder, &rem.name, &rem.key).is_err() {
                    problems.push(format!("Couldn’t move {} to Recently Deleted on this computer.", skill.title));
                    return problems;
                }
            }
        }

        let wanted: HashSet<&str> = state.skills.iter().map(|s| s.name.as_str()).collect();
        for name in kuvo_store::files::list_of(&self.skills.skills_dir).into_iter().filter_map(|os| os.into_string().ok()) {
            let folder = self.skills.skills_dir.join(&name);
            if !wanted.contains(name.as_str()) && is_item_id(&name)
                && fs::symlink_metadata(&folder).is_ok_and(|m| m.file_type().is_dir())
                && kuvo_store::files::text_of(&folder.join(MARKETPLACE_SKILL)).is_some()
            {
                let res = match removals.get(name.as_str()).or_else(|| restored.values().find(|r| r.name == name)) {
                    Some(rem) => archive_skill(&self.home, &self.skills.skills_dir, &self.skills.trash_dir, &folder, &name, &rem.key),
                    None => self.skills.retire_managed(&name),
                };
                if res.is_err() {
                    problems.push(format!("Couldn’t remove {name} on this computer."));
                    return problems;
                }
            }
        }

        for skill in &state.skills {
            let rev = skill_revision(skill);
            let folder = self.skills.skills_dir.join(&skill.name);
            let marker = kuvo_store::files::text_of(&folder.join(MARKETPLACE_SKILL));
            // A computer that missed the removal may still have edits under
            // the very same revision marker. Check once on restore, then
            // again only when an update would replace the folder.
            let receipt = self.marketplace_dir.join("restored-skills").join(&skill.name);
            let restore = restored.values().find(|r| r.name == skill.name);
            let pending = restore.filter(|r| kuvo_store::files::text_of(&receipt).as_deref() != Some(r.key.as_str()));
            let mut current = marker.as_deref() == Some(rev.as_str());
            if current && pending.is_none() { continue; }
            if let Some(rem) = restore && marker.is_some() && !replaceable_copy(&folder, skill) {
                if archive_skill(&self.home, &self.skills.skills_dir, &self.skills.trash_dir, &folder, &skill.name, &rem.key).is_err() {
                    problems.push(format!("Couldn’t move {} to Recently Deleted on this computer.", skill.name));
                    continue;
                }
                current = false;
            }
            if !current {
                let pkg = SkillPackage { name: skill.name.clone(), files: skill.files.clone(), source: skill.source.clone() };
                if let Err(err) = self.skills.write_skill_package(&pkg, Some(&rev)) {
                    problems.push(err.message);
                    continue;
                }
            }
            if let Some(rem) = pending && let Err(e) = kuvo_store::files::write_atomic(&receipt, rem.key.as_bytes()) {
                problems.push(format!("Couldn’t record the restore of {}: {e}", skill.name));
            }
        }
        problems
    }
}
