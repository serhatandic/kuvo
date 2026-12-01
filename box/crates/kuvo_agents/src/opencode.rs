//! OpenCode, an independently updated coding agent, as a coding agent: its
//! own server (`opencode serve`), one process for every OpenCode conversation, sign-in and model
//! refresh on the computer, started only when one of them needs it. Its accounts are its own
//! providers (`opencode-go`, `anthropic`…), its MCP servers the computer's settings it reads
//! itself, and it never offers its plan mode.

mod carried;
mod events;
mod rewind;
pub mod server;
mod thread;
mod titles;

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures_util::future::BoxFuture;
use kuvo_os::platform::Environment;
use kuvo_store::home::Home;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::Account,
    acp::local::{self, Catalog, Listed},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption},
    session::{SessionContext, Thread, VendorState},
    sign_in::{Attempt, Request},
    tool_relay::ToolRelay,
};

pub use server::Server;

/// What the box runs OpenCode as: its program and environment.
#[derive(Clone)]
pub struct OpenCodeProgram {
    pub executable: PathBuf,
    pub env: Environment,
}

/// OpenCode asks the box before the tools Ask First is about, and the box answers by the
/// conversation's rules, as the engine applies them (a project's own settings can't let them
/// through unasked). Its other tools keep OpenCode's own defaults, as on the engine.
pub(crate) const ASKS: [(&str, &str); 7] = [
    ("edit", "ask"),
    ("write", "ask"),
    ("patch", "ask"),
    ("shell", "ask"),
    ("bash", "ask"),
    ("webfetch", "ask"),
    ("external_directory", "ask"),
];

/// Its catalog's sign-in: it has none of its own (its providers' are its settings').
const CATALOG: &str = "opencode";

fn not_set_up() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Kuvo Code hasn't set OpenCode up on this computer yet.",
    )
}

/// Makes OpenCode's agent: one server for every account of it.
#[derive(Clone)]
pub struct OpenCodeFactory {
    home: Home,
    server: Option<Server>,
    feed: Option<crate::feed::Feed>,
    /// Its turns under way, for the next box if this one makes way while they run.
    carried: Arc<carried::Carried>,
    /// OpenCode's titles, taken whenever it gives them.
    titles: Option<Arc<titles::Titles>>,
}

impl OpenCodeFactory {
    /// `server`: the computer's one, where OpenCode is set up ([`Server::for_home`]).
    pub fn new(home: Home, server: Option<Server>) -> Self {
        let carried = Arc::new(carried::Carried::load(&home.run().join("agents/opencode")));
        let titles = server.clone().map(|server| {
            let store =
                crate::session_store::SessionStore::new(home.root().join("agents/sessions"));
            titles::Titles::follow(server, store)
        });
        Self {
            home,
            server,
            feed: None,
            carried,
            titles,
        }
    }

    /// Where its accounts say their models changed.
    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        if let Some(titles) = &self.titles {
            titles.tell(feed.clone());
        }
        self.feed = Some(feed);
        self
    }
}

impl Server {
    /// The computer's one, given Kuvo Code's tools from `relay`.
    pub fn for_home(home: &Home, program: OpenCodeProgram, relay: Option<ToolRelay>) -> Self {
        let server = Self::new(home.root(), program);
        if let Some(relay) = relay {
            server.tools_from(relay);
        }
        // (One a box before this one left running is taken up now, so it stops in a while if
        // nothing here uses it.)
        let taken = server.clone();
        tokio::spawn(async move { taken.running().await });
        server
    }
}

impl Factory for OpenCodeFactory {
    fn create(&self, account: &Account, _home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(OpenCode {
            home: self.home.clone(),
            provider: account.provider().to_string(),
            server: self.server.clone(),
            feed: self.feed.clone(),
            threads: Mutex::default(),
            carried: self.carried.clone(),
        }))
    }
}

struct OpenCode {
    home: Home,
    provider: String,
    server: Option<Server>,
    feed: Option<crate::feed::Feed>,
    threads: Mutex<HashMap<String, thread::Conversation>>,
    carried: Arc<carried::Carried>,
}

impl OpenCode {
    fn installed(&self) -> Option<&Server> {
        self.server
            .as_ref()
            .filter(|server| server.executable().is_file())
    }

    /// Whether the picker has OpenCode's models without it: a list the box keeps of them, or its
    /// own data from a run before (the engine side's kept list, `kuvo_engine::models::kept`).
    fn listed_elsewhere(&self) -> bool {
        let data = std::env::var_os("KUVO_ENGINE_DATA")
            .filter(|value| !value.is_empty())
            .map_or_else(|| self.home.engine_data(), PathBuf::from);
        self.home.run().join("engine/catalog.json").is_file() || data.join("opencode.db").is_file()
    }

    fn catalog_file(&self) -> PathBuf {
        Catalog::file(&self.home, "opencode", &self.provider)
    }
}

impl Agent for OpenCode {
    fn program(&self) -> Option<crate::program_updates::Definition> {
        crate::program_updates::opencode_definition(self.home.root())
    }


    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            if let Some(server) = &self.server {
                server.prune_if_stopped().await;
            }
            Ok(())
        })
    }

    /// Ready once its program is here: its sign-ins are its providers', each its own.
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async move {
            let installed = self.installed().is_some();
            Ok(AccountStatus {
                installed,
                signed_in: installed,
                label: None,
                identity: None,
                label_describes_method: false,
                message: (!installed).then(|| not_set_up().to_string()),
                ended: false,
                unchecked: false,
            })
        })
    }

    /// None of its own: its providers' models are the picker's as OpenCode lists them. Only
    /// where it never ran (nothing of it listed), the one it picks itself: choosing it starts
    /// OpenCode.
    fn models(&self, _refresh: bool) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            Ok(
                match self.installed().is_some() && !self.listed_elsewhere() {
                    true => local::provisional("OpenCode"),
                    false => Models::default(),
                },
            )
        })
    }

    fn choice_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async move {
            let file = self.catalog_file();
            let provider = self.provider.clone();
            tokio::task::spawn_blocking(move || {
                let catalog = Catalog::read(&file, Some(CATALOG));
                let complete = catalog.is_some();
                let mut models = catalog
                    .into_iter()
                    .flat_map(|catalog| catalog.models)
                    .map(|model| crate::catalog::Model {
                        id: model.id,
                        name: model.name,
                        efforts: model.efforts,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>();
                // A previously saved choice of the maker's default remains usable.
                models.push(crate::catalog::Model {
                    id: format!("{provider}/default"),
                    name: "OpenCode (its default model)".into(),
                    ..Default::default()
                });
                Ok(Models {
                    complete,
                    models,
                    ..Default::default()
                })
            })
            .await?
        })
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move {
            let server = self.installed().cloned().ok_or_else(not_set_up)?;
            let mut threads = self.threads.lock().await;
            let thread = threads
                .entry(context.session_id.clone())
                .or_insert_with(|| {
                    let keep = KeepModels {
                        file: self.catalog_file(),
                        feed: self.feed.clone(),
                    };
                    thread::Conversation::new(
                        server,
                        self.provider.clone(),
                        context,
                        Box::new(move |used| keep.from(used)),
                        self.carried.clone(),
                    )
                })
                .clone();
            Ok(Arc::new(thread) as Arc<dyn Thread>)
        })
    }

    fn open_sessions(&self) -> AdapterCall<'_, Vec<String>> {
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads.keys().cloned().collect())
        })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let session = session.to_owned();
        Box::pin(async move {
            let thread = self.threads.lock().await.remove(&session);
            if let Some(thread) = thread {
                thread.release().await;
            }
            Ok(())
        })
    }

    fn rewind_state(
        &self,
        _session: &str,
        _directory: &Path,
        state: VendorState,
        removed: &[Value],
    ) -> Option<VendorState> {
        rewind::planned(state, removed)
    }

    fn compacts(&self) -> bool {
        true
    }

    fn keep_account(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn remote_sign_in(&self) -> bool {
        true
    }

    fn sign_in(&self, _request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async {
            Err(io::Error::other(
                "OpenCode signs in to each of its providers, in Settings › Accounts.",
            ))
        })
    }

    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            self.threads.lock().await.clear();
            if let Some(server) = &self.server {
                server.stop().await;
            }
            Ok(())
        })
    }

    /// Its server goes on for the next box, which takes it up as it runs, with its turns under
    /// way.
    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            if let Some(server) = &self.server {
                let threads = self
                    .threads
                    .lock()
                    .await
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                let frozen =
                    futures_util::future::join_all(threads.iter().map(|thread| thread.freeze()))
                        .await;
                self.carried.keep()?;
                let mut result = Ok(());
                for each in frozen.into_iter().flatten() {
                    if let Err(error) = each.commit().await {
                        result = Err(error);
                    }
                }
                server.hand_over().await;
                result?;
            }
            Ok(())
        })
    }
}

/// It holds no agent processes for the box: its server is its own.
impl Adoption for OpenCode {
    fn accepts(&self, _record: &Record, _turns: &BTreeMap<String, TurnNote>) -> bool {
        false
    }

    fn attach<'a>(
        &'a self,
        _account: &'a Account,
        _record: Record,
        _turns: BTreeMap<String, TurnNote>,
        _controller: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The next box doesn't go on with it: it's stopped on the server.
    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            self.carried.ended(&turn.session);
            if let Some(server) = &self.server
                && let Some(under) = carried::Under::of(turn)
            {
                thread::stop_left(server, &under).await;
            }
            Ok(())
        })
    }

    fn carried_turns(&self) -> AdapterCall<'_, Vec<TurnNote>> {
        Box::pin(async { Ok(self.carried.all()) })
    }
}

/// The models OpenCode offers, kept after each turn for when it isn't running.
struct KeepModels {
    file: PathBuf,
    feed: Option<crate::feed::Feed>,
}

impl KeepModels {
    fn from(&self, used: &server::Use) -> BoxFuture<'static, ()> {
        let file = self.file.clone();
        let feed = self.feed.clone();
        let call = used.call_owned(Method::GET, "api/model");
        Box::pin(async move {
            let Ok(answer) = call.await else {
                return;
            };
            let models: Vec<Listed> = answer["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|model| {
                    let provider = model["providerID"].as_str()?;
                    let id = model["id"].as_str()?;
                    Some(Listed {
                        id: format!("{provider}/{id}"),
                        name: model["name"].as_str().unwrap_or(id).to_owned(),
                        efforts: Vec::new(),
                        effort: None,
                    })
                })
                .collect();
            if models.is_empty() {
                return;
            }
            let catalog = Catalog {
                credential: Some(CATALOG.into()),
                current: None,
                models,
            };
            if catalog.write(&file)
                && let Some(feed) = &feed
            {
                feed.emit("model.updated", json!({"program": "opencode"}));
            }
        })
    }
}

/// Its settings' permission rules (`{"permission": {…}}`).
pub(crate) fn asks() -> Value {
    Value::Object(
        ASKS.iter()
            .map(|(tool, rule)| ((*tool).to_owned(), Value::from(*rule)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_the_box_before_its_tools() {
        let asks = asks();
        for tool in [
            "edit",
            "write",
            "patch",
            "shell",
            "bash",
            "webfetch",
            "external_directory",
        ] {
            assert_eq!(asks[tool], "ask", "{tool}");
        }
        // (Its subagents, questions and the rest as OpenCode has them.)
        assert!(asks["*"].is_null() && asks["subagent"].is_null());
    }

    #[test]
    fn its_version_is_the_folder_its_kept_in() {
        let home = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "opencode.exe" } else { "opencode" };
        for version in ["2.2.6", "2.4.3", "2.10.0"] {
            let dir = home.path().join("engine").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), "").unwrap();
        }
        assert_eq!(kuvo_store::home::opencode_executable(home.path()), Some(home.path().join("engine/2.10.0").join(name)));
    }
}
