//! A page lists names but carries only the selected file. Resolve each component
//! from the pinned bots directory, on reads and again under the bot's edit lock.
use super::here::BotHere;
use kuvo_os::files::{EntryKind, PinnedDirectory, parent, permission_bits};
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

#[derive(PartialEq)]
struct MemoryFile {
    text: String,
    permissions: u16,
}

fn read(dir: &PinnedDirectory, name: &str) -> io::Result<MemoryFile> {
    let file = dir.open_file(name)?;
    let permissions = permission_bits(&file.metadata()?);
    let mut text = String::new();
    file.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
    if text.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(MemoryFile { text, permissions })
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
            match location(&dir, file).and_then(|(sub, name)| read(sub.as_ref().unwrap_or(&dir), name)) {
                Ok(MemoryFile { text, .. }) => {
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file: String,
    revision: String,
    text: String,
}

/// Where a note's own words start: past the invisible UTF-8 mark and past the header agents put
/// on top of a note for themselves ("---", `name: value` lines, "---") with the blank lines under
/// it. Lines between two rules that don't read as a header are words, and stay.
fn head(text: &str) -> usize {
    let mark = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut lines = text[mark..].split_inclusive('\n');
    if lines.next().is_none_or(|line| line.trim_end() != "---") {
        return mark;
    }
    let mut end = mark + text[mark..].find('\n').map_or(0, |at| at + 1);
    let mut named = false;
    while let Some(line) = lines.next() {
        end += line.len();
        let words = line.trim_end();
        if words == "---" {
            if !named {
                return mark;
            }
            end += lines.take_while(|line| line.trim().is_empty()).map(str::len).sum::<usize>();
            return end;
        }
        let key = words.split_once(':').is_some_and(|(key, value)| {
            key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                && (value.is_empty() || value.starts_with([' ', '\t']))
        });
        named |= key;
        let under = named && (words.starts_with([' ', '\t']) || words == "-" || words.starts_with("- "));
        if !(key || under || words.is_empty() || words.starts_with('#')) {
            return mark;
        }
    }
    mark
}

/// `edited` under the head `original` has now. An app that still had the whole file sends the
/// head along; any other never saw it, so it can't have meant to take it away.
fn with_head(original: &str, edited: &str) -> String {
    let (head, body) = original.split_at(head(original));
    let sent = edited.strip_prefix(head).or_else(|| edited.strip_prefix(&head.replace("\r\n", "\n")));
    let edited = sent.or_else(|| edited.strip_prefix('\u{feff}')).unwrap_or(edited).to_owned();
    // A note with a header and nothing under it yet has its line endings only there.
    let edited = if !body.contains('\n') && head.contains("\r\n") && !edited.contains('\r') {
        edited.replace('\n', "\r\n")
    } else {
        restore_endings(body, edited)
    };
    let gap = if head.ends_with("---") && !edited.is_empty() { "\n" } else { "" };
    format!("{head}{gap}{edited}")
}

// TextField sends LF. For mixed files, keep the endings of the unchanged
// suffix even when lines were inserted or removed before it.
fn restore_endings(original: &str, edited: String) -> String {
    if !original.contains("\r\n") || edited.contains('\r') {
        return edited;
    }
    let lines = original.split_inclusive('\n');
    if lines.clone().all(|line| !line.ends_with('\n') || line.ends_with("\r\n")) {
        return edited.replace('\n', "\r\n");
    }
    let (mut old_end, mut new_end) = (original.len(), edited.len());
    for (old, new) in lines.rev().zip(edited.split_inclusive('\n').rev()) {
        let same_text = old.strip_suffix("\r\n").zip(new.strip_suffix('\n'));
        if old != new && !same_text.is_some_and(|(a, b)| a == b) {
            break;
        }
        old_end -= old.len();
        new_end -= new.len();
    }
    let mut prior = original[..old_end].split_inclusive('\n');
    let mut result = String::with_capacity(edited.len());
    for line in edited[..new_end].split_inclusive('\n') {
        if let Some(text) = line.strip_suffix('\n')
            && prior.next().is_some_and(|s| s.ends_with("\r\n"))
        {
            result.push_str(text);
            result.push_str("\r\n");
        } else {
            result.push_str(line);
        }
    }
    result.push_str(&original[old_end..]);
    result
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
    if revision(&current.text) != edit.revision {
        return Err(conflict());
    }
    edit.text = with_head(&current.text, &edit.text);
    if edit.text.len() > LIMIT {
        return Err((400, "Shorten the memory file to 1 MB or less.".into()));
    }
    // An agent writing this file directly doesn't participate in the bot's edit lock.
    dir.publish_checked(name, edit.text.as_bytes(), true, Some(current.permissions), || {
        if read(dir, name)? != current {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }).map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { conflict() } else { failed(e) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "---\nname: releases\ndescription: \"When we ship\"\nmetadata:\n  type: project\n---\n\n";

    #[test]
    fn a_header_is_only_what_reads_as_one() {
        for (text, words) in [
            (format!("{HEAD}Ship on Friday.\n"), "Ship on Friday.\n"),
            (format!("\u{feff}{HEAD}Ship"), "Ship"),
            (format!("{HEAD}Ship").replace('\n', "\r\n"), "Ship"),
            ("---\ntags:\n- a\n- b\n# why\n\n---\nShip".into(), "Ship"),
            ("---\nname: x\n---".into(), ""),
            ("\u{feff}Ship".into(), "Ship"),
            // Two rules around words, one never closed, and a line that is no field.
            ("---\nShip on Friday.\n---\nMore".into(), "---\nShip on Friday.\n---\nMore"),
            ("---\n\n---\nMore".into(), "---\n\n---\nMore"),
            ("---\nname: x\nShip".into(), "---\nname: x\nShip"),
            ("---\nname: x\nand then we ship\n---\n".into(), "---\nname: x\nand then we ship\n---\n"),
            ("---\nhttps://example.com\n---\n".into(), "---\nhttps://example.com\n---\n"),
            ("# Notes\n---\nname: x\n---\n".into(), "# Notes\n---\nname: x\n---\n"),
            (String::new(), ""),
        ] {
            assert_eq!(&text[head(&text)..], words, "{text:?}");
        }
    }

    #[test]
    fn a_save_keeps_the_header_it_was_never_shown() {
        let note = format!("{HEAD}Ship on Friday.\n");
        assert_eq!(with_head(&note, "Ship on Monday.\n"), format!("{HEAD}Ship on Monday.\n"));
        // A draft from before the header was left out has it along, and it isn't doubled.
        assert_eq!(with_head(&note, &format!("{HEAD}Ship on Monday.\n")), format!("{HEAD}Ship on Monday.\n"));
        assert_eq!(with_head(&note, ""), HEAD);
        let windows = |text: &str| text.replace('\n', "\r\n");
        assert_eq!(with_head(&windows(&note), "One\nTwo\n"), windows(&format!("{HEAD}One\nTwo\n")));
        assert_eq!(with_head(&windows(&note), &format!("{HEAD}One\n")), windows(&format!("{HEAD}One\n")));
        assert_eq!(with_head(&windows(HEAD), "One\nTwo\n"), windows(&format!("{HEAD}One\nTwo\n")));
        assert_eq!(with_head("---\nname: x\n---", "Ship"), "---\nname: x\n---\nShip");
        assert_eq!(with_head("\u{feff}A\r\n", "\u{feff}edited\n"), "\u{feff}edited\r\n");
        // What's typed that looks like a header is words of the note's own.
        assert_eq!(with_head(&note, "---\nname: y\n---\nShip"), format!("{HEAD}---\nname: y\n---\nShip"));
        assert_eq!(with_head("Ship", "---\nname: y\n---\nShip"), "---\nname: y\n---\nShip");
    }
}
