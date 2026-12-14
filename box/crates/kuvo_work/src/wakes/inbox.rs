//! Commands from a conversation's sandbox. First move the inbox out of reach, then
//! replay its immutable names into the schedule. Retirement follows durable publication.

use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::{Duration, SystemTime},
};

use kuvo_store::files;
use super::folder::{WakeName, letters, names_checked, wake_summary};

const LARGEST: u64 = 65_536;
const SUMMARY: u64 = 300;

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn plain(path: &Path) -> io::Result<bool> {
    let Some(meta) = metadata(path)? else { return Ok(false) };
    if !meta.is_file() || meta.len() > LARGEST { return Ok(false) }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(meta.nlink() == 1)
    }
    #[cfg(not(unix))]
    Ok(true)
}

fn real_dir(path: &Path) -> io::Result<bool> {
    Ok(metadata(path)?.is_some_and(|meta| meta.is_dir()))
}

fn head(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn place(folder: &Path, destination: &Path, bytes: &[u8]) -> io::Result<()> {
    if files::read(destination)?.is_some() {
        // This command was copied before the prior retirement was interrupted.
        // Keep the copy already published, not a newer reading of the input.
        return files::sync_file_through(destination, folder.parent().unwrap_or(folder));
    }
    files::write_atomic_through(destination, bytes, folder)
}

fn one_line(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|&byte| if matches!(byte, b'\n' | b'\r' | b'\t') { b' ' } else { byte }).collect()
}

/// A cancellation stays effective even if an older staging directory resurfaces.
/// The letters identify the schedule (a repeating wake keeps its letters).
pub(super) fn cancelled(folder: &Path, key: &str) -> io::Result<bool> {
    if !letters(key) { return Err(io::ErrorKind::InvalidInput.into()) }
    let marker = folder.join(".cancelled").join(key);
    if files::read(&marker)?.is_some() {
        files::sync_file_through(&marker, folder.parent().unwrap_or(folder))?;
        return Ok(true);
    }
    Ok(false)
}

/// A shell cancellation may be waiting to be promoted while the watch checks.
pub(crate) fn cancel_requested(folder: &Path, key: &str) -> io::Result<bool> {
    if cancelled(folder, key)? { return Ok(true) }
    for name in ["inbox", ".took", ".taking"] {
        let root = folder.join(name);
        if real_dir(&root)? && real_dir(&root.join("cancel"))? && metadata(&root.join("cancel").join(key))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn cancel(folder: &Path, key: &str) -> io::Result<()> {
    if !letters(key) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid wake-up ID"));
    }
    files::write_atomic_through(&folder.join(".cancelled").join(key), b"cancelled", folder)?;
    for name in names_checked(&folder.join("wakes"))? {
        if WakeName::parse(&name).is_some_and(|wake| wake.letters == key) {
            files::remove_file_synced(&folder.join("wakes").join(name))?;
        }
    }
    files::remove_file_synced(&folder.join("summaries").join(key))?;
    files::remove_tree_synced(&folder.join("watches").join(key))
}

/// Find the schedule, including a command whose inbox move was interrupted.
pub(super) fn find_key(folder: &Path, wanted: &str, watches: bool) -> io::Result<Option<String>> {
    let key = if watches {
        letters(wanted).then(|| wanted.to_owned())
    } else if letters(wanted) {
        Some(wanted.to_owned())
    } else {
        WakeName::parse(wanted).filter(|wake| letters(&wake.letters)).map(|wake| wake.letters)
    };
    let Some(key) = key else { return Ok(None) };
    let part = if watches { "watches" } else { "wakes" };
    for root in [folder.to_owned(), folder.join(".took"), folder.join(".taking"), folder.join("inbox")] {
        if !real_dir(&root)? || !real_dir(&root.join(part))? { continue }
        for name in names_checked(&root.join(part))? {
            if watches && name == key || !watches && WakeName::parse(&name).is_some_and(|wake| wake.letters == key) {
                return Ok(Some(key));
            }
        }
    }
    Ok(None)
}

pub(super) fn pending(folder: &Path) -> bool {
    [".took", ".taking", "inbox"].iter().any(|name| {
        let path = folder.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::read_dir(&path).map_or(true, |mut entries| entries.next().is_some()),
            Ok(_) => true,
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
    })
}

/// The note and summary of a pending cancellation, under the same file limits as inbox
/// promotion. Don't let malformed files prevent the cancellation itself. Read the live
/// published copy first, then the immutable stages. A still-writable inbox is not a safe
/// source for display text.
pub(super) fn cancel_summary(folder: &Path, key: &str) -> Option<String> {
    if !letters(key) { return None; }
    let read = |path: &Path, limit: u64| -> Option<String> {
        if !plain(path).ok()? { return None; }
        let file = kuvo_os::files::open_plain(path).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > limit { return None; }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 { return None; }
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= limit).then(|| String::from_utf8_lossy(&bytes).into_owned())
    };
    for root in [folder.to_owned(), folder.join(".took"), folder.join(".taking")] {
        if !real_dir(&root).unwrap_or(false) { continue; }
        let wakes = root.join("wakes");
        if real_dir(&wakes).unwrap_or(false) {
            for name in names_checked(&wakes).unwrap_or_default() {
                if !WakeName::parse(&name).is_some_and(|wake| wake.letters == key) { continue; }
                if let Some(note) = read(&wakes.join(name), LARGEST) {
                    let summaries = root.join("summaries");
                    let summary = real_dir(&summaries).unwrap_or(false)
                        .then(|| read(&summaries.join(key), SUMMARY)).flatten();
                    return Some(wake_summary(&note, summary.as_deref()));
                }
            }
        }
        let watches = root.join("watches");
        let watch = watches.join(key);
        if real_dir(&watches).unwrap_or(false) && real_dir(&watch).unwrap_or(false) {
            if let Some(note) = read(&watch.join("note"), LARGEST) {
                let summary = read(&watch.join("summary"), SUMMARY);
                return Some(wake_summary(&note, summary.as_deref()));
            }
        }
    }
    None
}

fn promote(folder: &Path, stage: &Path, now: u64) -> io::Result<()> {
    if !real_dir(stage)? { return Ok(()) }
    if real_dir(&stage.join("cancel"))? {
        for name in names_checked(&stage.join("cancel"))? {
            if letters(&name) { cancel(folder, &name)?; }
        }
    }
    // A wake is published only after its summary, so it is complete at first observation.
    if real_dir(&stage.join("summaries"))? {
        for name in names_checked(&stage.join("summaries"))? {
            let source = stage.join("summaries").join(&name);
            if !letters(&name) || cancelled(folder, &name)? || !plain(&source)? { continue }
            let bytes = head(&source, LARGEST)?;
            if bytes.len() as u64 <= SUMMARY {
                place(folder, &folder.join("summaries").join(&name), &one_line(&bytes))?;
            }
        }
    }
    if real_dir(&stage.join("wakes"))? {
        for name in names_checked(&stage.join("wakes"))? {
            let Some(wake) = WakeName::parse(&name) else { continue };
            if !letters(&wake.letters) || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'-'))
                || cancelled(folder, &wake.letters)?
            { continue }
            let source = stage.join("wakes").join(&name);
            if !plain(&source)? { continue }
            let note = head(&source, LARGEST)?;
            if super::fire::recover_promoted(folder, &wake, &note)? { continue }
            let destination = folder.join("wakes").join(&name);
            place(folder, &destination, &note)?;
        }
    }
    if real_dir(&stage.join("watches"))? {
        for name in names_checked(&stage.join("watches"))? {
            let given = stage.join("watches").join(&name);
            let into = folder.join("watches").join(&name);
            if !letters(&name) || cancelled(folder, &name)? || !real_dir(&given)? { continue }
            let mut fields = Vec::new();
            for part in ["every", "check", "note"] {
                let file = given.join(part);
                if plain(&file)? { fields.push((part, head(&file, LARGEST)?)); }
            }
            if fields.len() != 3 { continue }
            let summary = given.join("summary");
            if plain(&summary)? {
                let bytes = head(&summary, LARGEST)?;
                if bytes.len() as u64 <= SUMMARY { fields.push(("summary", one_line(&bytes))); }
            }
            if metadata(&into)?.is_some() {
                if !real_dir(&into)? { return Err(io::ErrorKind::InvalidData.into()) }
                // Older promotion wrote directly into the final directory. Heal
                // missing fields from the still-kept stage, but never replace a
                // watch that has already advanced its own reading state.
                for (part, bytes) in &fields {
                    let file = into.join(part);
                    match files::read(&file)? {
                        Some(prior) if &prior == bytes => files::sync_file_through(&file, folder.parent().unwrap_or(folder))?,
                        Some(_) => return Err(io::Error::other("Conflicting watch settings")),
                        None => files::write_atomic_through(&file, bytes, folder)?,
                    }
                }
                let next = into.join("next");
                if files::read(&next)?.is_none() {
                    files::write_atomic_through(&next, now.to_string().as_bytes(), folder)?;
                }
                files::sync_tree(&into, folder)?;
                continue;
            }
            let draft = folder.join(format!(".promote-watch-{name}"));
            files::remove_tree_synced(&draft)?;
            for (part, bytes) in fields {
                files::write_atomic_through(&draft.join(part), &bytes, folder)?;
            }
            files::write_atomic_through(&draft.join("next"), now.to_string().as_bytes(), folder)?;
            files::create_private_dirs(&folder.join("watches"))?;
            files::sync_tree(&draft, folder)?;
            files::replace_synced(&draft, &into)?;
            files::sync_folder_through(&folder.join("watches"), folder)?;
        }
    }
    Ok(())
}

fn retire(stage: &Path) -> io::Result<()> {
    match metadata(stage)? {
        Some(meta) if meta.is_dir() => files::remove_tree_synced(stage),
        Some(_) => files::remove_file_synced(stage),
        None => Ok(()),
    }
}

/// Replay old staging names as well as the newly submitted inbox. An unsuccessful promotion
/// stops the round, keeping the command for retry instead of firing an obsolete schedule.
pub fn take(folder: &Path, now: u64) -> io::Result<()> {
    for name in [".took", ".taking"] {
        let stage = folder.join(name);
        if metadata(&stage)?.is_some() {
            promote(folder, &stage, now)?;
            retire(&stage)?;
        }
    }
    let inbox = folder.join("inbox");
    let Some(meta) = metadata(&inbox)? else { return Ok(()) };
    if meta.is_dir() {
        let mut any = false;
        for entry in fs::read_dir(&inbox)? {
            let entry = entry?;
            any = true;
            let fresh = entry.file_name().to_string_lossy().starts_with(".new-")
                && entry.metadata().and_then(|meta| meta.modified()).ok()
                    // Compare the file modification time as SystemTime.
                    .and_then(|at| SystemTime::now().duration_since(at).ok())
                    .is_none_or(|age| age < Duration::from_secs(60));
            if fresh { return Err(io::ErrorKind::WouldBlock.into()) }
        }
        if !any { return Ok(()) }
    }
    let taking = folder.join(".taking");
    // The inbox entry itself is moved, never what a symlink points to.
    files::replace_synced(&inbox, &taking)?;
    promote(folder, &taking, now)?;
    retire(&taking)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::folder::names;

    #[test]
    fn bot_page_cancel_is_scoped_even_with_matching_keys() {
        let home = tempfile::tempdir().unwrap();
        let roots = super::super::folder::Roots::of(home.path());
        for id in ["a", "b"] {
            let bot = roots.bots.join(format!("bot_{id}"));
            fs::create_dir_all(bot.join("watches/Wt1")).unwrap();
            fs::create_dir_all(bot.join("wakes")).unwrap();
            fs::write(bot.join("session"), format!("ses_{id}")).unwrap();
            fs::write(bot.join("wakes/200-Ab1"), "note").unwrap();
        }
        let first = roots.folder_of("ses_a").unwrap();
        let other = roots.folder_of("ses_b").unwrap();
        for (key, watch) in [("Ab1", false), ("Wt1", true)] {
            cancel(&first, &find_key(&first, key, watch).unwrap().unwrap()).unwrap();
            assert_eq!(find_key(&first, key, watch).unwrap(), None);
            assert_eq!(find_key(&other, key, watch).unwrap().as_deref(), Some(key));
        }
    }

    #[test]
    fn plain_files_by_kuvo_wakes_names_are_taken_in() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let inbox = folder.join("inbox");
        fs::create_dir_all(inbox.join("wakes")).unwrap();
        fs::create_dir_all(inbox.join("summaries")).unwrap();
        fs::create_dir_all(inbox.join("watches/Wt1")).unwrap();
        fs::create_dir_all(inbox.join("cancel")).unwrap();
        fs::create_dir_all(folder.join("wakes")).unwrap();
        fs::write(folder.join("wakes/100-Old-1d@0900"), "old").unwrap();
        fs::write(inbox.join("cancel/Old"), "").unwrap();
        fs::write(inbox.join("wakes/200-Ab1"), "hello").unwrap();
        fs::write(inbox.join("wakes/bad name"), "no").unwrap();
        fs::write(inbox.join("summaries/Ab1"), "a\nline").unwrap();
        for part in ["every", "check", "note"] {
            fs::write(inbox.join("watches/Wt1").join(part), part).unwrap();
        }
        take(folder, 42).unwrap();
        assert_eq!(names(&folder.join("wakes")), ["200-Ab1"]);
        assert_eq!(
            fs::read_to_string(folder.join("summaries/Ab1")).unwrap(),
            "a line"
        );
        assert_eq!(
            fs::read_to_string(folder.join("watches/Wt1/next")).unwrap(),
            "42"
        );
        assert!(!inbox.exists());
        assert!(!folder.join(".took").exists());
    }

    #[test]
    fn interrupted_legacy_watch_promotion_repairs_the_partial_destination() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        for part in ["every", "check", "note", "summary"] {
            let file = folder.join(".took/watches/Keep1").join(part);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, part).unwrap();
        }
        let watch = folder.join("watches/Keep1");
        fs::create_dir_all(&watch).unwrap();
        fs::write(watch.join("every"), "every").unwrap();
        take(folder, 42).unwrap();
        for part in ["every", "check", "note", "summary"] {
            assert_eq!(fs::read_to_string(watch.join(part)).unwrap(), part);
        }
        assert_eq!(fs::read_to_string(watch.join("next")).unwrap(), "42");
        assert!(!folder.join(".took").exists());
    }

}
