//! Restore plans are checked before the first live file is placed.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Component, Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::{
    declarations::{Restore, Snapshot},
    files,
    home::Home,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::receipts::{Journal as Evidence, ReceiptOwner};
use super::{
    Error, Manifest, PointId, RestorePoint, Result, Source, archive, artifacts,
    attachments::{Addresses, Format},
    inventory::{self, Roots, stat, storage},
    projects, sqlite,
};

/// Setup supplies identity plus accepted ownership. Capture and restore ask the
/// same authority before publishing, so the disk worker never interprets keys.
pub trait Authority {
    fn capture(&self, source: Source, point: RestorePoint) -> Result<Manifest>;
    fn authorize_restore(&self, manifest: &Manifest) -> Result<()>;

    fn confirm_capture(&self) -> Result<()> {
        Ok(())
    }

    fn accepted_snapshot(&self) -> Result<Option<Value>> {
        Ok(None)
    }
    fn capture_entry(&self, _name: &str, _file: &Path) -> Result<bool> {
        Ok(true)
    }
    fn restore_entry(&self, _manifest: &Manifest, _name: &str, _file: &Path) -> Result<bool> {
        Ok(true)
    }
    fn receipt_here(
        &self,
        _setup: &str,
        _owner: &ReceiptOwner,
        _archive: Option<&Manifest>,
    ) -> Result<bool> {
        Ok(false)
    }
    fn insight_origins(&self, _manifest: &Manifest) -> Result<Option<InsightOrigins>> {
        Ok(None)
    }

    fn recover_queue(&self, _manifest: &Manifest, _queue: &str, _id: &str) -> Result<bool> {
        Ok(true)
    }
    fn fenced_sessions(&self, _manifest: &Manifest) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

impl<A: Authority + ?Sized> Authority for &A {
    fn capture(&self, source: Source, point: RestorePoint) -> Result<Manifest> {
        (**self).capture(source, point)
    }
    fn confirm_capture(&self) -> Result<()> {
        (**self).confirm_capture()
    }
    fn accepted_snapshot(&self) -> Result<Option<Value>> {
        (**self).accepted_snapshot()
    }
    fn capture_entry(&self, name: &str, file: &Path) -> Result<bool> {
        (**self).capture_entry(name, file)
    }
    fn authorize_restore(&self, manifest: &Manifest) -> Result<()> {
        (**self).authorize_restore(manifest)
    }
    fn restore_entry(&self, manifest: &Manifest, name: &str, file: &Path) -> Result<bool> {
        (**self).restore_entry(manifest, name, file)
    }
    fn receipt_here(
        &self,
        setup: &str,
        owner: &ReceiptOwner,
        archive: Option<&Manifest>,
    ) -> Result<bool> {
        (**self).receipt_here(setup, owner, archive)
    }
    fn recover_queue(&self, manifest: &Manifest, queue: &str, id: &str) -> Result<bool> {
        (**self).recover_queue(manifest, queue, id)
    }
    fn fenced_sessions(&self, manifest: &Manifest) -> Result<Vec<String>> {
        (**self).fenced_sessions(manifest)
    }
    fn insight_origins(&self, manifest: &Manifest) -> Result<Option<InsightOrigins>> {
        (**self).insight_origins(manifest)
    }
}

pub struct InsightOrigins {
    pub own: String,
    pub accepted: Vec<String>,
}

/// A scratch installation or standalone computer with no accepted remote owners.
pub struct Standalone {
    pub origin: Option<String>,
    pub signer: Option<String>,
    pub setup: Option<String>,
}

impl Authority for Standalone {
    fn capture(&self, source: Source, point: RestorePoint) -> Result<Manifest> {
        Ok(Manifest {
            format: 1,
            source,
            point,
            origin: self.origin.clone(),
            signer: self.signer.clone(),
            setup: self.setup.clone(),
            paired: false,
            projects: Vec::new(),
        })
    }

    fn authorize_restore(&self, manifest: &Manifest) -> Result<()> {
        if self
            .origin
            .as_ref()
            .is_some_and(|key| manifest.origin.as_ref() == Some(key))
            || self
                .signer
                .as_ref()
                .is_some_and(|key| manifest.signer.as_ref() == Some(key))
        {
            return Err(Error::Message(
                "Restore onto a replacement with fresh membership keys.",
            ));
        }
        if manifest.paired {
            return Err(Error::Message(
                "Enroll the replacement in the current setup and wait for its accepted membership.",
            ));
        }
        Ok(())
    }

    fn receipt_here(
        &self,
        setup: &str,
        owner: &ReceiptOwner,
        _: Option<&Manifest>,
    ) -> Result<bool> {
        Ok(match owner {
            ReceiptOwner::Issuer(issuer) => {
                self.setup.as_deref() == Some(setup) && self.origin.as_deref() == Some(issuer)
            }
            ReceiptOwner::ReplayFence(_) => self.setup.as_deref() == Some(setup),
            ReceiptOwner::Client => false,
            ReceiptOwner::Queue { queue, .. } => queue.as_deref().is_some_and(|queue| {
                queue == "usr_you" || queue.starts_with("ses_") || queue.starts_with("grp_")
            }),
            _ => true,
        })
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryResult {
    pub id: PointId,
    pub at: i64,
    pub installed: usize,
    pub held: Vec<String>,
    pub unavailable: Vec<Unavailable>,
    pub saved_after_point: String,
    pub credentials: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Unavailable {
    pub entry: String,
    pub reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum State {
    Restoring,
    Restored { result: RecoveryResult },
}

#[derive(Serialize, Deserialize)]
struct Journal {
    id: PointId,
    source: Source,
    #[serde(flatten)]
    state: State,
    #[serde(
        default,
        rename = "insightsAlias",
        skip_serializing_if = "Option::is_none"
    )]
    insights_alias: Option<String>,
    #[serde(default, rename = "formatVersion")]
    version: u32,
}

fn json_at(path: &Path) -> Result<Option<Value>> {
    files::read(path)?
        .map(|bytes| Ok(serde_json::from_slice(&bytes)?))
        .transpose()
}

pub(super) fn manifest(
    entries: &[archive::Opened],
    source: &Source,
    id: &PointId,
) -> Result<Manifest> {
    let invalid = || Error::Message("The archive doesn’t match that computer or restore point.");
    let entry = entries
        .iter()
        .find(|entry| entry.name == "meta/manifest.json")
        .ok_or_else(invalid)?;
    let found: Manifest =
        serde_json::from_reader(archive::regular(&entry.file)?).map_err(|_| invalid())?;
    if !found.valid(source, id) {
        return Err(invalid());
    }
    Ok(found)
}

pub(super) fn record_key(parts: &[&str]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(
        serde_json::to_vec(parts).expect("strings serialize"),
    ))
}

pub(super) fn output(base: &Path, name: &str) -> Result<PathBuf> {
    let mut path = base.to_owned();
    let mut parts = name.split('/').peekable();
    check_directory(&path)?;
    while let Some(part) = parts.next() {
        let mut components = Path::new(part).components();
        if components.next() != Some(Component::Normal(part.as_ref()))
            || components.next().is_some()
            || part.contains(['\\', '\0'])
            || (kuvo_os::platform::ON_WINDOWS && (part.contains(':') || part.ends_with(['.', ' '])))
        {
            return Err(Error::Message("Invalid recovery path."));
        }
        path.push(part);
        if parts.peek().is_some() {
            check_directory(&path)?;
        }
    }
    Ok(path)
}

fn check_directory(path: &Path) -> Result<()> {
    if stat(path)?.is_some_and(|meta| !meta.is_dir()) {
        return Err(Error::Message(
            "The recovery path contains a link or non-directory.",
        ));
    }
    Ok(())
}

pub(super) fn no_workers(home: &Home) -> Result<()> {
    let run = home.run();
    if [
        "update-trial",
        ".updating",
        "engine-swap.json",
        "update-engine-hold.json",
    ]
    .iter()
    .any(|marker| run.join(marker).exists())
    {
        return Err(Error::Message("Finish the update before restoring."));
    }
    // COMPAT(2027-03-11): The 0.7 shell keeper runs as bin/.kuvo-start-keeper.
    // Goes with kuvo-start's keeper_path fallback.
    const KEEPER: &[&str] = &["kuvo-start", ".kuvo-start-keeper"];
    let runs = |pid: u64, names: &[&str]| {
        u32::try_from(pid).ok().is_some_and(|pid| {
            names
                .iter()
                .any(|name| kuvo_os::process::legacy_process_runs(pid, name))
        })
    };
    for (file, name) in [
        ("engine.json", &["opencode"][..]),
        ("bridge.json", &["kuvo-agents"][..]),
        ("keeper.json", KEEPER),
    ] {
        if let Some(record) = json_at(&run.join(file))?
            && let Some(pid) = record.get("pid").and_then(Value::as_u64)
            && (record
                .get("startIdentity")
                .and_then(Value::as_str)
                .is_some_and(|start| {
                    u32::try_from(pid).ok().is_some_and(|pid| {
                        kuvo_os::process::ProcessIdentity {
                            pid,
                            start_identity: start.into(),
                        }
                        .state()
                            != kuvo_os::process::ProcessState::Stale
                    })
                })
                || runs(pid, name))
        {
            return Err(Error::Message(
                "Stop the engine, agents, and keeper before restoring.",
            ));
        }
    }
    if files::text_of(&run.join("box.pid"))
        .and_then(|pid| pid.trim().parse().ok())
        .is_some_and(|pid| runs(pid, KEEPER))
    {
        return Err(Error::Message("Stop the keeper before restoring."));
    }
    Ok(())
}

struct Placement {
    entry: String,
    from: PathBuf,
    to: PathBuf,
    engine: bool,
}

fn same(a: &Path, b: &Path) -> Result<bool> {
    if !stat(a)?.is_some_and(|info| info.is_file()) {
        return Ok(false);
    }
    let (mut a, mut b) = (archive::regular(a)?, archive::regular(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut ah, mut bh) = (Sha256::new(), Sha256::new());
    io::copy(&mut a, &mut ah)?;
    io::copy(&mut b, &mut bh)?;
    Ok(ah.finalize() == bh.finalize())
}

// Publish without clobbering a file that another resident task may have
// created while we prepared the recovered copy.
fn try_place(from: &Path, to: &Path, replace: bool) -> Result<bool> {
    let parent = to
        .parent()
        .ok_or(Error::Message("Invalid recovery path."))?;
    files::create_private_dirs(parent)?;
    let mut partial = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut archive::regular(from)?, partial.as_file_mut())?;
    partial.as_file().sync_all()?;
    if replace {
        files::replace_synced(partial.path(), to)?;
    } else {
        match fs::hard_link(partial.path(), to) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !same(to, from)? {
                    return Ok(false);
                }
            }
            Err(error) => return Err(error.into()),
        }
        files::sync_parent(to)?;
    }
    Ok(true)
}

fn place(from: &Path, to: &Path, replace: bool) -> Result<()> {
    if try_place(from, to, replace)? {
        Ok(())
    } else {
        Err(Error::Message("A recovered record location is occupied."))
    }
}

// The hard link, rather than an earlier existence check, decides whether the
// live name was free. Preserve a conflicting local record and keep the backup
// copy for review, including when a resident creates the file during restore.
fn place_record(
    from: &Path,
    to: &Path,
    recovery: &Path,
    entry: &str,
    replace: bool,
) -> Result<Option<Unavailable>> {
    if try_place(from, to, replace)? {
        return Ok(None);
    }
    Ok(Some(hold_conflict(from, recovery, entry)?))
}

fn hold_conflict(from: &Path, recovery: &Path, entry: &str) -> Result<Unavailable> {
    place(from, &output(recovery, entry)?, false)?;
    Ok(Unavailable {
        entry: entry.into(),
        reason: "existing local record; recovered copy held for review".into(),
    })
}

pub(super) fn restore(
    home: &Home,
    roots: &Roots,
    archived: Vec<archive::Opened>,
    manifest: &Manifest,
    scratch: &Path,
    authority: &impl Authority,
) -> Result<RecoveryResult> {
    if manifest.point.version > kuvo_store::layout::VERSION {
        return Err(Error::Message(
            "The archive uses an unsupported folder layout.",
        ));
    }
    let native_open_code = kuvo_store::home::read_native_opencode(home.root())?.is_some();
    let mut entries = BTreeMap::new();
    let mut ordered = Vec::new();
    let mut older_queue = Vec::new();
    for archive::Opened { name, file } in archived {
        if inventory::older_queue(&name) {
            older_queue.push((name, file));
            continue;
        }
        let (root, _) = name
            .split_once('/')
            .ok_or(Error::Message("The archive contains an undeclared record."))?;
        if !matches!(root, "meta" | "projects") && storage(&name).is_none() {
            return Err(Error::Message("The archive contains an undeclared record."));
        }
        ordered.push(name.clone());
        entries.insert(name, file);
    }
    // TypeScript inventories the staged layout in declaration order, with queue
    // metadata and attachment files selected by the saved item lists.
    inventory::order_recovery(&mut ordered);
    let project_plan = projects::RestorePlan::read(&entries)?;
    authority.authorize_restore(manifest)?;
    no_workers(home)?;
    let backup = home.root().join("backup");
    let journal_file = backup.join("restore.json");
    if let Some(journal) = json_at(&journal_file)? {
        let journal: Journal = serde_json::from_value(journal)?;
        if journal.version > 1 {
            return Err(Error::Message("Unsupported restore journal."));
        }
        if journal.id != manifest.point.id || journal.source != manifest.source {
            return Err(Error::Message(
                "This replacement already has a restore point.",
            ));
        }
        if let State::Restored { result } = journal.state {
            files::remove_file_synced(&backup.join("restoring"))?;
            return Ok(result);
        }
    }
    let recovery = backup.join("recovered").join(manifest.point.id.to_string());
    let mut result = RecoveryResult {
        id: manifest.point.id.clone(),
        at: manifest.point.at,
        installed: 0,
        held: Vec::new(),
        unavailable: Vec::new(),
        saved_after_point: "unavailable unless verified elsewhere".into(),
        credentials: "sign-in required".into(),
    };
    let artifacts = artifacts::Inventory::from_logs(
        ordered
            .iter()
            .filter(|name| name.starts_with("artifacts/log/"))
            .map(|name| entries[name].clone()),
    )?;
    for (name, expected) in artifacts.copies() {
        if !entries
            .get(name)
            .map(|file| artifacts::matches(file, expected))
            .transpose()?
            .unwrap_or(false)
        {
            entries.remove(name);
            result.unavailable.push(Unavailable {
                entry: name.into(),
                reason: "retained artifact copy missing or differs from its record".into(),
            });
        }
    }
    result.unavailable.extend(artifacts.prune_report());
    ordered.retain(|name| entries.contains_key(name));
    let queue: Vec<_> = match entries.get(inventory::QUEUE) {
        Some(copy) => inventory::queue_items(copy)?.into_iter().map(|item| item.json).collect(),
        None => Vec::new(),
    };
    let queue_restored = entries.contains_key(inventory::QUEUE);
    let manifests = inventory::queue_manifests(&queue)?;
    let mut unavailable_files = BTreeMap::new();
    for (id, names) in &manifests {
        for (leaf, expected) in names {
            let entry = format!("home/run/work-queue/files/{id}/{leaf}");
            let reason = match entries.get(&entry) {
                None => Some("attachment missing from restore point"),
                Some(file)
                    if expected.size.is_some_and(|size| {
                        stat(file)
                            .ok()
                            .flatten()
                            .is_some_and(|meta| meta.len() != size)
                    }) =>
                {
                    Some("attachment size differs from its record")
                }
                Some(file) if !artifacts::matches(file, expected)? => {
                    Some("attachment digest differs from its record")
                }
                _ => None,
            };
            if let Some(reason) = reason {
                unavailable_files
                    .entry(id.clone())
                    .or_insert_with(Vec::new)
                    .push(Unavailable {
                        entry,
                        reason: reason.into(),
                    });
            }
        }
    }
    let mut placements = Vec::new();
    if older_queue.iter().any(|(name, _)| name.starts_with("home/run/work-queue/queues/")) {
        result.unavailable.push(Unavailable {
            entry: "Work Queue".into(),
            reason: "saved by an earlier version of Kuvo; its files are held for review".into(),
        });
    }
    for (entry, from) in older_queue {
        placements.push(Placement { to: output(&recovery, &entry)?, entry: entry.clone(), from, engine: false });
        result.held.push(entry);
    }
    let mut reviewed_payloads = BTreeMap::new();
    let mut queue_checks = Vec::new();
    let mut pauses = BTreeSet::new();
    let mut attachments = BTreeMap::new();
    let mut ownership = Vec::new();
    let mut receipts = Vec::new();
    let engine_fences = authority.fenced_sessions(manifest)?;
    let mut native_fences = engine_fences.clone();
    // A saved Kuvo ID may name an OpenCode conversation with a different
    // native ID. Do not reintroduce it when the owner has moved since capture.
    for id in &engine_fences {
        if let Some(file) = entries.get(&format!("agents/sessions/{id}/agent.json"))
            && let Some(native) = inventory::opencode_native_id(file)?
        {
            native_fences.push(native);
        }
    }
    native_fences.sort_unstable();
    native_fences.dedup();
    let attachment_roots = entries
        .get("meta/attachment-roots.json")
        .map(|file| json_at(file))
        .transpose()?
        .flatten();
    let mut addresses = Addresses::new(attachment_roots.as_ref(), &recovery);
    if attachment_roots.is_some() {
        for name in &ordered {
            if !storage(name).is_some_and(|(data, _)| data.kind == "sessionFiles") {
                continue;
            }
            let file = &entries[name];
            if !authority.restore_entry(manifest, name, file)? {
                continue;
            }
            let (root, rest) = name.split_once('/').expect("validated entry");
            let mut target = roots.get(root).map(|base| output(base, rest)).transpose()?;
            if target
                .as_ref()
                .map(|target| -> Result<_> { Ok(stat(target)?.is_some() && !same(target, file)?) })
                .transpose()?
                .unwrap_or(true)
            {
                let slot = format!(
                    "restore-{}",
                    record_key(&[&manifest.point.id.to_string(), name])
                );
                let parts: Vec<_> = rest.split('/').collect();
                let container = if parts.len() > 1 { parts[0] } else { &slot };
                let fallback = output(
                    roots.get("attachments").expect("attachments root"),
                    &format!(
                        "{container}/{slot}/{}",
                        parts.last().expect("entry has leaf")
                    ),
                )?;
                if stat(&fallback)?.is_some() && !same(&fallback, file)? {
                    return Err(Error::Message(
                        "A recovered attachment location is occupied.",
                    ));
                }
                if target.is_some() {
                    result.unavailable.push(Unavailable {
                        entry: name.clone(),
                        reason:
                            "existing local attachment; recovered copy stored at a separate address"
                                .into(),
                    });
                }
                target = Some(fallback);
            }
            let target = target.expect("attachment has a target or fallback");
            addresses.add(root, rest, &target);
            attachments.insert(
                name.clone(),
                Placement {
                    entry: name.clone(),
                    from: file.clone(),
                    to: target,
                    engine: false,
                },
            );
        }
        rewrite_legacy_parts(&entries, &mut addresses, &mut result.unavailable)?;
    }
    for name in ordered {
        if matches!(
            name.as_str(),
            "meta/manifest.json" | "meta/projects.json" | "meta/attachment-roots.json"
        ) {
            continue;
        }
        let file = entries[&name].clone();
        match Evidence::restore(&name, &file)? {
            Evidence::Origin => continue,
            Evidence::Addressed { setup, owner } => {
                let permitted = if manifest.setup.as_deref() != Some(setup.as_str()) {
                    false
                } else if let Some(owner) = owner {
                    let allowed = authority.receipt_here(&setup, &owner, Some(manifest))?;
                    receipts.push((setup, owner, allowed));
                    allowed
                } else {
                    true
                };
                if !permitted {
                    result.held.push(name.clone());
                    placements.push(Placement {
                        to: output(&recovery, &name)?,
                        entry: name,
                        from: file,
                        engine: false,
                    });
                    continue;
                }
            }
            Evidence::Opaque => (),
        }
        let (root, rest) = name.split_once('/').expect("validated entry");
        let (kind, policy, snapshot) = storage(&name).map_or(
            ("", Restore::NeedsFreshApproval, Snapshot::Bytes),
            |(data, location)| {
                (
                    data.kind,
                    location.restore.unwrap_or(data.restore),
                    location.snapshot,
                )
            },
        );
        let legacy = [
            "engine/storage/session/",
            "engine/storage/message/",
            "engine/storage/part/",
        ]
        .iter()
        .any(|prefix| name.starts_with(prefix));
        let legacy_order = if legacy {
            let value = json_at(&file).ok().flatten().unwrap_or(Value::Null);
            super::attachments::legacy_session(&name, &value)
                .is_some_and(|id| !engine_fences.contains(&id))
        } else {
            true
        };
        let allowed = legacy_order && authority.restore_entry(manifest, &name, &file)?;
        if legacy_order {
            ownership.push((name.clone(), file.clone(), allowed));
        }
        if !allowed {
            result.held.push(name.clone());
            result.unavailable.push(Unavailable {
                entry: name.clone(),
                reason: "moved".into(),
            });
            placements.push(Placement {
                to: output(&recovery, &name)?,
                entry: name,
                from: file,
                engine: false,
            });
            continue;
        }
        let base = roots.get(root);
        let parts: Vec<_> = rest.split('/').collect();
        if kind == "queueFiles"
            && parts.get(3).is_some_and(|id| manifests.contains_key(*id))
            && (parts.len() != 5 || !manifests[parts[3]].contains_key(parts[4]))
        {
            continue;
        }
        if kind == "queueItems" {
            use kuvo_store::work_queue::{self, Fence, OWN, state};
            let unreadable = |error: kuvo_store::sqlite::Error| Error::Detail(format!("The backup contains an unreadable Work Queue: {error}"));
            // (Asked of what's here before the backup's copy is changed.)
            let fenced = |kind, id: &str| -> Result<bool> {
                let here = work_queue::read(home.root(), |tables| tables.fence(kind, id)).map_err(unreadable)?.flatten();
                let saved = work_queue::read_file(&file, |tables| tables.fence(kind, id)).map_err(unreadable)?.flatten();
                Ok(here.is_some() || saved.is_some())
            };
            let mut gone = Vec::new();
            let mut stripped = Vec::new();
            for work_queue::Item { owner, json: mut item } in inventory::queue_items(&file)? {
                let id = item["id"].as_str().ok_or(Error::Message("The backup contains an unreadable Work Queue item."))?.to_owned();
                let deleted = fenced(Fence::Deleted, &id)?;
                let allowed = authority.recover_queue(manifest, &owner, &id)?;
                queue_checks.push((owner.clone(), id.clone(), allowed));
                let needs_review = item.get("handing").is_some_and(Value::is_object) || fenced(Fence::Departed, &id)? || !allowed;
                let removed = truthy(item.get("removed"));
                if !deleted && !needs_review {
                    result.unavailable.extend(unavailable_files.remove(&id).unwrap_or_default());
                    continue;
                }
                let held = !deleted && !removed;
                reviewed_payloads.insert(id.clone(), held);
                result.unavailable.push(Unavailable {
                    entry: id.clone(),
                    reason: if deleted { "deleted" } else { "moved or transfer needs review" }.into(),
                });
                if removed {
                    if item["files"].as_array().is_some_and(|files| !files.is_empty()) {
                        item["files"] = json!([]);
                        stripped.push((owner, item));
                    }
                    continue;
                }
                gone.push(id.clone());
                if held {
                    let entry = format!("work-queue-items/{}.json", record_key(&[&id]));
                    let copy = scratch.join(format!("queue-review-{}", placements.len()));
                    item["owner"] = json!(owner);
                    files::write_new(&copy, &serde_json::to_vec(&item)?)?;
                    placements.push(Placement { to: output(&recovery, &entry)?, entry: entry.clone(), from: copy, engine: false });
                    result.held.push(entry);
                    result.unavailable.extend(unavailable_files.remove(&id).unwrap_or_default());
                }
            }
            // Its numbers are given out anew by the setup it's restored into.
            let numbers = work_queue::change_file(&file, |tables| {
                for id in &gone {
                    tables.remove_item(OWN, id)?;
                }
                for (owner, item) in &stripped {
                    tables.put_item(OWN, owner, item.as_object().expect("a Work Queue item"))?;
                }
                let numbers = tables.state(state::NUMBERS)?;
                tables.remove_state(state::NUMBERS)?;
                Ok(numbers)
            }).map_err(unreadable)?;
            if let Some(numbers) = numbers {
                let entry = "work-queue-numbers.json".to_owned();
                let copy = scratch.join("queue-numbers");
                files::write_new(&copy, &serde_json::to_vec(&numbers)?)?;
                placements.push(Placement { to: output(&recovery, &entry)?, entry: entry.clone(), from: copy, engine: false });
                result.held.push(entry);
            }
        }
        if root == "agents"
            && parts.len() == 3
            && parts[0] == "sessions"
            && parts[2] == "agent.json"
        {
            let mut agent = json_at(&file)?
                .and_then(|value| value.as_object().cloned())
                .ok_or(Error::Message(
                    "The backup contains an unreadable agent record.",
                ))?;
            if let Some(inbox) = agent
                .shift_remove("inbox")
                .filter(|inbox| inbox.as_array().is_some_and(|rows| !rows.is_empty()))
            {
                let held = format!("agents/sessions/{}/inbox.json", parts[1]);
                let copy = scratch.join(format!("inbox-{}", placements.len()));
                files::write_new(&copy, &serde_json::to_vec(&inbox)?)?;
                placements.push(Placement {
                    to: output(&recovery, &held)?,
                    entry: held.clone(),
                    from: copy,
                    engine: false,
                });
                result.held.push(held);
            }
            agent.shift_remove("lateShells");
            agent.shift_remove("revertNow");
            // Whose native conversations these were can't be told from a backup: they're left alone.
            agent.shift_remove("earlierThreads");
            files::write_atomic(&file, &serde_json::to_vec(&agent)?)?;
        }
        if name == "home/box/approval.json" {
            let approved = inventory::portable_approval(json_at(&file)?.unwrap_or(Value::Null));
            files::write_atomic(&file, &serde_json::to_vec(&approved)?)?;
        }
        if kind == "groupSettings" && parts.len() == 2 && parts[1] == "group.json" {
            let mut group = json_at(&file)?.unwrap_or(Value::Null);
            let tasks = entries
                .get(&format!("groups/{}/messages.json", parts[0]))
                .map(|file| json_at(file))
                .transpose()?
                .flatten();
            if (["talking", "paused", "turning"]
                .iter()
                .any(|key| truthy(group.get(key)))
                || truthy(group.get("group").and_then(|g| g.get("meeting")))
                || tasks
                    .and_then(|tasks| tasks.as_array().cloned())
                    .into_iter()
                    .flatten()
                    .filter_map(|msg| msg.get("tasks").and_then(Value::as_array).cloned())
                    .flatten()
                    .any(|task| {
                        matches!(
                            task.get("state").and_then(Value::as_str),
                            Some("waiting" | "working")
                        )
                    }))
                && let Some(group) = group.as_object_mut()
            {
                group.shift_remove("reviewReceipt");
                group.insert("status".into(), json!("held"));
                group.insert("restoreReview".into(), json!(true));
                files::write_atomic(&file, &serde_json::to_vec(group)?)?;
                result.held.push(name.clone());
            }
        }
        if name == "groups/peer-memory.json" {
            let memory = json_at(&file)?
                .and_then(|value| value.as_object().cloned())
                .ok_or(Error::Message(
                    "The backup contains unreadable group memory.",
                ))?;
            let bots = roots.get("bots").ok_or(Error::Message(
                "The backup contains unreadable group memory.",
            ))?;
            let mut rewritten = serde_json::Map::new();
            for (bot, recaps) in memory {
                if !bot.strip_prefix("bot_").is_some_and(|id| {
                    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                }) {
                    continue;
                }
                let Value::Object(recaps) = recaps else {
                    continue;
                };
                let mut kept = serde_json::Map::new();
                for (address, mut recap) in recaps {
                    if !recap.is_object() {
                        continue;
                    }
                    if recap.get("forgotten") == Some(&Value::Bool(true)) {
                        kept.insert(address, recap);
                    } else if let Some(leaf) = recap
                        .get("file")
                        .and_then(Value::as_str)
                        .and_then(|file| Path::new(file).file_name())
                        .and_then(|leaf| leaf.to_str())
                    {
                        let relative = format!("{bot}/groups/{leaf}");
                        let entry = format!("bots/{relative}");
                        if let Some(saved) = entries.get(&entry)
                            && authority.restore_entry(manifest, &entry, saved)?
                        {
                            recap["file"] = json!(output(bots, &relative)?);
                            kept.insert(address, recap);
                        }
                    }
                }
                rewritten.insert(bot, Value::Object(kept));
            }
            files::write_atomic(&file, &serde_json::to_vec(&rewritten)?)?;
        }
        if snapshot == Snapshot::EngineDatabase {
            sqlite::scrub_engine(&file, true, &native_fences)?;
            if attachment_roots.is_some() {
                sqlite::rewrite_attachments(&file, &mut addresses, &mut result.unavailable)?;
            }
        } else if attachment_roots.is_some()
            && name.ends_with(".json")
            && (kind == "groupTranscript"
                || (root == "agents" && parts.get(2) == Some(&"messages.json"))
                || (root == "engine" && parts.get(1) == Some(&"message"))
                || name.starts_with("home/run/waiting/"))
            && let Ok(Some(mut value)) = json_at(&file)
        {
            let format = if root == "home" {
                Format::Prompt
            } else {
                Format::Transcript
            };
            if addresses.rewrite(&mut value, format, &mut result.unavailable)? {
                files::write_atomic(&file, &serde_json::to_vec(&value)?)?;
            }
        }
        if matches!(kind, "botSchedules" | "sessionSchedules") {
            if parts.len() == 2 && parts[1] == "paused" {
                continue;
            }
            if parts.len() > 2
                && let Some(base) = base
            {
                pauses.insert(output(base, &format!("{}/paused", parts[0]))?);
            }
        }
        if attachments.contains_key(&name) {
            continue;
        }
        let target = match base.filter(|_| policy == Restore::Portable
            && (kind != "queueFiles" || queue_restored)
            && !(native_open_code && root == "engine")) {
            Some(base) => output(base, rest)?,
            None => {
                result.held.push(name.clone());
                if native_open_code && root == "engine" {
                    result.unavailable.push(Unavailable {
                        entry: name.clone(),
                        reason: "OpenCode already uses its native store; recovered conversation history held for review".into(),
                    });
                }
                output(&recovery, &name)?
            }
        };
        let placement = Placement {
            entry: name,
            from: file,
            to: target,
            engine: snapshot == Snapshot::EngineDatabase,
        };
        placements.push(placement);
    }
    let insights = authority.insight_origins(manifest)?;
    let insights_alias = insights.as_ref().map(|scope| {
        hex::encode(Sha256::digest(format!(
            "restored Insights computer\0{}",
            scope.own
        )))[..32]
            .to_owned()
    });
    let mut journal = Journal {
        version: 1,
        id: manifest.point.id.clone(),
        source: manifest.source.clone(),
        state: State::Restoring,
        insights_alias,
    };
    files::write_atomic(&journal_file, &serde_json::to_vec(&journal)?)?;
    files::write_atomic(
        &backup.join("restoring"),
        manifest.point.id.to_string().as_bytes(),
    )?;
    no_workers(home)?;
    authority.authorize_restore(manifest)?;
    for (name, file, allowed) in ownership {
        if authority.restore_entry(manifest, &name, &file)? != allowed {
            return Err(Error::Message(
                "Ownership changed during restore. Verify the replacement again.",
            ));
        }
    }
    for (setup, owner, allowed) in receipts {
        if authority.receipt_here(&setup, &owner, Some(manifest))? != allowed {
            return Err(Error::Message(
                "Ownership changed during restore. Verify the replacement again.",
            ));
        }
    }
    for (queue, id, allowed) in queue_checks {
        if authority.recover_queue(manifest, &queue, &id)? != allowed {
            return Err(Error::Message(
                "Ownership changed during restore. Verify the replacement again.",
            ));
        }
    }
    if authority.fenced_sessions(manifest)? != engine_fences {
        return Err(Error::Message(
            "Ownership changed during restore. Verify the replacement again.",
        ));
    }
    let paused = scratch.join("paused");
    files::write_new(&paused, b"restore-review")?;
    for target in pauses {
        if stat(&target)?.is_none() {
            place(&paused, &target, false)?;
        }
    }
    for (
        addressed_attachment,
        Placement {
            entry,
            from,
            to,
            engine,
        },
    ) in attachments
        .into_values()
        .map(|placement| (true, placement))
        .chain(placements.into_iter().map(|placement| (false, placement)))
    {
        if let Some(id) = entry
            .strip_prefix("home/run/work-queue/files/")
            .and_then(|rest| rest.split('/').next())
            && let Some(held) = reviewed_payloads.get(id)
        {
            if *held {
                place(&from, &output(&recovery, &entry)?, false)?;
                result.held.push(entry);
            }
            continue;
        }
        if matches!(
            entry.as_str(),
            "agents/usage/insights.sqlite" | "agents/usage/insights-2.sqlite"
        ) && let Some(scope) = &insights
        {
            // COMPAT(2027-03-11): Either index (the one from before #5574, or its new path) goes to the new path,
            // where whole bodies read as well as slim ones. A computer still on the older index
            // has it copied there first, as its move would: what it holds stays its own, and the
            // backup is merged into it.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let older = to.with_file_name("insights.sqlite");
            let to = to.with_file_name("insights-2.sqlite");
            if stat(&to)?.is_none() && stat(&older)?.is_some() {
                sqlite::copy_insights(&older, &to)?;
            }
            let exists = stat(&to)?.is_some();
            let merged = sqlite::merge_insights(exists.then_some(to.as_path()), &from, scope);
            let installed = if merged.is_err() {
                false
            } else if exists || try_place(&from, &to, false)? {
                true
            } else {
                // The usage reader initialized its index during the restore.
                // Merge into it instead of overwriting or failing the backup.
                sqlite::merge_insights(Some(&to), &from, scope).is_ok()
            };
            if !installed {
                place(&from, &output(&recovery, &entry)?, false)?;
                result.unavailable.push(Unavailable {
                    entry,
                    reason:
                        "Insights index could not be reconciled; recovered copy held for review"
                            .into(),
                });
                continue;
            }
            result.installed += 1;
            continue;
        }
        if entry == inventory::QUEUE {
            let whole = kuvo_store::work_queue::restore(home.root(), &from)
                .map_err(|error| Error::Detail(format!("The Work Queue couldn't be restored: {error}")))?;
            if !whole {
                result.unavailable.push(hold_conflict(&from, &recovery, &entry)?);
            }
            result.installed += 1;
            continue;
        }
        let mut replace = false;
        if stat(&to)?.is_some() {
            if same(&to, &from)? {
                if to.starts_with(home.root()) {
                    files::sync_file_through(&to, home.root())?;
                } else {
                    files::sync_parent(&to)?;
                }
                result.installed += 1;
                continue;
            }
            if addressed_attachment {
                // The staged transcript already names this exact path.
                // A conflicting local file must not become its attachment.
                return Err(Error::Message("A recovered record location is occupied."));
            }
            replace = engine && sqlite::prepare_bootstrap(&to);
            if !replace {
                result
                    .unavailable
                    .push(hold_conflict(&from, &recovery, &entry)?);
                continue;
            }
        }
        if addressed_attachment {
            place(&from, &to, false)?;
            result.installed += 1;
        } else if let Some(conflict) = place_record(&from, &to, &recovery, &entry, replace)? {
            result.unavailable.push(conflict);
        } else {
            result.installed += 1;
        }
    }
    if let Some(plan) = project_plan {
        result.unavailable.extend(plan.finish(&recovery)?);
    }
    journal.state = State::Restored { result };
    files::write_atomic(&journal_file, &serde_json::to_vec(&journal)?)?;
    files::remove_file_synced(&backup.join("restoring"))?;
    let State::Restored { result } = journal.state else {
        unreachable!()
    };
    Ok(result)
}

fn rewrite_legacy_parts(
    entries: &BTreeMap<String, PathBuf>,
    addresses: &mut Addresses,
    unavailable: &mut Vec<Unavailable>,
) -> Result<()> {
    for (name, file) in entries {
        if !name.starts_with("engine/storage/part/") || !name.ends_with(".json") {
            continue;
        }
        let Ok(Some(mut part)) = json_at(file) else {
            continue;
        };
        if part.get("type").and_then(Value::as_str) == Some("text")
            && let Some(session) = super::attachments::legacy_session(name, &part)
            && let Some(message) = part.get("messageID").and_then(Value::as_str).filter(|id| {
                id.strip_prefix("msg_")
                    .is_some_and(|id| !id.is_empty() && super::url_token(id, id.len()))
            })
            && let Some(parent) =
                entries.get(&format!("engine/storage/message/{session}/{message}.json"))
            && let Ok(Some(info)) = json_at(parent)
            && info.get("role").and_then(Value::as_str) == Some("user")
        {
            let mut envelope = json!({ "info": info, "parts": [part] });
            if addresses.rewrite(&mut envelope, Format::Transcript, unavailable)? {
                let new_info = &envelope["info"];
                if new_info != &info {
                    files::write_atomic(parent, &serde_json::to_vec(new_info)?)?;
                }
                files::write_atomic(file, &serde_json::to_vec(&envelope["parts"][0])?)?;
            }
        } else if addresses.rewrite(&mut part, Format::Part, unavailable)? {
            files::write_atomic(file, &serde_json::to_vec(&part)?)?;
        }
    }
    Ok(())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn a_record_created_before_publication_keeps_both_copies() {
        let root = tempfile::tempdir().unwrap();
        let saved = root.path().join("saved");
        let live = root.path().join("artifacts/log/month.jsonl");
        let recovery = root.path().join("recovered");
        let entry = "artifacts/log/month.jsonl";
        files::write_new(&saved, b"archived data").unwrap();
        assert!(stat(&live).unwrap().is_none());
        // A resident writes its local record after the restore planned a
        // placement, but before the final atomic publication.
        files::write_new(&live, b"local data").unwrap();
        assert_eq!(
            place_record(&saved, &live, &recovery, entry, false).unwrap(),
            Some(Unavailable {
                entry: entry.into(),
                reason: "existing local record; recovered copy held for review".into(),
            })
        );
        assert_eq!(fs::read(&live).unwrap(), b"local data");
        assert_eq!(fs::read(recovery.join(entry)).unwrap(), b"archived data");
    }

    #[test]
    fn an_earlier_versions_queue_files_are_held_for_review() {
        let folder = tempfile::tempdir().unwrap();
        let [home, scratch] = ["home", "scratch"].map(|name| folder.path().join(name));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&scratch).unwrap();
        let home = Home::new(home.canonicalize().unwrap()).unwrap();
        let archived = ["queues/usr_you.json", "labels.json", "files/wqi_aaaaaaaaaaaaaaaaaaaa/shot.png"].into_iter().enumerate().map(|(n, name)| {
            let file = scratch.join(n.to_string());
            files::write_new(&file, b"{}").unwrap();
            archive::Opened { name: format!("home/run/work-queue/{name}"), file }
        }).collect();
        let authority = Standalone { origin: None, signer: None, setup: None };
        let point = RestorePoint { id: PointId::generate(super::super::Reason::Wipe, 1_795_046_400_000).unwrap(), at: 1_795_046_400_000, version: kuvo_store::layout::VERSION };
        let manifest = authority.capture(Source::generate().unwrap(), point).unwrap();
        let result = restore(&home, &Roots::live(&home, None), archived, &manifest, &scratch, &authority).unwrap();
        assert!(result.unavailable.iter().any(|missing| missing.entry == "Work Queue"), "{:?}", result.unavailable);
        let recovery = home.root().join("backup/recovered").join(manifest.point.id.to_string());
        for name in ["queues/usr_you.json", "labels.json", "files/wqi_aaaaaaaaaaaaaaaaaaaa/shot.png"] {
            assert!(recovery.join("home/run/work-queue").join(name).is_file(), "{name}");
            assert!(!home.root().join("run/work-queue").join(name).exists(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_keeper_running_as_its_07_copy_stops_a_restore() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        // As kuvo-start's keeper starts itself: `exec sh "$(keeper_path)" keep`.
        fs::create_dir_all(home.bin()).unwrap();
        let script = home.bin().join(".kuvo-start-keeper");
        fs::write(&script, "read -r line\n").unwrap();
        let mut keeper = std::process::Command::new("/bin/sh")
            .stdin(std::process::Stdio::piped())
            .arg(script)
            .arg("keep")
            .spawn()
            .unwrap();
        fs::write(home.run().join("box.pid"), keeper.id().to_string()).unwrap();
        let refused = no_workers(&home);
        keeper.kill().unwrap();
        keeper.wait().unwrap();
        assert!(matches!(
            refused,
            Err(Error::Message("Stop the keeper before restoring."))
        ));
    }
}
