//! Session-scoped forwarding decisions and replay fences. The move carries
//! these records with their original addresses, so a retry keeps its identity.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_store::{files, format::ObjectFormat, locks::OwnedLock, messages::{self, Messages, done::old_receipts}};
use serde::Deserialize;
use serde_json::{Map, Value};

const OWNED: ObjectFormat = ObjectFormat::additive("Owned data");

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

/// For who moves something, where one that's cut off stayed behind: it may have been theirs.
pub(super) const CUT_OFF: &str = "Kuvo couldn’t read some of this computer’s records of what was sent between your computers, so they stayed behind. If something you sent just before the move shows up twice, that’s why.";

#[derive(Debug, Default)]
pub(super) struct Packed {
    pub entries: Option<BTreeMap<String, Value>>,
    /// Some are cut off: whose they were can't be told.
    pub cut_off: bool,
}

/// What goes with `sessions`: all of it read again, in one turn with whoever writes here.
pub(super) fn pack(run: &Path, setup: Option<&str>, sessions: &[String]) -> io::Result<Packed> {
    let root = run.join("owned-data");
    let Some(setup) = setup.filter(|_| root.is_dir()) else {
        return Ok(Packed::default());
    };
    let _guard = lock(&root)?;
    let mut cut_off = false;
    let mut entries = BTreeMap::new();
    let (mutations, submissions) = (root.join("mutations"), root.join("submissions"));
    for key in forwarded(run, &mutations)? {
        let found = understood(&record_path(&mutations, &key), sessions, &mut cut_off, |fields| Ok((address(&key, &fields)?, fields)))?;
        let Some((address, fields)) = found else { continue };
        if address.follows(setup, sessions) {
            entries.insert(key, OWNED.encode(fields));
        }
    }
    // Before the replay fence acquired a typed address, the stable submission
    // identified the same mutation record by its original digest.
    for key in &records(&submissions)? {
        let Some(fields) = understood(&record_path(&submissions, key), sessions, &mut cut_off, Ok)? else {
            continue;
        };
        let Some(saved) = fields.get("submission") else {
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
            || *key != digest(&["draft-submission", setup, session, handle])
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
    Ok(Packed { entries: (!entries.is_empty()).then_some(entries), cut_off })
}

pub(super) fn place(
    run: &Path,
    setup: Option<&str>,
    sessions: &[String],
    records: BTreeMap<String, Value>,
) -> io::Result<()> {
    let setup = setup.ok_or_else(invalid)?;
    let root = run.join("owned-data");
    let _guard = lock(&root)?;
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

/// What a file says, as `read` takes it. None: there's no file, or one that can't be understood and
/// names none of `sessions`, so it's nothing to keep them here for. Where that's as it's `cut_off`,
/// it could have named one.
fn understood<T>(path: &Path, sessions: &[String], cut_off: &mut bool, read: impl FnOnce(Map<String, Value>) -> io::Result<T>) -> io::Result<Option<T>> {
    let Some(bytes) = files::read(path)? else { return Ok(None) };
    let value = serde_json::from_slice(&bytes);
    let whole = value.is_ok();
    let said = value
        .map_err(io::Error::other)
        .and_then(|value| OWNED.decode(value).map_err(io::Error::other))
        .and_then(|object| read(object.fields));
    said.map(Some).or_else(|error| {
        let text = String::from_utf8_lossy(&bytes);
        if sessions.iter().any(|id| text.contains(id.as_str())) {
            return Err(error);
        }
        *cut_off |= !whole;
        eprintln!("A forwarded decision can't be read, and names no session that moves ({}): {error}", path.display());
        Ok(None)
    })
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

/// The records but those the table has: their files are only what an update on trial may go back to.
fn forwarded(run: &Path, mutations: &Path) -> io::Result<Vec<String>> {
    let keys = records(mutations)?;
    let home = run.parent().unwrap_or(run);
    if keys.is_empty() || !home.join(messages::FOLDER).try_exists()? {
        return Ok(keys);
    }
    Messages::of(home).read_blocking(move |db| {
        let mut left = Vec::new();
        for key in keys {
            if !old_receipts::in_table(db, &key)? { left.push(key); }
        }
        Ok(left)
    })
}

fn lock(root: &Path) -> io::Result<OwnedLock> {
    OwnedLock::acquire(&root.join(".mutations.lock"), Duration::from_secs(3))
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

    fn found(run: &Path) -> usize {
        pack(run, Some(SETUP), &["ses_1".into()]).unwrap().entries.map_or(0, |found| found.len())
    }

    #[test]
    fn what_was_written_last_goes_along() {
        let home = tempfile::tempdir().unwrap();
        let run = &home.path().join("run");
        let root = run.join("owned-data");
        assert_eq!(found(run), 0);
        (0..500).for_each(|n| receipt(&root, n));
        let (key, row) = guarded(false);
        write(&root.join("mutations"), &key, row);
        assert_eq!(found(run), 0);
        // Written again under its own name, it's this session's now.
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        assert_eq!(found(run), 1);
        std::fs::remove_file(record_path(&root.join("mutations"), &key)).unwrap();
        assert_eq!(found(run), 0);
    }

    /// A move is kept from going only by a file that names one of its sessions.
    #[test]
    fn a_file_that_cant_be_read_keeps_only_its_own_session_here() {
        let home = tempfile::tempdir().unwrap();
        let run = &home.path().join("run");
        let root = run.join("owned-data");
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        for (n, broken) in [("{\"digest\": \"cut o"), "", "[1]", "{\"formatVersion\": 99}", "{\"forward\": {\"kind\": \"new\"}}"].iter().enumerate() {
            for folder in ["mutations", "submissions"] {
                let path = record_path(&root.join(folder), &digest(&["broken", &n.to_string()]));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, broken).unwrap();
            }
        }
        assert_eq!(found(run), 1);
        assert!(pack(run, Some(SETUP), &["ses_1".into()]).unwrap().cut_off);
        for folder in ["mutations", "submissions"] {
            let path = record_path(&root.join(folder), &digest(&["broken", "own"]));
            std::fs::write(&path, "{\"session\": \"ses_1\", \"digest").unwrap();
            assert!(pack(run, Some(SETUP), &["ses_1".into()]).is_err(), "{folder}");
            let other = pack(run, Some(SETUP), &["ses_2".into()]).unwrap();
            assert!(other.entries.is_none() && other.cut_off, "{folder}");
            std::fs::remove_file(path).unwrap();
        }
    }

    /// Those of an update on trial are in the table and in their files.
    #[test]
    fn receipts_in_the_table_arent_read_again() {
        let home = tempfile::tempdir().unwrap();
        let run = &home.path().join("run");
        let root = run.join("owned-data");
        (0..500).for_each(|n| receipt(&root, n));
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        old_receipts::bring(home.path()).unwrap();
        assert_eq!(forwarded(run, &root.join("mutations")).unwrap(), [key]);
        assert_eq!(found(run), 1);
    }

    #[test]
    fn a_move_goes_through_while_receipts_are_written() {
        let home = tempfile::tempdir().unwrap();
        let run = &home.path().join("run");
        let root = run.join("owned-data");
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
            let twice = [found(run), found(run)];
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(twice, [1, 1]);
        });
    }

    /// Run by hand, with `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn a_move_with_seventeen_thousand_old_receipts() {
        let home = tempfile::tempdir().unwrap();
        let run = &home.path().join("run");
        let root = run.join("owned-data");
        for n in 0..17_000 {
            write(&root.join("mutations"), &digest(&["made-up", &n.to_string()]), json!({ "formatVersion": 1, "digest": digest(&["of", &n.to_string()]),
                "answer": { "status": 200, "value": { "text": "x".repeat(400), "isError": false } }, "at": 5 }));
        }
        for n in 0..340 {
            let (session, id) = (format!("ses_other{n}"), format!("msg_{n}"));
            write(&root.join("mutations"), &digest(&["typed-draft", SETUP, &session, &id]), json!({ "formatVersion": 1, "digest": format!("scoped:{}", digest(&[&id])),
                "draftReplayFence": { "setup": SETUP, "session": session, "id": id } }));
        }
        let (key, row) = guarded(true);
        write(&root.join("mutations"), &key, row);
        let packs = |when: &str| {
            let took: Vec<_> = (0..5).map(|_| {
                let began = std::time::Instant::now();
                assert_eq!(found(run), 1);
                began.elapsed()
            }).collect();
            println!("{when}: {took:?}");
        };
        packs("none in the table yet");
        old_receipts::bring(home.path()).unwrap();
        packs("in the table, their files still there");
        old_receipts::start(home.path());
        while root.join("mutations").read_dir().unwrap().count() > 341 { std::thread::sleep(Duration::from_millis(5)); }
        packs("their files gone");
    }
}
