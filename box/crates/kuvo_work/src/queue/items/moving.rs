//! The one-time move to the main (#5340): a computer that kept items of its own before the Work
//! Queue lived on the main sends them, with their attachments, to the main once it can reach it.
//! Numbers are already unique within a setup, so nothing is renumbered; an item both have keeps
//! its newer change. The main answers once its copy holds them (`copyMoved`), and the computer then
//! sets its own queue files aside where they are (`moved.json`): this version reads them no more,
//! and going back a version finds them as they were. One that's off sends when it's back.
//!
//! COMPAT(2027-03-11): Mail: the items in pages (`copyMove`, each with the attachments of its rows), each attachment in
//! chunks (`copyMoveFile`), the main's answer (`copyMoved`). A move is named by what's sent (the
//! queue files' names and contents): sent again after a change, it's another move, never mixed with
//! the first; and an older version that changed the files after a rollback has them sent again. The
//! main keeps the names of the moves it took (`taken.json`): one sent again is answered again, never
//! merged twice.
//! Goes when supported upgrades, restores and rollbacks no longer need the old records.

use super::*;
use crate::queue::{
    attachments,
    copies::files::{self as copy_files, Row},
    memory,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kuvo_peers::directory::ComputerKey;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{Read, Seek, SeekFrom, Write},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub(in crate::queue) const FEATURE: &str = kuvo_peers::WORK_QUEUE_MOVE;
/// Rows of items in one page of mail.
const PAGE_BYTES: usize = 2_500_000;
/// Bytes of an attachment in one mail.
const CHUNK: usize = 2_000_000;
/// How long a computer waits for the main's answer before sending it all again.
const AGAIN: Duration = Duration::from_secs(120);
/// How long the main keeps a move it last heard of that long ago.
const STALE: Duration = Duration::from_secs(600);
/// The largest attachment an item keeps.
const MOST_FILE: u64 = 25_000_000;

/// A file this computer sends with its items: (item, name, size, chunks).
type Sent = (String, String, u64, usize);

#[derive(Default)]
pub(super) struct Moving {
    /// Here, before the move: the move being sent and when it was last done sending (or began, while
    /// it's being sent), and the main's answer once it came.
    sent: Mutex<Option<(String, Instant)>>,
    sending: AtomicBool,
    answered: Mutex<Option<Answered>>,
    /// Which version of the queue files was read (`memory::version`), and the name of their contents.
    contents: Mutex<Option<(u64, String)>>,
    /// On the main: each move arriving, by sender and move.
    arriving: Mutex<HashMap<(ComputerKey, String), Arrival>>,
}

struct Answered {
    setup: String,
    main: String,
    id: String,
    at: (u64, u64),
}

#[derive(Default)]
struct Arrival {
    setup: String,
    heard: Option<Instant>,
    of: usize,
    pages: BTreeMap<usize, Vec<Row>>,
    /// Each attachment the pages name: (size, chunks).
    files: BTreeMap<(String, String), (u64, usize)>,
    chunks: HashMap<(String, String), BTreeSet<usize>>,
    allocated: Vec<u64>,
}

impl Arrival {
    fn done(&self) -> bool {
        self.of > 0
            && self.pages.len() == self.of
            && self.files.iter().all(|(file, (_, of))| self.chunks.get(file).is_some_and(|got| got.len() == *of))
    }
}

/// What a moved computer keeps of its move: its own queue files are set aside from then on.
#[derive(Serialize, Deserialize)]
pub(in crate::queue) struct Moved {
    pub setup: String,
    pub main: String,
    pub at: i64,
    pub items: usize,
    /// COMPAT(2027-03-11): The name of the queue files' contents when sent: changed since (by an older version), they
    /// go again.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    #[serde(default)]
    pub stamp: String,
}

use serde::{Deserialize, Serialize};

const MOVED: ObjectFormat = ObjectFormat::additive("Work Queue moved to the main");

pub(in crate::queue) fn moved_path(store: &Store) -> PathBuf {
    store.root.join("moved.json")
}

pub(in crate::queue) fn read_moved(store: &Store) -> Option<Moved> {
    let fields = store::read(&moved_path(store), MOVED).ok()??;
    serde_json::from_value(Value::Object(fields)).ok()
}

fn write_moved(store: &Store, moved: &Moved) -> Result<(), Error> {
    let fields: Fields = serde_json::from_value(json!(moved)).map_err(io::Error::other)?;
    store::write(&moved_path(store), MOVED, fields)?;
    Ok(())
}

/// Sets this computer's own items aside as moved, unless they've changed since the move was named:
/// the main doesn't have those, so they stay, and go as another move. (Under the queue's lock, from
/// each file as it is now.)
fn set_aside(store: &Store, known: &Mutex<Option<(u64, String)>>, moved: &Moved) -> Result<bool, Error> {
    memory::look_over(&store.root.join("queues"))?;
    if queue_contents(store, known)? != moved.stamp {
        return Ok(false);
    }
    write_moved(store, moved)?;
    Ok(true)
}

/// The folder a move's attachments arrive in on the main, before they're placed.
fn arriving_folder(store: &Store, sender: &ComputerKey, id: &str) -> PathBuf {
    let sender = kuvo_wire::keys::encode(sender);
    store.root.join("arriving").join(format!("{}-{}", &sender[..sender.len().min(16)], id))
}

/// The queue files' names and contents, named: what a move is named by. Read again only once the
/// queue changed. (Which may be with no change to what's in them, on a copy or a restore.)
fn queue_contents(store: &Store, known: &Mutex<Option<(u64, String)>>) -> Result<String, Error> {
    let folder = store.root.join("queues");
    let version = memory::version(&folder)?;
    if let Some((was, named)) = known.lock().expect("move").as_ref()
        && *was == version
    {
        return Ok(named.clone());
    }
    let named = contents_name(&folder)?;
    *known.lock().expect("move") = Some((version, named.clone()));
    Ok(named)
}

fn contents_name(folder: &Path) -> Result<String, Error> {
    let mut contents = Vec::new();
    for path in store::queue_files_checked(folder)? {
        let name = path.file_name().and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Work Queue file name is unreadable"))?;
        contents.push(json!([name, String::from_utf8_lossy(&fs::read(&path)?)]));
    }
    Ok(key(json!(contents)))
}

/// This computer's own items to send, and the name of exactly these: none of the files changed
/// from before either was read to after (`Error::Busy`: ask again).
fn own_to_move(store: &Store) -> Result<(String, Vec<Row>), Error> {
    let folder = store.root.join("queues");
    let version = memory::look_over(&folder)?;
    let named = contents_name(&folder)?;
    let rows = copy_files::own_rows(store)?;
    if memory::look_over(&folder)? != version {
        return Err(Error::Busy);
    }
    Ok((named, rows))
}

/// A rollback may have changed the queue files that were set aside. Do not archive those
/// later changes when the computer becomes standalone or takes over.
pub(in crate::queue) fn moved_contents_unchanged_checked(store: &Store) -> Result<Option<bool>, Error> {
    let Some(record) = MOVED.read(&moved_path(store))? else { return Ok(None) };
    let moved: Moved = serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other)?;
    Ok(Some(moved.stamp == contents_name(&store.root.join("queues"))?))
}

fn move_id(setup: &str, here: &str, stamp: &str) -> String {
    format!("wqv_{}", &key(json!(["move", setup, here, stamp]))[..20])
}


fn valid_id(id: &str) -> bool {
    id.strip_prefix("wqv_").is_some_and(|tail| {
        tail.len() == 20 && tail.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

impl Writer {
    /// Whether this computer still has items of its own to send to the main: in a setup, with a
    /// queue of its own it hasn't moved.
    pub(super) fn unmoved(&self) -> bool {
        let Role::Member { .. } = self.copies.role() else {
            return false;
        };
        !self.moved() && copy_files::own_rows(&self.store).is_ok_and(|rows| !rows.is_empty())
    }

    /// While a standalone queue is arriving, its numbers/labels are not in the main's space.
    pub(super) fn joining_queue(&self) -> bool {
        let Some(here) = self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key)) else { return false };
        self.setup.queue_setup().is_some_and(|setup| !setup.main_here && (setup.joined_work.contains_key(&here) || copy_files::read_main(&self.store).is_some_and(|mark| mark.setup != setup.id)))
            && self.unmoved()
    }

    /// Whether this computer's own items are on the main of `setup`: moved, and not changed since.
    pub(super) fn moved(&self) -> bool {
        read_moved(&self.store).is_some_and(|moved| {
            queue_contents(&self.store, &self.moving.contents).is_ok_and(|contents| contents == moved.stamp)
        })
    }

    /// The main commits complete arrivals. Members send their own items
    /// and set them aside once their copy confirms the main has them.
    pub(super) async fn move_round(&self, relay: &RelayHandle) -> Result<Option<i64>, Error> {
        let role = self.copies.role();
        let Role::Member { setup, main } = role else {
            if let Role::Main { setup, .. } = &role {
                // Upkeep has recovered any interrupted local write and run
                // takeover. A completed move can now take its own writer turn.
                let ready: Vec<_> = self.moving.arriving.lock().expect("move").iter()
                    .filter(|(_, arrival)| arrival.setup == *setup && arrival.done())
                    .map(|(key, _)| key.clone())
                    .collect();
                for (from, id) in ready {
                    self.finish_move(relay, &role, from, id).await?;
                }
            }
            return Ok(None);
        };
        let sender = kuvo_wire::keys::encode(&main);
        let Some(here) = self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key)) else {
            return Ok(None);
        };
        if self.setup.queue_setup().is_some_and(|setup| setup.joining_work.contains(&here)) {
            return Ok(None);
        }
        let writer = self.clone();
        let (moved, stamp, own) = tokio::task::spawn_blocking(move || {
            let stamp = queue_contents(&writer.store, &writer.moving.contents)?;
            let moved = read_moved(&writer.store).is_some_and(|moved| moved.stamp == stamp);
            Ok::<_, Error>((moved, stamp, if moved { 0 } else { copy_files::own_rows(&writer.store)?.len() }))
        })
        .await
        .map_err(io::Error::other)??;
        if moved || own == 0 {
            return Ok(None);
        }
        let id = move_id(&setup, &here, &stamp);
        let answered = self.moving.answered.lock().expect("move").take();
        if let Some(answered) = answered.filter(|answered| answered.setup == setup && answered.main == sender && answered.id == id) {
            let copied = copy_files::read_mark(&self.store)
                .is_some_and(|mark| mark.setup == answered.setup && mark.main == answered.main && mark.position() >= answered.at);
            if !copied {
                // (Its copy isn't there yet: kept till it is.)
                *self.moving.answered.lock().expect("move") = Some(answered);
                return Ok(Some(kuvo_store::now_ms() + 1_000));
            }
            let _guard = match self.round_lock().await {
                Ok(guard) => guard,
                Err(error) => {
                    // (Kept for the next round, as the main won't answer again.)
                    *self.moving.answered.lock().expect("move") = Some(answered);
                    return Err(error);
                }
            };
            let moved = Moved { setup: setup.clone(), main: sender.clone(), at: kuvo_store::now_ms(), items: own, stamp };
            let writer = self.clone();
            let aside = tokio::task::spawn_blocking(move || set_aside(&writer.store, &writer.moving.contents, &moved))
                .await.map_err(io::Error::other)??;
            *self.moving.sent.lock().expect("move") = None;
            if !aside {
                return Ok(Some(kuvo_store::now_ms()));
            }
            self.waiting_changed.notify_one();
            eprintln!("Work Queue: this computer's own items are on the main computer now.");
            return Ok(None);
        }
        let view = self.peers.view();
        if !view.relay_connected || view.away(&main) || !view.advertises(&main, FEATURE) {
            return Ok(None);
        }
        let Some(host) = view.roster.member(&main).and_then(|member| member.host()) else {
            return Ok(None);
        };
        {
            let mut sent = self.moving.sent.lock().expect("move");
            if let Some((was, at)) = sent.as_ref()
                && *was == id
                && at.elapsed() < AGAIN
            {
                let left = AGAIN.saturating_sub(at.elapsed()).as_millis() as i64;
                return Ok(Some(kuvo_store::now_ms() + left));
            }
            if self.moving.sending.swap(true, Ordering::AcqRel) {
                return Ok(Some(kuvo_store::now_ms() + 5_000));
            }
            *sent = Some((id.clone(), Instant::now()));
        }
        // (Sent off the exchange: it may be large, and the main's copy and answer come in meanwhile.
        // It's sent again a while after it's done sending, or failed to, unless the main answered.)
        let (writer, relay) = (self.clone(), relay.clone());
        tokio::spawn(async move {
            match writer.send_move(&relay, &host, &setup, &here, &id).await {
                Ok(()) => {}
                // (Its items changed since the move was named: named and sent anew.)
                Err(Error::Busy) => {
                    let mut sent = writer.moving.sent.lock().expect("move");
                    if sent.as_ref().is_some_and(|(was, _)| *was == id) {
                        *sent = None;
                    }
                }
                Err(error) => eprintln!("Work Queue: this computer's items couldn't be sent to the main computer: {error}"),
            }
            if let Some((was, at)) = writer.moving.sent.lock().expect("move").as_mut()
                && *was == id
            {
                *at = Instant::now();
            }
            writer.moving.sending.store(false, Ordering::Release);
            if writer.moving.sent.lock().expect("move").is_none() {
                writer.waiting_changed.notify_one();
            }
        });
        Ok(Some(kuvo_store::now_ms() + AGAIN.as_millis() as i64))
    }

    async fn send_move(&self, relay: &RelayHandle, host: &kuvo_wire::keys::Host, setup: &str, here: &str, id: &str) -> Result<(), Error> {
        let (writer, setup_id, here, sending) = (self.clone(), setup.to_owned(), here.to_owned(), id.to_owned());
        let pages = tokio::task::spawn_blocking(move || {
            // (The main's answer sets aside what this name names, so only that is sent under it.)
            let (named, rows) = own_to_move(&writer.store)?;
            if move_id(&setup_id, &here, &named) != sending {
                return Err(Error::Busy);
            }
            writer.move_contents(rows)
        }).await.map_err(io::Error::other)??;
        let count: usize = pages.iter().map(|(rows, _)| rows.len()).sum();
        eprintln!("Work Queue: sending this computer's {count} items to the main computer.");
        // (The files first: the main answers once the last page is in and each file with it.)
        for (item, name, size, of) in pages.iter().flat_map(|(_, files)| files) {
            for chunk in 0..*of {
                let (store, item_id, file) = (self.store.clone(), item.clone(), name.clone());
                let data = tokio::task::spawn_blocking(move || read_chunk(&store, &item_id, &file, chunk))
                    .await
                    .map_err(io::Error::other)??;
                let value = json!({"copyMoveFile":{"setup":setup,"move":id,"item":item,"name":name,
                    "size":size,"chunk":chunk,"of":of,"data":STANDARD.encode(data)}});
                if !self.still_sending(id) {
                    return Ok(());
                }
                mail(relay, host, value).await?;
            }
        }
        let of = pages.len();
        for (page, (rows, files)) in pages.into_iter().enumerate() {
            let files: Vec<Value> = files.iter().map(|(item, name, size, of)| json!([item, name, size, of])).collect();
            mail(relay, host, json!({"copyMove":{"setup":setup,"move":id,"page":page,"of":of,"rows":rows,"files":files}})).await?;
        }
        Ok(())
    }

    /// Whether this move is still the one to send: not once the main has its items.
    fn still_sending(&self, id: &str) -> bool {
        self.moving.sent.lock().expect("move").as_ref().is_some_and(|(was, _)| was == id)
    }

    fn copies_setup(&self) -> Option<String> {
        match self.copies.role() {
            Role::Main { setup, .. } | Role::Member { setup, .. } => Some(setup),
            Role::Alone => None,
        }
    }

    /// What this computer sends: its own items in pages, each conversation link naming the computer
    /// it's on, each page with the attachments of its rows that can be read.
    fn move_contents(&self, mut rows: Vec<Row>) -> Result<Vec<(Vec<Row>, Vec<Sent>)>, Error> {
        for row in &mut rows {
            drop_handing(row);
            if let Some(links) = row.item.get_mut("sessions").and_then(Value::as_array_mut) {
                let catalog = self.sessions.catalog();
                for link in links.iter_mut() {
                    let local = link["session"].as_str().is_some_and(|session| catalog.title(session).is_some());
                    if (local || link.get("computer").is_none())
                        && let Some(computer) = link["session"].as_str().and_then(|session| self.session_computer(session)) {
                        link["computer"] = computer.into();
                    }
                }
            }
        }
        copy_files::pages(rows, PAGE_BYTES)
            .into_iter()
            .map(|rows| {
                let mut files = Vec::new();
                for row in &rows {
                    let Some(id) = row.id() else { continue };
                    for name in store::array(row.item.get("files")).iter().filter_map(|file| file["name"].as_str()) {
                        let Some(file) = attachments::open_saved(&self.store, id, name) else { continue };
                        let size = file.metadata()?.len();
                        files.push((id.to_owned(), name.to_owned(), size, (size as usize).div_ceil(CHUNK).max(1)));
                    }
                }
                Ok((rows, files))
            })
            .collect()
    }

    /// Mail of the move: true where it was.
    pub(super) async fn move_received(&self, relay: &RelayHandle, from: ComputerKey, queue: &Value) -> Result<bool, Error> {
        let setup = self.copies_setup();
        let field = |name: &str| queue.get(name).filter(|value| setup.as_deref().is_some_and(|setup| value["setup"] == setup));
        if let Some(answer) = field("copyMoved") {
            let from_main = matches!(self.copies.role(), Role::Member { main, .. } if main == from);
            if let (true, Some(term), Some(seq), Some(id)) = (from_main, answer["at"]["term"].as_u64(), answer["at"]["seq"].as_u64(), answer["move"].as_str()) {
                *self.moving.answered.lock().expect("move") = Some(Answered {
                    setup: setup.unwrap_or_default(),
                    main: kuvo_wire::keys::encode(&from),
                    id: id.to_owned(),
                    at: (term, seq),
                });
                self.waiting_changed.notify_one();
            }
            return Ok(true);
        }
        let (file, page) = (field("copyMoveFile"), field("copyMove"));
        if file.is_none() && page.is_none() {
            return Ok(queue.get("copyMoveFile").is_some() || queue.get("copyMove").is_some() || queue.get("copyMoved").is_some());
        }
        // A local writer's journal temporarily blocks commits. It must
        // not discard a page or attachment sent during that write.
        let Some(setup) = setup else { return Ok(true) };
        if !matches!(self.copies.role(), Role::Main { setup: current, .. } if current == setup)
            || self.peers.view().roster.member(&from).is_none()
        {
            return Ok(true);
        }
        let sender = kuvo_wire::keys::encode(&from);
        if self.setup.queue_setup().is_some_and(|setup| setup.joining_work.contains(&sender)) {
            return Ok(true);
        }
        let message = file.or(page).expect("a move");
        let Some(id) = message["move"].as_str().filter(|id| valid_id(id)).map(str::to_owned) else {
            return Ok(true);
        };
        // (One already taken is sent again when the answer didn't arrive: it's answered again.)
        let store = self.store.clone();
        let sender = kuvo_wire::keys::encode(&from);
        let known = id.clone();
        if tokio::task::spawn_blocking(move || taken(&store, &sender, &known)).await.map_err(io::Error::other)?? {
            if page.is_some() {
                self.answer_move(relay, from, &id).await;
            }
            return Ok(true);
        }
        let stale = {
            let mut arriving = self.moving.arriving.lock().expect("move");
            let stale: Vec<_> = arriving
                .iter()
                .filter(|(_, arrival)| arrival.heard.is_some_and(|heard| heard.elapsed() >= STALE))
                .map(|(key, _)| key.clone())
                .collect();
            for key in &stale {
                arriving.remove(key);
            }
            let arrival = arriving.entry((from, id.clone())).or_insert_with(|| Arrival {
                setup: setup.clone(), ..Arrival::default()
            });
            if arrival.setup != setup { return Ok(true); }
            arrival.heard = Some(Instant::now());
            if let Some(page) = page {
                let (at, of) = (page["page"].as_u64().unwrap_or(0) as usize, page["of"].as_u64().unwrap_or(0) as usize);
                if of > 0 && at < of && (arrival.of == 0 || arrival.of == of) {
                    arrival.of = of;
                    arrival.pages.insert(at, serde_json::from_value(page["rows"].clone()).unwrap_or_default());
                    for sent in store::array(page.get("files")) {
                        let (Some(item), Some(name), Some(size), Some(chunks)) = (
                            sent[0].as_str().filter(|item| store::item_id(item)),
                            sent[1].as_str().filter(|name| store::file_name(name)),
                            sent[2].as_u64().filter(|size| *size <= MOST_FILE),
                            sent[3].as_u64(),
                        ) else {
                            continue;
                        };
                        arrival.files.insert((item.to_owned(), name.to_owned()), (size, chunks as usize));
                    }
                }
            }
            stale
        };
        for (sender, move_id) in stale {
            let _ = fs::remove_dir_all(arriving_folder(&self.store, &sender, &move_id));
        }
        if let Some(file) = file {
            self.take_chunk(from, &id, file).await?;
        }
        Ok(true)
    }

    /// Leave the pages in the inbox until the main is ready, including
    /// when another writer wins the lock or takeover is still in progress.
    async fn finish_move(&self, relay: &RelayHandle, role: &Role, from: ComputerKey, id: String) -> Result<(), Error> {
        let guard = self.round_lock().await?;
        if &self.copies.role() != role || self.copies.refusal().is_some() {
            return Ok(());
        }
        let sender = kuvo_wire::keys::encode(&from);
        let Some(setup) = self.setup.queue_setup() else { return Ok(()) };
        if setup.joining_work.contains(&sender) {
            return Ok(());
        }
        let Some(mut arrival) = self.moving.arriving.lock().expect("move").remove(&(from, id.clone())) else {
            return Ok(());
        };
        if setup.id != arrival.setup || self.peers.view().roster.member(&from).is_none() {
            return Ok(());
        }
        let mut rows: Vec<Row> = arrival.pages.values().flatten().cloned().collect();
        let count = rows.len();
        if let Some(joined) = setup.joined_work.get(&sender) {
            let store = self.store.clone();
            let kept = tokio::task::spawn_blocking(move || store.shared_items()).await.map_err(io::Error::other)??;
            let mut existing: HashMap<_, _> = kept.iter().filter_map(|item| Some((item.id.clone(), item.number? as u64))).collect();
            // Existing IDs keep their number on a retry (including after a restart between
            // writing the queue and recording taken.json).
            rows.sort_by_key(|row| (row.item["number"].as_u64().unwrap_or(u64::MAX),
                row.item["created"]["at"].as_i64().unwrap_or_default(), row.id().unwrap_or_default().to_owned()));
            let numbered = |row: &Row| Item::read(&row.owner, &row.item).is_some_and(|item| item.source().is_none());
            let need = rows.iter().filter(|row| numbered(row) && row.id().is_some_and(|id| !existing.contains_key(id))).count();
            let more = need.saturating_sub(arrival.allocated.len());
            if more > 0 {
                arrival.allocated.extend(self.numbers.allocate(more, highest(&kept), kuvo_store::now_ms()).await?);
            }
            if arrival.allocated.len() < need {
                // A large move can need another number reservation. Keep the received pages and
                // allocated numbers until the next round; nothing is published yet.
                self.moving.arriving.lock().expect("move").insert((from, id.clone()), arrival);
                return Ok(());
            }
            let mut allocated = arrival.allocated.iter().copied();
            for row in &rows {
                if numbered(row) && let Some(id) = row.id() && !existing.contains_key(id) {
                    existing.insert(id.to_owned(), allocated.next().expect("one number per new item"));
                }
            }
            let original: Vec<_> = rows.iter().filter_map(|row| Item::read(&row.owner, &row.item).map(Arc::new)).collect();
            let by_id: HashMap<_, _> = original.iter().map(|item| (item.id.as_str(), item)).collect();
            let old_numbers: HashMap<_, _> = original.iter().filter_map(|item| {
                Some((item.number? as u32, *existing.get(&item.id)?))
            }).collect();
            let name = self.peers.view().roster.member(&from).map(|member| member.name.clone()).unwrap_or_default();
            for row in &mut rows {
                if let Some(number) = row.id().and_then(|id| existing.get(id)).copied() {
                    if let Some(old) = row.item["number"].as_u64() {
                        let alias = json!({"setup":joined.setup,"name":name,"number":old});
                        let mut aliases = store::array(row.item.get("numberAliases")).to_vec();
                        if !aliases.contains(&alias) { aliases.push(alias); }
                        row.item["numberAliases"] = json!(aliases);
                    }
                    row.item["number"] = number.into();
                    if let Some(fields) = row.item.as_object_mut() {
                        for field in ["wanted", "backGranted", "importedAs", "stays"] {
                            fields.remove(field);
                        }
                    }
                }
                if let Some(labels) = row.item.get_mut("labels").and_then(Value::as_array_mut) {
                    for label in labels.iter_mut() {
                        if let Some(mapped) = label.as_str().and_then(|id| joined.labels.get(id)) {
                            *label = mapped.clone().into();
                        }
                    }
                    if let Some(accepted) = &setup.labels {
                        labels.retain(|label| !label.as_str().is_some_and(|id| accepted.library.removed.iter().any(|removed| removed == id)));
                    }
                }
                if let Some(links) = row.item.get_mut("sessions").and_then(Value::as_array_mut) {
                    for link in links.iter_mut().filter(|link| link["computer"] == joined.previous) {
                        link["computer"] = sender.clone().into();
                    }
                }
                if let Some(item) = row.id().and_then(|id| by_id.get(id).copied()) {
                    crate::queue::mentions::rewrite_joined(&self.refs.mentions, &mut row.item, item, &original, &existing, &old_numbers);
                }
            }
        }

        let writer = self.clone();
        let folder = arriving_folder(&self.store, &from, &id);
        let files = arrival.files;
        let taken_id = id.clone();
        let placed = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            // (The files first: an item is listed only once what it keeps is here.)
            let placed = place_files(&writer.store, &folder, &files);
            let _ = fs::remove_dir_all(&folder);
            placed?;
            copy_files::merge_own(&writer.store, rows)?;
            take(&writer.store, &kuvo_wire::keys::encode(&from), &taken_id)?;
            // (Its items are here now: what it last told of them goes.)
            told::forget(&writer.store, &from)
        })
        .await
        .map_err(io::Error::other)?;
        if let Err(error) = placed {
            // (Not answered: it's sent again.)
            eprintln!("Work Queue: a computer's items couldn't be taken, and will be sent again: {error}");
            return Ok(());
        }
        let name = self.peers.view().roster.member(&from).map(|member| member.name.clone()).unwrap_or_default();
        eprintln!("Work Queue: {name}'s {count} items are on this computer now.");
        self.copies.confirm().await;
        self.waiting_changed.notify_one();
        self.answer_move(relay, from, &id).await;
        Ok(())
    }

    /// Tells a computer the main's copy holds its items, and where: it sets its own aside once its
    /// copy is there. (One that doesn't arrive is asked for again: the computer sends once more.)
    async fn answer_move(&self, relay: &RelayHandle, from: ComputerKey, id: &str) {
        if let (Some(at), Some(host)) = (self.copies.main_position().await, self.peers.view().roster.member(&from).and_then(|member| member.host())) {
            let setup = self.copies_setup().unwrap_or_default();
            let _ = mail(relay, &host, json!({"copyMoved":{"setup":setup,"move":id,"at":{"term":at.0,"seq":at.1}}})).await;
        }
    }

    async fn take_chunk(&self, from: ComputerKey, id: &str, file: &Value) -> Result<(), Error> {
        let (Some(item), Some(name), Some(size), Some(chunk), Some(of), Some(data)) = (
            file["item"].as_str().filter(|item| store::item_id(item)),
            file["name"].as_str().filter(|name| store::file_name(name)),
            file["size"].as_u64(),
            file["chunk"].as_u64().map(|chunk| chunk as usize),
            file["of"].as_u64().map(|of| of as usize),
            file["data"].as_str().and_then(|data| STANDARD.decode(data).ok()),
        ) else {
            return Ok(());
        };
        if size > MOST_FILE || chunk >= of || of != (size as usize).div_ceil(CHUNK).max(1) {
            return Ok(());
        }
        if data.len() != (size as usize - chunk * CHUNK).min(CHUNK) {
            return Ok(());
        }
        // (Only for a move being sent: a late chunk of one already taken is dropped.)
        if !self.moving.arriving.lock().expect("move").contains_key(&(from, id.to_owned())) {
            return Ok(());
        }
        let path = arriving_folder(&self.store, &from, id).join(item).join(name);
        tokio::task::spawn_blocking(move || {
            files::create_private_dirs(path.parent().expect("an item's folder"))?;
            let mut out = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
            out.seek(SeekFrom::Start((chunk * CHUNK) as u64))?;
            out.write_all(&data)?;
            out.sync_all()
        })
        .await
        .map_err(io::Error::other)??;
        if let Some(arrival) = self.moving.arriving.lock().expect("move").get_mut(&(from, id.to_owned())) {
            arrival.chunks.entry((item.to_owned(), name.to_owned())).or_default().insert(chunk);
        }
        Ok(())
    }
}

/// An item that was being handed to a conversation on another computer when the queue moved to
/// the main: no longer on its way, and unchanged otherwise. Where that conversation's computer took
/// it, its own row, changed later, takes this one's place on the main; where it didn't, the item
/// stays where it was, as a hand-off that's called off. (A hand-off is now only a change of queue.)
pub(in crate::queue) fn drop_handing(row: &mut Row) -> bool {
    row.item.as_object_mut().and_then(|fields| fields.remove("handing")).is_some()
}

impl Writer {
    /// What the main (or a computer alone) keeps from before the queue lived on the main, settled
    /// as it starts and whenever it takes over: hand-offs still on their way dropped, and moves
    /// half arrived when it stopped cleared away (each is sent again). A computer that's no longer
    /// the main clears away what was arriving.
    pub(super) async fn settle_before(&self) -> Result<(), Error> {
        if matches!(self.copies.role(), Role::Member { .. }) {
            // (No longer the main: what was arriving here goes, and is sent to the main again.)
            self.moving.arriving.lock().expect("move").clear();
            let root = self.store.root.join("arriving");
            return tokio::task::spawn_blocking(move || {
                let _ = fs::remove_dir_all(root);
            })
            .await
            .map_err(|error| io::Error::other(error).into());
        }
        let guard = self.round_lock().await?;
        let store = self.store.clone();
        let arriving = !self.moving.arriving.lock().expect("move").is_empty();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            if !arriving {
                let _ = fs::remove_dir_all(store.root.join("arriving"));
            }
            let mut rows = copy_files::own_rows(&store)?;
            rows.retain_mut(drop_handing);
            if !rows.is_empty() {
                copy_files::replace_own(&store, rows)?;
            }
            Ok(())
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// Who handed an item, and to whom, as its history says.
pub(in crate::queue) fn note_hand(row: &mut Value, from: &str, to: &str, who: &Value, now: i64) {
    if row.get("handedBy").is_none() {
        row["handedBy"] = from.into();
    }
    let mut handed = store::array(row.get("handed")).to_vec();
    handed.push(json!({"from":from,"to":to,"at":now}));
    handed.drain(..handed.len().saturating_sub(20));
    row["handed"] = handed.into();
    append_event(row, json!({"at":now,"by":who,"kind":"handed","to":to}));
}

fn read_chunk(store: &Store, item: &str, name: &str, chunk: usize) -> Result<Vec<u8>, Error> {
    let mut file = attachments::open_saved(store, item, name)
        .ok_or_else(|| io::Error::other(format!("A Work Queue attachment couldn't be read: {name}.")))?;
    file.seek(SeekFrom::Start((chunk * CHUNK) as u64))?;
    let mut data = Vec::with_capacity(CHUNK);
    file.take(CHUNK as u64).read_to_end(&mut data)?;
    Ok(data)
}

/// The attachments that came with a move, each where its item keeps its files. A retry can
/// reuse identical sealed bytes; a conflict or incomplete file refuses the move, retaining the
/// sender's original rather than acknowledging a potentially missing attachment.
fn place_files(store: &Store, folder: &Path, sent: &BTreeMap<(String, String), (u64, usize)>) -> Result<(), Error> {
    for ((item, name), (size, _)) in sent {
        let bytes = fs::read(folder.join(item).join(name))?;
        if bytes.len() as u64 != *size {
            return Err(io::Error::other(format!("{name} didn't arrive whole")).into());
        }
        attachments::add_file(store, item, name, &bytes)?;
    }
    Ok(())
}

const TAKEN: ObjectFormat = ObjectFormat::additive("Work Queue moves taken");
/// The moves of each computer the main keeps the names of.
const MOST_TAKEN: usize = 8;

fn taken_path(store: &Store) -> PathBuf {
    store.root.join("taken.json")
}

/// Whether the main took this move already.
fn taken(store: &Store, sender: &str, id: &str) -> Result<bool, Error> {
    let path = taken_path(store);
    let fields = TAKEN.read(&path)?.map(|record| record.fields).unwrap_or_default();
    let known = store::array(fields.get(sender)).iter().any(|taken| taken == id);
    if known { files::seal_file(&path)?; }
    Ok(known)
}

/// Whether the main took a move of this computer's: its items are here.
pub(in crate::queue) fn took_from(store: &Store, sender: &str) -> bool {
    store::read(&taken_path(store), TAKEN).ok().flatten().is_some_and(|fields| fields.contains_key(sender))
}

fn take(store: &Store, sender: &str, id: &str) -> Result<(), Error> {
    let mut fields = TAKEN.read(&taken_path(store))?.map(|record| record.fields).unwrap_or_default();
    let mut ids = store::array(fields.get(sender)).to_vec();
    ids.push(id.into());
    ids.drain(..ids.len().saturating_sub(MOST_TAKEN));
    fields.insert(sender.to_owned(), ids.into());
    store::write(&taken_path(store), TAKEN, fields)?;
    Ok(())
}

async fn mail(relay: &RelayHandle, to: &kuvo_wire::keys::Host, value: Value) -> Result<(), Error> {
    let now = kuvo_store::now_ms();
    let mails = kuvo_peers::work_queue_mails(value, now)
        .ok_or_else(|| io::Error::other("part of it is too big for mail"))?;
    for mail in mails {
        let _ = relay.sender.mail(to.clone(), mail).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_is_named_by_what_its_queue_files_hold_not_by_when_they_were_written() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let queues = store.root.join("queues");
        fs::create_dir_all(&queues).unwrap();
        let file = queues.join("usr_you.json");
        fs::write(&file, r#"{"formatVersion":1,"owner":"usr_you","items":[]}"#).unwrap();
        let known = Mutex::default();
        let first = queue_contents(&store, &known).unwrap();
        // (Written again as it was, as a copy or a restore does: the same move.)
        fs::remove_file(&file).unwrap();
        fs::write(&file, r#"{"formatVersion":1,"owner":"usr_you","items":[]}"#).unwrap();
        assert_eq!(queue_contents(&store, &known).unwrap(), first);
        assert_eq!(queue_contents(&store, &Mutex::default()).unwrap(), first);
        fs::write(&file, r#"{"formatVersion":1,"owner":"usr_you","items":[{"id":"x"}]}"#).unwrap();
        memory::look_again(&store.root);
        assert_ne!(queue_contents(&store, &known).unwrap(), first);
    }

    /// The main's answer to a move sets aside what its name names. An edit made outside that memory
    /// hasn't heard of must be in both the name and the rows, or in neither.
    #[test]
    fn a_moves_name_and_its_rows_are_of_one_reading_of_the_files() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
        let row = json!({"id":format!("wqi_{:020}", 1),"title":"Before","status":"todo","number":1});
        copy_files::save_local_owner(&store, "usr_you", &[], &[row]).unwrap();
        // (Past a coarse clock's tick: the folder's own stamp stands for its files.)
        std::thread::sleep(Duration::from_millis(50));
        let known = Mutex::default();
        let named = queue_contents(&store, &known).unwrap();
        assert_eq!(own_to_move(&store).unwrap().0, named);

        let queues = store.root.join("queues");
        let file = queues.join(format!("usr_you~{}.json", hex::encode(format!("wqi_{:020}", 1))));
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("Before", "Offline")).unwrap();
        let (now, rows) = own_to_move(&store).unwrap();
        assert_ne!(now, named, "the move being sent isn't this one");
        assert_eq!(rows[0].item["title"], "Offline");
        assert_eq!(queue_contents(&store, &known).unwrap(), now, "the next move is");

        // Asking whether they moved reads nothing again while the queue is as it was.
        let reads = memory::lookups(|| for _ in 0..20 { queue_contents(&store, &known).unwrap(); });
        assert!(reads <= 40, "{reads} lookups to ask 20 times");
    }

    /// The main's answer is about what was sent to it. Items changed while the answer waited for the
    /// queue's lock are still this computer's: shown here, and sent as another move.
    #[test]
    fn items_changed_as_their_move_is_answered_arent_set_aside() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
        let row = json!({"id":format!("wqi_{:020}", 1),"title":"Before","status":"todo","number":1});
        copy_files::save_local_owner(&store, "usr_you", &[], &[row]).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let known = Mutex::default();
        let answered = |stamp| Moved { setup: "lab".into(), main: "main".into(), at: 1, items: 1, stamp };
        let sent = answered(queue_contents(&store, &known).unwrap());

        let file = store.root.join("queues").join(format!("usr_you~{}.json", hex::encode(format!("wqi_{:020}", 1))));
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("Before", "Changed")).unwrap();
        let _lock = lock_queue_wait(&store, Duration::from_secs(3)).unwrap();
        assert!(!set_aside(&store, &known, &sent).unwrap());
        assert!(!moved_path(&store).exists());
        assert_eq!(store.shared_items().unwrap()[0].title, "Changed");

        let next = answered(queue_contents(&store, &known).unwrap());
        assert_ne!(next.stamp, sent.stamp);
        assert!(set_aside(&store, &known, &next).unwrap());
        assert_eq!(read_moved(&store).unwrap().stamp, next.stamp);
        assert!(store.shared_items().unwrap().is_empty());
    }

    #[test]
    fn an_attachment_that_arrived_short_fails_the_move_and_one_taken_is_known_again() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        fs::create_dir_all(&store.root).unwrap();
        let item = format!("wqi_{}", "a".repeat(20));
        let folder = store.root.join("arriving").join("move");
        fs::create_dir_all(folder.join(&item)).unwrap();
        fs::write(folder.join(&item).join("notes.txt"), b"half").unwrap();
        let sent = BTreeMap::from([((item.clone(), "notes.txt".to_owned()), (8, 1))]);
        assert!(place_files(&store, &folder, &sent).is_err());
        assert!(attachments::open_saved(&store, &item, "notes.txt").is_none());
        fs::write(folder.join(&item).join("notes.txt"), b"complete").unwrap();
        place_files(&store, &folder, &sent).unwrap();
        assert!(attachments::open_saved(&store, &item, "notes.txt").is_some());
        place_files(&store, &folder, &sent).unwrap(); // identical durable retry
        fs::write(folder.join(&item).join("notes.txt"), b"conflict").unwrap();
        assert!(place_files(&store, &folder, &sent).is_err());
        let mut saved = attachments::open_saved(&store, &item, "notes.txt").unwrap();
        let mut contents = Vec::new();
        saved.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"complete");
        assert!(!taken(&store, "lab", "wqv_first").unwrap());
        take(&store, "lab", "wqv_first").unwrap();
        assert!(taken(&store, "lab", "wqv_first").unwrap());
        assert!(!taken(&store, "studio", "wqv_first").unwrap());
        for later in 0..MOST_TAKEN {
            take(&store, "lab", &format!("wqv_later{later}")).unwrap();
        }
        assert!(!taken(&store, "lab", "wqv_first").unwrap());
    }
}
