//! Resident-owned Add attempts. The SSH job owns its subprocesses and the
//! setup writer issues enrollment only after the remote account was checked.

pub(crate) mod account_scripts;
mod address;
mod connect;
pub(crate) mod fresh;
mod local_reservation;
mod saved_machine;
mod transport;
mod uninstall;
mod owner;
use owner::*;

#[cfg(unix)]
pub(crate) use connect::is_reservation_token;
pub(crate) use fresh::finish as finish_seed_for_member;
pub(crate) use local_reservation::LocalReservation;
pub use saved_machine::{SavedMachine, SavedOutput, with_saved_machine};

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use kuvo_protocol::routes::*;
use kuvo_server::{Access, Refusal, Registry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use self::{address::Address, connect::Destination, transport::HostKey};
use crate::{
    SetupHandle,
    actor::{Command, Response, computer_requests::ComputerRequest},
    edits::Submitter,
    preferences,
    routes::{response_refusal, submitter, typed},
    seed::source::Selection,
    storage::Files,
};

const PHONE_LINK: &str = "phone-link.json";

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Working,
    Asking,
    Stopping,
    Failed,
    Done,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StepState {
    Waiting,
    Now,
    Done,
    Failed,
}

#[derive(Clone, Deserialize, Serialize)]
struct Step {
    id: String,
    title: String,
    state: StepState,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Failure {
    title: String,
    message: String,
    again: bool,
}

struct AddError {
    title: Option<String>,
    message: String,
    outcome: FailureOutcome,
    again: bool,
}

enum FailureOutcome {
    Operation,
    AccountOccupied,
    RollbackUnconfirmed,
    ReservationCleanup(Option<Completed>),
}

impl AddError {
    fn titled(title: String, message: String) -> Self {
        Self {
            title: Some(title),
            ..Self::from(message)
        }
    }

    fn occupied(name: &str) -> Self {
        Self {
            outcome: FailureOutcome::AccountOccupied,
            ..Self::permanent(format!(
                "Kuvo Code on {name} already belongs to another setup. To add this computer, connect over SSH to your own OS account."
            ))
        }
    }

    fn permanent(message: String) -> Self {
        Self {
            again: false,
            ..Self::from(message)
        }
    }
}

impl From<String> for AddError {
    fn from(message: String) -> Self {
        Self {
            title: None,
            message,
            outcome: FailureOutcome::Operation,
            again: true,
        }
    }
}

impl From<&str> for AddError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Computer {
    key: String,
    name: String,
}

enum Completed {
    New(Computer),
    Known(Computer),
    Uninstalled,
}

impl Completed {
    fn computer(self) -> Option<Computer> {
        match self {
            Self::New(computer) | Self::Known(computer) => Some(computer),
            Self::Uninstalled => None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Attempt {
    id: String,
    kind: String,
    destination: String,
    name: String,
    state: State,
    title: String,
    steps: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    credentials: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    computer: Option<Computer>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    known: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    save: Option<crate::Receipt>,
}

impl Attempt {
    fn new(id: String, address: &Address) -> Self {
        let name = preferences::truncate(address.as_str(), 100);
        let steps = [
            ("checking", "Checking it"),
            ("files", "Copying Kuvo Code"),
            ("engine", "Copying the engine"),
            ("starting", "Starting Kuvo Code there"),
            ("seeding", "Copying your keys and sign-ins"),
            ("joining", "Adding it to your computers"),
        ]
        .into_iter()
        .map(|(id, title)| Step {
            id: id.into(),
            title: title.into(),
            state: StepState::Waiting,
            detail: None,
        })
        .collect();
        Self {
            id,
            kind: "add".into(),
            destination: address.as_str().into(),
            title: format!("Adding {name}…"),
            name,
            steps,
            credentials: None,
            state: State::Working,
            question: None,
            failure: None,
            computer: None,
            known: false,
            save: None,
        }
    }

    fn uninstall(id: String, target: &uninstall::Target) -> Self {
        Self {
            id,
            kind: "uninstall".into(),
            destination: target.destination.as_str().into(),
            name: target.name.clone(),
            state: State::Working,
            title: format!("Uninstalling Kuvo Code from {}…", target.name),
            steps: [
                ("checking", "Reaching it"),
                ("removing", "Stopping and removing Kuvo Code"),
                ("forgetting", "Taking it off your computers"),
            ]
            .into_iter()
            .map(|(id, title)| Step {
                id: id.into(),
                title: title.into(),
                state: StepState::Waiting,
                detail: None,
            })
            .collect(),
            credentials: None,
            question: None,
            failure: None,
            computer: None,
            known: false,
            save: None,
        }
    }

    fn fail(&mut self, error: AddError) {
        self.state = State::Failed;
        self.question = None;
        self.title = if self.kind == "uninstall" {
            format!("Couldn’t uninstall from {}", self.name)
        } else {
            format!("Couldn’t add {}", self.name)
        };
        self.failure = Some(Failure {
            title: error.title.unwrap_or_else(|| self.title.clone()),
            message: error.message,
            again: error.again,
        });
        if let FailureOutcome::ReservationCleanup(Some(completed)) = error.outcome {
            self.known = matches!(completed, Completed::Known(_));
            self.computer = completed.computer();
        }
        for step in &mut self.steps {
            if step.state == StepState::Now {
                step.state = StepState::Failed;
            }
        }
    }
}

struct Active {
    seen: Attempt,
    selection: Option<[u8; 32]>,
    stop: Arc<AtomicBool>,
    answer: Option<oneshot::Sender<()>>,
    done: watch::Receiver<()>,
    committed: bool,
}

impl Active {
    fn cancel(&mut self) {
        if self.committed || self.stop.swap(true, Ordering::AcqRel) {
            return;
        }
        self.answer = None;
        self.seen.question = None;
        self.seen.state = State::Stopping;
        self.seen.title = "Stopping…".into();
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
pub(crate) struct Adding {
    setup: SetupHandle,
    commands: mpsc::Sender<Message>,
    views: watch::Receiver<Vec<Attempt>>,
    files: Files,
}

pub(crate) enum Action {
    Page,
    Start(Value),
    Answer { id: String, input: Value },
    Cancel(String),
}

impl Action {
    pub(crate) fn wire(&self) -> (&'static str, String, Option<Value>) {
        match self {
            Self::Page => ("GET", "add".into(), None),
            Self::Start(input) => ("POST", "add".into(), Some(input.clone())),
            Self::Answer { id, input } => ("POST", format!("answer/{id}"), Some(input.clone())),
            Self::Cancel(id) => ("DELETE", id.clone(), None),
        }
    }

    pub(crate) fn read(method: &str, item: &str, input: Option<Value>) -> Option<Self> {
        fn valid(id: &str) -> bool {
            id.strip_prefix("add_").is_some_and(|suffix| {
                (1..=40).contains(&suffix.len())
                    && suffix
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
        }
        match (method, item) {
            ("GET", "add") => Some(Self::Page),
            ("POST", "add") => Some(Self::Start(input.unwrap_or_default())),
            ("POST", item) => {
                let id = item.strip_prefix("answer/").filter(|id| valid(id))?;
                Some(Self::Answer {
                    id: id.into(),
                    input: input.unwrap_or_default(),
                })
            }
            ("DELETE", item) if valid(item) => Some(Self::Cancel(item.into())),
            _ => None,
        }
    }

    pub(crate) fn changes(&self) -> bool {
        !matches!(self, Self::Page)
    }
}

enum Change {
    Start(Address, Submitter, WindowsMode, Selection),
    Uninstall(uninstall::Target, Submitter),
    Answer(String, Value),
    Cancel(String),
}

#[derive(Clone, Copy, PartialEq)]
enum WindowsMode {
    Wsl,
    Native,
}

enum Progress {
    Step(&'static str, StepState, String),
    Name(String),
    ChosenCredentials(Vec<String>),
    HostKey(Vec<HostKey>, bool, oneshot::Sender<()>),
    RecoverAccount(String, oneshot::Sender<()>),
    UninstallCommitted(Option<crate::Receipt>),
    Done(Result<Completed, AddError>),
}

enum Work {
    Add(Address, RemovalRevisions, Selection),
    Uninstall(uninstall::Target, Option<watch::Receiver<()>>),
}

pub(crate) type RemovalRevisions = BTreeMap<String, u64>;

enum Message {
    Client(Change, oneshot::Sender<Result<Value, Denied>>),
    Job(String, Progress),
}

impl SetupHandle {
    pub fn register_ssh(&self, routes: &mut Registry, home: &Path) {
        let adding = Arc::new(Adding::new(self.clone(), home.into()));
        self.ssh_routes.send_replace(Some(Arc::downgrade(&adding)));
        let route = adding.clone();
        routes.register::<get_kuvo_computers_add::Spec, _, _>(Access::Any, move |_| {
            let route = route.clone();
            async move { typed::<get_kuvo_computers_add::Spec, 200>(route.followed_page().await) }
        });
        let route = adding.clone();
        routes.register::<get_kuvo_computers_add_events::Spec, _, _>(Access::Any, move |_| {
            let route = route.clone();
            async move {
                let mut attempts = route.views.clone();
                let mut setup = route.setup.views.clone();
                Ok(kuvo_server::RouteReply::ndjson::<200>(async_stream::stream! {
                    let mut before = Value::Null;
                    loop {
                        let next = route.followed_page().await;
                        if next != before {
                            let line = serde_json::from_value(next.clone())
                                .map_err(std::io::Error::other)
                                .and_then(kuvo_server::JsonLine::<get_kuvo_computers_add_events::Spec, 200>::new);
                            before = next;
                            yield line;
                        }
                        tokio::select! {
                            result = attempts.changed() => if result.is_err() { break; },
                            result = setup.changed() => if result.is_err() { break; },
                            () = tokio::time::sleep(std::time::Duration::from_millis(1500)), if route.member() => {},
                        }
                    }
                }))
            }
        });
        let route = adding.clone();
        routes.register::<post_kuvo_computers_add::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let route = route.clone();
                async move {
                    let response = route
                        .follow(
                            Action::Start(body(&call.request.body)),
                            submitter(&call.request.caller)?,
                        )
                        .await?;
                    if response.status == 202 {
                        typed::<post_kuvo_computers_add::Spec, 202>(response.value)
                    } else {
                        Err(response_refusal(response))
                    }
                }
            },
        );
        let route = adding.clone();
        routes.register::<post_kuvo_computers_key_uninstall::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let route = route.clone();
                async move {
                    let key = call.param("key").unwrap_or_default();
                    let by = submitter(&call.request.caller)?;
                    let result = route.begin_uninstall(key, by).await;
                    match result {
                        Ok(value) => typed::<post_kuvo_computers_key_uninstall::Spec, 202>(value),
                        Err(error) => Err(response_refusal(Response {
                            status: error.status,
                            value: error.value,
                        })),
                    }
                }
            },
        );
        let route = adding.clone();
        routes.register::<post_kuvo_computers_add_id_answer::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let route = route.clone();
                async move {
                    let id = call.param("id").unwrap_or_default().to_owned();
                    let action = Action::Answer {
                        id,
                        input: body(&call.request.body),
                    };
                    let response = route
                        .follow(action, submitter(&call.request.caller)?)
                        .await?;
                    if response.status == 200 {
                        typed::<post_kuvo_computers_add_id_answer::Spec, 200>(response.value)
                    } else {
                        Err(response_refusal(response))
                    }
                }
            },
        );
        routes.register::<delete_kuvo_computers_add_id::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let route = adding.clone();
                async move {
                    let id = call.param("id").unwrap_or_default().to_owned();
                    let response = route
                        .follow(Action::Cancel(id), submitter(&call.request.caller)?)
                        .await?;
                    if response.status == 200 {
                        typed::<delete_kuvo_computers_add_id::Spec, 200>(response.value)
                    } else {
                        Err(response_refusal(response))
                    }
                }
            },
        );
    }
}

impl Adding {
    fn new(setup: SetupHandle, home: PathBuf) -> Self {
        let files = Files::new(home);
        let (commands, incoming) = mpsc::channel(64);
        let (changed, views) = watch::channel(Vec::new());
        let kept = files
            .read::<Vec<Attempt>>("run/adding.json")
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut owner = Owner {
            active: Vec::new(),
            finished: kept.into_iter().take(8).collect(),
            setup: setup.clone(),
            files: files.clone(),
            changed,
            asks: 0,
            reservations: Arc::default(),
        };
        for attempt in &mut owner.finished {
            if matches!(
                attempt.state,
                State::Working | State::Asking | State::Stopping
            ) {
                attempt.fail("Kuvo Code on this computer started again before this finished. Try again: it goes on from what's done.".into());
            }
        }
        owner.changed.send_replace(owner.snapshot());
        tokio::spawn(owner.run(incoming, commands.downgrade()));
        Self {
            setup,
            commands,
            views,
            files,
        }
    }

    async fn allowed(&self, by: Submitter) -> Result<Vec<Value>, Denied> {
        let answer = self
            .setup
            .request_command(Command::SshAdmission(by))
            .await
            .map_err(|error| Denied::new(503, error.to_string()))?;
        if answer.status != 200 {
            return Err(Denied {
                status: answer.status,
                value: answer.value,
            });
        }
        let name = local_name(&self.setup);
        if !connect::has_release(self.files.root()) {
            return Err(Denied::new(
                503,
                format!(
                    "Kuvo Code on {name} has no files of its own to give another computer yet. Update Kuvo Code here, then try again."
                ),
            ));
        }
        saved_machines(&self.files).map_err(|_| {
            refuse(
                503,
                format!("{name}’s list of machines can’t be read right now."),
            )
        })
    }

    /// Whether `by` may answer or stop a try this computer has: only a client still paired with
    /// the setup, whether or not this computer could add another now.
    async fn may_handle_tries(&self, by: Submitter) -> Result<(), Denied> {
        // (The admission asks about the client first: any other refusal means it's current.)
        match self.setup.request_command(Command::SshAdmission(by)).await {
            Ok(answer) if answer.status == 403 => Err(Denied {
                status: answer.status,
                value: answer.value,
            }),
            _ => Ok(()),
        }
    }

    async fn page(&self) -> Value {
        let tries = self.views.borrow().clone();
        let ssh_connections = saved_connections(&self.files).unwrap_or_default();
        let roster = self.setup.rosters().borrow().clone();
        // COMPAT(2027-03-11): Use the older directly enrolled roster until the signed setup roster exists. Goes when no supported peer, client or rollback release uses the earlier protocol.
        let legacy = if roster.is_none() {
            self.files.read::<crate::model::Link>("run/link.json").ok().flatten()
                .filter(|link| link.setup.is_none())
                .map(|link| kuvo_peers::devices::legacy_members(&link.extra, link.key.as_deref()))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let retry_ids = roster.as_ref().map(|roster| roster.members.as_slice()).unwrap_or(&legacy);
        #[derive(Serialize)]
        struct ListedAttempt<'a> {
            #[serde(flatten)]
            attempt: &'a Attempt,
            #[serde(rename = "retryKey", skip_serializing_if = "Option::is_none")]
            retry_key: Option<String>,
        }
        let tries = tries.iter().map(|attempt| {
            let retry_key = if attempt.kind != "add"
                && attempt.failure.as_ref().is_some_and(|failure| failure.again)
            {
                retry_ids.iter()
                    .find(|peer| {
                        let key = kuvo_wire::keys::encode(&peer.key);
                        peer.id.as_deref() == Some(attempt.destination.as_str())
                            || ssh_connections.get(&key).is_some_and(|saved| saved.destination == attempt.destination)
                    })
                    .map(|peer| kuvo_wire::keys::encode(&peer.key))
            } else {
                None
            };
            ListedAttempt { attempt, retry_key }
        }).collect::<Vec<_>>();
        let saved = match self.allowed(Submitter::Computer).await {
            Ok(saved) => saved,
            Err(reason) => {
                return json!({"can": false, "why": reason.value["message"], "hosts": [], "tries": tries});
            }
        };
        let env = std::env::vars_os().collect();
        let account = kuvo_os::platform::Account::current()
            .and_then(|user| user.home_folder(kuvo_os::platform::Platform::current(), &env));
        let taken = saved
            .iter()
            .flat_map(|record| {
                record["destination"].as_str().into_iter().chain(
                    record["otherAddresses"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                )
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hosts = account
            .map(|account| address::suggestions(&account, &taken))
            .unwrap_or_default();
        json!({"can": true, "hosts": hosts, "tries": tries})
    }

    fn member(&self) -> bool {
        self.setup.views.borrow().setup["you"]["role"] == "member"
    }

    /// The addresses Kuvo Code is being uninstalled from now, for the computers list.
    pub(crate) fn uninstalling(&self) -> std::collections::BTreeSet<String> {
        self.views
            .borrow()
            .iter()
            .filter(|attempt| {
                attempt.kind == "uninstall"
                    && matches!(attempt.state, State::Working | State::Asking | State::Stopping)
            })
            .map(|attempt| attempt.destination.clone())
            .collect()
    }

    async fn follow(&self, action: Action, by: Submitter) -> Result<Response, Refusal> {
        if self.member() {
            self.setup
                .request(Command::ComputerViaMain(ComputerRequest::Ssh(action), by))
                .await
        } else {
            Ok(self.execute(action, by).await)
        }
    }

    async fn followed_page(&self) -> Value {
        match self.follow(Action::Page, Submitter::Computer).await {
            Ok(answer) if answer.status == 200 => answer.value,
            Ok(answer) => {
                json!({"can": false, "why": answer.value["message"], "hosts": [], "tries": []})
            }
            Err(_) => {
                json!({"can": false, "why": "This computer can't reach your main computer.", "hosts": [], "tries": []})
            }
        }
    }

    pub(crate) async fn execute(&self, action: Action, by: Submitter) -> Response {
        if matches!(action, Action::Page) {
            return Response::ok(self.page().await);
        }
        let result = async {
            let (status, change) = match action {
                Action::Start(value) => {
                    self.allowed(by.clone()).await?;
                    (202, start(value, by)?)
                }
                Action::Answer { id, input } => {
                    self.may_handle_tries(by).await?;
                    (200, Change::Answer(id, input))
                }
                Action::Cancel(id) => {
                    self.may_handle_tries(by).await?;
                    (200, Change::Cancel(id))
                }
                Action::Page => unreachable!("the page is read separately"),
            };
            Ok(Response {
                status,
                value: self.change(change).await?,
            })
        }
        .await;
        result.unwrap_or_else(|error: Denied| Response {
            status: error.status,
            value: error.value,
        })
    }

    async fn change(&self, change: Change) -> Result<Value, Denied> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Message::Client(change, reply))
            .await
            .map_err(|_| unavailable())?;
        result.await.map_err(|_| unavailable())?
    }

    async fn begin_uninstall(&self, key: &str, by: Submitter) -> Result<Value, Denied> {
        let saved = self.allowed(by.clone()).await?;
        let target = uninstall::Target::read(&self.files, &saved, key)?;
        self.change(Change::Uninstall(target, by)).await
    }
}

/// The address this computer set the computer `peer` up at over SSH, while it can still reach it
/// there: none for one it didn't set up, or whose saved address no longer reads as one.
pub(crate) fn set_up_at(
    files: &Files,
    saved: &[Value],
    link: &crate::model::Link,
    peer: &crate::model::Peer,
) -> Option<String> {
    saved_ssh_destination(files, saved, link, peer)
        .ok()
        .flatten()
        .filter(|destination| Address::read(destination).is_ok())
}

/// The computers this one set up over SSH, by key, at the addresses it set them up at. None while
/// its list of machines can't be read (TS `canAdd` refuses then).
pub(crate) fn saved_connections(
    files: &Files,
) -> Option<std::collections::BTreeMap<String, kuvo_peers::manage::SavedSsh>> {
    let link = files.read::<crate::model::Link>("run/link.json").ok().flatten()?;
    let saved = saved_machines(files).ok()?;
    let roster = link.member_list().ok()?;
    Some(
        roster
            .boxes
            .iter()
            .filter_map(|peer| {
                let destination = set_up_at(files, &saved, &link, peer)?;
                let distro = saved.iter().find(|row| row["destination"] == destination)
                    .and_then(|row| row["wslDistro"].as_str())
                    .filter(|name| kuvo_os::ssh_address::distro_name(name))
                    .map(str::to_owned);
                Some((peer.key.clone(), kuvo_peers::manage::SavedSsh { destination, distro }))
            })
            .collect(),
    )
}

/// Whether this computer has a release of its own to give another computer.
pub(crate) fn can_give_release(files: &Files) -> bool {
    connect::has_release(files.root())
}

fn local_name(setup: &SetupHandle) -> String {
    let view = setup.views.borrow();
    view.setup["computers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|peer| peer["key"] == view.setup["you"]["key"])
        .and_then(|peer| peer["name"].as_str())
        .unwrap_or("This computer")
        .to_owned()
}

pub(crate) fn saved_machines(files: &Files) -> Result<Vec<Value>, crate::Error> {
    let unreadable = || crate::Error::Invalid("saved list of machines");
    if let Some(records) = files.read::<Vec<Value>>("machines.json")? {
        if records.iter().all(|row| row["destination"].is_string()) {
            return Ok(records);
        }
        return Err(unreadable());
    }
    if let Some(links) =
        kept_hosts_files(files).read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        && let Some(machines) = links.get("machines").filter(|value| !value.is_null())
        && !machines.as_object().is_some_and(|items| items.is_empty())
    {
        return Err(unreadable());
    }
    Ok(Vec::new())
}

fn kept_hosts_files(files: &Files) -> Files {
    if kuvo_os::platform::ON_MAC
        && kuvo_os::mac_box::started_by_mac_app()
        && let Some(parent) = files.root().parent()
    {
        Files::new(parent.to_owned())
    } else {
        files.clone()
    }
}

/// The key the phone link knew a saved machine by (`phone-link.json` `machines`), if it did.
pub(crate) fn saved_host_key(files: &Files, destination: &str) -> Result<Option<String>, crate::Error> {
    Ok(kept_hosts_files(files)
        .read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        .and_then(|whole| whole.get("machines")?.get(destination)?.get("key")?.as_str().map(str::to_owned)))
}

pub(crate) fn keep_ssh_host(
    files: &Files,
    destination: &str,
    peer: &crate::model::Peer,
) -> Result<(), crate::Error> {
    let files = kept_hosts_files(files);
    let path = files.path("phone-link.json.lock");
    let _lock = kuvo_store::locks::OwnedLock::acquire(&path, std::time::Duration::from_secs(2))
        .map_err(|source| crate::Error::File {
            action: "locking the saved SSH hosts at",
            path,
            source,
        })?;
    let mut whole = files
        .read::<serde_json::Map<String, Value>>(PHONE_LINK)?
        .unwrap_or_default();
    let mut machines = whole
        .remove("machines")
        .and_then(|value| match value {
            Value::Object(machines) => Some(machines),
            _ => None,
        })
        .unwrap_or_default();
    machines.insert(
        destination.into(),
        json!({
            "name": peer.name, "address": peer.address, "key": peer.key,
            "sign": peer.sign, "anotherMac": false, "peers": true,
        }),
    );
    whole.insert("machines".into(), Value::Object(machines));
    files.write(PHONE_LINK, &whole)
}

pub(crate) fn saved_ssh_destination(
    files: &Files,
    saved: &[Value],
    link: &crate::model::Link,
    peer: &crate::model::Peer,
) -> Result<Option<String>, crate::Error> {
    let kept = kept_hosts_files(files)
        .read::<Value>(PHONE_LINK)?
        .unwrap_or_default();
    Ok(saved.iter().find_map(|row| {
        let destination = row["destination"].as_str()?;
        if let Some(bound) = kept["machines"][destination]["key"].as_str() {
            return (bound == peer.key).then(|| destination.to_owned());
        }
        // Earlier Rust enrollments kept their address on the roster. The local
        // issuer's retained claim ties that record to the same peer.
        (peer.extra.get("id").and_then(Value::as_str) == Some(destination)
            && link.installer_invites.values().any(|invite| {
                invite
                    .claim
                    .as_ref()
                    .is_some_and(|claim| claim.matches(peer))
            }))
        .then(|| destination.to_owned())
    }))
}

pub(crate) fn forget_ssh_destination(
    files: &Files,
    link: &crate::model::Link,
    destination: &str,
) -> Result<(), crate::Error> {
    let mut saved = saved_machines(files)?;
    if let Some(kept) = kept_hosts_files(files).read::<Value>(PHONE_LINK)?
        && let Some(key) = kept["machines"][destination]["key"].as_str()
        && link.member_list()?.boxes.iter().any(|peer| peer.key == key)
    {
        return Ok(());
    }
    let before = saved.len();
    saved.retain(|row| row["destination"] != destination);
    if saved.len() != before {
        files.write("machines.json", &saved)?;
    }
    Ok(())
}

struct Denied {
    status: u16,
    value: Value,
}

impl Denied {
    fn new(status: u16, message: String) -> Self {
        Self {
            status,
            value: json!({"message": message}),
        }
    }
}

fn body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

fn refuse(status: u16, message: impl Into<String>) -> Denied {
    Denied::new(status, message.into())
}

fn unavailable() -> Denied {
    refuse(
        503,
        "Kuvo’s local server did not answer. Check the add attempts before retrying.",
    )
}

fn start(value: Value, by: Submitter) -> Result<Change, Denied> {
    if value.get("replace").is_some_and(|item| {
        !item
            .as_str()
            .is_some_and(|v| crate::model::safe_token(v, 43, 43))
    }) {
        return Err(refuse(400, "Choose the previous membership by its key."));
    }
    if value
        .get("discardLocalPairings")
        .is_some_and(|item| !item.is_boolean())
    {
        return Err(refuse(400, "Choose whether to discard local pairings."));
    }
    let destination = Address::read(value["destination"].as_str().unwrap_or(""))
        .map_err(|message| refuse(400, message))?;
    let selection = Selection::read(value.get("credentials").cloned())
        .ok_or_else(|| refuse(400, "Choose sign-ins and keys by their checklist IDs."))?;
    let windows = match value.get("windows") {
        None => WindowsMode::Wsl,
        Some(value) if value == "native" => WindowsMode::Native,
        Some(value) if value == "wsl" => WindowsMode::Wsl,
        Some(_) => return Err(refuse(400, "Choose native Windows or WSL.")),
    };
    Ok(Change::Start(destination, by, windows, selection))
}
