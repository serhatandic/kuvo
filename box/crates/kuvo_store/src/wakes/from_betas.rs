//! What Kuvo leaves beside its wake-ups' files that 0.7.2 has none of. The bridge (0.8.0-beta.49):
//! what a sandbox set or cancelled and Kuvo was still to take (`inbox`, then `.taking` or `.took`).
//! 0.8.0-beta.104, in a folder it moves to another computer: what was sent, and what was on its way.
//!
//! COMPAT(2027-03-11): Goes when no supported upgrade comes through the bridge, and no computer on
//! 0.8.0-beta.104 moves anything here.

use std::{fs, io::{self, Read}, path::{Path, PathBuf}};

use serde::Deserialize;

use super::{Alert, Reading, Sent, Watch, from_files::{letters, names, present, text, written}};

/// The last delivery of a wake-up, by its letters (`.occurrences`).
#[derive(Deserialize)]
struct Completion {
    name: String,
    delivery: Option<String>,
    delivery_session: Option<String>,
    made: Option<i64>,
}

fn completion(folder: &Path, key: &str) -> io::Result<Option<Completion>> {
    // (One that can't be read is as none: what it told of is delivered again by the same name.)
    Ok(text(&folder.join(".occurrences").join(key))?.and_then(|text| serde_json::from_str(&text).ok()))
}

/// Where a folder's wake-ups and watches may be, those in use first. (A sandbox wrote the others:
/// one that's a link is no place of theirs.)
pub(super) fn roots(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut roots = vec![folder.to_owned()];
    for stage in [".took", ".taking", "inbox"].map(|name| folder.join(name)) {
        if real_folder(&stage)? {
            roots.push(stage);
        }
    }
    Ok(roots)
}

/// Whether a sandbox's folder is one, no link to another's.
pub(super) fn real_folder(folder: &Path) -> io::Result<bool> {
    Ok(present(fs::symlink_metadata(folder))?.is_some_and(|folder| folder.is_dir()))
}

/// The most a sandbox's file has.
const LARGEST: u64 = 65_536;

/// Whether a sandbox's file is one: no link to another's, and not too large for a note.
pub(super) fn plain(file: &Path) -> io::Result<bool> {
    Ok(present(fs::symlink_metadata(file))?.is_some_and(|found| is_plain(&found)))
}

fn is_plain(found: &fs::Metadata) -> bool {
    #[cfg(unix)]
    let one = std::os::unix::fs::MetadataExt::nlink(found) == 1;
    #[cfg(not(unix))]
    let one = true;
    found.is_file() && found.len() <= LARGEST && one
}

/// Whether a wake-up's name is one a sandbox may give: nothing else of it goes further.
pub(super) fn plain_name(name: &str) -> bool {
    name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'-'))
}

/// What a sandbox's file says, as `text`; none for what isn't `plain`. An error for one that is, and
/// can't be read now.
pub(super) fn plain_text(file: &Path) -> io::Result<Option<String>> {
    if !plain(file)? {
        return Ok(None);
    }
    let opened = kuvo_os::files::open_plain(file)?;
    // (Its sandbox can still be at work there.)
    if !is_plain(&opened.metadata()?) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    opened.take(LARGEST).read_to_end(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']).to_owned()).filter(|text| !text.is_empty()))
}

/// How one is shown, as a sandbox says it: a short line, or it isn't one.
pub(super) fn staged_summary(file: &Path) -> io::Result<Option<String>> {
    Ok(plain_text(file)?.filter(|summary| summary.len() <= 300).map(|summary| summary.replace(['\t', '\r', '\n'], " ")))
}

/// A watch as a sandbox asks for one: how often, its check, what for, and how it's shown. Nothing
/// else there is its to say.
pub(super) fn staged_watch(folder: &Path, key: &str) -> io::Result<Option<Watch>> {
    if !real_folder(folder)? {
        return Ok(None);
    }
    let field = |name: &str| plain_text(&folder.join(name));
    let (Some(every), Some(check), Some(note)) = (field("every")?, field("check")?, field("note")?) else { return Ok(None) };
    Ok(Some(Watch {
        letters: key.to_owned(), every: every.trim().to_owned(), check, note,
        summary: staged_summary(&folder.join("summary"))?, next: 0, reading: Reading::default(),
    }))
}

pub(super) fn cancelled(folder: &Path, key: &str) -> io::Result<bool> {
    for place in ["inbox/cancel", ".took/cancel", ".taking/cancel"] {
        if present(fs::symlink_metadata(folder.join(place).join(key)))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn sent(folder: &Path, session: &str) -> io::Result<Vec<Sent>> {
    let mut all = Vec::new();
    for key in names(&folder.join(".occurrences"))? {
        if let Some(sent) = completion(folder, &key)?.filter(|_| letters(&key)) {
            let at = written(&folder.join(".occurrences").join(&key));
            all.push(Sent {
                delivery: sent.delivery.unwrap_or_else(|| sent.name.clone()),
                session: sent.delivery_session.unwrap_or_else(|| session.to_owned()),
                made: sent.made.unwrap_or(at),
                name: sent.name, letters: key, at,
            });
        }
    }
    Ok(all)
}

#[derive(Deserialize)]
struct Pending {
    next: i64,
    #[serde(flatten)]
    alert: Alert,
}

/// A watch's change on its way, and when its check runs after it.
pub(super) fn alert(watch: &Path) -> io::Result<Option<(Alert, i64)>> {
    let pending = text(&watch.join("pending-v1.json"))?.and_then(|text| serde_json::from_str::<Pending>(&text).ok());
    Ok(pending.map(|pending| (pending.alert, pending.next)))
}
