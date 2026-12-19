//! A page lists names but carries only the selected file. Resolve each component
//! from the pinned bots directory, on reads and again under the bot's edit lock.
use super::here::BotHere;
use kuvo_os::files::{EntryKind, PinnedDirectory, parent};
use kuvo_protocol::bot_page;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{self, Read};

const INDEX: &str = "MEMORY.md";
const LIMIT: usize = 1024 * 1024;

fn folder(here: &BotHere) -> io::Result<PinnedDirectory> {
    PinnedDirectory::open(parent(&here.folder)?)?.open_dir(&here.id)
}

fn topic(name: &str) -> bool {
    name.ends_with(".md") && !name.contains(['/', '\\', ':', '\0'])
}

fn read(dir: &PinnedDirectory, name: &str) -> io::Result<String> {
    let mut text = String::new();
    dir.open_file(name)?.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
    if text.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

fn revision(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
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

pub(super) fn section(here: &BotHere, selected: Option<&str>) -> Value {
    let mut section = json!({"id":"memory","title":"Memory","rows":[]});
    let Ok(dir) = folder(here) else {
        bot_page::failed(&mut section, "Couldn’t open the bot’s folder.");
        return section;
    };
    let mut files = Vec::new();
    match dir.open_file(INDEX) {
        Ok(_) => files.push(INDEX.to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => bot_page::failed(&mut section, "Couldn’t read MEMORY.md."),
    }
    match topics(&dir) {
        Ok(topics) => files.extend(topics),
        Err(_) => bot_page::failed(&mut section, "Couldn’t check the memory folder."),
    }
    let chosen = selected.or_else(|| files.first().map(String::as_str));
    let mut rows = Vec::new();
    for file in &files {
        let id = if file == INDEX { "memory" } else { file.as_str() };
        let mut row = json!({"id":id,"kind":"file","title":file,"detail":"","meta":"","action":"select"});
        if chosen == Some(file.as_str()) {
            match location(&dir, file).and_then(|(sub, name)| read(sub.as_ref().unwrap_or(&dir), name)) {
                Ok(text) => {
                    row["meta"] = json!(revision(&text));
                    row["detail"] = Value::String(text);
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
    if selected.is_some_and(|s| !files.iter().any(|f| f == s)) {
        section["note"] = json!("That memory file is no longer available.");
    } else if files.is_empty() && section.get("note").is_none() {
        section["empty"] = json!("Nothing saved in memory yet.");
    }
    section["rows"] = Value::Array(rows);
    section
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file: String,
    revision: String,
    text: String,
}

pub(super) fn save(here: &BotHere, value: Value) -> Result<(), (u16, String)> {
    let invalid = || (400, "Choose a memory file from the list.".to_owned());
    let mut edit: Edit = serde_json::from_value(value).map_err(|_| invalid())?;
    let failed = |_: io::Error| {
        (
            503,
            "Couldn’t save this memory file. Check that it’s still available.".to_owned(),
        )
    };
    let dir = folder(here).map_err(failed)?;
    let (sub, name) = location(&dir, &edit.file).map_err(|_| invalid())?;
    let dir = sub.as_ref().unwrap_or(&dir);
    let current = read(dir, name).map_err(failed)?;
    let conflict = || (409, "This file changed. Copy your edits and reload the file before saving.".to_owned());
    if revision(&current) != edit.revision {
        return Err(conflict());
    }
    // TextField uses LF internally. Keep the file's line endings on Windows too.
    if current.contains("\r\n") && !edit.text.contains('\r') {
        edit.text = edit.text.replace('\n', "\r\n");
    }
    if edit.text.len() > LIMIT {
        return Err((400, "Shorten the memory file to 1 MB or less.".into()));
    }
    // An agent writing this file directly doesn't participate in the bot's edit lock.
    dir.publish_checked(name, edit.text.as_bytes(), true, || {
        if read(dir, name)? != current {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }).map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { conflict() } else { failed(e) })
}
