//! Accounts and signing in (PROTOCOL.md, "Signing in" and the coding agents' accounts): the
//! engine's plans and providers (`api/integration`) and the coding agents' accounts
//! (`kuvo/agents/api/integration`), with which of them Accounts lists, each one's mark, the ways in,
//! their order and their words as the box says them (`kuvo/sign-in/accounts`,
//! `kuvo/sign-in/methods`), how each account stands, the line under its name and what can be done
//! with it, each with its button's and its confirm's words, as the box says them too
//! (`sign-in.accounts.state`), a sign-in in the browser started through the box with its device code
//! apart (`kuvo/sign-in/start`), how it goes (`kuvo/sign-in/status`, with what to say when it didn't
//! work), and signing out through the engine's and the bridge's own routes. The engine does the
//! signing in; nothing here reimplements it, decides a way in, what's listed, how an account stands
//! or what it offers, reads a code out of a page, or words a failure.
//!
//! Never read here: a key or a sign-in's secret (`api/credential` lists them; this never asks it).

use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

use crate::client::BoxClient;
use crate::error::{Error, Refusal, Result};
use crate::paths::{query_value, segment};
pub use crate::sign_in_return::BrowserReturn;

pub const ACCOUNT_CATALOG: &str = "accounts.catalog";
pub const SIGN_IN_ACTION: &str = "sign-in.action";

pub(crate) fn sign_in_client(request: Request) -> Request {
    static CLIENT: OnceLock<Option<String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).ok()?;
        Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }) {
        Some(client) => request.header("x-kuvo-sign-in-client", client.clone()),
        None => request,
    }
}
use crate::transport::Request;

/// Which side of the box an account lives on: the engine's plans and providers, or the coding
/// agents' bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Engine,
    Agents,
}

impl Side {
    /// Where its `api/…` routes are.
    fn api(self) -> &'static str {
        match self {
            Side::Engine => "api",
            Side::Agents => "kuvo/agents/api",
        }
    }

    fn agents_query(self) -> &'static str {
        match self {
            Side::Engine => "",
            Side::Agents => "&agents=1",
        }
    }
}

/// A field a way in asks for besides its key (Amazon Bedrock's region), as the engine describes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FormField {
    pub key: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub required: bool,
    /// `text`, `string`, `boolean`, …: this app draws text and on/off; any other kind is said to
    /// need Kuvo on the Mac or iPhone.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub default: Option<Value>,
    #[serde(default)]
    pub placeholder: Option<String>,
    /// The answers to choose from, in the provider's order (none: it's typed).
    #[serde(default, deserialize_with = "or_default")]
    pub options: Vec<FormOption>,
    /// It's asked only while all of these hold (none: always).
    #[serde(default, deserialize_with = "or_default")]
    pub when: Vec<FormCondition>,
}

/// One answer a field offers, in the provider's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FormOption {
    pub value: Value,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

impl FormOption {
    pub fn name(&self) -> String {
        self.label.clone().unwrap_or_else(|| self.value.as_str().map_or_else(|| self.value.to_string(), str::to_owned))
    }
}

/// What another field's answer must be (`eq`) or not be (`neq`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FormCondition {
    pub key: String,
    pub op: String,
    pub value: Value,
}

/// What a newer engine says in a shape this app doesn't know is left out, not the whole form.
fn or_default<'de, D: serde::Deserializer<'de>, T: Default + serde::de::DeserializeOwned>(from: D) -> std::result::Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).unwrap_or_default())
}

impl FormField {
    /// Whether it's asked, by the answers given so far.
    pub fn applies(&self, answers: &Map<String, Value>) -> bool {
        self.when.iter().all(|when| {
            let met = answers.get(&when.key) == Some(&when.value);
            match when.op.as_str() {
                "eq" => met,
                "neq" => !met,
                _ => true,
            }
        })
    }

    /// Which of its options is picked at the start: its default, else the first.
    pub fn usual(&self) -> usize {
        self.default.as_ref().and_then(|default| self.options.iter().position(|option| option.value == *default)).unwrap_or(0)
    }

    /// Its name, as the engine gives it.
    pub fn name(&self) -> String {
        self.title.clone().or_else(|| self.label.clone()).unwrap_or_else(|| self.key.clone())
    }

    /// Whether this app can draw it: a text field or an on/off switch.
    pub fn drawable(&self) -> bool {
        matches!(self.kind.as_deref(), None | Some("text" | "string" | "boolean"))
    }

    pub fn is_switch(&self) -> bool {
        self.kind.as_deref() == Some("boolean")
    }
}

/// One way into an account, as the box offers it: its kind (`oauth`, `key`, `external`), the
/// engine's id for it, the button's words, what else it asks for, and whether it's offered apart.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Method {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub id: Option<String>,
    pub label: String,
    #[serde(default)]
    pub form: Vec<FormField>,
    #[serde(default)]
    pub legacy: bool,
}

/// An account's ways in, in the box's order, with the environment variables that sign in too and
/// the line its card names under its name; or, for one signed in to through others (OpenCode,
/// through its providers), the accounts to choose from first.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Ways {
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub methods: Vec<Method>,
    #[serde(default)]
    pub environment: Vec<String>,
    #[serde(default)]
    pub hint: String,
    #[serde(default, deserialize_with = "crate::accounts::readable")]
    pub choices: Vec<Choice>,
}

/// An account to sign in to, chosen in the sign-in sheet, as the box offers it: where it is, its
/// name, mark and line, and its own sheet's title.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub side: Side,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub line: String,
    #[serde(rename = "sheetTitle")]
    pub sheet_title: String,
}

impl Ways {
    /// The ways offered first, in order.
    pub fn primary(&self) -> impl Iterator<Item = &Method> {
        self.methods.iter().filter(|method| !method.legacy)
    }

    /// Those offered apart, after them ("Other ways to sign in").
    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    pub fn legacy(&self) -> impl Iterator<Item = &Method> {
        self.methods.iter().filter(|method| method.legacy)
    }
}

/// One account the engine or the coding agents' bridge lists (`…/api/integration`): its id and
/// its name. How it's signed in is the box's to say (`state`, `line`), never read here.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Integration {
    pub id: String,
    pub name: String,
    #[serde(default)]
    metadata: Value,
}

/// How an account stands, as the box says (`state`): the fact its line words. One this client
/// doesn't know reads as not signed in (PROTOCOL.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    SignedIn,
    /// Its sign-in ended: signed in again, it works.
    Ended,
    /// A coding agent's program isn't on the computer.
    NotInstalled,
    /// The agent couldn't say just now.
    Unchecked,
    /// The sign-in in use says something's wrong, in its own words (the line).
    Problem,
    #[default]
    #[serde(other)]
    SignedOut,
}

impl State {
    /// Whether it needs you: drawn as a warning.
    pub fn needs_you(self) -> bool {
        matches!(self, State::Ended | State::Problem)
    }
}

/// What a client asks before it does an action, in the box's words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Confirm {
    pub title: String,
    pub message: String,
    /// The button that goes ahead.
    pub label: String,
    /// Deleting a session: what of its worktree the words name, sent back with the answer.
    #[serde(default)]
    pub named: Option<String>,
    /// Said from what's kept here of a computer that sleeps: once it's up it's asked itself, and
    /// what it says otherwise is asked before anything is done.
    #[serde(skip)]
    pub kept: bool,
    #[serde(skip)]
    pub seen: Option<Value>,
}

/// Something that can be done with an account now, as the box says: which, its button's words,
/// its confirm where it asks first, and whether it only works on the box's computer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    /// `signIn`, `signInAgain`, `addAnother`, `disconnect`, `install`, `update`, `signOut`,
    /// `rename`, `remove`.
    pub id: String,
    pub label: String,
    #[serde(default, rename = "sheetTitle")]
    pub sheet_title: Option<String>,
    #[serde(default)]
    pub confirm: Option<Confirm>,
    #[serde(default)]
    pub here: bool,
}

impl Action {
    /// Whether a client offers it: one that only works on the box's computer, only where the
    /// client runs there (`here`).
    pub fn offered(&self, here: bool) -> bool {
        here || !self.here
    }

    /// Whether it starts a sign-in from the account's ways in.
    pub fn signs_in(&self) -> bool {
        matches!(self.id.as_str(), "signIn" | "signInAgain" | "addAnother")
    }
}

/// The progress or outcome of a coding agent's program update.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ProgramUpdate {
    Updating,
    Updated { version: String },
    Current { version: String },
    Failed { message: String, version: Option<String> },
}

/// An install of a coding agent's program: under way, or why the last one came to nothing.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum ProgramInstall {
    Installing,
    Failed(NotInstalled),
}

/// Why a program's install came to nothing: a sentence with what to do next, what kind of trouble
/// it was where the box knows (`welcome::stopped`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct NotInstalled {
    pub message: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// An account as Accounts draws it: the engine's or the bridge's listing, and what the box says
/// of it (`kuvo/sign-in/accounts`): its ways in, its mark, how it stands, its line and its actions.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountEntry {
    pub side: Side,
    pub integration: Integration,
    /// Its mark, by the plan limits' service ids (`claude`, `copilot`…), as the box says; none for
    /// one with no mark, drawn by its name's first letter.
    pub service: Option<String>,
    /// A plan you sign in to, rather than an account you enter a key or credentials for, as the
    /// box says (`plan`, `sign-in.accounts.plan`): a first run lists plans and keeps keys apart.
    pub plan: bool,
    /// The box's ways in, for the sign-in sheet.
    pub ways: Ways,
    pub state: State,
    /// The line under its name.
    pub line: String,
    /// What can be done with it now, in the box's order.
    pub actions: Vec<Action>,
    /// An account you added beside its agent's own (`added`): a first run lists each agent once,
    /// by its own.
    pub added: bool,
    /// A coding agent removed from its computer (`section: "addCodingAgent"`): listed apart, under
    /// Add a Coding Agent, to add it back.
    pub removed: bool,
}


impl AccountEntry {
    pub fn program_update(&self) -> Option<ProgramUpdate> {
        serde_json::from_value(self.integration.metadata["programUpdate"].clone()).ok()
    }

    /// How an install of its program stands, as its box says, whoever asked for it.
    pub fn program_install(&self) -> Option<ProgramInstall> {
        serde_json::from_value(self.integration.metadata["programInstall"].clone()).ok()
    }

    pub fn program_version(&self) -> Option<&str> {
        if self.side != Side::Agents {
            return None;
        }
        self.integration.metadata["version"].as_str()
    }
}

/// A box with it lets what's sent wait for a sign-in, and tells what's missing (`needs`) and which
/// plans you use elsewhere.
pub const SIGN_IN_WAITS: &str = "sign-in.waits";

/// Every account on this box, as Accounts lists them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Accounts {
    /// The coding agents' accounts, in the bridge's order. Empty where its bridge isn't running
    /// (`agents_down` says why). Read as Accounts' rows (`account_rows`), every row the page
    /// draws, in the box's order, each with its side.
    pub agents: Vec<AccountEntry>,
    /// The engine's plans and providers, in its order: those the box says Accounts lists. Read as
    /// Accounts' rows, those that are no coding agent's, listed apart (GitHub for Work Queue).
    pub engine: Vec<AccountEntry>,
    /// Why the coding agents' bridge, or the engine, couldn't list its accounts just now (`503`),
    /// as the box said it: its one sentence, whether the agents are restarting or down, and Try
    /// Again where it offers it (PROTOCOL.md, "The coding agents' state").
    pub agents_down: Option<Refusal>,
    pub engine_down: Option<Refusal>,
    /// Which are signed in on your other computers, and not here.
    pub used_elsewhere: UsedElsewhere,
}

/// The accounts signed in on your other computers and not on this one, as its box tells.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum UsedElsewhere {
    /// An older box never says.
    #[default]
    Untold,
    /// It doesn't know yet.
    Unknown,
    /// Those on most of them first; none where you use none.
    These(Vec<(Side, String)>),
}

impl Accounts {
    /// The engine still reading its providers (`providersReading`): its rows come once it's done.
    pub fn providers_reading(&self) -> bool {
        self.engine_down.as_ref().is_some_and(Refusal::providers_reading)
    }

    /// The account `id` on `side`.
    pub fn find(&self, side: Side, id: &str) -> Option<&AccountEntry> {
        self.agents.iter().chain(&self.engine).find(|entry| entry.side == side && entry.integration.id == id)
    }
}

/// How long to wait before asking again the `tries`th time while the engine reads its providers:
/// a second, then longer, at most four.
pub fn providers_again(tries: u32) -> std::time::Duration {
    std::time::Duration::from_secs(1 << tries.min(2))
}

/// A sign-in under way, as the engine or the bridge started it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Attempt {
    #[serde(rename = "attemptID")]
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub instructions: String,
    /// `auto`: it comes back by itself; `code`: you paste a code back.
    #[serde(default)]
    pub mode: String,
    /// It may end on a code to paste back instead (Claude Code's).
    #[serde(default, rename = "acceptsCode")]
    pub accepts_code: bool,
    #[serde(default, rename = "pasteAddress")]
    pub paste_address: bool,
    #[serde(default, rename = "returnToBox")]
    pub return_to_box: Option<String>,
    /// Whether this computer waits for its page's return, for a box elsewhere (`returnToBox`):
    /// none where it doesn't (this computer's own box, or a page that returns nowhere here).
    #[serde(skip)]
    pub browser_return: Option<BrowserReturn>,
    /// The code its page asks for, as the box says it apart.
    #[serde(default, rename = "userCode")]
    pub user_code: Option<String>,
}

/// How a sign-in goes, as the box says (`kuvo/sign-in/status`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Status {
    /// `pending`, `complete`, `failed`, `expired`.
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    /// How it ends, once that's known (`code`: on a code to paste back), where the box says.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, rename = "pasteAddress")]
    pub paste_address: bool,
    #[serde(default, rename = "returnToBox")]
    pub return_to_box: Option<String>,
    /// As an attempt's: how this computer's wait for its page's return stands, while pending.
    #[serde(skip)]
    pub browser_return: Option<BrowserReturn>,
    #[serde(default, rename = "userCode")]
    pub user_code: Option<String>,
    /// What to show once it `failed` or `expired`, in the box's words.
    #[serde(default)]
    pub failure: Option<String>,
}

impl Status {
    pub fn is_pending(&self) -> bool {
        self.status == "pending"
    }

    pub fn is_complete(&self) -> bool {
        self.status == "complete"
    }

    /// What went wrong, in the box's words (its engine's where the box gave none).
    pub fn failure_words(&self) -> Option<String> {
        matches!(self.status.as_str(), "failed" | "expired").then(|| self.failure.clone().or_else(|| self.message.clone()).unwrap_or_default())
    }
}

/// What installing a coding agent's program came to.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Installed {
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub version: Option<String>,
    /// Why not, as [`NotInstalled`] has it.
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// It was given up, here or elsewhere.
    #[serde(default)]
    pub cancelled: bool,
}

/// A list's items this can read: one it can't is left out, not all of them.
pub(crate) fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Vec<T>, D::Error> {
    let values = Vec::<Value>::deserialize(deserializer)?;
    Ok(values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect())
}

/// The data an engine or bridge answer carries (`{data: …}`).
#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Clone, Deserialize)]
struct AccountFacts {
    #[serde(flatten)]
    ways: Ways,
    plan: bool,
    #[serde(default)]
    service: Option<String>,
    #[serde(default)]
    state: State,
    #[serde(default)]
    line: String,
    #[serde(default, deserialize_with = "readable")]
    actions: Vec<Action>,
    #[serde(default)]
    added: bool,
}

impl AccountFacts {
    fn entry(self, side: Side, integration: Integration) -> AccountEntry {
        let Self { ways, plan, service, state, line, actions, added } = self;
        AccountEntry { side, integration, service, plan, ways, state, line, actions, added, removed: false }
    }
}

#[derive(Deserialize)]
struct CatalogRow {
    #[serde(flatten)]
    integration: Integration,
    /// Where it is, where the box says (`layout=rows`): else its list's side.
    #[serde(default)]
    side: Option<Side>,
    /// Where Accounts lists it, where the box says (`addCodingAgent`: removed from the computer).
    #[serde(default)]
    section: Option<String>,
    #[serde(flatten)]
    facts: AccountFacts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    #[serde(default, deserialize_with = "some_readable")]
    used_elsewhere: Option<Vec<Used>>,
    #[serde(deserialize_with = "readable")]
    agents: Vec<CatalogRow>,
    #[serde(deserialize_with = "readable")]
    engine: Vec<CatalogRow>,
    agents_down: Option<Value>,
    engine_down: Option<Value>,
}

#[derive(Deserialize)]
struct Used {
    id: String,
    side: Side,
}

fn some_readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(from: D) -> std::result::Result<Option<Vec<T>>, D::Error> {
    readable(from).map(Some)
}

impl Catalog {
    fn accounts(self) -> Accounts {
        let entries = |rows: Vec<CatalogRow>, side| {
            rows.into_iter()
                .map(|row| AccountEntry { removed: row.section.as_deref() == Some("addCodingAgent"), ..row.facts.entry(row.side.unwrap_or(side), row.integration) })
                .collect()
        };
        let refusal = |value: Value| Refusal::from_answer(503, value.to_string().as_bytes());
        Accounts {
            agents: entries(self.agents, Side::Agents),
            engine: entries(self.engine, Side::Engine),
            agents_down: self.agents_down.map(refusal),
            engine_down: self.engine_down.map(refusal),
            used_elsewhere: self.used_elsewhere.map_or(UsedElsewhere::Unknown, |used| UsedElsewhere::These(used.into_iter().map(|used| (used.side, used.id)).collect())),
        }
    }
}

impl From<Catalog> for Accounts {
    fn from(catalog: Catalog) -> Self {
        catalog.accounts()
    }
}

fn account_return_key(side: Side, account: &str, attempt: &str) -> String {
    json!(["account", side.api(), account, attempt]).to_string()
}

impl BoxClient {
    /// Every account on this box: the coding agents' (where their bridge runs) and the engine's,
    /// also those it'll have once OpenCode is installed.
    pub fn sign_in_accounts(&self) -> Result<Accounts> {
        self.accounts_scope(false)
    }

    /// Coding agent update progress doesn't need OpenCode's provider list.
    pub fn sign_in_agent_accounts(&self) -> Result<Accounts> {
        self.accounts_scope(true)
    }

    fn accounts_scope(&self, agents_only: bool) -> Result<Accounts> {
        if agents_only {
            return Ok(Accounts::from(self.get::<Catalog>("kuvo/accounts/catalog?agents=1")?));
        }
        if self.has_feature(SIGN_IN_WAITS)? {
            return Ok(Accounts::from(self.get::<Catalog>("kuvo/accounts/catalog?ahead=1&used=1")?));
        }
        let accounts = Accounts::from(self.get::<Catalog>("kuvo/accounts/catalog?ahead=1")?);
        Ok(Accounts { used_elsewhere: UsedElsewhere::Untold, ..accounts })
    }

    /// An account's ways in, as the box offers them now.
    pub fn sign_in_methods(&self, side: Side, account: &str) -> Result<Ways> {
        self.get(&format!("kuvo/sign-in/methods?integration={}{}", query_value(account), side.agents_query()))
    }

    /// Starts a sign-in in the browser (`oauth`), with what its form asked, through the box: its
    /// answer is the engine's (or the bridge's) attempt, with the code its page asks for apart
    /// (`userCode`) where it has one. `goes_on`: the conversation there that goes on with that
    /// account once it's signed in to.
    pub fn start_sign_in(&self, side: Side, account: &str, method: &str, answer: Option<&Map<String, Value>>, goes_on: Option<&str>) -> Result<Attempt> {
        let mut body = json!({ "methodID": method });
        self.goes_on_with(&mut body, goes_on);
        if let Some(answer) = answer.filter(|answer| !answer.is_empty()) {
            body["answer"] = Value::Object(answer.clone());
        }
        if !self.here() && self.has_feature("sign-in.forward")? {
            body["browserReturn"] = true.into();
        }
        let mut attempt: Attempt = self.value(&sign_in_client(Request::post(format!("kuvo/sign-in/start?integration={}{}", query_value(account), side.agents_query()), body)))?;
        if let Some(callback) = &attempt.return_to_box {
            attempt.browser_return = self.arm_account_return(side, account, &attempt.id, &attempt.url, callback);
        }
        Ok(attempt)
    }

    /// How a sign-in goes, as the box says (the engine's status, with its failure in words).
    /// Another computer answers once there's news, instead of being asked each second.
    /// `heard`: what this said last of it.
    pub fn sign_in_status(&self, side: Side, account: &str, attempt: &str, heard: Option<&Status>) -> Result<Status> {
        if self.here() {
            return self.sign_in_status_within(side, account, attempt, "");
        }
        let key = account_return_key(side, account, attempt);
        let Some(stands) = self.sign_in_return(&key) else {
            return self.sign_in_status_within(side, account, attempt, "&wait=20");
        };
        // This computer waits for the page's return, and how that goes is news of its own: said as
        // it comes, whatever the other computer still waits for.
        let Some(heard) = heard else { return self.sign_in_status_within(side, account, attempt, "") };
        let news = || self.sign_in_return(&key).filter(|now| heard.browser_return != Some(*now))
            .map(|now| Status { browser_return: Some(now), ..heard.clone() });
        if let Some(news) = news() {
            return Ok(news);
        }
        if stands != BrowserReturn::Waiting {
            return self.sign_in_status_within(side, account, attempt, "&wait=20");
        }
        let (tell, told) = std::sync::mpsc::channel();
        let asking = (self.clone(), account.to_owned(), attempt.to_owned());
        std::thread::Builder::new().name("sign-in-status".into()).spawn(move || {
            let (client, account, attempt) = asking;
            let _ = tell.send(client.sign_in_status_within(side, &account, &attempt, "&wait=20"));
        }).map_err(|error| Error::Unreachable(error.to_string()))?;
        loop {
            match told.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(status) => return status,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return self.sign_in_status_within(side, account, attempt, ""),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(news) = news() {
                return Ok(news);
            }
        }
    }

    fn sign_in_status_within(&self, side: Side, account: &str, attempt: &str, wait: &str) -> Result<Status> {
        let status = self.value(&sign_in_client(Request::get(format!("kuvo/sign-in/status?integration={}&attempt={}{}{wait}", query_value(account), query_value(attempt), side.agents_query()))));
        if matches!(&status, Err(Error::Refused(refusal)) if refusal.status == 404) {
            self.stop_sign_in_return(&account_return_key(side, account, attempt));
        }
        let mut status: Status = status?;
        if !status.is_pending() {
            self.stop_sign_in_return(&account_return_key(side, account, attempt));
        } else if let (Some(callback), Some(url)) = (&status.return_to_box, &status.url) {
            status.browser_return = self.arm_account_return(side, account, attempt, url, callback);
        } else {
            self.stop_sign_in_return(&account_return_key(side, account, attempt));
        }
        Ok(status)
    }

    fn arm_account_return(&self, side: Side, account: &str, attempt: &str, page: &str, named: &str) -> Option<BrowserReturn> {
        if self.here() { return None; }
        let Some((mut callback, _)) = kuvo_protocol::sign_in_return::callback_of(page) else { return Some(BrowserReturn::CantListen) };
        callback.set_query(None);
        callback.set_fragment(None);
        if callback.as_str() != named { return Some(BrowserReturn::CantListen); }

        let client = self.clone();
        let (account, attempt) = (account.to_owned(), attempt.to_owned());
        self.arm_sign_in_return(account_return_key(side, &account, &attempt), page, move |address| {
            client.return_sign_in_address(side, &account, &attempt, address).is_ok()
        })
    }

    /// Hands the engine the code a sign-in's page gave.
    pub fn complete_sign_in(&self, side: Side, account: &str, attempt: &str, code: &str) -> Result<()> {
        // Some native agents can prompt for a code even when their page returns an address.
        // The checked address route still validates the attempt and does not accept other URLs.
        if !self.here() && kuvo_protocol::sign_in_return::loopback(code).is_some() {
            return self.return_sign_in_address(side, account, attempt, code);
        }
        let result = self.sign_in_action(side, account, "complete", json!({ "attempt": attempt, "code": code }));
        if result.is_ok() { self.close_sign_in_return(&account_return_key(side, account, attempt)); }
        result
    }

    pub fn return_sign_in_address(&self, side: Side, account: &str, attempt: &str, address: &str) -> Result<()> {
        // An agent may change from its browser return to a native code prompt after the dialog
        // already offered paste-back. Only switch to native submission if its status says so.
        if !address.contains("://") && self.sign_in_status_within(side, account, attempt, "").is_ok_and(|status| status.is_pending() && status.mode.as_deref() == Some("code")) {
            return self.complete_sign_in(side, account, attempt, address);
        }
        let result = self.done(&sign_in_client(Request::post("kuvo/sign-in/return?check=1", json!({ "url": address, "integration": account, "attempt": attempt, "agents": !side.agents_query().is_empty() }))));
        if result.is_ok() { self.close_sign_in_return(&account_return_key(side, account, attempt)); }
        result
    }

    /// Gives a sign-in up, or a key being added (`attempt`: the name it was given).
    pub fn cancel_sign_in(&self, side: Side, account: &str, attempt: &str) -> Result<()> {
        self.stop_sign_in_return(&account_return_key(side, account, attempt));
        self.sign_in_action(side, account, "cancel", json!({ "attempt": attempt }))
    }

    /// Signs in with a key, and what its form asked. The key goes to the engine and nowhere else.
    /// `attempt` (`ids::added_key`) names it, to give it up by.
    pub fn add_key(&self, side: Side, account: &str, key: &str, answer: Option<&Map<String, Value>>, attempt: &str, goes_on: Option<&str>) -> Result<()> {
        let mut body = json!({ "key": key, "attempt": attempt });
        self.goes_on_with(&mut body, goes_on);
        if let Some(answer) = answer.filter(|answer| !answer.is_empty()) {
            body["answer"] = Value::Object(answer.clone());
        }
        self.sign_in_action(side, account, "addKey", body)
    }

    /// Signs in with credentials the computer has already (AWS's, gcloud's).
    pub fn use_external(&self, side: Side, account: &str, method: &str, answer: Option<&Map<String, Value>>) -> Result<()> {
        let mut body = json!({ "methodID": method });
        if let Some(answer) = answer.filter(|answer| !answer.is_empty()) {
            body["answer"] = Value::Object(answer.clone());
        }
        self.sign_in_action(side, account, "external", body)
    }

    fn goes_on_with(&self, body: &mut Value, conversation: Option<&str>) {
        if let Some(conversation) = conversation.filter(|_| self.advertised(SIGN_IN_WAITS)) {
            body["for"] = conversation.into();
        }
    }

    fn sign_in_action(&self, side: Side, account: &str, action: &str, mut body: Value) -> Result<()> {
        body["action"] = json!(action);
        let path = format!("kuvo/sign-in/action?integration={}{}", query_value(account), side.agents_query());
        self.done(&sign_in_client(Request::post(path, body)))
    }

    /// Installs a coding agent's program on this computer, with its maker's installer.
    pub fn install_agent(&self, account: &str) -> Result<Installed> {
        let data: Data<Installed> = self.value(&Request::post(format!("kuvo/agents/api/integration/{}/install", segment(account)), json!({})))?;
        Ok(data.data)
    }

    /// Waits for the install of it under way, and never starts one.
    pub fn join_agent_install(&self, account: &str) -> Result<Installed> {
        let data: Data<Installed> = self.value(&Request::post(format!("kuvo/agents/api/integration/{}/install?join=1", segment(account)), json!({})))?;
        Ok(data.data)
    }

    /// Gives the install of it under way up, whoever asked for it: its installer has stopped once
    /// this answers.
    pub fn cancel_agent_install(&self, account: &str) -> Result<()> {
        self.done(&Request { method: "DELETE".into(), path: format!("kuvo/agents/api/integration/{}/install", segment(account)), headers: Vec::new(), body: None })
    }

    pub fn update_agent(&self, account: &str) -> Result<()> {
        self.done(&Request::post(format!("kuvo/agents/api/kuvo/updates/{}", segment(account)), json!({})))
    }

    pub fn rename_agent_account(&self, account: &str, label: &str) -> Result<()> {
        self.done(&Request {
            method: "PATCH".into(),
            path: format!("kuvo/agents/api/kuvo/accounts/{}", segment(account)),
            headers: Vec::new(),
            body: Some(json!({ "label": label })),
        })
    }

    /// Disconnect: this box's sign-ins and keys for one of the engine's plans or providers.
    pub fn forget_account(&self, account: &str) -> Result<()> {
        self.done(&Request::post(format!("kuvo/accounts/{}/forget", segment(account)), json!({})))
    }

    /// Creates a separate account beside the agent’s own sign-in.
    pub fn add_agent_account(&self, account: &str) -> Result<String> {
        let value: serde_json::Value = self.value(&Request::post("kuvo/agents/api/kuvo/accounts", json!({ "provider": account })))?;
        value["data"]["providerID"].as_str().map(str::to_owned).ok_or_else(|| Error::BadAnswer("Missing added account".into()))
    }

    /// Removes an unfinished added account; a sign-in that completed meanwhile stays.
    pub fn remove_unfinished_agent_account(&self, account: &str) -> Result<()> {
        self.done(&Request::delete(format!("kuvo/agents/api/kuvo/accounts/{}?onlyUnsigned=1", segment(account))))
    }

    /// Removes an account you added beside an agent’s own sign-in.
    pub fn remove_agent_account(&self, account: &str) -> Result<()> {
        self.done(&Request::delete(format!("kuvo/agents/api/kuvo/accounts/{}", segment(account))))
    }

    /// Sends `request`; anything but a success is the box's refusal.
    pub(crate) fn done(&self, request: &Request) -> Result<()> {
        let response = self.send(request)?;
        if response.is_success() { Ok(()) } else { Err(Error::Refused(Refusal::from_answer(response.status, &response.body))) }
    }
}

/// A refusal's words, for a card or a line under a field.
pub fn said(error: &Error) -> String {
    match error {
        Error::Refused(refusal) => refusal.message.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub Copilot's own form, as OpenCode gives it, and what a newer engine may say.
    #[test]
    fn a_provider_s_choice_starts_on_the_usual_one_and_brings_the_field_that_needs_it() {
        let read = |field: Value| serde_json::from_value::<FormField>(field).unwrap();
        let kind = read(json!({"key":"deploymentType","type":"string","title":"Select GitHub deployment type",
            "options":[{"value":"github.com","label":"GitHub.com","description":"Public"},{"value":"enterprise","label":"GitHub Enterprise"}]}));
        let address = read(json!({"key":"enterpriseUrl","type":"string","when":[{"key":"deploymentType","op":"eq","value":"enterprise"}]}));
        assert_eq!((kind.usual(), kind.options[0].name()), (0, "GitHub.com".to_owned()));
        let answers = |kind: &str| Map::from_iter([("deploymentType".to_owned(), json!(kind))]);
        assert!(kind.applies(&Map::new()));
        assert!(!address.applies(&answers("github.com")) && !address.applies(&Map::new()));
        assert!(address.applies(&answers("enterprise")));
        // Its own default is the usual one, by value; a shape not known here leaves the field usable.
        let preset = read(json!({"key":"region","type":"string","default":"eu","options":[{"value":"us"},{"value":"eu"}],"when":{"any":[]}}));
        assert_eq!((preset.usual(), preset.options[1].name()), (1, "eu".to_owned()));
        assert!(preset.applies(&Map::new()));
    }

    #[test]
    fn agent_update_poll_only_asks_for_coding_agents_on_both_protocols() {
        use crate::transport::{Closer, Response, Stream, Transport};
        use std::sync::{Arc, Mutex};

        struct AccountBox {
            asked: Arc<Mutex<Vec<String>>>,
        }
        impl Transport for AccountBox {
            fn send(&self, request: &Request) -> Result<Response> {
                self.asked.lock().unwrap().push(request.path.clone());
                let value = match request.path.as_str() {
                    "kuvo/info" => {
                        let mut features = crate::gate::REQUIRED.to_vec();
                        features.push(ACCOUNT_CATALOG);
                        json!({"kind": "machine", "name": "Computer", "features": features})
                    }
                    "kuvo/accounts/catalog?agents=1" => json!({"agents": [], "engine": []}),
                    route => panic!("Unexpected account poll: {route}"),
                };
                Ok(Response { status: 200, content_type: Some("application/json".into()), body: serde_json::to_vec(&value).unwrap() })
            }
            fn open(&self, _: &Request, _: &dyn Fn(Closer) -> bool) -> Result<Stream> { unreachable!() }
            fn streams(&self) -> bool { false }
            fn describe(&self) -> String { "Computer".into() }
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let client = BoxClient::new(AccountBox { asked: asked.clone() });
        client.sign_in_agent_accounts().unwrap();
        assert_eq!(*asked.lock().unwrap(), ["kuvo/info", "kuvo/accounts/catalog?agents=1"]);
    }

    /// The box's ways in, read as `Vectors/sign-in.json` records them: each kind, its words and
    /// form, the legacy ones apart, and an account with none.
    #[test]
    fn ways_in_read_as_the_shared_vectors_say_them() {
        let vectors: Value = serde_json::from_str(include_str!("../../../protocol/vectors/sign-in.json")).unwrap();
        for case in vectors["methods"].as_array().unwrap() {
            let offered = &case["offered"];
            let ways: Ways = serde_json::from_value(offered.clone()).unwrap();
            assert_eq!(ways.methods.len(), offered["methods"].as_array().unwrap().len(), "{}", case["provider"]);
            assert_eq!(ways.hint, offered["hint"].as_str().unwrap());
            let legacy = offered["methods"].as_array().unwrap().iter().filter(|method| method["legacy"] == json!(true)).count();
            assert_eq!(ways.legacy().count(), legacy);
            assert_eq!(ways.primary().count() + legacy, ways.methods.len());
        }
    }

    /// A sign-in the box started reads with its device code apart, as `Vectors/sign-in.json`'s
    /// `codes` record it: shown as the box says it, never read out of the page or instructions here.
    #[test]
    fn a_started_sign_ins_code_is_the_one_the_box_says() {
        let vectors: Value = serde_json::from_str(include_str!("../../../protocol/vectors/sign-in.json")).unwrap();
        let cases = vectors["codes"].as_array().unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            // The box's answer: the attempt, with `userCode` where it found one.
            let mut started = case["attempt"].clone();
            started["attemptID"] = json!("att_1");
            match case.get("userCode") {
                Some(code) => started["userCode"] = code.clone(),
                None => drop(started.as_object_mut().unwrap().remove("userCode")),
            }
            let attempt: Attempt = serde_json::from_value(started).unwrap();
            assert_eq!(attempt.user_code.as_deref(), case.get("userCode").and_then(Value::as_str), "{}", case["about"]);
        }
    }

    /// How an account stands and what can be done with it, read as `Vectors/sign-in.json`'s
    /// `states` record the box saying them: every state and action there has a name here, and a
    /// confirm's words come whole.
    #[test]
    fn an_accounts_state_and_actions_read_as_the_shared_vectors_say_them() {
        let vectors: Value = serde_json::from_str(include_str!("../../../protocol/vectors/sign-in.json")).unwrap();
        let cases = vectors["states"].as_array().unwrap();
        assert!(cases.len() >= 41);
        for case in cases {
            let state: State = serde_json::from_value(case["state"].clone()).unwrap();
            assert_eq!(state == State::SignedOut, case["state"] == "signedOut", "{}", case["about"]);
            let actions: Vec<Action> = serde_json::from_value(case["actions"].clone()).unwrap();
            // Keys are entered, never signed into (#733): a key-only account's actions are never
            // worded "Sign In", and it isn't a plan.
            let key_only = case["offered"]["methods"].as_array().is_some_and(|methods| !methods.is_empty() && methods.iter().all(|method| method["type"] == "key"));
            if key_only {
                assert!(!case["plan"].as_bool().unwrap(), "{}", case["about"]);
                assert!(actions.iter().all(|action| !action.label.contains("Sign In")), "{}", case["about"]);
            }
            for (action, said) in actions.iter().zip(case["actions"].as_array().unwrap()) {
                assert_eq!(action.label, said["label"].as_str().unwrap());
                assert_eq!(action.here, said["here"] == json!(true), "{}", case["about"]);
                assert_eq!(action.confirm.as_ref().map(|confirm| (confirm.title.as_str(), confirm.message.as_str(), confirm.label.as_str())), said.get("confirm").map(|confirm| (confirm["title"].as_str().unwrap(), confirm["message"].as_str().unwrap(), confirm["label"].as_str().unwrap())));
            }
        }
        // A state a newer box names reads as not signed in.
        assert_eq!(serde_json::from_value::<State>(json!("somethingNew")).unwrap(), State::SignedOut);
    }

    #[test]
    fn a_failure_is_shown_in_the_boxs_words() {
        let vectors: Value = serde_json::from_str(include_str!("../../../protocol/vectors/sign-in.json")).unwrap();
        for case in vectors["failures"].as_array().unwrap() {
            let status: Status = serde_json::from_value(json!({ "status": case["status"], "message": case["message"], "failure": case["failure"] })).unwrap();
            assert_eq!(status.failure_words().as_deref(), case["failure"].as_str());
        }
        let pending: Status = serde_json::from_value(json!({ "status": "pending", "message": "Downloading…" })).unwrap();
        assert_eq!(pending.failure_words(), None);
    }
}
