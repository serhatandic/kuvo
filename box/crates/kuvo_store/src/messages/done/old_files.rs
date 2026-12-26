//! BETA ONLY: goes, with what calls it, before 0.8.0 is out. No release has kept these files.
//!
//! The first betas of 0.8.0 kept what was already done in a file each, thousands of them. They're
//! brought along at the start of each run that finds any, and go once no update is on trial. While
//! the one this Kuvo came with is, each change here is written there too, just before it's saved:
//! the Kuvo it may go back to finds its own files, and what was done meanwhile. (Messages have
//! files of their own: `messages::beta_queue`, `receipts::beta_files`.)

use super::{ANSWERED, CALL, Row, TOOL, find, old_receipts, text};
use crate::{files, messages::Messages, sqlite::Error};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

/// Tool calls: `<key>.receipt.json` (`{digest, answer, at}`) and what one got to (`<key>.json`).
const TOOLS: &str = "run/tool-calls";
/// The wake-up tools' commands, and those typed (`kuvo-wake`), which have no receipt: a claim, and
/// a `result` (`{output, code}`).
const COMMANDS: &str = "run/tool-commands";
/// Other computers' calls, once done.
const RESULTS: &str = "run/work/call-results";
/// Other computers' starts, as they went.
const STARTS: &str = "run/calls";
/// The answers this computer's own calls got.
const ANSWERS: &str = "run/work/call-answers";
const FOLDERS: [&str; 5] = [TOOLS, COMMANDS, RESULTS, STARTS, ANSWERS];
/// The kinds that were in them. No other waits for them.
const KINDS: [&str; 3] = [TOOL, CALL, ANSWERED];

/// Marks, by this run's name, that the files are in: an earlier run's mark says nothing of what
/// the Kuvo before wrote since.
const BROUGHT: &str = "old-files";
pub(super) static RUN: LazyLock<String> = LazyLock::new(|| format!("{}-{}", std::process::id(), crate::now_ms()));
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// How often one that couldn't be read just then is tried again, each time after twice as long: over
/// some eleven hours.
const TRIES: u32 = 12;

pub(super) fn home(db: &Connection) -> Option<PathBuf> {
    // (`run/messages/messages.db`)
    db.path().filter(|path| !path.is_empty()).and_then(|path| Path::new(path).ancestors().nth(3)).map(Path::to_owned)
}

fn any(home: &Path) -> bool {
    FOLDERS.iter().any(|folder| home.join(folder).try_exists().unwrap_or(true))
}

fn brought(db: &Connection) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM done WHERE kind = ?1 AND id = ?2")?
        .query_row([BROUGHT, RUN.as_str()], |_| Ok(())).optional()?.is_some())
}

/// Refuses while files are left to bring along: what isn't known here may be in one of them.
pub(super) fn check(db: &Connection, kind: &str) -> Result<(), Error> {
    if !KINDS.contains(&kind) || brought(db)? || !home(db).is_some_and(|home| any(&home)) {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::WouldBlock, "Kuvo is still bringing along what an earlier version kept.").into())
}

/// Brings the files along on a thread of its own, and deletes them once the update this Kuvo came
/// with is no longer on trial. A run is marked where there are none too: on trial it writes some.
pub fn start(home: &Path) {
    settle(home, Kept { thread: "old-files", bring, again, delete });
}

/// One of the betas' ways to keep what was done in files. What `bring` and `again` give are the IDs
/// of those that couldn't be read just then: they count as done, and are tried again.
pub(super) struct Kept {
    pub thread: &'static str,
    pub bring: fn(&Path) -> io::Result<Vec<String>>,
    pub again: fn(&Path, &[String]) -> io::Result<Vec<String>>,
    pub delete: fn(&Path) -> io::Result<()>,
}

pub(super) fn settle(home: &Path, kept: Kept) {
    let home = home.to_owned();
    let messages = Messages::of(&home);
    let later = |times: u32| std::thread::sleep(LOOK_AGAIN * 2u32.pow(times));
    let work = move || {
        let mut failed = 0;
        let mut left = loop {
            match (kept.bring)(&home) {
                Ok(left) => break left,
                Err(error) => eprintln!("What an earlier Kuvo kept of what it did can't be brought along yet: {error}"),
            }
            later(failed.min(6));
            failed += 1;
        };
        for times in 0..TRIES {
            if left.is_empty() { break; }
            later(times);
            match (kept.again)(&home, &left) {
                Ok(still) => left = still,
                Err(error) => eprintln!("What an earlier Kuvo kept of what it did can't be read again yet: {error}"),
            }
        }
        if !left.is_empty() {
            eprintln!("{} records of what an earlier Kuvo did can't be read. What they were of isn't done again.", left.len());
        }
        let mut failed = 0;
        loop {
            match messages.on_trial().and_then(|trial| if trial { Ok(false) } else { (kept.delete)(&home).map(|()| true) }) {
                Ok(true) => return,
                Ok(false) => later(0),
                Err(error) => {
                    eprintln!("The files of what an earlier Kuvo did can't be deleted yet: {error}");
                    later(failed);
                    failed = (failed + 1).min(TRIES);
                }
            }
        }
    };
    if let Err(error) = std::thread::Builder::new().name(kept.thread.into()).spawn(work) {
        eprintln!("What an earlier Kuvo kept of what it did can't be brought along: {error}");
    }
}

/// Everything in the files is on disk in the database once this answers, or none of it. For a
/// thread that may wait. The IDs of what couldn't be read just then, for `again`.
pub fn bring(home: &Path) -> io::Result<Vec<String>> {
    let messages = Messages::of(home);
    if messages.read_blocking(brought)? {
        return Ok(Vec::new());
    }
    // (Nobody writes them meanwhile: each change here is refused until they're in.)
    let (rows, left) = read(home, None)?;
    messages.change_blocking(move |db| {
        for (kind, id, row) in &rows {
            put(db, kind, id, row)?;
        }
        #[cfg(debug_assertions)]
        crate::test_stop::at("old-files-read");
        db.execute("DELETE FROM done WHERE kind = ?1", [BROUGHT])?;
        db.execute("INSERT INTO done (kind, id, at) VALUES (?1, ?2, ?3)", params![BROUGHT, RUN.as_str(), crate::now_ms()])?;
        Ok(())
    })?;
    #[cfg(debug_assertions)]
    crate::test_stop::at("old-files-in");
    Ok(left)
}

/// Reads those of `left` once more. The ones that still can't be.
pub fn again(home: &Path, left: &[String]) -> io::Result<Vec<String>> {
    let (rows, still) = read(home, Some(left))?;
    let read: Vec<_> = rows.into_iter().filter(|(_, id, _)| !still.contains(id)).collect();
    if !read.is_empty() {
        Messages::of(home).change_blocking(move |db| read.iter().try_for_each(|(kind, id, row)| put(db, kind, id, row)))?;
    }
    Ok(still)
}

fn delete(home: &Path) -> io::Result<()> {
    for folder in FOLDERS {
        let folder = home.join(folder);
        if folder.try_exists()? {
            files::remove_tree_synced(&folder)?;
            #[cfg(debug_assertions)]
            crate::test_stop::at("old-files-going");
        }
    }
    Ok(())
}

/// What's here already stays, unless the Kuvo before got further with it since, or it's what's put
/// for a file that couldn't be read: only that has neither what was asked nor an answer.
pub(super) fn put(db: &Connection, kind: &str, id: &str, row: &Row) -> Result<(), Error> {
    db.prepare_cached(
        "INSERT INTO done (kind, id, digest, progress, answer, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (kind, id) DO UPDATE SET
            digest = coalesce(digest, excluded.digest),
            progress = CASE WHEN excluded.at IS NULL THEN coalesce(excluded.progress, progress) END,
            answer = excluded.answer, at = excluded.at
         WHERE done.at IS NULL OR (done.digest IS NULL AND done.answer IS NULL)",
    )?.execute(params![kind, id, row.digest, row.progress.as_ref().map(text).transpose()?, row.answer.as_ref().map(text).transpose()?, row.at])?;
    Ok(())
}

type Found = (&'static str, String, Row);

/// Some of the files' records, or all.
struct Reads<'a> {
    home: &'a Path,
    only: Option<&'a [String]>,
    /// The IDs of what couldn't be read just then.
    left: BTreeSet<String>,
}

/// A folder's records by their files' names. One that's cut off or can't be read is null: something
/// was begun under its ID, so it's never done again, and it doesn't hold up the others.
fn records(reads: &mut Reads, folder: &str) -> io::Result<HashMap<String, Value>> {
    let folder = reads.home.join(folder);
    let mut found = HashMap::new();
    for name in files::list_checked(&folder)? {
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else { continue };
        let of = id.strip_suffix(".receipt").unwrap_or(id);
        if reads.only.is_some_and(|only| !only.iter().any(|id| id == of)) { continue }
        let value = match files::read(&folder.join(&name)) {
            Ok(None) => continue,
            Ok(Some(bytes)) => serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object),
            Err(error) => {
                eprintln!("A record of something an earlier Kuvo did can't be read: {error}");
                reads.left.insert(of.to_owned());
                None
            }
        };
        found.insert(id.to_owned(), value.unwrap_or_default());
    }
    Ok(found)
}

/// Another computer's call that was begun, and nobody can tell how far it got.
fn begun() -> Row {
    Row { progress: Some(json!({ "begun": true })), ..Row::default() }
}

/// What a command said, as its tool gave it.
fn command_answer(result: &Value) -> Option<Value> {
    let result = result.as_object()?;
    let failed = result.get("code").is_none_or(|code| *code != 0) || result.get("timedOut") == Some(&json!(true));
    let text = match result.get("output").and_then(Value::as_str).unwrap_or_default().trim() {
        "" if failed => "That didn't work.",
        "" => "Done.",
        output => output,
    };
    Some(json!({ "text": text, "isError": failed }))
}

fn key(value: &Value) -> Option<String> {
    Some(URL_SAFE_NO_PAD.encode(serde_json::from_value::<[u8; 32]>(value.clone()).ok()?))
}

/// And the IDs of what couldn't be read just then.
fn read(home: &Path, only: Option<&[String]>) -> io::Result<(Vec<Found>, Vec<String>)> {
    let reads = &mut Reads { home, only, left: BTreeSet::new() };
    let now = crate::now_ms();
    let at = |record: &Value| Some(record["at"].as_i64().unwrap_or(now));
    let mut found: Vec<Found> = Vec::new();

    let mut tools = records(reads, TOOLS)?;
    let receipts: Vec<_> = tools.keys().filter_map(|name| name.strip_suffix(".receipt")).map(str::to_owned).collect();
    for id in receipts {
        let Some(mut receipt) = tools.remove(&format!("{id}.receipt")) else { continue };
        let answer = receipt.get_mut("answer").map(Value::take);
        let progress = tools.remove(&id).filter(|_| answer.is_none());
        // (Where a record of it can't be read, it's over: gone on with, it could be done twice.)
        let lost = receipt.is_null() || progress.as_ref().is_some_and(Value::is_null);
        found.push((TOOL, id, Row {
            digest: receipt["digest"].as_str().map(str::to_owned),
            progress: progress.filter(|_| !lost),
            at: if lost { Some(now) } else { answer.as_ref().and_then(|_| at(&receipt)) },
            answer,
        }));
    }
    for (id, command) in records(reads, COMMANDS)? {
        let answer = command_answer(&command["result"]);
        let row = match found.iter_mut().find(|(_, known, _)| *known == id) {
            Some((.., row)) => row,
            None => {
                found.push((TOOL, id, Row::default()));
                &mut found.last_mut().expect("just added").2
            }
        };
        if row.answer.is_none() && answer.is_some() {
            (row.answer, row.progress, row.at) = (answer, None, Some(now));
        }
    }

    let mut starts = records(reads, STARTS)?;
    for (id, mut result) in records(reads, RESULTS)? {
        let (Some(sender), Some(lead)) = (key(&result["sender"]), result["lead"].as_str()) else {
            // (A start's own record may still say.)
            if !starts.contains_key(&id) { found.push((CALL, id, begun())); }
            continue;
        };
        let digest = Some(format!("{sender} {lead}"));
        let at = at(&result);
        starts.remove(&id);
        let waits = result["acknowledged"] != true && result.get("answer").is_some();
        if let Some(result) = result.as_object_mut() {
            result.remove("acknowledged");
            result.insert("at".into(), json!(at));
        }
        found.push((CALL, id, Row { digest, progress: None, answer: waits.then_some(result), at }));
    }
    for (id, mut start) in starts {
        let who = start["sender"].as_str().zip(start["from"].as_str())
            .and_then(|(sender, lead)| Some((sender, URL_SAFE_NO_PAD.decode(sender).ok().filter(|key| key.len() == 32)?, lead)));
        let Some((sender, key, lead)) = who else {
            found.push((CALL, id, begun()));
            continue;
        };
        let digest = Some(format!("{sender} {lead}"));
        let row = if start["done"].is_object() {
            let at = at(&start);
            let answer = json!({ "at": at, "sender": key, "lead": lead, "tool": "start_session", "session": null, "answer": start["done"].take() });
            Row { digest, progress: None, answer: Some(answer), at }
        } else {
            let making = start["making"].take();
            let progress = making.is_object().then(|| json!({ "making": making, "prompted": start["prompted"] == true }));
            Row { digest, progress, answer: None, at: None }
        };
        found.push((CALL, id, row));
    }

    for (id, answer) in records(reads, ANSWERS)? {
        let digest = key(&answer["key"]).zip(answer["lead"].as_str()).map(|(sender, lead)| format!("{sender} {lead}"));
        found.push((ANSWERED, id, Row { digest, at: at(&answer), ..Row::default() }));
    }
    // (What else was read of it could pass for all there is, and `again` would leave it.)
    for (_, _, row) in found.iter_mut().filter(|(kind, id, _)| *kind == TOOL && reads.left.contains(id)) {
        *row = Row { at: Some(now), ..Row::default() };
    }
    Ok((found, std::mem::take(&mut reads.left).into_iter().collect()))
}

/// Writes what's here of `id` as the Kuvo before kept it, while an update is on trial.
pub(super) fn keep(db: &Connection, kind: &str, id: &str) -> Result<(), Error> {
    let receipt = old_receipts::KINDS.contains(&kind);
    if !receipt && !KINDS.contains(&kind) { return Ok(()) }
    let Some(home) = home(db) else { return Ok(()) };
    if !Messages::of(&home).on_trial()? { return Ok(()) }
    let Some(row) = find(db, kind, id)? else { return Ok(()) };
    if receipt { return old_receipts::keep(&home, id, row) }
    let write = |folder: &str, name: String, record: Value| -> Result<(), Error> {
        let folder = home.join(folder);
        files::create_private_dirs(&folder)?;
        Ok(files::write_secret(&folder.join(format!("{name}.json")), text(&record)?.as_bytes())?)
    };
    let who = row.digest.as_deref().and_then(|digest| {
        let (sender, lead) = digest.split_once(' ')?;
        Some((sender, URL_SAFE_NO_PAD.decode(sender).ok()?, lead))
    });
    match (kind, who) {
        (TOOL, _) => {
            if let Some(progress) = row.progress {
                write(TOOLS, id.to_owned(), progress)?;
            }
            let (mut receipt, mut command) = (json!({ "digest": row.digest }), json!({}));
            if let Some(answer) = row.answer {
                command["result"] = json!({ "output": answer["text"], "code": i32::from(answer["isError"] == true) });
                receipt["answer"] = answer;
                receipt["at"] = json!(row.at);
            }
            write(COMMANDS, id.to_owned(), command)?;
            write(TOOLS, format!("{id}.receipt"), receipt)
        }
        (CALL, _) if row.at.is_some() => {
            // (Without its answer, the other computer has it.)
            let had = files::read(&home.join(RESULTS).join(format!("{id}.json")))?;
            let result = row.answer.or_else(|| {
                let mut had = serde_json::from_slice::<Value>(&had?).ok()?;
                had.as_object_mut()?.remove("answer");
                had["acknowledged"] = json!(true);
                Some(had)
            });
            result.map_or(Ok(()), |result| write(RESULTS, id.to_owned(), result))
        }
        // (Before it has made anything, that Kuvo begins it anew.)
        (CALL, Some((sender, _, lead))) => row.progress.filter(|got| got["making"].is_object()).map_or(Ok(()), |got| write(STARTS, id.to_owned(), json!({
            "id": id, "from": lead, "sender": sender, "computer": "", "name": "", "given": {}, "start": null,
            "made": crate::now_ms(), "at": crate::now_ms(),
            "making": got["making"], "session": got["making"]["session"], "prompted": got["prompted"] == true,
        }))),
        (ANSWERED, Some((_, key, lead))) => {
            write(ANSWERS, id.to_owned(), json!({ "key": key, "lead": lead, "at": row.at.unwrap_or_else(crate::now_ms) }))
        }
        _ => Ok(()),
    }
}
