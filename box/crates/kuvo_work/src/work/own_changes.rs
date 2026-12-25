//! What an agent changed about itself goes with the messages it changed it in: what had an Undo
//! there (its job, name, personality or model, a setting, a skill), its memory, and what it
//! did to its wake-ups and watches (set, canceled, added a note to). Redo brings all of it back. What
//! someone else changed since stays, and is named.
//!
//! What's taken back is written down first (`run/undone/<session>.json`), and how far each of it
//! is, so one cut short is finished when Kuvo starts again: which way, the conversation itself says
//! (`Stands`). What was taken back once isn't again: whatever it is later is someone's own.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use kuvo_agents::session_store::{Going, Memory, MemoryFile, OwnChanges, Rewinding, SessionStore, Stands, Stays};
use kuvo_services::proposals::{DoneAtOnce, Proposals};
use kuvo_store::{files, wakes::{self as kept, Canceled}};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::wakes::{Wakes, passed, summary_of};

const VERSION: u32 = 1;
/// What waits for more than this computer, or couldn't be put back (another computer is away, the
/// app isn't open), is tried again after these. Then it stays.
const AGAIN: [u64; 6] = [10, 30, 60, 120, 300, 600];
/// How long each of it may take then, as an Undo in that conversation waits for it.
const ANSWERS: Duration = Duration::from_secs(10);

/// How what was taken back is put back.
#[derive(Clone, Copy, PartialEq)]
enum Try {
    /// Nobody is told and a turn may wait: only what needs nothing but this computer.
    Now,
    Again,
    /// Again, and what can't be then stays.
    Last,
    /// The person is told what stays.
    Told,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Undone {
    version: u32,
    /// The message it was taken back to.
    cut: String,
    /// The newest first.
    changes: Vec<Item<DoneAtOnce>>,
    memory: Vec<Item<Kept>>,
    wakes: Vec<Item<Set>>,
    /// What it did to others of them, the newest first.
    #[serde(default)]
    did: Vec<Item<kept::Undo>>,
}

/// One thing that goes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Item<T> {
    #[serde(flatten)]
    what: T,
    /// The message the Undo that took it went back to: one can go further back than the one before.
    cut: String,
    #[serde(default)]
    how: How,
    /// What taking it back answered, for putting it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<Value>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum How {
    #[default]
    ToDo,
    /// It may be taken back, where Kuvo was stopped at it.
    Doing,
    TakenBack,
    /// Someone else changed it, or had put it back already, or it couldn't be: Redo leaves it too.
    Left,
}

impl<T> Item<T> {
    fn new(what: T, cut: &str) -> Self {
        Self { what, cut: cut.to_owned(), how: How::ToDo, left: None }
    }

    /// Redo puts it back.
    fn ours(&self) -> bool {
        matches!(self.how, How::Doing | How::TakenBack)
    }
}

/// A memory file: what it was before Undo (`is`), before the last one of several (`from`), and what
/// Undo makes it (`was`). None: not there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// The bot's folder.
    bot: PathBuf,
    file: PathBuf,
    is: Option<String>,
    from: Option<String>,
    was: Option<String>,
}

/// A wake-up or watch it set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Set {
    set: Canceled,
}

fn text(bytes: Option<Vec<u8>>) -> Option<String> {
    bytes.map(|bytes| STANDARD.encode(bytes))
}

/// A file's bytes. None: there's no such file, also where a folder of its path is a file now.
fn read_file(file: &Path) -> io::Result<Option<Vec<u8>>> {
    match files::read(file) {
        Err(error) if error.kind() == io::ErrorKind::NotADirectory => Ok(None),
        read => read,
    }
}

/// Whether `file` is, or is in, something in `folder` that leads elsewhere.
fn leads_out(folder: &Path, file: &Path) -> bool {
    file.ancestors().take_while(|part| *part != folder).any(|part| fs::symlink_metadata(part).is_ok_and(|meta| meta.is_symlink()))
}

impl Kept {
    /// `from`: what an Undo before this one had made it.
    fn of(file: MemoryFile, from: Option<Option<String>>) -> Self {
        let is = text(file.is);
        Self { bot: file.bot, file: file.path, from: from.unwrap_or_else(|| is.clone()), is, was: text(file.was) }
    }

    /// Makes the file `to` where it's still `from`. False: it's neither, or not in the bot's own
    /// folder any more, so it stays.
    fn turn(&self, from: &Option<String>, to: &Option<String>) -> io::Result<bool> {
        if !self.file.starts_with(&self.bot) || leads_out(&self.bot, &self.file) { return Ok(false); }
        let now = text(read_file(&self.file)?);
        if now == *to { return Ok(true); }
        if now != *from { return Ok(false); }
        match to {
            Some(bytes) => files::write_atomic_through(&self.file, &STANDARD.decode(bytes).map_err(io::Error::other)?, &self.bot)?,
            None => files::remove_file_synced(&self.file)?,
        }
        Ok(true)
    }

    /// The same, where one that can't be written stays as well.
    fn turned(&self, from: &Option<String>, to: &Option<String>) -> bool {
        self.turn(from, to).unwrap_or_else(|error| {
            eprintln!("Kuvo could not take back or put back a bot's memory: {error}");
            false
        })
    }

    fn name(&self) -> String {
        self.file.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// Names one that stays, once.
fn name(stay: &mut Vec<String>, name: String) {
    if !stay.contains(&name) { stay.push(name); }
}

/// What one that stays is called.
fn called(canceled: &Canceled) -> &'static str {
    match canceled {
        Canceled::Wake(_) => "a wake-up",
        Canceled::Watch(_) => "a watch",
    }
}

fn did_to(what: &kept::Done) -> String {
    match what {
        kept::Done::Canceled(was) => format!("{} it canceled", called(was)),
        kept::Done::Noted { .. } => "a wake-up it added a note to".into(),
    }
}

/// What came of putting it back.
#[derive(Debug, Default)]
struct Put {
    stay: Stays,
    /// Some of it is still to be put back.
    later: bool,
}

#[derive(Clone)]
pub struct OwnUndo(Arc<Inner>);

struct Inner {
    folder: PathBuf,
    store: SessionStore,
    proposals: Proposals,
    wakes: Wakes,
    /// The conversations where something is tried again.
    again: Mutex<HashSet<String>>,
}

fn folder(home: &Path) -> PathBuf {
    home.join("run/undone")
}

/// The conversations an earlier Kuvo was stopped in, or that are taken back now.
pub fn unsettled(home: &Path) -> BTreeSet<String> {
    files::list_of(&folder(home)).iter().filter_map(|name| name.to_str()?.strip_suffix(".json").map(str::to_owned)).collect()
}

impl OwnUndo {
    pub fn new(home: &Path, store: SessionStore, proposals: Proposals, wakes: Wakes) -> Self {
        Self(Arc::new(Inner { folder: folder(home), store, proposals, wakes, again: Mutex::default() }))
    }

    /// Finishes what an earlier Kuvo was stopped in: `sessions`, whose turns wait for it.
    pub async fn recover(&self, sessions: BTreeSet<String>) {
        for session in sessions {
            let line = self.0.store.rewinding(&session).await;
            if let Err(error) = self.settled(&line, false).await {
                eprintln!("Kuvo could not settle what the agent of {session} changed: {error}");
            }
            self.0.store.now_settled(&session);
        }
    }

    fn file(&self, session: &str) -> PathBuf {
        self.0.folder.join(format!("{session}.json"))
    }

    /// One that can't be read (damaged, or from a newer Kuvo) is put aside, and what it names stays:
    /// Undo and Edit never wait for it.
    fn read(&self, session: &str) -> io::Result<Option<Undone>> {
        let file = self.file(session);
        let Some(bytes) = files::read(&file)? else { return Ok(None) };
        match serde_json::from_slice::<Undone>(&bytes) {
            Ok(undone) if undone.version == VERSION => Ok(Some(undone)),
            _ => {
                eprintln!("Kuvo could not read what was undone in {session}, so that stays as it is.");
                files::replace_synced(&file, &file.with_extension("unread"))?;
                Ok(None)
            }
        }
    }

    fn write(&self, session: &str, undone: &Undone) -> io::Result<()> {
        files::create_private_dirs(&self.0.folder)?;
        files::write_secret(&self.file(session), &serde_json::to_vec(undone)?)
    }

    async fn taken_back(&self, line: &Rewinding, going: Going) -> io::Result<Stays> {
        let session = line.session();
        // (One left from an earlier Undo is over by now, unless this goes further back than it.)
        let mut before = self.read(session)?;
        if let Some(had) = &before && self.0.store.stands(line, &had.cut).await? != Stands::TakenBack(had.cut.clone()) {
            self.finish(line, Try::Told).await?;
            before = self.read(session)?;
        }
        let mut undone = before.unwrap_or_else(|| Undone { version: VERSION, cut: String::new(), changes: Vec::new(), memory: Vec::new(), wakes: Vec::new(), did: Vec::new() });
        undone.cut.clone_from(&going.cut);
        // (An Undo further back than the one before: what that has taken back stays so.)
        let already: BTreeMap<PathBuf, Option<Vec<u8>>> = undone.memory.iter().filter(|item| item.ours()).filter_map(|Item { what, .. }| {
            let same = !leads_out(&what.bot, &what.file) && read_file(&what.file).is_ok_and(|now| text(now) == what.was);
            same.then(|| Some((what.file.clone(), what.is.as_ref().map(|is| STANDARD.decode(is)).transpose().ok()?)))?
        }).collect();
        let Memory { files: memory, stay: mut left } = going.memory(&already).await.unwrap_or_else(|error| {
            eprintln!("Kuvo could not take back a bot's memory in {session}: {error}");
            Memory { files: Vec::new(), stay: vec!["the bot’s memory".into()] }
        });
        let waiting = self.0.wakes.waiting_in(session).unwrap_or_else(|error| {
            eprintln!("Kuvo could not take back the wake-ups of {session}: {error}");
            name(&mut left, "its wake-ups".into());
            Vec::new()
        });
        let mut did = self.0.wakes.did_in(session).unwrap_or_else(|error| {
            eprintln!("Kuvo could not read what the agent of {session} did to its wake-ups: {error}");
            name(&mut left, "its wake-ups".into());
            Vec::new()
        });
        did.retain(|did| undone.did.iter().all(|had| had.what.id != did.undo.id));
        let done: Vec<_> = self.0.proposals.done_in(session).into_iter().filter(|done| undone.changes.iter().all(|had| had.what.id != done.id)).collect();
        let said = going.said(done.iter().map(|done| done.id.clone()).chain(waiting.iter().flat_map(|(_, set)| set.clone()))
            .chain(did.iter().flat_map(|did| did.done.iter().chain(did.set.iter().flatten()).cloned())).collect()).await?;
        let goes = |words: &[String; 2]| words.iter().filter_map(|words| said.get(words)).min() == Some(&true);
        undone.changes.extend(done.into_iter()
            // (One done as Kuvo stopped, before its step said so: by when it was.)
            .filter(|done| said.get(&done.id).copied().unwrap_or_else(|| going.at.is_some_and(|at| done.at >= at)))
            .map(|what| Item::new(what, &going.cut)));
        undone.changes.sort_by(|a, b| b.what.at.cmp(&a.what.at));
        for file in memory {
            let had = undone.memory.iter().position(|had| had.what.file == file.path).map(|at| undone.memory.remove(at));
            let from = had.filter(|_| already.contains_key(&file.path)).map(|had| had.what.was);
            undone.memory.push(Item::new(Kept::of(file, from), &going.cut));
        }
        undone.wakes.extend(waiting.into_iter()
            .filter(|(_, words)| goes(words))
            .map(|(set, _)| Item::new(Set { set }, &going.cut)));
        undone.did.extend(did.into_iter()
            .filter(|did| match &did.set {
                // (One set in what goes too was never there before it.)
                Some(set) => goes(&did.done) && !goes(set),
                // (A shell says the same of every note: by when it was.)
                None => said.get(&did.done[0]).copied().unwrap_or_else(|| said.contains_key(&did.done[1]) && going.at.is_some_and(|at| did.undo.at >= at as i64)),
            })
            .map(|did| Item::new(did.undo, &going.cut)));
        undone.did.sort_by(|a, b| b.what.at.cmp(&a.what.at));
        if undone.changes.is_empty() && undone.memory.is_empty() && undone.wakes.is_empty() && undone.did.is_empty() {
            return Ok(Stays { names: left, ..Stays::default() });
        }
        let mut stay = self.undo(session, &mut undone).await?;
        for each in left { name(&mut stay.names, each); }
        Ok(stay)
    }

    /// Takes back what isn't yet. Each is written down before and after, so one that was put back by
    /// someone else before is told from one this took back.
    async fn undo(&self, session: &str, undone: &mut Undone) -> io::Result<Stays> {
        let Stays { names: mut stay, mut said } = Stays::default();
        for at in 0..undone.changes.len() {
            if undone.changes[at].how != How::ToDo { continue; }
            undone.changes[at].how = How::Doing;
            self.write(session, undone)?;
            let item = &mut undone.changes[at];
            item.how = match self.0.proposals.take_with_message(&item.what, true, None).await {
                Ok(Some(left)) => { item.left = Some(left); How::TakenBack }
                Ok(None) => How::Left,
                Err(_) => { name(&mut stay, item.what.thing.clone()); How::Left }
            };
        }
        for item in &mut undone.memory { if item.how == How::ToDo { item.how = How::Doing; } }
        for item in &mut undone.wakes { if item.how == How::ToDo { item.how = How::Doing; } }
        for item in &mut undone.did { if item.how == How::ToDo { item.how = How::Doing; } }
        self.write(session, undone)?;
        for item in undone.memory.iter_mut().filter(|item| item.how == How::Doing) {
            item.how = if item.what.turned(&item.what.from, &item.what.was) { How::TakenBack } else {
                name(&mut stay, item.what.name());
                How::Left
            };
        }
        for item in undone.wakes.iter_mut().filter(|item| item.how == How::Doing) {
            item.how = match self.0.wakes.cancel_again(session, &item.what.set).await {
                Ok(true) => How::TakenBack,
                // (Someone else canceled it just before, or it went.)
                Ok(false) => How::Left,
                Err(error) => {
                    eprintln!("Kuvo could not cancel a wake-up in {session}: {error}");
                    name(&mut stay, format!("{} it set", called(&item.what.set)));
                    How::Left
                }
            };
        }
        for item in undone.did.iter_mut().filter(|item| item.how == How::Doing) {
            if let kept::Done::Canceled(was) = &item.what.what && passed(was) {
                said.push(format!("The wake-up “{}” stays canceled: its time has passed.", summary_of(was)));
                item.how = How::Left;
                continue;
            }
            item.how = match self.0.wakes.take_back(session, &item.what.what).await {
                Ok(true) => How::TakenBack,
                Ok(false) => How::Left,
                Err(error) => {
                    eprintln!("Kuvo could not undo what the agent of {session} did to a wake-up: {error}");
                    name(&mut stay, did_to(&item.what.what));
                    How::Left
                }
            };
        }
        self.write(session, undone)?;
        Ok(Stays { names: stay, said })
    }

    /// Puts back what was taken back (`cut`: only by the Undo that went back to that). What can't be
    /// is named, and is all of it that's still in `undone`.
    async fn redo(&self, session: &str, undone: &mut Undone, cut: Option<&str>, how: Try) -> Put {
        let (Stays { names: mut stay, mut said }, mut waits) = (Stays::default(), false);
        let its = |item: &str| cut.is_none_or(|cut| cut == item);
        // (As they were made: the oldest first.)
        for item in std::mem::take(&mut undone.changes).into_iter().rev() {
            if !its(&item.cut) { undone.changes.insert(0, item); continue; }
            if item.ours() && !self.done_again(&item, how).await {
                name(&mut stay, item.what.thing.clone());
                undone.changes.insert(0, item);
            }
        }
        for mut item in std::mem::take(&mut undone.memory) {
            if !its(&item.cut) { undone.memory.push(item); continue; }
            let to = if cut.is_some() { &item.what.from } else { &item.what.is };
            if !item.ours() || item.what.turned(&item.what.was, to) {
                // (An Undo before this one had it already, and still does.)
                if cut.is_some() && item.what.from != item.what.is {
                    item.what.was.clone_from(&item.what.from);
                    item.how = How::TakenBack;
                    undone.memory.push(item);
                }
                continue;
            }
            name(&mut stay, item.what.name());
            undone.memory.push(item);
        }
        for item in std::mem::take(&mut undone.wakes) {
            if !its(&item.cut) { undone.wakes.push(item); continue; }
            if !item.ours() { continue; }
            // (Who asked hears of it; otherwise it goes late, as any that's due while Kuvo doesn't run.)
            if how == Try::Told && passed(&item.what.set) {
                said.push(format!("The wake-up “{}” isn’t set again: its time has passed.", summary_of(&item.what.set)));
                continue;
            }
            // (An update is being checked: they can be changed in a few minutes.)
            if !self.0.wakes.changeable() && how != Try::Last {
                waits = true;
                undone.wakes.push(item);
                continue;
            }
            if let Err(error) = self.0.wakes.put_back(session, &item.what.set, how == Try::Told).await {
                eprintln!("Kuvo could not put back a wake-up: {error}");
                name(&mut stay, format!("{} it set", called(&item.what.set)));
                undone.wakes.push(item);
            }
        }
        // (As it did them, and after those: one it had set and canceled ends canceled.)
        for item in std::mem::take(&mut undone.did).into_iter().rev() {
            if !its(&item.cut) { undone.did.insert(0, item); continue; }
            if !item.ours() { continue; }
            if !self.0.wakes.changeable() && how != Try::Last {
                waits = true;
                undone.did.insert(0, item);
                continue;
            }
            if let Err(error) = self.0.wakes.do_again(session, &item.what.what).await {
                eprintln!("Kuvo could not do again what an agent did to a wake-up: {error}");
                name(&mut stay, did_to(&item.what.what));
                undone.did.insert(0, item);
            }
        }
        let later = waits || matches!(how, Try::Now | Try::Again) && !stay.is_empty();
        Put { stay: Stays { names: stay, said }, later }
    }

    async fn done_again(&self, item: &Item<DoneAtOnce>, how: Try) -> bool {
        if how == Try::Now && !self.0.proposals.is_here(&item.what) { return false; }
        let again = self.0.proposals.take_with_message(&item.what, false, item.left.as_ref());
        match how {
            Try::Now | Try::Told => again.await.is_ok(),
            // (One that was done all the same is found so the next time.)
            Try::Again | Try::Last => tokio::time::timeout(ANSWERS, again).await.is_ok_and(|done| done.is_ok()),
        }
    }

    async fn settled(&self, line: &Rewinding, told: bool) -> io::Result<Stays> {
        let session = line.session();
        let put = self.finish(line, if told { Try::Told } else { Try::Now }).await?;
        if put.later && self.0.again.lock().expect("undone again").insert(session.to_owned()) {
            let (own, session) = (self.clone(), session.to_owned());
            tokio::spawn(async move {
                own.again(&session).await;
                own.0.again.lock().expect("undone again").remove(&session);
            });
        }
        Ok(put.stay)
    }

    async fn again(&self, session: &str) {
        for wait in AGAIN {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let line = self.0.store.rewinding(session).await;
            if self.finish(&line, Try::Again).await.is_ok_and(|put| !put.later) { return; }
        }
        let line = self.0.store.rewinding(session).await;
        match self.finish(&line, Try::Last).await {
            Ok(put) if put.stay.names.is_empty() => {}
            put => eprintln!("Kuvo could not put back what the agent of {session} had changed: {put:?}"),
        }
    }

    /// What can't be put back is let go once the person is told of it, or it was tried for the last
    /// time, and kept until then.
    async fn finish(&self, line: &Rewinding, how: Try) -> io::Result<Put> {
        let session = line.session();
        let goes_on = matches!(how, Try::Now | Try::Again);
        let Some(mut undone) = self.read(session)? else { return Ok(Put::default()) };
        let put = match self.0.store.stands(line, &undone.cut).await? {
            Stands::TakenBack(cut) if cut == undone.cut => return Ok(Put::default()),
            // (Cut short going further back than the Undo before it, which still stands.)
            Stands::TakenBack(cut) => {
                let last = undone.cut.clone();
                let put = self.redo(session, &mut undone, Some(&last), how).await;
                if goes_on && put.later {
                    self.write(session, &undone)?;
                    return Ok(put);
                }
                undone.cut.clone_from(&cut);
                // (What can't be put back stays so.)
                undone.changes.retain(|item| item.cut != last);
                undone.wakes.retain(|item| item.cut != last);
                undone.did.retain(|item| item.cut != last);
                undone.memory.retain(|item| item.cut != last || item.how == How::TakenBack && item.what.was == item.what.from);
                for item in undone.memory.iter_mut().filter(|item| item.cut == last) { item.cut.clone_from(&cut); }
                self.write(session, &undone)?;
                if !put.stay.names.is_empty() { eprintln!("Kuvo could not put back what the agent of {session} had changed: {:?}", put.stay.names); }
                return Ok(Put::default());
            }
            Stands::There => {
                let put = self.redo(session, &mut undone, None, how).await;
                if put.later {
                    // (What was named stays.)
                    if !goes_on {
                        undone.changes.clear();
                        undone.memory.clear();
                    }
                    self.write(session, &undone)?;
                    return Ok(put);
                }
                put
            }
            // (All of it was taken back before its messages went.)
            Stands::Gone => {
                for item in undone.changes.iter().filter(|item| item.how != How::ToDo) { self.0.proposals.forget_done(&item.what.id); }
                Put::default()
            }
        };
        files::remove_file_synced(&self.file(session))?;
        Ok(put)
    }
}

impl OwnChanges for OwnUndo {
    fn take_back<'a>(&'a self, line: &'a Rewinding, going: Going) -> BoxFuture<'a, io::Result<Stays>> {
        Box::pin(self.taken_back(line, going))
    }

    fn settle<'a>(&'a self, line: &'a Rewinding, told: bool) -> BoxFuture<'a, io::Result<Stays>> {
        Box::pin(self.settled(line, told))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_memory_file_goes_back_only_from_what_it_was_and_in_the_bots_own_folder() {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().canonicalize().unwrap().join("bot_mira");
        let file = bot.join("memory/notes/x.md");
        let is = |words: &str| Some(STANDARD.encode(words));
        let kept = Kept { bot: bot.clone(), file: file.clone(), is: None, from: None, was: is("Mine.") };
        assert!(kept.turn(&None, &kept.was).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "Mine.");
        assert!(kept.turn(&None, &kept.was).unwrap(), "it's that way already");
        fs::write(&file, "Changed since.").unwrap();
        assert!(!kept.turn(&kept.was, &None).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "Changed since.");
        // A folder of its path is a file now: there's no such file, and none is made there.
        fs::remove_dir_all(bot.join("memory/notes")).unwrap();
        fs::write(bot.join("memory/notes"), "A file.").unwrap();
        assert!(!kept.turned(&None, &kept.was));
        fs::remove_file(bot.join("memory/notes")).unwrap();
        let out = Kept { file: home.path().join("x.md"), ..kept.clone() };
        assert!(!out.turn(&None, &out.was).unwrap());
        #[cfg(unix)]
        {
            let outside = home.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("x.md"), "Mine.").unwrap();
            std::os::unix::fs::symlink(&outside, bot.join("memory/notes")).unwrap();
            assert!(!kept.turn(&None, &kept.was).unwrap() && !kept.turn(&kept.was, &None).unwrap());
            assert_eq!(fs::read_to_string(outside.join("x.md")).unwrap(), "Mine.");
        }
    }

    /// A setting on another computer, which answers once it's there.
    struct Away {
        there: tokio::sync::watch::Receiver<bool>,
        done: std::sync::atomic::AtomicUsize,
    }

    impl kuvo_services::proposals::ProposalKind for Away {
        fn view<'a>(&'a self, _payload: &'a Value) -> BoxFuture<'a, Result<kuvo_services::proposals::View, String>> {
            Box::pin(async { Err("Not shown here.".into()) })
        }
        fn apply<'a>(&'a self, _payload: &'a Value, _answer: kuvo_services::proposals::Answer) -> BoxFuture<'a, Result<kuvo_services::proposals::Done, kuvo_server::Refusal>> {
            Box::pin(async { Ok(Default::default()) })
        }
        fn with_message<'a>(&'a self, _payload: &'a Value, _back: bool, _left: Option<&'a Value>) -> BoxFuture<'a, Result<Option<Value>, kuvo_server::Refusal>> {
            Box::pin(async {
                let _ = self.there.clone().wait_for(|there| *there).await;
                self.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Some(Value::Null))
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn as_kuvo_starts_only_what_is_on_this_computer_is_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let (session, bot) = ("ses_mira", home.path().canonicalize().unwrap().join("bots/bot_mira"));
        fs::create_dir_all(&bot).unwrap();
        fs::write(bot.join("MEMORY.md"), "Before.").unwrap();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        let header = serde_json::json!({ "id": session, "projectID": "stand", "agent": "build", "location": { "directory": bot },
            "model": { "providerID": "codex-cli", "id": "one" }, "time": { "created": 1, "updated": 1 } });
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        assert!(store.write_messages(session, vec![serde_json::json!({ "type": "user", "id": "msg_cut", "text": "Change it", "time": { "created": 1 } })]).await.unwrap());
        let (comes, there) = tokio::sync::watch::channel(false);
        let away = Arc::new(Away { there, done: Default::default() });
        let proposals = Proposals::new(home.path());
        proposals.register("away", away.clone());
        let wakes = Wakes::new(home.path(), kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap(), crate::wakes::Taken::No);
        let own = OwnUndo::new(home.path(), store.clone(), proposals, wakes);
        let is = |words: &str| Some(STANDARD.encode(words));
        // Stopped after it took all of it back, and before its messages went.
        let taken = |what: Value| serde_json::from_value::<Item<DoneAtOnce>>(what).unwrap();
        let mut memory = Item::new(Kept { bot: bot.clone(), file: bot.join("MEMORY.md"), is: is("Changed."), from: is("Changed."), was: is("Before.") }, "msg_cut");
        memory.how = How::TakenBack;
        own.write(session, &Undone { version: VERSION, cut: "msg_cut".into(), memory: vec![memory], wakes: Vec::new(), did: Vec::new(), changes: vec![taken(serde_json::json!({
            "id": "und_1", "at": 1, "kind": "away", "thing": "Sounds", "payload": {}, "cut": "msg_cut", "how": "takenBack",
        }))] }).unwrap();

        let unsettled = unsettled(home.path());
        store.expect_settled(unsettled.clone());
        let started = tokio::time::Instant::now();
        own.recover(unsettled).await;
        assert!(started.elapsed() < Duration::from_secs(1), "it waited for the other computer: {:?}", started.elapsed());
        assert_eq!(fs::read_to_string(bot.join("MEMORY.md")).unwrap(), "Changed.");
        assert!(own.file(session).exists(), "the other computer's is kept");
        // Asked in vain, it lets an Undo in that conversation through.
        tokio::time::sleep(Duration::from_secs(AGAIN[0] + 1)).await;
        let asked = tokio::time::Instant::now();
        drop(store.rewinding(session).await);
        assert!(asked.elapsed() <= ANSWERS, "{:?}", asked.elapsed());
        comes.send(true).unwrap();
        tokio::time::sleep(Duration::from_secs(AGAIN[1] + 11)).await;
        drop(store.rewinding(session).await);
        assert_eq!((away.done.load(std::sync::atomic::Ordering::SeqCst), own.file(session).exists()), (1, false));

        // While an update is on trial no wake-up can be changed: Redo keeps it for afterwards.
        let wake = serde_json::json!({ "set": { "wake": { "letters": "Abc123", "name": "2000000000-Abc123", "due": 2_000_000_000, "note": "Look", "made": 1 } }, "cut": "msg_cut", "how": "takenBack" });
        own.write(session, &Undone { version: VERSION, cut: "msg_cut".into(), memory: Vec::new(), changes: Vec::new(), did: Vec::new(), wakes: vec![serde_json::from_value(wake).unwrap()] }).unwrap();
        let line = store.rewinding(session).await;
        assert_eq!(own.settled(&line, true).await.unwrap(), Stays::default());
        assert_eq!(own.read(session).unwrap().unwrap().wakes.len(), 1);
    }

    // An Undo took one that someone else had just canceled for one it had canceled itself, so Redo
    // set it again.
    #[tokio::test]
    async fn redo_sets_only_what_undo_took_and_never_one_whose_time_has_passed() {
        let home = tempfile::tempdir().unwrap();
        let (session, bot) = ("ses_mira", home.path().join("bots/bot_mira"));
        fs::create_dir_all(&bot).unwrap();
        fs::write(bot.join("session"), session).unwrap();
        let taken = crate::wakes::Taken::No.go_on(home.path()).unwrap();
        let wakes = Wakes::new(home.path(), kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap(), taken);
        let own = OwnUndo::new(home.path(), SessionStore::new(home.path().join("agents/sessions")), Proposals::new(home.path()), wakes.clone());
        let due = kuvo_store::now_secs() + 3_600;
        for summary in ["Theirs", "Its own", "Late"] { wakes.add_wake(session, due, None, Some(summary.into()), "Look.", || Ok(())).await.unwrap(); }
        let there = || wakes.waiting_in(session).unwrap().into_iter().map(|(set, _)| summary_of(&set)).collect::<BTreeSet<_>>();
        let item = |set: Canceled| Item::new(Set { set }, "msg_cut");
        let mut undone = Undone { version: VERSION, cut: "msg_cut".into(), changes: Vec::new(), memory: Vec::new(), did: Vec::new(),
            wakes: wakes.waiting_in(session).unwrap().into_iter().map(|(set, _)| item(set)).collect() };
        let theirs = undone.wakes.iter().find(|item| summary_of(&item.what.set) == "Theirs").unwrap().what.set.letters().to_owned();
        wakes.cancel(session, &theirs, true, false, || Ok(())).await.unwrap().unwrap();
        assert_eq!(own.undo(session, &mut undone).await.unwrap(), Stays::default());
        assert!(there().is_empty());
        for item in &mut undone.wakes {
            if let Canceled::Wake(wake) = &mut item.what.set && wake.summary.as_deref() == Some("Late") { wake.due = Some(due - 7_200); }
        }
        let put = own.redo(session, &mut undone, None, Try::Told).await;
        assert_eq!(there(), BTreeSet::from(["Its own".to_owned()]));
        assert_eq!(put.stay, Stays { names: Vec::new(), said: vec!["The wake-up “Late” isn’t set again: its time has passed.".into()] });

        // One it had canceled: Undo says the same of it.
        let late = undone_late(due - 7_200);
        let mut undone = Undone { did: vec![Item::new(late, "msg_cut")], ..undone };
        assert_eq!(own.undo(session, &mut undone).await.unwrap().said, ["The wake-up “Late” stays canceled: its time has passed."]);
        assert_eq!(there(), BTreeSet::from(["Its own".to_owned()]));
    }

    fn undone_late(due: i64) -> kept::Undo {
        let wake = kept::Wake { letters: "Late01".into(), name: kept::name(Some(due), "Late01", None), due: Some(due), repeat: None, note: "Look.".into(), summary: Some("Late".into()), made: 1, sending: None };
        kept::Undo { id: "Late01".into(), at: 1, what: kept::Done::Canceled(Canceled::Wake(wake)) }
    }
}
