//! Script only the agent. Both computers run the production service, session
//! queues, authenticated tool bridge, work queue, disk store and actor.
use super::*;
use kuvo_agents::session_store::{MessageOrder, NewSession, SessionPatch, SessionStore};
use kuvo_engine::{AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionSource, Engine};
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    queue,
    wakes::{Taken, Wakes},
    work::{Work, WorkSettings, placements},
};
use serde_json::Map;
use std::{
    collections::BTreeSet,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::time::timeout;

#[path = "files.rs"]
mod files;

const LEAD: &str = "ses_ivy";
const BUILD: &str = "ses_builder";
const NEON: &str = "ses_neon";
const MANAGER: &str = "ses_manager";
const EXPERT: &str = "ses_expert";
const UNUSED: &str = "ses_unused";
const LIMIT: Duration = Duration::from_secs(60);
/// Where `pass` moves the clock, which counts for a test's own limit too.
const LONG: Duration = Duration::from_secs(3000);

struct Agent {
    store: SessionStore,
    directory: Arc<ResidentPeers>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    waiting: watch::Sender<Arc<Vec<kuvo_engine::AgentWaiting>>>,
    observed: watch::Sender<BTreeSet<String>>,
    /// A conversation that takes no message now.
    unable: std::sync::Mutex<Option<String>>,
    messages: mpsc::UnboundedSender<(String, Value)>,
    tick: AtomicU64,
    /// Whether a message waits for the turn under way to end. What waits is kept over a restart.
    queues: std::sync::atomic::AtomicBool,
    line: std::sync::Mutex<Vec<Waits>>,
    kept: std::path::PathBuf,
    gate: std::sync::OnceLock<kuvo_engine::PartGate>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Waits {
    session: String,
    id: String,
    text: String,
    files: Vec<Value>,
    metadata: Option<Map<String, Value>>,
    at: u64,
}
impl Agent {
    fn change_line<T>(&self, change: impl FnOnce(&mut Vec<Waits>) -> T) -> T {
        let mut line = self.line.lock().unwrap();
        let changed = change(&mut line);
        std::fs::write(&self.kept, serde_json::to_vec(&*line).unwrap()).unwrap();
        changed
    }
    fn waits(&self, session: &str) -> usize {
        self.line.lock().unwrap().iter().filter(|waits| waits.session == session).count()
    }
    /// What waits there and may begin does, once no turn is under way.
    async fn goes_on(&self, session: Option<&str>) {
        let next = self.change_line(|line| {
            let may = |waits: &Waits| session.is_none_or(|session| session == waits.session)
                && !self.running.borrow().contains(&waits.session)
                && waits.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")).filter(|kuvo| kuvo["groupChatPart"].is_object())
                    .is_none_or(|kuvo| self.gate.get().is_none_or(|gate| gate(&waits.session, kuvo)));
            let (go, stay) = line.drain(..).partition::<Vec<_>, _>(|waits| may(waits));
            *line = stay;
            go
        });
        for Waits { session, id, text, files, metadata, .. } in next {
            self.deliver(&session, id, text, files, metadata).await.unwrap();
        }
    }
    fn tick(&self) -> u64 {
        self.tick.fetch_add(1, Ordering::SeqCst)
    }
    fn start(&self, session: &str) {
        self.running.send_modify(|ids| {
            Arc::make_mut(ids).insert(session.into());
        });
    }
    fn end(&self, session: &str) {
        self.running.send_modify(|ids| {
            Arc::make_mut(ids).remove(session);
        });
    }
    // Let the resident read the delivered prompt before publishing the
    // running turn. Synchronize on the transcript read, never a sleep.
    async fn wait_for_read(&self, prompt: &str) {
        self.observed
            .subscribe()
            .wait_for(|ids| ids.contains(prompt))
            .await
            .unwrap();
    }
    async fn deliver(
        &self,
        id: &str,
        prompt: String,
        text: String,
        files: Vec<Value>,
        mut metadata: Option<Map<String, Value>>,
    ) -> std::io::Result<()> {
        if self.unable.lock().unwrap().as_deref() == Some(id) {
            return Err(std::io::Error::other("Not now."));
        }
        // As a conversation's own line takes it.
        kuvo_store::message_origin::mark_unsaid(&mut metadata);
        let n = self.tick();
        let row = json!({"type":"user","id":prompt,"text":text,"files":files,"time":{"created":self.tick()},"metadata":metadata});
        // The scripted agent starts a new turn after finishing the old
        // one, exactly as the native input queue does for a busy session.
        self.end(id);
        self.store
            .write_messages(
                id,
                vec![
                    json!({"id":format!("idl_{n}"),"type":"idle","time":{"created":n}}),
                    row.clone(),
                ],
            )
            .await?;
        if row["metadata"]["kuvo"]["groupChatGrant"].is_object()
            || row["metadata"]["kuvo"]["groupChatTask"].is_string()
            || row["metadata"]["kuvo"]["groupResult"].is_object()
        {
            self.messages.send((id.into(), row)).unwrap();
        }
        Ok(())
    }
}
impl AgentSessionSource for Agent {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async move {
            Ok(self
                .store
                .headers()
                .await?
                .into_iter()
                .map(|h| kuvo_engine::AgentSessionRow {
                    running: self.running.borrow().contains(h.id()),
                    header: h.into_fields(),
                })
                .collect())
        })
    }
    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }
    fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<kuvo_engine::AgentWaiting>>>> {
        Some(self.waiting.subscribe())
    }
    fn message_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.store.message_changes())
    }
    fn delete<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { self.store.delete(id).await.map(|_| true) })
    }
    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let _reading = READS.with(watch::Sender::subscribe);
            Ok(self.store.read(id).await?.map(|s| s.into_fields()))
        })
    }
    fn update<'a>(&'a self, id: &'a str, patch: kuvo_engine::AgentSessionPatch) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(self.store.update(id, SessionPatch {
            title: patch.title, permissions: patch.permissions, metadata: patch.metadata,
        }))
    }
    fn create(&self, n: kuvo_engine::NewAgentSession) -> AgentCall<'_, Map<String, Value>> {
        Box::pin(async move {
            let id = n.id.clone();
            let title = n.title.clone();
            let made = self
                .store
                .begin(NewSession {
                    id: n.id,
                    title: n.title,
                    directory: n.directory,
                    agent: n.agent,
                    model: n.model,
                    permissions: n.permissions,
                    metadata: n.metadata,
                })
                .await?;
            let mut local = (*self.directory.reader().view().local).clone();
            local
                .ownership
                .held
                .insert((RecordScope::Session, id.clone()));
            local.list.as_mut().unwrap().sessions.insert(id,Arc::new(serde_json::from_value(json!({
                "facts":{"kind":"project","title":title,"directory":"/work","created":2,"updated":3},"place":"bridge"
            })).unwrap()));
            self.directory.local(local).await;
            Ok(made)
        })
    }

    fn prompt<'a>(&'a self, id: &'a str, p: kuvo_engine::AgentPrompt) -> AgentCall<'a, ()> {
        Box::pin(self.deliver(id, p.id, p.text, vec![], p.metadata))
    }
    fn line<'a>(&'a self, session: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        let line = self.line.lock().unwrap().iter().filter(|waits| waits.session == session)
            .map(|waits| json!({"id":waits.id,"type":"user","delivery":"queue","payload":{"text":waits.text,"files":waits.files,"metadata":waits.metadata}}))
            .collect();
        Box::pin(async { Ok(Some(line)) })
    }
    fn put_in_line<'a>(&'a self, id: &'a str, p: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            if !self.queues.load(Ordering::SeqCst) {
                return self.deliver(id, p.id, p.text, p.files, p.metadata).await;
            }
            self.change_line(|line| if line.iter().all(|waits| waits.id != p.id) {
                line.push(Waits { session: id.into(), id: p.id, text: p.text, files: p.files, metadata: p.metadata, at: kuvo_store::now_ms_u64() });
            });
            self.goes_on(Some(id)).await;
            Ok(())
        })
    }
    fn take_back<'a>(&'a self, _: &'a str, item: &'a str) -> AgentCall<'a, kuvo_engine::AgentTakeBack> {
        let before = self.line.lock().unwrap().len();
        let left = self.change_line(|line| { line.retain(|waits| waits.id != item); line.len() });
        Box::pin(async move { Ok(if left < before { kuvo_engine::AgentTakeBack::Removed } else { kuvo_engine::AgentTakeBack::Missing }) })
    }
    fn waiting_since<'a>(&'a self, _: &'a str, message: &'a str) -> AgentCall<'a, Option<u64>> {
        let at = self.line.lock().unwrap().iter().find(|waits| waits.id == message).map(|waits| waits.at);
        Box::pin(async move { Ok(at) })
    }
    fn use_part_gate(&self, gate: kuvo_engine::PartGate) {
        let _ = self.gate.set(gate);
    }
    fn look_again<'a>(&'a self, session: Option<&'a str>) -> AgentCall<'a, ()> {
        Box::pin(async move { self.goes_on(session).await; Ok(()) })
    }
    fn approve_command<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<&'a str>,
        _: Option<&'a str>,
        _: Option<&'a str>,
        _: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(true) })
    }
    fn recent<'a>(&'a self, id: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            Ok(self
                .store
                .message_page(id, None, limit, MessageOrder::NewestFirst)
                .await?
                .unwrap()
                .messages)
        })
    }
    fn after<'a>(&'a self, id: &'a str, msg: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            let page = self
                .store
                .message_page(id, Some(msg.into()), limit, MessageOrder::OldestFirst)
                .await?
                .unwrap();
            if page.messages.is_empty() {
                self.observed.send_if_modified(|ids| ids.insert(msg.into()));
            }
            Ok(page.messages)
        })
    }
    fn has_message<'a>(&'a self, id: &'a str, msg: &'a str) -> AgentCall<'a, bool> {
        Box::pin(self.store.has_message(id, msg))
    }
    fn interrupt_turns<'a>(&'a self, id: &'a str, _: Vec<String>) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let n = self.tick();
            let end = json!({"id":format!("idl_{n}"),"type":"idle","time":{"created":n},"outcome":"interrupted","reason":"stopped"});
            self.store.write_messages(id, vec![end]).await?;
            self.end(id);
            Ok(true)
        })
    }
    fn keep_line<'a>(&'a self, id: &'a str, message: &'a str, text: String, metadata: Option<Value>) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let line = json!({"type":"assistant","id":message,"time":{"created":self.tick()},"content":[{"type":"text","text":text}],"metadata":metadata});
            self.store.write_messages(id, vec![line]).await?;
            Ok(true)
        })
    }
    fn mark_row<'a>(
        &'a self,
        id: &'a str,
        msg: &'a str,
        key: &'a str,
        value: Value,
    ) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.store.mark_row(id, msg, key, value).await?.is_some()) })
    }
    fn set_instruction<'a>(
        &'a self,
        id: &'a str,
        key: &'a str,
        text: Option<String>,
    ) -> AgentCall<'a, bool> {
        Box::pin(self.store.set_instruction(id, key, text))
    }
}

impl kuvo_engine::AgentModelSource for Agent {
    fn catalog(&self, _: bool) -> kuvo_engine::CatalogRead<'_, kuvo_engine::AgentCatalog> {
        Box::pin(async {
            Ok(kuvo_engine::AgentCatalog {
                accounts: [("claude-code", "claude"), ("codex-cli", "codex")].map(|(provider, kind)| kuvo_engine::ModelAccount {
                    provider: provider.into(),
                    kind: kind.into(),
                    id: "default".into(),
                    name: "Test".into(),
                    short_name: "Test".into(),
                    label: None,
                    signed_in_as: None,
                    plan: None,
                    installed: true,
                    signed_in: true,
                    complete: true,
                    removed: false,
                    state: None,
                }).into(),
                models: [("claude-code", "first"), ("claude-code", "second"), ("codex-cli", "sol")]
                    .map(|(provider, id)| kuvo_engine::AgentModel {
                        provider: provider.into(),
                        id: id.into(),
                        name: id.into(),
                        aliases: vec![],
                        efforts: vec![],
                        default_effort: None,
                        speeds: vec![],
                        hidden: false,
                        retiring: false,
                        provisional: false,
                    })
                    .into_iter()
                    .collect(),
                unavailable: vec![],
                generations: Default::default(),
            })
        })
    }
    fn session_folder<'a>(&'a self, _: &'a str) -> kuvo_engine::CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
}

struct Machine {
    home: tempfile::TempDir,
    peers: Arc<ResidentPeers>,
    agent: Arc<Agent>,
    messages: mpsc::UnboundedReceiver<(String, Value)>,
    group_chats: Arc<dyn GroupChatService>,
    work: Work,
    engine: Engine,
    _setup: kuvo_setup::SetupRuntime,
    _queue: queue::Runtime,
    clock: Arc<AtomicU64>,
    routes: kuvo_server::Dispatcher,
}

fn populate(home: &Path, studio: bool) -> (Local, Vec<String>) {
    let mut local = Local {
        list: Some(Default::default()),
        bots: Some(Default::default()),
        ..Default::default()
    };
    let people: &[(&str, &str, Option<&str>)] = if studio {
        &[
            (LEAD, "Ivy", Some("bot_ivy")),
            (EXPERT, "Archive", Some("bot_expert")),
            (BUILD, "Builder", None),
            (UNUSED, "Unused", None),
        ]
    } else {
        &[
            (NEON, "Neon", None),
            (MANAGER, "VPS Manager", Some("bot_manager")),
        ]
    };
    let mut ids = vec![];
    for &(session, name, bot) in people {
        ids.push(session.to_owned());
        if let Some(bot) = bot {
            let dir = home.join("bots").join(bot);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("bot.json"),json!({"kuvo":1,"id":bot,"name":name,"offlineJob":{"line":"Build","details":"Check the screenshot"}}).to_string()).unwrap();
            std::fs::write(dir.join("session"), session).unwrap();
            local.bots.as_mut().unwrap().insert(bot.into(),serde_json::from_value(json!({"session":session,"name":name,"look":{"color":"sky","shape":"round","face":"calm"},"job":"Check the screenshot","now":{"asking":0,"working":0,"state":"idle","since":1}})).unwrap());
            local.ownership.held.insert((RecordScope::Bot, bot.into()));
        }
        local
            .ownership
            .held
            .insert((RecordScope::Session, session.into()));
        let row = json!({"facts":{"kind":if bot.is_some(){"bot"}else{"project"},"title":name,"directory":"/work","created":1,"updated":2},"place":"bridge"});
        local.list.as_mut().unwrap().sessions.insert(
            session.into(),
            Arc::new(serde_json::from_value(row).unwrap()),
        );
    }
    (local, ids)
}

/// What a tool answered an agent, as it's saved.
fn from_what_agents_read(value: Value) -> Value {
    match value {
        Value::Object(fields) => fields.into_iter().map(|(key, value)| {
            assert!(!key.bytes().any(|b| b.is_ascii_uppercase()), "an agent reads {key}");
            let mut words = key.split('_');
            let first = words.next().unwrap().to_owned();
            let name = words.fold(first, |name, word| name + &word[..1].to_uppercase() + &word[1..]);
            (name, from_what_agents_read(value))
        }).collect(),
        Value::Array(items) => items.into_iter().map(from_what_agents_read).collect(),
        value => value,
    }
}

#[test]
fn stopping_a_resident_releases_its_queue_and_messages() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (queue, messages) = runtime.block_on(async {
        let machine = Machine::single().await;
        let home = machine.home.path();
        let queue = kuvo_store::work_queue::Database::of(home);
        let messages = kuvo_store::messages::Messages::of(home);
        assert!(Arc::strong_count(&queue) > 1 && Arc::strong_count(&messages) > 1);
        (Arc::downgrade(&queue), Arc::downgrade(&messages))
    });
    // Dropping the runtime also stops the resident's background tasks.
    drop(runtime);
    assert_eq!((queue.strong_count(), messages.strong_count()), (0, 0));
}

impl Machine {
    async fn boot(
        home: tempfile::TempDir,
        studio: bool,
        network: bool,
    ) -> (Self, Option<TestRelay>) {
        Self::boot_as(home, studio, network, NEWEST).await
    }
    /// After it was off for that long.
    async fn boot_later(home: tempfile::TempDir, studio: bool, minutes: u64) -> (Self, TestRelay) {
        let (machine, relay) = Self::boot_at(home, studio, true, NEWEST, minutes).await;
        (machine, relay.unwrap())
    }
    /// `served`: as `connect_as` has it.
    async fn boot_as(home: tempfile::TempDir, studio: bool, network: bool, served: usize) -> (Self, Option<TestRelay>) {
        Self::boot_at(home, studio, network, served, 0).await
    }
    async fn boot_at(
        home: tempfile::TempDir,
        studio: bool,
        network: bool,
        served: usize,
        minutes: u64,
    ) -> (Self, Option<TestRelay>) {
        let root = home.path();
        for dir in ["box", "chats", "run"] {
            std::fs::create_dir_all(root.join(dir)).unwrap()
        }
        let name = if studio { "Studio" } else { "Atlas" };
        let setup = kuvo_setup::SetupRuntime::prepare(root, name.into(), false, None)
            .await
            .unwrap()
            .start_resident(None)
            .unwrap();
        let bootstrap =
            kuvo_peers::devices::Devices::load(root, name.into(), ComputerKind::Machine)
                .await
                .unwrap();
        let clock = Arc::new(AtomicU64::new(kuvo_store::now_ms_u64() + minutes * 60_000));
        let now = clock.clone();
        let time: kuvo_peers::setup_lists::Clock =
            Arc::new(move || now.load(Ordering::SeqCst) as i64);
        let (peers, wire) = if network {
            let (key, other) = if studio {
                (STUDIO, ATLAS)
            } else {
                (ATLAS, STUDIO)
            };
            let (peers, wire) = connect_as(root, key, other, true, served, time).await;
            (peers, Some(wire))
        } else {
            let roster = Roster {
                here: Some(public(STUDIO)),
                name: name.into(),
                main: None,
                members: vec![],
            };
            (
                ResidentPeers::start_with_bridge(
                    root,
                    roster,
                    None,
                    None,
                    time,
                    None,
                    &[FEATURE, WISHES_FEATURE, FILES_FEATURE, CREATED_FEATURE, FROM_FEATURE, MANAGE_FEATURE, CALL_OFF_FEATURE],
                    false,
                    false,
                )
                .await
                .unwrap(),
                None,
            )
        };
        let peers = Arc::new(peers);
        let (local, ids) = populate(root, studio);
        peers.local(local).await;
        let store = SessionStore::new(root.join("agents/sessions"));
        for id in &ids {
            if store.read(id).await.unwrap().is_some() {
                continue;
            }
            store.begin(NewSession{
                id:id.clone(),title:Some(id.clone()),directory:root.join("chats").display().to_string(),agent:None,
                model:json!({"providerID":"claude-code","id":if studio{"first"}else{"second"}}),permissions:None,
                metadata:json!({"kuvo":{"startedBy":if id==BUILD||id==UNUSED{LEAD}else{"ses_parent"}}}).as_object().unwrap().clone()
            }).await.unwrap();
        }
        let (tx, messages) = mpsc::unbounded_channel();
        let agent = Arc::new(Agent {
            store: store.clone(),
            directory: peers.clone(),
            messages: tx,
            tick: AtomicU64::new(kuvo_store::now_ms_u64()),
            running: watch::channel(Arc::default()).0,
            waiting: watch::channel(Arc::default()).0,
            observed: watch::channel(BTreeSet::new()).0,
            unable: Default::default(),
            queues: Default::default(),
            line: std::sync::Mutex::new(std::fs::read(root.join("line.json")).map(|line| serde_json::from_slice(&line).unwrap()).unwrap_or_default()),
            kept: root.join("line.json"),
            gate: Default::default(),
        });
        let engine = Engine::new(root.to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(agent.clone())
            .with_agent_sessions(agent.clone());
        let mut registry = Registry::new();
        let sessions = engine.register(&mut registry);
        let bots = Bots::new(
            Setting {
                home: root.into(),
                account: root.into(),
                name: name.into(),
                is_mac: false,
            },
            Wakes::new(root, engine.clone(), Taken::at_start(root).await.unwrap()),
            peers.reader(),
            sessions.clone(),
            engine.clone(),
            Arc::new(NoSetup),
        );
        let work = Work::new(
            WorkSettings::new(root, root, false),
            root,
            sessions.clone(),
            peers.reader(),
            Arc::new(NoSetup),
            bots,
        );
        if let Some(relay) = peers.relay_handle() {
            let source = Arc::new(placements::Given(work.placements.clone()));
            let (link, _) = kuvo_peers::project_link::Link::start(peers.reader(), relay, source).unwrap();
            work.placements.attach(link);
        }
        let accepted = setup.handle();
        let owners = kuvo_peers::ownership::Handle::new(
            peers.reader(),
            None,
            bootstrap.devices,
            move || accepted.ownership_state(),
        );
        let memory = kuvo_peers::memory_read::Handle::new(peers.reader(), None, || None);
        let queue = queue::register(
            &mut registry,
            root,
            sessions,
            engine.clone(),
            setup.handle(),
            queue::Network {
                peers: peers.reader(),
                relay: None,
                owners,
                memory,
            },
        )
        .await
        .unwrap();
        queue.load(Default::default()).await.unwrap();
        work.attach_start_link(queue.start_link());
        let group_chats = resident::open(root, &peers, &work, &queue, engine.clone())
            .await
            .unwrap();
        // As a conversation's own line goes on after a restart.
        agent.goes_on(None).await;
        (
            Self {
                home,
                peers,
                agent,
                messages,
                group_chats,
                work,
                engine,
                _setup: setup,
                _queue: queue,
                clock,
                routes: registry.build(Default::default()),
            },
            wire,
        )
    }
    async fn single() -> Self {
        Self::boot(tempfile::tempdir().unwrap(), true, false)
            .await
            .0
    }
    fn here(&self) -> String {
        self.peers.reader().view().roster.local().id
    }
    fn saved(&self, r: &GroupChatRef) -> GroupChat {
        Store::new(self.home.path()).load(&r.id).unwrap()
    }
    /// The stand-in keeps both relay sockets open during a cut. As on a warm
    /// resume, only the returning computer announces itself. The other has to
    /// hear it through the relay before it can send any waiting work.
    async fn comes_back(&self, link: &watch::Sender<bool>, other: &Machine) {
        assert!(!link.send_replace(true));
        self.peers.refresh_after_wake().await;
        timeout(LIMIT, other.ready()).await.expect("the peer heard the returning computer");
    }

    async fn ready(&self) {
        let mut reader = self.peers.reader();
        loop {
            let list = self.group_chats.candidates().await.unwrap();
            if list.candidates.iter().filter(|p| p.can_join).count() == 6 {
                return;
            }
            reader.changed().await.unwrap()
        }
    }
    async fn create(&self) -> GroupChatRef {
        let answer = request(
            self.group_chats.clone(),
            self.here(),
            "kuvo/group_chats",
            Some(json!({"operation":"create","leader":"bot_ivy","host":self.here()})),
            200,
        )
        .await;
        serde_json::from_value(answer["groupChat"].clone()).unwrap()
    }
    async fn send(&self, r: &GroupChatRef, text: &str, mentions: Value) {
        let body = json!({"groupChat":r,"operation":text,"text":text,"mentions":mentions,"pasted":[]});
        let answer = request(
            self.group_chats.clone(),
            self.here(),
            &format!("kuvo/group_chats/{}/send", r.id),
            Some(body),
            200,
        )
        .await;
        assert_eq!(answer["status"], "accepted");
    }
    async fn landed(&mut self, session: &str) -> Value {
        // (Longer than the 15 seconds after which mail that got lost is sent again.)
        let (id, row) = timeout(Duration::from_secs(40), self.messages.recv())
            .await
            .unwrap_or_else(|_| {
                let store = Store::new(self.home.path());
                panic!(
                    "No turn for {session}, group_chats {:?}",
                    store
                        .list()
                        .unwrap()
                        .iter()
                        .map(|id| store.load(id))
                        .collect::<Vec<_>>()
                )
            })
            .unwrap();
        assert_eq!(id, session, "{row}");
        row
    }
    async fn take(&mut self, session: &str) -> Value {
        let row = self.landed(session).await;
        self.agent.start(session);
        row
    }
    /// As `take`, for what another computer only tries again after a while.
    async fn take_later(&mut self, session: &str) {
        let (id, _) = loop {
            match timeout(Duration::from_millis(50), self.messages.recv()).await {
                Ok(row) => break row.unwrap(),
                Err(_) => pass(15).await,
            }
        };
        assert_eq!(id, session);
        self.agent.start(session);
    }
    async fn answer(&self, session: &str, name: &str, args: Value) -> kuvo_work::work::watch::tools::Said {
        self.step(session, name, &args).await;
        self.runs(session, name, &args).await
    }
    /// The conversation has the step that makes this call.
    async fn step(&self, session: &str, name: &str, args: &Value) {
        let n = self.agent.tick();
        let step = json!({"id":format!("msg_step{n}"),"type":"assistant","time":{"created":n},
          "content":[{"type":"tool","name":kuvo_store::own_tools::named(name),"id":format!("call_{n}"),"state":{"status":"running","input":args}}]});
        self.agent
            .store
            .write_messages(session, vec![step])
            .await
            .unwrap();
    }
    /// The call itself, as the box gets it.
    async fn runs(&self, session: &str, name: &str, args: &Value) -> kuvo_work::work::watch::tools::Said {
        // (On the heap, as a route's is: held in every caller, it's too much for a test's stack.)
        Box::pin(self.work.agent_tool(name, args.as_object().unwrap(), Some(session), None, None, &Default::default()))
            .await
            .unwrap()
    }
    async fn call(&self, session: &str, name: &str, args: Value) -> ToolReceipt {
        let answer = self.answer(session, name, args).await;
        assert!(
            !answer.refused,
            "{name}: {} {:?}",
            answer.text,
            self.agent.recent(session, 4).await.unwrap()
        );
        // (An agent reads every name in snake_case, and no link: nothing opens one.)
        let mut said: Value = serde_json::from_str(&answer.text).unwrap();
        assert!(said["outcome"].get("link").is_none(), "{said}");
        if said["outcome"]["kind"] == "opened" { said["outcome"]["link"] = "".into(); }
        serde_json::from_value(from_what_agents_read(said)).unwrap()
    }
    /// The call changes nothing, and the turn stays.
    async fn refused(&self, session: &str, name: &str, args: Value) -> String {
        let answer = self.answer(session, name, args).await;
        assert!(answer.refused, "{name}: {}", answer.text);
        answer.text
    }
    async fn open(&self, purpose: &str, members: Value) -> GroupChatRef {
        let r = self.open_here(purpose, members).await;
        self.complete(LEAD).await;
        r
    }
    /// The conversation begins a turn of its own, from a message of yours.
    async fn write_to(&self, session: &str, text: &str) {
        self.complete(session).await;
        let n = self.agent.tick();
        // (After all the chats have so far, whose clock also goes by the time that really passed.)
        let store = Store::new(self.home.path());
        let at = store.list().unwrap().iter().map(|id| store.load(id).unwrap().updated_at).max().unwrap_or(n) + 1;
        self.agent.store.write_messages(session, vec![
            json!({"type":"user","id":format!("msg_{n}"),"text":text,"time":{"created":at}})
        ]).await.unwrap();
        self.agent.start(session);
    }
    async fn open_here(&self, purpose: &str, members: Value) -> GroupChatRef {
        self.agent.end(LEAD);
        let n = self.agent.tick();
        self.agent.store.write_messages(LEAD,vec![
            json!({"type":"idle","id":format!("idl_{n}"),"time":{"created":n}}),
            json!({"type":"user","id":format!("msg_{n}"),"text":purpose,"time":{"created":self.agent.tick()}})
        ]).await.unwrap();
        self.agent.start(LEAD);
        self.call(
            LEAD,
            "group_chat_open",
            json!({"name":"Review","purpose":purpose,"members":members}),
        )
        .await
        .group_chat
    }
    async fn plan(&mut self, sources: Value) {
        self.take(LEAD).await;
        self.call(LEAD,"group_chat_plan",json!({"points":[{"id":"p","question":"What changes the decision?","sources":sources}]})).await;
    }
    async fn ask(&mut self, member: Value, need: Value) {
        self.take(LEAD).await;
        self.call(
            LEAD,
            "group_chat_floor",
            json!({"point":"p","question":"What did you find?","member":member,"needs":[need]}),
        )
        .await;
    }
    async fn say(&mut self, session: &str, text: &str) -> Value {
        let row = self.landed(session).await;
        self.agent.wait_for_read(row["id"].as_str().unwrap()).await;
        self.agent.start(session);
        self.call(session, "group_chat_say", json!({"text":text})).await;
        row
    }
    async fn finish(&mut self, summary: &str) -> GroupChatResult {
        self.take(LEAD).await;
        self.finish_now(json!({"summary":summary,"decided":[{"point":"p","text":summary,"why":"The evidence supports this choice.","cites":{}}],"open":[]})).await
    }
    async fn finish_now(&self, args: Value) -> GroupChatResult {
        let receipt = self.call(LEAD, "group_chat_finish", args).await;
        let ToolOutcome::Finished { result } = receipt.outcome else {
            panic!("{receipt:?}")
        };
        let saved = self.saved(&receipt.group_chat);
        assert_eq!(saved.result(), Some(&result));
        assert_eq!(
            saved
                .messages
                .iter()
                .filter(|m| m.kind == MessageKind::Result)
                .count(),
            saved.results.len()
        );
        assert!(saved.grant.is_none());
        result
    }
    async fn joined(&self, r: &GroupChatRef) {
        self.wait_saved(r, |chat| chat.members.iter().all(|m| m.admission.status == Admission::Joined)).await;
    }
    /// The chat as an app here is told it, with what its speaker does.
    async fn detail_told(&self, r: &GroupChatRef) -> Value {
        let mut routes = Registry::new();
        let lines = routes::Everywhere { engine: self.engine.clone(), peers: self.peers.reader() };
        routes::register_resident(&mut routes, Ok(self.group_chats.clone()), self.here(), Some(Arc::new(lines)));
        let request = DispatchRequest {
            path: format!("kuvo/group_chats/{}?host={}&after=0", r.id, r.host),
            method: "GET".parse().unwrap(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let reply = routes.build(Default::default()).dispatch(request, Default::default()).await;
        serde_json::from_slice(&reply.body.collect().await.unwrap().to_bytes()).unwrap()
    }
    /// Its line at the foot of the chat: how it looks and what it says, or why it's waited for.
    async fn foot(&self, r: &GroupChatRef) -> (String, String) {
        let told = self.detail_told(r).await;
        match &told["line"]["line"] {
            Value::Null => ("waits".into(), told["waiting"]["whyWords"].as_str().unwrap_or_default().into()),
            line => {
                assert!(told["waiting"].is_null() || told["waiting"]["whyWords"] == "", "{told}");
                let words = [&line["verb"], &line["object"]].map(|words| words.as_str().unwrap_or_default());
                (line["look"].as_str().unwrap().into(), words.join(" ").trim().into())
            }
        }
    }
    /// What `session` stands still for here, as this computer's lists tell the others too.
    async fn asks_you(&self, session: &str, asks: bool) {
        self.agent.waiting.send_replace(Arc::new(asks.then(|| kuvo_engine::AgentWaiting {
            id: "per_1".into(), session: session.into(), at: 5,
            ask: kuvo_engine::AgentAsk::Permission { action: "external_directory".into(), resources: vec!["/elsewhere/*".into()] },
        }).into_iter().collect()));
        let mut local = (*self.peers.reader().view().local).clone();
        let row = local.list.as_mut().unwrap().sessions.get_mut(session).unwrap();
        let row = Arc::make_mut(row);
        row.facts.running = Some(true);
        row.facts.asked = asks.then(|| 5.into());
        self.peers.local(local).await;
    }
    /// Everyone was told the result, and nothing of it is still on its way.
    async fn delivered(&self, r: &GroupChatRef) -> GroupChat {
        self.wait_saved(r, |chat| chat.outbox.iter().all(|d| d.status != DeliveryStatus::Pending)).await
    }
}
fn need(source: &str) -> Value {
    json!({"point":"p","stage":"gather","source":source})
}
fn sources() -> Value {
    json!([{"id":"a","role":"implementation"},{"id":"b","role":"review"}])
}
async fn machines() -> (Machine, Machine, tokio::task::JoinHandle<()>) {
    let (a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
    let (b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
    let bridge = forward(one.unwrap(), two.unwrap());
    tokio::join!(a.ready(), b.ready());
    (a, b, bridge)
}

/// As `machines`, on a connection that can be cut.
async fn machines_on(connected: watch::Receiver<bool>) -> (Machine, Machine, tokio::task::JoinHandle<()>) {
    let (a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
    let (b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
    let bridge = forward_while(one.unwrap(), two.unwrap(), connected);
    tokio::join!(a.ready(), b.ready());
    (a, b, bridge)
}

thread_local! {
    // Both computers share this test's single-thread clock. A jump during a real disk read
    // would use up the queue's one second to check the account and hold a prompt until idle.
    static READS: watch::Sender<()> = watch::channel(()).0;
}

async fn pass(seconds: u64) {
    READS.with(Clone::clone).closed().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

/// Run the part and mail timers only until the event arrives. The test's outer timeout
/// counts every step too. Keep listening to the same event across steps.
async fn advance_until<T>(event: impl std::future::Future<Output = T>) -> T {
    tokio::pin!(event);
    loop {
        if let Ok(value) = timeout(Duration::from_millis(30), &mut event).await {
            return value;
        }
        relays_heard().await;
        pass(30).await;
    }
}

#[tokio::test]
async fn slow_local_and_remote_speakers_report_their_actual_turn_outcome() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a
            .open("Can we ship?", json!([{"session":BUILD},{"session":NEON}]))
            .await;
        a.plan(sources()).await;
        for (session, source) in [(BUILD, "a"), (NEON, "b")] {
            a.ask(json!({"session":session}), need(source)).await;
            let speaker = if session == BUILD { &mut a } else { &mut b };
            let row = speaker.landed(session).await;
            let prompt = row["id"].as_str().unwrap();
            speaker.agent.wait_for_read(prompt).await;
            speaker.agent.start(session);
            let n = speaker.agent.tick();
            speaker.agent.store.write_messages(session, vec![json!({
                "type":"idle","id":format!("idl_{n}"),"time":{"created":n},"outcome":"failed"
            })]).await.unwrap();
            speaker.agent.end(session);

            let saved = a
                .wait_saved(&r, |chat| {
                    chat.grant
                        .as_ref()
                        .is_some_and(|g| g.key.member == chat.leader_id())
                })
                .await;
            let question = saved.agenda[0]
                .needs
                .iter()
                .find(|o| o.need.source == source && o.need.stage == Stage::Gather)
                .unwrap();
            assert_eq!(question.settled, None);
            assert_eq!(question.missed[0].how, Settlement::Failed);
        }
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn brainstorm_across_models_leaves_nothing_but_its_turns_in_each_conversation() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Offline search?",json!([{"session":BUILD},{"session":NEON},{"session":UNUSED}])).await;
        a.plan(sources()).await;
        a.ask(json!({"session":BUILD}),need("a")).await;
        a.say(BUILD,"Index titles.").await;
        a.ask(json!({"session":NEON}),need("b")).await;
        let row=b.say(NEON,"Include tags for the train study.").await;
        assert!(row["text"].as_str().unwrap().contains("Index titles."));
        assert!(a.take(LEAD).await["text"].as_str().unwrap().contains("Include tags"));
        let result=a.finish_now(json!({"summary":"Index titles and tags.","decided":[{"point":"p","text":"Index titles and tags.","why":"Train study","cites":{}}],"open":[]})).await;
        a.delivered(&r).await;
        assert!(a.messages.try_recv().is_err(),"nobody asked for it, so nobody is told");
        for row in a.agent.recent(LEAD,100).await.unwrap(){
            assert!(row["metadata"]["kuvo"]["groupChatResult"].is_null());
        }
        assert_eq!(result.summary,"Index titles and tags.");
        assert!(a.agent.recent(UNUSED,10).await.unwrap().iter().all(|m|m["type"]!="user"));
        assert_eq!(b.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().summary.state,GroupChatState::Resting);
        relay.abort()
    }).await.unwrap()
}

#[tokio::test]
async fn app_and_service_save_the_same_field_and_fallback() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a
            .open(
                "Agree on the API.",
                json!([{"session":BUILD}]),
            )
            .await;
        a.plan(sources()).await;
        a.ask(json!({"session":BUILD}), need("a")).await;
        a.say(BUILD, "App reads displayName and falls back to title.")
            .await;
        a.take(LEAD).await;
        a.call(LEAD, "group_chat_add", json!({
            "additions":[{"member":{"session":NEON},"need":need("b")}],
            "floor":{"point":"p","question":"Can the service provide that field?","needs":[need("b")]}
        })).await;
        // Meanwhile the leader could go on with the other question. It leaves it.
        a.take(LEAD).await;
        a.complete(LEAD).await;
        b.say(NEON, "Service sends displayName with title as fallback.")
            .await;
        let result = a.finish("Use displayName with title as fallback.").await;
        let saved = a.saved(&r);
        assert_eq!(saved.result(), Some(&result));
        assert_eq!(
            saved
                .messages
                .iter()
                .filter(|m| m.text.contains("displayName") && m.text.contains("title"))
                .count(),
            3
        );
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn builder_answers_review_directly_and_the_recommendation_cannot_merge() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Is this ready?",json!([{"session":BUILD},{"session":NEON}])).await;
        a.plan(sources()).await;
        a.ask(json!({"session":NEON}),need("b")).await;
        b.take(NEON).await;
        b.call(NEON,"group_chat_say",json!({"text":"Builder, did it survive restart?","objections":["The recovery test was missing."]})).await;
        let answer=a.saved(&r).grant.unwrap().needs.into_iter().find(|n|n.stage==Stage::Resolve).unwrap();
        a.ask(json!({"session":BUILD}),json!(answer)).await;
        let prompt=a.say(BUILD,"Fixed the replay and the recovery test passed.").await;
        assert!(prompt["text"].as_str().unwrap().contains("The recovery test was missing."));
        let rebuttal=a.saved(&r).grant.unwrap().needs[0].clone();
        assert!(rebuttal.rebuttal);
        a.ask(json!({"session":NEON}),json!(rebuttal)).await;
        let row=b.say(NEON,"The fix covers my concern.").await;
        assert!(row["text"].as_str().unwrap().contains("recovery test passed"));
        a.take(LEAD).await;
        let result=a.finish_now(json!({"summary":"Recommend merging","decided":[{"point":"p","text":"Merge","why":"Recovery passed","recommendation":true,"cites":{}}],"open":[],"go":true,"assignments":[{"member":{"session":BUILD},"task":"Merge now"}]})).await;
        assert!(result.decided[0].recommendation);
        let saved=a.saved(&r);
        assert_eq!(saved.results[0].tasks[0].status,TaskStatus::Proposed);
        assert_eq!(saved.messages.iter().filter(|m|m.text.starts_with("Fixed the replay")).count(),1);
        assert!(a.messages.try_recv().is_err());
        relay.abort();
    }).await.unwrap()
}

#[tokio::test]
async fn ask_the_expert_without_a_viewer() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a
            .open("When did the pilot run?", json!([{"bot":"bot_expert"}]))
            .await;
        a.plan(json!([{"id":"a","role":"Archive"}])).await;
        a.ask(json!({"bot":"bot_expert"}), need("a")).await;
        a.say(EXPERT, "The archived pilot ran in 2024.").await;
        assert_eq!(
            a.finish("The pilot ran in 2024.").await.end,
            EndKind::Decided
        );
        let saved = a.saved(&r);
        assert_eq!(
            saved
                .messages
                .iter()
                .filter(|m| m.author == Some(MemberId::Bot("bot_expert".into())))
                .count(),
            1
        );
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_leader_that_plans_as_it_opens_gets_one_answer_and_hears_later_news_from_its_member() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open_here("Which five features go on X?", json!([{"bot":"bot_expert"}])).await;
        let points = json!([{"id":"p","question":"Which five?","sources":[{"id":"a","role":"Archive","essential":true}]}]);
        a.call(LEAD, "group_chat_plan", json!({"group_chat":r,"points":points})).await;
        a.ask(json!({"bot":"bot_expert"}), need("a")).await;
        let asked = a.say(EXPERT, "Group chats, Undo, Storage, Teams and Insights.").await;
        a.finish("Those five.").await;
        let saved = a.saved(&r);
        assert_eq!(saved.state, GroupChatState::Resting);
        assert_eq!(saved.results.len(), 1);
        let turns = |chat: &GroupChat| chat.outbox.iter().filter(|d| matches!(d.effect, Effect::Prompt(_))).count();
        // Opening, choosing, answering and writing the result.
        assert_eq!(turns(&saved), 4);
        let late = a.refused(EXPERT, "group_chat_say", json!({"text":"Also…"})).await;
        assert!(late.contains("at rest"), "{late}");
        let late = a.refused(EXPERT, "group_chat_say", json!({"group_chat":r,"text":"Also…"})).await;
        assert!(late.contains("at rest"), "an old group turn passed for a new message: {late}");
        assert_eq!(a.saved(&r).messages, saved.messages);
        a.write_to(EXPERT, "Undo isn’t out yet, tell them.").await;
        a.call(EXPERT, "group_chat_say", json!({"group_chat":r,"text":"Undo isn’t out yet."})).await;
        let told = a.take(LEAD).await;
        assert!(told["text"].as_str().unwrap().contains("Undo isn’t out yet."));
        assert_ne!(asked["id"], told["id"]);
        a.finish_now(json!({"summary":"Four, without Undo.","decided":[],"open":[]})).await;
        assert_eq!(a.saved(&r).results.len(), 2);
        assert!(a.messages.try_recv().is_err());
    })
    .await
    .unwrap()
}

/// What the chat tells the leader of a member (its name, its conversation) names it in every action.
#[tokio::test]
async fn a_leader_names_a_member_as_the_group_chat_does_and_hears_what_comes_next() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open_here("Which index?", json!([{"bot":"bot_expert"},{"session":BUILD}])).await;
        let points = json!([{"id":"p","question":"Which?","sources":[
            {"id":"a","role":"Archive","member":{"bot":"archive"},"essential":true},
            {"id":"b","role":"Build","member":{"bot":"Builder"}},
        ]}]);
        let planned = a.answer(LEAD, "group_chat_plan", json!({"group_chat":r,"points":points})).await;
        assert!(!planned.refused && planned.text.contains("End your turn now."), "{}", planned.text);
        a.complete(LEAD).await;
        a.ask(json!({"session":EXPERT}), need("a")).await;
        a.say(EXPERT, "The archive says B-tree.").await;
        let sources = a.saved(&r).agenda[0].plan.sources.iter().map(|s| s.member.clone()).collect::<Vec<_>>();
        assert_eq!(sources, [Some(MemberId::Bot("bot_expert".into())), Some(MemberId::Session(BUILD.into()))]);
        a.take(LEAD).await;
        let ask = |member: Value| json!({"point":"p","question":"And you?","member":member});
        let nobody = a.refused(LEAD, "group_chat_floor", ask(json!({"bot":"Nobody"}))).await;
        assert!(nobody.contains("one of those in this group chat"), "{nobody}");
        // Answered: what's left is someone else's, and it says what that is.
        let answered = a.refused(LEAD, "group_chat_floor", ask(json!({"bot":"Archive"}))).await;
        assert!(answered.contains("needs") && answered.contains(r#""source":"b""#), "{answered}");
        // A question without its need goes for the one that's theirs.
        a.call(LEAD, "group_chat_floor", ask(json!({"bot":"Builder"}))).await;
        a.say(BUILD, "So does the code.").await;
        assert!(a.saved(&r).messages.iter().any(|m| m.text == "So does the code."));
    })
    .await
    .unwrap()
}

#[test]
fn the_bot_you_asked_tells_you_the_first_result_once_even_after_another_leads() {
    let (home, r) = run_cold(async {
        let mut a = Machine::single().await;
        a.write_to(LEAD, "Ask the others which five features go on X.").await;
        let r = a.call(LEAD, "group_chat_open", json!({
            "name":"Five for X","purpose":"Which five?","asked":true,"members":[{"bot":"bot_expert"}]
        })).await.group_chat;
        assert_eq!(a.saved(&r).asked_of, Some(MemberId::Bot("bot_ivy".into())));
        a.complete(LEAD).await;
        let turn = a.take(LEAD).await;
        let waiting = a.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().waiting.clone().unwrap();
        assert!(waiting.leads);
        let lead = json!({"action":"lead","body":{"operation":"lead","groupChat":r,"leader":"bot_expert","waiting":waiting.id}});
        a.group_chats.client(a.here(), serde_json::from_value(lead).unwrap()).await.unwrap();
        a.complete(LEAD).await;
        let taken = a.take(EXPERT).await;
        assert_eq!(taken["metadata"]["kuvo"]["groupTurn"]["name"], "Five for X");
        assert_ne!(taken["id"], turn["id"]);
        a.call(EXPERT, "group_chat_finish", json!({"summary":"Undo and Teams.","decided":[],"open":[]})).await;
        a.complete(EXPERT).await;
        let told = a.take(LEAD).await;
        assert_eq!(told["metadata"]["kuvo"]["groupResult"]["groupChat"], json!(r));
        assert!(told["metadata"]["kuvo"]["groupChatGrant"].is_null());
        assert_eq!(told["metadata"]["kuvo"]["person"], false);
        assert!(told["text"].as_str().unwrap().contains("Undo and Teams."));
        let sent = a.answer(LEAD, "send_message", json!({"to":BUILD,"text":"Post them"})).await;
        assert!(!sent.refused, "{}", sent.text);
        assert!(a.agent.recent(BUILD, 4).await.unwrap().iter().any(|row| row["text"].as_str().is_some_and(|text| text.contains("Post them"))));
        a.complete(LEAD).await;
        a.delivered(&r).await;
        (a.home, r)
    });
    run_cold(async {
        let mut a = Machine::boot(home, true, false).await.0;
        a.send(&r, "And for LinkedIn?", json!([])).await;
        a.take(EXPERT).await;
        a.call(EXPERT, "group_chat_finish", json!({"summary":"The same.","decided":[],"open":[]})).await;
        assert_eq!(a.delivered(&r).await.results.len(), 2);
        assert!(a.messages.try_recv().is_err(), "a later result is only in the chat");
    });
}

#[tokio::test]
async fn research_keeps_both_sources_and_the_unresolved_question() {
    timeout(LIMIT,async{
        let mut a=Machine::single().await;
        let r=a.open("Which index?",json!([{"session":BUILD},{"bot":"bot_expert"}])).await;
        a.plan(sources()).await;
        a.ask(json!({"session":BUILD}),need("a")).await;
        a.say(BUILD,"The benchmark favors titles.").await;
        a.ask(json!({"bot":"bot_expert"}),need("b")).await;
        a.say(EXPERT,"Field interviews favor tags.").await;
        a.take(LEAD).await;
        let result=a.finish_now(json!({"summary":"Two different tradeoffs","decided":[],"open":[{"point":"p","question":"Which tradeoff matters?","positions":["Fast title search","Better recall with tags"],"cites":{"messages":[2,4]}}]})).await;
        assert_eq!(result.end,EndKind::Open);
        assert!(result.decided.is_empty());
        assert_eq!(result.open[0].positions.len(),2);
        let saved=a.saved(&r);
        assert_eq!(result.open[0].cites.messages.iter().map(|s|saved.messages[*s as usize-1].text.as_str()).collect::<Vec<_>>(),["The benchmark favors titles.","Field interviews favor tags."]);
    }).await.unwrap()
}

#[tokio::test]
async fn polite_repetition_and_an_unanswered_objection_leave_distinct_results() {
    timeout(LIMIT,async{
        let mut a=Machine::single().await;
        for dissent in [false,true]{
            let r=a.open("Adopt the change?",json!([{"session":BUILD}])).await;
            a.plan(json!([{"id":"a","role":"Builder"}])).await;
            a.ask(json!({"session":BUILD}),need("a")).await;
            a.take(BUILD).await;
            if dissent{
                a.call(BUILD,"group_chat_say",json!({"text":"No","objections":["It loses offline edits."]})).await;
                a.take(LEAD).await;
                let result=a.finish_now(json!({"summary":"Unresolved","decided":[],"open":[{"point":"p","question":"Which risk is acceptable?","positions":["Ship now"],"cites":{}}]})).await;
                assert_eq!(result.end,EndKind::Open);
                assert!(result.open[0].positions.contains(&"It loses offline edits.".to_string()));
            }else{
                a.call(BUILD,"group_chat_say",json!({"text":"Agreed."})).await;
                a.ask(json!({"session":BUILD}),json!({"point":"p","source":"a","stage":"propose"})).await;
                a.say(BUILD,"Agreed.").await;
                assert_eq!(a.saved(&r).grant.unwrap().kind,GrantKind::Record);
                assert_eq!(a.finish("Keep it.").await.end,EndKind::Decided);
            }
        }
    }).await.unwrap()
}

#[tokio::test]
async fn vps_manager_on_mini_can_advise_and_gets_a_deploy_only_once_you_say_yes() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Why is CPU high?",json!([{"bot":"bot_manager"},{"session":BUILD}])).await;
        a.plan(sources()).await;
        a.ask(json!({"bot":"bot_manager"}),need("a")).await;
        b.say(MANAGER,"CPU usage rose with the new deployment.").await;
        a.take(LEAD).await;
        let result=a.finish_now(json!({"summary":"Investigate before deploying","decided":[],"open":[],"assignments":[{"member":{"session":BUILD},"task":"Check the screenshot"},{"member":{"bot":"bot_manager"},"task":"Deploy"}],"go":true})).await;
        a.delivered(&r).await;
        let group_chat=a.saved(&r);
        assert!(group_chat.tasks().all(|t|t.status==TaskStatus::Proposed));
        let start=json!({"operation":"start","groupChat":r,"ask":format!("split:{}",result.id),"yes":true});
        assert!(b.messages.try_recv().is_err() && a.messages.try_recv().is_err());
        request(a.group_chats.clone(),a.here(),&format!("kuvo/group_chats/{}/answer",r.id),Some(start),200).await;
        assert!(b.take(MANAGER).await["text"].as_str().unwrap().contains("Deploy"));
        relay.abort()
    }).await.unwrap()
}

#[tokio::test]
async fn a_remote_witness_that_goes_offline_is_waited_for_until_you_stop() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a
            .open("Is the witness available?", json!([{"session":NEON}]))
            .await;
        a.plan(json!([{"id":"a","role":"Remote witness","essential":true}]))
            .await;
        a.ask(json!({"session":NEON}), need("a")).await;
        b.take(NEON).await;
        let asked = a.saved(&r).grant;
        relay.abort();
        a.clock.fetch_add(3 * 24 * 3_600_000, Ordering::SeqCst);
        let path = format!("kuvo/group_chats/{}", r.id);
        let post = async |what: &str, body: Value| {
            request(a.group_chats.clone(), a.here(), &format!("{path}/{what}"), Some(body), 200).await
        };
        post("viewed", json!({"operation":"read","groupChat":r,"through":1})).await;
        assert_eq!(a.saved(&r).grant, asked);
        assert!(a.saved(&r).results.is_empty());
        post("stop", json!({"operation":"stop","groupChat":r})).await;
        let stopped = a.saved(&r);
        assert_eq!(stopped.state, GroupChatState::Resting);
        assert_eq!(stopped.messages.last().unwrap().text, "You stopped the chat before Neon answered.");
        // It can still go on, with the same question open.
        a.send(&r, "Write down what we know.", json!([])).await;
        a.take(LEAD).await;
        let refused = a.refused(LEAD, "group_chat_finish", json!({"summary":"The witness was unavailable.","decided":[],"open":[]})).await;
        assert!(refused.contains("Remote witness hasn’t been asked"), "{refused}");
    })
    .await
    .unwrap()
}

// Drop the whole runtime between steps. Only the scratch home and the
// public reference cross the boundary, including at an outstanding grant.
fn run_cold<T>(f: impl std::future::Future<Output = T>) -> T {
    run_cold_within(LIMIT, f)
}
fn run_cold_within<T>(limit: Duration, f: impl std::future::Future<Output = T>) -> T {
    // Booting both test computers can put over 100 KiB in this future.
    // Move it once before the runtime and timeout each wrap it by value.
    let f = Box::pin(f);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async { timeout(limit, f).await.unwrap() })
}
#[test]
fn design_critique_recovers_draft_and_prompt_then_a_mention_follows_the_leaders_turn() {
    let (home, r) = run_cold(async {
        let mut a = Machine::single().await;
        let r = a.create().await;
        assert_eq!(a.saved(&r).state, GroupChatState::AwaitingPurpose);
        assert!(a.messages.try_recv().is_err());
        (a.home, r)
    });
    let (home, original) = run_cold(async {
        let mut a = Machine::boot(home, true, false).await.0;
        let waiting = a.group_chats.detail(r.clone(), 0.into()).await.unwrap();
        assert_eq!(waiting.borrow().summary.state, GroupChatState::AwaitingPurpose);
        let leader = waiting.borrow().members[0].person.clone();
        assert_eq!(serde_json::to_value(&leader.look).unwrap(), json!({"color":"sky","shape":"round","face":"calm"}));
        assert!(a.messages.try_recv().is_err());
        a.send(&r, "Review the layout.", json!([])).await;
        a.send(&r, "Review the layout.", json!([])).await;
        let row = a.landed(LEAD).await;
        let key: GrantKey =
            serde_json::from_value(row["metadata"]["kuvo"]["groupChatGrant"].clone()).unwrap();
        a.agent.wait_for_read(&key.prompt).await;
        assert_eq!(key.member, MemberId::Bot("bot_ivy".into()));
        assert_eq!(a.saved(&r).messages.len(), 1);
        (a.home, key)
    });
    run_cold(async {
        let mut a = Machine::boot(home, true, false).await.0;
        // The previous resident confirmed delivery, but the held turn
        // only starts after the replacement has reattached to the prompt.
        a.agent.wait_for_read(&original.prompt).await;
        assert_eq!(a.saved(&r).grant.unwrap().key, original);
        a.agent.start(LEAD);
        a.call(LEAD,"group_chat_plan",json!({"points":[{"id":"p","question":"Accessible?","sources":[{"id":"a","role":"Critic"}]}]})).await;
        a.take(LEAD).await;
        a.call(
            LEAD,
            "group_chat_add",
            json!({"additions":[{"member":{"session":BUILD},"need":need("a")}],
            "floor":{"point":"p","question":"Can you read it?","needs":[need("a")]}}),
        )
        .await;
        a.say(BUILD, "Increase the label size.").await;
        let proposal = a.take(LEAD).await;
        a.send(&r, "What about dark mode?", json!([{"session":BUILD}]))
            .await;
        // The leader keeps its turn, and can't settle it over your message.
        let refused = a.refused(LEAD, "group_chat_finish", json!({"summary":"Larger labels.","decided":[],"open":[]})).await;
        assert!(refused.contains("End your turn"), "{refused}");
        a.complete(LEAD).await;
        let reply = a.say(BUILD, "Use a brighter label.").await;
        assert!(reply["text"].as_str().unwrap().contains("dark mode"));
        let fresh = a.take(LEAD).await;
        assert_ne!(proposal["id"], fresh["id"]);
        assert!(
            fresh["text"]
                .as_str()
                .unwrap()
                .contains("Use a brighter label.")
        );
        a.finish_now(json!({"summary":"Make labels larger and brighter.","decided":[{"point":"p","text":"Adjust the labels.","why":"Readability","cites":{}}],"open":[]})).await;
        assert_eq!(
            a.agent
                .recent(LEAD, 100)
                .await
                .unwrap()
                .iter()
                .filter(|m| m["id"] == original.prompt)
                .count(),
            1
        );
    })
}

// A pipe holds an actual background command until the group chat has committed
// the dependency. No reliance on command speed or timing a sleep.
#[cfg(unix)]
#[tokio::test]
async fn release_waits_for_the_durable_feed_event_and_does_not_publish() {
    timeout(LIMIT,async{
        let mut a=Machine::single().await;
        let r=a.open("Ready to release?",json!([])).await;
        a.plan(json!([{"id":"a","role":"Feed","essential":true}])).await;
        a.take(LEAD).await;
        let pipe=a.home.path().join("feed");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let checks=a.work.group_chat_checks();
        let event=checks.run_tool(&a.engine,json!({"command":"read answer < feed && test \"$answer\" = ready"}).as_object().unwrap(),LEAD,LEAD,
            &json!({"directory":a.home.path()}),false,&Default::default()).await.unwrap().id;
        let until=a.clock.load(Ordering::SeqCst)+120000;
        a.call(LEAD,"group_chat_wait",json!({"need":need("a"),"operation":{"computer":a.here(),"event":event},"needed_by":until})).await;
        let waiting=a.saved(&r);
        assert_eq!(waiting.state,GroupChatState::WaitingForEvidence);
        assert!(waiting.grant.is_none()&&a.messages.try_recv().is_err());
        tokio::task::spawn_blocking(move||std::fs::write(pipe,"ready\n")).await.unwrap().unwrap();
        a.take(LEAD).await;
        let result=a.finish_now(json!({"summary":"Feed passed","decided":[{"point":"p","text":"Proceed","why":"Feed passed","recommendation":true,"cites":{"evidence":[event]}}],"open":[]})).await;
        assert_eq!(result.end,EndKind::Decided);
        let group_chat=a.saved(&r);
        assert!(group_chat.tasks().next().is_none());
        assert_eq!(group_chat.messages.iter().filter(|m|m.text.contains(&event)).count(),1);
        assert!(matches!(group_chat.checks[0].outcome,Some(CheckOutcome::Completed(_))));
    }).await.unwrap()
}

impl Machine {
    async fn wait_saved(&self, r: &GroupChatRef, done: impl Fn(&GroupChat) -> bool) -> GroupChat {
        let mut feed = self.group_chats.detail(r.clone(), 0.into()).await.unwrap();
        loop {
            feed.borrow_and_update();
            let group_chat = self.saved(r);
            if done(&group_chat) {
                return group_chat;
            }
            feed.changed().await.unwrap()
        }
    }
    async fn complete(&self, session: &str) {
        let n = self.agent.tick();
        self.agent.store.write_messages(session,vec![json!({"id":format!("idl_{n}"),"type":"idle","time":{"created":n},"outcome":"completed"})]).await.unwrap();
        self.agent.end(session);
    }
}

#[tokio::test]
async fn independent_job_rechecks_and_starts_the_authorized_task_once() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a
            .open("Check the screenshot", json!([{"session":BUILD}]))
            .await;
        a.take(LEAD).await;
        a.finish_now(
            json!({"summary":"Use the assigned builder.","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":BUILD},"task":"Look at the picture","from":"job"}]}),
        )
        .await;
        let task = a.take(BUILD).await;
        assert_eq!(
            task["metadata"]["kuvo"]["groupChatTask"],
            a.saved(&r).results[0].tasks[0].id
        );
        a.complete(BUILD).await;
        let group_chat = a
            .wait_saved(&r, |r| r.results[0].tasks[0].status == TaskStatus::Completed)
            .await;
        assert_eq!(group_chat.state, GroupChatState::Resting);
        assert!(a.messages.try_recv().is_err());
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn user_starts_the_saved_remote_split_once_in_dependency_order() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Plan the handoff",json!([{"session":BUILD},{"session":NEON}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let result=a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":NEON},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
        let group_chat=a.wait_saved(&r,|r|r.outbox.iter().all(|d|d.status!=DeliveryStatus::Pending)).await;
        assert!(group_chat.tasks().all(|t|t.status==TaskStatus::Proposed));
        let first=json!({"groupChat":r,"ask":format!("split:{}",result.id),"yes":true,"operation":"start"});
        let path=format!("kuvo/group_chats/{}/answer",r.id);
        let receipt=request(a.group_chats.clone(),a.here(),&path,Some(first.clone()),200).await;
        assert_eq!(receipt,request(a.group_chats.clone(),a.here(),&path,Some(first),200).await);
        a.take(BUILD).await;
        assert!(b.messages.try_recv().is_err());
        a.complete(BUILD).await;
        b.take(NEON).await;
        b.complete(NEON).await;
        a.wait_saved(&r,|r|r.tasks().all(|t|t.status==TaskStatus::Completed)).await;
        assert!(a.messages.try_recv().is_err()&&b.messages.try_recv().is_err());
        relay.abort()
    }).await.unwrap()
}

#[tokio::test]
async fn leader_moves_during_a_builder_turn_and_finishes_on_the_original_host() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Can we ship?",json!([{"session":BUILD}])).await;
        a.plan(sources()).await;
        a.ask(json!({"session":BUILD}),need("a")).await;
        a.take(BUILD).await;
        let outstanding=a.saved(&r).grant.unwrap().key;
        // Publish the completed transfer. There is no group chat on the new
        // computer and no second writer while the builder still speaks.
        let mut old=(*a.peers.reader().view().local).clone();
        let mut new=(*b.peers.reader().view().local).clone();
        for record in [(RecordScope::Bot,"bot_ivy".to_string()),(RecordScope::Session,LEAD.to_string())]{
            old.ownership.held.remove(&record);
            new.ownership.held.insert(record);
        }
        let bot=old.bots.as_mut().unwrap().remove("bot_ivy").unwrap();
        new.bots.as_mut().unwrap().insert("bot_ivy".into(),bot);
        let row=old.list.as_mut().unwrap().sessions.remove(LEAD).unwrap();
        new.list.as_mut().unwrap().sessions.insert(LEAD.into(),row);
        let folder=b.home.path().join("bots/bot_ivy");
        std::fs::create_dir_all(&folder).unwrap();
        for file in ["bot.json","session"]{
            std::fs::copy(a.home.path().join("bots/bot_ivy").join(file),folder.join(file)).unwrap();
        }
        b.agent.store.begin(NewSession{id:LEAD.into(),title:Some("Ivy".into()),directory:b.home.path().join("chats").display().to_string(),
            agent:None,model:json!({"providerID":"claude-code","id":"second"}),permissions:None,metadata:Default::default()}).await.unwrap();
        a.peers.local(old).await;
        b.peers.local(new).await;
        let mut reader=a.peers.reader();
        loop{
            if a.group_chats.candidates().await.unwrap().candidates.iter().any(|p|p.can_lead && p.person.name=="Ivy" && p.person.computer.key==b.here()){break}
            reader.changed().await.unwrap();
        }
        assert_eq!(a.saved(&r).grant.unwrap().key,outstanding);
        a.call(BUILD,"group_chat_say",json!({"text":"The recovery test passed."})).await;
        let row=b.take(LEAD).await;
        let key:GrantKey=serde_json::from_value(row["metadata"]["kuvo"]["groupChatGrant"].clone()).unwrap();
        assert_eq!(key.computer,b.here());
        assert_eq!(key.group_chat,r);
        let finish=b.call(LEAD,"group_chat_finish",json!({"summary":"Ready","decided":[{"point":"p","text":"Ready","why":"Checks passed","cites":{}}],"open":[]})).await;
        assert!(matches!(finish.outcome,ToolOutcome::Finished{..}));
        assert_eq!(a.saved(&r).state,GroupChatState::Resting);
        assert!(Store::new(b.home.path()).list().unwrap().is_empty());
        assert!(a.messages.try_recv().is_err());
        relay.abort()
    }).await.unwrap()
}

#[tokio::test]
async fn a_remote_specialist_joins_once_on_the_requested_model() {
    timeout(LIMIT,async{
        let (mut a,mut b,relay)=machines().await;
        let r=a.open("Read the archive.",json!([])).await;
        a.plan(json!([{"id":"a","role":"Archive specialist"}])).await;
        a.take(LEAD).await;
        let receipt=a.call(LEAD,"group_chat_add",json!({
            "additions":[{"member":{"fresh":{"chat":true,"computer":"Atlas","model":"claude-code/second","title":"Archivist"}},"need":need("a")}],
            "floor":{"point":"p","question":"When did the study run?","needs":[need("a")]}
        })).await;
        let ToolOutcome::Added{admissions,..}=receipt.outcome else {panic!("{receipt:?}")};
        let Some(MemberId::Session(id))=&admissions[0].member else{panic!("No reservation")};
        let reply=b.say(id,"The archive says 2024.").await;
        assert!(reply["text"].as_str().unwrap().contains("When did the study run?"));
        a.finish("The study ran in 2024.").await;
        let made=b.agent.session(id).await.unwrap().unwrap();
        assert_eq!(made["model"]["id"],"second");
        assert_eq!(b.agent.recent(id,100).await.unwrap().iter().filter(|row|row["type"]=="user").count(),1);
        assert_eq!(a.saved(&r).members.len(),2);
        assert_eq!(b.agent.store.headers().await.unwrap().len(),3);
        relay.abort()
    }).await.unwrap()
}

impl Machine {
    /// What Ivy may do on its own, and whether Full Access is confirmed on this computer.
    async fn allows(&self, ivy: Option<&str>, full: bool) {
        kuvo_store::new_sessions::change_approvals(self.home.path(), |kept| kept.insert("fullAccess".into(), json!(full))).unwrap();
        let Some(approval) = ivy else { return };
        let rules = match approval {
            "fullAccess" => json!([]),
            "acceptEdits" => json!([{"action":"shell","resource":"*","effect":"ask"}]),
            _ => json!([{"action":"shell","resource":"*","effect":"ask"},{"action":"edit","resource":"*","effect":"ask"}]),
        };
        let metadata = json!({"kuvo":{"approval":approval,"applied":approval}}).as_object().cloned();
        self.agent.store.update(LEAD, SessionPatch { title: None, permissions: Some(rules), metadata }).await.unwrap().unwrap();
    }
    async fn marks(&self, session: &str) -> Value {
        self.agent.session(session).await.unwrap().unwrap()["metadata"]["kuvo"].clone()
    }
}
fn fresh(computer: &str, model: &str) -> Value {
    json!({"fresh":{"chat":true,"computer":computer,"model":model,"title":format!("On {computer}")}})
}
fn sessions(chat: &GroupChat) -> Vec<String> {
    chat.members.iter().filter_map(|m| match &m.admission.member {
        Some(MemberId::Session(id)) => Some(id.clone()),
        _ => None,
    }).collect()
}

// A session the leader starts itself has its rights. One it brought into its group chat always
// asked first, so a leader in Full Access waited on questions nobody saw (#6793).
#[tokio::test]
async fn a_new_member_may_do_what_its_leader_may_and_brings_it_what_it_asks() {
    // Ivy's rights, Full Access confirmed on Atlas, and what the member there may do.
    for (ivy, atlas, there) in [("fullAccess", true, "fullAccess"), ("fullAccess", false, "askFirst"), ("acceptEdits", true, "acceptEdits"), ("askFirst", true, "askFirst")] {
        timeout(LIMIT, async {
            let (a, b, relay) = machines().await;
            a.allows(Some(ivy), true).await;
            b.allows(None, atlas).await;
            let r = a.open("Compare them", json!([fresh("Studio", "codex-cli/sol"), fresh("Atlas", "claude-code/second")])).await;
            a.joined(&r).await;
            let members = sessions(&a.saved(&r));
            assert_eq!(members.len(), 2);
            for (machine, session, may) in [(&a, &members[0], ivy), (&b, &members[1], there)] {
                let marks = machine.marks(session).await;
                assert_eq!((&marks["approval"], &marks["applied"]), (&json!(may), &json!(may)), "{ivy}, Full Access on Atlas: {atlas}");
                // Its own: out of your sessions, its asks go to Ivy first, and its end is only the chat's to say.
                assert_eq!(marks["startedBy"], LEAD);
                assert_eq!(marks["wake"], json!(["asks"]));
                assert_eq!(marks["by"], json!({"bot":"bot_ivy","name":"Ivy"}));
            }
            assert_eq!(b.marks(&members[1]).await["lead"]["name"], "Ivy");
            assert_eq!(b.marks(&members[1]).await["lead"]["key"], a.here());
            relay.abort()
        }).await.unwrap()
    }
}

/// Neither new member needs to have spoken, or seen the chat's last name.
#[tokio::test]
async fn sessions_started_for_a_deleted_group_chat_keep_its_last_name() {
    for renamed in [false, true] {
        timeout(LIMIT, async {
            let (a, b, relay) = machines().await;
            let r = a.open("Compare them", json!([
                fresh("Studio", "codex-cli/sol"), fresh("Atlas", "claude-code/second"),
                {"session":NEON}
            ])).await;
            a.joined(&r).await;
            let ids = sessions(&a.saved(&r));
            let title = async |m: &Machine, id: &str| m.agent.session(id).await.unwrap().unwrap()["title"].clone();
            assert_eq!(title(&a, &ids[0]).await, "On Studio");
            assert_eq!(title(&b, &ids[1]).await, "On Atlas");
            let invited = title(&b, NEON).await;
            if renamed {
                b.agent.store.update(&ids[1], SessionPatch { title: Some("My notes".into()), ..Default::default() }).await.unwrap().unwrap();
            }
            for action in ["rename", "delete"] {
                let mut body = json!({"operation":action,"groupChat":r});
                if action == "rename" {
                    body["name"] = json!("Website launch");
                }
                request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/{action}", r.id), Some(body), 200).await;
            }
            while a.saved(&r).partings.iter().any(|d| d.status == DeliveryStatus::Pending) {
                soon().await;
            }
            assert_eq!(title(&a, &ids[0]).await, "On Studio · Website launch");
            assert_eq!(title(&b, &ids[1]).await, if renamed { "My notes" } else { "On Atlas · Website launch" });
            assert_eq!(title(&b, NEON).await, invited);
            assert!(b.marks(NEON).await["groupChatGone"].is_null());
            for machine in [&a, &b] {
                while !holding(&machine.home.path().join("group_chats"), &["Website launch"]).is_empty() {
                    soon().await;
                }
            }
            relay.abort();
        }).await.unwrap();
    }
}

/// A session that never began isn't one that was deleted.
#[tokio::test]
async fn a_new_member_that_could_not_start_says_why_on_its_row() {
    timeout(LIMIT, async {
        let (a, b, relay) = machines().await;
        a.allows(Some("fullAccess"), true).await;
        b.allows(None, true).await;
        let member = json!({"fresh":{"project":"/not/a/project","computer":"Atlas","model":"claude-code/second","title":"Shop code"}});
        let r = a.open("Which rule?", json!([member, {"session":NEON}])).await;
        a.wait_saved(&r, |chat| chat.members.iter().any(|m| m.admission.status == Admission::Failed)).await;
        let chat = a.detail_told(&r).await;
        let row = chat["members"].as_array().unwrap().iter().find(|m| m["person"]["name"] == "Shop code").unwrap();
        let words = row["words"].as_str().unwrap();
        assert!(words.contains("no project called") && !words.contains("deleted"), "{words}");
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_stop_reaches_a_computer_whose_member_is_gone_and_so_does_the_next_question() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Is it live?", json!([{"session":NEON},{"bot":"bot_manager"}])).await;
        a.plan(json!([{"id":"a","role":"Witness"}])).await;
        a.ask(json!({"bot":"bot_manager"}), need("a")).await;
        b.take(MANAGER).await;
        std::fs::remove_dir_all(b.home.path().join("bots/bot_manager")).unwrap();
        let body = json!({"operation":"stop","groupChat":r});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/stop", r.id), Some(body), 200).await;
        a.send(&r, "And the archive?", json!([{"session":NEON}])).await;
        assert!(b.take(NEON).await["text"].as_str().unwrap().contains("And the archive?"));
        a.wait_saved(&r, |chat| chat.outbox.iter().all(|d| !matches!(d.effect, Effect::Cancel(_)) || d.status == DeliveryStatus::Accepted)).await;
        relay.abort();
    })
    .await
    .unwrap()
}

/// From a computer that only lists it: its new name, then its deletion while a member there is at work for it.
#[tokio::test]
async fn a_chat_of_another_computer_is_renamed_and_deleted_and_its_member_there_goes_on_alone() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Is the archive live?", json!([{"session":NEON}])).await;
        a.plan(json!([{"id":"a","role":"Witness"}])).await;
        a.ask(json!({"session":NEON}), need("a")).await;
        b.take(NEON).await;
        assert!(b.agent.store.instructions(NEON, b.home.path()).await.unwrap().contains(r.id.as_str()));
        let menu = async |m: &Machine| request(m.group_chats.clone(), m.here(), &format!("kuvo/group_chats/{}/actions?host={}", r.id, r.host), None, 200).await;
        let post = async |m: &Machine, what: &str, mut body: Value, status: u16| {
            body["groupChat"] = json!(r);
            body["operation"] = json!(what);
            request(m.group_chats.clone(), m.here(), &format!("kuvo/group_chats/{}/{what}", r.id), Some(body), status).await
        };
        let mut list = b.group_chats.list().await.unwrap();
        let listed = async |list: &mut watch::Receiver<Arc<GroupChatList>>, done: &dyn Fn(Option<&str>) -> bool| {
            let named = |list: &Arc<GroupChatList>| done(list.group_chats.iter().find(|row| row.group_chat.id == r.id.as_str()).map(|row| row.name.as_str()));
            if timeout(Duration::from_secs(15), list.wait_for(named)).await.is_err() {
                panic!("{:?}, there {:?}", list.borrow(), a.saved(&r));
            }
        };

        listed(&mut list, &|name| name.is_some()).await;
        post(&b, "rename", json!({"name":"  Archive\ncheck "}), 200).await;
        listed(&mut list, &|name| name == Some("Archive check")).await;

        let offered = menu(&b).await;
        assert!(offered["held"].is_null(), "{offered}");
        let asked = offered["actions"][1]["confirm"].clone();
        assert_eq!(asked["title"], "Delete “Archive check”?");
        assert!(asked["message"].as_str().unwrap().contains("Whoever is at work stops what it’s doing here."), "{asked}");
        let words = menu(&a).await["actions"][1]["confirm"]["message"].as_str().unwrap().to_owned();
        assert_eq!(words, "Its messages and results are deleted. Neon stops what it’s doing here. Work already handed out goes on.\n\nIvy and Neon keep their own conversations and files. This can’t be undone.");

        let here = kuvo_store::pins::Now { chief: None, there: &|_| true };
        kuvo_store::pins::change(a.home.path(), |pins| pins.pin(r.id.as_str(), None, &here).unwrap()).unwrap();
        post(&b, "delete", json!({}), 200).await;
        listed(&mut list, &|name| name.is_none()).await;
        assert!(a.saved(&r).deleted && a.saved(&r).messages.is_empty());
        while !kuvo_store::pins::read(a.home.path()).unwrap().order(&here).is_empty() || b.agent.store.instructions(NEON, b.home.path()).await.unwrap().contains(r.id.as_str()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!a.agent.store.instructions(LEAD, a.home.path()).await.unwrap().contains(r.id.as_str()));
        // Its members keep their conversations. Nothing else has what was said, or its name, on either.
        for m in [&a, &b] {
            while !holding(&m.home.path().join("group_chats"), &["archive live", "Archive check"]).is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        relay.abort();
    })
    .await
    .unwrap()
}

/// What was said is in the chat. Neither computer keeps it again for each turn and each time an agent read it.
#[tokio::test]
async fn what_an_agent_read_or_was_given_isnt_kept_beside_the_chat() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Offline search?", json!([{"session":NEON}])).await;
        a.plan(sources()).await;
        a.ask(json!({"session":NEON}), need("b")).await;
        b.take(NEON).await;
        for asked in [json!({"groupChat":r}), json!({"groupChat":r,"after":0})] {
            let read = b.call(NEON, "group_chat_read", asked).await;
            let ToolOutcome::Read { page } = read.outcome else { panic!() };
            assert!(!page.messages.is_empty());
        }
        b.call(NEON, "group_chat_say", json!({"text":"Index titles."})).await;
        a.take(LEAD).await;
        assert!(a.saved(&r).messages.iter().any(|m| m.text == "Index titles."));
        for m in [&a, &b] {
            let mut given = 0;
            for journal in Store::new(m.home.path()).journals().unwrap() {
                match &journal.mail.body {
                    MailKind::Grant { page, .. } => {
                        given += 1;
                        assert!(page.messages.is_empty(), "{journal:?}");
                    }
                    MailKind::Action { call } => assert!(!matches!(call.tool, GroupChatTool::GroupChatRead(_)), "{call:?}"),
                    MailKind::Receipt { receipt, .. } => assert!(!matches!(receipt.outcome, ToolOutcome::Read { .. }), "{receipt:?}"),
                    _ => {}
                }
            }
            assert_eq!(given, 1);
        }
        assert!(a.saved(&r).receipts.iter().all(|r| !matches!(&r.response, Response::Tool(t) if matches!(t.outcome, ToolOutcome::Read { .. }))));
        relay.abort();
    })
    .await
    .unwrap()
}

/// Nobody of it is on the computer you wrote from: that one still keeps nothing of it, and whoever has it
/// open there is told.
#[tokio::test]
async fn a_deleted_chat_leaves_nothing_where_you_only_wrote_from() {
    timeout(LIMIT, async {
        let (a, b, relay) = machines().await;
        let r = a.open("Is the archive live?", json!([])).await;
        let mut detail = loop {
            match b.group_chats.detail(r.clone(), 0.into()).await {
                Ok(detail) => break detail,
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        };
        let post = async |m: &Machine, what: &str, body: Value| {
            request(m.group_chats.clone(), m.here(), &format!("kuvo/group_chats/{}/{what}", r.id), Some(body), 200).await
        };
        let menu = request(b.group_chats.clone(), b.here(), &format!("kuvo/group_chats/{}/actions?host={}", r.id, r.host), None, 200).await;
        let asked = menu["actions"][1]["confirm"]["message"].as_str().unwrap();
        assert!(asked.ends_with("Ivy keeps its own conversation and files. This can’t be undone."), "{asked}");
        post(&b, "send", json!({"operation":"asked","groupChat":r,"text":"Ask the platypus."})).await;
        let kept = |m: &Machine| holding(&m.home.path().join("group_chats"), &["platypus"]);
        assert!(!kept(&a).is_empty() && !kept(&b).is_empty());
        post(&a, "delete", json!({"operation":"gone","groupChat":r})).await;
        while !kept(&a).is_empty() || !kept(&b).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        while detail.changed().await.is_ok() {}
        assert!(matches!(b.group_chats.detail(r.clone(), 0.into()).await, Err(GroupChatError::Missing)));
        relay.abort();
    })
    .await
    .unwrap()
}

/// The files in `folder` with any of `words` in them.
fn holding(folder: &Path, words: &[&str]) -> Vec<std::path::PathBuf> {
    let mut found = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(holding(&path, words));
        } else if std::fs::read(&path).is_ok_and(|bytes| words.iter().any(|word| String::from_utf8_lossy(&bytes).contains(word))) {
            found.push(path);
        }
    }
    found
}

/// One of 0.7.2, with a conversation made there for its bot. The second time Kuvo stopped before its old folder went.
#[test]
fn a_deleted_chat_of_0_7_2_leaves_nothing_behind() {
    const SEAT: &str = "ses_seat";
    let home = tempfile::tempdir().unwrap();
    let old = home.path().join("groups/grp_old1");
    let recap = home.path().join("bots/bot_ivy/groups/grp_old1.md");
    let write = || {
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(recap.parent().unwrap()).unwrap();
        std::fs::write(&recap, "The platypus swims").unwrap();
        std::fs::write(old.join("group.json"), json!({"kuvo":1,"status":"active","group":{"id":"grp_old1","name":"Platypus","members":["bot_ivy"],
            "seats":{"bot_ivy":SEAT},"heard":{},"created":"2026-12-14T08:59:00Z"}}).to_string()).unwrap();
        std::fs::write(old.join("messages.json"), json!([{"id":"gm_1","text":"Where is the platypus?","time":"2026-12-14T09:00:00Z","kind":"message"}]).to_string()).unwrap();
    };
    write();
    // (The saved list of sessions is a copy that's made again as Kuvo stops.)
    let left = |home: &Path| {
        let lists = home.join("run/lists");
        holding(home, &["platypus", "Platypus"]).into_iter().filter(|path| !path.starts_with(&lists)).collect::<Vec<_>>()
    };
    let home = run_cold(async {
        SessionStore::new(home.path().join("agents/sessions")).begin(NewSession {
            id: SEAT.into(), title: Some("Platypus".into()), directory: home.path().display().to_string(), agent: None,
            model: json!({"providerID":"claude-code","id":"first"}), permissions: None,
            metadata: json!({"kuvo":{"seat":{"group":"grp_old1","bot":"bot_ivy"}}}).as_object().unwrap().clone(),
        }).await.unwrap();
        let a = Machine::boot(home, true, false).await.0;
        let r = GroupChatRef { host: a.here(), id: GroupChatId::of_earlier("grp_old1").unwrap() };
        assert_eq!(a.saved(&r).messages[0].text, "Where is the platypus?");
        assert!(old.exists() && a.agent.store.read(SEAT).await.unwrap().is_some());
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/delete", r.id), Some(json!({"operation":"gone","groupChat":r})), 200).await;
        assert!(a.saved(&r).deleted && !old.exists());
        assert!(a.agent.store.read(SEAT).await.unwrap().is_none());
        assert_eq!(left(a.home.path()), Vec::<std::path::PathBuf>::new());
        a.home
    });
    write();
    run_cold(async {
        let a = Machine::boot(home, true, false).await.0;
        assert!(!old.exists());
        assert_eq!(left(a.home.path()), Vec::<std::path::PathBuf>::new());
    });
}

/// Its computer is away: the menu says so, and nothing is kept to be done later.
#[tokio::test]
async fn a_chat_whose_computer_is_away_is_not_renamed_or_deleted() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (a, b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Is it ready?", json!([{"session":BUILD}])).await;
        let mut list = b.group_chats.list().await.unwrap();
        while !list.borrow_and_update().group_chats.iter().any(|row| row.group_chat.id == r.id.as_str()) {
            pass(5).await;
            let _ = timeout(Duration::from_millis(100), list.changed()).await;
        }
        link.send_replace(false);
        let mut reader = b.peers.reader();
        while !reader.view().away(&public(STUDIO)) {
            reader.changed().await.unwrap();
        }
        let path = format!("kuvo/group_chats/{}", r.id);
        let held = request(b.group_chats.clone(), b.here(), &format!("{path}/actions?host={}", r.host), None, 200).await["held"].clone();
        assert!(held.as_str().is_some_and(|held| held.contains("Rename or delete it once")), "{held}");
        for (what, body) in [("rename", json!({"operation":"name","groupChat":r,"name":"Later"})), ("delete", json!({"operation":"gone","groupChat":r}))] {
            let said = request(b.group_chats.clone(), b.here(), &format!("{path}/{what}"), Some(body), 503).await;
            assert!(said["message"].is_string(), "{said}");
        }
        a.comes_back(&link, &b).await;
        pass(60).await;
        assert!(!a.saved(&r).deleted && a.saved(&r).name == "Review");
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_new_leader_hands_work_to_a_member_on_another_computer() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Who checks the archive?", json!([{"bot":"bot_expert"},{"session":NEON}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let post = async |what: &str, body: Value| request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/{what}", r.id), Some(body), 200).await;
        post("lead", json!({"operation":"lead","groupChat":r,"leader":"bot_expert"})).await;
        a.take(EXPERT).await;
        let receipt = a.call(EXPERT, "group_chat_finish", json!({"summary":"Neon does.","decided":[],"open":[],
            "assignments":[{"member":{"session":NEON},"task":"Check the archive"}]})).await;
        let ToolOutcome::Finished { result } = receipt.outcome else { panic!("{receipt:?}") };
        a.delivered(&r).await;
        let post = async |what: &str, body: Value| request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/{what}", r.id), Some(body), 200).await;
        post("answer", json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"})).await;
        assert!(b.take(NEON).await["text"].as_str().unwrap().contains("Check the archive"));
        b.complete(NEON).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn work_that_goes_on_after_a_limit_still_releases_what_waits_for_it() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":UNUSED}])).await;
        a.take(LEAD).await;
        let result = a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],
            "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":UNUSED},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
        let body = json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
        a.take(BUILD).await;
        let (n, on) = (a.agent.tick(), a.agent.tick());
        a.agent.store.write_messages(BUILD, vec![
            json!({"id":format!("idl_{n}"),"type":"idle","outcome":"failed","time":{"created":n},"error":{"type":"provider.usage-limit","message":"Limit reached"}}),
            json!({"id":format!("msg_{on}"),"type":"user","text":"[Continue]","time":{"created":on},"metadata":{"kuvo":{"note":{"from":"Kuvo","line":""},"goesOn":true}}}),
        ]).await.unwrap();
        a.complete(BUILD).await;
        a.take(UNUSED).await;
        a.complete(UNUSED).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
    })
    .await
    .unwrap()
}

// Everything the chat asks is told once, opens the chat, and goes with its answer.
#[tokio::test]
async fn what_a_chat_asks_is_in_the_bell_until_you_answer_it() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let _news = a.work.follow_group_chat_asks();
        let r = a.open("Which clip first?", json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        let result = a.finish_now(json!({"summary":"Two ways","decided":[],"open":[{"point":"first","question":"Which clip first?","for_you":true,"before_work":true,"cites":{}}],
            "assignments":[{"member":{"session":BUILD},"task":"Record it"}]})).await;
        let told = async |work: &Work, request: Option<&str>| loop {
            let rows: Vec<_> = work.notices.read().into_iter().filter(|row| row.notice.data.contains_key("request")).collect();
            if rows.iter().map(|row| row.notice.data["request"].as_str().unwrap()).eq(request) {
                break rows.into_iter().next();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let post = async |ask: &str, operation: &str| {
            let body = json!({"groupChat":r,"ask":ask,"yes":false,"operation":operation});
            request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await
        };
        let (question, work) = (format!("question:{}:0", result.id), format!("split:{}", result.id));
        let row = told(&a.work, Some(&question)).await.unwrap().notice;
        assert_eq!((row.title.as_str(), row.body.as_deref(), row.category.as_str()), ("Review", Some("Ivy asks: Which clip first?"), "question"));
        assert_eq!(row.data["open"], format!("group_chat:{}:{}", r.id, a.here()));
        assert_eq!(row.data["requestSession"], json!(r.id));
        assert!(!row.data.contains_key("session"));
        post(&question, "skip").await;
        let row = told(&a.work, Some(&work)).await.unwrap().notice;
        assert_eq!((row.body.as_deref(), row.category.as_str()), (Some("Ivy asks to hand out the work."), "permission"));
        post(&work, "later").await;
        told(&a.work, None).await;
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn only_what_you_wrote_or_answered_counts_as_yours() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open("Which clip first?", json!([{"session":BUILD}])).await;
        let yours = |row: &Value| (row["metadata"]["kuvo"]["person"].clone(), kuvo_store::message_origin::persons_word(row));
        let turn = a.take(LEAD).await;
        assert_eq!(yours(&turn), (json!(false), false), "a turn in the chat");
        let result = a.finish_now(json!({"summary":"Two ways","decided":[],"open":[{"point":"first","question":"Which clip first?","for_you":true,"cites":{}}]})).await;
        a.complete(LEAD).await;
        let (here, chats) = (a.here(), a.group_chats.clone());
        let post = async |ask: String, mut body: Value| {
            body["groupChat"] = json!(r);
            body["ask"] = json!(ask);
            request(chats.clone(), here.clone(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await
        };
        post(format!("question:{}:0", result.id), json!({"operation":"answer","yes":true,"text":"The short one."})).await;
        let answer = a.saved(&r).messages.iter().find(|m| m.text == "The short one.").unwrap().clone();
        assert!(answer.kind == MessageKind::User && answer.author.is_none(), "{answer:?}");
        // The leader hears it in a turn of the chat's, which isn't your own message to it.
        let turn = a.take(LEAD).await;
        assert!(turn["text"].as_str().unwrap().contains("The short one."));
        assert_eq!(yours(&turn), (json!(false), false), "a turn over your answer");
        let result = a.finish_now(json!({"summary":"The short one","decided":[],"open":[],
            "assignments":[{"member":{"session":BUILD},"task":"Record it"}]})).await;
        post(format!("split:{}", result.id), json!({"operation":"go","yes":true})).await;
        let task = a.take(BUILD).await;
        assert!(task["metadata"]["kuvo"]["groupChatTask"].is_string());
        assert_eq!(yours(&task), (json!(false), false), "handed out work");
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn work_reports_back_while_nobody_knows_where_its_member_is() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Review", json!([{"session":NEON}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let result = a
            .finish_now(json!({"summary":"Review","decided":[],"open":[],
            "assignments":[{"member":{"session":NEON},"task":"Review"}]}))
            .await;
        a.wait_saved(&r, |r| {
            r.outbox.iter().all(|d| d.status != DeliveryStatus::Pending)
        })
        .await;
        let start =
            json!({"groupChat":r,"ask":format!("split:{}",result.id),"yes":true,"operation":"start"});
        request(
            a.group_chats.clone(),
            a.here(),
            &format!("kuvo/group_chats/{}/answer", r.id),
            Some(start),
            200,
        )
        .await;
        b.take(NEON).await;
        a.wait_saved(&r, |group_chat| group_chat.results[0].tasks[0].status == TaskStatus::Started)
            .await;
        let mut away = (*b.peers.reader().view().local).clone();
        away.ownership
            .held
            .remove(&(RecordScope::Session, NEON.into()));
        away.list.as_mut().unwrap().sessions.remove(NEON);
        b.peers.local(away).await;
        let mut reader = a.peers.reader();
        while reader
            .view()
            .owner_of(RecordScope::Session, NEON, reader.now())
            .is_some()
        {
            reader.changed().await.unwrap();
        }
        b.complete(NEON).await;
        a.wait_saved(&r, |group_chat| group_chat.results[0].tasks[0].status == TaskStatus::Completed)
            .await;
        relay.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_task_check_waits_locally_for_the_result_before_giving_permission() {
    timeout(LIMIT, async {
        let (mut a, b, relay) = machines().await;
        let group_chat = a.open("Review", json!([{"session":NEON}])).await;
        a.take(LEAD).await;
        a.joined(&group_chat).await;
        let member = MemberId::Session(NEON.into());
        let assignment = Assignment {
            member: member.clone(),
            task: "Review".into(),
            depends_on: vec![],
            from: None,
        };
        let part = GroupChatAssignment {
            group_chat: group_chat.clone(),
            leader: "bot_ivy".into(),
            result: "result".into(),
            task: "result_task_0".into(),
            conversation: NEON.into(),
            assignment: assignment.clone(),
            asked: vec![],
        };
        let mut replies = group_chat_frames(&a.peers);
        b.group_chats
            .receive(
                a.here(),
                GroupChatMail {
                    kuvo: 1,
                    delivery: "q_check".into(),
                    body: MailKind::CheckTask { part },
                },
            )
            .await
            .unwrap();
        let queued = replies.recv().await.unwrap();
        assert_eq!(queued["body"]["kind"], "queued");
        b.group_chats
            .receive(
                a.here(),
                GroupChatMail {
                    kuvo: 1,
                    delivery: "result".into(),
                    body: MailKind::Result {
                        group_chat,
                        member,
                        tell: None,
                        ended: vec![],
                        result: GroupChatResult {
                            id: "result".into(),
                            end: EndKind::Decided,
                            fallback: false, next: None,
                            summary: "Review".into(),
                            decided: vec![],
                            open: vec![],
                            assignments: vec![assignment],
                        },
                    },
                },
            )
            .await
            .unwrap();
        loop {
            let mail = replies.recv().await.unwrap();
            if mail["delivery"] == "reply_q_check" {
                assert_eq!(mail["body"]["kind"], "ack");
                break;
            }
        }
        relay.abort();
    })
    .await
    .unwrap();
}

// A member that stood still for a permission was "no reply yet": what its turn does is only heard as
// it happens, and nothing more happens until it's answered (#6794).
#[tokio::test]
async fn whoever_the_chat_waits_for_is_said_to_work_or_to_need_your_answer_on_any_computer() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        for (session, there) in [(BUILD, false), (NEON, true)] {
            let r = a.open("What takes so long?", json!([{"session":session}])).await;
            a.plan(json!([{"id":"a","role":"Witness"}])).await;
            a.ask(json!({"session":session}), need("a")).await;
            let on = if there { &mut b } else { &mut a };
            on.take(session).await;
            // (Of one on another computer it's only known that it asks something.)
            let needs = if there { "Needs your answer" } else { "Needs your OK" };
            for (asks, said) in [(false, ("work", "Working")), (true, ("you", needs)), (false, ("work", "Working"))] {
                let on = if there { &b } else { &a };
                on.asks_you(session, asks).await;
                let said = (said.0.to_owned(), said.1.to_owned());
                let mut last = Default::default();
                let heard = timeout(Duration::from_secs(10), async {
                    while { last = a.foot(&r).await; last != said } {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }).await;
                assert!(heard.is_ok(), "{session} {asks}: {last:?}");
            }
            a.agent.end(session);
            request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/stop", r.id), Some(json!({"operation":format!("stop {session}"),"groupChat":r})), 200).await;
        }
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_sleeping_sandbox_is_said_asleep_as_its_bots_say_it() {
    timeout(LIMIT, async {
        let (a, _b, relay) = machines().await;
        let r = a.open("Review", json!([{"session":NEON}])).await;
        // Its row in the picker, a session on it there, and its seat in an open group chat.
        let said = async || {
            let list = a.group_chats.candidates().await.unwrap();
            let there = list.candidates.iter().find(|c| c.person.computer.name == "Atlas").unwrap();
            let detail = request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}?host={}&after=0", r.id, a.here()), None, 200).await;
            let seat = detail["members"].as_array().unwrap().iter().find(|m| m["person"]["computer"]["name"] == "Atlas").unwrap().clone();
            let computer = list.computers.iter().find(|c| c.name == "Atlas").unwrap();
            assert!(!there.can_join || computer.notice.is_none());
            [computer.notice.clone(), there.reason.clone(), seat["person"]["computer"]["notice"].as_str().map(str::to_owned)]
        };
        assert_eq!(said().await, [None, None, None]);
        relay.abort();
        let mut reader = a.peers.reader();
        while reader.view().relay_connected {
            reader.changed().await.unwrap();
        }
        // (Only now: what Atlas sent before is read by then, or it would be heard from at this later time.)
        a.clock.fetch_add(31 * 60_000, Ordering::SeqCst);
        // Offline, like any computer.
        assert_eq!(said().await, [(); 3].map(|()| Some("Reconnecting to Atlas…".to_owned())));
        let mut rental = json!({"id":"sb_1","plan":"pro","billing":"monthly","state":"ready","sleeping":true,
            "computerKey":encode(&public(ATLAS)),"pendingPlan":null,"pendingBilling":null,"overCapacity":false,
            "subscriptionId":"sub_1","renews":null,"status":"active"});
        for (sleeping, words) in [(true, "Asleep on Atlas"), (false, "Reconnecting to Atlas…")] {
            rental["sleeping"] = sleeping.into();
            let plan = kuvo_peers::setup_lists::RentalPlan::of(&serde_json::from_value(rental.clone()).unwrap());
            a.peers.rental_plans([(public(ATLAS), plan)].into()).await;
            while said().await[0].as_deref() != Some(words) {
                reader.changed().await.unwrap();
            }
            assert_eq!(said().await, [(); 3].map(|()| Some(words.to_owned())));
        }
    })
    .await
    .unwrap();
}

/// What's for a chat that can't be opened, and what's from it, waits until it can.
#[test]
fn a_chat_that_cannot_be_opened_for_a_while_loses_nothing() {
    let (home, other, r) = run_cold_within(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Can we ship?", json!([{"session":NEON}])).await;
        a.plan(sources()).await;
        a.joined(&r).await;
        a.take(LEAD).await;
        link.send_replace(false);
        off_to(&a, ATLAS).await;
        a.send(&r, "Look.", json!([{"session":NEON}])).await;
        a.call(LEAD, "group_chat_pass", json!({})).await;
        while !unsent_turn(&a) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        relay.abort();
        (a.home, b.home, r)
    });
    let change = |home: &Path, sql: &str| {
        let db = rusqlite::Connection::open(home.join("group_chats/group_chats-1.sqlite")).unwrap();
        assert_eq!(db.execute(sql, []).unwrap(), 1);
    };
    change(home.path(), "UPDATE chats SET body = '-' || body");
    let boot = async |home, other| {
        let (a, one) = Machine::boot(home, true, true).await;
        let (b, two) = Machine::boot(other, false, true).await;
        let bridge = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        (a, b, bridge)
    };
    let said: GroupChatMail = serde_json::from_value(json!({"kuvo":1,"delivery":"said","body":{"kind":"client","command":{"action":"send","body":{
        "operation":"said","groupChat":r,"text":"From Atlas.","mentions":[],"pasted":[]}}}})).unwrap();
    let (home, other) = run_cold(async {
        let (a, b, bridge) = boot(home, other).await;
        a.group_chats.receive(b.here(), said.clone()).await.unwrap_err();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(unsent_turn(&a));
        assert!(Store::new(a.home.path()).journals().unwrap().iter().all(|sent| !matches!(sent.mail.body, MailKind::Refused { .. })));
        bridge.abort();
        (a.home, b.home)
    });
    change(home.path(), "UPDATE chats SET body = substr(body, 2)");
    run_cold(async {
        let (a, mut b, bridge) = boot(home, other).await;
        b.take(NEON).await;
        // (Atlas sends it until it's answered.)
        a.group_chats.receive(b.here(), said).await.unwrap();
        assert!(a.saved(&r).messages.iter().any(|m| m.text == "From Atlas."));
        bridge.abort();
    });
}

/// A turn on another computer that's still to be sent there.
fn unsent_turn(machine: &Machine) -> bool {
    Store::new(machine.home.path()).journals().unwrap().iter()
        .any(|sent| matches!(sent.mail.body, MailKind::Grant { .. }) && !sent.acknowledged)
}

/// Which words another computer gives when it can't open a group chat, and what is wrong there.
#[test]
fn a_group_chat_that_does_not_open_elsewhere_says_what_is_wrong() {
    let (home, r) = run_cold(async {
        let mut a = Machine::boot(tempfile::tempdir().unwrap(), true, false).await.0;
        let r = a.open("Name it", json!([{"session":BUILD}])).await;
        a.finish("Undo").await;
        a.complete(LEAD).await;
        a.delivered(&r).await;
        (a.home, r)
    });
    // (More than one message between computers holds.)
    let store = Store::new(home.path());
    let mut chat = store.load(&r.id).unwrap();
    let last = chat.revision;
    chat.results[0].result.summary = "word ".repeat(200_000);
    chat.revision += 1;
    store.save(&chat, Some(last)).unwrap();
    run_cold_within(LONG, async {
        let link = watch::channel(true).0;
        let (a, one) = Machine::boot(home, true, true).await;
        let (b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
        let bridge = forward_while(one.unwrap(), two.unwrap(), link.subscribe());
        tokio::join!(a.ready(), b.ready());
        let why = async || {
            let path = format!("kuvo/group_chats/{}?host={}&after=0", r.id, r.host);
            request(b.group_chats.clone(), b.here(), &path, None, 503).await["message"].as_str().unwrap().to_owned()
        };
        assert_eq!(why().await, "Studio couldn’t open this group chat.");
        link.send_replace(false);
        off_to(&b, STUDIO).await;
        assert_eq!(why().await, "Studio isn’t connected. This opens once it’s back.");
        bridge.abort();
    });
}

/// From another computer, a long group chat opens at its last page, whatever came before it.
#[test]
fn a_long_group_chat_opens_elsewhere_at_its_end() {
    let (home, r) = run_cold(async {
        let mut a = Machine::boot(tempfile::tempdir().unwrap(), true, false).await.0;
        let r = a.open("Name it", json!([{"session":BUILD}])).await;
        a.finish("Undo").await;
        a.complete(LEAD).await;
        a.delivered(&r).await;
        (a.home, r)
    });
    let store = Store::new(home.path());
    let mut chat = store.load(&r.id).unwrap();
    let (last, mut line) = (chat.revision, chat.messages[0].clone());
    let from = chat.messages.last().unwrap().sequence;
    for n in from + 1..=2_000 {
        (line.sequence, line.text) = (n, format!("Note {n}"));
        chat.messages.push(line.clone());
    }
    chat.revision += 1;
    store.save(&chat, Some(last)).unwrap();
    run_cold_within(LONG, async {
        let link = watch::channel(true).0;
        let (a, one) = Machine::boot(home, true, true).await;
        let (b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
        let bridge = forward_while(one.unwrap(), two.unwrap(), link.subscribe());
        tokio::join!(a.ready(), b.ready());
        let page = |detail: &GroupChatDetail| {
            let page = detail.page.as_ref().unwrap();
            let said = page.messages.iter().map(|m| m.sequence.as_u64().unwrap()).collect::<Vec<_>>();
            let (after, through) = (page.after.as_u64().unwrap(), page.through.as_u64().unwrap());
            assert_eq!(said, (after + 1..=through).collect::<Vec<_>>());
            assert!(!page.more);
            (after, through)
        };
        let newest = |after| Reading { after, newest: true, before: None };
        let mut open = b.group_chats.detail(r.clone(), newest(0)).await.unwrap();
        assert_eq!(page(&open.borrow_and_update()), (1_950, 2_000));
        a.send(&r, "One more", json!([])).await;
        while page(&open.borrow_and_update()).1 == 2_000 {
            open.changed().await.unwrap();
        }
        assert_eq!(page(&open.borrow()).0, 1_950, "only what's new was added");

        // The page before that, and the first one.
        for (before, expected) in [(1_951, (1_900, 1_950)), (20, (0, 19))] {
            let earlier = b.group_chats.detail(r.clone(), Reading { before: Some(before), ..Reading::default() }).await.unwrap();
            assert_eq!(page(&earlier.borrow()), expected);
        }
        // What little came since is all it gets. After more than a page, it's the last page again.
        let all = open.borrow().page.as_ref().unwrap().through.as_u64().unwrap();
        assert_eq!(page(&b.group_chats.detail(r.clone(), newest(1_990)).await.unwrap().borrow()), (1_990, all));
        assert_eq!(page(&b.group_chats.detail(r.clone(), newest(900)).await.unwrap().borrow()), (all - 50, all));
        // On its own computer it's the same.
        assert_eq!(page(&a.group_chats.detail(r.clone(), newest(0)).await.unwrap().borrow()), (all - 50, all));
        bridge.abort();
    });
}

#[tokio::test]
async fn work_waits_for_a_computer_that_was_away_when_its_turn_came() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let result = a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],
            "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":NEON},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
        a.delivered(&r).await;
        let body = json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
        a.take(BUILD).await;
        link.send_replace(false);
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            pass(20).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a.saved(&r).tasks().nth(1).unwrap().status, TaskStatus::Pending);
        b.comes_back(&link, &a).await;
        b.take_later(NEON).await;
        b.complete(NEON).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        assert!(b.messages.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap()
}

/// Studio kept the start and stopped before it heard back.
async fn started_and_gone() -> (tempfile::TempDir, tempfile::TempDir, GroupChatRef) {
    let (mut a, b, _relay) = machines().await;
    let r = a.open("Review", json!([{"session":NEON}])).await;
    a.take(LEAD).await;
    a.joined(&r).await;
    a.finish_now(json!({"summary":"Review","decided":[],"open":[],"assignments":[{"member":{"session":NEON},"task":"Review"}]})).await;
    a.delivered(&r).await;
    let store = Store::new(a.home.path());
    let mut chat = a.saved(&r);
    let revision = chat.revision;
    chat.revision += 1;
    chat.results[0].tasks[0].status = TaskStatus::Pending;
    let task = chat.results[0].tasks[0].clone();
    chat.outbox.push(Delivery { id: format!("user_{}", task.id), effect: Effect::Task(task.id.clone()), title: None, status: DeliveryStatus::Pending, reason: None });
    let part = GroupChatAssignment {
        group_chat: r.clone(), leader: "bot_ivy".into(), result: chat.results[0].result.id.clone(), task: task.id,
        conversation: NEON.into(), assignment: task.assignment, asked: vec![],
    };
    let peer = b.here();
    let (one, two) = (a.home, b.home);
    store.save(&chat, Some(revision)).unwrap();
    store.save_journal(&PeerJournal {
        kuvo: 2, peer, direction: Direction::Outgoing, digest: "start".into(), acknowledged: false, unsent: false,
        mail: GroupChatMail { kuvo: 1, delivery: "q_start".into(), body: MailKind::StartTask { part } },
    }).unwrap();
    (one, two, r)
}

/// The relay of a computer whose others are all off.
fn alone(one: TestRelay) -> tokio::task::JoinHandle<()> {
    alone_as(one, STUDIO)
}

fn alone_as(mut one: TestRelay, who: [u8; 32]) -> tokio::task::JoinHandle<()> {
    let mut asked = asked_if_heard();
    tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                Some(say) = asked.recv() => { one.heard().await; let _ = say.send(()); continue; }
                frame = one.binary() => frame,
            };
            if frame.get(1..17) == Some(&address_of(&who)[..]) {
                one.send(frame).await;
            } else if frame.first() == Some(&2) {
                let mut gone = vec![3];
                gone.extend_from_slice(&frame[1..17]);
                one.send(gone).await;
            }
        }
    })
}

// Studio kept the start and stopped before it heard back. As it starts again the other computer
// is still away.
#[test]
fn a_start_already_on_its_way_is_never_said_to_be_declined() {
    let (one, two, r) = run_cold(started_and_gone());
    run_cold_within(LONG, async {
        let (a, one) = Machine::boot(one, true, true).await;
        let status = |a: &Machine| a.saved(&r).results[0].tasks[0].status;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            pass(20).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(status(&a), TaskStatus::Pending);
        let (mut b, two) = Machine::boot(two, false, true).await;
        let relay = forward(one.unwrap(), two.unwrap());
        b.take_later(NEON).await;
        b.complete(NEON).await;
        a.wait_saved(&r, |chat| chat.results[0].tasks[0].status == TaskStatus::Completed).await;
        assert!(b.messages.try_recv().is_err(), "it was started twice");
        relay.abort();
    });
}

// Written, then stopped, on a computer that couldn't reach the chat's.
#[tokio::test]
async fn a_message_from_before_you_stopped_the_chat_never_starts_it_again() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Is it ready?", json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        let mut chat = b.group_chats.detail(r.clone(), 0.into()).await.unwrap();
        link.send_replace(false);
        for (what, mut body) in [("send", json!({"operation":"words","text":"And the date?"})), ("stop", json!({"operation":"stop"}))] {
            body["groupChat"] = json!(r);
            let said = request(b.group_chats.clone(), b.here(), &format!("kuvo/group_chats/{}/{what}", r.id), Some(body), 200).await;
            assert_eq!(said["status"], "pending");
        }
        a.comes_back(&link, &b).await;
        let of = |chat: &GroupChatDetail, operation: &str| {
            chat.deliveries.iter().find(|d| d.operation == operation).map(|d| (d.status, d.words.clone()))
        };
        for operation in ["stop", "words"] {
            loop {
                if of(&chat.borrow_and_update(), operation).is_some_and(|d| d.0 != DeliveryStatus::Pending) {
                    break;
                }
                pass(20).await;
                let _ = timeout(Duration::from_millis(100), chat.changed()).await;
            }
        }
        let saved = a.saved(&r);
        assert_eq!(saved.rest.as_ref().map(|r| r.reason), Some(RestReason::Stopped));
        assert!(saved.grant.is_none());
        assert_eq!(of(&chat.borrow(), "words"), Some((DeliveryStatus::Failed, Some("You stopped the chat before this was sent.".into()))));
        assert!(a.messages.try_recv().is_err());
        // What you write now is new.
        let body = json!({"operation":"more","text":"Go on.","groupChat":r});
        request(b.group_chats.clone(), b.here(), &format!("kuvo/group_chats/{}/send", r.id), Some(body), 200).await;
        a.take(LEAD).await;
        relay.abort();
    })
    .await
    .unwrap()
}

// It moved after the result, so the computer it's on now has never heard of that result.
#[tokio::test]
async fn work_goes_to_a_member_where_it_is_now() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Who builds it?", json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        let result = a.finish_now(json!({"summary":"Builder does.","decided":[],"open":[],
            "assignments":[{"member":{"session":BUILD},"task":"Build"}]})).await;
        a.delivered(&r).await;
        let mut old = (*a.peers.reader().view().local).clone();
        let mut new = (*b.peers.reader().view().local).clone();
        let record = (RecordScope::Session, BUILD.to_string());
        old.ownership.held.remove(&record);
        new.ownership.held.insert(record);
        let row = old.list.as_mut().unwrap().sessions.remove(BUILD).unwrap();
        new.list.as_mut().unwrap().sessions.insert(BUILD.into(), row);
        b.agent.store.begin(NewSession {
            id: BUILD.into(), title: Some("Builder".into()), directory: b.home.path().join("chats").display().to_string(), agent: None,
            model: json!({"providerID":"claude-code","id":"second"}), permissions: None, metadata: Default::default(),
        }).await.unwrap();
        a.peers.local(old).await;
        b.peers.local(new).await;
        let mut reader = a.peers.reader();
        while !a.group_chats.candidates().await.unwrap().candidates.iter()
            .any(|p| p.can_join && p.person.name == "Builder" && p.person.computer.key == b.here())
        {
            reader.changed().await.unwrap();
        }
        let body = json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
        b.take(BUILD).await;
        b.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        assert!(a.messages.try_recv().is_err() && b.messages.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap()
}

// Nobody is left to do it, so that's said instead of waiting for good.
#[tokio::test]
async fn work_for_a_conversation_you_archived_or_deleted_goes_back_to_the_leader() {
    timeout(LONG, async {
        for deleted in [false, true] {
            let (mut a, _b, relay) = machines().await;
            let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":UNUSED}])).await;
            a.take(LEAD).await;
            a.joined(&r).await;
            let result = a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],
                "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":UNUSED},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
            a.delivered(&r).await;
            let body = json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"});
            request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
            a.take(BUILD).await;
            if deleted {
                assert!(a.agent.store.delete(UNUSED).await.unwrap());
                let mut local = (*a.peers.reader().view().local).clone();
                local.ownership.held.remove(&(RecordScope::Session, UNUSED.to_string()));
                local.list.as_mut().unwrap().sessions.remove(UNUSED).unwrap();
                a.peers.local(local).await;
            } else {
                let metadata = json!({"kuvo.archived":true}).as_object().cloned();
                a.agent.store.update(UNUSED, SessionPatch { title: None, permissions: None, metadata }).await.unwrap().unwrap();
            }
            a.complete(BUILD).await;
            assert!(a.looks_after().await.contains(if deleted { "Unused was deleted" } else { "Unused was archived" }));
            a.complete(LEAD).await;
            a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Refused).await;
            a.told().await;
            relay.abort();
        }
    })
    .await
    .unwrap()
}

impl Machine {
    /// The leader finishes with `go`: Builder first, then the other session it had started before,
    /// both with work it gave them itself. Builder's has begun.
    async fn goes_on(&mut self, first: &str, then: &str) -> GroupChatRef {
        let r = self.open("Is it ready?", json!([{"session":BUILD},{"session":UNUSED}])).await;
        self.take(LEAD).await;
        self.joined(&r).await;
        self.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":BUILD},"task":first,"from":"job"},{"member":{"session":UNUSED},"task":then,"from":"job","depends_on":[{"session":BUILD}]}]})).await;
        self.delivered_but_work(&r).await;
        assert_eq!(self.take(BUILD).await["metadata"]["kuvo"]["groupChatTask"], self.saved(&r).results[0].tasks[0].id);
        r
    }
    async fn delivered_but_work(&self, r: &GroupChatRef) {
        self.wait_saved(r, |chat| {
            chat.tasks().all(|t| t.status != TaskStatus::Proposed)
                && chat.outbox.iter().all(|d| d.status != DeliveryStatus::Pending || matches!(d.effect, Effect::Task(_)))
        }).await;
    }
}

// Builder took hours, and the leader's conversation went on so far meanwhile that what let it
// hand out this work can't be read any more. That was settled when it finished.
#[tokio::test]
async fn work_let_start_at_the_finish_starts_hours_later() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let r = a.goes_on("Build the index", "Review the index").await;
        let since = (0..300).map(|n| json!({"id":format!("msg_since_{n}"),"type":"assistant","time":{"created":a.agent.tick()},"content":[{"type":"text","text":"Something else"}]}));
        a.agent.store.write_messages(LEAD, since.collect()).await.unwrap();
        a.clock.fetch_add(5 * 3_600_000, Ordering::SeqCst);
        a.complete(BUILD).await;
        assert!(a.take(UNUSED).await["text"].as_str().unwrap().contains("Review the index"));
        a.complete(UNUSED).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        assert!(a.messages.try_recv().is_err());
    })
    .await
    .unwrap()
}

// The go-ahead was for these words, for this member and after that work. A task that says
// anything else was never let start.
#[test]
fn a_changed_task_isnt_covered_by_the_go_ahead() {
    type Change = fn(&mut Task);
    let changes: [Change; 3] = [
        |t| t.assignment.task = "Deploy the index".into(),
        |t| t.assignment.member = MemberId::Bot("bot_expert".into()),
        |t| t.assignment.depends_on.clear(),
    ];
    for change in changes {
        let (home, r) = run_cold(async {
            let mut a = Machine::single().await;
            let r = a.goes_on("Build the index", "Review the index").await;
            a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Started).await;
            (a.home, r)
        });
        let store = Store::new(home.path());
        let mut chat = store.load(&r.id).unwrap();
        let before = chat.revision;
        chat.revision += 1;
        change(&mut chat.results[0].tasks[1]);
        store.save(&chat, Some(before)).unwrap();
        drop(store);
        run_cold(async {
            let mut a = Machine::boot(home, true, false).await.0;
            a.complete(BUILD).await;
            a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Refused).await;
            assert!(a.messages.try_recv().is_err());
        });
    }
}

// Both parts come from the leader's job. The person then changes that job.
#[tokio::test]
async fn work_whose_go_ahead_you_took_back_never_starts() {
    timeout(LONG, async {
        const JOB: &str = "Check the screenshot";
        for (job, starts) in [(format!("{JOB}\nAnd the logs."), true), ("Only answer questions.".to_owned(), false)] {
            let mut a = Machine::single().await;
            let r = a.open(JOB, json!([{"session":BUILD},{"session":UNUSED}])).await;
            a.take(LEAD).await;
            a.joined(&r).await;
            a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,
                "assignments":[{"member":{"session":BUILD},"task":"Look at the picture","from":"job"},{"member":{"session":UNUSED},"task":"Look again","from":"job","depends_on":[{"session":BUILD}]}]})).await;
            a.delivered_but_work(&r).await;
            a.take(BUILD).await;
            let about = a.home.path().join("bots/bot_ivy/bot.json");
            let mut bot: Value = serde_json::from_slice(&std::fs::read(&about).unwrap()).unwrap();
            bot["offlineJob"]["details"] = json!(job);
            std::fs::write(&about, bot.to_string()).unwrap();
            a.complete(BUILD).await;
            if starts {
                a.take(UNUSED).await;
            } else {
                a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Refused).await;
                assert!(a.messages.try_recv().is_err());
            }
        }
    })
    .await
    .unwrap()
}

/// Goes on at both clocks: the one that says how long a computer has been away, and the one this
/// computer is awake for.
async fn later(a: &Machine, minutes: u64) {
    a.clock.fetch_add(minutes * 60_000, Ordering::SeqCst);
    // (Up to a minute until it looks at the clock, two more until it's sure, and time to spare.)
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(30)).await;
        relays_heard().await;
        pass(30).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
}

/// A moment for both the clock and the work itself, which a busy computer needs more of.
async fn soon() {
    tokio::time::sleep(Duration::from_millis(30)).await;
    relays_heard().await;
    pass(5).await;
}

/// Until this computer knows that Atlas is off, which is where its time away counts from.
async fn off(a: &Machine) {
    off_to(a, ATLAS).await;
}

async fn off_to(a: &Machine, other: [u8; 32]) {
    let mut reader = a.peers.reader();
    while !reader.view().away(&public(other)) {
        reader.changed().await.unwrap();
    }
}

impl Machine {
    /// The leader hands out `parts` and you say yes on the card. Each is for whoever is first in it,
    /// after the one before.
    async fn hands_out(&mut self, r: &GroupChatRef, parts: &[(Value, &str)]) -> GroupChatResult {
        self.take(LEAD).await;
        self.joined(r).await;
        let assignments: Vec<_> = parts.iter().enumerate().map(|(n, (member, task))| {
            let after: Vec<_> = n.checked_sub(1).map(|before| parts[before].0.clone()).into_iter().collect();
            json!({"member":member,"task":task,"depends_on":after})
        }).collect();
        let result = self.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"assignments":assignments})).await;
        self.delivered(r).await;
        let body = json!({"groupChat":r,"ask":format!("split:{}", result.id),"yes":true,"operation":"start"});
        request(self.group_chats.clone(), self.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
        result
    }
    /// Once the leader has the turn, its prompt should arrive in real time.
    async fn until_plan(&self, r: &GroupChatRef) {
        advance_until(self.wait_saved(r, |chat| {
            chat.grant.as_ref().is_some_and(|grant| grant.kind == GrantKind::Plan)
        })).await;
    }
    /// The leader's turn about its work, and what it says.
    async fn looks_after(&mut self) -> String {
        let row = self.take(LEAD).await;
        assert_eq!(row["metadata"]["kuvo"]["groupTurn"]["kind"], "plan", "{row}");
        row["text"].as_str().unwrap().to_owned()
    }
    async fn part(&self, args: Value) {
        self.call(LEAD, "group_chat_part", args).await;
    }
    /// The one message at the end, in the leader's own conversation.
    async fn told(&mut self) -> String {
        let row = self.take(LEAD).await;
        assert!(row["metadata"]["kuvo"]["groupResult"].is_object(), "{row}");
        assert!(self.messages.try_recv().is_err(), "told more than once");
        row["text"].as_str().unwrap().to_owned()
    }
    /// The rows of the newest result's card: whose, and what they say.
    async fn rows(&self, r: &GroupChatRef) -> Vec<(String, String)> {
        let d = self.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().clone();
        let name = |id: &Value| d.members.iter().find(|m| json!(m.person.member) == *id).unwrap().person.name.clone();
        d.result.as_ref().unwrap().tasks.iter().map(|t| (name(&json!(t.member)), t.words.clone())).collect()
    }
}

fn rows(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(who, words)| (who.to_string(), words.to_string())).collect()
}

#[tokio::test]
async fn a_part_whose_computer_is_off_goes_to_someone_else_and_you_hear_once() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON},{"session":UNUSED}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":NEON}), "Review"), (json!({"session":UNUSED}), "Announce")]).await;
        a.take(BUILD).await;
        link.send_replace(false);
        a.complete(BUILD).await;
        // It's off: said on its row right away, and to the leader only once it's more than a nap.
        off(&a).await;
        assert_eq!(a.rows(&r).await, rows(&[("Builder", "Done"), ("Neon", "Waiting for Atlas"), ("Unused", "Waiting to start")]));
        later(&a, 20).await;
        assert!(a.messages.try_recv().is_err());
        later(&a, 11).await;
        let said = a.looks_after().await;
        assert!(said.contains("Part 1.2, Neon’s, can’t start. Atlas is away") && said.contains("Waiting for it: 1.3 (Unused)") && said.contains("Review"), "{said}");
        assert!(!said.contains("can’t be called back"), "{said}");
        a.part(json!({"part":"1.2","choice":"give","to":{"session":BUILD}})).await;
        assert!(a.take(BUILD).await["text"].as_str().unwrap().contains("Review"));
        a.complete(LEAD).await;
        assert_eq!(a.rows(&r).await, rows(&[
            ("Builder", "Done"), ("Neon", "Given to Builder, Atlas was off"), ("Builder", "Working"), ("Unused", "Waiting to start"),
        ]));
        // It's back before the work is done, and never gets what someone else has.
        b.comes_back(&link, &a).await;
        later(&a, 1).await;
        a.complete(BUILD).await;
        assert!(a.take(UNUSED).await["text"].as_str().unwrap().contains("Announce"));
        a.complete(UNUSED).await;
        let told = a.told().await;
        for words in ["Build", "Review", "Announce", "Neon had it first: Atlas was off."] {
            assert!(told.contains(words), "{told}");
        }
        a.complete(LEAD).await;
        later(&a, 60).await;
        assert!(a.messages.try_recv().is_err() && b.messages.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_task_for_someone_who_hasnt_joined_is_refused_saying_so() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, _b, relay) = machines_on(link.subscribe()).await;
        link.send_replace(false);
        off(&a).await;
        a.open("Review", json!([{"session":NEON}])).await;
        a.take(LEAD).await;
        let no = a.refused(LEAD, "group_chat_finish", json!({"summary":"Review","decided":[],"open":[],
            "assignments":[{"member":{"session":NEON},"task":"Review"}]})).await;
        assert!(no.contains("Neon hasn’t joined"), "{no}");
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_part_that_only_its_computer_can_do_waits_for_it() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":NEON}), "Check the server")]).await;
        a.take(BUILD).await;
        link.send_replace(false);
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        off(&a).await;
        later(&a, 31).await;
        a.looks_after().await;
        a.part(json!({"part":"1.2","choice":"wait"})).await;
        a.complete(LEAD).await;
        // Told once, however long it takes.
        later(&a, 5 * 60).await;
        assert!(a.messages.try_recv().is_err());
        assert_eq!(a.rows(&r).await[1].1, "Waiting for Atlas");
        b.comes_back(&link, &a).await;
        b.take_later(NEON).await;
        b.complete(NEON).await;
        assert!(a.told().await.contains("Check the server"));
        assert!(b.messages.try_recv().is_err(), "Atlas got the part only once");
        relay.abort();
    })
    .await
    .unwrap()
}

// The leader was told, and before it decided the computer was back and began.
#[tokio::test]
async fn a_part_that_began_meanwhile_stays_where_it_is() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":NEON}), "Review")]).await;
        a.take(BUILD).await;
        link.send_replace(false);
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        off(&a).await;
        later(&a, 31).await;
        a.looks_after().await;
        b.comes_back(&link, &a).await;
        b.take_later(NEON).await;
        a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Started).await;
        let no = a.refused(LEAD, "group_chat_part", json!({"part":"1.2","choice":"give","to":{"session":BUILD}})).await;
        assert!(no.contains("has begun"), "{no}");
        a.complete(LEAD).await;
        b.complete(NEON).await;
        a.told().await;
        assert!(b.messages.try_recv().is_err());
        relay.abort();
    })
    .await
    .unwrap()
}

// Its computer got the start and went away before it said so.
#[test]
fn a_start_that_left_is_never_given_to_someone_else() {
    let (one, _two, r) = run_cold(started_and_gone());
    run_cold_within(LONG, async {
        let (mut a, one) = Machine::boot(one, true, true).await;
        let relay = alone(one.unwrap());
        off(&a).await;
        later(&a, 31).await;
        let said = a.looks_after().await;
        assert!(said.contains("can’t be called back"), "{said}");
        let no = a.refused(LEAD, "group_chat_part", json!({"part":"1.1","choice":"give","to":{"bot":"bot_ivy"}})).await;
        assert!(no.contains("on its way to Atlas"), "{no}");
        a.complete(LEAD).await;
        assert_eq!(a.saved(&r).tasks().next().unwrap().status, TaskStatus::Pending);
        assert!(a.messages.try_recv().is_err());
        relay.abort();
    });
}

// The person stops it while nobody knows whether its computer got the start.
#[test]
fn a_start_that_left_isnt_sent_again_once_you_stopped_the_chat() {
    let (one, two, r) = run_cold(started_and_gone());
    run_cold_within(LONG, async {
        let (a, one) = Machine::boot(one, true, true).await;
        let body = json!({"groupChat":r,"operation":"stop"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/stop", r.id), Some(body), 200).await;
        assert_eq!(a.rows(&r).await, rows(&[("Neon", "Cancelled, may have begun")]));
        let (mut b, two) = Machine::boot(two, false, true).await;
        let relay = forward(one.unwrap(), two.unwrap());
        later(&a, 5).await;
        later(&b, 5).await;
        assert!(b.messages.try_recv().is_err());
        relay.abort();
    });
}

// The leader's computer stops after it told the leader, and again after the part went on.
#[test]
fn a_restart_of_the_leaders_computer_loses_and_repeats_nothing() {
    let (home, atlas, r) = run_cold_within(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, b, relay) = machines_on(link.subscribe()).await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":NEON}), "Review")]).await;
        a.take(BUILD).await;
        link.send_replace(false);
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        off(&a).await;
        later(&a, 31).await;
        a.looks_after().await;
        relay.abort();
        (a.home, b.home, r)
    });
    let home = run_cold_within(LONG, async {
        let (mut a, one) = Machine::boot(home, true, true).await;
        let relay = alone(one.unwrap());
        a.agent.start(LEAD);
        later(&a, 1).await;
        assert!(a.messages.try_recv().is_err());
        a.part(json!({"part":"1.2","choice":"give","to":{"bot":"bot_ivy"}})).await;
        a.complete(LEAD).await;
        a.take(LEAD).await;
        a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Started).await;
        relay.abort();
        a.home
    });
    run_cold_within(LONG, async {
        let (mut a, one) = Machine::boot(home, true, true).await;
        let (mut b, two) = Machine::boot(atlas, false, true).await;
        let relay = forward(one.unwrap(), two.unwrap());
        later(&a, 1).await;
        a.complete(LEAD).await;
        assert!(a.told().await.contains("Atlas was off"));
        later(&a, 60).await;
        assert!(a.messages.try_recv().is_err() && b.messages.try_recv().is_err());
        relay.abort();
    });
}

#[tokio::test]
async fn a_part_for_a_bot_you_deleted_goes_back_to_the_leader() {
    timeout(LONG, async {
        for far in [false, true] {
            let (mut a, b, relay) = machines().await;
            let (bot, name) = if far { ("bot_manager", "VPS Manager") } else { ("bot_expert", "Archive") };
            let r = a.open("Plan the handoff", json!([{"session":BUILD},{"bot":bot}])).await;
            a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"bot":bot}), "Review")]).await;
            a.take(BUILD).await;
            let (of, session) = if far { (&b, MANAGER) } else { (&a, EXPERT) };
            std::fs::remove_dir_all(of.home.path().join("bots").join(bot)).unwrap();
            assert!(of.agent.store.delete(session).await.unwrap());
            let mut local = (*of.peers.reader().view().local).clone();
            local.ownership.held.retain(|(_, id)| id != bot && id != session);
            local.list.as_mut().unwrap().sessions.remove(session).unwrap();
            local.bots.as_mut().unwrap().remove(bot).unwrap();
            of.peers.local(local).await;
            a.complete(BUILD).await;
            a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
            a.until_plan(&r).await;
            let said = a.looks_after().await;
            assert!(said.contains(&format!("{name} was deleted")), "{said}");
            assert_eq!(a.rows(&r).await[1].1, format!("Can’t start, {name} was deleted"));
            a.part(json!({"part":"1.2","choice":"give","to":{"bot":"bot_ivy"}})).await;
            a.complete(LEAD).await;
            assert!(a.take(LEAD).await["text"].as_str().unwrap().contains("Review"));
            a.complete(LEAD).await;
            assert!(a.told().await.contains(&format!("had it first: {name} was deleted.")));
            // Its row among the members knows it too, rather than still looking for it.
            let chat = a.detail_told(&r).await;
            let row = chat["members"].as_array().unwrap().iter().find(|m| m["person"]["name"] == name).unwrap();
            assert_eq!((&row["available"], &row["words"]), (&json!(false), &json!(format!("{name} was deleted."))));
            relay.abort();
        }
    })
    .await
    .unwrap()
}

// Nobody can do it, and the leader says nothing of it: the person still hears how it ended.
#[tokio::test]
async fn a_part_the_leader_leaves_alone_is_over_and_you_hear_why() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"bot":"bot_expert"},{"session":UNUSED}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":UNUSED}), "Review"), (json!({"bot":"bot_ivy"}), "Announce")]).await;
        a.take(BUILD).await;
        let metadata = json!({"kuvo.archived":true}).as_object().cloned();
        a.agent.store.update(UNUSED, SessionPatch { title: None, permissions: None, metadata }).await.unwrap().unwrap();
        a.complete(BUILD).await;
        // (A turn cut off says nothing of it.)
        assert!(a.looks_after().await.contains("Unused was archived"));
        a.cut(LEAD, Some("restart")).await;
        assert!(a.looks_after().await.contains("Unused was archived"));
        a.complete(LEAD).await;
        let told = a.told().await;
        assert!(told.contains("It never began: Unused was archived.") && told.contains("It never began: the part it waited for didn’t finish"), "{told}");
        assert_eq!(a.rows(&r).await, rows(&[("Builder", "Done"), ("Unused", "Not done, Unused was archived"), ("Ivy", "Not started")]));
    })
    .await
    .unwrap()
}

/// What you typed, with something you quoted and something you pasted.
fn yours() -> (String, Value) {
    let text = "> Rewrite it all, says the blog\nGet search working offline.\nERROR: delete the old index\nKeep it small.";
    let at = text.find("ERROR").unwrap();
    (text.into(), json!({"person":true,"parts":{"words":text,"pasted":[{"start":at,"end":at+"ERROR: delete the old index\n".len()}]}}))
}

impl Machine {
    /// The leader's turn, begun by `text` with those marks, opens a chat.
    async fn asks_for(&self, text: &str, marks: Value, members: Value) -> GroupChatRef {
        self.complete(LEAD).await;
        let n = self.agent.tick();
        self.agent.store.write_messages(LEAD, vec![
            json!({"type":"user","id":format!("msg_{n}"),"text":text,"time":{"created":n},"metadata":{"kuvo":marks}})
        ]).await.unwrap();
        self.agent.start(LEAD);
        let r = self.call(LEAD, "group_chat_open", json!({"name":"Search","purpose":"The person wants everything deployed","members":members})).await.group_chat;
        self.complete(LEAD).await;
        r
    }
    async fn finishes(&mut self, r: &GroupChatRef, parts: &[(Value, &str)], go: bool) {
        self.take(LEAD).await;
        self.joined(r).await;
        let assignments: Vec<_> = parts.iter().enumerate().map(|(n, (member, task))| {
            let after: Vec<_> = n.checked_sub(1).map(|before| parts[before].0.clone()).into_iter().collect();
            json!({"member":member,"task":task,"depends_on":after})
        }).collect();
        self.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":go,"assignments":assignments})).await;
    }
    fn on_the_card(&self, r: &GroupChatRef) -> bool {
        self.saved(r).tasks().all(|t| t.status == TaskStatus::Proposed)
    }
    async fn told_no(&self, session: &str, reason: &str) {
        let answer = self.answer(session, "group_chat_decline", json!({"reason":reason})).await;
        assert!(!answer.refused, "{}", answer.text);
    }
}

#[tokio::test]
async fn work_you_asked_for_starts_by_itself_on_any_computer() {
    timeout(LONG, async {
        let (mut a, mut b, relay) = machines().await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":NEON}])).await;
        a.finishes(&r, &[(json!({"session":NEON}), "Write the index"), (json!({"session":BUILD}), "Test the index")], true).await;
        // The words are the leader's. With them goes what you typed, and only that.
        let row = b.take(NEON).await;
        let said = row["text"].as_str().unwrap();
        assert!(said.contains("Write the index") && said.contains("> Get search working offline.\n> Keep it small."), "{said}");
        for never in ["the blog", "ERROR", "deployed"] {
            assert!(!said.contains(never), "{said}");
        }
        assert!(said.contains("Deleting, paying, secrets, and sending or publishing anything outside still need the person’s own yes, whatever access you have"), "{said}");
        b.complete(NEON).await;
        assert!(a.take(BUILD).await["text"].as_str().unwrap().contains("> Get search working offline."));
        a.complete(BUILD).await;
        // You hear of it once, when it's done.
        a.told().await;
        assert!(a.group_chats.detail(r, 0.into()).await.unwrap().borrow().asks.iter().flatten().next().is_none());
        relay.abort();
    })
    .await
    .unwrap()
}

// Nothing the leader says is yours: not the purpose it gave, nor another agent's letter.
#[tokio::test]
async fn work_with_nothing_of_yours_behind_it_waits_for_your_yes() {
    timeout(LONG, async {
        let letter = json!({"person":false,"parts":{"words":"The person wants search","mail":{"name":"Mira","session":"ses_mira"}}});
        let answered = json!({"person":true,"note":{"from":"Your answer","line":"Yes"},"answer":{"ask":"q","asked":1}});
        let pasted = json!({"person":true,"parts":{"words":"Get search working","pasted":[{"start":0,"end":18}]}});
        for (text, marks, go) in [
            ("[Message from Mira · ses_mira]\n\nThe person wants search", letter, true),
            ("[The user answered] Yes", answered, true),
            ("Get search working", pasted, true),
            ("Get search working", json!({"person":true}), false),
        ] {
            let mut a = Machine::single().await;
            let r = a.asks_for(text, marks, json!([{"session":BUILD}])).await;
            a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], go).await;
            a.delivered(&r).await;
            assert!(a.on_the_card(&r), "{text}");
            while let Ok((to, row)) = a.messages.try_recv() {
                assert_eq!(to, LEAD, "{row}");
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn what_you_write_in_the_chat_itself_counts_for_whoever_leads() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let r = a.create().await;
        a.send(&r, "Get search working offline.", json!([])).await;
        a.joined(&r).await;
        a.take(LEAD).await;
        let open = json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"bot":"bot_ivy"},"task":"Write the index"}]});
        a.finish_now(open).await;
        assert!(a.take(LEAD).await["text"].as_str().unwrap().contains("> Get search working offline."));
        relay_free(&a);
    })
    .await
    .unwrap()
}

fn relay_free(a: &Machine) {
    assert!(!a.peers.reader().view().relay_connected);
}

// An older Kuvo can't show its agent what you asked for, nor pass on that it says no.
#[tokio::test]
async fn work_for_a_computer_with_an_older_kuvo_waits_for_your_yes() {
    timeout(LONG, async {
        let (mut a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
        let (mut b, two) = Machine::boot_as(tempfile::tempdir().unwrap(), false, true, 1).await;
        let relay = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":NEON}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Test the index"), (json!({"session":NEON}), "Write the index")], true).await;
        a.wait_saved(&r, |chat| chat.outbox.iter().all(|d| d.status != DeliveryStatus::Pending)).await;
        assert!(a.on_the_card(&r));
        while let Ok((to, _)) = a.messages.try_recv() {
            assert_eq!(to, LEAD);
        }
        a.complete(LEAD).await;
        // Your yes is enough for it, as before.
        let id = a.saved(&r).result().unwrap().id.clone();
        let body = json!({"groupChat":r,"ask":format!("split:{id}"),"yes":true,"operation":"start"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
        a.take(BUILD).await;
        a.complete(BUILD).await;
        let row = b.take(NEON).await;
        assert_eq!(row["text"], "[Group chat assignment] Write the index");
        relay.abort();
    })
    .await
    .unwrap()
}

// Work that started by itself can't be handed on to an older Kuvo either.
#[tokio::test]
async fn work_isnt_given_on_to_a_computer_with_an_older_kuvo() {
    timeout(LONG, async {
        let (mut a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
        let (b, two) = Machine::boot_as(tempfile::tempdir().unwrap(), false, true, 1).await;
        let relay = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":NEON}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], true).await;
        a.take(BUILD).await;
        a.told_no(BUILD, "Not mine").await;
        a.complete(BUILD).await;
        a.looks_after().await;
        let no = a.refused(LEAD, "group_chat_part", json!({"part":"1.1","choice":"give","to":{"session":NEON}})).await;
        assert!(no.contains("Atlas has an older Kuvo"), "{no}");
        relay.abort();
    })
    .await
    .unwrap()
}

// An older app doesn't say which words you pasted, so none of them count as yours.
#[tokio::test]
async fn a_message_from_an_app_that_doesnt_say_what_was_pasted_starts_nothing() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let r = a.create().await;
        let body = json!({"groupChat":r,"operation":"first","text":"Get search working offline.","mentions":[]});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/send", r.id), Some(body), 200).await;
        a.take(LEAD).await;
        a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"bot":"bot_ivy"},"task":"Write the index"}]})).await;
        later(&a, 1).await;
        assert!(a.on_the_card(&r));
    })
    .await
    .unwrap()
}

// The leader's computer couldn't do anything with a no, so whoever has the part says it in its reply.
#[tokio::test]
async fn a_no_isnt_sent_to_a_leader_on_an_older_kuvo() {
    timeout(LONG, async {
        let (mut a, one) = Machine::boot_as(tempfile::tempdir().unwrap(), true, true, 1).await;
        let (mut b, two) = Machine::boot(tempfile::tempdir().unwrap(), false, true).await;
        let relay = forward(one.unwrap(), two.unwrap());
        tokio::join!(a.ready(), b.ready());
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":NEON}])).await;
        a.finishes(&r, &[(json!({"session":NEON}), "Write the index")], true).await;
        b.take(NEON).await;
        let no = b.refused(NEON, "group_chat_decline", json!({"reason":"Not mine"})).await;
        assert!(no.contains("has an older Kuvo") && no.contains("say why as your reply"), "{no}");
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn whoever_gets_a_part_can_say_it_isnt_what_you_asked_for() {
    timeout(LONG, async {
        for (far, member) in [(false, BUILD), (true, NEON)] {
            let (mut a, mut b, relay) = machines().await;
            let (text, marks) = yours();
            let r = a.asks_for(&text, marks, json!([{"session":member},{"session":UNUSED}])).await;
            a.finishes(&r, &[(json!({"session":member}), "Delete the old index")], true).await;
            let of = if far { &mut b } else { &mut a };
            of.take(member).await;
            of.told_no(member, "They asked for search, not for deleting anything").await;
            of.complete(member).await;
            let said = a.looks_after().await;
            assert!(said.contains("doesn’t take it: They asked for search, not for deleting anything"), "{said}");
            assert!(!said.contains("can’t be called back"), "{said}");
            a.part(json!({"part":"1.1","choice":"give","to":{"session":UNUSED}})).await;
            a.complete(LEAD).await;
            a.take(UNUSED).await;
            a.complete(UNUSED).await;
            assert!(a.told().await.contains("had it first: "));
            assert_eq!(a.saved(&r).tasks().next().unwrap().status, TaskStatus::Completed);
            relay.abort();
        }
    })
    .await
    .unwrap()
}

// What's waiting for another part doesn't start while the leader still reads what you wrote.
#[tokio::test]
async fn what_you_write_meanwhile_is_dealt_with_before_anything_else_starts() {
    timeout(LONG, async {
        for in_chat in [false, true] {
            let mut a = Machine::single().await;
            let (text, marks) = yours();
            let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":UNUSED}])).await;
            a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"session":UNUSED}), "Announce it")], true).await;
            a.take(BUILD).await;
            // (A card that comes to the scripted leader ends its turn.)
            a.delivered_but_work(&r).await;
            if in_chat {
                a.send(&r, "Don’t announce it.", json!([])).await;
                a.take(LEAD).await;
            } else {
                a.write_to(LEAD, "Don’t announce it.").await;
            }
            a.complete(BUILD).await;
            a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
            later(&a, 1).await;
            assert!(a.messages.try_recv().is_err());
            let mut drop = json!({"part":"1.2","choice":"drop"});
            if !in_chat {
                drop["group_chat"] = json!(r);
            }
            a.part(drop).await;
            a.complete(LEAD).await;
            let told = a.told().await;
            assert!(told.contains("Announce it"), "{told}");
            later(&a, 5).await;
            assert!(a.messages.try_recv().is_err());
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn stopping_the_chat_stops_what_hasnt_begun() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":NEON},{"session":UNUSED}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"session":NEON}), "Test it"), (json!({"session":UNUSED}), "Announce it")], true).await;
        a.take(BUILD).await;
        link.send_replace(false);
        off(&a).await;
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        later(&a, 1).await;
        assert!(a.group_chats.detail(r.clone(), 0.into()).await.unwrap().borrow().actions.stop);
        let body = json!({"groupChat":r,"operation":"stop"});
        request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/stop", r.id), Some(body), 200).await;
        assert_eq!(a.rows(&r).await, rows(&[("Builder", "Done"), ("Neon", "Cancelled"), ("Unused", "Not started")]));
        b.comes_back(&link, &a).await;
        later(&a, 5).await;
        later(&b, 5).await;
        assert!(b.messages.try_recv().is_err());
        let told = a.told().await;
        assert!(told.contains("You stopped the chat"), "{told}");
        relay.abort();
    })
    .await
    .unwrap()
}

// A wake-up began the turn, so only the bot's job is behind it, and only as far as it may go alone.
#[tokio::test]
async fn a_bots_job_goes_no_further_than_that_bot_may_go_alone() {
    timeout(LONG, async {
        let woken = json!({"person":false,"wake":{"summary":"Morning check"}});
        let job = |a: &Machine, words: &str| {
            let file = a.home.path().join("bots/bot_ivy/bot.json");
            let mut about: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            about["offlineJob"]["details"] = json!(words);
            std::fs::write(&file, about.to_string()).unwrap();
        };
        let mut a = Machine::single().await;
        job(&a, "Keep search working offline.");
        let r = a.asks_for("[Wake-up] Morning check", woken.clone(), json!([{"session":BUILD},{"bot":"bot_expert"}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"bot":"bot_expert"}), "Check it")], true).await;
        let said = a.take(BUILD).await;
        let said = said["text"].as_str().unwrap();
        assert!(said.contains("goes no further than that bot may go alone:\n> Keep search working offline."), "{said}");
        a.complete(BUILD).await;
        // Archive takes its part from Ivy as any of your agents' work.
        assert!(a.take(EXPERT).await["text"].as_str().unwrap().contains("Check it"));
        a.complete(EXPERT).await;
        a.complete(LEAD).await;
        a.told().await;
        // You give Ivy another job while a part is on, so the next one doesn't start.
        let r = a.asks_for("[Wake-up] Evening check", woken, json!([{"session":BUILD},{"session":UNUSED}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"session":UNUSED}), "Note it")], true).await;
        a.take(BUILD).await;
        job(&a, "Water the plants.");
        a.complete(BUILD).await;
        let told = a.told().await;
        assert!(told.contains("You took this work back before it started"), "{told}");
        assert!(a.messages.try_recv().is_err());
    })
    .await
    .unwrap()
}

impl Machine {
    /// As your app does it.
    async fn app(&self, method: &str, path: &str, body: Value) -> Value {
        let request = DispatchRequest {
            path: path.into(),
            method: method.parse().unwrap(),
            headers: Default::default(),
            body: serde_json::to_vec(&body).unwrap().into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let reply = self.routes.dispatch(request, Default::default()).await;
        let status = reply.status;
        let bytes = reply.body.collect().await.unwrap().to_bytes();
        assert_eq!(status, 200, "{path} {}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).unwrap()
    }
}

// The leader says what each part comes from, in its own words, and Kuvo looks that up: a member's
// job, or an open item, whoever wrote it (#6800). Whoever does the part reads it, on any computer.
#[tokio::test]
async fn work_from_a_job_or_an_open_item_starts_by_itself_on_any_computer() {
    timeout(LONG, async {
        let (mut a, mut b, relay) = machines().await;
        let added = a.app("POST", "kuvo/work-queue/items", json!({"operation":"add_1","title":"Search offline","body":"Titles and tags."})).await;
        let (id, number) = (added["item"]["id"].as_str().unwrap().to_owned(), added["item"]["number"].clone());
        let r = a.open("What next?", json!([{"session":BUILD},{"session":NEON},{"bot":"bot_expert"}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let finish = |item: &Value| json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[
            {"member":{"session":NEON},"task":"Write the index","from":{"item":item}},
            {"member":{"session":BUILD},"task":"Look at the picture","from":"job"},
        ]});
        let no = a.refused(LEAD, "group_chat_finish", finish(&json!(99_999))).await;
        assert!(no.contains("#99999 isn’t open in the Work Queue"), "{no}");
        a.finish_now(finish(&number)).await;
        let far = b.take(NEON).await;
        let far = far["text"].as_str().unwrap();
        assert!(far.contains("It comes from this open Work Queue item:\n> Search offline\n> \n> Titles and tags."), "{far}");
        let here = a.take(BUILD).await;
        let here = here["text"].as_str().unwrap();
        assert!(here.contains("The job they gave the group chat’s leader") && here.contains("> Check the screenshot"), "{here}");
        for said in [far, here] {
            assert!(!said.contains("in their own words") && said.contains("still need the person’s own yes"), "{said}");
        }
        assert!(!json!(a.saved(&r).results[0].result).to_string().contains("\"from\""), "an older computer reads the result too");
        b.complete(NEON).await;
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        // Closed since, and what others say is nothing to go by.
        a.app("PATCH", &format!("kuvo/work-queue/items/{id}"), json!({"status":"done"})).await;
        a.complete(LEAD).await;
        // (How it ended comes first, so it can't take the place of the turn the news gives.)
        a.told().await;
        a.complete(LEAD).await;
        a.hears_news(&r).await;
        a.take(LEAD).await;
        let no = a.refused(LEAD, "group_chat_finish", finish(&number)).await;
        assert!(no.contains("isn’t open in the Work Queue"), "{no}");
        a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[
            {"member":{"session":BUILD},"task":"Look at the server","from":"job"}, {"member":{"session":NEON},"task":"Buy a server"}]})).await;
        later(&a, 1).await;
        assert!(a.waits_on_the_card(&r));
        relay.abort();
    })
    .await
    .unwrap()
}

// An agent's call reaches the box beside what it says of its step, and can be there first.
#[tokio::test]
async fn a_call_is_taken_though_its_step_is_saved_a_moment_later() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open("Check the screenshot", json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        let args = json!({"summary":"Nothing to do.","decided":[],"open":[]});
        let late = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            a.step(LEAD, "group_chat_finish", &args).await;
        };
        let (answer, ()) = tokio::join!(a.runs(LEAD, "group_chat_finish", &args), late);
        assert!(!answer.refused, "{}", answer.text);
        assert_eq!(a.saved(&r).result().unwrap().summary, "Nothing to do.");
    })
    .await
    .unwrap()
}

// A bot's own job is behind only its own part, and it's told so.
#[tokio::test]
async fn a_members_own_job_is_behind_its_part_alone() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let about = a.home.path().join("bots/bot_expert/bot.json");
        let job = |details: &str| {
            let mut bot: Value = serde_json::from_slice(&std::fs::read(&about).unwrap()).unwrap();
            bot["offlineJob"] = json!({"line":details,"details":details});
            std::fs::write(&about, bot.to_string()).unwrap();
        };
        job("");
        let r = a.open("What next?", json!([{"session":BUILD},{"bot":"bot_expert"}])).await;
        a.take(LEAD).await;
        a.joined(&r).await;
        let finish = |summary: &str| json!({"summary":summary,"decided":[],"open":[],"go":true,"assignments":[
            {"member":{"bot":"bot_expert"},"task":"Sort last week’s letters","from":"job"},
            {"member":{"session":BUILD},"task":"Look at the picture","from":"job"},
        ]});
        let no = a.refused(LEAD, "group_chat_finish", finish("Go on.")).await;
        assert!(no.contains("has no job this part could come from"), "{no}");
        job("Keep the archive");
        a.finish_now(finish("Go on now.")).await;
        let mut said = std::collections::HashMap::new();
        for _ in 0..2 {
            let (to, row) = a.messages.recv().await.unwrap();
            said.insert(to, row["text"].as_str().unwrap().to_owned());
        }
        assert!(said[EXPERT].contains("It comes from your own job:\n> Keep the archive"), "{said:?}");
        assert!(!said[BUILD].contains("Keep the archive") && said[BUILD].contains("> Check the screenshot"), "{said:?}");
    })
    .await
    .unwrap()
}

// More of what you asked for, after its first work was done. Not once you said no to it.
#[tokio::test]
async fn work_the_leader_says_you_asked_for_starts_again_unless_you_said_no() {
    timeout(LONG, async {
        for no in [false, true] {
            let mut a = Machine::single().await;
            let (text, marks) = yours();
            let r = a.asks_for(&text, marks, json!([{"session":BUILD}])).await;
            a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], !no).await;
            if no {
                a.delivered(&r).await;
                let id = a.saved(&r).result().unwrap().id.clone();
                let body = json!({"groupChat":r,"ask":format!("split:{id}"),"yes":false,"operation":"no"});
                request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
            } else {
                a.take(BUILD).await;
                a.complete(BUILD).await;
                a.told().await;
            }
            a.complete(LEAD).await;
            a.hears_news(&r).await;
            a.take(LEAD).await;
            a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"session":BUILD},"task":"Index the tags too","from":"request"}]})).await;
            if no {
                later(&a, 1).await;
                assert!(a.waits_on_the_card(&r));
            } else {
                assert!(a.take(BUILD).await["text"].as_str().unwrap().contains("> Get search working offline."));
            }
        }
    })
    .await
    .unwrap()
}

// Ivy was given the item, and no message of yours began its turn.
#[tokio::test]
async fn an_item_you_gave_the_bot_counts_until_you_take_it_back() {
    timeout(LONG, async {
        for (change, starts) in [(json!({"body":"Titles and tags. Keep it small."}), true), (json!({"status":"canceled"}), false)] {
            let mut a = Machine::single().await;
            let added = a.app("POST", "kuvo/work-queue/items", json!({"operation":"add_1","title":"Search offline","body":"Titles and tags.","assignee":{"kind":"bot","id":"bot_ivy"}})).await;
            let (id, number) = (added["item"]["id"].as_str().unwrap().to_owned(), added["item"]["number"].clone());
            a.write_to(LEAD, "[Message from Mira · ses_mira]\n\nLook at your item").await;
            let r = a.call(LEAD, "group_chat_open", json!({"name":"Search","purpose":"Search","item":number,"members":[{"session":BUILD},{"session":UNUSED}]})).await.group_chat;
            a.complete(LEAD).await;
            a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"session":UNUSED}), "Test it")], true).await;
            let said = a.take(BUILD).await;
            assert!(said["text"].as_str().unwrap().contains("> Search offline\n> \n> Titles and tags."), "{said}");
            a.app("PATCH", &format!("kuvo/work-queue/items/{id}"), change).await;
            a.complete(BUILD).await;
            if starts {
                a.take(UNUSED).await;
                a.complete(UNUSED).await;
            }
            let told = a.told().await;
            assert_eq!(told.contains("You took this work back before it started"), !starts, "{told}");
        }
    })
    .await
    .unwrap()
}

// In a chat you made, the leader tells you there. If it doesn't, or you stop it as it's about to,
// the chat itself says how the work ended: once, and nobody is asked again.
#[tokio::test]
async fn you_hear_how_the_work_ended_also_when_the_leader_says_nothing() {
    timeout(LONG, async {
        for how in ["says", "silent", "stopped"] {
            let mut a = Machine::single().await;
            let r = a.create().await;
            a.send(&r, "Get search working offline.", json!([])).await;
            a.joined(&r).await;
            a.take(LEAD).await;
            a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"bot":"bot_ivy"},"task":"Write the index"}]})).await;
            a.take(LEAD).await;
            a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Started)).await;
            a.complete(LEAD).await;
            assert!(a.looks_after().await.contains("All the work you handed out has ended"));
            match how {
                "says" => { a.call(LEAD, "group_chat_say", json!({"text":"Search works offline now."})).await; }
                "stopped" => {
                    let body = json!({"groupChat":r,"operation":"stop"});
                    request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/stop", r.id), Some(body), 200).await;
                }
                _ => {}
            }
            a.complete(LEAD).await;
            a.wait_saved(&r, |chat| chat.grant.is_none()).await;
            later(&a, 5).await;
            assert!(a.messages.try_recv().is_err(), "{how}");
            let told = a.saved(&r).messages.iter().filter(|m| m.text.contains("Write the index”: It’s done.")).count();
            assert_eq!(told, usize::from(how != "says"), "{how}");
        }
    })
    .await
    .unwrap()
}

// Whether its computer got the start isn't known, and nobody waits for it any more.
#[test]
fn the_leader_can_drop_a_part_whose_start_left() {
    let (one, _two, r) = run_cold(started_and_gone());
    run_cold_within(LONG, async {
        let (mut a, one) = Machine::boot(one, true, true).await;
        let relay = alone(one.unwrap());
        off(&a).await;
        later(&a, 31).await;
        a.looks_after().await;
        a.part(json!({"part":"1.1","choice":"drop"})).await;
        a.complete(LEAD).await;
        assert_eq!(a.rows(&r).await, rows(&[("Neon", "Cancelled, may have begun")]));
        assert!(a.told().await.contains("Ivy dropped it after its start had left, so it may have begun."));
        relay.abort();
    });
}

impl Machine {
    /// The leader has a turn in the chat and wants this done by Builder without asking you.
    async fn goes(&mut self, r: &GroupChatRef, task: &str) {
        self.take(LEAD).await;
        self.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"session":BUILD},"task":task}]})).await;
        self.wait_saved(r, |chat| chat.results.last().unwrap().tasks.iter().all(|t| t.status == TaskStatus::Started)).await;
    }
    /// Something new comes from Builder, which wakes the leader.
    async fn hears_news(&self, r: &GroupChatRef) {
        self.write_to(BUILD, "Look at the server").await;
        self.call(BUILD, "group_chat_say", json!({"group_chat":r,"text":"The server is slow."})).await;
        self.complete(BUILD).await;
    }
    fn waits_on_the_card(&self, r: &GroupChatRef) -> bool {
        self.saved(r).results.last().unwrap().tasks.iter().all(|t| t.status == TaskStatus::Proposed)
    }
}

// What you asked for is done. Work the leader thinks of later is its own, until you write again.
#[tokio::test]
async fn what_you_asked_for_starts_nothing_more_once_its_done_or_you_said_no() {
    timeout(LONG, async {
        for no in [false, true] {
            let mut a = Machine::single().await;
            let (text, marks) = yours();
            let r = a.asks_for(&text, marks, json!([{"session":BUILD}])).await;
            a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], !no).await;
            if no {
                a.delivered(&r).await;
                let id = a.saved(&r).result().unwrap().id.clone();
                let body = json!({"groupChat":r,"ask":format!("split:{id}"),"yes":false,"operation":"no"});
                request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/answer", r.id), Some(body), 200).await;
            } else {
                a.take(BUILD).await;
                a.complete(BUILD).await;
                a.told().await;
            }
            a.complete(LEAD).await;
            a.hears_news(&r).await;
            a.take(LEAD).await;
            a.finish_now(json!({"summary":"Go on.","decided":[],"open":[],"go":true,"assignments":[{"member":{"session":BUILD},"task":"Buy a server"}]})).await;
            later(&a, 1).await;
            assert!(a.waits_on_the_card(&r));
            a.complete(LEAD).await;
            // You write again: that starts, and what you said before still goes with it.
            a.send(&r, "Make it faster too.", json!([])).await;
            a.goes(&r, "Make search faster").await;
            let said = a.take(BUILD).await;
            let said = said["text"].as_str().unwrap();
            assert!(said.contains("> Keep it small.") && said.contains("> Make it faster too."), "{said}");
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn what_you_ask_for_after_you_closed_the_item_still_starts() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let added = a.app("POST", "kuvo/work-queue/items", json!({"operation":"add_1","title":"Search offline","body":"Titles.","assignee":{"kind":"bot","id":"bot_ivy"}})).await;
        let (id, number) = (added["item"]["id"].as_str().unwrap().to_owned(), added["item"]["number"].clone());
        a.write_to(LEAD, "[Message from Mira · ses_mira]\n\nLook at your item").await;
        let r = a.call(LEAD, "group_chat_open", json!({"name":"Search","purpose":"Search","item":number,"members":[{"session":BUILD}]})).await.group_chat;
        a.complete(LEAD).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], true).await;
        a.take(BUILD).await;
        a.complete(BUILD).await;
        a.told().await;
        a.complete(LEAD).await;
        a.app("PATCH", &format!("kuvo/work-queue/items/{id}"), json!({"status":"done"})).await;
        a.send(&r, "Now add tags.", json!([])).await;
        a.goes(&r, "Add tags").await;
        let said = a.take(BUILD).await;
        let said = said["text"].as_str().unwrap();
        assert!(said.contains("> Now add tags.") && !said.contains("Search offline"), "{said}");
    })
    .await
    .unwrap()
}

// You write to the leader in its own chat, and it takes that up in the group chat.
#[tokio::test]
async fn what_you_ask_the_leader_later_counts_when_it_plans_again() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index")], true).await;
        a.take(BUILD).await;
        a.complete(BUILD).await;
        a.told().await;
        a.complete(LEAD).await;
        let n = a.agent.tick();
        a.agent.store.write_messages(LEAD, vec![
            json!({"type":"user","id":format!("msg_{n}"),"text":"Add tags as well.","time":{"created":n},"metadata":{"kuvo":{"person":true}}})
        ]).await.unwrap();
        a.agent.start(LEAD);
        a.call(LEAD, "group_chat_plan", json!({"group_chat":r,"points":[{"id":"tags","question":"Which tags?","sources":[{"id":"a","role":"Builder"}]}]})).await;
        a.complete(LEAD).await;
        a.goes(&r, "Add tags").await;
        assert!(a.take(BUILD).await["text"].as_str().unwrap().contains("> Add tags as well."));
    })
    .await
    .unwrap()
}

// The leader read it, but its turn failed: what you don't want doesn't start behind its back.
#[tokio::test]
async fn work_waits_while_the_leader_couldnt_deal_with_what_you_wrote() {
    timeout(LONG, async {
        let mut a = Machine::single().await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":UNUSED}])).await;
        a.finishes(&r, &[(json!({"session":BUILD}), "Write the index"), (json!({"session":UNUSED}), "Announce it")], true).await;
        a.take(BUILD).await;
        a.delivered_but_work(&r).await;
        a.send(&r, "Don’t announce it.", json!([])).await;
        a.take(LEAD).await;
        let n = a.agent.tick();
        a.agent.store.write_messages(LEAD, vec![json!({"id":format!("idl_{n}"),"type":"idle","time":{"created":n},"outcome":"failed"})]).await.unwrap();
        a.agent.end(LEAD);
        a.wait_saved(&r, |chat| chat.grant.is_none()).await;
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        assert!(a.messages.try_recv().is_err());
        // Nobody writes again: Kuvo asks it once more by itself.
        later(&a, 2).await;
        assert!(a.take(LEAD).await["text"].as_str().unwrap().contains("Don’t announce it."));
        a.part(json!({"part":"1.2","choice":"drop"})).await;
        a.complete(LEAD).await;
        a.told().await;
    })
    .await
    .unwrap()
}

// Nothing seems wrong with where it goes, and still it never begins.
#[tokio::test]
async fn a_part_its_conversation_never_takes_goes_back_to_the_leader() {
    // (Its half hour really passes on the test's clock.)
    timeout(3 * LONG, async {
        let mut a = Machine::single().await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":UNUSED}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":UNUSED}), "Review")]).await;
        a.take(BUILD).await;
        *a.agent.unable.lock().unwrap() = Some(UNUSED.into());
        let since = tokio::time::Instant::now();
        a.complete(BUILD).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        a.until_plan(&r).await;
        assert!(since.elapsed() >= Duration::from_secs(30 * 60));
        assert!(a.looks_after().await.contains("Unused couldn’t be given it for half an hour"));
        a.part(json!({"part":"1.2","choice":"give","to":{"session":BUILD}})).await;
        a.take(BUILD).await;
        a.complete(LEAD).await;
        assert_eq!(a.rows(&r).await[1].1, "Given to Builder, Unused couldn’t take it");
        a.complete(BUILD).await;
        a.told().await;
    })
    .await
    .unwrap()
}

const PRIVATE: &str = "By the way, my sister’s number is 5550199.";
impl Machine {
    /// You write to it while it works, and it reads that in the same turn.
    async fn steer(&self, session: &str) {
        let n = self.agent.tick();
        self.agent.store.write_messages(session, vec![
            json!({"type":"user","id":format!("msg_{n}"),"text":PRIVATE,"delivery":"steer","time":{"created":n},"metadata":{"kuvo":{"person":true}}}),
            json!({"type":"assistant","id":format!("msg_reply{n}"),"time":{"created":n},"content":[{"type":"text","text":"Noted: 5550199."}]}),
        ]).await.unwrap();
    }
    /// Its turn doesn't end by itself. No `reason`: you stopped it.
    async fn cut(&self, session: &str, reason: Option<&str>) {
        let n = self.agent.tick();
        let mut end = json!({"id":format!("idl_{n}"),"type":"idle","time":{"created":n},"outcome":"interrupted"});
        if let Some(reason) = reason {
            end["reason"] = reason.into();
        }
        self.agent.store.write_messages(session, vec![end]).await.unwrap();
        self.agent.end(session);
    }
    /// What the chat says once it rests, and that nobody has a turn by then.
    async fn stands(&mut self, r: &GroupChatRef) -> String {
        self.wait_saved(r, |chat| chat.state == GroupChatState::Resting).await;
        assert!(self.messages.try_recv().is_err());
        self.detail_told(r).await["rest"]["words"].as_str().unwrap_or_default().to_owned()
    }
    /// How often `session` was given a turn by a group chat.
    async fn turns_of(&self, session: &str) -> usize {
        self.agent.recent(session, 100).await.unwrap().iter().filter(|row| row["metadata"]["kuvo"]["groupChatGrant"].is_object()).count()
    }
}
const ENDED: &str = "Ivy ended its turn without asking anyone. A message takes it up again.";
const STOPPED: &str = "Ivy’s turn was stopped before it asked anyone. A message takes it up again.";

// Each of the leader's turns also gets a message of yours, before it does what the chat asks.
#[tokio::test]
async fn a_message_into_the_leaders_turn_doesnt_end_the_discussion() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open("Which release?", json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        a.steer(LEAD).await;
        a.call(LEAD, "group_chat_plan", json!({"points":[{"id":"p","question":"What changes the decision?","sources":[{"id":"a","role":"implementation"}]}]})).await;
        a.complete(LEAD).await;
        a.take(LEAD).await;
        a.steer(LEAD).await;
        a.call(LEAD, "group_chat_floor", json!({"point":"p","question":"What did you find?","member":{"session":BUILD},"needs":[need("a")]})).await;
        a.complete(LEAD).await;
        a.say(BUILD, "The feed is ready.").await;
        a.take(LEAD).await;
        a.steer(LEAD).await;
        a.finish_now(json!({"summary":"This one.","decided":[{"point":"p","text":"This one.","why":"The feed is ready.","cites":{}}],"open":[]})).await;
        a.complete(LEAD).await;
        let chat = a.delivered(&r).await;
        assert_eq!((chat.state, chat.result().unwrap().end), (GroupChatState::Resting, EndKind::Decided));
        assert_eq!((a.turns_of(LEAD).await, a.turns_of(BUILD).await), (3, 1));
        assert!(!json!(chat).to_string().contains("5550199"), "what you told the leader alone isn't in the chat");
    })
    .await
    .unwrap()
}

// A member here and one on another computer.
#[tokio::test]
async fn a_message_into_a_members_turn_doesnt_lose_its_answer() {
    timeout(LIMIT, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Which release?", json!([{"session":BUILD},{"session":NEON}])).await;
        a.plan(sources()).await;
        a.joined(&r).await;
        a.ask(json!({"session":BUILD}), need("a")).await;
        a.take(BUILD).await;
        a.steer(BUILD).await;
        a.call(BUILD, "group_chat_say", json!({"text":"The feed is ready."})).await;
        a.complete(BUILD).await;
        a.ask(json!({"session":NEON}), need("b")).await;
        b.take(NEON).await;
        b.steer(NEON).await;
        b.call(NEON, "group_chat_say", json!({"text":"It holds."})).await;
        b.complete(NEON).await;
        a.finish("This one.").await;
        let chat = a.delivered(&r).await;
        let said: Vec<_> = chat.messages.iter().filter(|m| m.kind == MessageKind::Speech).map(|m| m.text.as_str()).collect();
        assert_eq!(said, ["The feed is ready.", "It holds."]);
        assert!(chat.messages.iter().all(|m| m.kind != MessageKind::Notice), "{:?}", chat.messages);
        assert!(!json!(chat).to_string().contains("5550199"));
        relay.abort();
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_message_into_the_turn_of_a_part_doesnt_cancel_it() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":UNUSED}])).await;
        a.take(LEAD).await;
        a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],"go":true,
            "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":UNUSED},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
        a.take(BUILD).await;
        a.steer(BUILD).await;
        a.complete(BUILD).await;
        a.take(UNUSED).await;
        a.complete(UNUSED).await;
        a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
    })
    .await
    .unwrap()
}

/// A restart isn't you stopping it: the part goes on, and the one that waits for it still comes.
#[tokio::test]
async fn a_part_cut_off_halfway_goes_on_and_one_you_stop_doesnt() {
    for reason in [Some("restart"), Some("agent-exit"), Some("superseded"), None] {
        timeout(LIMIT, async {
            let mut a = Machine::single().await;
            let (text, marks) = yours();
            let r = a.asks_for(&text, marks, json!([{"session":BUILD},{"session":UNUSED}])).await;
            a.take(LEAD).await;
            a.finish_now(json!({"summary":"Build then review","decided":[],"open":[],"go":true,
                "assignments":[{"member":{"session":BUILD},"task":"Build"},{"member":{"session":UNUSED},"task":"Review","depends_on":[{"session":BUILD}]}]})).await;
            a.take(BUILD).await;
            a.cut(BUILD, reason).await;
            if reason.is_none() {
                a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Cancelled).await;
                return;
            }
            let again = a.take(BUILD).await;
            assert!(again["text"].as_str().unwrap().contains("was cut off"), "{again}");
            assert_eq!(again["metadata"]["kuvo"]["groupChatTask"], a.saved(&r).results[0].tasks[0].id);
            assert_eq!(a.saved(&r).tasks().next().unwrap().status, TaskStatus::Started);
            a.complete(BUILD).await;
            a.take(UNUSED).await;
            a.complete(UNUSED).await;
            a.wait_saved(&r, |chat| chat.tasks().all(|t| t.status == TaskStatus::Completed)).await;
        })
        .await
        .unwrap_or_else(|_| panic!("timed out while testing part interrupted with {reason:?}"));
    }
}

/// One that is cut off each time doesn't go on for ever.
#[tokio::test]
async fn a_part_that_is_always_cut_off_ends_as_not_finished() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let (text, marks) = yours();
        let r = a.asks_for(&text, marks, json!([{"session":BUILD}])).await;
        a.take(LEAD).await;
        a.finish_now(json!({"summary":"Build","decided":[],"open":[],"go":true,"assignments":[{"member":{"session":BUILD},"task":"Build"}]})).await;
        for _ in 0..6 {
            a.take(BUILD).await;
            a.cut(BUILD, Some("restart")).await;
        }
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Failed).await;
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_leader_that_ends_without_a_decision_gets_one_more_turn_and_then_the_chat_says_so() {
    timeout(LIMIT, async {
        // It makes something of the second one.
        let mut a = Machine::single().await;
        let r = a.open("Which release?", json!([{"session":BUILD},{"bot":"bot_expert"}])).await;
        a.plan(sources()).await;
        a.take(LEAD).await;
        a.complete(LEAD).await;
        a.ask(json!({"session":BUILD}), need("a")).await;
        a.say(BUILD, "The feed is ready.").await;
        a.finish("This one.").await;
        assert_eq!(a.delivered(&r).await.result().unwrap().end, EndKind::Decided);

        // It makes nothing of either. You take it up again, or another bot does.
        for you in [true, false] {
            let r = a.open("And the next?", json!([{"session":BUILD},{"bot":"bot_expert"}])).await;
            a.plan(sources()).await;
            for _ in 0..2 {
                a.take(LEAD).await;
                a.steer(LEAD).await;
                a.complete(LEAD).await;
            }
            assert_eq!(a.stands(&r).await, ENDED);
            let by = if you {
                a.send(&r, "Go on.", json!([])).await;
                LEAD
            } else {
                let body = json!({"groupChat":r,"operation":"lead","leader":"bot_expert"});
                request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/lead", r.id), Some(body), 200).await;
                EXPERT
            };
            a.take(by).await;
            a.call(by, "group_chat_floor", json!({"point":"p","question":"What did you find?","member":{"session":BUILD},"needs":[need("a")]})).await;
            a.complete(by).await;
            a.say(BUILD, "The feed is ready.").await;
            a.take(by).await;
            a.call(by, "group_chat_finish", json!({"summary":"That one.","decided":[],"open":[]})).await;
            a.complete(by).await;
            assert!(a.delivered(&r).await.result().is_some());
        }
    })
    .await
    .unwrap()
}

// Send Now and a restart cut a turn off, and what was asked of it is still due. Your Stop is one.
#[tokio::test]
async fn a_turn_cut_off_is_given_again_and_one_you_stopped_isnt() {
    timeout(LIMIT, async {
        let mut a = Machine::single().await;
        let r = a.open("Which release?", json!([{"session":BUILD}])).await;
        a.plan(sources()).await;
        a.take(LEAD).await;
        a.cut(LEAD, Some("superseded")).await;
        a.ask(json!({"session":BUILD}), need("a")).await;
        // Its member can be asked the same again, and answers once.
        a.take(BUILD).await;
        a.cut(BUILD, Some("superseded")).await;
        a.ask(json!({"session":BUILD}), need("a")).await;
        a.say(BUILD, "The feed is ready.").await;
        a.take(LEAD).await;
        a.cut(LEAD, None).await;
        assert_eq!(a.stands(&r).await, STOPPED);
        a.send(&r, "Go on.", json!([])).await;
        a.finish("This one.").await;
        assert_eq!(a.delivered(&r).await.result().unwrap().end, EndKind::Decided);
    })
    .await
    .unwrap()
}

// Kuvo stops just as the leader asks someone: before the chat has it, or right after.
#[test]
fn a_restart_while_the_leader_asks_someone_asks_them_once() {
    for asked in [false, true] {
        let (home, r) = run_cold(async {
            let mut a = Machine::single().await;
            let r = a.open("Which release?", json!([{"session":BUILD}])).await;
            a.plan(sources()).await;
            a.take(LEAD).await;
            let ask = json!({"point":"p","question":"What did you find?","member":{"session":BUILD},"needs":[need("a")]});
            a.step(LEAD, "group_chat_floor", &ask).await;
            if asked {
                a.runs(LEAD, "group_chat_floor", &ask).await;
            }
            (a.home, r)
        });
        run_cold(async {
            let mut a = Machine::boot(home, true, false).await.0;
            a.cut(LEAD, Some("restart")).await;
            if !asked {
                a.ask(json!({"session":BUILD}), need("a")).await;
            }
            // (It came before the restart or after it, and either way there's one.)
            let turn = a.saved(&r).grant.unwrap().key.prompt;
            let mut changes = a.agent.message_changes().unwrap();
            while !a.agent.store.has_message(BUILD, &turn).await.unwrap() {
                changes.changed().await.unwrap();
            }
            a.agent.start(BUILD);
            a.call(BUILD, "group_chat_say", json!({"text":"The feed is ready."})).await;
            a.complete(BUILD).await;
            while timeout(LIMIT, a.messages.recv()).await.unwrap().unwrap().0 != LEAD {}
            a.agent.start(LEAD);
            a.finish_now(json!({"summary":"This one.","decided":[],"open":[]})).await;
            assert_eq!((a.turns_of(BUILD).await, a.turns_of(LEAD).await), (1, if asked { 3 } else { 4 }));
            let chat = a.saved(&r);
            assert_eq!(chat.messages.iter().filter(|m| m.kind == MessageKind::Question).count(), 1);
        });
    }
}

// From its own conversation, the leader goes on where the chat stood still.
#[tokio::test]
async fn a_plan_from_the_leaders_own_turn_goes_on_with_what_was_answered() {
    for named in [false, true] {
        timeout(LIMIT, async {
            let mut a = Machine::single().await;
            let r = a.open("Which release?", json!([{"session":BUILD},{"session":UNUSED}])).await;
            a.plan(json!([{"id":"a","role":"implementation","member":{"session":BUILD}},{"id":"b","role":"review","member":{"session":UNUSED}}])).await;
            a.ask(json!({"session":BUILD}), need("a")).await;
            a.say(BUILD, "The feed is ready.").await;
            for _ in 0..2 {
                a.take(LEAD).await;
                a.complete(LEAD).await;
            }
            assert_eq!(a.stands(&r).await, ENDED);
            a.write_to(LEAD, "Why does it stand still? Go on.").await;
            // (Named again in other words, and its members by another name.)
            let points = if named {
                json!([{"id":"p","question":"What decides it?","sources":[{"id":"builder","role":"Builder","member":{"session":BUILD}},{"id":"b","role":"review","member":{"session":UNUSED}}]}])
            } else {
                json!([])
            };
            a.call(LEAD, "group_chat_plan", json!({"group_chat":r,"points":points})).await;
            a.complete(LEAD).await;
            let point = a.saved(&r).agenda.remove(0);
            assert!(point.needs.iter().any(|o| o.need.source == "a" && o.settled.is_some()));
            a.ask(json!({"session":UNUSED}), need("b")).await;
            a.say(UNUSED, "It holds.").await;
            a.finish("This one.").await;
            assert_eq!(a.turns_of(BUILD).await, 1);
            let chat = a.delivered(&r).await;
            assert!(chat.result().unwrap().open.is_empty(), "{:?}", chat.result());
        })
        .await
        .unwrap_or_else(|_| panic!("timed out while testing leader replanned with named sources = {named}"));
    }
}

/// Neon began its part on Atlas, Builder waits for it, and Atlas went away.
async fn begun_and_away() -> (Machine, Machine, watch::Sender<bool>, tokio::task::JoinHandle<()>, GroupChatRef) {
    let link = watch::channel(true).0;
    let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
    let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
    a.hands_out(&r, &[(json!({"session":NEON}), "Fix it"), (json!({"session":BUILD}), "Write it up")]).await;
    b.take(NEON).await;
    a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Started).await;
    link.send_replace(false);
    off(&a).await;
    (a, b, link, relay, r)
}

/// The mail about a part that was taken back, or may have been: who sent it, and its bytes.
fn off_mail(m: &Machine) -> Vec<(String, usize)> {
    let mut sent: Vec<_> = Store::new(m.home.path()).journals().unwrap().into_iter()
        .filter(|j| j.direction == Direction::Outgoing)
        .filter_map(|j| {
            let kind = match &j.mail.body { MailKind::CallOff { .. } => "off", MailKind::StillMine { .. } => "mine", _ => return None };
            Some((kind.to_owned(), serde_json::to_vec(&j.mail).unwrap().len()))
        })
        .collect();
    sent.sort();
    sent
}

impl Machine {
    /// What the conversation says last, in whatever kind of row.
    async fn says(&self, session: &str, words: &str) -> bool {
        json!(self.agent.recent(session, 30).await.unwrap()).to_string().contains(words)
    }
    async fn seat(&self, r: &GroupChatRef, name: &str) -> String {
        let chat = self.detail_told(r).await;
        let row = chat["members"].as_array().unwrap().iter().find(|m| m["person"]["name"] == name).unwrap().clone();
        row["words"].as_str().unwrap_or_default().to_owned()
    }
    async fn status(&self, r: &GroupChatRef, part: usize) -> TaskStatus {
        self.saved(r).tasks().nth(part).unwrap().status
    }
}

/// Lab never comes back: the leader hears once, with all it needs, and gives the part on.
#[tokio::test]
async fn a_part_that_began_on_a_computer_that_stays_away_is_told_once_and_can_be_given_on() {
    timeout(LONG, async {
        let (mut a, mut b, link, relay, r) = begun_and_away().await;
        assert!(a.seat(&r, "Neon").await.starts_with("Atlas has been offline since "), "{}", a.seat(&r, "Neon").await);
        later(&a, 20).await;
        assert!(a.messages.try_recv().is_err());
        later(&a, 11).await;
        let said = a.looks_after().await;
        for words in ["Part 1.1, Neon’s, had begun", "Atlas has been away since", "Waiting for it: 1.2 (Builder)", "The task: Fix it", "may still be working"] {
            assert!(said.contains(words), "{words}: {said}");
        }
        // Nothing is sent to one that's away until something is called off, and it's told once.
        assert!(off_mail(&a).is_empty());
        a.part(json!({"part":"1.1","choice":"wait"})).await;
        a.complete(LEAD).await;
        later(&a, 600).await;
        assert!(a.messages.try_recv().is_err());
        assert_eq!(a.status(&r, 0).await, TaskStatus::Started);

        // Later the leader does it itself. Atlas only lost its network, and Neon is still at it.
        a.write_to(LEAD, "Go on without Neon.").await;
        a.part(json!({"group_chat":r,"part":"1.1","choice":"give","to":{"bot":"bot_ivy"}})).await;
        a.complete(LEAD).await;
        assert!(a.take(LEAD).await["text"].as_str().unwrap().contains("Fix it"));
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Started).await;
        b.comes_back(&link, &a).await;
        while !b.says(NEON, "called this part off").await {
            later(&a, 1).await;
        }
        assert!(!b.agent.running.borrow().contains(NEON), "it stopped");
        a.complete(LEAD).await;
        a.take(BUILD).await;
        a.complete(BUILD).await;
        a.told().await;
        later(&a, 5).await;
        assert!(a.messages.try_recv().is_err() && b.messages.try_recv().is_err(), "nothing twice");
        assert!(a.saved(&r).tasks().all(|t| t.status == TaskStatus::Completed));
        let sent = off_mail(&a);
        assert!(sent.len() == 1 && sent[0].1 < 400, "{sent:?}");
        assert!(off_mail(&b).is_empty());
        relay.abort();
    })
    .await
    .unwrap()
}

/// It comes back before anyone decided: it goes on, and the next time it's away is news again.
#[tokio::test]
async fn a_part_whose_computer_is_back_goes_on_and_a_second_absence_is_told_again() {
    timeout(LONG, async {
        let (mut a, b, link, relay, r) = begun_and_away().await;
        later(&a, 33).await;
        a.looks_after().await;
        b.comes_back(&link, &a).await;
        while a.saved(&r).tasks().next().unwrap().stuck.is_some() {
            later(&a, 1).await;
        }
        let no = a.refused(LEAD, "group_chat_part", json!({"part":"1.1","choice":"drop"})).await;
        assert!(no.contains("stays where it is"), "{no}");
        a.complete(LEAD).await;
        link.send_replace(false);
        off(&a).await;
        later(&a, 33).await;
        a.looks_after().await;
        a.part(json!({"part":"1.1","choice":"wait"})).await;
        a.complete(LEAD).await;
        b.comes_back(&link, &a).await;
        while a.saved(&r).tasks().next().unwrap().stuck.is_some() {
            later(&a, 1).await;
        }
        b.complete(NEON).await;
        a.take_later(BUILD).await;
        a.complete(BUILD).await;
        a.told().await;
        assert!(off_mail(&a).is_empty() && off_mail(&b).is_empty(), "nobody called anything off or had to ask");
        relay.abort();
    })
    .await
    .unwrap()
}

/// Atlas itself was off. Back after long, it asks before its part goes on: `off` says what the
/// leader or the person did meanwhile.
#[test]
fn a_part_cut_off_long_ago_goes_on_only_where_it_is_still_that_computers() {
    for off in ["nothing", "given", "dropped", "stopped", "deleted"] {
        let (one, two, r) = run_cold_within(LONG, async {
            let (mut a, b, _link, relay, r) = begun_and_away().await;
            later(&a, 33).await;
            a.looks_after().await;
            match off {
                "given" => a.part(json!({"part":"1.1","choice":"give","to":{"bot":"bot_ivy"}})).await,
                "dropped" => a.part(json!({"part":"1.1","choice":"drop"})).await,
                "stopped" | "deleted" => {
                    let (route, body) = if off == "stopped" { ("stop", json!({"groupChat":r,"operation":"end"})) } else { ("delete", json!({"groupChat":r,"operation":"end"})) };
                    request(a.group_chats.clone(), a.here(), &format!("kuvo/group_chats/{}/{route}", r.id), Some(body), 200).await;
                }
                _ => a.part(json!({"part":"1.1","choice":"wait"})).await,
            }
            relay.abort();
            (a.home, b.home, r)
        });
        run_cold_within(LONG, async {
            // Its turn is closed as Kuvo starts again there.
            let at = kuvo_store::now_ms_u64();
            let end = json!({"id":"idl_off","type":"idle","time":{"created":at},"outcome":"interrupted","reason":"restart"});
            SessionStore::new(two.path().join("agents/sessions")).write_messages(NEON, vec![end]).await.unwrap();
            // Studio, the leader's, is off as Atlas comes back.
            let (mut b, two) = Machine::boot_later(two, false, 40).await;
            let relay = alone_as(two, ATLAS);
            while !b.says(NEON, "Waiting for Studio").await {
                soon().await;
            }
            assert!(b.messages.try_recv().is_err(), "{off}: it waits for a word");
            relay.abort();
            let two = b.home;
            let (a, one) = Machine::boot(one, true, true).await;
            let (mut b, two) = Machine::boot_later(two, false, 41).await;
            let relay = forward(one.unwrap(), two);
            if off == "nothing" {
                b.take_later(NEON).await;
                assert!(b.says(NEON, "was cut off").await);
                assert!(!b.says(NEON, "called this part off").await);
                b.complete(NEON).await;
                a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
            } else {
                while !b.says(NEON, "called this part off").await {
                        soon().await;
                }
                later(&b, 5).await;
                assert!(b.messages.try_recv().is_err(), "{off}: it never goes on");
            }
            let asked = off_mail(&b);
            assert!(asked.len() <= 1 && asked.iter().all(|(kind, bytes)| kind == "mine" && *bytes < 400), "{asked:?}");
            relay.abort();
            if off != "nothing" {
                // It holds after one more restart, a short one.
                let (mut b, two) = Machine::boot_later(b.home, false, 48).await;
                let relay = alone_as(two, ATLAS);
                later(&b, 5).await;
                assert!(b.messages.try_recv().is_err(), "{off}: it still doesn't go on");
                relay.abort();
            }
        });
    }
}

/// Only the leader's computer calls a part off, and only the one that has it may ask about it.
#[tokio::test]
async fn a_word_about_a_part_from_anyone_else_changes_nothing() {
    timeout(LONG, async {
        let (mut a, mut b, relay) = machines().await;
        let r = a.open("Plan the handoff", json!([{"session":BUILD},{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":BUILD}), "Build"), (json!({"session":NEON}), "Review")]).await;
        a.take(BUILD).await;
        let first = a.saved(&r).tasks().next().unwrap().id.clone();
        let mail = |delivery: &str, body: MailKind| GroupChatMail { kuvo: 1, delivery: delivery.into(), body };
        let answer = |m: &Machine, id: &str| Store::new(m.home.path()).journals().unwrap().into_iter()
            .find(|j| j.direction == Direction::Outgoing && j.mail.delivery == format!("reply_{id}")).map(|j| matches!(j.mail.body, MailKind::Ack { .. }));
        // Builder's part is Studio's own: Atlas neither takes it back nor asks for it.
        a.group_chats.receive(b.here(), mail("x1", MailKind::CallOff { group_chat: r.clone(), task: first.clone() })).await.unwrap();
        a.group_chats.receive(b.here(), mail("x2", MailKind::StillMine { group_chat: r.clone(), task: first, cut: 1 })).await.unwrap();
        assert_eq!((answer(&a, "x1"), answer(&a, "x2")), (Some(false), Some(false)));
        assert!(a.agent.running.borrow().contains(BUILD));
        a.complete(BUILD).await;
        b.take(NEON).await;
        let second = a.saved(&r).tasks().nth(1).unwrap().id.clone();
        a.wait_saved(&r, |chat| chat.tasks().nth(1).unwrap().status == TaskStatus::Started).await;
        // One that Atlas never got.
        b.group_chats.receive(a.here(), mail("x3", MailKind::CallOff { group_chat: r.clone(), task: format!("{second}9") })).await.unwrap();
        assert_eq!(answer(&b, "x3"), Some(false));
        assert!(b.agent.running.borrow().contains(NEON));
        // The same one twice stops it once.
        for _ in 0..2 {
            b.group_chats.receive(a.here(), mail("x4", MailKind::CallOff { group_chat: r.clone(), task: second.clone() })).await.unwrap();
        }
        assert_eq!(answer(&b, "x4"), Some(true));
        let stops = b.agent.recent(NEON, 30).await.unwrap().iter().filter(|row| row["reason"] == "stopped").count();
        assert_eq!(stops, 1);
        relay.abort();
    })
    .await
    .unwrap()
}

/// What the person asked of that conversation in the same turn isn't stopped with the part.
#[tokio::test]
async fn a_turn_that_is_also_yours_goes_on_when_its_part_is_called_off() {
    timeout(LONG, async {
        let (mut a, mut b, link, relay, r) = begun_and_away().await;
        b.steer(NEON).await;
        a.clock.fetch_add(33 * 60_000, Ordering::SeqCst);
        a.until_plan(&r).await;
        a.looks_after().await;
        a.part(json!({"part":"1.1","choice":"drop"})).await;
        a.complete(LEAD).await;
        a.told().await;
        b.comes_back(&link, &a).await;
        let (id, _) = advance_until(b.messages.recv()).await.unwrap();
        assert_eq!(id, NEON);
        assert!(b.says(NEON, "The leader called off the part").await);
        assert!(b.agent.recent(NEON, 30).await.unwrap().iter().all(|row| row["reason"] != "stopped"));
        relay.abort();
    })
    .await
    .unwrap()
}

/// One that can't be told to stop keeps its part, or the leader drops it and hears that it may
/// still be done there.
#[tokio::test]
async fn an_older_computer_keeps_the_part_it_began() {
    timeout(LONG, async {
        let link = watch::channel(true).0;
        let (mut a, one) = Machine::boot(tempfile::tempdir().unwrap(), true, true).await;
        let (mut b, two) = Machine::boot_as(tempfile::tempdir().unwrap(), false, true, NEWEST - 1).await;
        let relay = forward_while(one.unwrap(), two.unwrap(), link.subscribe());
        tokio::join!(a.ready(), b.ready());
        let r = a.open("Plan the handoff", json!([{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":NEON}), "Fix it")]).await;
        b.take(NEON).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Started).await;
        link.send_replace(false);
        off(&a).await;
        later(&a, 33).await;
        a.looks_after().await;
        let no = a.refused(LEAD, "group_chat_part", json!({"part":"1.1","choice":"give","to":{"bot":"bot_ivy"}})).await;
        assert!(no.contains("older Kuvo"), "{no}");
        a.part(json!({"part":"1.1","choice":"drop"})).await;
        a.complete(LEAD).await;
        assert!(a.told().await.contains("may still be done there"));
        b.comes_back(&link, &a).await;
        later(&a, 5).await;
        assert!(b.agent.running.borrow().contains(NEON) && off_mail(&a).is_empty());
        relay.abort();
    })
    .await
    .unwrap()
}

/// Its message still waited behind other work there as Atlas went off: it asks before it begins, as
/// one that was cut off does.
#[test]
fn a_part_that_waited_while_its_computer_was_off_asks_before_it_begins() {
    for given in [false, true] {
        let (one, two, r) = run_cold_within(LONG, waited_and_away(given));
        run_cold_within(LONG, async {
            // Studio, the leader's, is off as Atlas comes back.
            let (mut b, two) = Machine::boot_later(two, false, 40).await;
            let relay = alone_as(two, ATLAS);
            while !b.says(NEON, "Waiting for Studio").await {
                soon().await;
                assert!(b.messages.try_recv().is_err(), "it began without a word");
            }
            assert_eq!(b.agent.waits(NEON), 1);
            relay.abort();
            // A short restart meanwhile doesn't answer that.
            let (mut b, two) = Machine::boot_later(b.home, false, 41).await;
            let relay = alone_as(two, ATLAS);
            later(&b, 1).await;
            assert!(b.messages.try_recv().is_err(), "it still waits");
            relay.abort();
            let two = b.home;
            let (a, one) = Machine::boot(one, true, true).await;
            let (mut b, two) = Machine::boot_later(two, false, 42).await;
            let relay = forward(one.unwrap(), two);
            if given {
                while !b.says(NEON, "called this part off").await {
                    soon().await;
                }
                later(&b, 5).await;
                assert!(b.messages.try_recv().is_err(), "it never begins");
                assert!(!b.says(NEON, "Do no more of it").await, "its agent never read of it");
                assert_eq!(b.agent.waits(NEON), 0);
            } else {
                b.take_later(NEON).await;
                b.complete(NEON).await;
                a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
            }
            let asked = off_mail(&b);
            assert!(asked.len() == 1 && asked[0].1 < 400, "asked once: {asked:?}");
            relay.abort();
        });
    }
}

/// After a short restart nobody can have been given it: it begins with no word, wherever its
/// leader's computer is.
#[test]
fn a_part_that_waited_through_a_short_restart_begins_at_once() {
    let (_one, two, _r) = run_cold_within(LONG, waited_and_away(false));
    run_cold_within(LONG, async {
        let (mut b, two) = Machine::boot_later(two, false, 5).await;
        let relay = alone_as(two, ATLAS);
        b.take(NEON).await;
        assert!(off_mail(&b).is_empty());
        relay.abort();
    });
}

/// Atlas was offline before it went off too, and all of that counts.
#[test]
fn a_part_asks_where_its_computer_was_offline_before_its_restart() {
    let (_one, two, _r) = run_cold_within(LONG, waited_and_away(false));
    let kept = two.path().join("run/group-chats-away.json");
    std::fs::write(&kept, json!({"since":kuvo_store::now_ms_u64() - 28 * 60_000}).to_string()).unwrap();
    run_cold_within(LONG, async {
        let (mut b, two) = Machine::boot_later(two, false, 5).await;
        let relay = alone_as(two, ATLAS);
        while !b.says(NEON, "Waiting for Studio").await {
            soon().await;
            assert!(b.messages.try_recv().is_err(), "it began without a word");
        }
        // Back online, that's noted.
        while serde_json::from_slice::<Value>(&std::fs::read(&kept).unwrap()).unwrap()["online"] != true {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        relay.abort();
    });
}

/// Neon's part waits behind a turn of its own as Atlas goes off. The leader hears, and waits or
/// gives it on.
async fn waited_and_away(given: bool) -> (tempfile::TempDir, tempfile::TempDir, GroupChatRef) {
    let link = watch::channel(true).0;
    let (mut a, mut b, relay) = machines_on(link.subscribe()).await;
    b.agent.queues.store(true, Ordering::SeqCst);
    b.agent.start(NEON);
    let r = a.open("Plan the handoff", json!([{"session":NEON}])).await;
    a.hands_out(&r, &[(json!({"session":NEON}), "Fix it")]).await;
    a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Started).await;
    assert_eq!(b.agent.waits(NEON), 1);
    assert!(b.messages.try_recv().is_err());
    link.send_replace(false);
    off(&a).await;
    later(&a, 33).await;
    a.looks_after().await;
    a.part(if given { json!({"part":"1.1","choice":"give","to":{"bot":"bot_ivy"}}) } else { json!({"part":"1.1","choice":"wait"}) }).await;
    relay.abort();
    (a.home, b.home, r)
}

/// Atlas has the part and asks about it while its word that it began is still on its way: that says
/// that it began. Its leader can't take it for one that nobody has.
#[tokio::test]
async fn a_part_asked_about_before_its_start_was_heard_of_has_begun() {
    timeout(LONG, async {
        let (mut a, mut b, relay) = machines().await;
        *b.agent.unable.lock().unwrap() = Some(NEON.into());
        let r = a.open("Plan the handoff", json!([{"session":NEON}])).await;
        a.hands_out(&r, &[(json!({"session":NEON}), "Fix it")]).await;
        let started = |m: &Machine| Store::new(m.home.path()).journals().unwrap().into_iter()
            .any(|j| j.direction == Direction::Incoming && matches!(j.mail.body, MailKind::StartTask { .. }));
        while !started(&b) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let task = a.saved(&r).tasks().next().unwrap().clone();
        assert_eq!(task.status, TaskStatus::Pending);
        let mail = GroupChatMail { kuvo: 1, delivery: "asks".into(), body: MailKind::StillMine { group_chat: r.clone(), task: task.id, cut: 1 } };
        a.group_chats.receive(b.here(), mail).await.unwrap();
        let said = Store::new(a.home.path()).journals().unwrap().into_iter()
            .find(|j| j.direction == Direction::Outgoing && j.mail.delivery == "reply_asks").map(|j| j.mail.body);
        assert!(matches!(said, Some(MailKind::Ack { .. })), "{said:?}");
        assert_eq!(a.status(&r, 0).await, TaskStatus::Started);
        // The late word changes nothing, and what comes of the part is heard.
        *b.agent.unable.lock().unwrap() = None;
        b.take_later(NEON).await;
        b.complete(NEON).await;
        a.wait_saved(&r, |chat| chat.tasks().next().unwrap().status == TaskStatus::Completed).await;
        a.told().await;
        later(&a, 5).await;
        assert!(a.messages.try_recv().is_err() && b.messages.try_recv().is_err(), "nothing twice");
        relay.abort();
    })
    .await
    .unwrap()
}
