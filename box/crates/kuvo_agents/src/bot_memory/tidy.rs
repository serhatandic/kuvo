//! Asking a bot, once, to tidy a memory that has grown: with a message it got anyway, never a turn
//! of its own. A copy of the memory as it was is kept in the bot's folder first, and without one
//! the bot isn't asked. It's asked again only once the memory has grown well past what that turn
//! left of it.

use super::*;
use serde_json::json;

/// How much the files in `memory/` hold together before the bot is asked to tidy them. They're
/// opened one at a time, so what they cost is finding and trusting them, not room: about what a
/// bot can still read through in one turn (some 25,000 tokens).
pub const NOTES: u64 = 100 * 1024;
/// In a bot's folder once it was asked: how much its memory held as that turn ended, or less since.
pub const TIDIED: &str = "memory-tidied";
/// In a bot's folder: its memory as it was each time before it was asked, by when (ms).
pub const COPIES: &str = "memory-copies";
/// How long a copy is kept at least; the newest one always is.
const KEPT: u64 = 30 * 24 * 60 * 60 * 1000;
/// More than this isn't notes, and isn't copied.
const MOST: u64 = 16 * 1024 * 1024;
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

/// Every file of a memory, by its path in the bot's folder, and how long it is. An error where
/// something there isn't a plain file or folder: that can't be copied for certain.
fn files(folder: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    let mut found = Vec::new();
    let mut left = vec![PathBuf::from("MEMORY.md"), PathBuf::from("memory")];
    while let Some(at) = left.pop() {
        let path = folder.join(&at);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if meta.is_dir() {
            left.extend(kuvo_store::files::list_checked(&path)?.into_iter().map(|name| at.join(name)));
        } else if meta.is_file() {
            found.push((at, meta.len()));
        } else {
            return Err(io::Error::other(format!("{} is a link", path.display())));
        }
    }
    found.sort();
    Ok(found)
}

fn size(folder: &Path, files: &[(PathBuf, u64)]) -> Size {
    let list = kuvo_store::files::text_of(&folder.join("memory").join(LIST)).unwrap_or_default();
    let brought = |file: &Path| {
        let name = file.strip_prefix("memory").ok().and_then(Path::to_str).unwrap_or_default();
        name == LIST || list.contains(&format!("({name})"))
    };
    let mut size = Size::default();
    for (file, bytes) in files {
        if file == Path::new("MEMORY.md") {
            size.main = *bytes;
        } else if !brought(file) {
            size.notes += bytes;
        }
    }
    size
}

/// What the last tidying left; nothing where it was never asked. An error for one that can't be
/// read, or is a newer Kuvo's.
fn tidied(folder: &Path) -> io::Result<Size> {
    let Some(kept) = kuvo_store::files::read_json::<Value>(&folder.join(TIDIED))? else {
        return Ok(Size::default());
    };
    match (kept["kuvo"].as_u64(), kept["main"].as_u64(), kept["notes"].as_u64()) {
        (Some(1), Some(main), Some(notes)) => Ok(Size { main, notes }),
        _ => Err(io::Error::other(format!("{TIDIED} isn't one this Kuvo reads"))),
    }
}

fn note_tidied(folder: &Path, size: Size) -> io::Result<()> {
    let kept = json!({ "kuvo": 1, "main": size.main, "notes": size.notes });
    kuvo_store::files::write_atomic(&folder.join(TIDIED), &serde_json::to_vec(&kept)?)
}

fn contents(folder: &Path, files: &[(PathBuf, u64)]) -> io::Result<Vec<(PathBuf, Vec<u8>)>> {
    files.iter().map(|(file, _)| Ok((file.clone(), fs::read(folder.join(file))?))).collect()
}

/// The memory as it is now, whole, in `COPIES`: where it is there. The one kept last, if that's
/// the same (it was asked before, and that turn failed).
fn keep_copy(folder: &Path, now: u64) -> io::Result<PathBuf> {
    let found = files(folder)?;
    if found.iter().map(|(_, bytes)| bytes).sum::<u64>() > MOST {
        return Err(io::Error::other("it holds more than notes"));
    }
    let memory = contents(folder, &found)?;
    let copies = folder.join(COPIES);
    kuvo_store::files::create_private_dirs(&copies)?;
    if !plain_folder(&copies) {
        return Err(io::Error::other(format!("{} is a link", copies.display())));
    }
    let mut kept: Vec<u64> = kuvo_store::files::list_checked(&copies)?
        .into_iter()
        .filter_map(|name| name.to_str()?.parse().ok())
        .collect();
    kept.sort_unstable();
    let holds = |copy: &Path| files(copy).and_then(|found| contents(copy, &found)).is_ok_and(|copied| copied == memory);
    if let Some(last) = kept.last().map(|at| copies.join(at.to_string())).filter(|last| holds(last)) {
        return Ok(last);
    }
    // (Written beside it, and there under its name only once it's whole.)
    let writing = copies.join(".writing");
    if writing.symlink_metadata().is_ok() {
        kuvo_store::files::remove_tree_synced(&writing)?;
    }
    for (file, bytes) in &memory {
        let path = writing.join(file);
        kuvo_store::files::create_private_dirs(path.parent().unwrap_or(&writing))?;
        kuvo_store::files::write_new(&path, bytes)?;
        kuvo_store::files::sync_folder_through(path.parent().unwrap_or(&writing), folder)?;
    }
    if !holds(&writing) || contents(folder, &files(folder)?)? != memory {
        return Err(io::Error::other("it changed while it was copied"));
    }
    let at = kept.last().map_or(now, |last| now.max(last + 1));
    let copy = copies.join(at.to_string());
    kuvo_os::files::place_exclusive(&writing, &copy)?;
    kuvo_store::files::sync_folder_through(&copies, folder)?;
    for old in kept.into_iter().filter(|old| now.saturating_sub(*old) > KEPT) {
        let _ = kuvo_store::files::remove_tree_synced(&copies.join(old.to_string()));
    }
    Ok(copy)
}

/// What to say with the bot's message where its memory has grown (`state` its conversation's),
/// once a copy of it is kept.
pub(super) fn ask(folder: &Path, words: &Words, state: &mut Map<String, Value>, now: u64) -> Option<String> {
    let words = words.tidy.as_deref()?;
    let asked = || -> io::Result<Option<String>> {
        let left = tidied(folder)?;
        let size = size(folder, &files(folder)?);
        if !size.grown(left) {
            // (Tidied further since: it grows from there.)
            let less = Size { main: left.main.min(size.main), notes: left.notes.min(size.notes) };
            if less != left {
                note_tidied(folder, less)?;
            }
            return Ok(None);
        }
        let copy = keep_copy(folder, now)?;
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

/// A turn ends: if it asked the bot and went, how much its memory holds now is what it grows from.
pub(super) fn ends(folder: &Path, state: &mut Map<String, Value>, failed: bool) {
    if state.remove(ASKING).is_none() || failed {
        return;
    }
    if let Err(error) = files(folder).and_then(|found| note_tidied(folder, size(folder, &found))) {
        eprintln!("Kuvo couldn't note that the bot in {} was asked to tidy its memory: {error}", folder.display());
    }
}
