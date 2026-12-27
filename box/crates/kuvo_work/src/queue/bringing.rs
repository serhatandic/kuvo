//! The files of items follow the main. After a change of main, the new one brings those of open
//! items from the computers that have them, a while later and one part at a time; one of a closed
//! item comes as somebody opens it. Before a computer is removed, all that only it has comes.
//!
//! No file is brought twice: one that's here by its digest isn't asked for, one that was cut off goes
//! on where it stopped, and two who want the same one share it. A computer is asked once in each term
//! of a main, unless it goes away meanwhile (`state` "files").

use super::{
    attachments::{self, ReadError},
    copies::files::read_main,
    copies::reconcile::file_id,
    routes::blocking,
    saved::Place,
    status,
    store::{Error, Item, Store},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use kuvo_peers::{
    directory::ComputerKey,
    manage::ItemFiles,
    memory_read::{Answer, FEATURE, Handle, Kind, Piece, Read, Standing},
    setup_lists::Reader,
};
use kuvo_setup::{FilesOfItems, Leaving, SetupHandle};
use kuvo_store::work_queue::state;
use kuvo_wire::keys::{decode_exact, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};
use tokio::time::Instant;

/// Bytes of a file in one answer: what somebody does at the same moment waits for one at most.
const PIECE: usize = 256 * 1024;
/// How long a computer has been the main before it brings anything: one that's it for a moment doesn't.
const QUIET: Duration = Duration::from_secs(10);
/// How soon a computer that stopped answering is asked again, twice as long each time.
const AGAIN: Duration = Duration::from_secs(30);
const SELDOM: Duration = Duration::from_secs(1_800);
/// How long a removal waits for a queue that's still opening, and for the computer to be heard.
const OPENING: Duration = Duration::from_secs(60);
const HEARD: Duration = Duration::from_secs(20);
/// How long what became of a removal's files holds.
const SETTLED: Duration = Duration::from_secs(60);
/// How many files cut off part way are kept, the last ones, to go on with, and how long.
const CUT_OFF: usize = 2;
const CUT_OFF_FOR: Duration = Duration::from_secs(3_600);

#[derive(Clone)]
pub(super) struct Bringing(Arc<Inner>);

struct Inner {
    store: Store,
    setup: SetupHandle,
    peers: Reader,
    transport: Handle,
    /// One part is asked for at a time, whoever wants it.
    lane: tokio::sync::Mutex<()>,
    /// Files somebody is opening: the others wait.
    opening: AtomicUsize,
    opened: tokio::sync::Notify,
    known: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    /// The files that are here, looked into, by `Wanted::key`.
    here: HashSet<String>,
    /// Those a computer hasn't got, in this term of this main: later it may.
    absent: HashSet<(ComputerKey, String)>,
    absent_in: Option<(String, u64)>,
    /// What came of a file so far.
    parts: Vec<(String, Vec<u8>, Instant)>,
    leaving: HashMap<String, Option<(Leaving, Instant)>>,
    elsewhere: ItemFiles,
    /// The last answer of this computer: the file and what it's called on its disk.
    answered: Option<(String, String)>,
}

impl Known {
    fn so_far(&mut self, file: &str) -> Vec<u8> {
        let at = self.parts.iter().position(|(part, ..)| part == file);
        at.map(|at| self.parts.remove(at).1).unwrap_or_default()
    }

    fn keep_part(&mut self, file: String, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.parts.push((file, bytes, Instant::now()));
            if self.parts.len() > CUT_OFF {
                self.parts.remove(0);
            }
        }
    }
}

/// Whom this main asked for what it hadn't got, in its term.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
struct Asked {
    setup: String,
    term: u64,
    computers: BTreeSet<String>,
}

/// A file an item names.
#[derive(Clone, Debug)]
pub(super) struct Wanted {
    pub item: String,
    pub entry: Value,
    /// The item, as people name it.
    of: String,
    open: bool,
}

pub(super) enum Missed {
    /// That computer hasn't got it.
    Absent,
    /// An earlier version hasn't got it by that name: it looks no further.
    Unknown,
    Refused(Answer),
    Unreachable,
    /// It came, and couldn't be saved here.
    Unsaved(Vec<u8>),
}

impl Missed {
    /// Whether it may come if it's asked for again.
    fn passes(&self) -> bool {
        match self {
            Self::Unreachable | Self::Unsaved(_) => true,
            Self::Refused(answer) => answer.status >= 500,
            Self::Absent | Self::Unknown => false,
        }
    }
}

impl Wanted {
    pub(super) fn of(item: &Item, entry: &Value) -> Self {
        Self {
            item: item.id.clone(),
            entry: entry.clone(),
            of: item.number.map_or_else(|| format!("“{}”", item.title), |number| format!("#{number}")),
            open: item.removed.is_none() && !status::closed(&item.status),
        }
    }

    fn key(&self) -> String {
        format!("{} {}", self.item, file_id(&self.entry))
    }
}

/// Somebody is opening a file.
struct Opening<'a>(&'a Inner);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        if self.0.opening.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.opened.notify_waiters();
        }
    }
}

/// The part of a file another computer asks for, from this computer's own disk.
pub(super) fn answer(bringing: &Bringing, item: &str, name: &str, piece: &Piece) -> Result<Answer, ReadError> {
    let entry = json!({"name":name,"size":piece.size,"sha256":piece.sha256,"named":piece.named});
    let file = format!("{item} {} {}", piece.sha256.as_deref().unwrap_or(name), piece.size);
    let before = bringing.known().answered.clone().filter(|(answered, _)| *answered == file && piece.from > 0);
    // (Its first part is of the file with its digest. The one who asks checks the whole.)
    let called = match before {
        Some((_, called)) => called,
        None => attachments::called(&bringing.0.store, item, &entry).ok_or(ReadError::Missing)?,
    };
    let bytes = attachments::part(&bringing.0.store, item, &called, piece.size, piece.from, PIECE).ok_or(ReadError::Missing)?;
    bringing.known().answered = Some((file, called));
    bringing.0.setup.file_sent();
    Ok(Answer { status: 200, value: json!({"from":piece.from,"data":STANDARD.encode(bytes)}) })
}

impl Bringing {
    pub(super) fn new(store: Store, setup: SetupHandle, peers: Reader, transport: Handle) -> Self {
        Self(Arc::new(Inner {
            store, setup, peers, transport,
            lane: Default::default(),
            opening: Default::default(),
            opened: Default::default(),
            known: Default::default(),
        }))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The setup and term this computer is the main of, once its queue is caught up in it.
    fn main(&self) -> Option<(String, u64)> {
        let setup = self.0.setup.queue_setup().filter(|setup| setup.main_here && !setup.merging)?;
        self.0.store.check_ready().ok()?;
        read_main(&self.0.store)
            .filter(|mark| mark.ready && mark.setup == setup.id && mark.term == setup.epoch)
            .map(|mark| (mark.setup, mark.term))
    }

    /// The files of this computer's own items that aren't here. Without `inside`, one of its name and
    /// size counts as here, and nothing is read.
    fn missing(&self, inside: bool) -> Result<Vec<Wanted>, Error> {
        let items = self.0.store.view()?.items(&Place::Own);
        let mut missing = Vec::new();
        for item in items.iter() {
            for entry in item.files.iter() {
                let wanted = Wanted::of(item, entry);
                let key = wanted.key();
                if self.known().here.contains(&key) || (!inside && attachments::stands(&self.0.store, &item.id, entry)) {
                    continue;
                }
                if attachments::called(&self.0.store, &item.id, entry).is_some() {
                    self.known().here.insert(key);
                } else {
                    missing.push(wanted);
                }
            }
        }
        self.known().elsewhere = files_of(&missing);
        Ok(missing)
    }

    /// Whether each file was looked into, and is here.
    fn all_here(&self) -> Result<bool, Error> {
        let items = self.0.store.view()?.items(&Place::Own);
        let known = self.known();
        Ok(items.iter().all(|item| item.files.iter().all(|entry| known.here.contains(&Wanted::of(item, entry).key()))))
    }

    async fn look(&self) -> Option<Vec<Wanted>> {
        let here = self.clone();
        blocking(move || Ok(here.missing(true)?)).await.ok()
    }

    /// Brings a file for somebody who's opening it, ahead of any other.
    pub(super) async fn open(&self, from: ComputerKey, wanted: &Wanted) -> Result<Vec<u8>, Missed> {
        self.0.opening.fetch_add(1, Ordering::AcqRel);
        let _opening = Opening(&self.0);
        match self.fetch(from, wanted).await {
            // (Whoever opens it still has it.)
            Err(Missed::Unsaved(bytes)) => Ok(bytes),
            fetched => fetched,
        }
    }

    async fn nobody_opens(&self) {
        loop {
            let opened = self.0.opened.notified();
            tokio::pin!(opened);
            opened.as_mut().enable();
            if self.0.opening.load(Ordering::Acquire) == 0 {
                return;
            }
            opened.await;
        }
    }

    async fn fetch_quietly(&self, from: ComputerKey, wanted: &Wanted) -> Result<(), Missed> {
        loop {
            self.nobody_opens().await;
            if self.step(from, wanted).await?.is_some() {
                return Ok(());
            }
        }
    }

    async fn fetch(&self, from: ComputerKey, wanted: &Wanted) -> Result<Vec<u8>, Missed> {
        loop {
            if let Some(bytes) = self.step(from, wanted).await? {
                return Ok(bytes);
            }
        }
    }

    /// The next part of a file; the file, once it's all here and kept.
    async fn step(&self, from: ComputerKey, wanted: &Wanted) -> Result<Option<Vec<u8>>, Missed> {
        let _lane = self.0.lane.lock().await;
        let key = wanted.key();
        let mut bytes = self.known().so_far(&key);
        if bytes.is_empty() {
            let (store, item, entry) = (self.0.store.clone(), wanted.item.clone(), wanted.entry.clone());
            let kept = blocking(move || Ok(attachments::bytes(&store, &item, &entry))).await.ok().flatten();
            if let Some(bytes) = kept {
                self.known().here.insert(key);
                return Ok(Some(bytes));
            }
        }
        let text = |field: &str| wanted.entry[field].as_str().map(str::to_owned);
        let size = wanted.entry["size"].as_f64().unwrap_or(0.0) as u64;
        let piece = Piece { from: bytes.len() as u64, size, sha256: text("sha256"), named: text("named") };
        let read = Read {
            area: None,
            item: wanted.item.clone(),
            kind: Kind::File { name: text("name").unwrap_or_default(), piece: Some(piece) },
            body: None,
        };
        let answer = match self.0.transport.request(from, read).await {
            Ok(answer) if answer.status == 200 => answer,
            missed => {
                self.known().keep_part(key.clone(), bytes);
                return Err(match missed {
                    Ok(answer) if answer.status == 404 && answer.value["piece"] == true => self.absent(from, key),
                    Ok(answer) if answer.status == 404 => Missed::Unknown,
                    Ok(answer) => Missed::Refused(answer),
                    Err(_) => Missed::Unreachable,
                });
            }
        };
        let Some(data) = answer.value["data"].as_str().and_then(|data| STANDARD.decode(data).ok()) else {
            return Err(Missed::Unknown);
        };
        let knows = answer.value["from"].is_u64();
        if answer.value["from"].as_u64() == Some(bytes.len() as u64) {
            let ended = data.is_empty();
            bytes.extend(data);
            if (bytes.len() as u64) < size && !ended {
                self.known().keep_part(key, bytes);
                return Ok(None);
            }
        } else {
            bytes = data;
        }
        // (An earlier version sends whatever has the name.)
        if !attachments::is_file(&wanted.entry, &bytes) {
            return Err(if knows { Missed::Unreachable } else { Missed::Unknown });
        }
        let (store, item, entry) = (self.0.store.clone(), wanted.item.clone(), wanted.entry.clone());
        let (bytes, kept) = blocking(move || {
            let kept = attachments::keep(&store, &item, &entry, &bytes);
            // (Taken off its item meanwhile.)
            let items = store.view()?.items(&Place::Own);
            if let Some(item) = items.iter().find(|one| one.id == item)
                && !item.files.iter().any(|file| file_id(file) == file_id(&entry))
            {
                attachments::remove(&store, &item.id, std::slice::from_ref(&entry), &item.files)?;
            }
            Ok((bytes, kept))
        }).await.map_err(|_| Missed::Unreachable)?;
        match kept {
            Ok(()) => { self.known().here.insert(key); }
            Err(error) => {
                eprintln!("Work Queue: an attachment from another computer couldn't be kept: {error}");
                return Err(Missed::Unsaved(bytes));
            }
        }
        Ok(Some(bytes))
    }

    /// What computers haven't got, of the term it is.
    fn absences(&self) -> MutexGuard<'_, Known> {
        let main = self.main();
        let mut known = self.known();
        if known.absent_in != main {
            known.absent_in = main;
            known.absent.clear();
        }
        known
    }

    fn absent(&self, from: ComputerKey, key: String) -> Missed {
        self.absences().absent.insert((from, key));
        Missed::Absent
    }

    /// As the list of computers says it.
    fn away(&self, computer: ComputerKey) -> bool {
        self.0.peers.view().listed_away(&computer, self.0.peers.now()) || self.0.transport.standing(computer, FEATURE) == Standing::Away
    }

    fn has_not(&self, from: ComputerKey, wanted: &Wanted) -> bool {
        self.absences().absent.contains(&(from, wanted.key()))
    }

    pub(super) async fn run(self) {
        if self.0.store.wait_ready().await.is_err() {
            return;
        }
        let (mut setup, mut peers) = (self.0.setup.clone(), self.0.peers.watch());
        let mut quiet = Quiet::default();
        loop {
            let next = self.round(&mut quiet).await;
            tokio::select! {
                changed = setup.changed() => if !changed { return },
                changed = peers.changed() => if changed.is_err() { return },
                () = async { match next { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {}
            }
        }
    }

    /// Asks each computer that's there, and wasn't yet, for the files of open items. When to look again.
    async fn round(&self, quiet: &mut Quiet) -> Option<Instant> {
        self.0.setup.queue_setup().filter(|setup| setup.main_here && !setup.merging)?;
        let Some(main) = self.main() else { return Some(Instant::now() + Duration::from_secs(2)) };
        let since = match &quiet.since {
            Some((led, since)) if *led == main => *since,
            _ => {
                *quiet = Quiet { since: Some((main.clone(), Instant::now())), ..Quiet::default() };
                let _ = self.look().await;
                Instant::now()
            }
        };
        self.known().parts.retain(|(_, _, at)| at.elapsed() < CUT_OFF_FOR);
        if since.elapsed() < QUIET {
            return Some(since + QUIET);
        }
        let (setup, term) = main.clone();
        let mut asked = self.0.store.state::<Asked>(state::FILES).ok().flatten()
            .filter(|asked| asked.setup == setup && asked.term == term)
            .unwrap_or(Asked { setup, term, ..Default::default() });
        let mut ready: Vec<ComputerKey> = self.0.peers.view().roster.members_by_name().into_iter().map(|member| member.key)
            .filter(|key| !asked.computers.contains(&encode(key)) && self.0.transport.standing(*key, FEATURE) == Standing::Ready)
            .collect();
        ready.retain(|key| quiet.later.get(key).is_none_or(|(at, _)| *at <= Instant::now()));
        // (Most of them are on the one that had the last.)
        ready.sort_by_key(|key| quiet.gave != Some(*key));
        let mut wanted = match ready.is_empty() {
            true => Vec::new(),
            false => self.look().await?.into_iter().filter(|wanted| wanted.open).collect::<Vec<_>>(),
        };
        for from in ready {
            let mut all = true;
            for one in std::mem::take(&mut wanted) {
                if !all || self.has_not(from, &one) {
                    wanted.push(one);
                    continue;
                }
                if self.main().as_ref() != Some(&main) {
                    return Some(Instant::now());
                }
                match self.fetch_quietly(from, &one).await {
                    Ok(()) => quiet.gave = Some(from),
                    // (One too large for an earlier version stays there until it's removed.)
                    Err(missed) => {
                        all &= !missed.passes();
                        wanted.push(one);
                    }
                }
            }
            if all {
                quiet.later.remove(&from);
                asked.computers.insert(encode(&from));
                let (store, asked) = (self.0.store.clone(), asked.clone());
                let _ = blocking(move || Ok(store.put_state(state::FILES, &asked)?)).await;
            } else {
                let wait = quiet.later.get(&from).map_or(AGAIN, |(_, wait)| (*wait * 2).min(SELDOM));
                quiet.later.insert(from, (Instant::now() + wait, wait));
            }
            let _ = self.look().await;
        }
        quiet.later.values().map(|(at, _)| *at).filter(|at| *at > Instant::now()).min()
    }

    /// Brings all that only a computer being removed has.
    async fn take_from(&self, leaving: ComputerKey) -> Leaving {
        let unknown = Leaving::Left(ItemFiles::default());
        let since = Instant::now();
        while self.main().is_none() {
            if since.elapsed() > OPENING {
                return unknown;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let since = Instant::now();
        let ready = || self.0.transport.standing(leaving, FEATURE) == Standing::Ready;
        while !ready() && !self.away(leaving) && since.elapsed() < HEARD {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let Some(wanted) = self.look().await else { return unknown };
        let mut tries = 0;
        for one in wanted {
            while ready() && tries < 3 && !self.has_not(leaving, &one) {
                match self.fetch_quietly(leaving, &one).await {
                    Err(missed) if missed.passes() => {
                        tries += 1;
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    _ => {
                        tries = 0;
                        break;
                    }
                }
            }
        }
        // (Whatever became of each: only what's here now is safe.)
        let Some(mut left) = self.look().await else { return unknown };
        left.retain(|one| !self.has_not(leaving, one));
        if left.is_empty() { Leaving::Here } else { Leaving::Left(files_of(&left)) }
    }
}

#[derive(Default)]
struct Quiet {
    since: Option<((String, u64), Instant)>,
    /// Those that stopped answering: when to ask again, and how long that was.
    later: HashMap<ComputerKey, (Instant, Duration)>,
    gave: Option<ComputerKey>,
}

fn files_of(files: &[Wanted]) -> ItemFiles {
    let mut items = Vec::new();
    for file in files {
        if !items.contains(&file.of) {
            items.push(file.of.clone());
        }
    }
    ItemFiles { files: files.len(), items }
}

/// For the setup, which this has: held both ways, neither would go as Kuvo stops.
struct ForSetup(Weak<Inner>);

impl FilesOfItems for ForSetup {
    fn from_leaving(&self, computer: &str) -> Leaving {
        // (Kuvo is stopping: nobody is taken out without an answer.)
        self.0.upgrade().map_or(Leaving::Coming, |inner| Bringing(inner).from_leaving(computer))
    }

    fn elsewhere(&self) -> ItemFiles {
        self.0.upgrade().map(|inner| Bringing(inner).elsewhere()).unwrap_or_default()
    }
}

impl Bringing {
    pub(super) fn for_setup(&self) -> Arc<dyn FilesOfItems> {
        Arc::new(ForSetup(Arc::downgrade(&self.0)))
    }

    fn from_leaving(&self, computer: &str) -> Leaving {
        let Some(key) = decode_exact::<32>(computer) else { return Leaving::Here };
        if let Some(leaving) = self.known().leaving.get(computer) {
            match leaving {
                None => return Leaving::Coming,
                Some((settled, at)) if at.elapsed() < SETTLED => return settled.clone(),
                Some(_) => {}
            }
        }
        if self.main().is_some() {
            if self.all_here().unwrap_or(false) {
                return Leaving::Here;
            }
            if self.away(key) && let Ok(mut missing) = self.missing(false) {
                missing.retain(|wanted| !self.has_not(key, wanted));
                if !missing.is_empty() {
                    return Leaving::Left(files_of(&missing));
                }
            }
        }
        self.known().leaving.insert(computer.to_owned(), None);
        let (here, computer) = (self.clone(), computer.to_owned());
        tokio::spawn(async move {
            let taking = here.clone();
            // (Whatever ends it, the removal hears of it.)
            let settled = tokio::spawn(async move { taking.take_from(key).await }).await
                .unwrap_or_else(|_| Leaving::Left(ItemFiles::default()));
            here.known().leaving.insert(computer, Some((settled, Instant::now())));
            here.0.setup.files_settled().await;
        });
        Leaving::Coming
    }

    fn elsewhere(&self) -> ItemFiles {
        match self.0.setup.queue_setup() {
            Some(setup) if setup.main_here => self.known().elsewhere.clone(),
            _ => ItemFiles::default(),
        }
    }
}
