//! Settings pages are projections of the computer's own routes. Changes to a
//! section run in order, against the revision of the affected row or form.
mod activity;
mod advanced;
mod agents;
mod app;
mod archived;
pub use app::{AppSettings, PAGE as APP_PAGE};
mod by_agents;
pub(crate) use by_agents::is_instructions;
pub use by_agents::{AgentSettings, Asked, Did, Step, Wanted, is_app};
mod claude;
mod computer;
pub(crate) use computer::open_on_screen;
mod every_account;
mod everywhere;
mod from_others;
pub use from_others::{Computer, Elsewhere, Stands, about_the_app, draft};
mod kit;
mod mcp;
mod mcp_sign_in;
mod model_settings;
pub use model_settings::CheckAccounts;
mod new_sessions;
mod pages;
mod permissions;
mod proposed;
mod removal;
pub use removal::while_stopped as removal_while_stopped;
mod search;
mod sizes;
mod skills;
mod storage;
mod tabs;
mod updates;
mod vault;
mod worktrees;

use std::{collections::BTreeMap, io, path::PathBuf, sync::Arc, time::Duration};

use http::{Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_protocol::{JsonStatus, RouteSpec, check_shape, routes::*};
use kuvo_server::{
    Access, DispatchRequest, Dispatcher, JsonLine, Refusal, Registry, RouteCall, RouteReply,
};
use kuvo_setup::SetupHandle;
use serde_json::{Value, json};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

use crate::config::CHANGED_SINCE;
use kit::*;
use kuvo_protocol::settings_pages::marks::{Marked, asks, does, elsewhere, never, requested};

/// The resident serves the pages, the vault's forms. Your Servers'
/// sign-ins are its flows (`settings.flows`, advertised with the box's routes).
pub const FEATURES: &[&str] = &["settings", "settings.tabs", "settings.room", "settings.away", "settings.app", "settings.vault", "claude-code", "remove-kuvo", "remove-kuvo.page"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Clock,
    Instructions,
    Conversations,
    Activity,
    Worktrees,
    Browser,
    Archived,
    NewSessions,
    Storage,
    Permissions,
    Away,
    EveryAccount,
    Updates,
    Computer,
    Agents,
    Vault,
    Mcp,
    Skills,
    Advanced,
    Accounts,
    Models,
    Usage,
}

impl Section {
    const ALL: [Self; 22] = [
        Self::Clock,
        Self::Instructions,
        Self::Activity,
        Self::Conversations,
        Self::Permissions,
        Self::Browser,
        Self::Computer,
        Self::Worktrees,
        Self::Storage,
        Self::Archived,
        Self::NewSessions,
        Self::Agents,
        Self::Vault,
        Self::Mcp,
        Self::Skills,
        Self::Advanced,
        Self::Accounts,
        Self::Models,
        Self::Usage,
        Self::EveryAccount,
        Self::Updates,
        Self::Away,
    ];

    /// Which of this computer's settings its page shows.
    fn chosen(self) -> &'static [&'static str] {
        use kuvo_store::settings_store::{AGENT_UPDATES, APPROVAL, BROWSER, NEW_SESSIONS, SETTINGS, SETUP_CHOICES, UPDATES, WORK};
        // (`SETUP_CHOICES`: who changed a choice, and what waits for the main computer.)
        match self {
            Self::NewSessions => &[SETTINGS, NEW_SESSIONS, SETUP_CHOICES],
            Self::Permissions => &[SETTINGS, APPROVAL, SETUP_CHOICES],
            Self::Worktrees => &[WORK],
            Self::Computer => &[WORK, APPROVAL, SETUP_CHOICES],
            Self::Updates => &[UPDATES, AGENT_UPDATES, SETUP_CHOICES],
            Self::Browser => &[BROWSER, SETUP_CHOICES],
            Self::Models | Self::Agents => &[SETTINGS, SETUP_CHOICES],
            Self::Storage | Self::Mcp | Self::Skills => &[SETTINGS],
            Self::Away => &[SETUP_CHOICES],
            _ => &[],
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::Instructions => "instructions",
            Self::Conversations => "conversations",
            Self::Activity => "activity",
            Self::Worktrees => "worktrees",
            Self::Browser => "browser",
            Self::Archived => "archived",
            Self::NewSessions => "new-sessions",
            Self::Storage => "storage",
            Self::Permissions => "permissions",
            Self::Away => "away",
            Self::EveryAccount => "every-account",
            Self::Updates => "updates",
            Self::Computer => "computer",
            Self::Agents => "agents",
            Self::Vault => "vault",
            Self::Mcp => "mcp",
            Self::Skills => "skills",
            Self::Advanced => "advanced",
            Self::Accounts => "accounts",
            Self::Models => "models",
            Self::Usage => "usage",
        }
    }

    fn parse(id: &str) -> Result<Self, Refusal> {
        Self::ALL.into_iter().find(|s| s.id() == id).ok_or_else(|| {
            refused(
                StatusCode::NOT_FOUND,
                "This computer has no settings by that name.",
            )
        })
    }
}

struct Settings {
    browser: watch::Receiver<Option<kuvo_protocol::settings_pages::computer::UnprotectedBrowser>>,
    tabs: tabs::Reads,
    home: PathBuf,
    account: PathBuf,
    setup: SetupHandle,
    /// The display settings the activity card's switches are kept with.
    usage: crate::usage::settings::Service,
    vault: Arc<crate::vault::Resident>,
    peers: kuvo_peers::setup_lists::Reader,
    /// Asks your other computers at once, for what's done to an account there.
    memory: kuvo_peers::memory_read::Handle,
    engine: kuvo_engine::Engine,
    sessions: kuvo_engine::LocalSessions,
    agent_feed: Option<kuvo_agents::feed::Feed>,
    /// The next prompts suggested here; none where no coding agents run.
    suggestions: Option<kuvo_agents::suggestions::Suggestions>,
    watches: WatchHub,
    archive_forward: Arc<dyn ArchiveForward>,
    turns: [Mutex<()>; Section::ALL.len()],
    changed: watch::Sender<u64>,
    worktrees: crate::git::Worktrees,
    artifacts: crate::artifacts::ArtifactStore,
    old_sessions: storage::Lookup,
    measurement: Arc<sizes::Measurement>,
    /// Your Servers' sign-ins under way, and those that ended a moment ago.
    mcp_sign_ins: mcp_sign_in::SignIns,
    /// Removing Kuvo from this computer, where it was asked (`removal.rs`).
    removal: removal::Standing,
    /// Local account slots to keep visible read-only during a restart.
    last_agents: std::sync::Mutex<Vec<Value>>,
    account_rows: every_account::Recent,
    /// This Mac's screen, where Open System Settings asked from another computer opens its pane.
    screen: Arc<dyn crate::mac_permissions::Screen>,
    /// The permissions whose pane was opened on this Mac's screen just now, and when.
    opened: computer::Opened,
}

impl Settings {
    /// A followed settings page owns only the file watches and events it needs. Files written by
    /// a different route or an external editor count too; an idle page never re-reads them.
    fn watch_files(&self, section: Section, set: &mut FileSet) {
        let paths = match section {
            Section::Clock => vec![],
            Section::Instructions => vec![kuvo_store::your_instructions::FILE],
            Section::Conversations => vec!["box/conversation-compaction.json", kuvo_agents::session_view::BOTS_FILE, kuvo_agents::session_view::SESSIONS_FILE],
            Section::Activity => vec![],
            Section::Away => vec![],
            Section::Permissions => vec![kuvo_store::asked::FILE],
            Section::Advanced | Section::Accounts | Section::EveryAccount => vec![],
            Section::Updates => updates::FILES.to_vec(),
            Section::Models => vec!["run/engine.json", kuvo_store::subagents::FILE],
            Section::Usage => vec![],
            Section::NewSessions => vec!["run/engine.json"],
            Section::Agents => vec!["run/engine.json", kuvo_store::subagents::FILE],
            Section::Browser | Section::Worktrees => vec![],
            Section::Storage => vec!["box/projects.json", "run/storage-sizes.json"],
            Section::Computer => vec!["run/permissions.json"],
            Section::Archived => vec!["run/stopped", "run/engine.json"],
            // (`vault.db` says itself when it changes: `Resident::changes`.)
            Section::Vault => vec![
                "box/vault/items.json",
                "box/vault/grants.json",
                "box/vault/paused.json",
                "box/vault/activity.jsonl",
                "box/vault/key.json",
            ],
            Section::Mcp => vec![
                "box/marketplace/standalone-v1.json",
                "box/vault/items.json",
                "run/engine.json",
            ],
            Section::Skills => vec![
                "box/marketplace/standalone-v1.json",
                "box/marketplace/removed-skills.json",
            ],
        };
        let mut files = paths
            .into_iter()
            .map(|path| self.home.join(path))
            .collect::<Vec<_>>();
        let mut folders = Vec::new();
        if matches!(section, Section::Activity | Section::Usage | Section::Models) {
            // (What's kept with them here, where this computer has no setup.)
            files.push(self.usage.file().to_owned());
        }
        if section == Section::Agents {
            folders.push((self.account.join(".claude/agents"), false));
        }
        if section == Section::Archived {
            folders.push((self.home.join("run/moves"), false));
        }
        if section == Section::Vault {
            let bots = self.home.join("bots");
            folders.push((bots.clone(), false));
            for entry in std::fs::read_dir(bots).into_iter().flatten().flatten() {
                files.push(entry.path().join("bot.json"));
            }
        }
        if section == Section::Skills {
            let store = crate::skills::store::SkillStore::for_home(&self.home, &self.account);
            folders.extend([
                (store.skills_dir, true),
                (store.trash_dir, false),
                (self.account.join(".claude/skills"), true),
            ]);
        }
        set.set_targets(files, folders);
    }
}

async fn watched<T: Clone>(source: &mut Option<watch::Receiver<T>>) {
    if let Some(r) = source {
        if r.changed().await.is_ok() {
            return;
        }
        *source = None;
    }
    std::future::pending().await
}
async fn agent_events(
    source: &mut Option<tokio::sync::broadcast::Receiver<kuvo_agents::feed::FeedEvent>>,
) {
    if let Some(r) = source {
        loop {
            match r.recv().await {
                Ok(event)
                    if event.kind.starts_with("model.")
                        || event.kind.starts_with("integration.")
                        || event.kind == "kuvo.agent.account.changed" =>
                {
                    return;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
        *source = None;
    }
    std::future::pending().await
}

#[derive(Clone)]
struct Context {
    settings: Arc<Settings>,
    dispatcher: Dispatcher,
    request: DispatchRequest,
    cancel: CancellationToken,
    receipts: Arc<std::sync::Mutex<Vec<String>>>,
    /// A flow this request started, so its client can prepare the browser return.
    started_flow: Arc<std::sync::Mutex<Option<String>>>,
    /// What this request leads on to, as the page answers it (`nextAction`).
    next: Arc<std::sync::Mutex<Option<Value>>>,
    vault_client: Arc<tokio::sync::OnceCell<Option<crate::vault::VerifiedVaultClient>>>,
    quiet: bool,
    /// Read for a search (`search.rs`): Storage starts no measuring and lists no sessions, and the
    /// Vault reads no activity.
    searching: bool,
    /// One read for the revision check and the local action it authorizes, never for the reply.
    checked_accounts: Option<Arc<Value>>,
    parts: Option<Arc<tabs::Parts>>,
    refresh: bool,
    vault_action: Option<vault::Needs>,
    whole_tab: bool,
    /// Asked by an agent's tool (`by_agents.rs`): a search leaves the Vault out, and a change to
    /// usage settings the main computer doesn't answer for is still made once it has it.
    for_agent: bool,
    /// The request a person said yes to a card with: the change is made as theirs (`asker`).
    person: Option<DispatchRequest>,
}

impl Context {
    fn new<T>(settings: Arc<Settings>, call: &RouteCall<T>) -> Self {
        Self::with_request(
            settings,
            call.dispatcher(),
            call.request.clone(),
            call.cancel.clone(),
        )
    }

    fn with_request(
        settings: Arc<Settings>,
        dispatcher: Dispatcher,
        request: DispatchRequest,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            settings,
            dispatcher,
            request,
            cancel,
            receipts: Default::default(),
            started_flow: Default::default(),
            next: Default::default(),
            vault_client: Default::default(),
            quiet: false,
            searching: false,
            checked_accounts: None,
            parts: None,
            refresh: true,
            vault_action: None,
            whole_tab: false,
            for_agent: false,
            person: None,
        }
    }

    /// Whose request a change is: the person's yes on a card, else what asked for the page.
    fn asker(&self) -> &DispatchRequest {
        self.person.as_ref().unwrap_or(&self.request)
    }

    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Refusal> {
        self.ask_with(method, path, body, http::Extensions::new()).await
    }

    async fn ask_with(&self, method: Method, path: &str, body: Option<Value>, mut extensions: http::Extensions) -> Result<Value, Refusal> {
        let receipt = method == Method::PATCH && path == "kuvo/config";
        let request = DispatchRequest {
            method,
            path: if receipt {
                format!("{path}?receipt=1")
            } else {
                path.to_owned()
            },
            headers: Default::default(),
            body: body
                .map(|body| serde_json::to_vec(&body).expect("JSON value").into())
                .unwrap_or_default(),
            caller: self.asker().caller.clone(),
        };
        if path.starts_with("kuvo/vault") {
            let client = self
                .vault_client
                .get_or_init(|| async {
                    let vault = self.settings.vault.clone();
                    let request = self.request.clone();
                    vault.settings_client(&request).await.ok()
                })
                .await;
            let Some(client) = client else {
                return Err(refused(
                    StatusCode::FORBIDDEN,
                    "Only the Kuvo app can do this.",
                ));
            };
            extensions.insert(client.clone());
        }
        // The only non-GET detail is Storage's preview of what a deletion would
        // include. The actual deletion, and a client POST, still count as work.
        if matches!(self.request.method, Method::GET | Method::HEAD)
            && (request.method == Method::GET || request.method == Method::POST && path == "kuvo/sessions/deletes")
        {
            extensions.insert(kuvo_server::SettingsRead);
        }
        let reply = self
            .dispatcher
            .dispatch_scoped(request, self.cancel.child_token(), extensions)
            .await;
        let status = reply.status;
        let bytes = reply
            .body
            .collect()
            .await
            .map_err(|e| refused(StatusCode::BAD_GATEWAY, e.to_string()))?
            .to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        if status.is_success() {
            if receipt {
                self.receipts.lock().expect("receipts").extend(
                    body["configChanges"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
                return Ok(body.get("settings").cloned().unwrap_or(body));
            }
            Ok(body)
        } else {
            Err(Refusal::json(status, body))
        }
    }

    async fn engine_get(&self, route: &str) -> Option<Value> {
        let mut answer = self
            .settings
            .engine
            .call_passive(Method::GET, route, Duration::from_secs(5))
            .await
            .ok()?;
        if let Some(data) = answer.get_mut("data").filter(|data| !data.is_null()) {
            return Some(data.take());
        }
        Some(answer)
    }

    async fn read(&self, section: Section) -> Value {
        everywhere::dressed(self, section, pages::read(self, section).await).await
    }

    async fn change(
        &self,
        section: Section,
        row: &Value,
        body: &Value,
    ) -> Result<Option<Value>, Refusal> {
        pages::change(self, section, row, body).await
    }
}

fn refused(status: StatusCode, message: impl Into<String>) -> Refusal {
    Refusal::new(status, message)
}
fn bad(message: impl Into<String>) -> Refusal {
    refused(StatusCode::BAD_REQUEST, message)
}
fn missing(message: impl Into<String>) -> Refusal {
    refused(StatusCode::NOT_FOUND, message)
}
fn stale(page: Value) -> Refusal {
    Refusal::json(
        StatusCode::CONFLICT,
        json!({"message":CHANGED_SINCE,"page":page}),
    )
}
fn no_action() -> Refusal {
    missing("That isn't something it does.")
}

fn decoded(part: Option<&str>) -> String {
    percent_encoding::percent_decode_str(part.unwrap_or_default())
        .decode_utf8()
        .map(|v| v.into_owned())
        .unwrap_or_default()
}

fn body<R: RouteSpec>(bytes: &[u8], message: &str) -> Result<Value, Refusal> {
    let body: Value = serde_json::from_slice(bytes).unwrap_or_default();
    if R::ROUTE
        .body
        .is_some_and(|shape| check_shape(shape, Some(&body)).is_ok())
    {
        Ok(body)
    } else {
        Err(bad(message))
    }
}

fn decode_or<T: serde::de::DeserializeOwned>(bytes: &[u8], fallback: Value) -> Result<T, Refusal> {
    serde_json::from_slice(bytes)
        .or_else(|_| serde_json::from_value(fallback))
        .map_err(|_| bad("Send a valid request body."))
}

fn typed<R: JsonStatus<200>>(value: Value) -> RouteReply<R> {
    RouteReply::json_as_kept::<200>(value)
}

/// A change made from another computer on data that's since changed there (#994): the page
/// comes back as it is now, saying where it was updated from. (From this computer's own app, the
/// words stay as they were.)
async fn worded(ctx: &Context, error: Refusal) -> Refusal {
    if error.status() != StatusCode::CONFLICT {
        return error;
    }
    let bytes = match error.reply().body.collect().await {
        Ok(bytes) => bytes.to_bytes(),
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    let mut value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if refreshed(&value, pages::from_here(ctx)) {
        value["message"] = json!(updated_from(&pages::computer_title(ctx).await));
    }
    Refusal::json(StatusCode::CONFLICT, value)
}

/// A refusal of a change made on old data, with the page as it is now, asked from another
/// computer's app: it says where the page was updated from.
fn refreshed(refusal: &Value, from_here: bool) -> bool {
    !from_here && refusal.get("page").is_some() && refusal["message"] == CHANGED_SINCE
}

fn updated_from(name: &str) -> String {
    format!("Updated from {name} — check and try again")
}

#[cfg(test)]
mod refreshed_tests {
    use super::*;

    #[test]
    fn a_change_on_old_data_from_another_computer_says_where_the_page_was_updated_from() {
        let stale = json!({"message": CHANGED_SINCE, "page": {"id": "browser"}});
        assert!(refreshed(&stale, false));
        assert_eq!(updated_from("studio-mini"), "Updated from studio-mini — check and try again");
        // (This computer's own app keeps the words it had; a refusal without the page is another.)
        assert!(!refreshed(&stale, true));
        assert!(!refreshed(&json!({"message": CHANGED_SINCE}), false));
        assert!(!refreshed(&json!({"message": "No.", "page": {}}), false));
    }
}

async fn mutate(
    ctx: Context,
    section: Section,
    id: String,
    action_id: Option<String>,
    given: Value,
) -> Result<Value, Refusal> {
    let account_action = (section == Section::Accounts).then(|| match action_id.as_deref() {
        Some("disconnect") => "Disconnect",
        Some("signOut") => "Sign out",
        Some("install") => "Install",
        Some("update") => "Update",
        Some("rename") => "Rename",
        Some("remove") => "Remove",
        _ => "Change",
    });
    match changed(&ctx, section, id, action_id, given).await.inspect_err(|error| {
        if let Some(action) = account_action {
            eprintln!("Accounts {action} failed (HTTP {}).", error.status().as_u16());
        }
    }) {
        Ok(page) => Ok(page),
        Err(error) => Err(worded(&ctx, error).await),
    }
}

async fn changed(
    ctx: &Context,
    section: Section,
    id: String,
    action_id: Option<String>,
    given: Value,
) -> Result<Value, Refusal> {
    let mut ctx = ctx.clone();
    if section == Section::Vault {
        ctx.vault_action = Some(vault::Needs::for_row(&id,action_id.as_deref(),&given["values"]));
    }
    // The old Accounts page and the shared one change the same local accounts.
    let turn = if section == Section::Accounts { Section::EveryAccount } else { section };
    let settings = ctx.settings.clone();
    let _turn = settings.turns[turn as usize].lock().await;
    let targets = model_settings::check_for_change(&mut ctx, section, &id, action_id.as_deref(), &given["was"]).await?;
    let page = ctx.read(section).await;
    let row = find_row(&page, &id);
    if let Some(action @ ("signOut" | "disconnect" | "remove")) = action_id.as_deref()
        && let Some(on) = targets
        && row.is_none_or(|row| find_action(row, action).is_none())
        && every_account::already_out(&ctx, &on, action, &page)?
    {
        ctx.checked_accounts = None;
        return Ok(ctx.read(section).await);
    }
    let row = row.ok_or_else(|| missing("That isn't on this page now."))?;
    let action = action_id.as_deref().and_then(|id| find_action(row, id));
    if !still_as_read(row, action_id.as_deref(), &given["was"]) {
        return Err(stale(page));
    }
    let changed = if action_id.is_some() {
        let action = action.ok_or_else(no_action)?;
        if action.get("opens").is_some() {
            return Err(bad("That opens a page: open it in the app."));
        }
        if let Some(why) = why_not(action).or_else(|| action_id.as_deref().and_then(|id| kit::why_not_its_menu(row, id))) {
            return Err(refused(StatusCode::FORBIDDEN, why));
        }
        // A private, read-only action. Never publish its result on a settings feed.
        if section == Section::Advanced && id == "logs-folder" && action["id"] == "show" {
            let mut answer = page;
            answer["diagnosticLogs"] = json!(advanced::logs(&ctx).await?);
            return Ok(answer);
        }
        if action.get("form").is_some() && !given["values"].is_object() {
            return Err(bad("Fill in its form (values)."));
        }
        pages::act(&ctx, section, row, action, &given["values"])
            .await
            .map(|()| None)
    } else {
        if row.get("can").is_none() {
            return Err(bad("That isn't something to change."));
        }
        if let Some(why) = why_not(row) {
            return Err(refused(StatusCode::FORBIDDEN, why));
        }
        let rule: Rule = serde_json::from_value(row.clone())
            .map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        rule.fits(&given["value"]).map_err(bad)?;
        ctx.change(section, row, &given).await
    };
    ctx.checked_accounts = None;
    let changed = match changed {
        Ok(changed) => changed,
        Err(error) => {
            let reply = error.reply();
            let status = reply.status;
            let bytes = reply
                .body
                .collect()
                .await
                .map_err(|e| refused(StatusCode::BAD_GATEWAY, e.to_string()))?
                .to_bytes();
            let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            if status == StatusCode::CONFLICT
                && value["message"] == CHANGED_SINCE
                && value.get("page").is_none()
            {
                return Err(stale(ctx.read(section).await));
            }
            return Err(Refusal::json(status, value));
        }
    };
    ctx.settings.changed.send_modify(|n| *n = n.wrapping_add(1));
    let mut page = match changed {
        Some(page) => page,
        None => ctx.read(section).await,
    };
    // Installation can lead into a sign-in, but only when the newly read row offers it.
    if section == Section::Accounts && action_id.as_deref() == Some("install") {
        let next = find_row(&page, &id).and_then(|row| row["actions"].as_array()).and_then(|actions| {
            actions.iter().find(|action| action["id"] == "signIn" && action["accountAction"].is_object())
        }).and_then(|action| action["id"].as_str()).map(str::to_owned);
        if let Some(action) = next {
            page["nextAction"] = json!({"row":id,"action":action});
        }
    }
    if let Some(next) = ctx.next.lock().expect("what's next").take() {
        page["nextAction"] = next;
    }
    let receipts = ctx.receipts.lock().expect("receipts");
    if !receipts.is_empty() {
        page["configChanges"] = json!(*receipts);
    }
    if let Some(flow) = ctx.started_flow.lock().expect("started flow").as_ref() {
        page["startedFlow"] = json!(flow);
    }
    Ok(page)
}

/// The existing authenticated owner-write transport, shared with the Work Queue.
pub trait ArchiveForward: Send + Sync {
    fn write<'a>(
        &'a self,
        peer: [u8; 32],
        computer: Value,
        session: &'a str,
        action: &'a str,
        revision: &'a str,
        request: &'a kuvo_server::DispatchRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Refusal>> + Send + 'a>>;
}

#[derive(Clone)]
pub struct ArchiveHandle(Arc<Settings>);
impl ArchiveHandle {
    /// These pages for the agents' tools.
    pub fn for_agents(&self, app: AppSettings) -> AgentSettings {
        AgentSettings::new(self.0.clone(), app)
    }

    fn local_context(&self, dispatcher: Dispatcher) -> Context {
        Context::with_request(
            self.0.clone(),
            dispatcher,
            DispatchRequest {
                method: Method::GET,
                path: "kuvo/settings/archived".into(),
                headers: Default::default(),
                body: Default::default(),
                caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http {
                    origin: kuvo_server::LocalOrigin::Direct,
                    internal: true,
                }),
            },
            CancellationToken::new(),
        )
    }

    pub async fn snapshot(
        &self,
        dispatcher: Dispatcher,
    ) -> Option<kuvo_peers::setup_lists::Archives> {
        let ctx = self.local_context(dispatcher);
        let page = archived::read_here(&ctx).await.ok()?;
        serde_json::from_value(json!({"groups":page["groups"]})).ok()
    }

    /// Called only by the peer owner-write handler after it has verified its sender and ownership.
    pub async fn owner_action(
        &self,
        dispatcher: Dispatcher,
        session: &str,
        action: &str,
        revision: &str,
    ) -> Result<Value, Refusal> {
        let ctx = self.local_context(dispatcher);
        let _turn = ctx.settings.turns[Section::Archived as usize].lock().await;
        let page = archived::read_here(&ctx).await?;
        let id = if action == "delete-all" {
            "delete-all".into()
        } else {
            format!("session-{session}")
        };
        let changed = || refused(StatusCode::CONFLICT, CHANGED_SINCE);
        let row = find_row(&page, &id).ok_or_else(changed)?;
        let selected = find_action(row, action).ok_or_else(changed)?;
        if row["revision"] != revision
            || (action == "delete-all" && row["value"][0]["id"] != session)
        {
            return Err(changed());
        }
        if let Some(why) = why_not(selected) {
            return Err(refused(StatusCode::FORBIDDEN, why));
        }
        archived::act(&ctx, row, selected).await?;
        ctx.settings.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(json!({}))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn register(
    routes: &mut Registry,
    home: PathBuf,
    account: PathBuf,
    setup: SetupHandle,
    usage: crate::usage::settings::Service,
    is_mac: bool,
    vault: Arc<crate::vault::Resident>,
    peers: kuvo_peers::setup_lists::Reader,
    memory: kuvo_peers::memory_read::Handle,
    engine: kuvo_engine::Engine,
    sessions: kuvo_engine::LocalSessions,
    agent_feed: Option<kuvo_agents::feed::Feed>,
    suggestions: Option<kuvo_agents::suggestions::Suggestions>,
    archive_forward: Arc<dyn ArchiveForward>,
    worktrees: crate::git::Worktrees,
    artifacts: crate::artifacts::ArtifactStore,
    browser: watch::Receiver<Option<kuvo_protocol::settings_pages::computer::UnprotectedBrowser>>,
) -> ArchiveHandle {
    claude::register(routes, home.clone(), account.clone(), is_mac);
    let settings = Arc::new(Settings {
        browser,
        tabs: Default::default(),
        home,
        account,
        setup,
        usage,
        vault,
        peers,
        memory,
        engine,
        sessions,
        agent_feed,
        suggestions,
        watches: WatchHub::default(),
        archive_forward,
        turns: std::array::from_fn(|_| Mutex::new(())),
        changed: watch::channel(0).0,
        worktrees,
        artifacts,
        old_sessions: storage::Lookup::default(),
        measurement: Arc::new(sizes::Measurement::default()),
        mcp_sign_ins: Default::default(),
        removal: Default::default(),
        last_agents: Default::default(),
        account_rows: Default::default(),
        screen: crate::mac_permissions::screen(),
        opened: Default::default(),
    });
    // COMPAT(2027-03-11): Old clients may still request the removed model-list API.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    routes.retire(
        |path| path == "kuvo/agents/api/kuvo/auto" || path.starts_with("kuvo/agents/api/kuvo/auto/"),
        "This model-list feature is no longer available.",
    );
    let state = settings.clone();
    routes.register::<get_kuvo_removal::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move { Ok(RouteReply::json_as_kept::<200>(removal::describe(&ctx).await)) }
    });
    let state = settings.clone();
    routes.register_decoded::<post_kuvo_removal::Spec, _, _, _>(
        Access::DesktopOrPaired,
        |bytes| decode_or(bytes, json!({})),
        move |call| {
            let ctx = Context::new(state.clone(), &call);
            async move {
                let given = body::<post_kuvo_removal::Spec>(&call.request.body, "Send the choice: keep or all.")?;
                Ok(RouteReply::json_as_kept::<202>(removal::remove(&ctx, &given).await?))
            }
        },
    );
    tabs::register(routes, settings.clone());
    let state = settings.clone();
    routes.register::<get_kuvo_settings::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move {
            let _read = kuvo_os::rental::enter_quiet().map_err(kuvo_server::rental_refusal)?;
            let mut sections = pages::sections(&ctx).await;
            // With `q`, also what's found on its pages (`search.rs`).
            let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
            if let Some((_, words)) = form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "q") {
                sections["found"] = json!(search::found(&ctx, &sections, &words).await);
            }
            Ok(typed(sections))
        }
    });
    // COMPAT(2027-03-11): (since 2026-12-10) pre-tab clients read and follow individual sections.
    // Goes when no supported client follows individual section routes.
    let state = settings.clone();
    routes.register::<get_kuvo_settings_section::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move {
            let section = Section::parse(&decoded(call.param("section")))?;
            let _read = kuvo_os::rental::enter_quiet().map_err(kuvo_server::rental_refusal)?;
            // (Asked to look again, as a model choice opens: the lists are read anew first.)
            let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
            let refresh = form_urlencoded::parse(query.as_bytes()).any(|(key, value)| key == "refresh-models" && value == "1");
            if refresh && matches!(section, Section::Agents | Section::Models) {
                ctx.settings.engine.refresh_settings_models(true).await;
            }
            Ok(typed(ctx.read(section).await))
        }
    });
    let state = settings.clone();
    routes.register::<get_kuvo_settings_section_events::Spec, _, _>(Access::Any, move |call| {
        let ctx = Context::new(state.clone(), &call);
        async move {
            let section = Section::parse(&decoded(call.param("section")))?;
            let mut changed = ctx.settings.changed.subscribe();
            let mut files = FileSet::new(ctx.settings.watches.clone());
            let mut chosen = kuvo_store::settings_store::changes(&ctx.settings.home, section.chosen());
            let mut peer = (everywhere::SHARED.contains(&section) || matches!(section, Section::Archived | Section::Computer | Section::Vault | Section::Away | Section::EveryAccount)).then(|| ctx.settings.peers.clone());
            let mut setup = matches!(section, Section::Clock | Section::Instructions | Section::Activity | Section::Usage | Section::Models | Section::Archived | Section::Computer | Section::Mcp | Section::Away).then(|| ctx.settings.setup.clone());
            let mut sessions = matches!(section, Section::Archived | Section::Worktrees | Section::Storage).then(|| ctx.settings.sessions.clone());
            let mut engine = matches!(section, Section::Agents | Section::Worktrees | Section::Mcp).then(|| ctx.settings.engine.states());
            let mut agent = matches!(section, Section::Accounts | Section::EveryAccount | Section::Updates | Section::Permissions | Section::Models | Section::Agents | Section::NewSessions).then(|| ctx.settings.agent_feed.as_ref().map(|feed| feed.subscribe())).flatten();
            let mut vault = matches!(section, Section::Vault | Section::Mcp).then(|| ctx.settings.vault.changes());
            let mut asks = (section == Section::Vault).then(|| ctx.settings.vault.session_waiting());
            let mut browser = (section == Section::Computer).then(|| ctx.settings.browser.clone());
            let mut checks = matches!(section, Section::Storage | Section::Computer).then(|| ctx.settings.worktrees.merges.changed.subscribe());
            let mut sizes = (section == Section::Storage).then(|| ctx.settings.measurement.changes());
            let mut trees = (section == Section::Storage).then(|| kuvo_store::work::WORKTREES.changes(&ctx.settings.home.join("run")));
            let mut artifacts = (section == Section::Storage).then(|| ctx.settings.artifacts.subscribe());
            Ok(RouteReply::ndjson::<200>(async_stream::stream! {
                let mut previous = None;
                loop {
                    let Ok(reading) = kuvo_os::rental::enter_quiet() else { break };
                    ctx.settings.watch_files(section, &mut files);
                    let page = ctx.read(section).await;
                    drop(reading);
                    let words = words_change_in(&page, kuvo_store::now_ms());
                    if previous.as_ref() != Some(&page) {
                        let line = serde_json::from_value(page.clone()).map_err(io::Error::other).and_then(JsonLine::new);
                        previous = Some(page);
                        yield line;
                    }
                    // (Other computers' standing goes by the clock: the view isn't told again for it.)
                    let due = peer.as_ref().and_then(|peers| {
                        let now = peers.now();
                        peers.view().next_shown_change(now).map(|at| Duration::from_millis(at.saturating_sub(now).max(1) as u64))
                    }).into_iter().chain(words).min();
                    tokio::select! {
                        () = async { match due {
                            Some(due) => kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::SettingsFollow, due).await,
                            None => std::future::pending().await,
                        } } => {},
                        _ = ctx.cancel.cancelled() => break,
                        result = changed.changed() => if result.is_err() { break; },
                        _ = files.changed() => {},
                        _ = chosen.changed() => {},
                        _ = watched(&mut engine) => {},
                        _ = watched(&mut vault) => {},
                        _ = watched(&mut asks) => {},
                        _ = watched(&mut checks) => {},
                        _ = watched(&mut browser) => {},
                        _ = watched(&mut sizes) => {},
                        _ = watched(&mut trees) => {},
                        _ = async { match &mut artifacts { Some(changes) => drop(changes.recv().await), None => std::future::pending().await } } => {},
                        _ = agent_events(&mut agent) => {},
                        result = async { match &mut setup { Some(s) => s.changed().await, None => std::future::pending().await } } => if !result { setup = None; },
                        result = async { match &mut peer { Some(p) => p.changed().await.is_ok(), None => std::future::pending().await } } => if !result { peer = None; },
                        result = async { match &mut sessions { Some(s) => s.changed_beyond_moments().await, None => std::future::pending().await } } => if !result { sessions = None; },
                    }
                }
            }))
        }
    });
    let state = settings.clone();
    routes.register_decoded::<patch_kuvo_settings_section::Spec, _, _, _>(
        Access::Any,
        |bytes| decode_or(bytes, json!({"row":"","value":null,"was":""})),
        move |call| {
            let ctx = Context::new(state.clone(), &call);
            async move {
                let section = Section::parse(&decoded(call.param("section")))?;
                let raw: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let id = raw["row"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| bad("Name the row to change (row)."))?
                    .to_owned();
                if !raw["was"].is_string() {
                    return Err(bad("Send the row's revision as it was read (was)."));
                }
                let given = body::<patch_kuvo_settings_section::Spec>(
                    &call.request.body,
                    "Send a row, its value and its revision.",
                )?;
                Ok(typed(mutate(ctx, section, id, None, given).await?))
            }
        },
    );
    let state = settings.clone();
    routes.register_decoded::<post_kuvo_settings_section_row_action::Spec, _, _, _>(
        Access::Any,
        |bytes| decode_or(bytes, json!({"was":""})),
        move |call| {
            let ctx = Context::new(state.clone(), &call);
            async move {
                let section = Section::parse(&decoded(call.param("section")))?;
                let raw: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                if !raw["was"].is_string() {
                    return Err(bad("Send the row's revision as it was read (was)."));
                }
                let given = body::<post_kuvo_settings_section_row_action::Spec>(
                    &call.request.body,
                    "Send the row's revision (was), and its form's values as an object (values).",
                )?;
                Ok(typed(
                    mutate(
                        ctx,
                        section,
                        decoded(call.param("row")),
                        Some(decoded(call.param("action"))),
                        given,
                    )
                    .await?,
                ))
            }
        },
    );
    let check_state = settings.clone();
    routes.register_decoded::<post_kuvo_settings_section_row_action_check::Spec, _, _, _>(
        Access::Any,
        |bytes| decode_or(bytes, json!({"values":{}})),
        move |call| {
            let mut ctx = Context::new(check_state.clone(), &call);
            ctx.quiet = true;
            async move {
                let section = Section::parse(&decoded(call.param("section")))?;
                let given = body::<post_kuvo_settings_section_row_action_check::Spec>(
                    &call.request.body,
                    "Send its form's values as an object (values).",
                )?;
                if section == Section::Vault && vault::only_shows(&decoded(call.param("row")), &decoded(call.param("action"))) {
                    return Ok(typed(json!({"fields":[],"ready":false})));
                }
                if section == Section::Vault {
                    let row=decoded(call.param("row"));
                    let action=decoded(call.param("action"));
                    ctx.vault_action = Some(vault::Needs::for_row(&row,Some(&action),&given["values"]));
                }
                model_settings::check_for_change(&mut ctx, section, &decoded(call.param("row")), Some(&decoded(call.param("action"))), &given["was"]).await?;
                let page = ctx.read(section).await;
                let row = find_row(&page, &decoded(call.param("row")))
                    .ok_or_else(|| missing("That isn't on this page now."))?;
                let action = find_action(row, &decoded(call.param("action")))
                    .filter(|a| a.get("form").is_some())
                    .ok_or_else(|| missing("That has no form to check."))?;
                if given
                    .get("was")
                    .is_some_and(|was| !still_as_read(row, action["id"].as_str(), was))
                {
                    return Err(worded(&ctx, stale(page)).await);
                }
                Ok(typed(
                    pages::check(&ctx, section, row, action, &given["values"]).await,
                ))
            }
        },
    );
    ArchiveHandle(settings)
}
