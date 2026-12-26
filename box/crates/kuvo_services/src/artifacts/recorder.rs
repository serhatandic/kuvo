//! Event recorder for tool calls, turns, browser downloads, and library handovers,
//! matching `box/src/link/artifacts/recorder.ts` 1:1.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
};

use serde_json::Value;
use url::Url;

use super::{
    attachments::attachment_note,
    changes::unapply_exactly,
    kinds::{kind_of, strip_folder_prefix},
    paths::spelled_in,
    store::{ArtifactStore, Clock, GroupRef, Made, MadeWhere, PinBy, Trigger, Turn, Who, WhoKind},
};
use crate::library::store::{Handover, How};

#[derive(Clone, Debug)]
pub struct Event {
    pub event_type: String,
    pub data: Value,
    pub directory: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SessionDetails {
    pub parent_id: Option<String>,
    pub directory: Option<String>,
    pub metadata: Option<Value>,
}

pub type SessionFuture<'a> = Pin<Box<dyn Future<Output = Option<SessionDetails>> + Send + 'a>>;
pub type FolderMaker = Arc<dyn Fn(&str) -> Made + Send + Sync>;
pub type TurnEndedHook = Arc<dyn Fn(TurnEnded) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
pub type HandedHook = Arc<dyn Fn(Handover) + Send + Sync>;

pub trait SessionSource: Send + Sync {
    fn name(&self) -> &'static str;
    fn session<'a>(&'a self, id: &'a str) -> SessionFuture<'a>;
    fn agent(&self, id: &str) -> Option<String>;
}

pub struct TurnEnded {
    pub bot: Option<String>,
    pub folder: Option<String>,
    pub since_ms: i64,
    pub made: FolderMaker,
}

#[derive(Clone, Default)]
struct Info {
    directory: Option<String>,
    parent: Option<String>,
    bot: Option<String>,
    seat: Option<(String, String)>,
    hidden: bool,
}

#[derive(Clone, Default)]
struct Call { name: String, input: Value }

#[derive(Clone)]
struct LiveTurn {
    started_ms: i64,
    message: Option<String>,
    group: Option<String>,
    trigger: Option<Trigger>,
}

#[derive(Default)]
struct LiveState { turn: Option<LiveTurn>, calls: HashMap<String, Call> }

#[derive(Clone)]
struct RunningBot { key: String, made: FolderMaker }

const REMEMBERED: usize = 500;
const WAKE_MARKER: &str = "[Wake-up] ";

#[derive(Default)]
struct BoundedMap<V> { map: HashMap<String, V>, order: Vec<String> }

impl<V> BoundedMap<V> {
    fn insert(&mut self, key: String, value: V) {
        self.order.retain(|k| k != &key);
        self.order.push(key.clone());
        self.map.insert(key, value);
        while self.map.len() > REMEMBERED && !self.order.is_empty() {
            let old = self.order.remove(0);
            self.map.remove(&old);
        }
    }
    fn get(&self, key: &str) -> Option<&V> { self.map.get(key) }
    fn remove(&mut self, key: &str) -> Option<V> { self.map.remove(key) }
}

#[derive(Default)]
struct RecorderState {
    live: HashMap<String, Arc<tokio::sync::Mutex<LiveState>>>,
    infos: BoundedMap<Info>,
    parts: BoundedMap<String>,
    wakes: BoundedMap<()>,
    running: HashMap<String, RunningBot>,
}

#[derive(Clone)]
pub struct Recorder {
    store: ArtifactStore,
    bots: Option<PathBuf>,
    clock: Option<Clock>,
    turn_ended: Arc<Mutex<Option<TurnEndedHook>>>,
    handed: Option<HandedHook>,
    state: Arc<Mutex<RecorderState>>,
}

#[derive(Clone, Default)]
pub struct RecorderOptions {
    pub bots: Option<PathBuf>,
    pub clock: Option<Clock>,
    pub turn_ended: Option<TurnEndedHook>,
    pub handed: Option<HandedHook>,
}

struct Context { made: FolderMaker, bot: Option<String>, folder: Option<String> }

impl Recorder {
    pub fn new(store: ArtifactStore, options: RecorderOptions) -> Self {
        Self {
            store,
            bots: options.bots,
            clock: options.clock,
            turn_ended: Arc::new(Mutex::new(options.turn_ended)),
            handed: options.handed,
            state: Arc::new(Mutex::new(RecorderState::default())),
        }
    }

    pub(crate) fn set_turn_ended(&self, hook: TurnEndedHook) { *self.turn_ended.lock().unwrap() = Some(hook); }
    pub fn given(&self, prompt: &str, chat: &str) { self.state.lock().unwrap().parts.insert(prompt.to_owned(), chat.to_owned()); }
    pub(crate) fn made_in_folder(&self, bot: &str) -> Option<FolderMaker> { self.state.lock().unwrap().running.get(bot).map(|r| r.made.clone()) }

    pub async fn heard(&self, source: &dyn SessionSource, event: Event) {
        let Some(id) = event.data.get("sessionID").and_then(Value::as_str) else { return };
        if !matches!(
            event.event_type.as_str(),
            "session.execution.started" | "session.inbox.enqueued" | "session.inbox.delivered"
                | "session.tool.input.started" | "session.tool.called" | "session.tool.success"
                | "session.tool.failed" | "session.execution.succeeded" | "session.execution.failed"
                | "session.execution.interrupted"
        ) {
            return;
        }
        let key = format!("{}\0{id}", source.name());
        let live_mutex = self.state.lock().unwrap().live
            .entry(key.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(LiveState::default())))
            .clone();
        let mut live = live_mutex.lock().await;
        self.handle(source, id, &key, &mut live, &event).await;
        // Inline attachments and retained transcript pictures have no file-writing
        // tool call. Look for them after a send or a completed turn so open Outputs
        // views on other computers hear about them as well, once they're recorded.
        if matches!(event.event_type.as_str(), "session.inbox.enqueued" |
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted") {
            if let Err(error) = self.store.find_output_pictures(Some(&[id.to_owned()])).await {
                eprintln!("Could not look for conversation pictures: {error}");
            }
        }
        let idle = live.turn.is_none() && live.calls.is_empty();
        drop(live);
        if idle {
            let mut st = self.state.lock().unwrap();
            if st.live.get(&key).is_some_and(|e| Arc::ptr_eq(e, &live_mutex) && Arc::strong_count(e) == 2) {
                st.live.remove(&key);
            }
        }
    }

    pub async fn noted(&self, sources: &[Arc<dyn SessionSource>], id: &str, path: &str, via: &str) -> bool {
        for source in sources {
            if source.session(id).await.is_none() { continue; }
            let key = format!("{}\0{id}", source.name());
            let live = self.state.lock().unwrap().live.get(&key).cloned();
            let turn = match live { Some(m) => m.lock().await.turn.clone(), None => None };
            if let Some(ctx) = self.context(source.as_ref(), id, turn.as_ref(), None).await {
                if kuvo_os::given_path::check(Path::new(path), ctx.folder.as_deref().map(Path::new)).is_err() { return false; }
                let mut made = (ctx.made)(via);
                made.download = via == "download";
                self.store.change(path, made).await;
            }
            return true;
        }
        false
    }

    async fn handle(&self, source: &dyn SessionSource, id: &str, key: &str, live: &mut LiveState, event: &Event) {
        let data = &event.data;
        match event.event_type.as_str() {
            "session.execution.started" => {
                let started_ms = kuvo_store::now_ms();
                live.turn = Some(LiveTurn { started_ms, message: None, group: None, trigger: None });
                live.calls.clear();
                self.state.lock().unwrap().infos.remove(key);
                if let Some(ctx) = self.context(source, id, live.turn.as_ref(), event.directory.as_deref()).await
                    && let Some(bot) = ctx.bot
                {
                    self.state.lock().unwrap().running.insert(bot, RunningBot { key: key.to_owned(), made: ctx.made });
                }
            }
            "session.inbox.enqueued" => {
                let inbox_id = data.get("inboxID").and_then(Value::as_str);
                let item = data.get("item");
                let payload = item.and_then(|i| i.get("payload"));
                if let (Some(inbox_id), Some(text)) = (inbox_id, payload.and_then(|p| p.get("text")).and_then(Value::as_str))
                    && text.starts_with(WAKE_MARKER)
                {
                    self.state.lock().unwrap().wakes.insert(inbox_id.to_owned(), ());
                }
                if item.and_then(|i| i.get("type")).and_then(Value::as_str) == Some("user")
                    && let Some(payload) = payload
                {
                    let attached = attached_paths(payload);
                    if !attached.is_empty()
                        && let Some(ctx) = self.context(source, id, live.turn.as_ref(), event.directory.as_deref()).await
                    {
                        let made = (ctx.made)("attach");
                        for path in attached {
                            if kuvo_os::given_path::check(Path::new(&path), ctx.folder.as_deref().map(Path::new)).is_err() { continue; }
                            self.emit_handed(&made, &path, How::Attached, inbox_id, None);
                            if kind_of(&path, None, false) == super::kinds::Kind::Image {
                                let mut picture = made.clone();
                                // Only files Kuvo retained in the conversation's folder
                                // can rely on that retention instead of a saved output copy.
                                picture.via = if self.store.is_retained_picture(&path, id) {
                                    "attachment"
                                } else { "attach" }.into();
                                picture.by.kind = WhoKind::You;
                                self.store.change(&path, picture).await;
                            }
                        }
                    }
                }
            }
            "session.inbox.delivered" => {
                if let Some(turn) = &mut live.turn
                    && turn.message.is_none()
                    && let Some(inbox_id) = data.get("inboxID").and_then(Value::as_str)
                {
                    turn.message = Some(inbox_id.to_owned());
                    let mut st = self.state.lock().unwrap();
                    if let Some(group) = st.parts.remove(inbox_id) { turn.group = Some(group); }
                    if st.wakes.remove(inbox_id).is_some() { turn.trigger = Some(Trigger::Wake); }
                }
            }
            "session.tool.input.started" => {
                if let Some(cid) = data.get("id").and_then(Value::as_str) {
                    live.calls.entry(cid.to_owned()).or_default().name =
                        data.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                }
            }
            "session.tool.called" => {
                if let Some(cid) = data.get("id").and_then(Value::as_str) {
                    live.calls.entry(cid.to_owned()).or_default().input =
                        data.get("input").cloned().unwrap_or_else(|| Value::Object(Default::default()));
                }
            }
            "session.tool.success" => {
                let call_id = data.get("id").and_then(Value::as_str);
                // (A coding agent tells a finished call once, with its name and input.)
                let call = call_id.and_then(|cid| live.calls.remove(cid)).unwrap_or_else(|| Call {
                    name: data.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                    input: data.get("input").cloned().unwrap_or_else(|| Value::Object(Default::default())),
                });
                self.succeeded(source, id, live.turn.as_ref(), &call, event, call_id).await;
            }
            "session.tool.failed" => {
                if let Some(cid) = data.get("id").and_then(Value::as_str) { live.calls.remove(cid); }
            }
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => {
                let hook = self.turn_ended.lock().unwrap().clone();
                if let (Some(turn), Some(hook)) = (live.turn.clone(), hook)
                    && self.info(source, id).await.parent.is_none()
                    && let Some(ctx) = self.context(source, id, Some(&turn), event.directory.as_deref()).await
                {
                    hook(TurnEnded { bot: ctx.bot, folder: ctx.folder, since_ms: turn.started_ms, made: ctx.made }).await;
                }
                live.turn = None;
                live.calls.clear();
                self.state.lock().unwrap().running.retain(|_, r| r.key != key);
            }
            _ => {}
        }
    }

    async fn context(&self, source: &dyn SessionSource, id: &str, own_turn: Option<&LiveTurn>, directory: Option<&str>) -> Option<Context> {
        let info = self.info(source, id).await;
        if info.hidden { return None; }
        let (root_id, root_info) = self.root(source, id, info.clone()).await;
        if root_info.hidden { return None; }
        let turn = if root_id != id {
            let root_live = self.state.lock().unwrap().live.get(&format!("{}\0{root_id}", source.name())).cloned();
            match root_live { Some(m) => m.lock().await.turn.clone().or_else(|| own_turn.cloned()), None => own_turn.cloned() }
        } else {
            own_turn.cloned()
        };
        let folder = info.directory.or_else(|| directory.map(str::to_owned)).or(root_info.directory);
        let bot = root_info.seat.as_ref().map(|(_, b)| b.clone()).or(root_info.bot);
        let project = folder.as_deref().filter(|f| !self.in_bots(f)).map(str::to_owned);
        let (agent, session_id, root_id_m) = (source.agent(id), id.to_owned(), root_id.clone());
        let is_seat = root_info.seat.is_some();
        let (seat_group, bot_m, clock) = (root_info.seat.map(|(g, _)| g), bot.clone(), self.clock.clone());

        let made: FolderMaker = Arc::new(move |via: &str| {
            let group = seat_group.clone().or_else(|| turn.as_ref().and_then(|t| t.group.clone()));
            let trigger = if group.is_some() { Some(Trigger::Group) } else { turn.as_ref().and_then(|t| t.trigger) };
            Made {
                by: Who { kind: WhoKind::Agent, session: Some(session_id.clone()), bot: bot_m.clone(), agent: agent.clone() },
                turn: turn.as_ref().map(|t| Turn { session: root_id_m.clone(), message: t.message.clone() }),
                group: group.as_ref().map(|g| GroupRef { id: g.clone(), message: None }),
                trigger,
                via: via.to_owned(),
                where_: MadeWhere {
                    bot: bot_m.clone(),
                    project: project.clone(),
                    group,
                    session: (!is_seat).then(|| root_id_m.clone()),
                },
                at: clock.as_ref().map(|c| c()),
                ..Default::default()
            }
        });
        Some(Context { made, bot, folder })
    }

    async fn succeeded(&self, source: &dyn SessionSource, id: &str, turn: Option<&LiveTurn>, call: &Call, event: &Event, call_id: Option<&str>) {
        let Some(ctx) = self.context(source, id, turn, event.directory.as_deref()).await else { return };
        let data = &event.data;
        let (folder, bots_ref) = (ctx.folder.as_deref(), self.bots.as_deref());
        let absolute = |raw: &str| -> Option<String> {
            let p = Path::new(raw);
            let joined = if p.is_absolute() { p.to_path_buf() } else { Path::new(folder.unwrap_or("/")).join(p) };
            kuvo_os::given_path::check(&joined, folder.map(Path::new)).ok()?;
            Some(spelled_in(&joined, &[folder.map(Path::new), bots_ref]).to_string_lossy().into_owned())
        };
        let (name, input) = (tool_name(&call.name), &call.input);
        let (metadata, content, msg_id) = (
            data.get("metadata"),
            data.get("content"),
            data.get("assistantMessageID").and_then(Value::as_str),
        );

        let files = metadata.and_then(|m| m.get("files")).and_then(Value::as_array);
        for file in files.into_iter().flatten() {
            let Some(raw) = file.get("file").and_then(Value::as_str) else { continue };
            let Some(path) = absolute(raw) else { continue };
            let status = file.get("status").and_then(Value::as_str);
            let patch = file.get("patch").and_then(Value::as_str);
            if self.store.at(&path).is_none() && status != Some("added") && let Some(patch) = patch {
                self.seed_before(&path, patch, status == Some("deleted")).await;
            }
            let mut made = (ctx.made)(&name);
            made.patch = patch.map(str::to_owned);
            self.store.change(&path, made).await;
        }

        if files.is_none_or(Vec::is_empty)
            && matches!(name.as_str(), "write" | "Write" | "create" | "write_file")
            && let Some(written) = ["path", "filePath", "file_path"].into_iter().find_map(|k| input.get(k).and_then(Value::as_str))
        {
            if let Some(path) = absolute(written) { self.store.change(&path, (ctx.made)(&name)).await; }
        }

        if matches!(name.as_str(), "generate_image" | "browser_screenshot")
            && (name != "browser_screenshot" || input.get("show").and_then(Value::as_bool) == Some(true))
        {
            for part in content.and_then(Value::as_array).into_iter().flatten() {
                if part.get("type").and_then(Value::as_str) != Some("file") { continue; }
                let Some(file_path) = part.get("uri").and_then(Value::as_str).and_then(file_uri_to_path) else { continue };
                let Some(path) = absolute(&file_path) else { continue };
                let made = (ctx.made)(&name);
                self.store.change(&path, made.clone()).await;
                if name == "generate_image" { self.emit_handed(&made, &path, How::Generated, msg_id, call_id); }
            }
        }

        if matches!(name.as_str(), "read" | "Read" | "read_file" | "view_image") {
            for path in pictures(content, input, &absolute) {
                self.store.change(&path, (ctx.made)("read")).await;
            }
        }

        if let Some(raw_path) = input.get("path").and_then(Value::as_str) {
            if matches!(name.as_str(), "show_file" | "show_in_panel") {
                let Some(path) = absolute(raw_path) else { return };
                let made = (ctx.made)(&name);
                self.store.shown(&path, made.clone()).await;
                if name == "show_file" { self.emit_handed(&made, &path, How::Shown, msg_id, call_id); }
            } else if name == "mark_final" {
                let Some(path) = absolute(raw_path) else { return };
                let artifact = self.store.change(&path, (ctx.made)(&name)).await.or_else(|| self.store.at(&path));
                if let Some(artifact) = artifact {
                    let note = input.get("note").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
                    self.store.pin(&artifact.id, Some((PinBy::Bot, note))).await;
                }
            }
        }
    }

    fn emit_handed(&self, made: &Made, path: &str, how: How, message_id: Option<&str>, part_id: Option<&str>) {
        let Some(hook) = &self.handed else { return };
        let own = how == How::Attached || made.by.session == made.where_.session;
        hook(Handover {
            path: path.to_owned(),
            how,
            bot: made.where_.bot.clone(),
            session: made.where_.session.clone(),
            group: made.where_.group.clone(),
            message: if own { message_id.map(str::to_owned) } else { made.turn.as_ref().and_then(|t| t.message.clone()) },
            part: own.then(|| part_id.map(str::to_owned)).flatten(),
            at: made.at,
        });
    }

    async fn seed_before(&self, path: &str, patch: &str, deleted: bool) {
        let now = if deleted { String::new() } else { match std::fs::read_to_string(path) { Ok(t) => t, Err(_) => return } };
        if let Some(before) = unapply_exactly(patch, &now) && before != now {
            self.store.before(path, before.into_bytes(), None, None).await;
        }
    }

    async fn root(&self, source: &dyn SessionSource, id: &str, mut info: Info) -> (String, Info) {
        let mut current = id.to_owned();
        for _ in 0..8 {
            let Some(parent) = info.parent.clone() else { break };
            info = self.info(source, &parent).await;
            current = parent;
        }
        (current, info)
    }

    async fn info(&self, source: &dyn SessionSource, id: &str) -> Info {
        let key = format!("{}\0{id}", source.name());
        if let Some(known) = self.state.lock().unwrap().infos.get(&key).cloned() { return known; }
        let Some(session) = source.session(id).await else { return Info::default() };
        let kuvo = session.metadata.as_ref().and_then(|m| m.get("kuvo"));
        let seat = kuvo_engine::old_seat::marked(kuvo.and_then(|k| k.get(kuvo_engine::old_seat::NOTE)))
            .and_then(|s| {
                let (group, bot) = (s.get("group")?.as_str()?, kuvo_engine::old_seat::bot(s)?);
                Some((group.to_owned(), bot.to_owned()))
            });
        let bot = kuvo.and_then(|k| k.get("bot")).and_then(Value::as_str).map(str::to_owned)
            .or_else(|| self.bot_of(id, session.directory.as_deref()));
        let hidden = source.name() == "engine"
            && kuvo.and_then(|k| k.get("engineFor")).is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
        let info = Info { directory: session.directory, parent: session.parent_id, bot, seat, hidden };
        self.state.lock().unwrap().infos.insert(key, info.clone());
        info
    }

    fn in_bots(&self, folder: &str) -> bool {
        self.bots.as_ref().is_some_and(|b| {
            let s = b.to_string_lossy();
            folder == s.as_ref() || strip_folder_prefix(folder, &s).is_some()
        })
    }

    fn bot_of(&self, id: &str, directory: Option<&str>) -> Option<String> {
        let bots = self.bots.as_ref()?;
        if let Some(rel) = directory.and_then(|d| strip_folder_prefix(d, &bots.to_string_lossy()))
            && let Some(first) = rel.split(std::path::MAIN_SEPARATOR).next()
            && first.starts_with("bot_")
        {
            return Some(first.to_owned());
        }
        for entry in std::fs::read_dir(bots).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("bot_")
                && std::fs::read_to_string(bots.join(&name).join("session")).is_ok_and(|t| t.trim() == id)
            {
                return Some(name);
            }
        }
        None
    }
}

pub(crate) fn attached_paths(payload: &Value) -> Vec<String> {
    let (mut paths, mut seen) = (Vec::new(), HashSet::new());
    for file in payload.get("files").and_then(Value::as_array).into_iter().flatten() {
        let addr = file.pointer("/source/uri").or_else(|| file.get("uri")).or_else(|| file.get("url")).and_then(Value::as_str);
        if let Some(path) = addr.and_then(file_uri_to_path) && seen.insert(path.clone()) { paths.push(path); }
    }
    if let Some(text) = payload.get("text").and_then(Value::as_str) {
        for r in attachment_note(text) {
            if !r.stayed && seen.insert(r.path.clone()) { paths.push(r.path); }
        }
    }
    paths
}

fn file_uri_to_path(uri: &str) -> Option<String> {
    uri.starts_with("file:").then(|| Url::parse(uri).ok()?.to_file_path().ok().map(|p| p.to_string_lossy().into_owned())).flatten()
}

fn pictures(content: Option<&Value>, input: &Value, absolute: &impl Fn(&str) -> Option<String>) -> Vec<String> {
    let (mut found, mut seen) = (Vec::new(), HashSet::new());
    let read = ["path", "filePath", "file_path", "absolute_path"].into_iter()
        .find_map(|k| input.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()));
    for part in content.and_then(Value::as_array).into_iter().flatten() {
        if part.get("type").and_then(Value::as_str) != Some("file") { continue; }
        let Some(uri) = part.get("uri").and_then(Value::as_str) else { continue };
        let mime = part.get("mime").and_then(Value::as_str)
            .or_else(|| uri.strip_prefix("data:").and_then(|r| r.split([';', ',']).next()))
            .unwrap_or("");
        if !mime.starts_with("image/") { continue; }
        let path = if uri.starts_with("file:") { file_uri_to_path(uri) } else if uri.starts_with("data:") { read.map(str::to_owned) } else { None };
        if let Some(path) = path && kind_of(&path, None, false) == super::kinds::Kind::Image {
            let Some(abs) = absolute(&path) else { continue };
            if seen.insert(abs.clone()) { found.push(abs); }
        }
    }
    found
}

pub fn tool_name(name: &str) -> String {
    for own in ["show_file", "show_in_panel", "mark_final", "generate_image", "browser_screenshot"] {
        if name == own || name.ends_with(&format!("_{own}")) || name.ends_with(&format!("__{own}")) {
            return own.to_owned();
        }
    }
    name.to_owned()
}
