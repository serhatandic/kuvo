//! What was said in this computer's conversations, kept for the search in one SQLite file: each
//! one's text, and which of its trigrams each has. All of it is made of the conversations, so a
//! file that's missing, damaged or another version's is made again, in the background and one
//! conversation at a time (`keep_search_words`).
//!
//! A deleted conversation's words leave the file and its log at once.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

use kuvo_os::{threads::off_runtime, timer_fires::{self, Timer}};
use kuvo_store::sqlite;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use tokio::sync::Notify;

use crate::{
    AgentSessionSource, Engine,
    search::{Listed, fold, read_text, searched},
};

/// Goes up with any change of `SCHEMA`, `fold`, `indexed` or what's searched of a conversation.
pub(crate) const VERSION: u32 = 1;
pub(crate) const SCHEMA: &str = "
    CREATE TABLE conversation (n INTEGER PRIMARY KEY AUTOINCREMENT, session TEXT NOT NULL UNIQUE, updated INTEGER NOT NULL);
    CREATE TABLE words (n INTEGER PRIMARY KEY, text TEXT NOT NULL);
    CREATE VIRTUAL TABLE trigrams USING fts5(folded, content='', columnsize=0, detail=none, tokenize='trigram case_sensitive 1');
    INSERT INTO trigrams (trigrams, rank) VALUES ('secure-delete', 1);
";
const BUSY: Duration = Duration::from_secs(5);
/// Trigrams asked for at once: a longer text is found by some of its own, then compared.
const MOST_TRIGRAMS: usize = 32;

/// The first round waits this long after the box answers.
const FIRST: Duration = Duration::from_secs(20);
/// The background reads a conversation once it hasn't changed for this long: a long one at work all
/// day would be read again and again with nobody searching. Until then a search reads it.
pub(crate) const SETTLED: Duration = Duration::from_secs(10 * 60);
/// The same words asked for again within this are the same search, going on.
const SAME_SEARCH: Duration = Duration::from_secs(60);
/// How much longer than it worked the background rests after each conversation, and at most.
const REST: u32 = 3;
const MOST_REST: Duration = Duration::from_secs(10);
/// How often one that's busy is waited for, and when it's tried again.
const TRIES: u32 = 3;
const RETRY: Duration = Duration::from_secs(60);

/// What's kept of a conversation, its text aside.
pub(crate) struct Kept {
    pub(crate) n: i64,
    pub(crate) updated: u64,
}

pub(crate) struct SearchWords {
    file: PathBuf,
    /// Where releases before this file kept a JSON file for each conversation.
    old: PathBuf,
    held: Mutex<Option<Connection>>,
    /// Something deleted may still be in the log, as another process was reading it.
    log_left: AtomicBool,
    told: AtomicBool,
    reads: Mutex<Reads>,
    wake: Notify,
    /// Only a rental subscribes. Keep at most a few old texts until the next publication,
    /// so inserting a turn before the tool steps need not send either part again.
    pub(crate) rounds: tokio::sync::watch::Sender<()>,
    pub(crate) previous: Mutex<HashMap<String, (u64, String)>>,
}

/// The reads on their way, so one that began before its conversation was deleted keeps nothing.
#[derive(Default)]
struct Reads {
    next: u64,
    open: usize,
    gone: HashMap<String, u64>,
    /// Those that couldn't be read, as they were then, and how often it was tried.
    failed: HashMap<String, (u64, u32)>,
    /// When those kept lately were read.
    read: HashMap<String, Instant>,
    /// The words of searches that aren't complete yet: when each was first asked for, and last.
    searches: HashMap<String, (Instant, Instant)>,
    /// When a search began that misses some: the next round reads those at work too, once since.
    asked: Option<Instant>,
    /// Deleted ones still to be taken out.
    leaving: Vec<String>,
}

pub(crate) struct Reading {
    began: u64,
    at: Instant,
    words: Arc<SearchWords>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        let mut reads = self.words.reads();
        reads.open -= 1;
        if reads.open == 0 {
            reads.gone.clear();
        }
    }
}

pub(crate) fn all(db: &Connection) -> rusqlite::Result<HashMap<String, Kept>> {
    let mut rows = db.prepare_cached("SELECT session, n, updated FROM conversation")?;
    rows.query_map([], |row| Ok((row.get(0)?, Kept { n: row.get(1)?, updated: row.get::<_, i64>(2)? as u64 })))?.collect()
}

/// The text of `session`, kept as `n`. (Numbers start again in a file that's begun anew.)
pub(crate) fn text(db: &Connection, session: &str, n: i64) -> rusqlite::Result<Option<String>> {
    db.prepare_cached("SELECT text FROM words JOIN conversation USING (n) WHERE n = ?1 AND session = ?2")?
        .query_row(params![n, session], |row| row.get(0))
        .optional()
}

/// Those that may have `wanted` (folded): each has its trigrams, though maybe not beside each
/// other. None where it's too short to have one, so any may.
pub(crate) fn likely(db: &Connection, wanted: &str) -> rusqlite::Result<Option<HashSet<i64>>> {
    let letters: Vec<_> = wanted.chars().collect();
    let trigrams: BTreeSet<String> = letters.windows(3).map(|three| three.iter().collect()).collect();
    if trigrams.is_empty() || wanted.contains('\0') {
        return Ok(None);
    }
    let asked: Vec<_> = trigrams
        .iter()
        .step_by(trigrams.len().div_ceil(MOST_TRIGRAMS))
        .map(|three| format!("\"{}\"", three.replace('"', "\"\"")))
        .collect();
    let mut rows = db.prepare_cached("SELECT rowid FROM trigrams WHERE trigrams MATCH ?1")?;
    rows.query_map([asked.join(" AND ")], |row| row.get(0))?.collect::<Result<_, _>>().map(Some)
}

/// A text as its trigrams are taken. (SQLite's reading of one ends at a zero.)
fn indexed(text: &str) -> String {
    fold(text).replace('\0', "\u{1}")
}

fn save(db: &mut Connection, session: &str, updated: u64, text: &str) -> rusqlite::Result<Option<(u64, String)>> {
    let change = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let previous = save_row(&change, session, updated, text)?;
    change.commit()?;
    Ok(previous)
}

pub(crate) fn save_row(change: &Connection, session: &str, updated: u64, text: &str) -> rusqlite::Result<Option<(u64, String)>> {
    let mut previous = None;
    let kept: Option<(i64, u64)> = change
        .query_row("SELECT n,updated FROM conversation WHERE session = ?1", [session], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)? as u64))
        })
        .optional()?;
    let n = match kept {
        Some((n, at)) => {
            change.execute("UPDATE conversation SET updated = ?2 WHERE n = ?1", params![n, updated as i64])?;
            let was = self::text(change, session, n)?;
            if was.as_deref() == Some(text) {
                return Ok(was.map(|words| (at, words)));
            }
            if let Some(was) = was {
                take_out(change, n, &was)?;
                previous = Some((at, was));
            }
            n
        }
        None => {
            change.execute("INSERT INTO conversation (session, updated) VALUES (?1, ?2)", params![session, updated as i64])?;
            change.last_insert_rowid()
        }
    };
    change.execute("INSERT INTO words (n, text) VALUES (?1, ?2)", params![n, text])?;
    change.execute("INSERT INTO trigrams (rowid, folded) VALUES (?1, ?2)", params![n, indexed(text)])?;
    Ok(previous)
}

fn take_out(db: &Connection, n: i64, text: &str) -> rusqlite::Result<()> {
    db.execute("INSERT INTO trigrams (trigrams, rowid, folded) VALUES ('delete', ?1, ?2)", params![n, indexed(text)])?;
    db.execute("DELETE FROM words WHERE n = ?1", [n])?;
    Ok(())
}

/// False: they're out, but something of them may be left in the log.
fn remove(db: &mut Connection, sessions: &[String]) -> rusqlite::Result<bool> {
    let change = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let any = remove_rows(&change, sessions)?;
    change.commit()?;
    if any { sqlite::empty_log(db) } else { Ok(true) }
}

pub(crate) fn remove_rows(change: &Connection, sessions: &[String]) -> rusqlite::Result<bool> {
    let mut any = false;
    for session in sessions {
        let kept: Option<i64> =
            change.query_row("SELECT n FROM conversation WHERE session = ?1", [session], |row| row.get(0)).optional()?;
        let Some(n) = kept else { continue };
        if let Some(was) = text(change, session, n)? {
            take_out(change, n, &was)?;
        }
        change.execute("DELETE FROM conversation WHERE n = ?1", [n])?;
        any = true;
    }
    Ok(any)
}

impl SearchWords {
    pub(crate) fn at(home: &Path) -> Self {
        Self {
            file: home.join("search-index").join("conversations.sqlite"),
            old: home.join("search"),
            held: Mutex::default(),
            log_left: AtomicBool::new(false),
            told: AtomicBool::new(false),
            reads: Mutex::default(),
            wake: Notify::new(),
            rounds: tokio::sync::watch::Sender::new(()),
            previous: Mutex::default(),
        }
    }

    fn reads(&self) -> MutexGuard<'_, Reads> {
        self.reads.lock().expect("search reads")
    }

    /// When the search for `wanted` began, which this may go on with. It's complete once it has all
    /// that was said until then: several long ones at work may change faster than they're read.
    pub(crate) fn search_begins(&self, wanted: &str) -> Instant {
        let (now, searches) = (Instant::now(), &mut self.reads().searches);
        searches.retain(|_, (_, last)| last.elapsed() < SAME_SEARCH);
        let (first, last) = searches.entry(wanted.to_owned()).or_insert((now, now));
        *last = now;
        *first
    }

    /// `missed`: some weren't read since it `began`. The background reads them, now.
    pub(crate) fn search_ends(&self, wanted: &str, began: Instant, missed: bool) {
        if missed {
            self.ask(began);
            self.wake();
        } else {
            self.reads().searches.remove(wanted);
        }
    }

    fn ask(&self, began: Instant) {
        let asked = &mut self.reads().asked;
        *asked = (*asked).max(Some(began));
    }

    pub(crate) fn is_read_since(&self, session: &str, began: Instant) -> bool {
        self.reads().read.get(session).is_some_and(|at| *at >= began)
    }

    /// Has the background look again, now.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn read_begins(self: &Arc<Self>) -> Reading {
        let mut reads = self.reads();
        reads.open += 1;
        reads.next += 1;
        Reading { began: reads.next, at: Instant::now(), words: self.clone() }
    }

    /// It couldn't be read as it is now. `lasting`: nor would it be another time.
    pub(crate) fn failed(&self, session: &str, updated: u64, lasting: bool) {
        let mut reads = self.reads();
        let (at, tries) = reads.failed.entry(session.to_owned()).or_default();
        if *at != updated {
            (*at, *tries) = (updated, 0);
        }
        *tries = if lasting { u32::MAX } else { tries.saturating_add(1) };
    }

    /// How often it couldn't be read as it is now.
    fn tries(&self, session: &str, updated: u64) -> u32 {
        self.reads().failed.get(session).filter(|(at, _)| *at == updated).map_or(0, |(_, tries)| *tries)
    }

    /// Whether a search does without it, rather than say there may be more.
    pub(crate) fn is_unreadable(&self, session: &str, updated: u64) -> bool {
        self.tries(session, updated) >= TRIES
    }

    /// Says why nothing can be kept, once until it goes again.
    pub(crate) fn tell(&self, error: &io::Error) {
        if !self.told.swap(true, Ordering::Relaxed) {
            eprintln!("Kuvo couldn't keep what the search reads: {error}");
        }
    }

    /// `work` with the file, opened by the first who needs it and begun anew where it's damaged.
    pub(crate) fn with<T>(&self, mut work: impl FnMut(&mut Connection) -> rusqlite::Result<T>) -> io::Result<T> {
        let mut held = self.held.lock().unwrap_or_else(|poisoned| {
            self.held.clear_poison();
            let mut held = poisoned.into_inner();
            *held = None;
            held
        });
        let mut again = true;
        loop {
            let db = match &mut *held {
                Some(db) => db,
                none => none.insert(sqlite::open_derived(&self.file, BUSY, VERSION, SCHEMA).map_err(io::Error::other)?),
            };
            match work(db) {
                Err(error) if again && sqlite::is_damaged(&error) => {
                    again = false;
                    if let Some(db) = held.take() { sqlite::remove_damaged(&self.file, db)?; }
                    self.wake();
                }
                done => return done.map_err(io::Error::other),
            }
        }
    }
}

impl SearchWords {
    fn forget(&self, sessions: &[String]) -> io::Result<()> {
        if self.rounds.receiver_count() != 0 {
            let mut held = self.previous.lock().unwrap();
            for id in sessions { held.remove(id); }
        }
        if self.file.try_exists()? && !self.with(|db| remove(db, sessions))? {
            self.log_left.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Takes away what older releases kept of any but `looked` (none: all of it).
    fn forget_old(&self, looked: Option<&HashSet<String>>) -> io::Result<()> {
        let files = match std::fs::read_dir(&self.old) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            files => files?,
        };
        let Some(looked) = looked else { return std::fs::remove_dir_all(&self.old) };
        for file in files {
            let file = file?;
            let name = file.file_name();
            let session = name.to_str().and_then(|name| name.strip_suffix(".json")?.split_once('.'));
            if session.is_none_or(|(place, session)| place != "agents" || !looked.contains(session)) {
                let _ = std::fs::remove_file(file.path());
            }
        }
        Ok(())
    }
}

impl Engine {
    /// The conversation's text, where what's kept is of `updated`.
    pub(crate) async fn kept_words(&self, session: &str, updated: u64, quiet: bool) -> io::Result<Option<String>> {
        let (engine, session) = (self.clone(), session.to_owned());
        off_runtime(quiet, move || {
            engine.search_words.with(|db| {
                let kept: Option<(i64, i64)> = db
                    .prepare_cached("SELECT n, updated FROM conversation WHERE session = ?1")?
                    .query_row([&session], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()?;
                kept.filter(|(_, at)| *at as u64 == updated).map_or(Ok(None), |(n, _)| text(db, &session, n))
            })
        })
        .await?
    }

    /// Keeps the conversation's text, unless it was deleted since it was read. The text again, and
    /// whether that went well.
    pub(crate) async fn keep_words(
        &self,
        session: &str,
        updated: u64,
        text: String,
        reading: Reading,
        quiet: bool,
    ) -> io::Result<(String, bool)> {
        let (engine, session) = (self.clone(), session.to_owned());
        off_runtime(quiet, move || {
            let words = &engine.search_words;
            let kept = words.with(|db| {
                // (Said before a deletion takes it out, so one or the other sees it.)
                if words.reads().gone.get(&session).is_some_and(|gone| *gone > reading.began) {
                    return Ok(());
                }
                let previous = save(db, &session, updated, &text)?;
                if words.rounds.receiver_count() != 0 && let Some(previous) = previous {
                    let mut held = words.previous.lock().unwrap();
                    if held.values().map(|(_, text)| text.len()).sum::<usize>() + previous.1.len() <= 4_000_000 && held.len() < 256 {
                        held.entry(session.clone()).or_insert(previous);
                    }
                }
                Ok(())
            });
            {
                let mut reads = words.reads();
                reads.failed.remove(&session);
                reads.read.retain(|_, at| at.elapsed() < SETTLED);
                if kept.is_ok() {
                    reads.read.insert(session, reading.at);
                }
            }
            // (Held until here, also where whoever asked for it left meanwhile.)
            drop(reading);
            match &kept {
                Ok(()) => words.told.store(false, Ordering::Relaxed),
                Err(error) => words.tell(error),
            }
            (text, kept.is_ok())
        })
        .await
    }

    /// The conversation isn't here any more: takes its words out of what's kept, right after.
    pub(crate) fn forget_words(&self, session: &str) {
        let words = &self.search_words;
        {
            let mut reads = words.reads();
            reads.next += 1;
            let now = reads.next;
            if reads.open > 0 {
                reads.gone.insert(session.to_owned(), now);
            }
            reads.failed.remove(session);
            reads.leaving.push(session.to_owned());
        }
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            let words = &engine.search_words;
            loop {
                // (Many deleted at once go a few at a time, by one of these.)
                let some: Vec<_> = {
                    let leaving = &mut words.reads().leaving;
                    let few = leaving.len().min(8);
                    leaving.drain(..few).collect()
                };
                if some.is_empty() {
                    return;
                }
                for place in ["agents", "engine"] {
                    for session in &some {
                        let _ = std::fs::remove_file(words.old.join(format!("{place}.{session}.json")));
                    }
                }
                if let Err(error) = words.forget(&some) {
                    eprintln!("Kuvo couldn't take a deleted conversation out of what the search reads: {error}");
                }
                let _ = words.rounds.send(());
                // (Its subagents' go with it.)
                words.wake();
            }
        });
    }

    /// Keeps what the search reads as the conversations are, for as long as the box runs: a round
    /// after it started, as soon as a search finds some missing, and a while after some changed.
    /// Each conversation is kept as it's read, so a restart goes on from there.
    pub async fn keep_search_words(&self) {
        let words = &self.search_words;
        let Some(source) = self.agent_sessions.get().cloned() else { return };
        let mut changes = source.message_changes();
        tokio::select! {
            () = words.wake.notified() => {}
            () = tokio::time::sleep(FIRST) => timer_fires::fired(Timer::SearchWords),
        }
        loop {
            if let Some(changes) = &mut changes {
                changes.borrow_and_update();
            }
            let again = match self.words_round(source.as_ref()).await {
                Ok(Round::Done { again }) => {
                    let _ = words.rounds.send(());
                    again
                }
                Ok(Round::Woken) => continue,
                Err(error) => {
                    eprintln!("Kuvo couldn't finish what the search reads: {error}");
                    None
                }
            };
            let changed = async {
                let ended = match &mut changes {
                    Some(changes) => changes.changed().await.is_err(),
                    None => true,
                };
                if ended {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(SETTLED).await;
                timer_fires::fired(Timer::SearchWords);
            };
            tokio::select! {
                () = words.wake.notified() => {}
                () = changed => {}
                () = tokio::time::sleep(again.unwrap_or_default()), if again.is_some() => timer_fires::fired(Timer::SearchWords),
            }
        }
    }

    /// Takes out what isn't here any more, then reads what's missing.
    async fn words_round(&self, source: &dyn AgentSessionSource) -> io::Result<Round> {
        let engine = self.clone();
        let kept = off_runtime(true, move || engine.search_words.with(|db| all(db))).await??;
        // (Shared with the session list: nothing is read or copied for it.)
        let headers: Vec<_> = source.listing().await?.into_iter().map(|row| row.header).collect();
        let listed: Vec<_> = headers.iter().map(|header| Listed::of(header)).collect();
        let order: Vec<_> = searched(&listed).into_iter().flat_map(|(top, children)| [top].into_iter().chain(children)).collect();

        // Deleted while the box didn't run, or not searched any more.
        let looked: HashSet<_> = order.iter().map(|at| listed[*at].id).collect();
        let here: HashSet<_> = listed.iter().map(|row| row.id).collect();
        let mut gone = Vec::new();
        for session in kept.keys().filter(|session| !looked.contains(session.as_str())) {
            // (The list leaves out one it couldn't read.)
            if here.contains(session.as_str()) || matches!(source.session(session).await, Ok(None)) {
                gone.push(session.clone());
            }
        }
        for some in gone.chunks(8) {
            let (engine, some) = (self.clone(), some.to_vec());
            off_runtime(true, move || engine.search_words.forget(&some)).await??;
        }

        if !gone.is_empty() {
            let _ = self.search_words.rounds.send(());
        }
        let looked = looked.into_iter().map(str::to_owned).collect();
        let engine = self.clone();
        let mut left = off_runtime(true, move || {
            let words = &engine.search_words;
            words.forget_old(Some(&looked))?;
            if words.log_left.load(Ordering::Relaxed) {
                words.log_left.store(!words.with(|db| sqlite::empty_log(db))?, Ordering::Relaxed);
            }
            io::Result::Ok(words.log_left.load(Ordering::Relaxed))
        })
        .await??;

        let asked = self.search_words.reads().asked.take();
        let mut at_work: Option<Duration> = None;
        let mut last_notice = Instant::now();
        for at in order {
            let row = &listed[at];
            let kept = kept.get(row.id);
            let settles = Duration::from_millis(row.updated).saturating_add(SETTLED).saturating_sub(Duration::from_millis(kuvo_store::now_ms_u64()));
            // An explicit search can index it early. A rental must still publish it once settled.
            if !settles.is_zero() && self.search_words.rounds.receiver_count() != 0 {
                at_work = Some(at_work.map_or(settles, |first| first.min(settles)));
            }
            if kept.is_some_and(|kept| kept.updated == row.updated) || self.search_words.tries(row.id, row.updated) == u32::MAX {
                continue;
            }
            if !settles.is_zero() && asked.is_none_or(|began| kept.is_some() && self.search_words.is_read_since(row.id, began)) {
                at_work = Some(at_work.map_or(settles, |first| first.min(settles)));
                continue;
            }
            let began = Instant::now();
            let header = Value::Object(headers[at].as_ref().clone());
            match read_text(self, source, &header, true).await {
                // (No room for it, say: nor for the next.)
                Some(read) if !read.kept => return Ok(Round::Done { again: None }),
                Some(_) => {
                    // The first index can take longer than the sandbox stays awake.
                    if last_notice.elapsed() >= Duration::from_secs(5) {
                        let _ = self.search_words.rounds.send(());
                        last_notice = Instant::now();
                    }
                }
                None => left |= !self.search_words.is_unreadable(row.id, row.updated),
            }
            tokio::select! {
                () = self.search_words.wake.notified() => {
                    asked.into_iter().for_each(|began| self.search_words.ask(began));
                    return Ok(Round::Woken);
                }
                () = tokio::time::sleep((began.elapsed() * REST).min(MOST_REST)) => timer_fires::fired(Timer::SearchWordsRest),
            }
        }
        if left {
            return Ok(Round::Done { again: Some(RETRY) });
        }
        let engine = self.clone();
        off_runtime(true, move || engine.search_words.forget_old(None)).await??;
        Ok(Round::Done { again: at_work.map(|first| first.max(RETRY)) })
    }
}

/// How a round of the background ended.
enum Round {
    /// With everything it could read. `again`: when there's more to read, though nothing changes.
    Done { again: Option<Duration> },
    /// Early, as there's news: it begins again with the conversations as they are now.
    Woken,
}

#[cfg(test)]
#[path = "search_words_tests.rs"]
mod tests;
