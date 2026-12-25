//! Session-scoped forwarding decisions and replay fences. The move carries
//! these records with their original addresses, so a retry keeps its identity.

use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use kuvo_store::{files, format::ObjectFormat, locks::OwnedLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const OWNED: ObjectFormat = ObjectFormat::additive("Owned data");
const INDEX_FILE: &str = "receipt-index-v1/move-addresses-v4.json";
/// How long receipts are read at a time.
const TURN: Duration = Duration::from_millis(200);
const BETWEEN: Duration = Duration::from_millis(20);
/// How long a move waits until all of them are read.
const MOST_WAIT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct DraftFence {
    setup: String,
    session: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Forward {
    kind: String,
    setup: String,
    operation: String,
    owner: String,
    listed_by: Option<String>,
    submitter: Submitter,
    area: String,
    record: String,
    #[serde(rename = "ref")]
    reference: Option<crate::forward_ledger::Reference>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Submitter {
    Computer,
    Paired { key: String, pairing: String },
    Ssh { key: String },
}

enum Scope {
    Session { setup: String, id: String },
    Group { setup: String, id: String },
    Other,
}

impl Scope {
    fn follows(&self, setup: &str, sessions: &[String]) -> bool {
        match self {
            Self::Session { setup: family, id } => family == setup && !id.starts_with("grp_") && sessions.contains(id),
            Self::Group { setup: family, id } => family == setup && id.starts_with("grp_") && sessions.contains(id),
            Self::Other => false,
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    checkpoint: Checkpoint,
    loaded: bool,
    warming: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Checkpoint {
    mutations: CandidateIndex,
    submissions: CandidateIndex,
}

/// Which record belongs to which session. What was read stays read: a folder that changed costs only
/// the records that are new or were written again since.
#[derive(Default, Deserialize, Serialize)]
struct CandidateIndex {
    /// The folder as it was listed last.
    revision: Option<Stamp>,
    read: BTreeMap<String, Read>,
    /// Still to be read, as each was when it was listed.
    #[serde(skip)]
    unread: VecDeque<(String, Stamp)>,
    #[serde(skip)]
    sessions: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize, Serialize)]
struct Read {
    stamp: Stamp,
    /// None: it belongs to no session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Stamp {
    device: u64,
    file: u128,
    modified: i128,
    changed: i128,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Option<Self>> {
        Ok(files::file_stamp(path)?.map(|stamp| Self {
            device: stamp.device,
            file: stamp.file,
            modified: stamp.modified_ns,
            // Windows reapplies private folder ACLs at resident startup,
            // advancing ChangeTime without changing any directory entries.
            // The directory's write time and identity still fence additions,
            // removals and atomic replacement of receipt records.
            changed: stamp.retained_change_ns(),
        }))
    }
}

impl CandidateIndex {
    /// Lists the folder again where it changed, or `whatever` its times say. Whether its records did.
    fn refresh(&mut self, folder: &Path, whatever: bool) -> io::Result<bool> {
        let revision = Stamp::read(folder)?;
        if !whatever && self.revision == revision {
            return Ok(false);
        }
        let mut read = BTreeMap::new();
        let mut unread = VecDeque::new();
        for key in records(folder)? {
            // (Gone since it was listed.)
            let Some(stamp) = Stamp::read(&record_path(folder, &key))? else {
                continue;
            };
            match self.read.remove(&key).filter(|known| known.stamp == stamp) {
                Some(known) => {
                    read.insert(key, known);
                }
                None => unread.push_back((key, stamp)),
            }
        }
        let changed = !unread.is_empty() || !self.read.is_empty();
        (self.read, self.unread, self.revision) = (read, unread, revision);
        self.by_session();
        Ok(changed)
    }

    fn by_session(&mut self) {
        self.sessions.clear();
        for (key, read) in &self.read {
            if let Some(session) = &read.session {
                self.sessions.entry(session.clone()).or_default().push(key.clone());
            }
        }
    }

    fn scan(
        &mut self,
        folder: &Path,
        until: Instant,
        session_of: impl Fn(&str, &Map<String, Value>) -> io::Result<Option<String>>,
    ) -> io::Result<bool> {
        let before = self.unread.len();
        while let Some((key, _)) = self.unread.front() {
            let session = match OWNED.read(&record_path(folder, key)).map_err(io::Error::other)? {
                Some(object) => session_of(key, &object.fields)?,
                None => None,
            };
            let (key, stamp) = self.unread.pop_front().expect("the one just read");
            if let Some(session) = &session {
                self.sessions.entry(session.clone()).or_default().push(key.clone());
            }
            self.read.insert(key, Read { stamp, session });
            if Instant::now() >= until {
                break;
            }
        }
        Ok(self.unread.len() < before)
    }

    fn keys<'a>(&'a self, sessions: &'a [String]) -> impl Iterator<Item = &'a str> {
        sessions
            .iter()
            .filter_map(|session| self.sessions.get(session))
            .flatten()
            .map(String::as_str)
    }

    fn current(&self, folder: &Path) -> io::Result<bool> {
        Ok(self.unread.is_empty() && Stamp::read(folder)? == self.revision)
    }
}

impl Index {
    pub(super) fn pack(
        &mut self,
        run: &Path,
        setup: Option<&str>,
        sessions: &[String],
    ) -> io::Result<Option<BTreeMap<String, Value>>> {
        let Some(setup) = setup else {
            return Ok(None);
        };
        let root = run.join("owned-data");
        let started = Instant::now();
        let mut first = true;
        loop {
            // (Before the lock: a disk that's slow the first time isn't waited for by whoever writes.)
            self.advance(&root, std::mem::take(&mut first))?;
            if !self.warming {
                let _guard = lock(&root)?;
                // Listed once more, whatever the folder's times say: they move in steps, and one
                // written within the same step as the last listing changes nothing in them.
                self.advance(&root, true)?;
                if !self.warming {
                    let packed = pack(&root, setup, sessions, &self.checkpoint)?;
                    // Each result comes from the current receipt. A new record can
                    // invalidate the checkpoint between reading its keys and records.
                    if self.current(&root)? {
                        return Ok(packed);
                    }
                    self.warming = true;
                }
            }
            if started.elapsed() >= MOST_WAIT {
                return Err(io::Error::other(
                    "Kuvo Code is still indexing the receipts or can’t read them. Try the move again in a moment.",
                ));
            }
            std::thread::sleep(BETWEEN);
        }
    }

    /// Reads on in what's still to be read, from when Kuvo started: a move then finds it done.
    pub(super) fn warm(&mut self, run: &Path) -> io::Result<()> {
        if self.loaded && !self.warming {
            return Ok(());
        }
        let root = run.join("owned-data");
        if !root.is_dir() {
            self.loaded = true;
            return Ok(());
        }
        self.advance(&root, false)
    }

    pub(super) fn is_warming(&self) -> bool { self.warming }

    /// One turn of reading, no longer than `TURN`, of what's new since the last (`again`: whatever the
    /// folders' times say).
    fn advance(&mut self, root: &Path, again: bool) -> io::Result<()> {
        self.warming = false;
        let cache = root.join(INDEX_FILE);
        if !self.loaded {
            self.loaded = true;
            if let Ok(Some(bytes)) = files::read(&cache)
                && let Ok(saved) = serde_json::from_slice::<Checkpoint>(&bytes)
                && [&saved.mutations, &saved.submissions].into_iter().all(|index| index.read.keys().all(|key| valid_key(key)))
            {
                self.checkpoint = saved;
                self.checkpoint.mutations.by_session();
                self.checkpoint.submissions.by_session();
            }
        }
        let mutations = root.join("mutations");
        let submissions = root.join("submissions");
        let until = Instant::now() + TURN;
        let mut changed = self.checkpoint.mutations.refresh(&mutations, again)?;
        changed |= self.checkpoint.submissions.refresh(&submissions, again)?;
        changed |= self.checkpoint
            .mutations
            .scan(&mutations, until, |key, fields| {
                Ok(match address(key, fields)? {
                    Scope::Session { id, .. } | Scope::Group { id, .. } => Some(id),
                    Scope::Other => None,
                })
            })?;
        changed |= self.checkpoint
            .submissions
            .scan(&submissions, until, |_, fields| {
                Ok(fields
                    .get("submission")
                    .and_then(|saved| saved["session"].as_str())
                    .map(str::to_owned))
            })?;
        self.warming = !self.current(root)?;
        // (Saved once all is read: with very many it's too large to write at every turn.)
        if changed && !self.warming {
            let bytes = serde_json::to_vec(&self.checkpoint)?;
            if let Err(error) = files::write_atomic(&cache, &bytes) {
                eprintln!("Saving a move receipt index checkpoint: {error}");
            }
        }
        Ok(())
    }

    fn current(&self, root: &Path) -> io::Result<bool> {
        Ok(self.checkpoint.mutations.current(&root.join("mutations"))?
            && self
                .checkpoint
                .submissions
                .current(&root.join("submissions"))?)
    }
}

fn lock(root: &Path) -> io::Result<OwnedLock> {
    OwnedLock::acquire(&root.join(".mutations.lock"), Duration::from_secs(3))
}

fn pack(
    root: &Path,
    setup: &str,
    sessions: &[String],
    checkpoint: &Checkpoint,
) -> io::Result<Option<BTreeMap<String, Value>>> {
    let mut entries = BTreeMap::new();
    let mutations = root.join("mutations");
    let submissions = root.join("submissions");
    for key in checkpoint.mutations.keys(sessions) {
        let Some(object) = OWNED
            .read(&record_path(&mutations, key))
            .map_err(io::Error::other)?
        else {
            continue;
        };
        if address(key, &object.fields)?.follows(setup, sessions) {
            entries.insert(key.to_owned(), OWNED.encode(object.fields));
        }
    }
    // Before the replay fence acquired a typed address, the stable submission
    // identified the same mutation record by its original digest.
    for key in checkpoint.submissions.keys(sessions) {
        let Some(object) = OWNED
            .read(&record_path(&submissions, key))
            .map_err(io::Error::other)?
        else {
            continue;
        };
        let Some(saved) = object.fields.get("submission") else {
            continue;
        };
        let Some(session) = saved["session"]
            .as_str()
            .filter(|id| sessions.iter().any(|session| session == id))
        else {
            continue;
        };
        let Some(handle) = saved["id"].as_str() else {
            return Err(invalid());
        };
        let [claimed_setup, origin, id] = handle
            .split('.')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| invalid())?;
        if claimed_setup != setup {
            continue;
        }
        if saved["setup"] != setup
            || saved["origin"] != origin
            || !valid_key(origin)
            || !id_safe(id, 80)
            || key != digest(&["draft-submission", setup, session, handle])
        {
            return Err(invalid());
        }
        let shadow = digest(&["typed-draft", setup, session, id]);
        if entries.contains_key(&shadow) {
            continue;
        }
        if let Some(mut record) = OWNED
            .read(&root.join("mutations").join(format!("{shadow}.json")))
            .map_err(io::Error::other)?
            && record
                .fields
                .get("digest")
                .and_then(Value::as_str)
                .is_some_and(|value| value == format!("scoped:{key}"))
            && !record.fields.contains_key("draftReplayFence")
            && !record.fields.contains_key("answer")
        {
            record.fields.insert(
                "draftReplayFence".into(),
                serde_json::json!({"setup":setup,"session":session,"id":id}),
            );
            entries.insert(shadow, OWNED.encode(record.fields));
        }
    }
    Ok((!entries.is_empty()).then_some(entries))
}

pub(super) fn place(
    run: &Path,
    setup: Option<&str>,
    sessions: &[String],
    records: BTreeMap<String, Value>,
) -> io::Result<()> {
    let setup = setup.ok_or_else(invalid)?;
    let root = run.join("owned-data");
    let _guard = OwnedLock::acquire(&root.join(".mutations.lock"), Duration::from_secs(3))?;
    let mut write = Vec::new();
    for (key, raw) in records {
        if !valid_key(&key) {
            return Err(invalid());
        }
        let incoming = OWNED.decode(raw).map_err(io::Error::other)?.fields;
        if !address(&key, &incoming)?.follows(setup, sessions) {
            return Err(io::Error::other(
                "The move includes a forwarded decision for another record.",
            ));
        }
        let path = root.join("mutations").join(format!("{key}.json"));
        if let Some(prior) = OWNED.read(&path).map_err(io::Error::other)? {
            if prior.fields == incoming {
                continue;
            }
            if identity(&prior.fields) == identity(&incoming)
                && (!prior.fields.contains_key("answer") || !incoming.contains_key("answer"))
            {
                if !incoming.contains_key("answer") {
                    continue;
                }
            } else if !(incoming.contains_key("draftReplayFence")
                && !prior.fields.contains_key("draftReplayFence")
                && prior.fields.get("digest") == incoming.get("digest")
                && !incoming.contains_key("answer")
                && !prior.fields.contains_key("answer"))
            {
                return Err(io::Error::other(
                    "A different forwarded decision already exists at the destination.",
                ));
            }
        }
        write.push((path, incoming));
    }
    for (path, fields) in write {
        files::write_atomic_through(&path, &serde_json::to_vec(&OWNED.encode(fields))?, run)?;
    }
    Ok(())
}

fn identity(row: &Map<String, Value>) -> Map<String, Value> {
    row.iter()
        .filter(|(field, _)| !matches!(field.as_str(), "answer" | "at"))
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect()
}

fn address(key: &str, fields: &Map<String, Value>) -> io::Result<Scope> {
    let stored = fields
        .get("digest")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(value) = fields.get("draftReplayFence") {
        let fence: DraftFence = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        if !setup_id(&fence.setup)
            || !fence
                .session
                .strip_prefix("ses_")
                .is_some_and(|id| id_safe(id, 95))
            || !id_safe(&fence.id, 80)
            || key != digest(&["typed-draft", &fence.setup, &fence.session, &fence.id])
            || !stored.strip_prefix("scoped:").is_some_and(valid_key)
            || fields.contains_key("answer")
        {
            return Err(invalid());
        }
        return Ok(Scope::Session {
            setup: fence.setup,
            id: fence.session,
        });
    }
    let Some(value) = fields.get("forward") else {
        return Ok(Scope::Other);
    };
    let forward: Forward = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if !setup_id(&forward.setup)
        || !id_safe(&forward.operation, 80)
        || !valid_key(&forward.owner)
        || !forward.listed_by.as_deref().is_none_or(valid_key)
        || forward.area.is_empty()
        || forward.record.is_empty()
        || !match forward.submitter {
            Submitter::Computer => true,
            Submitter::Paired { key, pairing } => {
                valid_key(&key) && (pairing.is_empty() || id_safe(&pairing, 32))
            }
            Submitter::Ssh { key } => valid_key(&key),
        }
    {
        return Err(invalid());
    }
    let origin = forward.kind == "forwardedOperationOrigins";
    let family = if origin {
        "forward-origin"
    } else {
        "scoped-forward"
    };
    if key != digest(&[family, &forward.setup, &forward.operation]) {
        return Err(invalid());
    }
    if forward.reference.as_ref().is_some_and(|reference| {
        !matches!(
            reference.kind.as_str(),
            "queueItems"
                | "queueLabels"
                | "conversations"
                | "groupSettings"
                | "sessionQueue"
                | "sessionSchedules"
                | "setupNames"
                | "setupTimeZone"
                | "setupStarredModels"
                | "setupPersonalities"
                | "membershipAndAccess"
                | "clientIdentity"
                | "setupLeadership"
        ) || !reference.id.as_deref().is_none_or(|id| id_safe(id, 100))
            || !reference.queue.as_deref().is_none_or(|id| id_safe(id, 100))
    }) {
        return Err(invalid());
    }
    if origin {
        return Ok(Scope::Other);
    }
    let policy = forward
        .reference
        .as_ref()
        .map_or("forwardedComputerDecisions", |reference| reference.decisions());
    if forward.kind != policy || !valid_key(stored) {
        return Err(invalid());
    }
    if policy == "forwardedGroupDecisions"
        && let Some(id) = forward.reference.as_ref().and_then(|reference| reference.id.clone())
    {
        return Ok(Scope::Group {
            setup: forward.setup,
            id,
        });
    }
    if policy == "forwardedSessionDecisions"
        && let Some(id) = forward.reference.and_then(|reference| reference.id)
    {
        if !id_safe(&id, 100) {
            return Err(invalid());
        }
        return Ok(Scope::Session {
            setup: forward.setup,
            id,
        });
    }
    Ok(Scope::Other)
}

fn record_path(folder: &Path, key: &str) -> PathBuf {
    folder.join(format!("{key}.json"))
}

fn records(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json")
            && let Some(key) = path
                .file_stem()
                .and_then(|key| key.to_str())
                .filter(|key| valid_key(key))
        {
            found.push(key.to_owned());
        }
    }
    Ok(found)
}

use crate::forward_ledger::record_key as digest;

fn valid_key(value: &str) -> bool {
    value.len() == 43 && id_safe(value, 43)
}
fn setup_id(value: &str) -> bool {
    value
        .strip_prefix("set_")
        .is_some_and(|id| id.len() == 22 && id_safe(id, 22))
}

fn id_safe(id: &str, max: usize) -> bool {
    (1..=max).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn invalid() -> io::Error {
    io::Error::other("Unreadable forwarded decisions in the move.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SETUP: &str = "set_AAAAAAAAAAAAAAAAAAAAAA";

    fn write(folder: &Path, key: &str, value: Value) {
        std::fs::create_dir_all(folder).unwrap();
        files::write_atomic(&record_path(folder, key), value.to_string().as_bytes()).unwrap();
    }

    /// A receipt of something that belongs to no session.
    fn receipt(root: &Path, n: usize) {
        write(&root.join("mutations"), &digest(&["made-up", &n.to_string()]), json!({ "formatVersion": 1, "digest": digest(&["of", &n.to_string()]), "answer": { "status": 200 } }));
    }

    /// As a message to `ses_1` was guarded, and as it's told apart since.
    fn guarded(fenced: bool) -> (String, Value) {
        let scoped = digest(&["draft-submission", SETUP, "ses_1", "handle"]);
        let mut row = json!({ "formatVersion": 1, "digest": format!("scoped:{scoped}") });
        if fenced {
            row["draftReplayFence"] = json!({ "setup": SETUP, "session": "ses_1", "id": "msg_1" });
        }
        (digest(&["typed-draft", SETUP, "ses_1", "msg_1"]), row)
    }

    fn found(index: &mut Index, run: &Path) -> usize {
        index.pack(run, Some(SETUP), &["ses_1".into()]).unwrap().map_or(0, |found| found.len())
    }

    #[test]
    fn one_new_receipt_costs_only_itself_also_after_a_restart() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("owned-data");
        (0..500).for_each(|n| receipt(&root, n));
        let (key, row) = guarded(false);
        write(&root.join("mutations"), &key, row);
        let mut index = Index::default();
        assert_eq!(found(&mut index, run.path()), 0);
        for mut index in [index, Index::default()] {
            receipt(&root, 1_000 + usize::from(index.loaded));
            if !index.loaded {
                index.warm(run.path()).unwrap();
                assert!(!index.is_warming());
                receipt(&root, 2_000);
            }
            assert!(index.checkpoint.mutations.refresh(&root.join("mutations"), false).unwrap());
            assert_eq!(index.checkpoint.mutations.unread.len(), 1, "of {}", index.checkpoint.mutations.read.len());
            assert_eq!(found(&mut index, run.path()), 0);
        }
        // Written again under its own name, it's read again: it's this session's now.
        let mut index = Index::default();
        assert_eq!(found(&mut index, run.path()), 0);
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        assert_eq!(found(&mut index, run.path()), 1);
        assert_eq!(found(&mut Index::default(), run.path()), 1);
        std::fs::remove_file(record_path(&root.join("mutations"), &key)).unwrap();
        assert_eq!(found(&mut index, run.path()), 0);
    }

    #[test]
    fn one_written_as_the_folders_time_stood_still_goes_along() {
        let run = tempfile::tempdir().unwrap();
        let folder = run.path().join("owned-data/mutations");
        receipt(&run.path().join("owned-data"), 1);
        let mut index = Index::default();
        assert_eq!(found(&mut index, run.path()), 0);
        let (key, row) = guarded(true);
        write(&folder, &key, row);
        index.checkpoint.mutations.revision = Stamp::read(&folder).unwrap();
        assert_eq!(found(&mut index, run.path()), 1);
    }

    #[test]
    fn a_move_goes_through_while_receipts_are_written() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("owned-data");
        (0..5_000).for_each(|n| receipt(&root, n));
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        let (stop, writes) = (std::sync::atomic::AtomicBool::new(false), &root);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for n in 10_000.. {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    receipt(writes, n);
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let mut index = Index::default();
            let twice = [found(&mut index, run.path()), found(&mut index, run.path())];
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(twice, [1, 1]);
        });
    }
}
