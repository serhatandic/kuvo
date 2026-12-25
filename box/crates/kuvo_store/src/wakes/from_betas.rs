//! What only the betas of 0.8.0 kept beside their wake-ups' files: what was sent and cancelled, and
//! commands on their way in from a sandbox (`inbox`, then `.taking` or `.took`).
//!
//! COMPAT(0.8.1): Goes with 0.8.1, when every computer on a beta has 0.8.0.

use std::{fs, io::{self, Read}, path::{Path, PathBuf}, time::{Duration, UNIX_EPOCH}};

use serde::{Deserialize, Serialize};

use crate::files;
use super::{Alert, Contents, Reading, Sent, Watch, from_files::{letters, names, parsed, present, text, written}};

/// The last delivery of a wake-up, by its letters (`.occurrences`).
#[derive(Deserialize, Serialize)]
struct Completion {
    name: String,
    next: Option<String>,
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
    for place in [".cancelled", "inbox/cancel", ".took/cancel", ".taking/cancel"] {
        if present(fs::symlink_metadata(folder.join(place).join(key)))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The name a wake-up's file should have: its next one where the file is still of a time that went,
/// none where it went for good.
pub(super) fn still_due(folder: &Path, name: &str, key: &str) -> io::Result<Option<String>> {
    let Some(sent) = completion(folder, key)? else { return Ok(Some(name.to_owned())) };
    let due = |name: &str| parsed(name).map(|parsed| parsed.0);
    Ok(if due(&sent.name) < due(name) {
        Some(name.to_owned())
    } else {
        sent.next.filter(|_| sent.name == name)
    })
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

#[derive(Deserialize, Serialize)]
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

/// The same as `Contents::save`, as a beta reads it.
pub(super) fn write(folder: &Path, all: &Contents) -> io::Result<()> {
    let put = |path: PathBuf, text: &str| {
        files::create_private_dirs(files::parent(&path)?)?;
        files::write_atomic(&path, text.as_bytes())
    };
    if let Some(session) = &all.place.session {
        put(folder.join("directory"), &all.place.directory)?;
        put(folder.join("session"), session)?;
    }
    if let Some(hold) = &all.place.hold {
        put(folder.join("paused"), hold)?;
    }
    for wake in &all.wakes {
        let file = folder.join("wakes").join(&wake.name);
        put(file.clone(), &wake.note)?;
        fs::File::options().write(true).open(file)?.set_modified(UNIX_EPOCH + Duration::from_millis(wake.made.max(0) as u64))?;
        for (part, name, text) in [("summaries", &wake.letters, &wake.summary), (".delivering", &wake.name, &wake.sending)] {
            if let Some(text) = text {
                put(folder.join(part).join(name), text)?;
            }
        }
    }
    for sent in &all.sent {
        let next = all.wakes.iter().find(|wake| wake.letters == sent.letters).map(|wake| wake.name.clone());
        let kept = Completion {
            name: sent.name.clone(), next, delivery: Some(sent.delivery.clone()), delivery_session: Some(sent.session.clone()), made: Some(sent.made),
        };
        put(folder.join(".occurrences").join(&sent.letters), &serde_json::to_string(&kept)?)?;
    }
    for watch in &all.watches {
        let (at, reading) = (folder.join("watches").join(&watch.letters), &watch.reading);
        let number = |number: i64| Some(number.to_string());
        for (field, text) in [
            ("every", Some(watch.every.clone())), ("check", Some(watch.check.clone())), ("note", Some(watch.note.clone())),
            ("summary", watch.summary.clone()), ("next", number(watch.next)), ("last", reading.last.clone()),
            ("previous", reading.previous.clone()), ("streak", number(reading.streak)), ("seen", reading.seen.and_then(number)),
            ("paused", reading.paused.clone()),
        ] {
            if let Some(text) = text {
                put(at.join(field), &text)?;
            }
        }
        if let Some(alert) = &reading.alert {
            put(at.join("pending-v1.json"), &serde_json::to_string(&Pending { next: watch.next, alert: alert.clone() })?)?;
        }
    }
    Ok(())
}
