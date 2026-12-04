//! The engine's hold on OpenCode: uses of the computer's one server, OpenCode's agent's
//! (`opencode_server.rs`), never a process of its own. Where it starts and stops, its password,
//! its port and its requests are that server's. A stop you asked for (`run/stopped`, an older
//! Mac's Stop) keeps it from starting for the engine's routes.

use std::{
    io,
    path::{Path, PathBuf},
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
    pub(crate) own_opencode_db: PathBuf,
    pub(crate) own_opencode_config: PathBuf,
    pub(crate) own_provider_retry: std::sync::Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>>,
    pub(crate) queues: crate::queue::QueueStore,
    pub(crate) attachment_expiry: crate::attachments::Expiry,
    pub(crate) tool_words: std::sync::Arc<crate::conversation::tool_words::ToolWords>,
    pub(crate) attachment_source: Option<std::sync::Arc<dyn crate::AttachmentSource>>,
    pub(crate) legacy_attachments: Option<PathBuf>,
    pub(crate) agent_models: Option<std::sync::Arc<dyn crate::AgentModelSource>>,
    /// The coding agents' conversations, once they're attached: shared, so a handle taken before
    /// (the peers', as the box starts) has them too.
    pub(crate) agent_sessions: crate::agent_sessions::Attached,
    pub(crate) worktree_git: Option<std::sync::Arc<dyn crate::WorktreeGit>>,
    pub(crate) model_stars: Option<std::sync::Arc<dyn crate::ModelStarSource>>,
    pub(crate) opencode_server: Option<std::sync::Arc<dyn crate::OpenCodeServer>>,
    pub(crate) external_asks: Option<std::sync::Arc<dyn crate::ExternalAsks>>,
    pub(crate) ownership: Option<std::sync::Arc<dyn crate::SessionOwnership>>,
    pub(crate) peer_waiting:
        Option<tokio::sync::watch::Receiver<std::sync::Arc<Vec<crate::PeerWaiting>>>>,
    pub(crate) raw_prompts: crate::raw_prompts::RawPrompts,
    pub(crate) receipt_index: crate::receipt_index::ReceiptIndex,
    pub(crate) message_clock: std::sync::Arc<std::sync::atomic::AtomicU64>,
    turns: Turns,
    pub(crate) submission_turns: Turns,
    pub(crate) draft_turns: Turns,
    pub(crate) decision_writer: std::sync::Arc<tokio::sync::Semaphore>,
    pub(crate) session_writes:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::SessionWriteForward>>>,
    pub(crate) work_stops:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn crate::WorkStops>>>,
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

/// What an SSH installation left of the engine it held for its sign-ins (an older box's).
const INSTALL_ENGINE: &str = "run/ssh-engine.json";

impl Engine {
    pub fn new(home: PathBuf, env: Environment) -> io::Result<Self> {
        crate::notes::clear_stale(&home);
        let account_home = kuvo_os::platform::Account::current()
            .and_then(|account| account.home_folder(kuvo_os::platform::Platform::current(), &env))
            .unwrap_or_default();
        let own_opencode_db = crate::provider_keys::own_database(&home, &account_home, &env);
        let own_opencode_config = crate::provider_keys::own_config(&home, &account_home, &env);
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
            session_writes: Default::default(),
            work_stops: std::sync::Arc::default(),
            context_windows: crate::context::Windows::open(&home),
            catalogs: crate::models::CatalogCache::new(),
            queues: crate::queue::QueueStore::open(&home),
            attachment_expiry: Default::default(),
            tool_words,
            attachment_source: None,
            legacy_attachments: None,
            agent_models: None,
            agent_sessions: Default::default(),
            worktree_git: None,
            model_stars: None,
            opencode_server: None,
            external_asks: None,
            ownership: None,
            peer_waiting: None,
            raw_prompts: crate::raw_prompts::RawPrompts::start(),
            receipt_index: crate::receipt_index::ReceiptIndex::start(&home),
            message_clock: Default::default(),
            home,
            account_home,
            own_opencode_db,
            own_opencode_config,
            own_provider_retry: Default::default(),
            state: watch::channel(initial).0,
        })
    }

    pub(crate) async fn turn(&self, session: &str) -> crate::turns::Turn {
        self.turns.acquire(session).await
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

    /// Hold OpenCode open while a staged installation imports sign-ins.
    pub async fn with_install_engine<T>(
        &self,
        import: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        let _lease = self
            .opencode(Demand::Start)
            .await
            .ok_or_else(|| io::Error::other("The staged engine did not start."))?;
        import.await
    }

    /// Once enrollment commits, nothing of the installation's engine is left to clean up.
    pub fn finish_install_engine(home: &Path) -> io::Result<()> {
        kuvo_store::files::remove_file_synced(&home.join(INSTALL_ENGINE))
    }

    /// Whether this computer has OpenCode, ready to start on first use.
    pub(crate) fn opencode_installed(&self) -> bool {
        kuvo_store::home::opencode_executable(&self.home).is_some()
    }

    /// Start (or start again) for the engine's routes: a stop you asked for ends. Its server is
    /// the coding agents' too, so a restart never stops their turns: it starts where it isn't
    /// running.
    pub(crate) async fn control(&self, _action: Control) -> Result<(), &'static str> {
        if self.opencode_server.is_none() {
            return Err("Kuvo Code hasn't set this computer up yet.");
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

    /// Whether you stopped it (`run/stopped`, as an older Mac's Stop leaves it).
    pub(crate) async fn stopped_intentionally(&self) -> bool {
        fs::try_exists(self.home.join("run/stopped"))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn is_mac_box(&self) -> bool {
        fs::read_to_string(self.home.join("box/kind"))
            .await
            .is_ok_and(|kind| kind.trim() == "mac")
    }
}
