//! What's typed and not sent, kept on disk: in a conversation, a new one, a side chat or a group chat. It's
//! there again after the app restarted, was closed and opened again, crashed, or went back to the version
//! before. One file in the app's own folder, `unsent.json`, on every system.
//!
//! Each composer says what it holds as it changes ([`keep`]), and takes what's kept for it as it's made
//! ([`take`]). The file is written shortly after, off the window's thread, and at once as the app quits. An
//! older or newer app reads of it what it knows.

use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{App, EntityId, Global, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const FILE: &str = "unsent.json";
const EDIT: &str = "sent-edit:";
/// How soon after a change it's written.
const WRITTEN_AFTER: Duration = Duration::from_millis(400);
/// What's nobody's for this long isn't kept any more (its conversation is gone, say).
const KEPT: Duration = Duration::from_secs(90 * 24 * 3600);

/// What's in a composer and not sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Written {
    pub words: String,
    /// Where in the words something long was pasted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pasted: Vec<(usize, usize)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PathBuf>,
    /// What each file is called in the words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<(PathBuf, String)>,
    /// What's replied to, and the reply.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<(String, String)>,
}

impl Written {
    pub fn is_empty(&self) -> bool {
        self.words.trim().is_empty() && self.files.is_empty() && self.quotes.is_empty()
    }

    /// `parts` in one, each under the one before.
    pub fn joined(parts: impl IntoIterator<Item = Written>) -> Written {
        parts.into_iter().filter(|part| !part.is_empty()).reduce(|mut all, part| {
            if !all.words.trim().is_empty() && !part.words.trim().is_empty() {
                all.words.push_str("\n\n");
            }
            let after = all.words.len();
            all.words.push_str(&part.words);
            all.pasted.extend(part.pasted.iter().map(|(from, to)| (from + after, to + after)));
            for file in part.files {
                if !all.files.contains(&file) {
                    all.files.push(file);
                }
            }
            all.names.extend(part.names);
            all.quotes.extend(part.quotes);
            all
        })
        .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// When it changed last (ms since 1970).
    #[serde(default)]
    at: u64,
    #[serde(flatten)]
    written: Written,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// A new conversation's, on the computer the window knows as `computer`.
pub fn new_on(computer: &str) -> String {
    format!("new:{computer}")
}

struct Unsent {
    disk: Arc<Disk>,
    /// What no composer holds now, by whose it is.
    waits: BTreeMap<String, Kept>,
    /// What each composer holds.
    held: HashMap<EntityId, (String, Kept)>,
    changes: u64,
    write: Option<Task<()>>,
}

impl Global for Unsent {}

struct Disk {
    folder: PathBuf,
    /// The newest change that's written: a slower one never replaces it.
    written: Mutex<u64>,
}

impl Disk {
    fn write(&self, change: u64, text: &[u8]) -> io::Result<()> {
        let mut written = self.written.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if *written >= change {
            return Ok(());
        }
        fs::create_dir_all(&self.folder)?;
        let new = self.folder.join(format!("{FILE}.new"));
        let mut open = fs::File::options();
        open.create(true).truncate(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let mut file = open.open(&new)?;
        io::Write::write_all(&mut file, text)?;
        file.sync_all()?;
        drop(file);
        fs::rename(new, self.folder.join(FILE))?;
        *written = change;
        Ok(())
    }
}

/// What's kept in `folder`: an entry that can't be read is none. A file that can't be read at all is put aside,
/// so it isn't written over.
fn read(folder: &Path) -> BTreeMap<String, Kept> {
    let path = folder.join(FILE);
    // (Something may hold it for a moment: a virus scan.)
    let text = (0..10).find_map(|_| match fs::read(&path) {
        Ok(text) => Some(Ok(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Err(())),
        Err(_) => {
            std::thread::sleep(Duration::from_millis(100));
            None
        }
    });
    if matches!(text, Some(Err(()))) {
        return BTreeMap::new();
    }
    let file: Map<String, Value> = match text.and_then(Result::ok).and_then(|text| serde_json::from_slice(&text).ok()) {
        Some(file) => file,
        None => {
            let _ = fs::rename(&path, folder.join(format!("{FILE}.unread")));
            return BTreeMap::new();
        }
    };
    let oldest = now().saturating_sub(KEPT.as_millis() as u64);
    file.into_iter().filter_map(|(whose, value)| {
        // An empty description or a message with just files can be an intentional edit.
        let edit = (whose.starts_with(EDIT) || whose.starts_with("work-item:")) && value.get("words").is_some_and(Value::is_string);
        let kept = serde_json::from_value::<Kept>(value).ok()?;
        (kept.at >= oldest && (edit || !kept.written.is_empty())).then_some((whose, kept))
    }).collect()
}

/// The files that what's kept in `folder` goes with. None where that can't be told.
pub fn files(folder: &Path) -> Option<Vec<PathBuf>> {
    let text = match fs::read(folder.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let kept: BTreeMap<String, Kept> = serde_json::from_slice(&text).ok()?;
    Some(kept.into_values().flat_map(|kept| kept.written.files).collect())
}

impl Unsent {
    fn text(&self) -> (u64, Vec<u8>) {
        let mut all = self.waits.clone();
        for (whose, kept) in self.held.values().filter(|(_, kept)| !kept.written.is_empty()) {
            // (The same conversation in two places.)
            let joined = match all.remove(whose) {
                Some(other) if other.written != kept.written => Kept { at: kept.at.max(other.at), written: Written::joined([other.written, kept.written.clone()]) },
                _ => kept.clone(),
            };
            all.insert(whose.clone(), joined);
        }
        (self.changes, serde_json::to_vec(&all).unwrap_or_default())
    }
}

/// Keeps what's typed in `folder` from here. `restarted`: what an app from before this file noted as it
/// restarted, and when.
pub fn init(folder: PathBuf, restarted: Option<(u64, BTreeMap<String, Written>)>, cx: &mut App) {
    let mut waits = read(&folder);
    let mut changes = 0;
    for (at, whose, written) in restarted.into_iter().flat_map(|(at, all)| all.into_iter().map(move |(whose, written)| (at, whose, written))) {
        let whose = if whose.is_empty() { new_on(crate::yours::NEAREST) } else { whose };
        if waits.get(&whose).is_none_or(|kept| kept.at < at) && !written.is_empty() {
            waits.insert(whose, Kept { at, written });
            changes = 1;
        }
    }
    cx.set_global(Unsent { disk: Arc::new(Disk { folder, written: Mutex::new(0) }), waits, held: HashMap::new(), changes, write: None });
    if let Err(error) = write_now(cx) {
        eprintln!("Keeping what was typed: {error}");
    }
    cx.on_app_quit(|cx| {
        if let Err(error) = write_now(cx) {
            eprintln!("Keeping what was typed: {error}");
        }
        async {}
    })
    .detach();
}

/// What's kept of `whose`, which the composer `id` holds from here.
pub fn take(whose: &str, id: EntityId, cx: &mut App) -> Option<Written> {
    if !cx.has_global::<Unsent>() {
        return None;
    }
    let unsent = cx.global_mut::<Unsent>();
    let kept = unsent.waits.remove(whose)?;
    unsent.held.insert(id, (whose.to_owned(), kept.clone()));
    Some(kept.written)
}

/// The composer `id` holds `written` now, for `whose`.
pub fn keep(whose: &str, id: EntityId, written: Written, cx: &mut App) {
    if !cx.has_global::<Unsent>() {
        return;
    }
    let unsent = cx.global_mut::<Unsent>();
    match unsent.held.get(&id) {
        Some((own, kept)) if own == whose && kept.written == written => return,
        None if written.is_empty() => return,
        _ => {}
    }
    unsent.held.insert(id, (whose.to_owned(), Kept { at: now(), written }));
    changed(cx);
}

/// The composer `id` is gone: what it held waits for the next one.
pub fn let_go(id: EntityId, cx: &mut App) {
    if !cx.has_global::<Unsent>() {
        return;
    }
    let unsent = cx.global_mut::<Unsent>();
    if let Some((whose, kept)) = unsent.held.remove(&id).filter(|(_, kept)| !kept.written.is_empty()) {
        let written = Written::joined(unsent.waits.remove(&whose).map(|other| other.written).filter(|other| *other != kept.written).into_iter().chain([kept.written]));
        unsent.waits.insert(whose, Kept { at: kept.at, written });
    }
}

/// An inline edit never enters the composer or joins another copy of the message.
pub(crate) struct SentEdit(String);

impl SentEdit {
    pub(crate) fn new(fingerprint: &str) -> Self {
        Self(Self::prefix(fingerprint))
    }

    /// Versioned inline edits also keep deliberate deletions, even on older readers.
    pub(crate) fn prefix(fingerprint: &str) -> String {
        format!("{EDIT}{fingerprint}")
    }

    pub(crate) fn read(&self, cx: &App) -> Option<Written> {
        Some(cx.try_global::<Unsent>()?.waits.get(&self.0)?.written.clone())
    }

    pub(crate) fn keep(&self, written: Option<Written>, cx: &mut App) {
        keep_draft(self.0.clone(), written, cx);
    }
}

/// Words kept on their own under `key`, for a field that's refilled for other things (a question's on
/// each page, an item's title): left in the waiting map, so changing what it shows or closing a window
/// never joins two drafts or takes one away.
pub(crate) fn words(key: &str, cx: &App) -> Option<String> {
    Some(cx.try_global::<Unsent>()?.waits.get(key)?.written.words.clone())
}

fn first_draft<'a>(prefix: &str, cx: &'a App) -> Option<(&'a str, &'a Written)> {
    let waits = &cx.try_global::<Unsent>()?.waits;
    let (key, kept) = waits.range(prefix.to_owned()..).next().filter(|(key, _)| key.starts_with(prefix))?;
    Some((&key[prefix.len()..], &kept.written))
}

/// Check a collapsed row without copying the contents of its file.
pub(crate) fn has_draft_under(prefix: &str, cx: &App) -> bool {
    first_draft(prefix, cx).is_some()
}

/// The first draft under `prefix`, with the rest of its key.
pub(crate) fn draft_under(prefix: &str, cx: &App) -> Option<(String, Written)> {
    first_draft(prefix, cx).map(|(since, written)| (since.to_owned(), written.clone()))
}

pub(crate) fn keep_words(key: String, words: &str, cx: &mut App) {
    let written = Written { words: words.to_owned(), ..Written::default() };
    keep_draft(key, (!written.is_empty()).then_some(written), cx);
}

pub(crate) fn keep_draft(key: String, written: Option<Written>, cx: &mut App) {
    if !kept(cx) {
        return;
    }
    let waits = &mut cx.global_mut::<Unsent>().waits;
    match written {
        Some(written) => {
            if waits.get(&key).is_some_and(|previous| previous.written == written) {
                return;
            }
            waits.insert(key, Kept { at: now(), written });
        }
        None => {
            if waits.remove(&key).is_none() {
                return;
            }
        }
    }
    changed(cx);
}

/// Forgets what's kept under keys starting with `scope`, but those still `pending`. (Only a
/// successful list of pending asks or a confirmed answer retires a question's card.)
pub(crate) fn forget_words(scope: &str, pending: impl Fn(&str) -> bool, cx: &mut App) {
    if !kept(cx) {
        return;
    }
    let waits = &mut cx.global_mut::<Unsent>().waits;
    let before = waits.len();
    waits.retain(|key, _| !key.starts_with(scope) || pending(key));
    if waits.len() != before {
        changed(cx);
    }
}

fn changed(cx: &mut App) {
    cx.global_mut::<Unsent>().changes += 1;
    if cx.global::<Unsent>().write.is_some() {
        return;
    }
    let write = cx.spawn(async move |cx| {
        cx.background_executor().timer(WRITTEN_AFTER).await;
        let (disk, (change, text)) = cx.update(|cx| {
            let unsent = cx.global_mut::<Unsent>();
            // (What changes from here is written again.)
            if let Some(task) = unsent.write.take() {
                task.detach();
            }
            (unsent.disk.clone(), unsent.text())
        });
        let written = cx.background_executor().spawn(async move { disk.write(change, &text) }).await;
        if let Err(error) = written {
            eprintln!("Keeping what was typed: {error}");
        }
    });
    cx.global_mut::<Unsent>().write = Some(write);
}

/// Writes it at once; why it can't be.
pub fn write_now(cx: &mut App) -> io::Result<()> {
    let Some(unsent) = cx.try_global::<Unsent>() else { return Ok(()) };
    let (change, text) = unsent.text();
    unsent.disk.write(change, &text)
}

/// Whether what's typed is kept here at all. (Tests and shots that set no folder keep none.)
pub fn kept(cx: &App) -> bool {
    cx.has_global::<Unsent>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_drafts_are_one_under_the_other() {
        let part = |words: &str, pasted: &[(usize, usize)]| Written { words: words.into(), pasted: pasted.to_vec(), ..Written::default() };
        assert_eq!(Written::joined([part(" ", &[]), part("only", &[(0, 4)])]), part("only", &[(0, 4)]));
        assert_eq!(Written::joined([part("one", &[]), part("two", &[(0, 3)])]), part("one\n\ntwo", &[(5, 8)]));
        assert!(Written::joined([]).is_empty());
    }

    /// Written by an app that's newer than this one, or cut short.
    #[test]
    fn what_this_app_doesnt_know_never_loses_what_it_does() {
        let folder = tempfile::tempdir().unwrap();
        assert!(read(folder.path()).is_empty());
        let at = now();
        let text = format!(r#"{{"ses_1":{{"at":{at},"words":"a line","shape":[1],"files":[]}},"ses_2":["new"],"ses_3":{{"at":{at},"words":7}},"ses_4":{{"at":5,"words":"long ago"}}}}"#);
        fs::write(folder.path().join(FILE), text).unwrap();
        let kept = read(folder.path());
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["ses_1"]);
        assert_eq!(kept["ses_1"].written.words, "a line");
        fs::write(folder.path().join(FILE), "{\"ses").unwrap();
        assert!(read(folder.path()).is_empty());
        assert_eq!(fs::read(folder.path().join(format!("{FILE}.unread"))).unwrap(), b"{\"ses", "put aside, never written over");
    }

    #[test]
    fn an_older_write_never_replaces_a_newer_one() {
        let folder = tempfile::tempdir().unwrap();
        let disk = Disk { folder: folder.path().join("desktop"), written: Mutex::new(0) };
        disk.write(2, b"new").unwrap();
        disk.write(1, b"old").unwrap();
        assert_eq!(fs::read(disk.folder.join(FILE)).unwrap(), b"new");
    }
}
