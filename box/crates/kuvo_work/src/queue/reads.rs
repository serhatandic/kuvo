//! Reads of an item or its attachment, from what this computer lists: the main's queue on the
//! main, its read copy of it elsewhere (#5340). An attachment that isn't here is brought from a
//! computer that has it. An item only a computer's last summary shows (one
//! that hasn't sent its own items to the main since the update) is shown as that summary says.

use super::{
    assignees::Assignees,
    bringing::{self, Bringing, Missed, Wanted},
    attachments::{self, ReadError},
    github::Seen,
    mentions,
    refs::{Reference, References},
    routes::blocking,
    sessions::Sessions,
    store::{Item, Store},
    told, view,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::StatusCode;
use kuvo_engine::LocalSessions;
use kuvo_peers::{
    directory::ComputerKey,
    memory_read::{Answer, Handle, Kind, Read, Standing},
    setup_lists::Reader,
};
use kuvo_server::Refusal;
use kuvo_setup::SetupHandle;
use serde_json::{Value, json};
use std::sync::Arc;

const MOST_FILE: u64 = 4_000_000;

#[derive(Clone)]
pub struct Reads {
    pub(super) github: super::github::Reader,
    pub(super) restore_labels: super::labels::Restores,
    pub(super) store: Store,
    pub(super) refs: Arc<References>,
    pub(super) sessions: LocalSessions,
    pub(super) peers: Reader,
    pub(super) setup: SetupHandle,
    pub(super) transport: Handle,
    pub(super) bringing: Bringing,
}

impl Reads {
    pub fn serves_ownership(&self, read: &Read) -> bool {
        read.area.as_deref() == Some("ownership") && read.item == super::labels::RESTORE_ROUTE
    }

    /// Another computer's read of this one (the shared memory transport only calls this for a GET
    /// from an accepted computer): a label restore's preview, or, on the main, an attachment.
    pub async fn answer(&self, read: Read) -> Answer {
        if let Err(error) = self.store.available() {
            return Answer { status: super::routes::storage_refusal(error).status().as_u16(),
                value: json!({"message":"The Work Queue can't be read yet. Try again in a moment."}) };
        }
        if self.serves_ownership(&read) {
            return self.restore_labels.answer_peer(read).await;
        }
        let Kind::File { name, piece } = read.kind else {
            return Answer { status: 404, value: json!({"message":"There is no such read."}) };
        };
        if read.area.is_some() {
            return Answer { status: 404, value: json!({"message":"There is no such read."}) };
        }
        let here = self.clone();
        match blocking(move || {
            // (By what the file is, however far this computer's copy of the item is.)
            if let Some(piece) = piece {
                return Ok(bringing::answer(&here.bringing, &read.item, &name, &piece)
                    .unwrap_or_else(|_| Answer { status: 404, value: json!({"message":"There's no such file.","piece":true}) }));
            }
            let all = here.store.items()?;
            let Some(item) = here.refs.parse(&read.item).and_then(|reference| here.refs.find(&all, &reference)) else {
                return Ok(Answer { status: 404, value: json!({"message":"There's no such item."}) });
            };
            let file = match attachments::read(&here.store, item, &name, MOST_FILE) {
                Ok(file) => file,
                Err(ReadError::Missing) => return Ok(Answer { status: 404, value: json!({"message":"There's no such file."}) }),
                Err(ReadError::TooLarge(bytes)) => {
                    let size = bytes.div_ceil(100_000) as f64 / 10.0;
                    let computer = &here.peers.view().roster.name;
                    return Ok(Answer { status: 413, value: json!({"message":format!("{name} is {size:.1} MB: too big to bring from {computer} (4 MB at most). Open it there.")}) });
                }
            };
            Ok(Answer { status: 200, value: json!({"type":file.media_type,"data":STANDARD.encode(file.bytes)}) })
        })
        .await
        {
            Ok(answer) => answer,
            Err(_) => Answer { status: 500, value: json!({"message":"The Work Queue couldn't be read."}) },
        }
    }

    async fn refresh(&self, name: &str) {
        let here = self.clone();
        let name = name.to_owned();
        let source = blocking(move || {
            let all = here.store.items()?;
            Ok(here
                .refs
                .parse(&name)
                .and_then(|reference| here.refs.find(&all, &reference))
                .filter(|item| item.removed.is_none())
                .and_then(|item| item.source())
                .map(|source| json!({"source":source})))
        })
        .await;
        if let Ok(Some(source)) = source {
            let _ = self.github.read_seen(self.refs.clone(), vec![source], super::github::WAIT).await;
        }
    }

    fn detail(&self, item: &Item, all: &[Arc<Item>]) -> Result<Value, super::store::Error> {
        let sessions = Sessions::read(&self.sessions);
        let far = told::items_elsewhere(&self.store, all, &self.peers.view(), "all", &sessions, &[], self.peers.now())?;
        let answer = view::detail(
            item,
            all,
            &far.items,
            &self.refs,
            &Seen::read(&self.store)?,
            &sessions,
            &Assignees::read(&self.store),
            &super::labels::shown(&self.store, self.setup.queue_setup().as_ref())?,
        );
        Ok(answer)
    }

    pub(super) async fn item(&self, name: String, client: bool) -> Result<Value, Refusal> {
        self.item_view(name, client, true).await
    }

    pub(super) async fn item_for_tool(&self, name: String) -> Result<Value, Refusal> {
        self.item_view(name, true, false).await
    }

    /// A write needs the local identity or the remote summary for a
    /// refusal. Only a read needs mentions, history and activity.
    pub(super) async fn tool_targets(&self, names: Vec<String>) -> Result<Vec<Value>, Refusal> {
        let here = self.clone();
        let targets = blocking(move || {
            let all = here.store.items()?;
            let mut targets = Vec::with_capacity(names.len());
            for name in names {
                let Some(reference) = here.refs.parse(&name) else { return Ok(None) };
                if let Some(item) = here.refs.find(&all, &reference) {
                    let mut row = Value::Object((*item.saved).clone());
                    if item.source().is_some() {
                        Seen::read(&here.store)?.apply(&here.refs, &mut row);
                    }
                    targets.push(row);
                } else if let Some(summary) = here.summary(&all, &reference, true)? {
                    targets.push(summary);
                } else {
                    return Ok(None);
                }
            }
            Ok(Some(targets))
        }).await?;
        targets.ok_or_else(no_item)
    }

    pub(super) async fn tool_target(&self, name: String) -> Result<Value, Refusal> {
        Ok(self.tool_targets(vec![name]).await?.pop().expect("one target"))
    }

    async fn item_view(&self, name: String, client: bool, refresh: bool) -> Result<Value, Refusal> {
        if refresh {
            self.refresh(&name).await;
        }
        let here = self.clone();
        blocking(move || {
            let Some(reference) = here.refs.parse(&name) else {
                return Ok(None);
            };
            let mut all = here.store.items()?;
            if let Some(at) = here.refs.find(&all, &reference).and_then(|item| all.iter().position(|each| std::ptr::eq(&**each, item))) {
                mentions::recover(&here.refs.mentions, &mut Arc::make_mut(&mut all)[..], at);
                return Ok(Some(here.detail(&all[at], &all)?));
            }
            Ok(here.summary(&all, &reference, client)?.map(|item| json!({"item":item})))
        })
        .await?
        .ok_or_else(no_item)
    }

    /// An item only another computer's last summary shows, as it shows it: what only that computer
    /// keeps is read once it has sent its items to the main.
    fn summary(&self, all: &[Arc<Item>], reference: &Reference<'_>, deleted: bool) -> Result<Option<Value>, super::store::Error> {
        let view = self.peers.view();
        let far = told::items_elsewhere(&self.store, all, &view, "all", &Sessions::default(), &[], self.peers.now())?;
        let found = far
            .items
            .into_iter()
            .chain(far.removed.into_iter().filter(|_| deleted))
            .filter(|item| self.refs.names_summary(item, reference))
            .min_by(|a, b| {
                a["removed"].is_object().cmp(&b["removed"].is_object()).then_with(|| {
                    b["updated"]["at"].as_f64().unwrap_or_default().total_cmp(&a["updated"]["at"].as_f64().unwrap_or_default())
                })
            });
        let Some(mut item) = found else {
            return Ok(None);
        };
        let key = item["computer"]["key"].as_str().and_then(kuvo_wire::keys::decode_exact::<32>);
        let away = key.is_none_or(|key| view.standing(key, self.peers.now()).away());
        let can = view::can_elsewhere(&item, &view, away);
        let fields = item.as_object_mut().expect("a summary's item");
        fields.remove("handedFrom");
        for key in ["notes", "events", "files", "links", "handed"] {
            fields.insert(key.into(), json!([]));
        }
        fields.insert("body".into(), "".into());
        fields.insert("told".into(), true.into());
        fields.insert("can".into(), can);
        let labels = super::labels::shown(&self.store, self.setup.queue_setup().as_ref())?;
        // Activity uses the local calendar date.
        item["activity"] = view::activity(&item, all, &labels, jiff::Zoned::now().date());
        Ok(Some(item))
    }

    pub(super) async fn file(
        &self,
        reference: String,
        name: String,
        allow_remote: bool,
    ) -> Result<attachments::Download, Refusal> {
        let missing = || Refusal::new(StatusCode::NOT_FOUND, "There's no such file.");
        let here = self.clone();
        let (requested, lookup) = (name.clone(), reference.clone());
        let found = blocking(move || {
            let Some(named) = here.refs.parse(&lookup) else {
                return Ok(None);
            };
            let all = here.store.items()?;
            Ok(here.refs.find(&all, &named).map(|item| {
                let local = attachments::read(&here.store, item, &requested, attachments::staging::MOST_FILE);
                (attachments::entry(item, &requested).map(|entry| Wanted::of(item, entry)), local)
            }))
        })
        .await?;
        let Some((Some(wanted), local)) = found else {
            return Err(missing());
        };
        match local {
            Ok(file) => return Ok(file),
            Err(ReadError::TooLarge(_)) => return Err(Refusal::new(
                StatusCode::PAYLOAD_TOO_LARGE, "This file exceeds the 25 MB Work Queue attachment limit.",
            )),
            Err(ReadError::Missing) => {}
        }
        if !allow_remote || name.is_empty() || name.encode_utf16().count() > 300 {
            return Err(missing());
        }
        self.bring(name, wanted).await
    }

    /// A file that isn't here, from another computer: the main, or one that was the main as it was
    /// attached. Each is asked in turn until one has it, only as someone opens it. The main keeps
    /// what it got, as it does the files attached there.
    async fn bring(&self, name: String, wanted: Wanted) -> Result<attachments::Download, Refusal> {
        let main = self.main();
        let view = self.peers.view();
        let mut computers: Vec<_> = main.as_ref().map(|(key, _)| *key).into_iter().collect();
        let mut away = Vec::new();
        for member in view.roster.members_by_name() {
            if main.as_ref().is_some_and(|(key, _)| *key == member.key) {
                continue;
            }
            match self.transport.standing(member.key, kuvo_peers::memory_read::FEATURE) {
                Standing::Ready => computers.push(member.key),
                _ => away.push(member.key),
            }
        }
        let mut refused = None;
        let media_type = wanted.entry["type"].as_str().unwrap_or("application/octet-stream").to_owned();
        for key in computers {
            if main.is_none() {
                match self.bringing.open(key, &wanted).await {
                    Ok(bytes) => return Ok(attachments::Download { media_type, bytes }),
                    Err(Missed::Absent | Missed::Unknown | Missed::Unsaved(_)) => {}
                    Err(Missed::Unreachable) => away.push(key),
                    Err(Missed::Refused(answer)) => refused = refused.or(Some((key, answer))),
                }
                continue;
            }
            let read = Read { area: None, item: wanted.item.clone(), kind: Kind::File { name: name.clone(), piece: None }, body: None };
            let Ok(answer) = self.transport.request(key, read).await else {
                away.push(key);
                continue;
            };
            if answer.status == 200 {
                let bytes = answer.value["data"].as_str().and_then(|data| STANDARD.decode(data).ok());
                // (One on an earlier version sends what has the name, whatever file that is.)
                let Some(bytes) = bytes.filter(|bytes| attachments::is_file(&wanted.entry, bytes)) else { continue };
                return Ok(attachments::Download { media_type, bytes });
            }
            if answer.status != 404 && refused.is_none() {
                refused = Some((key, answer));
            }
        }
        let named = |key: &ComputerKey| view.roster.member(key).map_or(Value::Null, |member|
            json!({"key":kuvo_wire::keys::encode(key),"name":member.name,"kind":member.kind}));
        if let Some((key, answer)) = refused {
            let mut value = if answer.value.is_object() { answer.value } else { json!({}) };
            value["computer"] = named(&key);
            return Err(Refusal::json(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY), value));
        }
        let unavailable = |computer: Value, message: String|
            Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({"message":message,"computer":computer})));
        if let Some((_, computer)) = main.filter(|(key, _)| away.contains(key)) {
            let display = computer["name"].as_str().unwrap_or_default().to_owned();
            return unavailable(computer,
                format!("{display} keeps the Work Queue and isn't answering now (it may be asleep, off or offline). Try again once it's back."));
        }
        // (Nobody asked has it. One that didn't answer may.)
        if let Some(first) = away.first() {
            let names: Vec<_> = away.iter().filter_map(|key| Some(view.roster.member(key)?.name.as_str())).collect();
            let (names, are) = (kuvo_protocol::display_words::listed(&names), if away.len() == 1 { "isn't" } else { "aren't" });
            return unavailable(named(first), format!(
                "This file isn't on the computers that answer now. It may be on {names}, which {are} answering (asleep, off or offline). Try again later."));
        }
        Err(Refusal::new(StatusCode::NOT_FOUND, "There's no such file."))
    }

    /// The main computer, where it's another: its key and how it's named.
    fn main(&self) -> Option<(ComputerKey, Value)> {
        let setup = self.setup.queue_setup().filter(|setup| !setup.main_here && !setup.merging)?;
        let key = kuvo_wire::keys::decode_exact(&setup.primary)?;
        let member = self.peers.view().roster.member(&key)?.clone();
        Some((key, json!({"key":setup.primary,"name":member.name,"kind":member.kind})))
    }
}

fn no_item() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "There's no such item.")
}
