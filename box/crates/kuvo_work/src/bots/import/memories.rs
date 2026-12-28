//! Imported notes remain editable Markdown. Compare whole entries at preview and add
//! only missing ones to the current file when the update holds the bot's edit lock.
use super::{BotPlan, Content, MEMORY, MEMORY_LINK, atomic};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

pub(super) fn read(folder: &Path) -> Result<String, &'static str> {
    match kuvo_os::files::open_payload_in(&folder.join("memory"), "kuvo-import.md").and_then(io::read_to_string) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(_) => Err("The bot’s imported notes could not be read."),
    }
}

/// Return only the files that have to be placed by the import transaction.
pub(super) fn write(folder: &Path, main: &str, starter: &str, old: &str, new: &str) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    if new != old {
        atomic(&folder.join(MEMORY), new.as_bytes())?;
        paths.push(MEMORY.into());
    }
    if !new.is_empty() {
        let linked = link(main, starter);
        if linked != main {
            atomic(&folder.join("MEMORY.md"), linked.as_bytes())?;
            paths.push("MEMORY.md".into());
        }
    }
    Ok(paths)
}

fn link(text: &str, starter: &str) -> String {
    // Match the whole template, leaving the person's own "Nothing yet." alone.
    let mut result = text.to_owned();
    if text.starts_with(starter)
        && let Some(filled) = starter.strip_suffix(" Nothing yet.\n")
    {
        result.replace_range(filled.len()..starter.len() - 1, "");
    }
    if !result.contains(MEMORY_LINK) {
        result.push_str(MEMORY_LINK);
    }
    result
}

fn indented(text: &str) -> String {
    let mut item = String::new();
    for line in text.trim_matches(['\n', '\r']).lines() {
        if !item.is_empty() {
            item.push('\n');
            if !line.is_empty() {
                item.push_str("  ");
            }
        }
        item.push_str(line);
    }
    item
}

fn ends_section(after: &str) -> bool {
    after.is_empty() || after == "\n" || after.starts_with("\n\n")
}

/// A named file or the full text of long instructions.
/// Look for the entire original text, which may itself contain headings or blank lines.
fn section(file: &str, name: &str, text: &str) -> bool {
    let entry = format!("## {name}\n\n{text}");
    file.match_indices(&entry).any(|(at, _)| {
        let after = &file[at + entry.len()..];
        (at == 0 || file[..at].ends_with('\n')) && ends_section(after)
    })
}

/// One source per bot. Keep the exact slices of its bullets, up to the last
/// continuation line, so nested headings and lists stay part of their memory.
pub(super) struct Notes<'a> {
    header: &'a str,
    file: &'a str,
    heading: String,
    items: BTreeSet<&'a str>,
    legacy: BTreeSet<&'a str>,
    end: Option<usize>,
}

impl<'a> Notes<'a> {
    pub(super) fn new(file: &'a str, bot: &BotPlan) -> Self {
        let (header, file) = file.split_at(kuvo_protocol::bot_memory::head(file));
        let mut notes = Self {
            header,
            file,
            heading: String::new(),
            items: BTreeSet::new(),
            legacy: BTreeSet::new(),
            end: None,
        };
        let Some(source) = bot.items.iter().find_map(|i| match &i.content {
            Content::Note(source, _) => Some(source),
            _ => None,
        }) else {
            return notes;
        };
        notes.heading = format!("## Brought over from {}\n", source.name());
        if let Some((start, _)) = file
            .match_indices(&notes.heading)
            .find(|(at, _)| *at == 0 || file[..*at].ends_with('\n'))
        {
            notes.read_list(start + notes.heading.len());
        }
        // Betas 105 and 106 wrote one section per entry. Match the longest
        // complete source text at each heading before considering the next
        // heading, which might itself be Markdown inside that memory.
        const OLD: &str = "## Memory\n\n";
        let mut through = 0;
        for (at, _) in file.match_indices(OLD) {
            if at < through || (at > 0 && !file[..at].ends_with('\n')) {
                continue;
            }
            let body = &file[at + OLD.len()..];
            if let Some(len) = bot
                .items
                .iter()
                .filter_map(|i| match &i.content {
                    Content::Note(_, text) if body.strip_prefix(text).is_some_and(ends_section) => Some(text.len()),
                    _ => None,
                })
                .max()
            {
                notes.legacy.insert(&body[..len]);
                through = at + OLD.len() + len;
            }
        }
        notes
    }

    fn read_list(&mut self, mut at: usize) {
        let mut item = None;
        self.end = Some(at);
        for line in self.file[at..].split_inclusive('\n') {
            if line != "\n" && !line.starts_with("  ") {
                // A personal paragraph can sit between two imported bullets.
                if let Some(start) = item.take() {
                    self.items.insert(self.file[start..at].trim_end_matches('\n'));
                }
                if line.starts_with("## ") || line.starts_with("# ") {
                    break;
                }
                if line.starts_with("- ") {
                    item = Some(at + 2);
                }
            }
            at += line.len();
            if item.is_some() && line != "\n" {
                self.end = Some(at);
            }
        }
        if let Some(start) = item {
            self.items.insert(self.file[start..at].trim_end_matches('\n'));
        }
    }

    pub(super) fn has(&self, name: &str, content: &Content) -> bool {
        match content {
            Content::Note(_, text) => {
                self.legacy.contains(text.as_str()) || self.items.contains(indented(text).as_str())
            }
            Content::Memory(text) => section(self.file, name, text),
            _ => false,
        }
    }

    pub(super) fn merged(&self, bot: &BotPlan, details: Option<&str>) -> String {
        let mut added = String::new();
        let mut seen = BTreeSet::new();
        let mut sections = String::new();
        for i in bot.missing() {
            match &i.content {
                Content::Note(_, text) if seen.insert(text) && !self.has(&i.name, &i.content) => {
                    added.push_str("- ");
                    added.push_str(&indented(text));
                    added.push('\n');
                }
                Content::Memory(text) if !self.has(&i.name, &i.content) => {
                    sections.push_str(&format!("## {}\n\n{text}\n\n", i.name))
                }
                _ => {}
            }
        }
        if let Some(details) = details
            && !section(self.file, "Full imported instructions", details)
        {
            sections.push_str(&format!("## Full imported instructions\n\n{details}"));
        }
        let mut merged = self.file.to_owned();
        if !added.is_empty() {
            if let Some(at) = self.end {
                if !merged[..at].ends_with('\n') {
                    added.insert(0, '\n');
                }
                merged.insert_str(at, &added);
            } else {
                if !merged.is_empty() {
                    added.push('\n');
                }
                merged.insert_str(0, &format!("{}\n{added}", self.heading));
            }
        }
        if !sections.is_empty() {
            if !merged.is_empty() && !merged.ends_with("\n\n") {
                if !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push('\n');
            }
            merged.push_str(&sections);
        }
        merged.insert_str(0, self.header);
        merged
    }
}
