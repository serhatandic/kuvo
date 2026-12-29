//! A bot that lives here: its folder, its description (`bot.json`, as the Mac's app wrote it or as
//! it's changed here), its conversation, and whether that runs with the coding agents.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Map, Value};

use crate::wakes::folder::text;

/// The version of `bot.json` this reads (the app's `Bot.Descriptor`).
pub const DESCRIPTION: u64 = 1;

/// An early restore test could put its lone note in the caller's bots folder.
/// Move that exact folder to Kuvo's trash before unfinished bots are listed.
/// The move is also the receipt. Never overwrite it or delete a conversation.
pub(super) fn retire_backup_fixture(home: &Path) -> io::Result<()> {
    use kuvo_os::files::{EntryKind, PinnedDirectory, place_exclusive};
    use std::io::Read;

    const ID: &str = "bot_fixture";
    fn is_fixture(parent: &PinnedDirectory) -> io::Result<bool> {
        const NOTE: &[u8] = b"Notes kept by the bot.";
        let folder = parent.open_dir(ID)?;
        if folder.entries()? != [("notes.md".into(), EntryKind::File)] {
            return Ok(false);
        }
        let mut bytes = Vec::new();
        folder.open_entry("notes.md")?
            .take(NOTE.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        folder.check()?;
        Ok(bytes == NOTE)
    }

    let bots = home.join("bots");
    let source = bots.join(ID);
    if !source.try_exists()? {
        return Ok(());
    }
    let parent = PinnedDirectory::open(&bots)?;
    // Check the spelling on case-insensitive file systems too.
    if !parent.entries()?.contains(&(ID.into(), EntryKind::Directory)) || !is_fixture(&parent)? {
        return Ok(());
    }
    let trash = home.join("trash");
    kuvo_store::files::create_private_dirs(&trash)?;
    let trash_root = PinnedDirectory::open(&trash)?;
    let batch = trash.join("backup-test");
    kuvo_store::files::create_private_dirs(&batch)?;
    let retired = trash_root.open_dir("backup-test")?;
    let destination = batch.join(ID);
    parent.check()?;
    place_exclusive(&source, &destination)?;
    // A writer could have added something between inspection and the rename.
    if !matches!(is_fixture(&retired), Ok(true)) {
        parent.check()?;
        retired.check()?;
        place_exclusive(&destination, &source)?;
    }
    Ok(())
}

/// A bot's id, as its folder is named.
pub fn bot_id(id: &str) -> bool {
    id.strip_prefix("bot_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

#[derive(Clone, Debug)]
pub struct BotHere {
    pub id: String,
    pub folder: PathBuf,
    /// Its description whole: what this reads of it, and the rest as it's kept.
    pub described: Map<String, Value>,
    pub session: String,
    pub agents: bool,
    /// A folder its making left without a description (`bot.json`): there only to be deleted.
    pub unfinished: bool,
}

impl BotHere {
    /// How it looks, with what it's made of and its paint.
    pub fn look(&self) -> Option<Value> {
        kuvo_peers::directory::Look::kept(self.described.get("look"), self.described.get("material"), self.described.get("paint"))
    }

    /// The plain look for a bot that never got its own.
    pub(super) fn listed_look(&self) -> Value {
        self.look().unwrap_or_else(|| serde_json::json!({"color":"graphite", "shape":"round", "face":"calm"}))
    }

    /// The bot `id` in `bots`, as its folder has it now; none without a description or a
    /// conversation.
    pub fn read(bots: &Path, id: &str) -> Option<Self> {
        if !bot_id(id) {
            return None;
        }
        let folder = bots.join(id);
        let described: Map<String, Value> =
            serde_json::from_str(&kuvo_store::files::text_of(&folder.join("bot.json"))?).ok()?;
        let session = text(&folder.join("session")).trim().to_owned();
        if described.get("kuvo").and_then(Value::as_u64) != Some(DESCRIPTION)
            || described.get("id").and_then(Value::as_str) != Some(id)
            || !described.get("name").is_some_and(Value::is_string)
            || session.is_empty()
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            agents: text(&folder.join("via")).trim() == "bridge",
            folder,
            described,
            session,
            unfinished: false,
        })
    }

    /// The bot `id` as `read` has it, or else a folder of one whose making never finished: no
    /// description at all (one a newer Kuvo wrote isn't this), and not one being made now. Its
    /// conversation is the one its folder names, if it names one.
    pub(crate) fn read_any(bots: &Path, id: &str) -> Option<Self> {
        if let Some(here) = Self::read(bots, id) {
            return Some(here);
        }
        let folder = bots.join(id);
        if !bot_id(id)
            || !folder.is_dir()
            || folder.join("bot.json").exists()
            || super::make::being_made(&folder)
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            agents: text(&folder.join("via")).trim() == "bridge",
            session: text(&folder.join("session")).trim().to_owned(),
            folder,
            described: Map::new(),
            unfinished: true,
        })
    }

    /// Read only the bot's own file. Pin the directory while opening its child so
    /// a link substituted after canonicalization can't redirect the read.
    pub(super) fn memory(&self, limit: u64) -> io::Result<String> {
        use std::io::Read;
        let bots = kuvo_os::files::parent(&self.folder)?;
        let root = kuvo_os::files::parent(bots)?.canonicalize()?
            .join(bots.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        let folder = self.folder.canonicalize()?;
        if folder != root.join(&self.id) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let file = kuvo_os::files::open_payload_in(&folder, "MEMORY.md")?;
        let mut memory = String::new();
        file.take(limit.saturating_add(1)).read_to_string(&mut memory)?;
        if memory.len() as u64 > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(memory)
    }

    pub fn name(&self) -> &str {
        self.described
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// Its name as a list shows it: an unfinished one's by the name its memory was begun with
    /// ("# Scout's memory"), else its id.
    pub(crate) fn listed_name(&self) -> String {
        match self.described.get("name").and_then(Value::as_str) {
            Some(name) => name.to_owned(),
            None => self.memory(u64::MAX).unwrap_or_default()
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("# "))
                .and_then(|line| line.strip_suffix("’s memory").or_else(|| line.strip_suffix("'s memory")))
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(&self.id)
                .to_owned(),
        }
    }

    pub fn field(&self, name: &str) -> Option<&str> {
        self.described.get(name).and_then(Value::as_str)
    }

    /// On its way to another computer: nothing reaches it or changes here until it's there.
    pub fn moving(&self) -> bool {
        // (Where the wake-ups can't be read, as the move itself has it: the bot isn't held up by them.)
        self.folder.ancestors().nth(2).is_some_and(|home| {
            kuvo_store::wakes::moving(home, &self.id)
                .unwrap_or_else(|_| kuvo_peers::moves::bot_moving_here(&home.join("run"), &self.id).is_some())
        })
    }
}

/// What's said of a bot on its way to another computer.
pub const MOVING: &str = kuvo_protocol::bot_words::MOVING;

/// A value as text, as JavaScript's `String` writes it.
pub(crate) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::String(text) => text.clone(),
        Value::Array(list) => list
            .iter()
            .map(|each| match each {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        other => other.to_string(),
    }
}

/// A given name as one line of plain text (none given is empty).
pub(crate) fn plain_name_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => plain_name(&js_string(value)),
    }
}

/// A bot's description written as `change` makes it from what's there now, one process at a
/// time (an Edit Bot save and an "Always" answered at once both land).
pub fn change_description(
    folder: &Path,
    change: impl FnOnce(Option<Map<String, Value>>) -> io::Result<Option<Map<String, Value>>>,
    _durable: bool,
) -> io::Result<()> {
    let _lock =
        kuvo_store::locks::OwnedLock::acquire(&folder.join(".bot.lock"), Duration::from_secs(10))?;
    let file = folder.join("bot.json");
    let now = kuvo_store::files::read(&file)?
        .map(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes))
        .transpose()?;
    let Some(saved) = now.as_ref() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "The bot is no longer here."));
    };
    if saved.get("kuvo").and_then(Value::as_u64) != Some(DESCRIPTION)
        || saved.get("id").and_then(Value::as_str) != folder.file_name().and_then(|name| name.to_str())
        || !saved.get("name").is_some_and(Value::is_string)
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "The bot's saved description can't be read."));
    }
    let Some(next) = change(now)? else {
        return kuvo_store::files::seal_state(&file);
    };
    let bytes = serde_json::to_vec_pretty(&Value::Object(next))?;
    kuvo_store::files::write_atomic(&file, &bytes)
}

/// A name as one line of plain text, as the Mac's name field has it.
pub fn plain_name(text: &str) -> String {
    text.chars()
        .map(|ch| {
            let hidden = matches!(
                ch,
                '\u{0}'..='\u{1f}'
                    | '\u{7f}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            );
            if hidden { ' ' } else { ch }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use kuvo_store::wakes::{Database, Place, from_files};

    /// Wake-ups that can't be read say nothing of a bot moving: it goes on.
    #[test]
    fn a_bot_moves_only_where_that_is_known() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("bots/bot_ada");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("session"), "ses_ada").unwrap();
        fs::write(folder.join("bot.json"), r#"{"kuvo":1,"id":"bot_ada","name":"Ada"}"#).unwrap();
        let here = BotHere::read(&home.path().join("bots"), "bot_ada").unwrap();
        assert!(kuvo_store::wakes::moving(home.path(), "bot_ada").is_err() && !here.moving());
        let _taken = from_files::take_in(home.path(), 0).unwrap();
        let place = Place { id: "bot_ada".into(), hold: Some("moving:mov_abc".into()), ..Place::default() };
        Database::of(home.path()).write(|tables| tables.put_place(&place)).unwrap();
        assert!(here.moving());
    }
}
