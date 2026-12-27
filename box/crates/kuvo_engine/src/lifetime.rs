//! The engine's hold on OpenCode: uses of the computer's one server, OpenCode's agent's
//! (`opencode_server.rs`), never a process of its own. Where it starts and stops, its password,
//! its port and its requests are that server's. A stop you asked for (`run/stopped`, an older
//! Mac's Stop) keeps it from starting for the engine's routes.

use std::{
    io,
    path::PathBuf,
    time::SystemTime,
};

use kuvo_os::platform::Environment;
use tokio::{fs, sync::watch};

pub(crate) use crate::opencode_server::Lease;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Starting,
    Running {
        version: Option<String>,
        started: Option<SystemTime>,
    },
    Stopped,
}

#[derive(Clone)]
pub struct Engine {
    pub(crate) context_windows: crate::context::Windows,
    pub(crate) catalogs: crate::models::CatalogCache,
    pub(crate) home: PathBuf,
    pub(crate) account_home: PathBuf,
    pub(crate) queues: crate::queue::QueueStore,
    pub(crate) tool_words: std::sync::Arc<crate::conversation::tool_words::ToolWords>,
    pub(crate) step_groups: crate::conversation::step_groups::StepGroups,
    /// What each running turn is doing, as its line says.
    pub(crate) activities: crate::conversation::activity::Activities,
    pub(crate) attachment_source: Option<std::sync::Arc<dyn crate::AttachmentSource>>,
    /// Conversations deleted whose files are still to go.
    pub(crate) deleted_now: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    pub(crate) legacy_attachments: Option<PathBuf>,
    pub(crate) agent_models: Option<std::sync::Arc<dyn crate::AgentModelSource>>,
    /// The coding agents' conversations, once they're attached: shared, so a handle taken before
    /// (the peers', as the box starts) has them too.
    pub(crate) agent_sessions: crate::agent_sessions::Attached,
    pub(crate) worktree_git: Option<std::sync::Arc<dyn crate::WorktreeGit>>,
    /// Who works in which folder here, shared by turns, terminals and commands.
    pub(crate) folders: kuvo_store::folders::Folders,
    /// The sessions the app has open here, as it last said.
    pub(crate) open_sessions: crate::open_sessions::OpenSessions,
    pub(crate) other_models: Option<crate::models::elsewhere::Offers>,
    pub(crate) model_stars: Option<std::sync::Arc<dyn crate::ModelStarSource>>,
    pub(crate) opencode_server: Option<std::sync::Arc<dyn crate::OpenCodeServer>>,
    pub(crate) external_asks: Option<std::sync::Arc<dyn crate::ExternalAsks>>,
    pub(crate) ownership: Option<std::sync::Arc<dyn crate::SessionOwnership>>,
    pub(crate) mention_names: std::sync::Arc<dyn Fn() -> Vec<crate::MentionName> + Send + Sync>,
    pub(crate) bot_starter: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub(crate) peer_waiting:
        Option<tokio::sync::watch::Receiver<std::sync::Arc<Vec<crate::PeerWaiting>>>>,
    pub(crate) raw_prompts: crate::raw_prompts::RawPrompts,
    pub(crate) receipt_index: crate::receipt_index::ReceiptIndex,
    pub(crate) finds: std::sync::Arc<crate::find::Finds>,
    /// What was said in the conversations, as the search reads it.
    pub(crate) search_words: std::sync::Arc<crate::search_words::SearchWords>,
    pub(crate) message_clock: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// When this box started, in ms.
    pub(crate) opened: u64,
    turns: Turns,
    pub(crate) submission_turns: Turns,
    pub(crate) draft_turns: Turns,
    pub(crate) decision_writer: std::sync::Arc<tokio::sync::Semaphore>,
    /// When the last message that waits for another computer was kept: 0 until the first is.
    pub(crate) last_waiting: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) session_writes:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::SessionWriteForward>>>,
    pub(crate) file_source:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::BringsFiles>>>,
    pub(crate) work_stops:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::WorkStops>>>,
    pub(crate) session_news:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::SessionNews>>>,
    /// The Work Queue's items as its store keeps them, for the waiting count, once attached.
    pub(crate) queue_items:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::QueueItems>>>,
    /// What puts projects here from your other computers, once attached.
    pub(crate) project_places:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::ProjectPlaces>>>,
    /// Sessions held as the box starts, until `project_places` is attached.
    pub(crate) project_held_early: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Conversations no agent can run yet ([`Engine::wait_for_model`]), each with what's said under
    /// what waits there.
    pub(crate) awaits_model: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Option<String>>>>,
    /// Those that have one since, while something from then still waits.
    pub(crate) awaited_model: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// How OpenCode's one server is, as its events say.
    pub(crate) state: watch::Sender<State>,
}

pub(crate) use crate::turns::Turns;

/// An event of a conversation in the engine's words: its type (`session.execution.succeeded`,
/// `credential.updated`, ...) and what it says.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct EngineEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, alias = "properties")]
    pub data: serde_json::Value,
    /// Where it happened, as the engine says (`directory`), for an event about a folder.
    #[serde(default)]
    pub location: serde_json::Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Demand {
    /// Started for it where it isn't running (unless you stopped it).
    Start,
    /// Only while it runs.
    Existing,
    Passive,
}

#[derive(Clone, Copy)]
pub(crate) enum Control {
    Start,
    Restart,
}

impl Engine {
    pub fn new(home: PathBuf, env: Environment) -> io::Result<Self> {
        // COMPAT(2027-03-11): The locks earlier versions kept here for changes to notes.
        let _ = std::fs::remove_dir_all(home.join("run/notes"));
        let account_home = kuvo_os::platform::Account::current()
            .and_then(|account| account.home_folder(kuvo_os::platform::Platform::current(), &env))
            .unwrap_or_default();
        let tool_words = std::sync::Arc::new(
            crate::conversation::tool_words::ToolWords::new().map_err(io::Error::other)?,
        );
        let initial = if home.join("run/stopped").exists() {
            State::Stopped
        } else {
            State::Idle
        };
        Ok(Self {
            turns: Turns::new(),
            submission_turns: Turns::new(),
            draft_turns: Turns::new(),
            decision_writer: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            last_waiting: Default::default(),
            session_writes: Default::default(),
            file_source: Default::default(),
            work_stops: std::sync::Arc::default(),
            session_news: std::sync::Arc::default(),
            queue_items: std::sync::Arc::default(),
            project_places: std::sync::Arc::default(),
            project_held_early: std::sync::Arc::default(),
            awaits_model: std::sync::Arc::default(),
            awaited_model: std::sync::Arc::default(),
            context_windows: crate::context::Windows::open(&home),
            catalogs: crate::models::CatalogCache::new(),
            queues: crate::queue::QueueStore::open(&home),
            tool_words,
            step_groups: Default::default(),
            activities: Default::default(),
            attachment_source: None,
            deleted_now: Default::default(),
            legacy_attachments: None,
            agent_models: None,
            agent_sessions: Default::default(),
            worktree_git: None,
            folders: Default::default(),
            open_sessions: Default::default(),
            other_models: None,
            model_stars: None,
            opencode_server: None,
            external_asks: None,
            ownership: None,
            mention_names: std::sync::Arc::new(Vec::new),
            bot_starter: std::sync::Arc::new(|_| false),
            peer_waiting: None,
            raw_prompts: crate::raw_prompts::RawPrompts::start(),
            receipt_index: crate::receipt_index::ReceiptIndex::start(&home),
            finds: Default::default(),
            search_words: std::sync::Arc::new(crate::search_words::SearchWords::at(&home)),
            message_clock: Default::default(),
            opened: kuvo_store::now_ms_u64(),
            home,
            account_home,
            state: watch::channel(initial).0,
        })
    }

    pub(crate) async fn turn(&self, session: &str) -> crate::turns::Turn {
        self.turns.acquire(session).await
    }

    /// How long ago this box started, in ms.
    pub fn up_for(&self) -> u64 {
        kuvo_store::now_ms_u64().saturating_sub(self.opened)
    }

    /// The engine's state as it changes.
    pub fn states(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    pub async fn state(&self) -> State {
        if self.stopped_intentionally().await {
            State::Stopped
        } else {
            self.state.borrow().clone()
        }
    }

    /// A use of OpenCode's one server for the engine's routes: started for `Demand::Start` where
    /// it isn't running, unless you stopped it; else only while it runs.
    pub(crate) async fn acquire(&self, demand: Demand) -> Option<Lease> {
        match demand == Demand::Start && self.stopped_intentionally().await {
            true => self.opencode(Demand::Existing).await,
            false => self.opencode(demand).await,
        }
    }

    /// A use of it for OpenCode's own lists, settings and sign-ins: started for `Demand::Start`
    /// where it isn't running (a stop you asked for is the engine routes'), else only while it runs.
    pub(crate) async fn opencode(&self, demand: Demand) -> Option<Lease> {
        self.server_lease(demand).await.flatten()
    }

    /// Whether this computer has OpenCode, ready to start on first use.
    pub(crate) fn opencode_installed(&self) -> bool {
        self.opencode_server.as_ref().is_some_and(|server| server.installed())
    }

    /// Start (or start again) for the engine's routes: a stop you asked for ends. Its server is
    /// the coding agents' too, so a restart never stops their turns: it starts where it isn't
    /// running.
    pub(crate) async fn control(&self, _action: Control) -> Result<(), &'static str> {
        if self.opencode_server.is_none() {
            return Err("Kuvo hasn't set this computer up yet.");
        }
        match fs::remove_file(self.home.join("run/stopped")).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err("It couldn't be started.");
            }
            _ => {}
        }
        self.state.send_if_modified(|state| {
            let was = *state == State::Stopped;
            if was {
                *state = State::Idle;
            }
            was
        });
        let here = self.clone();
        if self.opencode_installed() {
            tokio::spawn(async move { drop(here.opencode(Demand::Start).await) });
        }
        Ok(())
    }

    /// COMPAT(2027-03-11): Whether you stopped it (`run/stopped`, as an older Mac's Stop leaves it).
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub(crate) async fn stopped_intentionally(&self) -> bool {
        fs::try_exists(self.home.join("run/stopped"))
            .await
            .unwrap_or(false)
    }

}
