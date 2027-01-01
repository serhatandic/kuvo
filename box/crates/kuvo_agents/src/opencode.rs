//! OpenCode, an independently updated coding agent, as a coding agent: its
//! own server (`opencode serve`), one process for every OpenCode conversation, sign-in and model
//! refresh on the computer, started only when one of them needs it. Its accounts are its own
//! providers (`opencode-go`, `anthropic`…), its MCP servers the computer's settings it reads
//! itself, and it never offers its plan mode.

mod asks;
mod carried;
pub mod from_agents;
pub(crate) mod events;
mod generate;
mod held;
mod native_sign_ins;
mod migration;
mod old_store;
pub use migration::migrate;
mod own;
mod own_runs;
mod rewind;
mod shell_output;
mod shells;
pub mod server;
mod thread;
mod titles;
mod told;
mod withheld;

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures_util::future::BoxFuture;
use kuvo_os::platform::Environment;
use kuvo_protocol::approval::Asks;
use kuvo_store::home::Home;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind, Provider},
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
pub use native_sign_ins::{NativeSignIns, NativeSignInSession, ProviderStores};

/// What the box runs OpenCode as: its program and environment.
#[derive(Clone)]
pub struct OpenCodeProgram {
    pub executable: PathBuf,
    pub env: Environment,
}

/// Build a launch descriptor; the live server checks the current PATH when needed.
pub fn agent_program(home: &Path, env: Environment) -> io::Result<(PathBuf, Environment)> {
    let executable = crate::program_updates::opencode_definition(home)
        .map(|found| found.executable)
        .unwrap_or_else(|| home.join("run/agents/opencode/uninstalled"));
    Ok((executable, env))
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

/// What OpenCode asks before it does it: everything a rule of yours is for (`ASKS`, and for the
/// rest its session is told what to ask about: `thread::asks_too`).
pub(crate) const ASKS_KUVO: Asks = Asks::EVERYTHING;

/// Its catalog's sign-in: it has none of its own (its providers' are its settings').
const CATALOG: &str = "opencode";

fn not_set_up() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "Kuvo hasn't set OpenCode up on this computer yet.",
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
    /// OpenCode's titles, taken whenever it gives them, on either server.
    titles: Vec<Arc<titles::Titles>>,
    places: Option<Places>,
}

/// Its servers, each with the turns it begins by itself, found whenever it does.
#[derive(Clone)]
struct Places {
    shared: thread::Place,
    held: Option<thread::Place>,
}

impl OpenCodeFactory {
    /// `server`: the computer's one, where OpenCode is set up ([`Server::for_home`]).
    pub fn new(home: Home, server: Option<Server>) -> Self {
        let store = crate::session_store::SessionStore::new(home.root().join("agents/sessions"));
        let carried = Arc::new(carried::Carried::load_for(&home.run().join("agents/opencode"), Some(&store)));
        let mut titles = Vec::new();
        let mut place = |server: &Server| {
            titles.push(titles::Titles::follow(server.clone(), store.clone()));
            thread::Place { server: server.clone(), own: own_runs::OwnRuns::follow(server.clone(), store.clone()) }
        };
        let places = server.as_ref().map(|server| Places { shared: place(server), held: server.held().map(&mut place) });
        Self {
            home,
            server,
            feed: None,
            carried,
            titles,
            places,
        }
    }

    /// Where its accounts say their models changed.
    pub fn with_feed(mut self, feed: crate::feed::Feed) -> Self {
        for titles in &self.titles {
            titles.tell(feed.clone());
        }
        self.feed = Some(feed);
        self
    }
}

impl Server {
    /// The computer's one, given Kuvo's tools from `relay`.
    pub fn for_home(home: &Home, program: OpenCodeProgram, relay: Option<ToolRelay>) -> Self {
        let server = Self::new(home.root(), program);
        if let Some(relay) = relay {
            server.tools_from(relay);
        }
        // (One a box before this one left running is taken up now, so it stops in a while if
        // nothing here uses it.)
        let taken = server.clone();
        tokio::spawn(async move {
            taken.recover().await;
            let weak = taken.downgrade();
            drop(taken);
            while let Some(server) = weak.upgrade() {
                match server.retire_completed_distribution().await {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(error) => eprintln!("Retiring Kuvo's old OpenCode programs: {error}"),
                }
                drop(server);
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });
        clear_old_store(server.downgrade(), home.root().to_owned());
        server
    }
}

/// Clears Kuvo's old OpenCode databases once that's safe (`old_store`), while `server` is there. It
/// waits as long as that takes, and one that can't be cleared is tried again at the next start.
fn clear_old_store(server: server::WeakServer, home: PathBuf) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(CLEAR_OLD_STORE).await;
            if server.upgrade().is_none() {
                return;
            }
            if kuvo_os::power::sparing_battery() {
                continue;
            }
            let home = home.clone();
            match kuvo_os::threads::own_thread("opencode-old-store", move || old_store::retire(&home)).await.and_then(|done| done) {
                Ok(old_store::Outcome::Later) => {}
                Ok(old_store::Outcome::Done) => return,
                Err(error) => {
                    eprintln!("Kuvo's old copies of OpenCode's history stay: {error}");
                    return;
                }
            }
        }
    });
}

/// How long after the start the old databases are looked at, and again while they can't go yet.
const CLEAR_OLD_STORE: Duration = Duration::from_secs(5 * 60);

impl Factory for OpenCodeFactory {
    fn create(&self, account: &Account, _home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(OpenCode {
            home: self.home.clone(),
            provider: account.provider().to_string(),
            server: self.server.clone(),
            feed: self.feed.clone(),
            threads: Mutex::default(),
            carried: self.carried.clone(),
            places: self.places.clone(),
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
    places: Option<Places>,
}

impl OpenCode {
    fn installed(&self) -> Option<&Server> {
        self.server
            .as_ref()
            .filter(|server| server.installed())
    }

    /// Whether the picker has OpenCode's models without it: a list the box keeps of them, or its
    /// own data from a run before (the engine side's kept list, `kuvo_engine::models::kept`).
    fn listed_elsewhere(&self) -> bool {
        self.home.run().join("engine/catalog.json").is_file() || kuvo_store::home::opencode_database(self.home.root()).is_file()
    }

    fn catalog_file(&self) -> PathBuf {
        Catalog::file(&self.home, "opencode", &self.provider)
    }

    /// The box making way couldn't leave its turns' notes (`error`): the next box can't go on
    /// with them, so they're stopped on the server, which still goes on for it. It shows them
    /// ended, as any turn an update cut short.
    async fn not_carried(&self, server: &Server, error: io::Error) -> io::Error {
        for note in self.carried.all() {
            if let Some(under) = carried::Under::of(&note) {
                thread::stop_left(server, &under).await;
            }
        }
        server.hand_over().await;
        error
    }

    /// Turns begun since the box making way first left its turns' notes, which it couldn't leave
    /// again (`error`): those the notes left tell of go on with the next box; any other is
    /// stopped on the server.
    async fn not_carried_since(&self, server: &Server, left: &[TurnNote], error: &io::Error) {
        eprintln!("Kuvo could not leave OpenCode's latest turns for the next box: {error}");
        for note in self.carried.all() {
            if !left.iter().any(|kept| kept.session == note.session && kept.turn == note.turn)
                && let Some(under) = carried::Under::of(&note)
            {
                thread::stop_left(server, &under).await;
            }
        }
    }
}

/// The providers whose sign-ins signing out of OpenCode takes, of the integrations it lists: not
/// an integration's server, a search service or Kuvo's GitHub for Work Queue. None listed
/// yet (its plugins still loading) is said, never taken as nothing to keep.
fn signed_out_providers(integrations: &[Value]) -> io::Result<Vec<&str>> {
    if integrations.is_empty() {
        return Err(io::Error::other("OpenCode's providers couldn't be read just now. Try again."));
    }
    Ok(integrations
        .iter()
        .filter(|integration| integration["metadata"]["source"] != "mcp")
        .filter_map(|integration| integration["id"].as_str())
        .filter(|id| !matches!(*id, "github-work-queue" | "exa" | "firecrawl" | "parallel" | "tavily" | "tinyfish"))
        .collect())
}

impl Agent for OpenCode {
    fn program(&self) -> Option<crate::program_updates::Definition> {
        crate::program_updates::opencode_definition(self.home.root())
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
                sign_in_ends_at: None,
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

    fn can_generate(&self) -> bool {
        true
    }

    fn generate<'a>(
        &'a self,
        prompt: &'a str,
        model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        let Some(server) = self.installed().cloned() else {
            return Box::pin(async { Err(not_set_up()) });
        };
        let home = self.home.clone();
        let provider = self.provider.clone();
        let prompt = prompt.to_owned();
        let model = model.cloned();
        Box::pin(crate::generate::stoppable(move |stop| async move {
            generate::answer(&server, &home, &provider, prompt, model, stop).await
        }))
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async move {
            self.installed().ok_or_else(not_set_up)?;
            let Places { shared, held } = self.places.clone().ok_or_else(not_set_up)?;
            for place in [Some(&shared), held.as_ref()].into_iter().flatten() {
                place.own.connect(context.own_turns.clone());
            }
            let mut threads = self.threads.lock().await;
            let thread = threads
                .entry(context.session_id.clone())
                .or_insert_with(|| {
                    let keep = KeepModels {
                        file: self.catalog_file(),
                        feed: self.feed.clone(),
                    };
                    thread::Conversation::on(
                        shared,
                        held,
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

    fn keeps_working(&self, session: &str) -> AdapterCall<'_, bool> {
        let session = session.to_owned();
        Box::pin(async move {
            let threads = self.threads.lock().await;
            Ok(threads.get(&session).is_some_and(|thread| thread.keeps_working()))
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

    fn delete_native_conversation<'a>(
        &'a self,
        directory: &'a Path,
        native: &'a str,
        owner: Option<&'a str>,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            delete_on(self.home.root(), self.installed(), directory, native, owner).await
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

    /// Signed out of each of its providers, on its server as OpenCode signs out of one: only a
    /// credential of a provider it lists now, never an integration's server's sign-in, a search
    /// service's key, Kuvo's own GitHub for Work Queue, or one whose integration it doesn't
    /// list (said, rather than guessed, when it lists none yet). Its accounts are its providers.
    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            // (Nothing of its own to sign out with where its program isn't here.)
            let Some(server) = self.installed().filter(|_| self.program().is_some()) else { return Ok(()) };
            let used = server.use_it().await?;
            let wait = Duration::from_secs(15);
            let read = |path: &'static str| {
                let used = &used;
                async move {
                    used.call_for(Method::GET, path, None, None, wait)
                        .await
                        .ok()
                        .and_then(|answer| answer.get("data").and_then(Value::as_array).cloned())
                        .ok_or_else(|| io::Error::other("OpenCode's sign-ins couldn't be read."))
                }
            };
            let (integrations, credentials) = tokio::try_join!(read("api/integration"), read("api/credential"))?;
            let providers = signed_out_providers(&integrations)?;
            let mut refused = 0;
            for credential in credentials.iter().filter(|credential| credential["integrationID"].as_str().is_some_and(|id| providers.contains(&id))) {
                let Some(id) = credential["id"].as_str() else { continue };
                let path = format!("api/credential/{}", percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC));
                if used.call_for(Method::DELETE, &path, None, None, wait).await.is_err() {
                    refused += 1;
                }
            }
            match refused {
                0 => Ok(()),
                _ => Err(io::Error::other("OpenCode couldn't sign out of every provider. Try again.")),
            }
        })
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
    /// way. Their notes are left first, so a turn slow to pause still goes on there if the box
    /// stops waiting; turns whose notes can't be left are stopped on the server, never left
    /// running where no box follows them. Stopping for good, its server stopped already, nothing
    /// is left for a next box.
    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            let Some(server) = &self.server else { return Ok(()) };
            if server.ended() {
                self.carried.forget();
                return Ok(());
            }
            if let Err(error) = self.carried.keep() {
                self.carried.forget();
                return Err(self.not_carried(server, error).await);
            }
            server.turns_left();
            let left = self.carried.all();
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
            // (Again, with the subagents they began meanwhile. Not left, the notes left first
            // still tell the next box of the turns they had.)
            let mut result = self.carried.keep();
            if let Err(error) = &result {
                self.not_carried_since(server, &left, error).await;
            }
            for each in frozen.into_iter().flatten() {
                if let Err(error) = each.commit().await {
                    result = Err(error);
                }
            }
            for thread in threads {
                thread.leave_shells();
            }
            server.hand_over().await;
            result
        })
    }
}

/// A saved OpenCode lane may run on its own server. Close it and remove its portable
/// children before asking the maker to delete it. A failure must not destroy another
/// session or prevent deletion of the portable conversation.
pub async fn delete_native(
    store: &crate::session_store::SessionStore,
    agents: &crate::resident::ResidentAgents,
    id: &str,
) {
    let result: io::Result<()> = async {
        let provider = AgentKind::OpenCode.provider();
        let Some((directory, natives)) = natives(store, id).await? else {
            return Ok(());
        };
        if natives.is_empty() { return Ok(()); }
        let roster = agents.roster();
        let entry = roster
            .find(&Provider::parse(provider).expect("OpenCode provider"))
            .ok_or_else(not_set_up)?;
        for (native, earlier) in &natives {
            let owner = earlier.then_some(id);
            if let Err(error) = entry.agent.delete_native_conversation(&directory, native, owner).await {
                eprintln!("Kuvo could not remove a native OpenCode conversation of {id}: {error}");
            }
        }
        Ok(())
    }.await;
    if let Err(error) = result {
        eprintln!("Kuvo could not remove the native OpenCode conversation of {id}: {error}");
    }
}

/// The old-history inventory can still identify a native session without a resident agent roster.
pub(crate) async fn delete_native_without_roster(
    store: &crate::session_store::SessionStore,
    home: &Path,
    server: Option<&Server>,
    id: &str,
) {
    delete_native_using(store, home, id, move |directory| async move { server.ok_or_else(not_set_up)?.for_folder(&directory, None).await?.use_it().await }).await;
}

async fn delete_native_using<F: std::future::Future<Output=io::Result<server::Use>> + Send>(
    store: &crate::session_store::SessionStore,
    home: &Path,
    id: &str,
    acquire: impl Fn(PathBuf) -> F + Send + Sync,
) {
    let result: io::Result<()> = async {
        let Some((directory, natives)) = natives(store, id).await? else {
            return Ok(());
        };
        for (native, earlier) in &natives {
            let owner = earlier.then_some(id);
            if let Err(error) = delete_on_using(home, &directory, native, owner, acquire(directory.clone())).await {
                eprintln!("Kuvo could not remove a native OpenCode conversation of {id}: {error}");
            }
        }
        Ok(())
    }.await;
    if let Err(error) = result {
        eprintln!("Kuvo could not remove the native OpenCode conversation of {id}: {error}");
    }
}

/// The OpenCode conversations that only `id` names: the one it has now, then (`true`) those it had
/// before. One that can't be told apart from another's stays, and doesn't keep the rest.
async fn natives(store: &crate::session_store::SessionStore, id: &str) -> io::Result<Option<(PathBuf, Vec<(String, bool)>)>> {
    if !store.native_record_is_plain(id)? { return Ok(None); }
    if store.edit_pending(id) {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, "A message edit is being settled."));
    }
    let Some(context) = store.context(id, AgentKind::OpenCode.provider()).await? else {
        return Ok(None);
    };
    if store.edit_pending(id) {
        return Err(io::Error::new(io::ErrorKind::WouldBlock, "A message edit is being settled."));
    }
    let mut natives = Vec::new();
    if let Some(native) = context.state.get(rewind::SESSION)
        .or_else(|| context.state.get(rewind::LEGACY_SESSION))
        .and_then(Value::as_str)
    {
        if !plain_native_id(native) {
            eprintln!("Keeping the native OpenCode conversation of {id}: its ID isn't one of OpenCode's.");
        } else if store.native_id_is_shared(id, AgentKind::OpenCode, native).await? {
            eprintln!("Keeping the native OpenCode conversation of {id}: another session uses it.");
        } else {
            natives.push((native.to_owned(), false));
        }
    }
    match store.earlier_opencode(id).await {
        Ok(earlier) => natives.extend(earlier.into_iter().filter(|native| plain_native_id(native)).map(|native| (native, true))),
        Err(error) => eprintln!("Keeping the earlier native OpenCode conversations of {id}: {error}"),
    }
    Ok(Some((context.directory, natives)))
}

async fn delete_on(home: &Path, server: Option<&Server>, directory: &Path, native: &str, owner: Option<&str>) -> io::Result<()> {
    delete_on_using(home, directory, native, owner, async { server.ok_or_else(not_set_up)?.for_folder(directory, None).await?.use_it().await }).await
}

async fn delete_on_using(
    home: &Path, directory: &Path, native: &str, owner: Option<&str>,
    acquire: impl std::future::Future<Output=io::Result<server::Use>> + Send,
) -> io::Result<()> {
    if kuvo_store::home::read_native_opencode(home)?.is_some() {
        return kuvo_store::home::forget_native_opencode_session(home, native);
    }
    let root = home.to_owned();
    let id = native.to_owned();
    if !tokio::task::spawn_blocking(move || deletable_native(&root, &id)).await?? {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No native OpenCode row could be identified."));
    }
    let used = acquire.await?;
    if kuvo_store::home::read_native_opencode(home)?.is_some() {
        return kuvo_store::home::forget_native_opencode_session(home, native);
    }
    // The server might have been starting while its database was checked. Recheck after
    // acquiring it, before permitting a deletion against this native ID.
    let root = home.to_owned();
    let id = native.to_owned();
    if !tokio::task::spawn_blocking(move || deletable_native(&root, &id)).await?? {
        return Ok(());
    }
    delete_with(&used, directory, native, owner).await
}

fn plain_native_id(id: &str) -> bool {
    id.starts_with("ses_") && id.len() > 4 && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn plain_metadata(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points cannot be trusted as ordinary directories.
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        !meta.file_type().is_symlink()
    }
}

/// Confirm it is in this box's database. OpenCode may remove children with their
/// parent; never ask it to remove a still-present native child (e.g. a fork's).
fn deletable_native(home: &Path, id: &str) -> io::Result<bool> {
    use std::{fs, io::ErrorKind};
    let database = kuvo_store::home::opencode_database(home);
    let folder = database.parent().ok_or_else(|| io::Error::other("OpenCode has no database folder."))?;
    for directory in folder.ancestors().take(if database.starts_with(home) { 3 } else { 1 }) {
        match fs::symlink_metadata(directory) {
            Ok(meta) if meta.is_dir() && plain_metadata(&meta) => {},
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
            _ => return Err(io::Error::other("OpenCode's data folder isn't a plain directory.")),
        }
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut filename = database.as_os_str().to_os_string();
        filename.push(suffix);
        match fs::symlink_metadata(PathBuf::from(filename)) {
            Ok(meta) if meta.is_file() && plain_metadata(&meta) => {},
            Err(error) if error.kind() == ErrorKind::NotFound && suffix.is_empty() => return Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => {},
            Err(error) => return Err(error),
            _ => return Err(io::Error::other("OpenCode's database isn't a plain file.")),
        }
    }
    let db = rusqlite::Connection::open_with_flags(database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(2)).map_err(io::Error::other)?;
    let (known, children): (bool, bool) = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id=?1), EXISTS(SELECT 1 FROM session_v2 WHERE parent_id=?1)",
        [id], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(io::Error::other)?;
    if known && children {
        return Err(io::Error::other("OpenCode still has native children of this conversation."));
    }
    Ok(known)
}

async fn delete_with(used: &server::Use, directory: &Path, native: &str, owner: Option<&str>) -> io::Result<()> {
    let at = format!("api/session/{}", server::encode(native));
    match used.call(Method::GET, &at, None, Some(directory)).await {
        Ok(info) if info["data"]["id"].as_str() == Some(native) => {
            // (Kuvo makes each with the conversation it's for in its metadata, or under the same ID.)
            if let Some(owner) = owner
                && native != owner
                && info["data"]["metadata"]["kuvo"]["session"].as_str() != Some(owner)
            {
                return Err(io::Error::other("OpenCode does not say this earlier conversation was made for it."));
            }
        }
        Ok(_) => return Err(io::Error::other("OpenCode did not confirm the native ID.")),
        Err(failure) if failure.status == Some(404) => return Ok(()),
        Err(failure) => return Err(failure.into()),
    }
    match used.call(Method::DELETE, &at, None, Some(directory)).await {
        Ok(_) => Ok(()),
        Err(failure) if failure.status == Some(404) => Ok(()),
        Err(failure) => Err(failure.into()),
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
            if let Some(server) = &self.server
                && let Some(under) = carried::Under::of(turn)
            {
                thread::stop_left(server, &under).await;
                self.carried.finished(&turn.session, &under.first);
            } else {
                self.carried.ended(&turn.session);
            }
            Ok(())
        })
    }

    fn restore_background<'a>(&'a self, store: &'a crate::session_store::SessionStore) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            let root = self.home.root().to_owned();
            let left = tokio::task::spawn_blocking(move || shells::Left::read(&root)).await??;
            for shell in left {
                let session = shell.session.clone();
                let restore = async {
                    let Some(context) = store.context(&session, &self.provider).await? else {
                        shell.remove(self.home.root());
                        return Ok(());
                    };
                    self.open_thread(context).await?;
                    let thread = self.threads.lock().await.get(&session).cloned();
                    if let Some(thread) = thread {
                        thread.take_shell(shell).await?;
                    }
                    Ok::<_, io::Error>(())
                };
                if let Err(error) = restore.await {
                    eprintln!("Kuvo could not take up an OpenCode command in {session}: {error}");
                }
            }
            Ok(())
        })
    }

    fn carried_turns(&self) -> AdapterCall<'_, Vec<TurnNote>> {
        Box::pin(async { Ok(self.carried.all()) })
    }

    fn resume_turn<'a>(&'a self, note: &'a TurnNote) -> AdapterCall<'a, bool> {
        Box::pin(async move {
            let Some(under) = carried::Under::of(note) else { return Ok(false) };
            let server = self.server.as_ref().ok_or_else(not_set_up)?;
            let owner = if under.held { server.held().ok_or_else(not_set_up)? } else { server };
            let running = owner.adopted().await?;
            if !running {
                // The note predates the POST. With the old process gone,
                // leave the input to the line's ordinary receipt check.
                self.carried.finished(&note.session, &under.first);
            }
            Ok(running)
        })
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
#[cfg(test)]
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

    /// Removing OpenCode (#993) signs out of its providers only: never an integration's server's
    /// sign-in, a search key or GitHub for Work Queue; nothing while it lists none yet.
    #[test]
    fn signing_out_of_opencode_takes_only_its_providers_sign_ins() {
        let integrations = [
            json!({ "id": "anthropic" }), json!({ "id": "opencode-go" }),
            json!({ "id": "linear", "metadata": { "source": "mcp" } }),
            json!({ "id": "tavily" }), json!({ "id": "github-work-queue" }),
        ];
        assert_eq!(signed_out_providers(&integrations).unwrap(), ["anthropic", "opencode-go"]);
        assert!(signed_out_providers(&[]).is_err(), "none listed yet: said, never all taken");
    }

    // Stand-in native maker's HTTP API and a scratch database. The resident's exact
    // native-ID checks and request path are real, including the shared-child guard.
    #[tokio::test]
    async fn deleting_an_opencode_conversation_removes_only_its_native_row() {
        use hyper::{Request, Response, body::Incoming, service::service_fn};
        use http_body_util::Full;
        use std::convert::Infallible;
        use tokio::net::TcpListener;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("data/opencode");
        std::fs::create_dir_all(&folder).unwrap();
        let database = folder.join("opencode.db");
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE session_v2 (id TEXT PRIMARY KEY,parent_id TEXT);
            INSERT INTO session_v2 VALUES ('ses_delete',NULL),('ses_neighbor',NULL),
            ('ses_parent',NULL),('ses_child','ses_parent'),('ses_mismatch',NULL),
            ('ses_now',NULL),('ses_before',NULL),('ses_unclaimed',NULL),('ses_portableKept',NULL);").unwrap();
        let store = crate::session_store::SessionStore::new(home.path().join("agents/sessions"));
        for (id, native) in [
            ("ses_portableA", "ses_delete"), ("ses_portableB", "ses_delete"),
            ("ses_portableParent", "ses_parent"), ("ses_portableMissing", "ses_missing"),
            ("ses_portableMismatch", "ses_mismatch"),
        ] {
            let info = json!({"id":id,"location":{"directory":home.path()},
                "title":id,"model":{"providerID":"opencode-agent","id":"fixture"},
                "time":{"created":1,"updated":1}});
            store.create(info.as_object().unwrap().clone()).await.unwrap();
            store.save_imported_state(id, AgentKind::OpenCode.provider(),
                json!({"opencodeSession":native}).as_object().unwrap().clone()).await.unwrap();
        }
        // One that started fresh: OpenCode says one of those before was made for it, another says
        // nothing, and another is a conversation here of its own.
        for id in ["ses_portableFresh", "ses_portableKept"] {
            let info = json!({"id":id,"location":{"directory":home.path()},
                "time":{"created":1,"updated":1}});
            store.create(info.as_object().unwrap().clone()).await.unwrap();
        }
        for native in ["ses_unclaimed", "ses_portableKept", "ses_before", "ses_now"] {
            assert!(store.save_fresh_state("ses_portableFresh", AgentKind::OpenCode.provider(),
                json!({"opencodeSession":native}).as_object().unwrap().clone()).await.unwrap());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let maker = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let database = database.clone();
                let service = service_fn(move |request: Request<Incoming>| {
                    let database = database.clone();
                    async move {
                        let native = request.uri().path().strip_prefix("/api/session/").unwrap();
                        let db = rusqlite::Connection::open(database).unwrap();
                        let answer = if request.method() == Method::GET && native == "ses_mismatch" {
                            json!({"data":{"id":"ses_neighbor"}})
                        } else if request.method() == Method::GET {
                            let made_for = (native == "ses_before").then_some("ses_portableFresh");
                            json!({"data":{"id":native,"metadata":{"kuvo":{"session":made_for}}}})
                        } else {
                            assert_eq!(request.method(), Method::DELETE);
                            db.execute("DELETE FROM session_v2 WHERE id=?1", [native]).unwrap();
                            json!({"data":{}})
                        };
                        Ok::<_, Infallible>(Response::new(Full::new(hyper::body::Bytes::from(answer.to_string()))))
                    }
                });
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
                });
            }
        });
        let server = Server::new(home.path(), OpenCodeProgram {
            executable: home.path().join("unused-opencode"),
            env: Default::default(),
        });
        let server = &server;
        let delete = |id| {
            store.delete_with_native(id, delete_native_using(&store, home.path(), id,
                move |_| async move { Ok(server::Use::test_http(server.clone(), port)) }))
        };
        // Both portable sessions reference the same native row. Serializing the lookup
        // and retire means the second deletion sees the first no longer referencing it.
        let (a, b) = tokio::join!(delete("ses_portableA"), delete("ses_portableB"));
        assert!(a.unwrap() && b.unwrap());
        for id in ["ses_portableParent", "ses_portableMissing", "ses_portableMismatch", "ses_portableFresh"] {
            assert!(delete(id).await.unwrap());
            assert!(store.read(id).await.unwrap().is_none());
        }
        assert!(store.read("ses_portableA").await.unwrap().is_none());
        assert!(store.read("ses_portableB").await.unwrap().is_none());
        let mut query = db.prepare("SELECT id FROM session_v2 ORDER BY id").unwrap();
        let remaining: Vec<String> = query.query_map([], |row| row.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
        assert_eq!(remaining, ["ses_child", "ses_mismatch", "ses_neighbor", "ses_parent", "ses_portableKept", "ses_unclaimed"]);
        maker.abort();
        let _ = maker.await;
    }

    // Turned off, with no box to follow, nothing of a turn is left for one, even one it still
    // takes for running (its turn not yet told its server stopped): the next start would take it
    // up on a server that never tells its end. Making way for a next box, it's left.
    #[tokio::test]
    async fn stopping_for_good_leaves_no_turns_for_a_next_box() {
        let scratch = tempfile::tempdir().unwrap();
        let home = Home::new(scratch.path().to_owned()).unwrap();
        let folder = home.run().join("agents/opencode");
        let notes = folder.join("turns.json");
        let agent = |server: &Server| OpenCode {
            home: home.clone(),
            provider: "opencode-agent".into(),
            server: Some(server.clone()),
            feed: None,
            threads: Mutex::default(),
            carried: Arc::new(carried::Carried::load(&folder)),
            places: None,
        };
        let running = |agent: &OpenCode| agent.carried.begun(&carried::Under {
            session: "ses_run".into(),
            turn: "turn_1".into(),
            native: "ses_run".into(),
            directory: scratch.path().to_string_lossy().into_owned(),
            held: false,
            first: "msg_1".into(),
            sent: vec!["msg_1".into()],
            compact: false,
            children: vec![],
        });
        let program = || OpenCodeProgram { executable: scratch.path().join("unused-opencode"), env: Default::default() };

        let replaced = Server::new(scratch.path(), program());
        let making_way = agent(&replaced);
        running(&making_way).unwrap();
        making_way.prepare_replacement().await.unwrap();
        assert!(notes.is_file(), "left for the next box");

        let record = folder.join("server.json");
        std::fs::create_dir(&record).unwrap();
        let reading = Server::new(scratch.path(), program());
        let next = agent(&reading);
        let pending = next.carried_turns().await.unwrap();
        assert!(next.resume_turn(&pending[0]).await.is_err());
        assert_eq!(carried::Carried::load(&folder).all().len(), 1, "read error lost the live journal");
        assert_eq!(pending.len(), 1, "the conversation must wait for its own server");
        std::fs::remove_dir(record).unwrap();
        assert!(!next.resume_turn(&pending[0]).await.unwrap(), "now it is known gone");
        assert!(carried::Carried::load(&folder).all().is_empty());

        let ended = Server::new(scratch.path(), program());
        let stopping = agent(&ended);
        running(&stopping).unwrap();
        // (One left earlier goes too.)
        stopping.carried.keep().unwrap();
        ended.end().await;
        stopping.prepare_replacement().await.unwrap();
        assert!(!notes.exists(), "nothing left for a next box that doesn't come");
    }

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
