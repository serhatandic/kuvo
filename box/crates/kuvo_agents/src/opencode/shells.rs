//! Shell commands an OpenCode conversation left running when its turn ended: kept in the
//! conversation's background work, watched through OpenCode's events and shell routes, and ended
//! once in a new turn that carries its exit status and the last lines it printed.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use futures_util::future::BoxFuture;
use reqwest::Method;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use crate::{
    background::{Background, CommandSource, Printed, WorkOrder, now},
    inbox::{Delivery, Input, Synthetic},
    session_store::SessionStore,
};

use super::{
    own_runs::OwnRuns,
    server::{self, Caller, Event, Kind, Server},
    thread::active_id,
};

/// How often a running command is asked about when its server sends no end event.
const POLL: Duration = Duration::from_millis(350);
/// How long OpenCode has to have let a command's end go by, as its own state says, before Kuvo
/// starts the turn itself: enough for its report to be sent and heard.
const LET_GO: Duration = if cfg!(test) { Duration::from_millis(1500) } else { Duration::from_secs(5) };
/// How long that state can't be read before Kuvo starts the turn anyway. OpenCode runs one turn of
/// a session at a time, so it never runs beside one begun meanwhile.
const UNREADABLE: Duration = if cfg!(test) { Duration::from_secs(4) } else { Duration::from_secs(60) };
/// The most output characters carried into the new turn.
const TAIL_CHARS: usize = 2_000;
/// The most output lines carried into the new turn.
const TAIL_LINES: usize = 12;

/// A command an OpenCode conversation started and may still be running after its turn.
#[derive(Default)]
struct Tracked {
    background: String,
    command: String,
    /// The turn that started it ended while it was still running.
    outlived: bool,
    /// You stopped the conversation.
    stopped: bool,
    /// Nothing more is to come of it: its end was told, or a turn for it began.
    done: bool,
}

#[derive(Default)]
struct State {
    commands: HashMap<String, Tracked>,
    seen: HashMap<String, ()>,
    order: VecDeque<String>,
}

impl State {
    fn remember(&mut self, shell: &str) {
        if self.seen.insert(shell.to_owned(), ()).is_none() {
            self.order.push_back(shell.to_owned());
            while self.order.len() > 256 {
                if let Some(old) = self.order.pop_front() {
                    self.seen.remove(&old);
                }
            }
        }
    }
}

pub(super) struct Shells {
    server: Server,
    session: String,
    directory: PathBuf,
    background: Background,
    completion: Option<SessionStore>,
    own: Arc<OwnRuns>,
    state: Mutex<State>,
    stopped: CancellationToken,
}

/// What became of a command, fetched or heard.
#[derive(Default)]
struct ShellEnd {
    exit: Option<i32>,
    status: Option<String>,
    output: Option<String>,
    lost: bool,
}

impl Shells {
    pub fn new(
        server: Server,
        session: &str,
        directory: PathBuf,
        background: Background,
        completion: Option<SessionStore>,
        own: Arc<OwnRuns>,
    ) -> Arc<Self> {
        Arc::new(Self {
            server,
            session: session.to_owned(),
            directory,
            background,
            completion,
            own,
            state: Mutex::new(State::default()),
            stopped: CancellationToken::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether any command it started is still running.
    pub fn keeps_working(&self) -> bool {
        self.state().commands.values().any(|command| !command.done)
    }

    /// The steps of `session` (this conversation or a subagent of it) whose command OpenCode
    /// never started, with nothing asked about them.
    pub fn never_started(&self, session: &str, calls: HashSet<String>) {
        self.background.set_unstarted(session, calls);
    }

    /// Tracks `shell`, started in the native session `native` with `command`, as a running
    /// background command.
    pub fn started(
        self: &Arc<Self>,
        caller: &Caller,
        native: &str,
        shell: &str,
        command: &str,
    ) -> bool {
        let started = now();
        let mut state = self.state();
        if state.seen.contains_key(shell) || state.commands.contains_key(shell) {
            return false;
        }
        state.remember(shell);
        if crate::background::service(command) {
            self.own.service(shell);
        }
        let source = Arc::new(OpenCodeCommand {
            caller: caller.clone(),
            directory: self.directory.clone(),
            shell: shell.to_owned(),
        });
        let background = self.background.add(
            &self.session,
            &self.directory.to_string_lossy(),
            command,
            source,
            started,
            WorkOrder::next(),
            false,
        );
        state.commands.insert(
            shell.to_owned(),
            Tracked {
                background,
                command: command.to_owned(),
                ..Default::default()
            },
        );
        drop(state);
        let events = self.server.events();
        tokio::spawn(self.clone().watch(caller.clone(), native.to_owned(), shell.to_owned(), events));
        true
    }

    /// The turn finished: every command still running has now outlived a turn. A stopped
    /// conversation never wakes any of them.
    pub fn turn_ended(&self, stopped: bool) {
        let mut state = self.state();
        for command in state.commands.values_mut() {
            if command.done {
                continue;
            }
            if stopped {
                command.stopped = true;
            } else {
                command.outlived = true;
            }
        }
    }

    /// This conversation was closed or removed: none of its commands starts a turn.
    pub fn close(&self) {
        self.stopped.cancel();
        self.turn_ended(true);
    }

    /// Reconstructs running commands from OpenCode's transcript after the resident took the
    /// conversation up again.
    pub async fn restore(self: &Arc<Self>, caller: &Caller, native: &str, rows: &[Value], first: &str) {
        let mut found: HashMap<String, (String, bool)> = HashMap::new();
        let first = rows.iter().position(|row| row["id"] == first).unwrap_or(rows.len());
        for (at, row) in rows.iter().enumerate() {
            for part in row["content"].as_array().into_iter().flatten() {
                if part["type"] != "tool" || part["name"] != "shell" {
                    continue;
                }
                let state = &part["state"];
                if state["status"] != "completed" || state["metadata"]["status"] != "running" {
                    continue;
                }
                let Some(shell) = state["metadata"]["shellID"].as_str() else { continue };
                let command = state["input"]["command"].as_str().unwrap_or("").to_owned();
                found.insert(shell.to_owned(), (command, at >= first));
            }
        }
        for (shell, (command, in_current_turn)) in found {
            let Some(info) = shell_info(caller, &self.directory, &shell).await else {
                continue;
            };
            if info.status.as_deref() != Some("running") {
                continue;
            }
            if !self.started(caller, native, &shell, &command) {
                continue;
            }
            let mut state = self.state();
            if let Some(tracked) = state.commands.get_mut(&shell) {
                tracked.command = if command.is_empty() { info.command } else { command };
                if !in_current_turn {
                    tracked.outlived = true;
                }
            }
        }
    }

    async fn watch(
        self: Arc<Self>,
        caller: Caller,
        native: String,
        shell: String,
        mut events: tokio::sync::broadcast::Receiver<Arc<Event>>,
    ) {
        let mut poll = tokio::time::interval(POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        poll.tick().await;
        let end = loop {
            if self.stopped.is_cancelled() {
                break ShellEnd { lost: true, ..Default::default() };
            }
            tokio::select! {
                () = self.stopped.cancelled() => break ShellEnd { lost: true, ..Default::default() },
                result = events.recv() => match result {
                    Ok(event) => {
                        if let Some(end) = self.heard(&event, &shell) {
                            break end;
                        }
                        if event.kind == Kind::Exited {
                            break ShellEnd { lost: true, ..Default::default() };
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        if let Some(end) = poll_shell(&caller, &self.directory, &shell).await {
                            break end;
                        }
                    }
                    Err(RecvError::Closed) => {
                        if let Some(end) = poll_shell(&caller, &self.directory, &shell).await {
                            break end;
                        }
                        return self.end_without_result(&shell);
                    }
                },
                _ = poll.tick() => {
                    if let Some(end) = poll_shell(&caller, &self.directory, &shell).await {
                        break end;
                    }
                }
            }
        };
        self.finish(&caller, &native, &shell, end).await;
    }

    fn heard(&self, event: &Event, shell: &str) -> Option<ShellEnd> {
        if event.name == "shell.exited" {
            let data = &event.data;
            let id = data["id"].as_str()
                .or_else(|| data.pointer("/shell/id").and_then(Value::as_str))
                .or_else(|| data.pointer("/info/id").and_then(Value::as_str));
            if id == Some(shell) {
                return Some(ShellEnd {
                    exit: exit_of(data),
                    status: data["status"].as_str().map(str::to_owned),
                    ..Default::default()
                });
            }
        }
        if event.name == "session.shell.ended" {
            let data = &event.data;
            if data["shell"]["id"].as_str() == Some(shell) {
                return Some(ShellEnd {
                    exit: exit_of(&data["shell"]),
                    status: data["shell"]["status"].as_str().map(str::to_owned),
                    output: data["output"].as_str().map(str::to_owned)
                        .or_else(|| data["output"]["output"].as_str().map(str::to_owned)),
                    ..Default::default()
                });
            }
        }
        if event.kind == Kind::InboxEnqueued {
            let item = &event.data["item"];
            let metadata = &item["payload"]["metadata"];
            if item["type"] == "synthetic"
                && metadata["source"] == "shell"
                && metadata["shellID"].as_str() == Some(shell)
            {
                let output = metadata["output"].clone();
                return Some(ShellEnd {
                    exit: exit_of(&output).or_else(|| exit_of(metadata)),
                    status: metadata["state"].as_str().map(str::to_owned),
                    output: item["payload"]["text"]
                        .as_str()
                        .and_then(synthetic_output),
                    ..Default::default()
                });
            }
        }
        None
    }

    async fn finish(&self, caller: &Caller, native: &str, shell: &str, end: ShellEnd) {
        if end.lost {
            return self.end_without_result(shell);
        }
        let (background, command, outlived, stopped) = {
            let state = self.state();
            let Some(tracked) = state.commands.get(shell).filter(|tracked| !tracked.done) else {
                return;
            };
            (
                tracked.background.clone(),
                tracked.command.clone(),
                tracked.outlived,
                tracked.stopped,
            )
        };
        if !outlived || stopped {
            self.settle(shell);
            self.background.end(&background, end.exit);
            return;
        }
        let info = if end.exit.is_none() || command.is_empty() {
            shell_info(caller, &self.directory, shell).await
        } else {
            None
        };
        let exit = end.exit.or_else(|| info.as_ref().and_then(|info| info.exit));
        let status = end.status.or_else(|| info.as_ref().and_then(|info| info.status.clone()));
        let command = if command.is_empty() {
            info.as_ref().map(|info| info.command.clone()).unwrap_or_default()
        } else {
            command
        };
        let _delivery = self.background.delivering(&background);
        self.background.end(&background, exit);
        // (Not settled yet: the conversation stays open for what comes of it.)
        if self.let_go(caller, native, shell).await {
            let output = match end.output.filter(|text| !text.is_empty()) {
                Some(text) => text,
                None => shell_output(caller, &self.directory, shell).await.map(|(text, _)| text).unwrap_or_default(),
            };
            if !self.is_over(shell) {
                let (note, text) = command_message(&command, status.as_deref(), exit, &output);
                self.admit(shell, note, text, crate::background::service(&command)).await;
            }
        }
        self.settle(shell);
    }

    fn settle(&self, shell: &str) {
        if let Some(tracked) = self.state().commands.get_mut(shell) {
            tracked.done = true;
        }
    }

    /// Whether the command's end needs nothing more: OpenCode took it where a turn here hears it,
    /// or the conversation was stopped.
    fn is_over(&self, shell: &str) -> bool {
        self.own.told(shell) || self.stopped_for(shell) || self.stopped.is_cancelled()
    }

    /// Waits for what becomes of an ended command: true once OpenCode let its end go by, so that
    /// Kuvo is to start the turn; false once it's over. OpenCode reports the end into the session
    /// and runs it, one run at a time. While it's at work with a report a turn here will hear,
    /// however long its first step takes, that run is the one. Quiet, or at work in a run nobody
    /// here follows, it isn't coming; and nothing runs on a server that's gone.
    async fn let_go(&self, caller: &Caller, native: &str, shell: &str) -> bool {
        let mut since: Option<(bool, tokio::time::Instant)> = None;
        while !self.is_over(shell) {
            let read = self.at_work(caller, native).await;
            if read == Some(true) && self.own.will_tell(native, shell) {
                since = None;
            } else {
                let readable = read.is_some();
                let from = match since {
                    Some((before, from)) if before == readable => from,
                    _ => since.insert((readable, tokio::time::Instant::now())).1,
                };
                if from.elapsed() >= if readable { LET_GO } else { UNREADABLE } {
                    return true;
                }
            }
            tokio::time::sleep(POLL).await;
        }
        false
    }

    /// Whether OpenCode runs the session now. None where it doesn't say.
    async fn at_work(&self, caller: &Caller, native: &str) -> Option<bool> {
        match caller.call(Method::GET, "api/session/active", None, None).await {
            Ok(active) => active_id(&active["data"], native),
            // (It answered, so it's there.)
            Err(failure) if failure.status.is_some() => None,
            Err(_) => self.server.observe().await.is_none().then_some(false),
        }
    }

    fn stopped_for(&self, shell: &str) -> bool {
        self.state()
            .commands
            .get(shell)
            .is_some_and(|tracked| tracked.stopped)
    }

    fn end_without_result(&self, shell: &str) {
        let background = {
            let mut state = self.state();
            let Some(tracked) = state.commands.get_mut(shell) else {
                return;
            };
            if tracked.done {
                return;
            }
            tracked.done = true;
            tracked.background.clone()
        };
        self.background.end(&background, None);
    }

    async fn admit(&self, shell: &str, note: String, text: String, service: bool) {
        let Some(store) = self.completion.clone() else {
            return;
        };
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(format!("command-result:{}:{shell}", self.session));
        let id = format!("msg_{hash:x}");
        let mut input = Input::new(id, text, Vec::new(), Delivery::Steer);
        input.metadata = Some(Map::from_iter([(
            "kuvo".into(),
            if service { json!({"commandResult": true, "serviceResult": true}) } else { json!({"commandResult": true}) },
        )]));
        input.synthetic = Some(Synthetic {
            description: Some(note),
            metadata: service.then(|| Map::from_iter([("kuvo".into(), json!({"serviceResult": true}))])),
        });
        for attempt in 0..3 {
            match store.admit_completion(&self.session, input.clone()).await {
                Ok(()) => return,
                Err(error) => {
                    eprintln!(
                        "Kuvo could not keep the end of an OpenCode command in {}: {error}",
                        self.session
                    );
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
    }
}

struct OpenCodeCommand {
    caller: Caller,
    directory: PathBuf,
    shell: String,
}

impl CommandSource for OpenCodeCommand {
    fn output(&self) -> BoxFuture<'_, Printed> {
        Box::pin(async move {
            let (output, total) = shell_output(&self.caller, &self.directory, &self.shell)
                .await
                .map(|(output, size)| (output, size))
                .unwrap_or_default();
            Printed { output, total }
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self
                .caller
                .call(
                    Method::DELETE,
                    &format!("api/shell/{}", server::encode(&self.shell)),
                    None,
                    Some(&self.directory),
                )
                .await;
        })
    }
}

struct ShellInfo {
    status: Option<String>,
    exit: Option<i32>,
    command: String,
}


/// The output in a synthetic background result, without its `<background-result>` wrapper.
fn synthetic_output(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("<background-result") {
        let (_, content) = rest.split_once('>')?;
        let content = content.split("</background-result>").next().unwrap_or(content);
        let content = content.trim();
        return (!content.is_empty()).then(|| content.to_owned());
    }
    None
}

fn exit_of(value: &Value) -> Option<i32> {
    value["exit"]
        .as_i64()
        .or_else(|| value["exitCode"].as_i64())
        .and_then(|code| i32::try_from(code).ok())
}

async fn poll_shell(caller: &Caller, directory: &std::path::Path, shell: &str) -> Option<ShellEnd> {
    let info = shell_info(caller, directory, shell).await?;
    let status = info.status?;
    if status == "running" {
        return None;
    }
    Some(ShellEnd {
        exit: info.exit,
        status: Some(status),
        ..Default::default()
    })
}

async fn shell_info(caller: &Caller, directory: &std::path::Path, shell: &str) -> Option<ShellInfo> {
    let answer = caller
        .call(
            Method::GET,
            &format!("api/shell/{}", server::encode(shell)),
            None,
            Some(directory),
        )
        .await
        .ok()?;
    let data = &answer["data"];
    let status = data["status"].as_str().map(str::to_owned);
    Some(ShellInfo {
        status,
        exit: exit_of(data),
        command: data["command"].as_str().unwrap_or("").to_owned(),
    })
}

async fn shell_output(
    caller: &Caller,
    directory: &std::path::Path,
    shell: &str,
) -> Option<(String, u64)> {
    let size = shell_page(caller, directory, shell, 0, 1).await?.size;
    if size == 0 {
        return Some((String::new(), 0));
    }
    let limit = (TAIL_CHARS as u64 * 4).max(1);
    let from = size.saturating_sub(limit);
    let page = shell_page(caller, directory, shell, from, size - from).await?;
    let output = if from > 0 {
        page.output.trim_start_matches('\u{FFFD}').to_owned()
    } else {
        page.output
    };
    Some((output, size))
}

struct Page {
    output: String,
    size: u64,
}

async fn shell_page(
    caller: &Caller,
    directory: &std::path::Path,
    shell: &str,
    cursor: u64,
    limit: u64,
) -> Option<Page> {
    let answer = caller
        .call(
            Method::GET,
            &format!(
                "api/shell/{}/output?cursor={cursor}&limit={limit}",
                server::encode(shell)
            ),
            None,
            Some(directory),
        )
        .await
        .ok()?;
    let data = &answer["data"];
    Some(Page {
        output: data["output"].as_str()?.to_owned(),
        size: data["size"].as_u64()?,
    })
}

fn short_command(command: &str) -> String {
    let command = command.trim().replace('\n', " ");
    let mut chars = command.chars();
    let taken: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn short_tail(output: &str) -> String {
    let output = output.trim_end_matches(['\n', '\r']);
    if output.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = output.lines().collect();
    let from = lines.len().saturating_sub(TAIL_LINES);
    let mut tail = lines[from..].join("\n");
    let count = tail.chars().count();
    if count > TAIL_CHARS {
        let skip = count - TAIL_CHARS;
        tail = tail.chars().skip(skip).collect();
        tail.insert(0, '…');
    }
    tail
}

fn command_message(
    command: &str,
    status: Option<&str>,
    exit: Option<i32>,
    output: &str,
) -> (String, String) {
    let command = short_command(command);
    let how = match (exit, status) {
        (Some(exit), _) => format!("finished (exit {exit})"),
        (None, Some("timeout")) => "timed out".to_owned(),
        (None, Some("killed" | "cancelled")) => "was stopped".to_owned(),
        (None, Some(status)) if !status.is_empty() && status != "exited" => {
            format!("ended ({status})")
        }
        _ => "finished".to_owned(),
    };
    let note = format!("Your command `{command}` {how}.");
    let tail = short_tail(output);
    let text = if tail.is_empty() {
        format!("{note}\nIt printed no output.")
    } else {
        format!("{note}\nLast lines of output:\n{tail}")
    };
    (note, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        io,
        sync::Arc,
        time::Duration,
    };
    use futures_util::future::BoxFuture;
    use http_body_util::Full;
    use hyper::{Request, Response, body::{Bytes, Incoming}, service::service_fn};
    use kuvo_store::home::Home;
    use serde_json::json;

    use crate::{
        account_check::{AccountStatus, CheckFailure},
        accounts::{Account, AgentKind},
        catalog::Models,
        hold::{Controller, Record, TurnNote},
        inbox::{Delivery, InboxEvent, Input},
        permissions::ConfigLocation,
        resident::ResidentAgents,
        roster::{Agent, Factory},
        runtime::{AdapterCall, Adoption, Runtime},
        session::{
            ActiveTurn, EventEnvelope, Outcome, SessionContext, TextKind, Thread, TurnEvent,
            TurnInput, TurnKind, TurnResult, TurnSink,
        },
        session_runs::SessionRuns,
    };

    type Prompts = Arc<Mutex<Vec<String>>>;

    struct ReplyFactory(Prompts);

    impl Factory for ReplyFactory {
        fn create(&self, _: &Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
            Ok(Arc::new(ReplyAgent(self.0.clone())))
        }
    }

    struct ReplyAgent(Prompts);

    impl Adoption for ReplyAgent {
        fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
            false
        }

        fn attach<'a>(
            &'a self,
            _: &'a Account,
            _: Record,
            _: BTreeMap<String, TurnNote>,
            _: Controller,
        ) -> AdapterCall<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    impl Agent for ReplyAgent {
        fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
            Box::pin(async { Err(CheckFailure::TimedOut) })
        }

        fn models(&self, _: bool) -> AdapterCall<'_, Models> {
            Box::pin(async { Ok(Models::default()) })
        }

        fn open_thread(&self, _: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
            let prompts = self.0.clone();
            Box::pin(async move { Ok(Arc::new(ReplyThread(prompts)) as Arc<dyn Thread>) })
        }

        fn shutdown(&self) -> AdapterCall<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    struct ReplyThread(Prompts);

    impl Thread for ReplyThread {
        fn start(
            &self,
            input: TurnInput,
            sink: Arc<dyn TurnSink>,
        ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
            let prompts = self.0.clone();
            Box::pin(async move {
                if let TurnKind::Prompt(prompt) = &input.kind {
                    prompts.lock().unwrap().push(prompt.text.clone());
                }
                tokio::spawn(async move {
                    let say = |event| EventEnvelope {
                        position: None,
                        delivery: crate::session::Delivery::Live,
                        event,
                    };
                    let _ = sink.event(say(TurnEvent::StepStarted { model: None })).await;
                    let _ = sink
                        .event(say(TurnEvent::TextDelta {
                            kind: TextKind::Text,
                            block: None,
                            delta: "Done.".into(),
                        }))
                        .await;
                    let _ = sink
                        .event(say(TurnEvent::StepEnded { usage: None, finish: None, error: None }))
                        .await;
                    let _ = sink
                        .event(say(TurnEvent::Finished(TurnResult {
                            outcome: Outcome::Succeeded,
                            took_prompt: true,
                            missed: Vec::new(),
                        })))
                        .await;
                });
                Ok(Arc::new(ReplyTurn) as Arc<dyn ActiveTurn>)
            })
        }
    }

    struct ReplyTurn;

    impl ActiveTurn for ReplyTurn {
        fn interrupt(&self) -> AdapterCall<'_, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    struct ShellServer {
        status: Arc<Mutex<(String, Option<i64>)>>,
        output: Arc<Mutex<String>>,
        /// Whether it runs the session, where it can say.
        active: Arc<Mutex<Option<bool>>>,
    }

    impl ShellServer {
        fn set(&self, status: &str, exit: Option<i64>, output: &str) {
            *self.status.lock().unwrap() = (status.into(), exit);
            *self.output.lock().unwrap() = output.into();
        }
    }

    async fn serve() -> (u16, ShellServer) {
        let status = Arc::new(Mutex::new(("running".into(), None)));
        let output = Arc::new(Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let active = Arc::new(Mutex::new(Some(false)));
        let (kept, printed, runs) = (status.clone(), output.clone(), active.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (status, output, active) = (kept.clone(), printed.clone(), runs.clone());
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let (status, output, active) = (status.clone(), output.clone(), active.clone());
                        async move {
                            let path = request.uri().path().to_owned();
                            let query = request.uri().query().unwrap_or("").to_owned();
                            let (code, body) = if request.method() == hyper::Method::GET
                                && path == "/api/shell/sh_1"
                            {
                                let (state, exit) = status.lock().unwrap().clone();
                                (200, json!({"data": {"id":"sh_1", "status":state, "exit":exit, "command":"npm test"}}))
                            } else if request.method() == hyper::Method::GET
                                && path == "/api/shell/sh_1/output"
                            {
                                let output = output.lock().unwrap().clone();
                                let query: HashMap<String, u64> = query
                                    .split('&')
                                    .filter_map(|pair| pair.split_once('='))
                                    .filter_map(|(key, value)| Some((key.to_owned(), value.parse().ok()?)))
                                    .collect();
                                let bytes = output.as_bytes();
                                let size = bytes.len() as u64;
                                let from = query.get("cursor").copied().unwrap_or(0).min(size);
                                let limit = query.get("limit").copied().unwrap_or(size).min(size - from);
                                let to = from + limit;
                                let page = String::from_utf8_lossy(&bytes[from as usize..to as usize]).into_owned();
                                (200, json!({"location": {}, "data": {"output":page, "cursor":to, "size":size, "truncated":false}}))
                            } else if path == "/api/session/active" {
                                match *active.lock().unwrap() {
                                    Some(true) => (200, json!({"data": {"ses_shellWake": true}})),
                                    Some(false) => (200, json!({"data": {}})),
                                    None => (500, json!({"message": "Not now"})),
                                }
                            } else {
                                (404, json!({"message":"Not found"}))
                            };
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(code)
                                    .body(Full::new(Bytes::from(body.to_string())))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                        .await;
                });
            }
        });
        (port, ShellServer { status, output, active })
    }

    async fn setup() -> (
        tempfile::TempDir,
        PathBuf,
        SessionStore,
        SessionRuns,
        Prompts,
        Arc<Shells>,
        ShellServer,
        String,
    ) {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_owned();
        let home = Home::new(root.clone()).unwrap();
        let store = SessionStore::new(root.join("agents/sessions"));
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let factories = HashMap::from([(
            AgentKind::Codex,
            Arc::new(ReplyFactory(prompts.clone())) as Arc<dyn Factory>,
        )]);
        let (agents, failures) = ResidentAgents::start(Runtime::for_home(&home), factories)
            .await
            .unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        let runs = SessionRuns::start(
            agents,
            store.clone(),
            root.clone(),
            ConfigLocation::Machine,
        );
        let id = "ses_shellWake";
        let folder = root.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": id, "projectID": "test", "agent": "build",
                "location": {"directory": root},
                "model": {"providerID": "codex-cli", "id": "one"},
                "time": {"created": 1, "updated": 1},
            })
            .to_string(),
        )
        .unwrap();
        let (port, shell) = serve().await;
        let server = Server::new(
            &root,
            super::super::OpenCodeProgram {
                executable: root.join("unused-opencode"),
                env: Default::default(),
            },
        );
        let used = server::Use::test_http(server.clone(), port);
        let caller = used.caller();
        let own = OwnRuns::follow(server.clone(), store.clone());
        let shells = Shells::new(
            server,
            id,
            root.clone(),
            store.background().clone(),
            Some(store.clone()),
            own,
        );
        assert!(shells.started(&caller, id, "sh_1", "npm test"));
        (
            scratch,
            root,
            store,
            runs,
            prompts,
            shells,
            shell,
            id.to_owned(),
        )
    }

    async fn idle(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>, session: &str) {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let Ok(InboxEvent::Idle { session: idle }) = events.recv().await
                    && idle == session
                {
                    return;
                }
            }
        })
        .await
        .expect("the turn did not end");
    }

    async fn turn_started(
        events: &mut tokio::sync::broadcast::Receiver<InboxEvent>,
        session: &str,
    ) -> bool {
        loop {
            match events.recv().await.unwrap() {
                InboxEvent::Started { session: started, .. } if started == session => return true,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn a_command_left_running_wakes_the_conversation_once_with_its_exit_and_last_output() {
        let (_scratch, _root, store, runs, prompts, shells, shell, id) = setup().await;
        let mut events = runs.events();
        runs.prompt(
            id.clone(),
            Input::new("msg_first".into(), "Run the tests.".into(), Vec::new(), Delivery::Steer),
            None,
        )
        .await
        .unwrap();
        idle(&mut events, &id).await;
        let first = prompts.lock().unwrap().clone();
        assert_eq!(first, ["Run the tests."]);
        // Its turn ended while its command still ran: Kuvo reports it as left running.
        shells.turn_ended(false);
        assert!(store.background().command_waits(crate::background::now()).contains_key(&id));
        let running = store.background().work(false);
        assert_eq!(
            running.get(&id).map(|work| work.commands.iter().map(|row| row.command.as_str()).collect::<Vec<_>>()),
            Some(vec!["npm test"])
        );

        shell.set("exited", Some(0), "one\ntwo\nlast line\n");
        let mut second = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let InboxEvent::Started { session: started, .. } = events.recv().await.unwrap()
                    && started == id
                {
                    second = true;
                    return;
                }
            }
        })
        .await
        .expect("no new turn started for the ended command");
        assert!(second);
        idle(&mut events, &id).await;
        assert!(!store.background().command_waits(crate::background::now()).contains_key(&id));
        let prompts = prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2, "{prompts:?}");
        assert!(prompts[1].contains("Your command `npm test` finished (exit 0)"), "{}", prompts[1]);
        assert!(prompts[1].contains("one\ntwo\nlast line"), "{}", prompts[1]);
        // The same end is not acted on twice.
        assert!(tokio::time::timeout(Duration::from_millis(1500), turn_started(&mut events, &id)).await.is_err());
        assert_eq!(prompts.len(), 2);
        assert!(store.background().work(false).get(&id).is_none(), "the ended command still holds work");
    }

    /// Its state unreadable, OpenCode may be going on by itself: nothing is started meanwhile, but
    /// the command's end isn't lost either.
    #[tokio::test]
    async fn a_command_that_ends_while_opencode_cant_say_what_it_does_wakes_the_conversation_once() {
        for readable_later in [true, false] {
            let (_scratch, _root, _store, runs, prompts, shells, shell, id) = setup().await;
            let mut events = runs.events();
            runs.prompt(
                id.clone(),
                Input::new("msg_first".into(), "Run the tests.".into(), Vec::new(), Delivery::Steer),
                None,
            )
            .await
            .unwrap();
            idle(&mut events, &id).await;
            shells.turn_ended(false);
            *shell.active.lock().unwrap() = None;
            shell.set("exited", Some(0), "done\n");
            assert!(tokio::time::timeout(LET_GO + Duration::from_millis(700), turn_started(&mut events, &id)).await.is_err());
            assert!(shells.keeps_working(), "the conversation could be let go");
            if readable_later {
                *shell.active.lock().unwrap() = Some(false);
            }
            assert!(tokio::time::timeout(UNREADABLE + Duration::from_secs(4), turn_started(&mut events, &id)).await.unwrap());
            idle(&mut events, &id).await;
            assert!(tokio::time::timeout(UNREADABLE, turn_started(&mut events, &id)).await.is_err());
            assert_eq!(prompts.lock().unwrap().len(), 2);
            assert!(!shells.keeps_working());
        }
    }

    #[tokio::test]
    async fn a_stopped_conversation_gets_no_turn_when_its_command_ends() {
        let (_scratch, _root, store, runs, prompts, shells, shell, id) = setup().await;
        let mut events = runs.events();
        runs.prompt(
            id.clone(),
            Input::new("msg_first".into(), "Run the tests.".into(), Vec::new(), Delivery::Steer),
            None,
        )
        .await
        .unwrap();
        idle(&mut events, &id).await;
        shells.turn_ended(false);
        assert!(!runs.interrupt(id.clone()).await.unwrap());
        shell.set("exited", Some(1), "failed\n");
        // Wait for the command to be let go and its completion to be considered.
        tokio::time::timeout(Duration::from_secs(8), async {
            while store.background().work(false).get(&id).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the command was never let go");
        assert!(tokio::time::timeout(Duration::from_millis(2500), turn_started(&mut events, &id)).await.is_err());
        assert_eq!(prompts.lock().unwrap().len(), 1);
        let line = store.line(&id).await.unwrap().unwrap_or_default();
        assert!(line.is_empty(), "a stopped conversation kept the completion waiting: {line:?}");
    }
}
