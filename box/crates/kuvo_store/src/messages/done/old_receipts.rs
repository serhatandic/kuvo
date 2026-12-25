//! BETA ONLY: goes, with what calls it, before 0.8.0 is out. No release has kept these files.
//!
//! What a Vault tool's call or a change named by its operation came to was a file each too, among the decisions forwarded
//! between computers (`run/owned-data/mutations`), which stay there. The answered ones come along,
//! a thousand at a time, and their files go once no update is on trial. Nothing waits for them:
//! until all are in, one that's asked for is looked up in its own file.

use super::{OWNER, Row, VAULT, old_files::{LOOK_AGAIN, RUN, home, put}, text};
use crate::{files, locks::OwnedLock, messages::Messages, sqlite::Error};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{io, path::{Path, PathBuf}, time::Duration};

const FOLDER: &str = "run/owned-data/mutations";
/// Held by a move while it reads the folder.
const LOCK: &str = "run/owned-data/.mutations.lock";
/// What a move knew them by.
const INDEX: &str = "run/owned-data/receipt-index-v1";
const BATCH: usize = 1000;
const BROUGHT: &str = "old-receipts";
/// Whose they were. No ID is in both: it's a digest that says which.
pub(super) const KINDS: [&str; 2] = [OWNER, VAULT];

/// Which kind a file is, told by its answer: only a tool's has a text. One without could be either,
/// so it's begun as both.
fn kinds(row: &Row) -> &'static [&'static str] {
    let Some(answer) = &row.answer else { return &KINDS };
    let value = &answer["value"];
    let vault = value.as_object().is_some_and(|fields| fields.len() == 2) && value["text"].is_string() && value["isError"].is_boolean();
    if vault { &[VAULT] } else { &[OWNER] }
}

fn path(home: &Path, id: &str) -> PathBuf {
    home.join(FOLDER).join(format!("{id}.json"))
}

fn brought(db: &Connection) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM done WHERE kind = ?1 AND id = ?2")?
        .query_row([BROUGHT, RUN.as_str()], |_| Ok(())).optional()?.is_some())
}

/// The file's record. None: there's none, or it's another kind's.
fn read(home: &Path, id: &str) -> io::Result<Option<Row>> {
    let Some(bytes) = files::read(&path(home, id))? else { return Ok(None) };
    let unreadable = || io::Error::new(io::ErrorKind::InvalidData, "Kuvo's record of something it already did can't be read.");
    let mut record = serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object).ok_or_else(unreadable)?;
    let fields = record.as_object_mut().expect("just checked");
    if fields.keys().any(|field| !matches!(field.as_str(), "formatVersion" | "digest" | "answer" | "at")) {
        return Ok(None);
    }
    if fields.get("formatVersion").and_then(Value::as_u64).unwrap_or_default() > 1 {
        return Err(unreadable());
    }
    let digest = fields.get("digest").and_then(Value::as_str).map(str::to_owned).ok_or_else(unreadable)?;
    // (A message's, before those were told apart.)
    if digest.starts_with("scoped:") {
        return Ok(None);
    }
    let at = fields.get("at").and_then(Value::as_i64);
    let answer = fields.remove("answer");
    Ok(Some(Row { digest: Some(digest), progress: None, at: answer.as_ref().map(|_| at.unwrap_or_else(crate::now_ms)), answer }))
}

/// Takes in `id`'s own file where it may not have been yet.
pub(super) fn take(db: &Connection, kind: &str, id: &str) -> Result<(), Error> {
    if brought(db)? {
        return Ok(());
    }
    let Some(home) = home(db) else { return Ok(()) };
    match read(&home, id)? {
        Some(row) => put(db, kind, id, &row),
        None => Ok(()),
    }
}

/// Writes what's here of `id` as the Kuvo before kept it, while an update is on trial.
pub(super) fn keep(home: &Path, id: &str, row: Row) -> Result<(), Error> {
    let mut record = json!({ "formatVersion": 1, "digest": row.digest });
    if let Some(answer) = row.answer {
        record["answer"] = answer;
        record["at"] = json!(row.at);
    }
    files::create_private_dirs(&home.join(FOLDER))?;
    Ok(files::write_secret(&path(home, id), text(&record)?.as_bytes())?)
}

/// Brings them along on a thread of its own, and deletes their files once the update this
/// Kuvo came with is no longer on trial.
pub fn start(home: &Path) {
    let home = home.to_owned();
    let messages = Messages::of(&home);
    let work = move || loop {
        let done = bring(&home).and_then(|()| if messages.on_trial()? { Ok(false) } else { delete(&home).map(|()| true) });
        match done {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => eprintln!("The receipts an earlier Kuvo kept can't be brought along yet: {error}"),
        }
        std::thread::sleep(LOOK_AGAIN);
    };
    if let Err(error) = std::thread::Builder::new().name("old-receipts".into()).spawn(work) {
        eprintln!("The receipts an earlier Kuvo kept can't be brought along: {error}");
    }
}

/// In the table's order: a thousand at a time then go to one place in it, not all over it.
fn ids(home: &Path) -> io::Result<Vec<String>> {
    let names = files::list_checked(&home.join(FOLDER))?;
    let mut ids: Vec<_> = names.iter().filter_map(|name| name.to_str()?.strip_suffix(".json").map(str::to_owned)).collect();
    ids.sort_unstable();
    Ok(ids)
}

/// For a thread that may wait.
pub fn bring(home: &Path) -> io::Result<()> {
    let messages = Messages::of(home);
    if messages.read_blocking(brought)? {
        return Ok(());
    }
    for some in ids(home)?.chunks(BATCH) {
        let mut rows = Vec::new();
        for id in some {
            match read(home, id) {
                Ok(row) => rows.extend(row.map(|row| (id.clone(), row))),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    eprintln!("A receipt an earlier Kuvo kept can't be read ({id}): {error}");
                    // (Its file stays, and it's never done again.)
                    rows.push((id.clone(), Row { at: Some(crate::now_ms()), ..Row::default() }));
                }
                // (Its content isn't known to be bad: all of these are tried again.)
                Err(error) => return Err(error),
            }
        }
        messages.change_blocking(move |db| rows.iter().try_for_each(|(id, row)| kinds(row).iter().try_for_each(|kind| put(db, kind, id, row))))?;
        #[cfg(debug_assertions)]
        crate::test_stop::at("old-receipts-in");
    }
    messages.change_blocking(|db| {
        db.execute("DELETE FROM done WHERE kind = ?1", [BROUGHT])?;
        db.execute("INSERT INTO done (kind, id, at) VALUES (?1, ?2, ?3)", params![BROUGHT, RUN.as_str(), crate::now_ms()])?;
        Ok(())
    })
}

/// Those that are answered. One begun and never answered stays: it may be a message's, which is
/// looked up here.
fn delete(home: &Path) -> io::Result<()> {
    let messages = Messages::of(home);
    for some in ids(home)?.chunks(BATCH) {
        let some: Vec<_> = some.iter().filter(|id| matches!(read(home, id), Ok(Some(Row { answer: Some(_), .. })))).cloned().collect();
        if some.is_empty() {
            continue;
        }
        let known = messages.read_blocking(move |db| Ok(some.into_iter().map(|id| Ok((in_table(db, &id)?, id))).collect::<Result<Vec<_>, Error>>()?))?;
        let _lock = OwnedLock::acquire(&home.join(LOCK), Duration::from_secs(3))?;
        for (_, id) in known.iter().filter(|(known, _)| *known) {
            match std::fs::remove_file(path(home, id)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        #[cfg(debug_assertions)]
        crate::test_stop::at("old-receipts-going");
    }
    files::remove_tree_synced(&home.join(INDEX))
}

/// Whether `id` is an answered receipt of the table's: a file of that name is only what's left of it.
pub fn in_table(db: &Connection, id: &str) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM done WHERE kind IN (?1, ?2) AND id = ?3 AND at IS NOT NULL AND digest IS NOT NULL")?
        .query_row([OWNER, VAULT, id], |_| Ok(())).optional()?.is_some())
}
