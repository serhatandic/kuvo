//! The one-time move to the main (#5340): a computer that kept items of its own before the Work
//! Queue lived on the main sends them, with their attachments, to the main once it can reach it.
//! Numbers are already unique within a setup, so nothing is renumbered; an item both have keeps
//! its newer change. The main answers once its copy holds them (`copyMoved`), and the computer then
//! sets its own queue files aside where they are (`moved.json`): this version reads them no more,
//! and going back a version finds them as they were. One that's off sends when it's back.
//!
//! Mail: the items in pages (`copyMove`), each attachment in chunks (`copyMoveFile`), the main's
//! answer (`copyMoved`).

use super::*;
use crate::queue::{
    attachments,
    copies::files::{self as copy_files, Row},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kuvo_peers::directory::ComputerKey;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{Read, Seek, SeekFrom, Write},
    sync::Mutex,
    time::Instant,
};

pub(in crate::queue) const FEATURE: &str = kuvo_peers::WORK_QUEUE_MOVE;
/// Rows of items in one page of mail.
const PAGE_BYTES: usize = 2_500_000;
/// Bytes of an attachment in one mail.
const CHUNK: usize = 2_000_000;
/// How long a computer waits for the main's answer before sending it all again.
const AGAIN: Duration = Duration::from_secs(120);
/// How long the main keeps a move that stopped arriving.
const STALE: Duration = Duration::from_secs(600);

/// A file this computer sends with its items: (item, name, size, chunks).
type Sent = (String, String, u64, usize);

#[derive(Default)]
pub(super) struct Moving {
    /// Here, before the move: when it was last sent, and the main's answer once it came.
    sent: Mutex<Option<(String, Instant)>>,
    answered: Mutex<Option<Answered>>,
    /// On the main: each move arriving, by sender and move.
    arriving: Mutex<HashMap<(ComputerKey, String), Arrival>>,
}

struct Answered {
    setup: String,
    main: String,
    at: (u64, u64),
}

struct Arrival {
    started: Instant,
    of: usize,
    pages: BTreeMap<usize, Vec<Row>>,
    files: Vec<Sent>,
    chunks: HashMap<(String, String), BTreeSet<usize>>,
}

impl Arrival {
    fn done(&self) -> bool {
        self.of > 0
            && self.pages.len() == self.of
            && self.files.iter().all(|(item, name, _, of)| {
                self.chunks.get(&(item.clone(), name.clone())).is_some_and(|got| got.len() == *of)
            })
    }
}

/// What a moved computer keeps of its move: its own queue files are set aside from then on.
#[derive(Serialize, Deserialize)]
pub(in crate::queue) struct Moved {
    pub setup: String,
    pub main: String,
    pub at: i64,
    pub items: usize,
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

/// The folder a move's attachments arrive in on the main, before they're placed.
fn arriving_folder(store: &Store, sender: &ComputerKey, id: &str) -> PathBuf {
    let sender = kuvo_wire::keys::encode(sender);
    store.root.join("arriving").join(format!("{}-{}", &sender[..sender.len().min(16)], id))
}

fn move_id(setup: &str, here: &str) -> String {
    format!("wqv_{}", &key(json!(["move", setup, here]))[..20])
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
        let Role::Member { setup, .. } = self.copies.role() else {
            return false;
        };
        !read_moved(&self.store).is_some_and(|moved| moved.setup == setup)
            && copy_files::own_rows(&self.store).is_ok_and(|rows| !rows.is_empty())
    }

    /// One round of the move, on a computer that isn't the main: sends its own items when the main
    /// takes them, and sets them aside once the main's copy holds them. When to come back.
    pub(super) async fn move_round(&self, relay: &RelayHandle) -> Result<Option<i64>, Error> {
        let Role::Member { setup, main } = self.copies.role() else {
            return Ok(None);
        };
        let sender = kuvo_wire::keys::encode(&main);
        let answered = self.moving.answered.lock().expect("move").take();
        if let Some(answered) = answered {
            let copied = copy_files::read_mark(&self.store)
                .is_some_and(|mark| mark.setup == answered.setup && mark.main == answered.main && mark.position() >= answered.at);
            if answered.setup == setup && answered.main == sender && copied {
                let store = self.store.clone();
                let moved = Moved { setup: setup.clone(), main: sender.clone(), at: Timestamp::now().as_millisecond(), items: 0 };
                let _guard = self.lock().await.map_err(|_| io::Error::other("The Work Queue is busy."))?;
                tokio::task::spawn_blocking(move || {
                    let items = copy_files::own_rows(&store)?.len();
                    write_moved(&store, &Moved { items, ..moved })
                })
                .await
                .map_err(io::Error::other)??;
                *self.moving.sent.lock().expect("move") = None;
                eprintln!("Work Queue: this computer's own items are on the main computer now.");
                return Ok(None);
            }
            if answered.setup == setup && answered.main == sender {
                // (Its copy isn't there yet: kept till it is.)
                *self.moving.answered.lock().expect("move") = Some(answered);
                return Ok(Some(Timestamp::now().as_millisecond() + 1_000));
            }
        }
        let view = self.peers.view();
        if !view.relay_connected || view.away(&main) || !view.advertises(&main, FEATURE) {
            return Ok(None);
        }
        let store = self.store.clone();
        let unmoved = tokio::task::spawn_blocking(move || {
            Ok::<_, Error>(!read_moved(&store).is_some_and(|moved| moved.setup == setup) && !copy_files::own_rows(&store)?.is_empty())
        })
        .await
        .map_err(io::Error::other)??;
        if !unmoved {
            return Ok(None);
        }
        let Some(host) = view.roster.member(&main).and_then(|member| member.host()) else {
            return Ok(None);
        };
        let Some(here) = view.roster.here.map(|key| kuvo_wire::keys::encode(&key)) else {
            return Ok(None);
        };
        let setup = self.copies_setup().unwrap_or_default();
        let id = move_id(&setup, &here);
        {
            let mut sent = self.moving.sent.lock().expect("move");
            if let Some((was, at)) = sent.as_ref()
                && *was == id
                && at.elapsed() < AGAIN
            {
                let left = AGAIN.saturating_sub(at.elapsed()).as_millis() as i64;
                return Ok(Some(Timestamp::now().as_millisecond() + left));
            }
            *sent = Some((id.clone(), Instant::now()));
        }
        let writer = self.clone();
        let (pages, files) = tokio::task::spawn_blocking(move || writer.move_contents()).await.map_err(io::Error::other)??;
        let count: usize = pages.iter().map(Vec::len).sum();
        eprintln!("Work Queue: sending this computer's {count} items to the main computer.");
        // (The files first: the main answers once the last page is in and each file with it.)
        for (item, name, size, of) in &files {
            let writer = self.clone();
            let (item, name, size, of) = (item.clone(), name.clone(), *size, *of);
            for chunk in 0..of {
                let (reader, item_id, file) = (writer.clone(), item.clone(), name.clone());
                let data = tokio::task::spawn_blocking(move || read_chunk(&reader.store, &item_id, &file, chunk))
                    .await
                    .map_err(io::Error::other)??;
                let value = json!({"copyMoveFile":{"setup":setup,"move":id,"item":item,"name":name,
                    "size":size,"chunk":chunk,"of":of,"data":STANDARD.encode(data)}});
                mail(relay, &host, value).await;
            }
        }
        let sends: Vec<Value> = files.iter().map(|(item, name, size, of)| json!([item, name, size, of])).collect();
        let of = pages.len();
        for (page, rows) in pages.into_iter().enumerate() {
            mail(relay, &host, json!({"copyMove":{"setup":setup,"move":id,"page":page,"of":of,"rows":rows,"files":sends}})).await;
        }
        Ok(Some(Timestamp::now().as_millisecond() + AGAIN.as_millis() as i64))
    }

    fn copies_setup(&self) -> Option<String> {
        match self.copies.role() {
            Role::Main { setup, .. } | Role::Member { setup, .. } => Some(setup),
            Role::Alone => None,
        }
    }

    /// What this computer sends: its own items in pages, each conversation link naming the computer
    /// it's on, and the attachments it can read.
    fn move_contents(&self) -> Result<(Vec<Vec<Row>>, Vec<Sent>), Error> {
        let mut rows = copy_files::own_rows(&self.store)?;
        let mut files = Vec::new();
        let now = Timestamp::now().as_millisecond();
        for row in &mut rows {
            complete_handing(row, now);
            let Some(id) = row.id().map(str::to_owned) else { continue };
            if let Some(links) = row.item.get_mut("sessions").and_then(Value::as_array_mut) {
                for link in links.iter_mut().filter(|link| link.get("computer").is_none()) {
                    if let Some(computer) = link["session"].as_str().and_then(|session| self.session_computer(session)) {
                        link["computer"] = computer.into();
                    }
                }
            }
            for name in store::array(row.item.get("files")).iter().filter_map(|file| file["name"].as_str()) {
                let Some(file) = attachments::open_saved(&self.store, &id, name) else { continue };
                let size = file.metadata()?.len();
                let of = (size as usize).div_ceil(CHUNK).max(1);
                files.push((id.clone(), name.to_owned(), size, of));
            }
        }
        Ok((copy_files::pages(rows, PAGE_BYTES), files))
    }

    /// Mail of the move: true where it was.
    pub(super) async fn move_received(&self, relay: &RelayHandle, from: ComputerKey, queue: &Value) -> Result<bool, Error> {
        let setup = self.copies_setup();
        let field = |name: &str| queue.get(name).filter(|value| setup.as_deref().is_some_and(|setup| value["setup"] == setup));
        if let Some(answer) = field("copyMoved") {
            let from_main = matches!(self.copies.role(), Role::Member { main, .. } if main == from);
            if let (true, Some(term), Some(seq)) = (from_main, answer["at"]["term"].as_u64(), answer["at"]["seq"].as_u64()) {
                *self.moving.answered.lock().expect("move") = Some(Answered {
                    setup: setup.unwrap_or_default(),
                    main: kuvo_wire::keys::encode(&from),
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
        // (Only the main takes a move, once it's caught up; one that isn't yet is sent it again.)
        if !matches!(self.copies.role(), Role::Main { .. }) || self.copies.refusal().is_some() || !self.peers.view().roster.member(&from).is_some() {
            return Ok(true);
        }
        let message = file.or(page).expect("a move");
        let Some(id) = message["move"].as_str().filter(|id| valid_id(id)).map(str::to_owned) else {
            return Ok(true);
        };
        let done = {
            let mut arriving = self.moving.arriving.lock().expect("move");
            arriving.retain(|_, arrival| arrival.started.elapsed() < STALE);
            let arrival = arriving.entry((from, id.clone())).or_insert_with(|| Arrival {
                started: Instant::now(),
                of: 0,
                pages: BTreeMap::new(),
                files: Vec::new(),
                chunks: HashMap::new(),
            });
            if let Some(page) = page {
                let (at, of) = (page["page"].as_u64().unwrap_or(0) as usize, page["of"].as_u64().unwrap_or(0) as usize);
                if of > 0 && at < of {
                    if arrival.of != of {
                        arrival.pages.clear();
                        arrival.of = of;
                    }
                    arrival.pages.insert(at, serde_json::from_value(page["rows"].clone()).unwrap_or_default());
                    arrival.files = store::array(page.get("files"))
                        .iter()
                        .filter_map(|sent| {
                            let item = sent[0].as_str().filter(|item| store::item_id(item))?;
                            let name = sent[1].as_str().filter(|name| store::file_name(name))?;
                            Some((item.to_owned(), name.to_owned(), sent[2].as_u64()?, sent[3].as_u64()? as usize))
                        })
                        .collect();
                }
            }
            arrival.done()
        };
        if let Some(file) = file {
            self.take_chunk(from, &id, file).await?;
        }
        let done = done || self.moving.arriving.lock().expect("move").get(&(from, id.clone())).is_some_and(Arrival::done);
        if !done {
            return Ok(true);
        }
        let Some(arrival) = self.moving.arriving.lock().expect("move").remove(&(from, id.clone())) else {
            return Ok(true);
        };
        let rows: Vec<Row> = arrival.pages.into_values().flatten().collect();
        let count = rows.len();
        let guard = self.lock().await.map_err(|_| io::Error::other("The Work Queue is busy."))?;
        let writer = self.clone();
        let folder = arriving_folder(&self.store, &from, &id);
        let files = arrival.files;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            // (The files first: an item is listed only once what it keeps is here.)
            place_files(&writer.store, &folder, &files)?;
            copy_files::merge_own(&writer.store, rows)?;
            let _ = fs::remove_dir_all(&folder);
            Ok::<_, Error>(())
        })
        .await
        .map_err(io::Error::other)??;
        let name = self.peers.view().roster.member(&from).map(|member| member.name.clone()).unwrap_or_default();
        eprintln!("Work Queue: {name}'s {count} items are on this computer now.");
        self.copies.confirm().await;
        self.waiting_changed.notify_one();
        if let (Some(at), Some(host)) = (self.copies.main_position().await, self.peers.view().roster.member(&from).and_then(|member| member.host())) {
            let setup = self.copies_setup().unwrap_or_default();
            mail(relay, &host, json!({"copyMoved":{"setup":setup,"move":id,"at":{"term":at.0,"seq":at.1}}})).await;
        }
        Ok(true)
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
        if size > 25_000_000 || chunk >= of || of != (size as usize).div_ceil(CHUNK).max(1) {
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
        let mut arriving = self.moving.arriving.lock().expect("move");
        let arrival = arriving.entry((from, id.to_owned())).or_insert_with(|| Arrival {
            started: Instant::now(),
            of: 0,
            pages: BTreeMap::new(),
            files: Vec::new(),
            chunks: HashMap::new(),
        });
        arrival.chunks.entry((item.to_owned(), name.to_owned())).or_default().insert(chunk);
        Ok(())
    }
}

/// An item that was being handed to a conversation on another computer when the queue moved to
/// the main: handed, as it would have been once that computer took it. (A hand-off is only a
/// change of queue on the main.)
pub(in crate::queue) fn complete_handing(row: &mut Row, now: i64) -> bool {
    let Some(to) = row.item["handing"]["to"].as_str().filter(|to| store::owner_id(to)).map(str::to_owned) else {
        return row.item.as_object_mut().and_then(|fields| fields.remove("handing")).is_some();
    };
    let from = std::mem::replace(&mut row.owner, to.clone());
    let who = json!({"source":"kuvo","name":"Kuvo Code"});
    row.item["owner"] = to.clone().into();
    row.item["updated"] = json!({"at":now,"by":who});
    note_hand(&mut row.item, &from, &to, &who, now);
    row.item.as_object_mut().expect("an item").remove("handing");
    true
}

impl Writer {
    /// The main's own items left being handed to another computer when the queue moved to the main,
    /// handed (once, at start).
    pub(super) async fn complete_handings(&self) -> Result<(), Error> {
        if !matches!(self.copies.role(), Role::Main { .. } | Role::Alone) {
            return Ok(());
        }
        let guard = self.lock().await.map_err(|_| io::Error::other("The Work Queue is busy."))?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut rows = copy_files::own_rows(&store)?;
            let now = Timestamp::now().as_millisecond();
            rows.retain_mut(|row| complete_handing(row, now));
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

/// The attachments that came with a move, each where its item keeps its files, unless the main
/// keeps one by that name already (its item changed later there, or it's the same file).
fn place_files(store: &Store, folder: &Path, sent: &[Sent]) -> Result<(), Error> {
    for (item, name, size, _) in sent {
        let from = folder.join(item).join(name);
        let Ok(bytes) = fs::read(&from) else { continue };
        if bytes.len() as u64 != *size || attachments::open_saved(store, item, name).is_some() {
            continue;
        }
        attachments::add_file(store, item, name, &bytes)?;
    }
    Ok(())
}

async fn mail(relay: &RelayHandle, to: &kuvo_wire::keys::Host, value: Value) {
    let now = Timestamp::now().as_millisecond();
    let Some(mails) = kuvo_peers::work_queue_mails(value, now) else {
        eprintln!("Work Queue: part of the move was too big for mail.");
        return;
    };
    for mail in mails {
        let _ = relay.sender.mail(to.clone(), mail).await;
    }
}
