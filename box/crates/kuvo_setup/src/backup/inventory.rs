//! Backup selectors come from the same on-disk declarations as the other readers.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use kuvo_store::{
    declarations::{
        Backup, DATA_DECLARATIONS, DataDeclaration, Location, PayloadInventory, Snapshot,
    },
    home::Home,
    layout,
};
use serde_json::{Value, json};

use super::{
    Error, Manifest, Result,
    archive::{Contents, Entry},
    artifacts,
    recovery::Authority,
    sqlite,
};

#[derive(Clone)]
pub(super) struct Roots(BTreeMap<&'static str, PathBuf>);

impl Roots {
    pub fn live(home: &Home, mac_attachments: Option<PathBuf>) -> Self {
        let root = home.root();
        // Capture and restore belong to the selected home. A calling agent can
        // inherit another installation's folders even when KUVO_HOME changes.
        let mut roots = BTreeMap::from([
            ("home", root.into()),
            ("bots", home.bots()),
            ("groups", home.groups()),
            ("wakes", home.wakes()),
            ("engine", home.engine_data()),
            ("agents", root.join("agents")),
            ("artifacts", root.join("artifacts")),
            ("attachments", home.attachments()),
        ]);
        // The older Mac app also kept attachments outside its home.
        if let Some(path) = mac_attachments {
            roots.insert("macAttachments", path);
        }
        Self(roots)
    }

    pub fn get(&self, root: &str) -> Option<&Path> {
        self.0.get(root).map(PathBuf::as_path)
    }
}

fn selectors() -> impl Iterator<Item = (&'static DataDeclaration, &'static Location)> {
    DATA_DECLARATIONS.iter().flat_map(|data| {
        let locations: &[_] = match data.backup {
            Backup::Storage(locations)
            | Backup::Via {
                storage: locations, ..
            } => locations,
            _ => &[],
        };
        locations.iter().map(move |location| (data, location))
    })
}

fn matches(pattern: &str, name: &str) -> bool {
    let Some((start, end)) = pattern.split_once('*') else {
        return pattern == name;
    };
    name.strip_prefix(start)
        .and_then(|rest| rest.strip_suffix(end))
        .is_some()
}

fn temporary(leaf: &str) -> bool {
    leaf.starts_with('.')
        || [".tmp", ".new", ".lock"]
            .iter()
            .any(|suffix| leaf.ends_with(suffix))
}

pub(super) fn storage(name: &str) -> Option<(&'static DataDeclaration, &'static Location)> {
    let parts: Vec<_> = name.split('/').collect();
    selectors().find(|(_, location)| {
        let pattern = location.pattern.trim_end_matches('/');
        let len = pattern.split('/').count();
        (if location.pattern.ends_with('/') {
            parts.len() >= len
        } else {
            parts.len() == len
        }) && pattern
            .split('/')
            .zip(&parts)
            .all(|(pattern, name)| matches(pattern, name))
            && (location.inventory == Some(PayloadInventory::Session)
                || !parts[1..if location.inventory == Some(PayloadInventory::Whole) { len } else { parts.len() }]
                    .iter()
                    .any(|part| temporary(part))
                || (location.inventory == Some(PayloadInventory::Queue)
                    && parts.len() == 6
                    && item_id(parts[4])
                    && payload_name(parts[5])))
    })
}

pub(super) fn stat(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn children(path: &Path) -> Result<Vec<(String, PathBuf)>> {
    if !stat(path)?.is_some_and(|meta| meta.is_dir()) {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.path()));
    }
    entries.sort_unstable_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    Ok(entries)
}

fn walk(
    path: &Path,
    name: &str,
    parts: &[&str],
    tree: bool,
    session_payload: bool,
    found: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let Some(meta) = stat(path)? else {
        return Ok(());
    };
    if parts.is_empty() && meta.is_file() {
        found.push((name.into(), path.into()));
        return Ok(());
    }
    if let Some((pattern, rest)) = parts.split_first() {
        if !pattern.contains('*') {
            let child = path.join(pattern);
            if meta.is_dir() {
                walk(
                    &child,
                    &format!("{name}/{pattern}"),
                    rest,
                    tree,
                    session_payload,
                    found,
                )?;
            }
        } else {
            for (leaf, child) in children(path)? {
                if !temporary(&leaf) && matches(pattern, &leaf) {
                    walk(
                        &child,
                        &format!("{name}/{leaf}"),
                        rest,
                        tree,
                        session_payload,
                        found,
                    )?;
                }
            }
        }
    } else if tree {
        for (leaf, child) in children(path)? {
            if session_payload || !temporary(&leaf) {
                walk(
                    &child,
                    &format!("{name}/{leaf}"),
                    &[],
                    true,
                    session_payload,
                    found,
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn file_entries(
    roots: &Roots,
    want_queue: bool,
) -> Result<Vec<(&'static DataDeclaration, &'static Location, String, PathBuf)>> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for (data, location) in selectors() {
        let queue = data.kind.starts_with("queue") && data.kind != "queueNumberAllocation";
        if queue != want_queue {
            continue;
        }
        let mut parts = location.pattern.trim_end_matches('/').split('/');
        let root = parts.next().expect("a declared location has a root");
        let Some(base) = roots.get(root) else {
            continue;
        };
        let pattern: Vec<_> = parts.collect();
        let mut found = Vec::new();
        walk(
            base,
            root,
            &pattern,
            location.pattern.ends_with('/'),
            matches!(location.inventory, Some(PayloadInventory::Session | PayloadInventory::Whole)),
            &mut found,
        )?;
        entries.extend(found.into_iter().filter_map(|(name, path)| {
            seen.insert(name.clone())
                .then_some((data, location, name, path))
        }));
    }
    Ok(entries)
}

pub(super) const QUEUE: &str = "home/run/work-queue/queue.db";
pub(super) const QUEUE_FILES: &str = "home/run/work-queue/files/";

/// COMPAT(2027-06-25): what a backup from before 0.8.0 has of the Work Queue: files this version
/// doesn't read. Goes when no backup from before 0.8.0 is restored any more.
pub(super) fn older_queue(name: &str) -> bool {
    const RECORDS: [&str; 8] = ["acted", "seen", "queues-carried", "handed", "numbers", "labels", "model", "categories"];
    let Some(path) = name.strip_prefix("home/run/").and_then(|path| path.strip_suffix(".json")) else { return false };
    path.strip_prefix("work-queue/").is_some_and(|record| RECORDS.contains(&record))
        || ["work-queue/queues/", "owned-data/edit-departures/", "owned-data/edit-deletions/"].into_iter()
            .any(|folder| path.strip_prefix(folder).is_some_and(|leaf| !leaf.contains('/')))
}

fn item_id(id: &str) -> bool {
    id.strip_prefix("wqi_")
        .is_some_and(|id| super::url_token(id, 20))
}
fn payload_name(name: &str) -> bool {
    (1..=200).contains(&name.encode_utf16().count())
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\', '\0'])
}

#[derive(Default)]
pub(super) struct Expected {
    pub size: Option<u64>,
    pub digest: Option<String>,
}

pub(super) type QueueManifests = BTreeMap<String, BTreeMap<String, Expected>>;

/// The attachments each of these items lists.
pub(super) fn queue_manifests(items: &[Value]) -> Result<QueueManifests> {
    let mut manifests = QueueManifests::new();
        for item in items {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| item_id(id))
            else {
                continue;
            };
            let Some(files) = item.get("files").and_then(Value::as_array) else {
                continue;
            };
            let entry = manifests.entry(id.into()).or_default();
            for file in files {
                let Some(name) = file
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| payload_name(name))
                else {
                    continue;
                };
                let size = file
                    .get("size")
                    .and_then(Value::as_u64)
                    .filter(|size| *size <= 9_007_199_254_740_991);
                let digest = file
                    .get("sha256")
                    .map(|digest| {
                        digest
                            .as_str()
                            .filter(|digest| super::url_token(digest, 43))
                            .ok_or_else(|| {
                                Error::Detail(format!(
                                    "Invalid Work Queue attachment digest: {id}/{name}."
                                ))
                            })
                    })
                    .transpose()?;
                let prior = entry.entry(name.into()).or_default();
                if prior.size.zip(size).is_some_and(|(a, b)| a != b)
                    || prior
                        .digest
                        .as_deref()
                        .zip(digest)
                        .is_some_and(|(a, b)| a != b)
                {
                    return Err(Error::Detail(format!(
                        "Conflicting Work Queue attachment inventory: {id}/{name}."
                    )));
                }
                prior.size = size.or(prior.size);
                if let Some(digest) = digest {
                    prior.digest = Some(digest.into());
                }
            }
        }
    Ok(manifests)
}

/// This computer's own items in a copy of its Work Queue.
pub(super) fn queue_items(copy: &Path) -> Result<Vec<kuvo_store::work_queue::Item>> {
    let items = kuvo_store::work_queue::read_file(copy, |tables| tables.items(kuvo_store::work_queue::OWN))
        .map_err(|error| Error::Detail(format!("Unreadable Work Queue: {error}")))?;
    Ok(items.unwrap_or_default())
}

/// The Work Queue as it was at one moment, and its attachments. An attachment is there before an
/// item lists it and goes only once none does, so where one listed is gone, the queue changed since
/// and is copied again. Each is given a second name in the scratch folder (or, where it can't be,
/// copied) at once, and copied from there: Kuvo's work goes on meanwhile.
fn queue_snapshot(home: &Home, roots: &Roots, scratch: &Path) -> Result<Vec<Entry>> {
    const TRIES: usize = 5;
    let mut tries = 0;
    let (copy, manifests, held) = loop {
        tries += 1;
        let folder = scratch.join(format!("queue-{tries}"));
        fs::create_dir(&folder)?;
        let copy = folder.join("queue.db");
        let kept = kuvo_store::work_queue::back_up(home.root(), &copy)
            .map_err(|error| Error::Detail(format!("Could not copy the Work Queue: {error}")))?;
        let items: Vec<_> = if kept { queue_items(&copy)?.into_iter().map(|item| item.json).collect() } else { Vec::new() };
        let manifests = queue_manifests(&items)?;
        let mut held = Vec::new();
        let mut missing = false;
        for (id, attachments) in &manifests {
            for leaf in attachments.keys() {
                let live = super::recovery::output(home.root(), &format!("run/work-queue/files/{id}/{leaf}"))?;
                let into = folder.join(held.len().to_string());
                missing |= hold(&live, &into).is_err();
                held.push(into);
            }
        }
        if !missing || tries == TRIES {
            break (kept.then_some(copy), manifests, held);
        }
    };
    let mut entries = Vec::new();
    if let Some(path) = copy {
        entries.push(Entry { name: QUEUE.into(), contents: Contents::File { path, size: None, digest: None } });
    }
    // (What no item lists, like what another computer's items here have, as it's found.)
    for (data, _, name, path) in file_entries(roots, true)? {
        let listed = name.strip_prefix(QUEUE_FILES).and_then(|rest| rest.split('/').next()).is_some_and(|id| manifests.contains_key(id));
        let into = scratch.join(format!("queue-other-{}", entries.len()));
        if data.kind == "queueFiles" && !listed && hold(&path, &into).is_ok() {
            entries.push(Entry { name, contents: Contents::File { path: unshared(&into)?, size: None, digest: None } });
        }
    }
    let listed = manifests.into_iter().flat_map(|(id, attachments)| {
        attachments.into_iter().map(move |(leaf, expected)| (format!("{QUEUE_FILES}{id}/{leaf}"), expected))
    });
    for ((name, expected), path) in listed.zip(held) {
        let missing = |_| Error::Detail(format!("Work Queue attachment missing or unreadable: {name}."));
        let path = unshared(&path).map_err(missing)?;
        let size = super::archive::regular(&path).map_err(missing)?.metadata()?.len();
        if expected.size.is_some_and(|expected| expected != size) {
            return Err(Error::Detail(format!("Work Queue attachment size differs from its record: {name}.")));
        }
        entries.push(Entry { name, contents: Contents::File { path, size: expected.size, digest: expected.digest } });
    }
    Ok(entries)
}

/// `path` under a second name `kept`, as it is now: linked, or copied where it can't be.
fn hold(path: &Path, kept: &Path) -> Result<()> {
    if fs::symlink_metadata(path)?.is_file()
        && fs::hard_link(path, kept).is_ok()
        && fs::symlink_metadata(kept)?.is_file()
    {
        return Ok(());
    }
    let _ = fs::remove_file(kept);
    let mut input = super::archive::regular(path)?;
    io::copy(&mut input, &mut fs::File::create(kept)?)?;
    Ok(())
}

/// A file `hold` kept, as a name of its own: copied beside it, its second name taken away.
fn unshared(kept: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    let shared = {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(kept)?.nlink() > 1
    };
    #[cfg(not(unix))]
    let shared = true;
    if !shared {
        return Ok(kept.to_owned());
    }
    let mut own = kept.as_os_str().to_owned();
    own.push(".copy");
    let own = PathBuf::from(own);
    io::copy(&mut super::archive::regular(kept)?, &mut fs::File::create(&own)?)?;
    fs::remove_file(kept)?;
    fs::rename(&own, kept)?;
    Ok(kept.to_owned())
}

pub(super) fn portable_approval(value: Value) -> Value {
    let mut approved = serde_json::Map::new();
    if let Some(last) = value
        .get("last")
        .and_then(Value::as_str)
        .filter(|last| matches!(*last, "askFirst" | "acceptEdits" | "auto" | "fullAccess"))
    {
        approved.insert("last".into(), json!(last));
    }
    if let Some(since) = value.get("since").filter(|since| since.is_number()) {
        approved.insert("since".into(), since.clone());
    }
    Value::Object(approved)
}

fn valid_opencode_id(id: &str) -> bool {
    id.starts_with("ses_") && id.len() <= 128 && id.len() > 4
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Native identity from a saved OpenCode slot only. Restore uses the same
/// interpretation to translate a moved Kuvo session's fence to its native ID.
pub(super) fn opencode_native_id(path: &Path) -> Result<Option<String>> {
    let agent: Value = serde_json::from_reader(super::archive::regular(path)?)?;
    let state = &agent["threads"]["opencode-agent"]["state"];
    // COMPAT(2027-03-11): The migration receipt already owns legacy OpenCode sessions. A
    // top-level acpSession can belong to another ACP agent, so never guess.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let Some(id) = state.get("opencodeSession").or_else(|| state.get("acpSession")) else {
        return Ok(None);
    };
    id.as_str().filter(|id| valid_opencode_id(id)).map(str::to_owned).map(Some)
        .ok_or(Error::Message("OpenCode's saved conversation ID is invalid."))
}

/// Once OpenCode's store is shared with the terminal, a backup cannot walk its
/// data directory. Select native IDs from Kuvo's own migration receipt and the
/// OpenCode slots of locally owned agent records. A native ID may differ from
/// its Kuvo conversation ID; never interpret another agent's ACP slot.
fn native_engine_snapshot(
    files: &[(&DataDeclaration, &Location, String, PathBuf)],
    authority: &impl Authority,
    scratch: &Path,
    native: &kuvo_store::home::NativeOpenCode,
    removed_sessions: &mut BTreeSet<String>,
) -> Result<Option<Entry>> {
    let mut owned = BTreeSet::new();
    let mut excluded = native.removed.clone();
    removed_sessions.extend(native.removed.iter().cloned());
    for id in &native.sessions {
        if !valid_opencode_id(id) {
            return Err(Error::Message("OpenCode's saved conversation inventory is invalid."));
        }
        if authority.capture_entry(&format!("agents/sessions/{id}/session.json"), &native.database)? {
            owned.insert(id.clone());
        } else {
            excluded.insert(id.clone());
        }
    }
    for (_, _, name, path) in files {
        if !name.starts_with("agents/sessions/") {
            continue;
        }
        let id = if name.ends_with("/agent.json") {
            opencode_native_id(path)?
        } else if let Some(id) = name.strip_prefix("agents/sessions/")
            .and_then(|rest| rest.strip_suffix("/session.json")) {
            let header: Value = serde_json::from_reader(super::archive::regular(path)?)?;
            // OpenCode's adapter creates a Kuvo child using its exact native
            // ID. A saved child header proves ownership without assuming all
            // native descendants of a Kuvo parent belong here.
            (valid_opencode_id(id)
                && header["id"] == id
                && header["parentID"].as_str().is_some_and(valid_opencode_id)
                && header["metadata"]["kuvoSubagent"] == true
                && header["metadata"]["kuvoAgent"] == "opencode")
                .then(|| id.to_owned())
        } else {
            None
        };
        let Some(id) = id else { continue };
        if native.removed.contains(&id) {
            if let Some(local) = name.strip_prefix("agents/sessions/")
                .and_then(|path| path.split('/').next()) {
                removed_sessions.insert(local.to_owned());
            }
            continue;
        }
        if authority.capture_entry(name, path)? {
            owned.insert(id);
        } else {
            excluded.insert(id);
        }
    }
    owned.retain(|id| !excluded.contains(id));
    if owned.is_empty() {
        return Ok(None);
    }
    if !native.database.try_exists()? {
        return Err(Error::Message("OpenCode's native conversation database is missing."));
    }
    let copy = scratch.join("owned-opencode.db");
    sqlite::snapshot_native_engine(&native.database, &copy, &owned)?;
    Ok(Some(Entry {
        name: "engine/opencode.db".into(),
        contents: Contents::File { path: copy, size: None, digest: None },
    }))
}

pub(super) fn capture(
    home: &Home,
    roots: &Roots,
    manifest: &Manifest,
    authority: &impl Authority,
    scratch: &Path,
) -> Result<Vec<Entry>> {
    let mut entries = vec![
        Entry::json("meta/manifest.json", manifest)?,
        Entry::json(
            "meta/attachment-roots.json",
            &json!({
                "attachments": roots.get("attachments"),
                "macAttachments": roots.get("macAttachments"),
            }),
        )?,
    ];
    if let Some(accepted) = authority.accepted_snapshot()? {
        entries.push(Entry::json("meta/accepted.json", &accepted)?);
    }
    entries.extend(queue_snapshot(home, roots, scratch)?);
    let native = kuvo_store::home::read_native_opencode(home.root())?;
    let files = file_entries(roots, false)?;
    let mut removed_sessions = BTreeSet::new();
    if let Some(native) = &native
        && let Some(engine) = native_engine_snapshot(&files, authority, scratch, native, &mut removed_sessions)?
    {
        entries.push(engine);
    }
    let artifacts = artifacts::Inventory::from_logs(
        files
            .iter()
            .filter(|(_, _, name, _)| name.starts_with("artifacts/log/"))
            .map(|(_, _, _, file)| file.clone()),
    )?;
    let mut required = BTreeMap::new();
    if let Some(root) = roots.get("artifacts") {
        for (name, expected) in artifacts.copies() {
            let file = super::recovery::output(
                root,
                name.strip_prefix("artifacts/").expect("artifact root"),
            )?;
            if !stat(&file)?.is_some_and(|file| file.is_file()) {
                return Err(Error::Detail(format!(
                    "Backup payload missing or unreadable: {name}."
                )));
            }
            required.insert(name, ());
            entries.push(Entry {
                name: name.into(),
                contents: Contents::File {
                    path: file,
                    size: expected.size,
                    digest: expected.digest.clone(),
                },
            });
        }
    }
    let mut transcripts = HashSet::new();
    for (_, location, mut name, mut path) in files {
        if native.is_some() && name.starts_with("engine/") {
            // The private source is retained solely for rollback; its
            // history is no longer authoritative.
            continue;
        }
        if references(&name, roots).iter().any(|(scope, id)| {
            *scope == kuvo_peers::directory::RecordScope::Session && removed_sessions.contains(id)
        }) {
            continue;
        }
        if required.contains_key(name.as_str()) {
            continue;
        }
        if !authority.capture_entry(&name, &path)? {
            continue;
        }
        use super::receipts::{Journal, ReceiptOwner};
        match Journal::capture(&name, &path)? {
            Journal::Origin => continue,
            Journal::Addressed {
                setup,
                owner: Some(owner @ (ReceiptOwner::Issuer(_) | ReceiptOwner::ReplayFence(_))),
            } if !authority.receipt_here(&setup, &owner, None)? => continue,
            _ => (),
        }
        let temp = scratch.join(format!("snapshot-{}", entries.len()));
        let contents = if name == "home/box/approval.json" {
            Contents::Bytes(serde_json::to_vec(&portable_approval(
                serde_json::from_slice(&fs::read(&path)?)?,
            ))?)
        } else {
            match location.snapshot {
                Snapshot::Sqlite | Snapshot::EngineDatabase => {
                    sqlite::snapshot(&path, &temp)?;
                    if location.snapshot == Snapshot::EngineDatabase {
                        sqlite::scrub_engine(&temp, false, &[])?;
                    }
                    path = temp;
                }
                Snapshot::AgentTranscript | Snapshot::Bytes
                    if name.starts_with("agents/sessions/")
                        && (name.ends_with("/messages.json")
                            || location.snapshot == Snapshot::AgentTranscript) =>
                {
                    let folder = path.parent().expect("transcript is in its session folder");
                    let database = folder.join("messages-v1.sqlite");
                    name = format!(
                        "{}/messages.json",
                        name.rsplit_once('/').expect("archive path").0
                    );
                    if !transcripts.insert(name.clone()) {
                        continue;
                    }
                    if stat(&database)?.is_some_and(|meta| meta.is_file()) {
                        sqlite::transcript(&database, &temp)?;
                        path = temp;
                    }
                }
                _ => (),
            }
            Contents::File {
                path,
                size: None,
                digest: None,
            }
        };
        entries.push(Entry { name, contents });
    }
    Ok(entries)
}

pub(super) fn bind_attachments(
    roots: &Roots,
    authority: &impl Authority,
    selected: &BTreeMap<String, String>,
    entries: &mut [Entry],
) -> Result<()> {
    let mut unchecked = BTreeMap::new();
    for (name, digest) in selected {
        let Some((root, relative)) = name.split_once('/') else {
            return Err(Error::Message("Invalid backup entry name."));
        };
        let file = roots
            .get(root)
            .filter(|_| super::archive::valid_name(name))
            .ok_or(Error::Message("Invalid backup entry name."))?
            .join(relative);
        if authority.capture_entry(name, &file)? {
            unchecked.insert(name.as_str(), digest);
        }
    }
    for entry in entries {
        let Contents::File { digest, .. } = &mut entry.contents else {
            continue;
        };
        let Some(expected) = unchecked.remove(entry.name.as_str()) else {
            if storage(&entry.name)
                .is_some_and(|(data, _)| matches!(data.kind, "sessionFiles" | "queueFiles"))
            {
                return Err(Error::Detail(format!(
                    "Attachment added during export: {}.",
                    entry.name
                )));
            }
            continue;
        };
        if digest.as_ref().is_some_and(|kept| kept != expected) {
            return Err(Error::Detail(format!(
                "Work Queue attachment digest differs from its record: {}.",
                entry.name
            )));
        }
        *digest = Some(expected.clone());
    }
    if let Some((name, _)) = unchecked.first_key_value() {
        return Err(Error::Detail(format!(
            "Attachment omitted during export: {name}."
        )));
    }
    Ok(())
}

pub(super) fn layout(home: &Home) -> Result<u32> {
    let run = home.run();
    if [
        "update-trial",
        "update-restore",
        ".updating",
        "engine-swap.json",
        "update-engine-hold.json",
    ]
    .iter()
    .any(|marker| run.join(marker).exists())
    {
        return Err(Error::Message(
            "Wait for the update to finish before backing up.",
        ));
    }
    Ok(layout::backup_version(home)?)
}

pub(super) fn order_recovery(names: &mut [String]) {
    let order: Vec<_> = selectors().map(|(_, location)| location).collect();
    names.sort_by(|a, b| {
        let rank = |name: &str| {
            storage(name)
                .and_then(|(_, place)| order.iter().position(|place2| *place2 == place))
                .unwrap_or(if name.starts_with("meta/") {
                    usize::MAX - 1
                } else {
                    usize::MAX
                })
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.encode_utf16().cmp(b.encode_utf16()))
    });
}

pub(super) fn references(
    name: &str,
    roots: &Roots,
) -> Vec<(kuvo_peers::directory::RecordScope, String)> {
    use kuvo_peers::directory::RecordScope::{Bot, Group, Session};
    let parts: Vec<_> = name.split('/').collect();
    let mapped = |root, id: &str| -> String {
        roots
            .get(root)
            .and_then(|base| {
                let path = base.join(id).join("session");
                super::archive::regular(&path).ok()?;
                std::fs::read_to_string(path)
                    .ok()
                    .map(|text| text.trim().to_owned())
            })
            .unwrap_or_else(|| id.to_owned())
    };
    match parts.as_slice() {
        ["home", "run", "work", "notes", name] if name.starts_with("ses_") => name
            .strip_suffix(".ordinary.json")
            .map(|id| (Session, id.into()))
            .into_iter()
            .collect(),
        ["bots", id, _, ..] => vec![(Bot, (*id).into()), (Session, mapped("bots", id))],
        ["groups", id, _, ..] => vec![(Group, (*id).into())],
        ["agents", "sessions", id, _, ..] => vec![(Session, (*id).into())],
        ["wakes", id, ..] => vec![(Session, mapped("wakes", id))],
        ["attachments" | "macAttachments", id, ..] if id.starts_with("ses_") => {
            vec![(Session, (*id).into())]
        }
        _ => Vec::new(),
    }
}
