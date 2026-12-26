//! What a conversation's agent changed that isn't in its folder's files, taken back with its
//! messages and put back by Redo. What isn't the agents' part (a bot's job, its wake-ups, the
//! settings) is attached (`OwnChanges`); this is what that needs to know of the conversation: how
//! it stands, what its messages say, and a bot's memory from before each of its turns.
//!
//! A bot's memory is kept as its text files are, by their contents, in the conversation's `memory`
//! folder; which it had around each turn is in `agent.json` (`memoryNotes`), as the snapshots of
//! its repository are.

use super::{SessionStore, TRANSCRIPT, read_agent, snapshot_notes::Note, whose_files};
use futures_util::future::BoxFuture;
use kuvo_store::{files, sqlite};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// In `agent.json`.
pub(super) const NOTES: &str = "memoryNotes";
/// In the conversation's folder.
const KEPT: &str = "memory";
/// A memory file larger than this stays as it is.
const LARGEST: u64 = 1024 * 1024;
const MOST: usize = 1000;

pub(super) type Lines = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

/// A conversation whose messages are taken back or brought back by whoever holds this, and by
/// nobody else: Undo, Redo and an edit hold it from their first step to their last, as what
/// finishes one cut short does. Another would take one half done for one that was stopped.
pub struct Rewinding {
    session: String,
    _line: tokio::sync::OwnedMutexGuard<()>,
}

impl Rewinding {
    pub fn session(&self) -> &str {
        &self.session
    }
}

/// What stays of what its agent changed, as the person is told.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Stays {
    /// The names of what someone else may have changed.
    pub names: Vec<String>,
    /// What stays for another reason, each a sentence of its own.
    pub said: Vec<String>,
}

/// Takes back what a conversation's agent changed outside its folder. Both keep what they do
/// before they do it, so one cut short is finished by `settle` when Kuvo runs again.
pub trait OwnChanges: Send + Sync {
    /// Takes back what it changed since a message, the newest first. What stays.
    fn take_back<'a>(&'a self, line: &'a Rewinding, going: Going) -> BoxFuture<'a, io::Result<Stays>>;
    /// Makes that go with how the conversation stands: put back once its messages are there again,
    /// and let go for good with them. What stays, where the person is told of it
    /// (`told`); otherwise what can't be put back now is tried again.
    fn settle<'a>(&'a self, line: &'a Rewinding, told: bool) -> BoxFuture<'a, io::Result<Stays>>;
}

/// How a conversation that was taken back to a message stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stands {
    /// It's taken back to this message, and Redo brings its messages back.
    TakenBack(String),
    /// Its messages are there.
    There,
    /// They're gone, or the conversation is.
    Gone,
}

/// A conversation on its way back to the message `cut`.
#[derive(Clone)]
pub struct Going {
    pub session: String,
    pub cut: String,
    /// When that message came.
    pub at: Option<u64>,
    after: Vec<String>,
    store: SessionStore,
}

/// A file of a bot's memory that goes back: what it is, and what it was (none: not there).
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFile {
    /// The bot's folder.
    pub bot: PathBuf,
    pub path: PathBuf,
    pub is: Option<Vec<u8>>,
    pub was: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Memory {
    pub files: Vec<MemoryFile>,
    /// Those someone else changed too, by their names in the bot's folder.
    pub stay: Vec<String>,
}

impl Going {
    /// Where the agent or its tools first said each of `words` (regular expressions): true in what
    /// goes, false in what stays. One said nowhere isn't there. (However many they are, the
    /// conversation is read once.)
    pub async fn said(&self, words: Vec<String>) -> io::Result<BTreeMap<String, bool>> {
        let folder = self.store.folder(&self.session).ok_or(ErrorKind::NotFound)?;
        let cut = self.cut.clone();
        tokio::task::spawn_blocking(move || {
            let mut said = BTreeMap::new();
            let db = folder.join(TRANSCRIPT);
            // (An older release's transcript, not taken into the database yet, says nothing here.)
            if words.is_empty() || !db.try_exists()? {
                return Ok(said);
            }
            let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
            let looked_for = regex::bytes::RegexSetBuilder::new(&words).unicode(false).size_limit(64 * 1024 * 1024).build().map_err(io::Error::other)?;
            let mut found = db.prepare(
                "SELECT position >= (SELECT position FROM message WHERE id=?1), body FROM message ORDER BY position",
            ).map_err(io::Error::other)?;
            let mut rows = found.query([&cut]).map_err(io::Error::other)?;
            while let Some(row) = rows.next().map_err(io::Error::other)? {
                let body = row.get_ref(1).map_err(io::Error::other)?.as_bytes().map_err(io::Error::other)?;
                let here: Vec<&String> = looked_for.matches(body).into_iter().map(|at| &words[at]).filter(|word| !said.contains_key(*word)).collect();
                if here.is_empty() || serde_json::from_slice::<Kind>(body)?.kind != "assistant" {
                    continue;
                }
                let goes: bool = row.get(0).map_err(io::Error::other)?;
                said.extend(here.into_iter().map(|word| (word.clone(), goes)));
                if said.len() == words.len() {
                    break;
                }
            }
            Ok(said)
        }).await?
    }

    /// What of its bot's memory goes back with its messages. `already`: what each file was that an
    /// Undo before this one has put back, where that's still how it is.
    pub async fn memory(&self, already: &BTreeMap<PathBuf, Option<Vec<u8>>>) -> io::Result<Memory> {
        let store = &self.store;
        let Some(bot) = store.memory_of(&self.session).await? else { return Ok(Memory::default()) };
        store.close_memory(&self.session, true).await?;
        let agent = store.snapshot_agent(&self.session).await?;
        let notes = notes(&agent);
        let kept = store.kept_memory(&self.session)?;
        let turns: Vec<Note> = self.after.iter().filter_map(|id| notes.turns.get(id)).cloned().collect();
        let before = match notes.turns.get(&self.cut) {
            // (It changed nothing until the first that's noted.)
            None if self.at.is_some_and(|at| notes.tells(at)) => turns.first(),
            note => note,
        };
        let Some(before) = before.and_then(|note| note.before.clone()) else { return Ok(Memory::default()) };
        let already = already.clone();
        tokio::task::spawn_blocking(move || {
            let mut now = files_of(&bot, &kept)?;
            for (path, was) in already {
                let Some(name) = name_in(&bot, &path) else { continue };
                match was {
                    Some(was) => now.insert(name, keep(&kept, &was)?),
                    None => now.remove(&name),
                };
            }
            let before = listed(&kept, &before)?;
            let mut theirs: BTreeSet<String> = turns.iter().filter_map(|note| note.files.as_ref()).flatten().cloned().collect();
            let mut stay: BTreeSet<String> = turns.iter().flat_map(|note| &note.others).cloned().collect();
            for (at, note) in turns.iter().enumerate() {
                let (Some(after), Some(until)) = (&note.after, note.until) else {
                    // (What it changed isn't known: whatever's different stays.)
                    stay.extend(differing(&before, &now));
                    continue;
                };
                let after = listed(&kept, after)?;
                let next = turns[at + 1..].iter().find(|next| next.before.is_some());
                let since = match next {
                    Some(next) if next.at.is_some_and(|at| at < until) => continue,
                    Some(next) => differing(&after, &listed(&kept, next.before.as_deref().unwrap_or_default())?),
                    None => differing(&after, &now),
                };
                stay.extend(since.into_iter().filter(|path| theirs.contains(path)));
            }
            theirs.retain(|path| !stay.contains(path));
            let mut memory = Memory::default();
            for name in theirs {
                let (is, was) = (now.get(&name), before.get(&name));
                if is == was {
                    continue;
                }
                match (contents(&kept, is)?, contents(&kept, was)?) {
                    (Some(is), Some(was)) => memory.files.push(MemoryFile { bot: bot.clone(), path: bot.join(&name), is, was }),
                    // Nothing is overwritten that couldn't be put back.
                    _ => { stay.insert(name); }
                }
            }
            memory.stay = stay.into_iter().filter(|name| before.get(name) != now.get(name)).collect();
            Ok(memory)
        }).await?
    }
}

type Files = BTreeMap<String, String>;

/// A row, by its type alone.
#[derive(Deserialize)]
struct Kind {
    #[serde(default, rename = "type")]
    kind: String,
}

/// What a bot's memory was around its turns. One that changed nothing of it has no note, as most
/// don't: `agent.json` is written several times in every turn.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Notes {
    /// When the first was noted: since then, a turn without a note changed nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
    turns: BTreeMap<String, Note>,
}

impl Notes {
    /// Whether a turn from `at` without a note is known to have changed nothing.
    fn tells(&self, at: u64) -> bool {
        self.since.is_some_and(|since| at >= since) && at >= oldest()
    }
}

fn oldest() -> u64 {
    crate::snapshots::cutoff(crate::turn_projection::now())
}

fn notes(agent: &Map<String, Value>) -> Notes {
    agent.get(NOTES).and_then(|notes| serde_json::from_value(notes.clone()).ok()).unwrap_or_default()
}

/// The conversation is taken back to `cut`: what's kept of the rows `removed` goes too.
pub(super) fn forget_removed(agent: &mut Map<String, Value>, cut: &str, removed: &BTreeSet<&str>) {
    let mut kept = notes(agent);
    if kept.turns.is_empty() {
        return;
    }
    whose_files::ends_at(&mut kept.turns, cut);
    kept.turns.retain(|id, _| !removed.contains(id.as_str()));
    agent.insert(NOTES.into(), json!(kept));
}

fn name_in(bot: &Path, path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path.strip_prefix(bot).ok()?.components().map(|part| part.as_os_str().to_str()).collect();
    Some(parts?.join("/"))
}

/// Keeps `bytes` by what they are, and says what they're kept as.
fn keep(kept: &Path, bytes: &[u8]) -> io::Result<String> {
    let name = hex::encode(Sha256::digest(bytes));
    let file = kept.join(&name);
    if !file.try_exists()? {
        files::create_private_dirs(kept)?;
        files::write_secret(&file, bytes)?;
    }
    Ok(name)
}

/// What a file was, from what's kept: none where it isn't kept, and none inside where it wasn't there.
fn contents(kept: &Path, name: Option<&String>) -> io::Result<Option<Option<Vec<u8>>>> {
    match name {
        None => Ok(Some(None)),
        Some(name) if name.contains(':') => Ok(None),
        Some(name) => Ok(files::read(&kept.join(name))?.map(Some)),
    }
}

/// A bot's memory files as they are now, each kept.
fn files_of(bot: &Path, kept: &Path) -> io::Result<Files> {
    let mut found = Files::new();
    let mut folders = vec![bot.join("memory")];
    let mut look = vec![bot.join("MEMORY.md")];
    while let Some(folder) = folders.pop() {
        if !fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() { folders.push(entry.path()) } else { look.push(entry.path()) }
        }
        if look.len() > MOST {
            return Err(io::Error::other("This bot's memory has too many files to keep for Undo."));
        }
    }
    for file in look {
        let Ok(meta) = fs::symlink_metadata(&file) else { continue };
        let Some(name) = name_in(bot, &file).filter(|_| meta.is_file() || meta.is_symlink()) else { continue };
        let is = if meta.is_symlink() {
            // (What it leads to isn't the bot's memory, so it stays as it is.)
            format!("link:{}", hex::encode(Sha256::digest(fs::read_link(&file)?.as_os_str().as_encoded_bytes())))
        } else if meta.len() > LARGEST {
            // (Only that it's another one is known.)
            let at = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
            format!("large:{}:{}", meta.len(), at.as_millis())
        } else {
            match files::read(&file)? {
                Some(bytes) => keep(kept, &bytes)?,
                None => continue,
            }
        };
        found.insert(name, is);
    }
    Ok(found)
}

fn listed(kept: &Path, list: &str) -> io::Result<Files> {
    files::read_json(&kept.join(list))?.ok_or_else(|| ErrorKind::NotFound.into())
}

fn differing(one: &Files, other: &Files) -> BTreeSet<String> {
    one.keys().chain(other.keys()).filter(|path| one.get(*path) != other.get(*path)).cloned().collect()
}

/// What nothing kept needs any more is removed.
fn tidy(kept: &Path, notes: &BTreeMap<String, Note>) -> io::Result<()> {
    let mut needed = BTreeSet::new();
    for list in notes.values().flat_map(|note| [&note.before, &note.after]).flatten() {
        if needed.insert(list.clone()) {
            needed.extend(listed(kept, list)?.into_values());
        }
    }
    for name in files::list_checked(kept)? {
        if name.to_str().is_none_or(|name| !needed.contains(name)) {
            fs::remove_file(kept.join(name))?;
        }
    }
    Ok(())
}

impl SessionStore {
    pub(crate) fn use_own_changes(&self, own: Arc<dyn OwnChanges>) {
        let _ = self.own.set(own);
    }

    /// The conversations an earlier Kuvo was stopped in while it took back or put back what their
    /// agents changed. None begins a turn before that's settled (`now_settled`).
    pub fn expect_settled(&self, sessions: BTreeSet<String>) {
        self.unsettled.send_replace(sessions);
    }

    pub fn now_settled(&self, id: &str) {
        self.unsettled.send_if_modified(|sessions| sessions.remove(id));
    }

    /// Once nobody else takes this conversation's messages back or brings them back.
    pub async fn rewinding(&self, id: &str) -> Rewinding {
        let line = {
            let mut lines = self.rewinding.lock().expect("rewinding");
            lines.retain(|_, line| Arc::strong_count(line) > 1);
            lines.entry(id.to_owned()).or_default().clone()
        };
        Rewinding { session: id.to_owned(), _line: line.lock_owned().await }
    }

    pub(crate) async fn own_settled(&self, id: &str) {
        let mut unsettled = self.unsettled.subscribe();
        // (However that goes, its turn isn't held for good.)
        let _ = tokio::time::timeout(Duration::from_secs(60), unsettled.wait_for(|held| !held.contains(id))).await;
    }

    /// How the conversation stands that was taken back to `cut`.
    pub async fn stands(&self, line: &Rewinding, cut: &str) -> io::Result<Stands> {
        let id = line.session();
        if self.read(id).await?.is_none() { return Ok(Stands::Gone) }
        // (An edit cut short gives its messages back first.)
        self.recover_edit(line).await?;
        let Some(header) = self.read(id).await? else { return Ok(Stands::Gone) };
        if let Some(revert) = header.into_fields().get("revert").filter(|revert| !revert.is_null()) {
            return Ok(Stands::TakenBack(revert["messageID"].as_str().unwrap_or(cut).to_owned()));
        }
        Ok(if self.has_message(id, cut).await? { Stands::There } else { Stands::Gone })
    }

    /// Takes back what its agent changed outside its folder since `cut`. What stays.
    pub(super) async fn take_back_own(&self, line: &Rewinding, cut: &str) -> io::Result<Stays> {
        let Some(own) = self.own.get() else { return Ok(Stays::default()) };
        let id = line.session();
        let (after, at) = self.from_message(id, cut).await?;
        own.take_back(line, Going { session: id.to_owned(), cut: cut.to_owned(), at, after, store: self.clone() }).await
    }

    /// (It's settled again when Kuvo starts, where it can't be now.)
    pub(super) async fn settle_own(&self, line: &Rewinding, told: bool) -> Stays {
        let Some(own) = self.own.get() else { return Stays::default() };
        own.settle(line, told).await.unwrap_or_else(|error| {
            eprintln!("Kuvo could not settle what the agent of {} changed: {error}", line.session());
            Stays { names: vec!["what the bot changed about itself".into()], ..Stays::default() }
        })
    }

    fn kept_memory(&self, id: &str) -> io::Result<PathBuf> {
        Ok(self.folder(id).ok_or(ErrorKind::NotFound)?.join(KEPT))
    }

    /// The folder of the bot whose conversation this is.
    async fn memory_of(&self, id: &str) -> io::Result<Option<PathBuf>> {
        if !self.root.ends_with("agents/sessions") {
            return Ok(None);
        }
        let Some(home) = self.root.parent().and_then(Path::parent).map(Path::to_owned) else { return Ok(None) };
        let Some(header) = self.read(id).await?.filter(|header| header.parent().is_none()) else { return Ok(None) };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            crate::bot_memory::bot_folder(&home, &id, &header.into_fields()).map(|folder| crate::snapshots::canonical(&folder)).transpose()
        }).await?
    }

    /// Notes what a bot's memory is where `messages` stand.
    pub(crate) async fn keep_memory(&self, id: &str, messages: Vec<String>) -> io::Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let Some(bot) = self.memory_of(id).await? else { return Ok(()) };
        let kept = self.kept_memory(id)?;
        let at = crate::turn_projection::now();
        let list = tokio::task::spawn_blocking(move || keep_now(&bot, &kept)).await?;
        let note = match list {
            Ok(before) => Note::begun(before, at),
            Err(error) => {
                eprintln!("Kuvo could not keep a bot's memory from before a message in {id}: {error}");
                // (Said: one without a note changed nothing.)
                Note::unknown(at)
            }
        };
        self.snapshot_edit(id, move |agent| {
            let mut all = notes(agent);
            all.since.get_or_insert(at);
            all.turns.extend(messages.into_iter().map(|message| (message, note.clone())));
            agent.insert(NOTES.into(), json!(all));
        }).await
    }

    /// The turn is over: what of its bot's memory it changed is noted. `known`: how the memory is
    /// now is how the turn left it.
    pub(crate) async fn close_memory(&self, id: &str, known: bool) -> io::Result<()> {
        let mut open: Vec<(String, Note)> = notes(&self.snapshot_agent(id).await?).turns.into_iter().filter(|(_, note)| note.is_open()).collect();
        if open.is_empty() {
            return Ok(());
        }
        let kept = self.kept_memory(id)?;
        // (Memory that can't be read stays as it is: nothing else waits for it.)
        if !known || !self.note_memory(id, &kept, &mut open).await.unwrap_or_else(|error| {
            eprintln!("Kuvo could not note what a bot's memory became in {id}: {error}");
            false
        }) {
            for (_, note) in &mut open {
                note.fail();
            }
        }
        // (Several messages read in one turn: only together, as what one of them left can be what
        // the next had.)
        let quiet = open.iter().all(|(_, note)| note.after.is_some() && note.after == note.before && note.others.is_empty());
        self.mutate_existing(id, move |folder| {
            let mut agent = read_agent(folder)?;
            let mut all = notes(&agent);
            for (message, note) in open {
                // (The first one's message is from just before `since`.)
                if quiet && note.at != all.since { all.turns.remove(&message); } else { all.turns.insert(message, note); }
            }
            all.turns.retain(|_, note| note.at.is_some_and(|at| at >= oldest()));
            agent.insert(NOTES.into(), json!(all));
            files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            if let Err(error) = tidy(&kept, &all.turns) {
                eprintln!("Kuvo could not tidy a bot's memory kept for Undo: {error}");
            }
            Ok(())
        }).await.map(drop)
    }

    /// Notes what the turns of `open` made of the bot's memory. False: there's no such bot any more.
    async fn note_memory(&self, id: &str, kept: &Path, open: &mut [(String, Note)]) -> io::Result<bool> {
        let Some(bot) = self.memory_of(id).await? else { return Ok(false) };
        let until = crate::turn_projection::now();
        let messages = open.iter().map(|(message, _)| message.clone()).collect();
        let since = open.iter().filter_map(|(_, note)| note.at).min().unwrap_or(0);
        let work = self.at_work(id, messages, bot.clone(), since).await?;
        let (top, into) = (bot.clone(), kept.to_owned());
        let after = tokio::task::spawn_blocking(move || keep_now(&top, &into)).await??;
        for (_, note) in open {
            let (from, to, before) = (kept.to_owned(), after.clone(), note.before.clone().unwrap_or_default());
            let paths = tokio::task::spawn_blocking(move || Ok::<_, io::Error>(differing(&listed(&from, &before)?, &listed(&from, &to)?))).await??;
            let split = whose_files::split(bot.clone(), paths.into_iter().collect(), note.at.unwrap_or(0), work.clone()).await?;
            note.files = Some(split.agents);
            note.others = split.others;
            note.after = Some(after.clone());
            note.until = Some(until);
        }
        Ok(true)
    }
}

fn keep_now(bot: &Path, kept: &Path) -> io::Result<String> {
    keep(kept, &serde_json::to_vec(&files_of(bot, kept)?)?)
}
