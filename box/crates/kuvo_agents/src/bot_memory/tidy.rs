//! Asking a bot, once, to tidy a memory that has grown: with a message it got anyway, never a turn
//! of its own. A copy of the memory as it was is kept in the bot's folder first, and without one
//! the bot isn't asked. It's asked again only once the memory has grown well past what that turn
//! left of it.

use super::*;
use kuvo_os::files::{EntryKind, PinnedDirectory};
use serde_json::json;
use std::{collections::BTreeMap, io::Read};

/// How much the files in `memory/` hold together before the bot is asked to tidy them. They're
/// opened one at a time, so what they cost is finding and trusting them, not room: about what a
/// bot can still read through in one turn (some 25,000 tokens).
pub const NOTES: u64 = 100 * 1024;
/// In a bot's folder once it was asked: how much its memory held as that turn ended, or less since.
pub const TIDIED: &str = "memory-tidied";
/// In a bot's folder: its memory as it was each time before it was asked, by when (ms).
pub const COPIES: &str = "memory-copies";
/// How much the copies hold together at most. The oldest go; the newest stays whatever it holds.
const COPIED: u64 = 64 * 1024 * 1024;
/// More than this isn't notes: it's neither read nor copied.
const MOST: u64 = 16 * 1024 * 1024;
/// How many files a memory has at most, and how deep its folders go.
const FILES: usize = 5_000;
const DEEP: usize = 16;
/// In its conversation's `STATE` while a turn that asked it goes on.
const ASKING: &str = "tidying";

/// How much a memory holds, in bytes: `MEMORY.md`, and the files in `memory/` that are its own to
/// tidy (what was brought over from Claude Code stays, so it isn't counted).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Size {
    main: u64,
    notes: u64,
}

impl Size {
    /// Whether it's over what a memory should hold, and well past what the last tidying left.
    fn grown(self, tidied: Self) -> bool {
        let past = |now: u64, limit: u64, tidied: u64| now > limit && now > tidied + tidied / 2;
        past(self.main, LIMIT as u64, tidied.main) || past(self.notes, NOTES, tidied.notes)
    }
}

/// A memory, or a copy of one, read whole: each file by its path.
#[derive(Eq, PartialEq)]
struct Memory(BTreeMap<PathBuf, Vec<u8>>);

impl Memory {
    /// The memory in `folder`, every byte of it that folder's own: an error for a link anywhere in
    /// it or a file that's also somewhere else, as changing the one would change the other. And for
    /// one that holds more than `MOST`, before it's read.
    fn read(folder: &Path) -> io::Result<Self> {
        let top = PinnedDirectory::open(folder)?;
        let mut memory = Self(BTreeMap::new());
        let mut room = MOST;
        for (name, kind) in top.entries()? {
            match name.to_str() {
                Some("MEMORY.md") => memory.take(&top, Path::new(""), "MEMORY.md", kind, &mut room)?,
                Some("memory") => memory.take(&top, Path::new(""), "memory", kind, &mut room)?,
                _ => {}
            }
        }
        Ok(memory)
    }

    fn take(&mut self, dir: &PinnedDirectory, at: &Path, name: &str, kind: EntryKind, room: &mut u64) -> io::Result<()> {
        let path = at.join(name);
        let more = || io::Error::new(io::ErrorKind::FileTooLarge, "it holds more than notes");
        match kind {
            EntryKind::Directory => {
                let dir = dir.open_dir(name)?;
                if path.components().count() > DEEP {
                    return Err(more());
                }
                for (name, kind) in dir.entries()? {
                    let name = name.to_str().ok_or_else(|| io::Error::other("a file's name in it isn't text"))?;
                    self.take(&dir, &path, name, kind, room)?;
                }
            }
            EntryKind::File => {
                let file = dir.open_entry(name)?;
                if self.0.len() >= FILES || file.metadata()?.len() > *room {
                    return Err(more());
                }
                let mut bytes = Vec::new();
                file.take(*room + 1).read_to_end(&mut bytes)?;
                *room = room.checked_sub(bytes.len() as u64).ok_or_else(more)?;
                self.0.insert(path, bytes);
            }
            EntryKind::Link | EntryKind::Other => {
                return Err(io::Error::other(format!("{} isn't a plain file or folder", path.display())));
            }
        }
        Ok(())
    }

    fn size(&self) -> Size {
        let list = self.0.get(&Path::new("memory").join(LIST)).map(|list| String::from_utf8_lossy(list)).unwrap_or_default();
        let brought = |file: &Path| {
            let name = file.strip_prefix("memory").ok().and_then(Path::to_str).unwrap_or_default();
            name == LIST || list.contains(&format!("({name})"))
        };
        let mut size = Size::default();
        for (file, bytes) in &self.0 {
            if file == Path::new("MEMORY.md") {
                size.main = bytes.len() as u64;
            } else if !brought(file) {
                size.notes += bytes.len() as u64;
            }
        }
        size
    }
}

/// What the last tidying left; nothing where it was never asked. An error for one that can't be
/// read, or is a newer Kuvo's.
fn tidied(folder: &Path) -> io::Result<Size> {
    let file = match kuvo_os::files::open_payload(&folder.join(TIDIED)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Size::default()),
        Err(error) => return Err(error),
    };
    let mut kept = Vec::new();
    file.take(4096).read_to_end(&mut kept)?;
    let kept: Value = serde_json::from_slice(&kept)?;
    match (kept["kuvo"].as_u64(), kept["main"].as_u64(), kept["notes"].as_u64()) {
        (Some(1), Some(main), Some(notes)) => Ok(Size { main, notes }),
        _ => Err(io::Error::other(format!("{TIDIED} isn't one this Kuvo reads"))),
    }
}

fn note_tidied(folder: &Path, size: Size) -> io::Result<()> {
    let kept = json!({ "kuvo": 1, "main": size.main, "notes": size.notes });
    kuvo_store::files::write_atomic(&folder.join(TIDIED), &serde_json::to_vec(&kept)?)
}

/// A verified copy of `memory`, which is `folder`'s: where it is, one of its own that reads back the
/// same. The newest one there if it is that (it was asked before, and that turn didn't go), else
/// one made now. Nothing may tell a bot to change its memory without one.
fn verified_copy(folder: &Path, memory: &Memory, now: u64) -> io::Result<PathBuf> {
    let copies = folder.join(COPIES);
    kuvo_store::files::create_private_dirs(&copies)?;
    let mut kept: Vec<u64> = PinnedDirectory::open(&copies)?
        .entries()?
        .into_iter()
        .filter_map(|(name, _)| name.to_str()?.parse().ok())
        .collect();
    kept.sort_unstable();
    let named = |at: u64| copies.join(at.to_string());
    let holds = |copy: &Path| Memory::read(copy).is_ok_and(|copied| copied == *memory);
    let copy = match kept.last().map(|last| named(*last)).filter(|last| holds(last)) {
        Some(last) => {
            kept.pop();
            last
        }
        None => {
            // (Written beside it, and there under its name only once it's whole.)
            let writing = copies.join(".writing");
            if writing.symlink_metadata().is_ok() {
                kuvo_store::files::remove_tree_synced(&writing)?;
            }
            for (file, bytes) in &memory.0 {
                let path = writing.join(file);
                let within = path.parent().unwrap_or(&writing);
                kuvo_store::files::create_private_dirs(within)?;
                kuvo_store::files::write_new(&path, bytes)?;
                kuvo_store::files::sync_folder_through(within, folder)?;
            }
            if !holds(&writing) || Memory::read(folder)? != *memory {
                return Err(io::Error::other("it changed while it was copied"));
            }
            let copy = named(kept.last().map_or(now, |last| now.max(last + 1)));
            kuvo_os::files::place_exclusive(&writing, &copy)?;
            kuvo_store::files::sync_folder_through(&copies, folder)?;
            copy
        }
    };
    let mut held = bytes_in(&copy);
    for old in kept.into_iter().rev().map(named) {
        held = held.saturating_add(bytes_in(&old));
        if held > COPIED {
            let _ = kuvo_store::files::remove_tree_synced(&old);
        }
    }
    Ok(copy)
}

/// How much the files in `folder` hold together, without reading them.
fn bytes_in(folder: &Path) -> u64 {
    let mut left = vec![folder.to_owned()];
    let mut bytes = 0u64;
    while let Some(path) = left.pop() {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => left.extend(kuvo_store::files::list_of(&path).into_iter().map(|name| path.join(name))),
            Ok(meta) => bytes = bytes.saturating_add(meta.len()),
            Err(_) => {}
        }
    }
    bytes
}

/// What to say with the bot's message where its memory has grown (`state` its conversation's),
/// once a copy of it is kept.
pub(super) fn ask(folder: &Path, words: &Words, state: &mut Map<String, Value>, now: u64) -> Option<String> {
    let words = words.tidy.as_deref()?;
    let asked = || -> io::Result<Option<String>> {
        let left = tidied(folder)?;
        let memory = Memory::read(folder)?;
        let size = memory.size();
        if !size.grown(left) {
            // (Tidied further since: it grows from there.)
            let less = Size { main: left.main.min(size.main), notes: left.notes.min(size.notes) };
            if less != left {
                note_tidied(folder, less)?;
            }
            return Ok(None);
        }
        let copy = verified_copy(folder, &memory, now)?;
        let kb = |bytes: u64| bytes.div_ceil(1024).to_string();
        Ok(Some(words
            .replace("⟦main⟧", &kb(size.main))
            .replace("⟦notes⟧", &kb(size.notes))
            .replace("⟦limit⟧", &kb(LIMIT as u64))
            .replace("⟦copy⟧", &copy.display().to_string())))
    };
    match asked() {
        Ok(said) => {
            if said.is_some() {
                state.insert(ASKING.into(), true.into());
            }
            said
        }
        Err(error) => {
            eprintln!("Kuvo didn't ask the bot in {} to tidy its memory: {error}", folder.display());
            None
        }
    }
}

/// A turn starts: one before it that never ended asked nothing.
pub(super) fn starts(state: &mut Map<String, Value>) {
    state.remove(ASKING);
}

/// A turn ends: if it asked the bot and is `done`, how much its memory holds now is what it grows
/// from. One that failed, or that the user stopped, asks again.
pub(super) fn ends(folder: &Path, state: &mut Map<String, Value>, done: bool) {
    if state.remove(ASKING).is_none() || !done {
        return;
    }
    if let Err(error) = Memory::read(folder).and_then(|memory| note_tidied(folder, memory.size())) {
        eprintln!("Kuvo couldn't note that the bot in {} was asked to tidy its memory: {error}", folder.display());
    }
}
