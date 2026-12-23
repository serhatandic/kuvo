//! A bot's notes in its folder: `MEMORY.md` and `memory/*.md`. Resolve each component from the
//! pinned bots directory, on reads and again under the bot's edit lock.
use super::here::BotHere;
use kuvo_os::files::{EntryKind, PinnedDirectory, parent, permission_bits};
pub(super) use kuvo_protocol::bot_memory::Texts;
use kuvo_protocol::{bot_memory::{Edit, INDEX, Notes, Now, Outcome, head}, bot_page};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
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

/// `PUT kuvo/bots/<id>/memory`: the note as it is now, or, where it changed meanwhile in a way
/// that can't be put together, both versions.
pub(super) fn save(here: &BotHere, value: Value) -> Result<Value, (u16, Value)> {
    write(here, value).map_err(|refused| match refused {
        Refused::Said(status, words) => (status, json!({ "message": words })),
        Refused::Changed(changed) => (409, changed),
    })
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
        let published = match &current {
            None => dir.publish_checked(name, text.as_bytes(), false, None, || Ok(())),
            Some(current) => dir.publish_checked(name, text.as_bytes(), true, Some(current.permissions), || {
                let now = read(dir, name)?;
                if now.now.text != current.now.text || now.permissions != current.permissions {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                Ok(())
            }),
        };
        match published {
            Ok(()) => return saved(merged),
            Err(e) if matches!(e.kind(), io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound) => {}
            Err(e) => return Err(failed(e)),
        }
    }
    Err(Refused::Said(409, CHANGED))
}
