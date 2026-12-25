//! A bot's work and what's asked before it (PROTOCOL.md, "Work"): where new projects go here
//! (`kuvo/work/settings`), this Mac kept awake while agents work, what bots just did to their
//! sessions (`kuvo/work/oversight`) and when each bot's work last changed (`kuvo/work/events`).

mod accounts;
pub mod agent_tools;
pub mod answers;
pub mod asks;
pub mod background_commands;
pub mod bot;
pub mod elsewhere;
mod own_changes;
pub use own_changes::{OwnUndo, unsettled};
pub mod placements;
pub mod policy;
pub mod projects;
mod read_rule;
pub mod records;
pub mod session_asks;
pub mod settings;
pub mod starts;
pub mod stalls;
pub mod unanswering;
pub mod watch;

use kuvo_os::timer_fires::{self, Timer};
use std::{collections::HashMap, path::PathBuf, time::Duration};

use http::StatusCode;
use kuvo_engine::LocalSessions;
use kuvo_peers::setup_lists::Reader;
use kuvo_protocol::routes::{
    get_kuvo_work as work_get, get_kuvo_work_asks as asks_get,
    get_kuvo_work_asks_events as asks_events, get_kuvo_work_events as changed_events,
    get_kuvo_work_oversight as oversight_get, get_kuvo_work_oversight_events as oversight_events,
    get_kuvo_work_settings as settings_get, get_kuvo_work_unanswering as unanswering_get,
    patch_kuvo_work_settings as settings_patch, post_kuvo_bots_id_stop_all as stop_all,
    post_kuvo_projects_new as project_new, post_kuvo_work_asks_id as ask_answer,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

pub use agent_tools::ReportPort;
pub use records::Records;
pub use settings::WorkSettings;
pub use unanswering::Unanswerings;

use crate::bots::here::BotHere;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Follow { Asks, Oversight, Changes }

/// An ask waiting on you that the bell tells of.
enum OpenAsk {
    Vault(kuvo_services::vault::VaultWaiting),
    Work(Value),
    /// What an agent proposes: no work depends on it, so its notice makes no sound.
    Offer(Value),
    GroupChat(crate::group_chats::OpenAsk),
}

impl OpenAsk {
    /// Its id, the conversation that asks, and when it asked.
    fn key(&self) -> (&str, &str, i64) {
        match self {
            Self::Vault(ask) => (&ask.id, &ask.session, ask.at.min(i64::MAX as u64) as i64),
            Self::Work(ask) | Self::Offer(ask) => (
                ask["id"].as_str().unwrap_or_default(),
                ask["session"].as_str().unwrap_or_default(),
                ask["at"].as_i64().unwrap_or_default(),
            ),
            Self::GroupChat(ask) => (&ask.id, ask.group_chat.id.as_str(), ask.at.min(i64::MAX as u64) as i64),
        }
    }
}

fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn refused((status, message): (u16, String)) -> Refusal {
    Refusal::new(
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
        message,
    )
}

/// This box's bots' work.
#[derive(Clone)]
pub struct Work {
    pub settings: WorkSettings,
    pub records: Records,
    pub unanswering: Unanswerings,
    /// Projects put on this computer from your others.
    pub placements: placements::Placements,
    home: PathBuf,
    messages: std::sync::Arc<kuvo_store::messages::Messages>,
    /// The tool calls being done now.
    in_hand: agent_tools::InHand,
    late_delivery: std::sync::Arc<tokio::sync::Mutex<()>>,
    bots: PathBuf,
    list: crate::bots::Bots,
    sessions: LocalSessions,
    peers: Reader,
    setup: std::sync::Arc<dyn crate::bots::setup::Setup>,
    /// Starters with lines added from outside the watcher, for it to send.
    wakes: tokio::sync::mpsc::UnboundedSender<String>,
    added: std::sync::Arc<std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>>,
    /// Calls to the computers this one's leads have sessions on, once the peers run.
    calls: std::sync::Arc<std::sync::OnceLock<kuvo_peers::remote_work::WorkHandle>>,
    group_chats: std::sync::Arc<std::sync::OnceLock<std::sync::Weak<dyn crate::group_chats::GroupChatService>>>,
    /// This computer's settings, for its agents' tools.
    agent_settings: std::sync::Arc<std::sync::OnceLock<kuvo_services::settings::AgentSettings>>,
    /// This computer's own routes, for what its agents' tools do as the app does.
    routes: std::sync::Arc<std::sync::OnceLock<kuvo_server::WeakDispatcher>>,
    /// The Work Queue's link for the sessions its tools start, once the queue runs.
    links: std::sync::Arc<std::sync::OnceLock<crate::queue::StartLink>>,
    /// What this box told you lately (`run/notices/told.json`).
    pub notices: crate::notices::Notices,
    limits: Option<kuvo_services::usage::limits::Service>,
    resets: Option<kuvo_services::usage::resets::Resets>,
    work_asks: session_asks::WorkAsks,
    group_chat_asks: crate::group_chats::OpenAsks,
    /// What agents propose for you to approve, and the skills they read and propose.
    proposing: Option<(kuvo_services::proposals::Proposals, std::sync::Arc<kuvo_services::marketplace::routes::MarketplaceService>)>,
    /// Whether its agents may suggest a bot.
    suggestions: Option<kuvo_services::usage::settings::Service>,
    names: kuvo_services::git::ProjectNames,
    /// Each conversation's failure last told you (`run/notices/failures.json`): the same failure
    /// again isn't news.
    failures: crate::notices::failures::Failures,
    /// Commands agents started with the `run_in_background` tool.
    background_commands: background_commands::BackgroundCommands,
    /// Watches running turns for stalls and tells whoever oversees them.
    stalls: stalls::Stalls,
}

impl Work {
    pub fn new(
        settings: WorkSettings,
        home: &std::path::Path,
        sessions: LocalSessions,
        peers: Reader,
        setup: std::sync::Arc<dyn crate::bots::setup::Setup>,
        bots: crate::bots::Bots,
    ) -> Self {
        let (wakes, added) = tokio::sync::mpsc::unbounded_channel();
        let notices = crate::notices::Notices::new(home);
        let stalls = stalls::Stalls::new(home, notices.clone(), bots.engine().clone());
        Self {
            wakes,
            added: std::sync::Arc::new(std::sync::Mutex::new(Some(added))),
            calls: std::sync::Arc::default(),
            group_chats: Default::default(),
            agent_settings: Default::default(),
            routes: Default::default(),
            links: std::sync::Arc::default(),
            notices,
            limits: None,
            resets: None,
            work_asks: session_asks::WorkAsks::new(home, settings.clone()),
            group_chat_asks: Default::default(),
            proposing: None,
            suggestions: None,
            names: kuvo_services::git::ProjectNames::default(),
            failures: crate::notices::failures::Failures::new(home),
            background_commands: background_commands::BackgroundCommands::new(home),
            stalls,
            placements: placements::Placements::new(home, settings.clone()),
            settings,
            records: Records::new(&home.join("run")),
            unanswering: Unanswerings::new(&home.join("run")),
            home: home.to_owned(),
            messages: kuvo_store::messages::Messages::of(home),
            in_hand: Default::default(),
            late_delivery: std::sync::Arc::default(),
            bots: bots.bots_folder().to_owned(),
            list: bots,
            sessions,
            peers,
            setup,
        }
    }

    /// The same notice history other parts of the box (the daily skill check) tell into.
    pub fn with_notices(mut self, notices: crate::notices::Notices) -> Self {
        self.stalls = self.stalls.clone().with_notices(notices.clone());
        self.notices = notices;
        self
    }

    pub fn with_limits(mut self, limits: kuvo_services::usage::limits::Service) -> Self {
        self.limits = Some(limits);
        self
    }

    /// The background work list `run_in_background` commands show in and are stopped through.
    pub fn with_background(self, background: kuvo_agents::background::Background) -> Self {
        self.background_commands.attach(background.clone());
        self.stalls.attach(background);
        self
    }

    /// The stall check, for its state and the tests that sample it at chosen times.
    pub fn stalls(&self) -> &stalls::Stalls {
        &self.stalls
    }

    /// Use another process source for the stall check (tests).
    pub fn with_process_probe(mut self, probe: std::sync::Arc<dyn stalls::ProcessProbe>) -> Self {
        self.stalls = self.stalls.clone().with_probe(probe);
        self
    }

    /// On start: running background commands were lost with the box that ran them; wake each
    /// conversation once that its command was interrupted by a restart.
    pub async fn recover_background_commands(&self) {
        let engine = self.list.engine().clone();
        self.background_commands.recover(&engine).await;
    }

    pub fn with_resets(mut self, resets: kuvo_services::usage::resets::Resets) -> Self {
        self.resets = Some(resets);
        self
    }

    pub fn with_proposals(
        mut self,
        proposals: kuvo_services::proposals::Proposals,
        skills: std::sync::Arc<kuvo_services::marketplace::routes::MarketplaceService>,
    ) -> Self {
        self.proposing = Some((proposals, skills));
        self
    }

    pub fn with_suggestions(mut self, settings: kuvo_services::usage::settings::Service) -> Self {
        self.suggestions = Some(settings);
        self
    }

    pub fn with_work_asks(mut self, asks: session_asks::WorkAsks) -> Self {
        self.work_asks = asks;
        self
    }

    pub fn with_group_chat_asks(mut self, asks: crate::group_chats::OpenAsks) -> Self {
        self.group_chat_asks = asks;
        self
    }

    pub(crate) fn group_chat_asks(&self) -> &crate::group_chats::OpenAsks {
        &self.group_chat_asks
    }

    /// Answers what its tools ask on the conversations' cards, for as long as what it gives is
    /// kept, and keeps those cards as the asks, the bots and the projects folder change.
    #[must_use]
    pub fn answer_work_asks(&self) -> std::sync::Arc<Self> {
        let work = std::sync::Arc::new(self.clone());
        self.work_asks.attach(&work);
        let (weak, reading) = (std::sync::Arc::downgrade(&work), self.clone());
        let cancel = tokio_util::sync::CancellationToken::new();
        let follow = self.followed(Follow::Asks, move || {
            reading.end_asks_over();
            json!(reading.asks())
        }, cancel);
        tokio::spawn(async move {
            let mut follow = std::pin::pin!(follow);
            while futures_util::StreamExt::next(&mut follow).await.is_some() {
                let Some(work) = weak.upgrade() else { return };
                work.work_asks.changed();
            }
        });
        work
    }

    /// Follows the coding agents' conversations for what they change here: which models can't
    /// answer, what's news, and what each conversation hears of the sessions it started (the work
    /// watcher).
    pub fn watch(&self) -> tokio::task::JoinHandle<()> {
        struct Stops(Vec<tokio::task::JoinHandle<()>>);
        impl Drop for Stops {
            fn drop(&mut self) {
                self.0.iter().for_each(tokio::task::JoinHandle::abort);
            }
        }
        self.background_commands.expect_wakes();
        let added = self.added.lock().expect("added").take();
        let mut watchers: Vec<_> = added.map(|added| watch::Watcher::new(self.clone()).start(added)).into_iter().collect();
        watchers.push(self.stalls.start());
        if let Some(link) = self.links.get().cloned()
            && let Some(events) = self.list.engine().agent_events()
        {
            let engine = self.list.engine().clone();
            let sessions = self.sessions.clone();
            watchers.push(tokio::spawn(follow_queue_turns(engine, sessions, link, events)));
        }
        let (work, events) = (self.clone(), self.list.engine().agent_events());
        tokio::spawn(async move {
            let _watchers = Stops(watchers);
            let Some(mut events) = events else {
                return std::future::pending().await;
            };
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    // (What it follows here is news as it happens and models held back, which the
                    // next event, or a hold's own end, settles: nothing to read again.)
                    Err(kuvo_engine::NotHeard::Missed) => continue,
                    Err(kuvo_engine::NotHeard::Closed) => return std::future::pending().await,
                };
                let engine = work.list.engine().bot_engine();
                let heard = kuvo_engine::EngineEvent {
                    kind: event.kind.to_owned(),
                    data: event.data,
                    location: Value::Null,
                };
                work.unanswering.follow(&heard, engine.as_ref()).await;
                if matches!(heard.kind.as_str(), "permission.replied" | "form.replied" | "form.cancelled")
                    && let (Some(session), Some(id)) = (heard.data["sessionID"].as_str(),
                        heard.data["requestID"].as_str().or(heard.data["id"].as_str()))
                {
                    let (session, id) = (session.to_owned(), id.to_owned());
                    work.notices.apart(move |notices| notices.retire_request(&session, &id)).await;
                }
                work.news(&heard.kind, heard.data, Value::Null);
            }
        })
    }

    /// Each Vault ask told once as it opens, as the agents' asks are: the bell keeps it only
    /// while it waits (the box's live requests), wherever it's answered.
    pub fn follow_vault_asks(
        &self,
        waiting: tokio::sync::watch::Receiver<
            std::sync::Arc<Vec<kuvo_services::vault::VaultWaiting>>,
        >,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.clone().tell_open_asks(waiting, |open| {
            open.iter().cloned().map(OpenAsk::Vault).collect()
        }))
    }

    /// What its tools ask you (a project, a limit reset), told as the Vault's asks are.
    pub fn follow_work_asks(&self) -> tokio::task::JoinHandle<()> {
        let asks = self.work_asks.clone();
        tokio::spawn(self.clone().tell_open_asks(asks.waiting(), move |_| {
            asks.open().into_iter().map(OpenAsk::Work).collect()
        }))
    }

    /// What its agents offer (a skill, a setting), told the same way, without a sound.
    pub fn follow_offers(&self) -> Option<tokio::task::JoinHandle<()>> {
        let (proposals, _) = self.proposing.clone()?;
        Some(tokio::spawn(self.clone().tell_open_asks(proposals.waiting(), move |_| {
            proposals.offers().into_iter().map(OpenAsk::Offer).collect()
        })))
    }

    /// What the group chats kept here ask you, told the same way.
    pub fn follow_group_chat_asks(&self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.clone().tell_open_asks(self.group_chat_asks.waiting(), |open| {
            open.values().flatten().cloned().map(OpenAsk::GroupChat).collect()
        }))
    }

    async fn tell_open_asks<T: Send + Sync>(
        self,
        mut waiting: tokio::sync::watch::Receiver<T>,
        read: impl Fn(&T) -> Vec<OpenAsk> + Send,
    ) {
        let work = self;
        let mut told = std::collections::BTreeMap::<String, String>::new();
        let (soon, seldom) = (std::time::Duration::from_secs(2), std::time::Duration::from_secs(5 * 60));
        let mut again = soon;
        loop {
            let open = read(&waiting.borrow_and_update());
            let over: Vec<_> = told.extract_if(.., |id, _| !open.iter().any(|ask| ask.key().0 == id)).collect();
            if !over.is_empty() {
                work.notices.apart(move |notices| over.iter().for_each(|(id, session)| notices.retire_request(session, id))).await;
            }
            for ask in &open {
                let (id, session, at) = ask.key();
                if told.contains_key(id) {
                    continue;
                }
                let engine = work.list.engine().work_engine();
                let news = crate::notices::news::News {
                    engine: &engine,
                    home: &work.home,
                    names: &work.names,
                };
                let notice = match ask {
                    OpenAsk::Vault(ask) => news.vault_notice(ask).await,
                    OpenAsk::Work(ask) => news.work_notice(ask, &work.work_asks.words(ask).0).await,
                    OpenAsk::Offer(ask) => match &work.proposing {
                        Some((proposals, _)) => match proposals.asks(ask["id"].as_str().unwrap_or_default()).await {
                            Some(asks) => news.work_notice(ask, &asks).await.map(crate::notices::Notice::without_sound),
                            None => None,
                        },
                        None => None,
                    },
                    OpenAsk::GroupChat(ask) => Some(crate::notices::news::group_chat_notice(ask)),
                };
                if let Some(notice) = notice
                    && matches!(work.notices.apart(move |notices| notices.keep_at(notice, false, at, |_| None)).await, Some(Some(Ok(_))))
                {
                    told.insert(id.to_owned(), session.to_owned());
                }
            }
            // At startup the restored request may precede the agent's session
            // directory. Retry only publication, not the ask or its time, and ever less often: some
            // have no notice at all.
            let untold = open.iter().any(|ask| !told.contains_key(ask.key().0));
            tokio::select! {
                changed = waiting.changed() => if changed.is_err() { return; } else { again = soon; },
                _ = tokio::time::sleep(again), if untold => again = (again * 2).min(seldom),
            }
        }
    }

    /// An event's news told, where it's news (`notices::news`), as it's looked up.
    fn news(&self, kind: &str, data: Value, location: Value) {
        // (A turn failing again as the last that was told failed, with none ended well since: a
        // limit tried again, say. Told once. Settled as it's heard, in the order things happened.)
        let session = data["sessionID"].as_str().unwrap_or_default().to_owned();
        let failure = match kind {
            "session.execution.failed" => {
                let words = data["error"]["message"].as_str().or(data["error"].as_str()).unwrap_or_default();
                let Some(failure) = self.failures.claim(&session, words) else { return };
                Some(failure)
            }
            "session.execution.succeeded" | "session.deleted" => {
                self.failures.over(&session);
                None
            }
            _ => None,
        };
        if !crate::notices::news::NEWS.contains(&kind) {
            return;
        }
        let (work, kind) = (self.clone(), kind.to_owned());
        tokio::spawn(async move {
            let engine = work.list.engine().work_engine();
            let news = crate::notices::news::News {
                engine: &engine,
                home: &work.home,
                names: &work.names,
            };
            let heard = news.notice_for(&kind, &data, &location).await;
            if let Some(failure) = failure {
                let told = match heard {
                    Some(heard) => work.notices.apart(|notices| notices.hear(heard)).await == Some(true),
                    None => false,
                };
                work.failures.told(&session, &failure, told);
            } else if let Some(heard) = heard {
                // (Past its limits, a bot's message keeps its dot.)
                work.notices.apart(|notices| notices.hear(heard)).await;
            } else if kind == "session.execution.succeeded"
                && let Some(id) = data["sessionID"].as_str()
            {
                work.read_if_nothing_for_you(&engine, id).await;
            }
        });
    }

    /// What each bot's work looks like now, to tell when it changed: what's at work under it,
    /// and its sessions as the session list has them.
    fn work_keys(&self) -> Vec<(String, String)> {
        let list = self.sessions.catalog();
        let view = self.peers.view();
        crate::wakes::folder::names(&self.bots)
            .into_iter()
            .filter_map(|id| BotHere::read(&self.bots, &id))
            .map(|bot| {
                let activity =
                    view.activity(Some(&bot.session), Some(&bot.id), false, self.peers.now());
                let work = list.work_by_bot(&bot.id);
                let seq = work
                    .iter()
                    .filter_map(|session| Some(list.row(session)?.seq()))
                    .max()
                    .unwrap_or(0);
                let key = json!([activity, list.is_listed(), work.len(), seq]).to_string();
                (bot.id, key)
            })
            .collect()
    }

    /// Watch only the files and live facts the selected page uses.
    fn followed<F>(
        &self,
        kind: Follow,
        mut read: F,
        cancel: tokio_util::sync::CancellationToken,
    ) -> impl futures_core::Stream<Item = std::io::Result<Value>> + Send + 'static
    where
        F: FnMut() -> Value + Send + 'static,
    {
        let mut asked = self.work_asks.waiting();
        let asks_due = self.clone();
        let mut sessions = self.sessions.clone();
        let mut peers = self.peers.clone();
        let mut bots = self.list.changes();
        let settings = self.settings.clone();
        let root = self.records.folder().to_owned();
        let hub = kuvo_os::watch::WatchHub::default();
        let mut files = kuvo_os::watch::FileSet::new(hub.clone());
        let mut bot_files = kuvo_os::watch::FileSet::new(hub);
        let mut chosen = kuvo_store::settings_store::changes(&self.home, &[kuvo_store::settings_store::WORK]);
        if kind != Follow::Oversight { bot_files.set_child_files(self.bots.clone(), ["bot.json", "session"]); }
        async_stream::try_stream! {
            let mut previous: Option<Value> = None;
            loop {
                let paths = match kind {
                    Follow::Asks => { let mut paths = settings.follow_paths(); paths.push(root.join("asks.json")); paths },
                    Follow::Oversight => vec![root.join("oversight.json")],
                    Follow::Changes => vec![root.join("changes.json")],
                };
                files.set_files(paths);
                let value = read();
                let now = kuvo_store::now_ms();
                let due = match kind {
                    Follow::Asks => asks_due.asks_due(),
                    Follow::Oversight => value["marks"].as_array().into_iter().flatten()
                        .filter_map(|mark| mark["at"].as_f64()).map(|at| (at.ceil() as i64).saturating_add(60_000)).min(),
                    Follow::Changes => {
                        let peer_now = peers.now();
                        peers.view().next_activity_change(peer_now).map(|at| now.saturating_add(at.saturating_sub(peer_now)))
                    }
                };
                if previous.as_ref() != Some(&value) {
                    previous = Some(value.clone());
                    yield value;
                }
                tokio::select! {
                    () = cancel.cancelled() => break,
                    _ = files.changed() => {},
                    _ = chosen.changed(), if kind == Follow::Asks => {},
                    _ = asked.changed(), if kind != Follow::Oversight => {},
                    _ = bot_files.changed(), if kind != Follow::Oversight => {},
                    changed = bots.changed(), if kind != Follow::Oversight => if changed.is_err() { break; },
                    changed = sessions.changed(), if kind == Follow::Changes => if !changed { break; },
                    changed = peers.changed(), if kind == Follow::Changes => if changed.is_err() { break; },
                    () = async { match due {
                        Some(at) => timer_fires::sleep(Timer::WorkFollow, Duration::from_millis(at.saturating_sub(kuvo_store::now_ms()).max(1) as u64)).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        }
    }

    /// The Work Queue's link for the sessions the agents' tools start (5.2's hook).
    pub fn attach_start_link(&self, link: crate::queue::StartLink) {
        let _ = self.links.set(link);
    }

    pub fn register(&self, routes: &mut Registry) {
        self.register_tools(routes);
        placements::routes::register(&self.placements, routes);
        self.list.engine().attach_project_places(std::sync::Arc::new(self.placements.clone()));
        self.placements.attach_engine(self.list.engine().clone());
        let stops = std::sync::Arc::new(watch::Stops(self.clone()));
        self.list.engine().attach_work_stops(stops);
        self.list.engine().attach_session_news(std::sync::Arc::new(watch::NewsElsewhere(self.clone())));
        let work = self.clone();
        routes.register::<stop_all::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let bot =
                    percent_encoding::percent_decode_str(call.param("id").unwrap_or_default())
                        .decode_utf8_lossy()
                        .into_owned();
                let stopped = work.stop_bot_work(&bot).await?;
                Ok(RouteReply::json::<200>(typed(
                    json!({ "stopped": stopped }),
                )?))
            }
        });
        let here = self.settings.clone();
        routes.register::<settings_get::Spec, _, _>(Access::Any, move |_| {
            let settings = here.clone();
            async move { Ok(RouteReply::json::<200>(typed(settings.shown().map_err(refused)?)?)) }
        });
        let here = self.settings.clone();
        routes.register::<settings_patch::Spec, _, _>(Access::Any, move |call| {
            let settings = here.clone();
            async move {
                let given = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
                let changed = settings.change(&given).map_err(refused)?;
                Ok(RouteReply::json::<200>(typed(changed)?))
            }
        });
        let work = self.clone();
        routes.register::<project_new::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let given = serde_json::from_slice::<Value>(&call.request.body).ok();
                let Some(Value::Object(given)) = given else {
                    return Err(refused((400, "Send {name}, and git or clone.".into())));
                };
                let (settings, home) = (&work.settings, &work.home);
                let made = match projects::make_project(&given, None, settings, home).await {
                    Err((403, message)) => {
                        let needs = json!({ "message": message, "needs": "projectsFolder" });
                        return Err(Refusal::json(StatusCode::FORBIDDEN, needs));
                    }
                    made => made.map_err(refused)?,
                };
                let text = projects::made_words(&made, settings.account(), settings.here());
                let answer = json!({ "project": made.project, "text": text });
                Ok(RouteReply::json_as_kept::<201>(answer))
            }
        });
        let work = self.clone();
        routes.register::<ask_answer::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let id = percent_encoding::percent_decode_str(call.param("id").unwrap_or_default())
                    .decode_utf8_lossy()
                    .into_owned();
                // COMPAT(2027-03-11): Old clients still have the work route, but spending a reset is consent,
                // just like answering the conversation's permission card.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                if session_asks::reset_id(&id) {
                    if !Access::DesktopOrPaired.admits(&call.request.caller)
                        || call.request.caller.pairing().is_some_and(|pair| !pair.is_current())
                    {
                        return Err(Refusal::new(StatusCode::FORBIDDEN, "Answer it from a paired Kuvo Code client."));
                    }
                    if call.cancel.is_cancelled() {
                        return Err(Refusal::new(StatusCode::NOT_FOUND, "It isn't waiting any more."));
                    }
                }
                let given = serde_json::from_slice::<Value>(&call.request.body).ok();
                let given = given
                    .and_then(|given| given.as_object().cloned())
                    .unwrap_or_default();
                let mut answered = work.answer_work(&id, &given).await.map_err(refused)?;
                answered.as_object_mut().map(|said| said.shift_remove("at"));
                Ok(RouteReply::json::<200>(typed(answered)?))
            }
        });
        let work = self.clone();
        routes.register::<unanswering_get::Spec, _, _>(Access::Any, move |_| {
            let work = work.clone();
            async move {
                let held = work.unanswering.now();
                // (Which of an account's models a hold on its paid or free ones covers: as the
                // coding agents' models are priced.)
                let mut listed = None;
                if held.iter().any(|each| each.paid || each.free)
                    && let Some(engine) = work.list.engine().bot_engine()
                {
                    listed = Some(engine.agent_models().await).filter(|models| !models.is_empty());
                }
                let list = Unanswerings::list(&held, listed.as_deref());
                Ok(RouteReply::json::<200>(typed(list)?))
            }
        });
        let work = self.clone();
        routes.register::<work_get::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let bot = call
                    .request
                    .path
                    .split_once('?')
                    .map(|(_, query)| query)
                    .unwrap_or_default()
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("bot="))
                    .map(|bot| {
                        percent_encoding::percent_decode_str(&bot.replace('+', " "))
                            .decode_utf8_lossy()
                            .into_owned()
                    })
                    .unwrap_or_default();
                let read = work.clone();
                let mut answer = tokio::task::spawn_blocking(move || read.bot_work(&bot))
                    .await
                    .map_err(|error| {
                        Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                    })?
                    .map_err(refused)?;
                work.name_accounts(&mut answer, call.dispatcher(), &call.request, call.cancel.child_token()).await;
                Ok(RouteReply::json::<200>(typed(answer)?))
            }
        });
        let work = self.clone();
        routes.register::<asks_get::Spec, _, _>(Access::Any, move |_| {
            let work = work.clone();
            async move {
                Ok(RouteReply::json::<200>(typed(
                    json!({ "asks": work.asks() }),
                )?))
            }
        });
        let work = self.clone();
        routes.register::<asks_events::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let reading = work.clone();
                let lines = work.followed(
                    Follow::Asks, move || json!({ "asks": reading.asks() }),
                    call.cancel.clone(),
                );
                Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                    for await value in lines {
                        yield JsonLine::new(serde_json::from_value(value?)?)?;
                    }
                }))
            }
        });
        let here = self.records.clone();
        routes.register::<oversight_get::Spec, _, _>(Access::Any, move |_| {
            let records = here.clone();
            async move {
                Ok(RouteReply::json::<200>(typed(
                    json!({ "marks": records.oversight() }),
                )?))
            }
        });
        let work = self.clone();
        routes.register::<oversight_events::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let records = work.records.clone();
                let lines = work.followed(
                    Follow::Oversight, move || json!({ "marks": records.oversight() }),
                    call.cancel.clone(),
                );
                Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                    for await value in lines {
                        yield JsonLine::new(serde_json::from_value(value?)?)?;
                    }
                }))
            }
        });
        let work = self.clone();
        routes.register::<changed_events::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let reading = work.clone();
                let mut seen: HashMap<String, (String, i64)> = HashMap::new();
                let lines = work.followed(
                    Follow::Changes, move || {
                        let mut changed = reading.records.changes();
                        for (id, key) in reading.work_keys() {
                            let at = match seen.get(&id) {
                                Some((was, at)) if *was == key => *at,
                                old => kuvo_store::now_ms()
                                    .max(old.map_or(0, |(_, at)| *at) + 1),
                            };
                            seen.insert(id.clone(), (key, at));
                            let kept = changed.get(&id).and_then(Value::as_i64).unwrap_or(0);
                            changed.insert(id, json!(kept.max(at)));
                        }
                        json!({ "changed": changed })
                    },
                    call.cancel.clone(),
                );
                Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                    for await value in lines {
                        yield JsonLine::new(serde_json::from_value(value?)?)?;
                    }
                }))
            }
        });
    }
}

/// The agents all publish these events from SessionRuns. A turn ending with
/// another immediately behind it does not make the session idle.
async fn follow_queue_turns(
    engine: kuvo_engine::Engine,
    mut sessions: LocalSessions,
    link: crate::queue::StartLink,
    mut events: kuvo_engine::AgentEvents,
) {
    use crate::queue::Activity;
    let mut running = (*engine.running_sessions()).clone();
    for session in &running {
        queue_activity(&sessions, &link, session, Activity::Started).await;
    }
    let mut queue_changes = link.turn_changes();
    let mut settled = std::collections::HashSet::new();
    // (A fixed moment: other sessions' events keep this loop going round.)
    let again = |leaving: bool| leaving.then(|| tokio::time::Instant::now() + Duration::from_secs(2));
    let mut look_again = again(link.recover_turns(&mut settled).await);
    let mut asking = std::collections::BTreeSet::new();
    let mut recovered = false;
    reconcile_queue_asks(&sessions, &link, &mut asking, &mut recovered).await;
    loop {
        let event = tokio::select! {
            biased;
            event = events.recv() => event,
            changed = sessions.changed_beyond_moments() => {
                if !changed { return; }
                reconcile_queue_asks(&sessions, &link, &mut asking, &mut recovered).await;
                continue;
            }
            changed = queue_changes.changed() => {
                if changed.is_err() { return; }
                look_again = again(link.recover_turns(&mut settled).await);
                continue;
            }
            () = async { match look_again {
                Some(at) => timer_fires::sleep_until(Timer::WorkQueueRecovery, at).await,
                None => std::future::pending().await,
            } } => {
                look_again = again(link.recover_turns(&mut settled).await);
                continue;
            }
        };
        match event {
            Ok(event) => match event.kind {
                "session.execution.started" => {
                    running.insert(event.session.clone());
                    let catalog = sessions.catalog();
                    let title = catalog.title(&event.session).unwrap_or(&event.session);
                    link.turn_activity(&event.session, title, Activity::Started, event.data["turn"].as_str()).await;
                    if asking.contains(&event.session) {
                        queue_activity(&sessions, &link, &event.session, Activity::Asked).await;
                    }
                }
                "session.idle" | "session.deleted" => {
                    running.remove(&event.session);
                    link.session_idle(&event.session).await;
                }
                _ => {}
            },
            Err(kuvo_engine::NotHeard::Missed) => {
                let current = engine.running_sessions();
                for session in running.difference(&current) {
                    link.session_idle(session).await;
                }
                // (One running before and now may be in a later turn: its id says.)
                for session in current.iter() {
                    queue_activity(&sessions, &link, session, Activity::Started).await;
                    if asking.contains(session) {
                        queue_activity(&sessions, &link, session, Activity::Asked).await;
                    }
                }
                running = (*current).clone();
            }
            Err(kuvo_engine::NotHeard::Closed) => return,
        }
    }
}

async fn reconcile_queue_asks(
    sessions: &LocalSessions,
    link: &crate::queue::StartLink,
    asking: &mut std::collections::BTreeSet<String>,
    recovered: &mut bool,
) {
    use crate::queue::Activity;
    // Asks have their own lifetime, including ones that survive a turn.
    let catalog = sessions.catalog();
    // The first published list may be a cached checkpoint, before asks have
    // been read from the agents. Never treat absence there as an answer.
    if !catalog.is_listed() || catalog.pending().iter().any(|pending| pending == "bridge") {
        return;
    }
    if !*recovered {
        asking.extend(link.waiting_sessions().await.into_iter().filter(|id| catalog.row(id).is_some_and(|row| !row.flag("away"))));
        *recovered = true;
    }
    let current: std::collections::BTreeSet<String> = catalog.asking()
        .filter(|(_, row)| !row.ask_for_bot())
        .map(|(id, _)| id.to_owned()).collect();
    for session in current.difference(asking) {
        queue_activity(sessions, link, session, Activity::Asked).await;
    }
    for session in asking.difference(&current) {
        queue_activity(sessions, link, session, Activity::Answered).await;
    }
    *asking = current;
}

async fn queue_activity(
    sessions: &LocalSessions,
    link: &crate::queue::StartLink,
    session: &str,
    activity: crate::queue::Activity,
) {
    let catalog = sessions.catalog();
    link.session_activity(session, catalog.title(session).unwrap_or(session), activity).await;
}
