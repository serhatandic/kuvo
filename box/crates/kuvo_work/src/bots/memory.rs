//! A bot's notes in its folder: `MEMORY.md` and `memory/*.md`. Resolve each component from the
//! pinned bots directory, on reads and again under the bot's edit lock.
use super::here::BotHere;
use kuvo_os::files::{EntryKind, PinnedDirectory, parent, permission_bits};
pub(super) use kuvo_protocol::bot_memory::Texts;
use kuvo_protocol::{bot_memory::{Edit, INDEX, Named, Notes, Now, Outcome, Removal, head, with, without}, bot_page};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const LIMIT: usize = 1024 * 1024;
const CHANGED: &str = "This file changed. Copy your edits and reload the file before saving.";

fn folder(here: &BotHere) -> io::Result<PinnedDirectory> {
    PinnedDirectory::open(parent(&here.folder)?)?.open_dir(&here.id)
}

fn topic(name: &str) -> bool {
    name.ends_with(".md") && !name.contains(['/', '\\', ':', '\0'])
}

struct MemoryFile {
    now: Now,
    permissions: u16,
}

fn read(dir: &PinnedDirectory, name: &str) -> io::Result<MemoryFile> {
    let file = dir.open_file(name)?;
    let info = file.metadata()?;
    let changed = info.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map(|at| at.as_millis() as f64);
    let mut text = String::new();
    file.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
    if text.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(MemoryFile { now: Now { text, changed }, permissions: permission_bits(&info) })
}

/// (Short: each note's goes over the relay with it.)
const REVISION: usize = 16;

fn revision(text: &str) -> String {
    let mut digest = hex::encode(Sha256::digest(text.as_bytes()));
    digest.truncate(REVISION);
    digest
}

fn topics(dir: &PinnedDirectory) -> io::Result<Vec<String>> {
    let topics = match dir.open_dir("memory") {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for (name, kind) in topics.entries()? {
        if kind == EntryKind::File
            && let Some(name) = name.to_str().filter(|s| topic(s))
        {
            files.push(format!("memory/{name}"));
        }
    }
    files.sort();
    Ok(files)
}

fn location<'a>(dir: &'a PinnedDirectory, file: &'a str) -> io::Result<(Option<PinnedDirectory>, &'a str)> {
    if file == INDEX {
        return Ok((None, INDEX));
    }
    let name = file
        .strip_prefix("memory/")
        .filter(|s| topic(s))
        .ok_or(io::ErrorKind::InvalidInput)?;
    Ok((Some(dir.open_dir("memory")?), name))
}

fn read_file(dir: &PinnedDirectory, file: &str) -> io::Result<MemoryFile> {
    let (sub, name) = location(dir, file)?;
    read(sub.as_ref().unwrap_or(dir), name)
}

/// The files, and what couldn't be looked at of them.
fn files(dir: &PinnedDirectory) -> (Vec<String>, Option<&'static str>) {
    let mut files = Vec::new();
    let mut failed = None;
    match dir.open_file(INDEX) {
        Ok(_) => files.push(INDEX.to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => failed = Some("Couldn’t read MEMORY.md."),
    }
    match topics(dir) {
        Ok(topics) => files.extend(topics),
        Err(_) => failed = Some("Couldn’t check the memory folder."),
    }
    (files, failed)
}

// COMPAT(2027-06-22): an app from before `bots.memory` reads and saves one file at a time through
// the bot's page. Goes once every supported app reads the notes on their own.
pub(super) fn section(here: &BotHere, selected: Option<&str>) -> Value {
    let mut section = json!({"id":"memory","title":"Memory","rows":[]});
    let Ok(dir) = folder(here) else {
        bot_page::failed(&mut section, "Couldn’t open the bot’s folder.");
        return section;
    };
    let (files, failed) = files(&dir);
    if let Some(words) = failed {
        bot_page::failed(&mut section, words);
    }
    let chosen = selected
        .filter(|&requested| files.iter().any(|file| file == requested))
        .or_else(|| files.first().map(String::as_str));
    let mut rows = Vec::new();
    for file in &files {
        let id = if file == INDEX { "memory" } else { file.as_str() };
        let mut row = json!({"id":id,"kind":"file","title":file,"detail":"","meta":"","action":"select"});
        // (Its name in words, over the file's: `title` stays the file, which saves name it by.)
        if file == INDEX {
            row["label"] = json!("Main notes");
        }
        if chosen == Some(file.as_str()) {
            match read_file(&dir, file) {
                Ok(MemoryFile { now: Now { text, .. }, .. }) => {
                    row["meta"] = json!(revision(&text));
                    row["detail"] = json!(text[head(&text)..]);
                    row["action"] = json!("edit");
                }
                Err(_) => {
                    bot_page::failed(&mut section, &format!(
                        "Couldn’t read {file}. Check that it’s a text file no larger than 1 MB."
                    ))
                }
            }
        }
        rows.push(row);
    }
    if files.is_empty() && section.get("note").is_none() {
        section["empty"] = json!("Nothing saved in memory yet.");
    }
    section["rows"] = Value::Array(rows);
    section
}

fn notes_of(here: &BotHere) -> Notes<'_> {
    Notes { bot: here.name(), read_each_time: kuvo_agents::bot_memory::LIMIT, revision }
}

/// `GET kuvo/bots/<id>/memory`: each note's row, unless they're all as they were (`known`), and
/// the texts asked for.
pub(super) fn list(here: &BotHere, known: Option<&str>, asked: &Texts) -> io::Result<Value> {
    let dir = folder(here)?;
    let (files, failed) = files(&dir);
    let files: Vec<_> = files.into_iter().map(|file| { let read = read_file(&dir, &file).ok(); (file, read.map(|read| read.now)) }).collect();
    let mut answer = notes_of(here).list(&files, failed, known, asked);
    if answer.get("notes").is_some() {
        answer["folder"] = json!(here.folder);
    }
    Ok(answer)
}

enum Refused {
    Said(u16, &'static str),
    /// The bot changed or removed it meanwhile: both versions.
    Changed(Value),
}

impl Refused {
    fn answer(self) -> (u16, Value) {
        match self {
            Refused::Said(status, words) => (status, json!({ "message": words })),
            Refused::Changed(changed) => (409, changed),
        }
    }
}

/// `PUT kuvo/bots/<id>/memory`: the note as it is now, or, where it changed meanwhile in a way
/// that can't be put together, both versions.
pub(super) fn save(here: &BotHere, value: Value) -> Result<Value, (u16, Value)> {
    write(here, value).map_err(Refused::answer)
}

/// The same through `PATCH kuvo/bots/<id>`, for an app from before `bots.memory`.
pub(super) fn save_file(here: &BotHere, mut value: Value) -> Result<(), (u16, String)> {
    // (It may have read the file before this box's update, when a revision was the whole digest.)
    if let Some(short) = value["revision"].as_str().and_then(|whole| whole.get(..REVISION)) {
        value["revision"] = json!(short);
    }
    write(here, value).map(|_| ()).map_err(|refused| match refused {
        Refused::Said(status, words) => (status, words.to_owned()),
        Refused::Changed(_) => (409, CHANGED.to_owned()),
    })
}

/// Writes a file whole over what was read of it (none: it wasn't there); refused where it's
/// something else by now.
fn replace_checked(dir: &PinnedDirectory, name: &str, text: &str, current: Option<&MemoryFile>) -> io::Result<()> {
    let _change = kuvo_store::attachment_changes::may_reference(text.as_bytes()).then(kuvo_store::attachment_changes::begin);
    let Some(current) = current else { return dir.publish_checked(name, text.as_bytes(), false, None, || Ok(())) };
    dir.publish_checked(name, text.as_bytes(), true, Some(current.permissions), || {
        let now = read(dir, name)?;
        if now.now.text != current.now.text || now.permissions != current.permissions {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    })
}

fn write(here: &BotHere, value: Value) -> Result<Value, Refused> {
    const INVALID: Refused = Refused::Said(400, "Choose a memory file from the list.");
    let edit: Edit = serde_json::from_value(value).map_err(|_| INVALID)?;
    let failed = |_: io::Error| Refused::Said(503, "Couldn’t save this memory file. Check that it’s still available.");
    let notes = notes_of(here);
    let root = folder(here).map_err(failed)?;
    let (sub, name) = match location(&root, &edit.file) {
        Ok(at) => at,
        // (The folder went with its last note.)
        Err(e) if e.kind() == io::ErrorKind::NotFound && !edit.revision.is_empty() => return Err(Refused::Changed(notes.gone())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(failed(e)),
        Err(_) => return Err(INVALID),
    };
    let dir = sub.as_ref().unwrap_or(&root);
    let index = || read(&root, INDEX).ok().map(|read| read.now.text);
    let saved = |merged| Ok(notes.saved(&edit.file, &read(dir, name).map_err(failed)?.now, index().as_deref(), merged));
    // An agent writing this file directly doesn't participate in the bot's edit lock: what it
    // wrote as this was being saved is read and compared again.
    for _ in 0..4 {
        let current = match read(dir, name) {
            Ok(current) => Some(current),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(failed(e)),
        };
        let (text, merged) = match notes.change(&edit, current.as_ref().map(|read| &read.now), index().as_deref()) {
            Outcome::Ask(changed) => return Err(Refused::Changed(changed)),
            Outcome::Write { text, merged } => (text, merged),
            Outcome::Create(text) => (text, false),
        };
        if text.len() > LIMIT {
            return Err(Refused::Said(400, "Shorten the memory file to 1 MB or less."));
        }
        match replace_checked(dir, name, &text, current.as_ref()) {
            Ok(()) => return saved(merged),
            Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound) => {}
            Err(e) => return Err(failed(e)),
        }
    }
    Err(Refused::Said(409, CHANGED))
}

// MARK: Removing

/// A removed note in the trash: `trash/notes/<id>/`, its file under its own name and what it takes
/// to put it back in `removed.json`.
#[derive(Serialize, Deserialize)]
struct Removed {
    kuvo: u32,
    bot: String,
    file: String,
    /// When (ms).
    at: i64,
    /// Its items in the main notes.
    named: Vec<Named>,
}

const RECORD: &str = "removed.json";
/// How long a removed note stays in the trash, at least.
const KEPT: i64 = 30 * 24 * 60 * 60 * 1000;

fn trash(home: &Path) -> PathBuf {
    home.join("trash").join("notes")
}

fn trashed(home: &Path, id: &str) -> Option<PathBuf> {
    let named = (8..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    named.then(|| trash(home).join(id))
}

fn removed(folder: &Path) -> Option<Removed> {
    kuvo_store::files::read_json::<Removed>(&folder.join(RECORD)).ok().flatten().filter(|removed| removed.kuvo == 1)
}

fn keep_record(folder: &Path, removed: &Removed) -> io::Result<()> {
    kuvo_store::files::write_atomic(&folder.join(RECORD), &serde_json::to_vec(removed).map_err(io::Error::other)?)
}

/// Those removed long ago go for good. (One that can't be read stays.)
fn sweep(home: &Path, now: i64) {
    for id in kuvo_store::files::list_of(&trash(home)) {
        let folder = trash(home).join(id);
        if removed(&folder).is_some_and(|removed| now - removed.at > KEPT) {
            let _ = kuvo_store::files::remove_tree_synced(&folder);
        }
    }
}

/// `DELETE kuvo/bots/<id>/memory`: the note's file goes to this computer's trash, and the items
/// about it leave the main notes. Nothing is written before it's kept there.
pub(super) fn remove(here: &BotHere, home: &Path, value: Value) -> Result<Value, (u16, Value)> {
    const INVALID: Refused = Refused::Said(400, "Choose a memory file from the list.");
    let failed = |_: io::Error| Refused::Said(503, "Couldn’t remove this note. It’s still there.");
    let remove = || {
        let asked: Removal = serde_json::from_value(value).map_err(|_| INVALID)?;
        let kept = trashed(home, &asked.id).ok_or(INVALID)?;
        if asked.file == INDEX {
            return Err(Refused::Said(400, "A bot always has its main notes. Edit them instead."));
        }
        let root = folder(here).map_err(failed)?;
        // Asked again, its answer lost: it goes on from where it was.
        if let Some(removed) = removed(&kept).filter(|removed| removed.bot == here.id && removed.file == asked.file)
            && kept.join(name_of(&removed.file)).exists()
        {
            unname(&root, &kept, removed);
            return Ok(json!({}));
        }
        let gone = || Ok(json!({ "gone": true }));
        let (sub, name) = match location(&root, &asked.file) {
            Ok((Some(sub), name)) => (sub, name),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return gone(),
            _ => return Err(INVALID),
        };
        let changed = |now: &Now| {
            let index = read(&root, INDEX).ok().map(|read| read.now.text);
            let mut answer = notes_of(here).saved(&asked.file, now, index.as_deref(), false);
            answer["message"] = json!(format!("{} just changed this note, so it’s still here.", here.name()));
            Refused::Changed(answer)
        };
        match read(&sub, name) {
            Ok(MemoryFile { now, .. }) if revision(&now.text) != asked.revision => return Err(changed(&now)),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return gone(),
            Err(e) => return Err(failed(e)),
        }
        let now = kuvo_store::now_ms();
        sweep(home, now);
        kuvo_store::files::create_private_dirs(&kept).and_then(|()| kuvo_store::files::sync_folder_through(&kept, home)).map_err(failed)?;
        let removed = Removed { kuvo: 1, bot: here.id.clone(), file: asked.file.clone(), at: now, named: Vec::new() };
        keep_record(&kept, &removed).map_err(failed)?;
        let _change = kuvo_store::attachment_changes::begin();
        let (there, in_trash) = (here.folder.join("memory").join(name), kept.join(name));
        sub.check().and_then(|()| kuvo_store::files::replace_synced(&there, &in_trash)).map_err(failed)?;
        // What the bot wrote between the two is in the trash with it: back it goes.
        if let Ok(MemoryFile { now, .. }) = PinnedDirectory::open(&kept).and_then(|kept| read(&kept, name))
            && revision(&now.text) != asked.revision
            && kuvo_os::files::place_exclusive(&in_trash, &there).is_ok()
        {
            return Err(changed(&now));
        }
        unname(&root, &kept, removed);
        Ok(json!({}))
    };
    remove().map_err(Refused::answer)
}

fn name_of(file: &str) -> &str {
    file.trim_start_matches("memory/")
}

/// Takes the items about a removed note out of the main notes, once they're kept with it. Where
/// they can't be written, they still name it: the note is removed all the same.
fn unname(root: &PinnedDirectory, kept: &Path, mut removed: Removed) {
    let file = removed.file.clone();
    let _ = rewrite_index(root, |index| {
        let Some(index) = index else { return Ok(None) };
        let (left, named) = without(index, &file);
        if named.is_empty() {
            return Ok(None);
        }
        removed.named = named;
        keep_record(kept, &removed)?;
        Ok(Some(left))
    });
}

/// Writes the main notes as `change` makes them of what they are now (none: no change), again
/// where an agent wrote them meanwhile.
fn rewrite_index(root: &PinnedDirectory, mut change: impl FnMut(Option<&str>) -> io::Result<Option<String>>) -> io::Result<()> {
    for _ in 0..4 {
        let current = match read(root, INDEX) {
            Ok(current) => Some(current),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let Some(text) = change(current.as_ref().map(|read| read.now.text.as_str()))? else { return Ok(()) };
        match replace_checked(root, INDEX, &text, current.as_ref()) {
            Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound) => {}
            written => return written,
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// `POST kuvo/bots/<id>/memory/restore`: a removed note back where it was, with its items in the
/// main notes.
pub(super) fn restore(here: &BotHere, home: &Path, id: &str) -> Result<Value, (u16, Value)> {
    const GONE: Refused = Refused::Said(404, "This note isn’t in the trash any more.");
    let failed = |_: io::Error| Refused::Said(503, "Couldn’t put this note back. It’s still in the trash, so you can try again.");
    let restore = || {
        let kept = trashed(home, id).ok_or(GONE)?;
        let removed = removed(&kept).filter(|removed| removed.bot == here.id).ok_or(GONE)?;
        let name = name_of(&removed.file);
        let root = folder(here).map_err(failed)?;
        let there = here.folder.join("memory");
        root.check().and_then(|()| match std::fs::create_dir(&there) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
            _ => Ok(()),
        }).map_err(failed)?;
        let dir = root.open_dir("memory").map_err(failed)?;
        let _change = kuvo_store::attachment_changes::begin();
        let in_trash = kept.join(name);
        if in_trash.exists() {
            match dir.check().and_then(|()| kuvo_os::files::place_exclusive(&in_trash, &there.join(name))) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(Refused::Said(409, "The bot wrote this note again meanwhile, so the one you removed stays in the trash."));
                }
                placed => placed.and_then(|()| kuvo_store::files::sync_folder_through(&there, home)).map_err(failed)?,
            }
        }
        let now = match read(&dir, name) {
            Ok(read) => read.now,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(GONE),
            Err(e) => return Err(failed(e)),
        };
        rewrite_index(&root, |index| {
            let text = index.unwrap_or_default().to_owned();
            let back = removed.named.iter().rev().fold(text.clone(), |text, named| with(&text, named).unwrap_or(text));
            Ok((back != text).then_some(back))
        }).map_err(failed)?;
        let index = read(&root, INDEX).ok().map(|read| read.now.text);
        Ok(notes_of(here).saved(&removed.file, &now, index.as_deref(), false))
    };
    restore().map_err(Refused::answer)
}
