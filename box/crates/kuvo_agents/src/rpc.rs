//! JSON-RPC over a held agent's stdio, one message per line. Codex's
//! app-server speaks it without the `jsonrpc` field and ACP agents (such as
//! Antigravity) with it. The agent's own requests (an approval, a question)
//! reach the adapter as [`Incoming::Request`] and are answered with
//! [`Rpc::respond`].
//!
//! The connection is one task that owns the holder's input and output, so
//! request IDs, pending answers, acknowledgements and the stderr tail have a
//! single owner. Adapters hold cheap [`Rpc`] handles. Below it, [`link`] carries
//! its frames over the holder's socket and takes the same holder up again when
//! only that socket went.

pub(crate) mod link;

use kuvo_os::timer_fires::{self, Timer};
use crate::hold::{AgentProcess, Controller, Metadata, Output};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, fmt, io, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};

/// Whether each message carries `"jsonrpc": "2.0"`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    Bare,
    JsonRpc2,
}

/// An error answer, the agent's or the adapter's.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// The answer to a method the adapter doesn't handle.
    pub fn not_found(method: &str) -> Self {
        Self::new(-32601, format!("Method not found: {method}"))
    }

    fn read(value: &Value) -> Self {
        Self {
            code: value["code"].as_i64().unwrap_or(-32000),
            message: value["message"]
                .as_str()
                .unwrap_or("The agent refused.")
                .to_owned(),
            data: value.get("data").cloned(),
        }
    }
}

/// Why a request has no result.
#[derive(Debug)]
pub enum Failure {
    /// Its connection ended. It might still be running; check the process before recovery.
    Closed(String),
    Refused(RpcError),
    TookTooLong(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed(why) => out.write_str(why),
            Self::Refused(error) => out.write_str(&error.message),
            Self::TookTooLong(method) => write!(out, "{method} took too long."),
        }
    }
}

impl std::error::Error for Failure {}

impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        let kind = match failure {
            // A closed RPC socket does not prove the old process is gone.
            Failure::Closed(_) => io::ErrorKind::ConnectionAborted,
            Failure::Refused(_) => io::ErrorKind::Other,
            Failure::TookTooLong(_) => io::ErrorKind::TimedOut,
        };
        io::Error::new(kind, failure)
    }
}

/// What the agent sent that isn't an answer to this connection's request.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// `sequence`: the holder's number for the line it came on.
    Notification {
        method: String,
        params: Value,
        sequence: u64,
    },
    /// Answer it with [`Rpc::respond`] and the same `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
        sequence: u64,
    },
    /// The answer to a request sent with [`Rpc::send`], in order with what came before it.
    Answer {
        id: u64,
        answer: Result<Value, RpcError>,
        sequence: u64,
    },
    /// An answer to a request an earlier resident sent the held agent.
    Stray {
        id: Value,
        answer: Result<Value, RpcError>,
    },
    /// The agent ended. A lost holder has `code` -1 and `signal` "lost";
    /// a fenced reader instead closes without an exit event.
    Exited { code: i32, signal: Option<String> },
}

/// The agent's request as the adapter was told of it ([`Incoming::Request`]'s `id` and
/// `sequence`), to answer with [`Rpc::answer`].
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub id: Value,
    pub sequence: u64,
}

/// How the connection starts.
pub struct Options {
    pub framing: Framing,
    /// The first ID this connection's requests use: past an earlier
    /// resident's, so their answers are told apart.
    pub first_id: u64,
    /// Only lines that pass reach the protocol (an agent's other output).
    pub filter: Option<LineFilter>,
}

/// Which of an agent's lines are protocol messages.
pub type LineFilter = Box<dyn Fn(&str) -> bool + Send>;

impl Default for Options {
    fn default() -> Self {
        Self {
            framing: Framing::Bare,
            first_id: 1,
            filter: None,
        }
    }
}

/// What the connection asks the holder to do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Write {
    Line(String),
    Noted(String, Metadata, link::NoteOrder),
    /// An answer to the agent's request that came on line `.1`.
    Answer(String, u64),
    Ack(u64),
    Note(Metadata),
    Prepare(u64),
    Unpin,
    Signal(String),
    /// Close the agent's input.
    End,
    Bye,
}

enum Command {
    Request {
        method: String,
        params: Option<Value>,
        turn: Option<(String, Metadata)>,
        // Ordered answers go to the adapter through Incoming instead.
        answer: Option<oneshot::Sender<Result<Value, Failure>>>,
        id: oneshot::Sender<u64>,
    },
    Forget(u64),
    Notify {
        method: String,
        params: Option<Value>,
    },
    Respond {
        id: Value,
        answer: Result<Value, RpcError>,
        /// The line its request came on, if known.
        asked: Option<u64>,
    },
    Signal(&'static str),
    Note(Metadata),
    Prepare(u64, oneshot::Sender<bool>),
    Unpin,
}

/// A handle on the connection. Dropping every handle leaves the agent
/// running under its holder for the next resident.
#[derive(Clone)]
pub struct Rpc {
    commands: mpsc::Sender<Command>,
    stderr: watch::Receiver<String>,
    seen: watch::Receiver<u64>,
    gone: watch::Receiver<bool>,
    agent: AgentProcess,
    confirmed_exit: Arc<AtomicBool>,
}

/// How often taken-in lines are acknowledged, so the holder can prune them.
const ACK_EVERY: Duration = Duration::from_millis(200);
const STDERR_TAIL: usize = 8_000;

impl Rpc {
    /// Speak JSON-RPC with the agent behind `controller`.
    pub fn over(controller: Controller, options: Options) -> (Self, mpsc::Receiver<Incoming>) {
        let (rpc, incoming, start) = Self::before_reading(controller, options);
        start();
        (rpc, incoming)
    }

    /// Shared agents install their addresses before starting the socket reader.
    pub(crate) fn before_reading(controller: Controller, options: Options) -> (Self, mpsc::Receiver<Incoming>, impl FnOnce()) {
        let agent = AgentProcess::capture(&controller.welcome);
        let early = controller.welcome.stderr.clone();
        let cursor = controller.cursor;
        let (frames, read) = mpsc::channel(64);
        let (writes, written) = mpsc::channel::<Write>(64);
        let (mut rpc, incoming) = Self::over_frames(read, writes, options, early, cursor);
        rpc.agent = agent.clone();
        (rpc, incoming, move || {
            link::start(controller, agent, frames, written, link::Dialect::JsonRpc);
        })
    }

    pub(crate) fn over_frames(
        frames: mpsc::Receiver<Output>,
        writes: mpsc::Sender<Write>,
        options: Options,
        early_stderr: String,
        cursor: u64,
    ) -> (Self, mpsc::Receiver<Incoming>) {
        let (commands, requests) = mpsc::channel(32);
        let (incoming, received) = mpsc::channel(64);
        let (stderr, tail) = watch::channel(String::new());
        let (seen, last) = watch::channel(cursor);
        let (ended, gone) = watch::channel(false);
        let confirmed_exit = Arc::new(AtomicBool::new(false));
        let mut connection = Connection {
            confirmed_exit: confirmed_exit.clone(),
            options,
            writes,
            incoming,
            stderr,
            last: seen,
            ended,
            next: 0,
            pending: HashMap::new(),
            ordered: Default::default(),
            preparing: None,
            seen: cursor,
            acked: cursor,
            closed: false,
            fenced: false,
        };
        connection.next = connection.options.first_id.max(1);
        connection.stderr_text(early_stderr);
        tokio::spawn(connection.run(frames, requests));
        (
            Self {
                commands,
                stderr: tail,
                seen: last,
                gone,
                agent: AgentProcess::default(),
                confirmed_exit,
            },
            received,
        )
    }

    /// Ask the agent; `timeout` bounds the wait for its answer.
    pub async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Option<Duration>,
    ) -> Result<Value, Failure> {
        self.queue_request(method, params, timeout, None).await?.1.await
    }

    /// Queue the note and its request under the adapter's lock. Release the
    /// lock before waiting for the answer, which may need another session.
    pub(crate) async fn queue_request<'a>(
        &'a self,
        method: &str,
        params: Option<Value>,
        timeout: Option<Duration>,
        turn: Option<(&str, Metadata)>,
    ) -> Result<(u64, impl Future<Output = Result<Value, Failure>> + 'a), Failure> {
        let (answer, answered) = oneshot::channel();
        let (id, numbered) = oneshot::channel();
        let method = method.to_owned();
        self.commands
            .send(Command::Request {
                method: method.clone(),
                params,
                turn: turn.map(|(native, meta)| (native.to_owned(), meta)),
                answer: Some(answer),
                id,
            })
            .await
            .map_err(|_| self.closed())?;
        let id = numbered.await.map_err(|_| self.closed())?;
        Ok((id, async move {
            let Some(limit) = timeout else {
                return answered.await.unwrap_or_else(|_| Err(self.closed()));
            };
            match tokio::time::timeout(limit, answered).await {
                Ok(answer) => answer.unwrap_or_else(|_| Err(self.closed())),
                Err(_) => {
                    let _ = self.commands.send(Command::Forget(id)).await;
                    Err(Failure::TookTooLong(method))
                }
            }
        }))
    }

    /// The first exchange with a program that is still starting. Its owner
    /// retires the entire connection on failure, including the pending request.
    pub(crate) async fn starting(&self, method: &str, params: Value) -> Result<Value, Failure> {
        tokio::select! {
            reply = self.request(method, Some(params), None) => reply,
            () = crate::moving::startup_stalled(self.agent.child()) => Err(Failure::TookTooLong(method.into())),
        }
    }

    /// Ask the agent without waiting: the request's number. Its answer comes as
    /// [`Incoming::Answer`], after everything the agent said before it.
    pub async fn send(&self, method: &str, params: Option<Value>) -> Result<u64, Failure> {
        self.send_noted(method, params, None).await
    }

    pub(crate) async fn send_noted(
        &self, method: &str, params: Option<Value>,
        turn: Option<(&str, Metadata)>,
    ) -> Result<u64, Failure> {
        let (id, numbered) = oneshot::channel();
        self.commands
            .send(Command::Request {
                method: method.into(),
                params,
                turn: turn.map(|(native, meta)| (native.to_owned(), meta)),
                answer: None,
                id,
            })
            .await
            .map_err(|_| self.closed())?;
        numbered.await.map_err(|_| self.closed())
    }

    pub async fn notify(&self, method: &str, params: Option<Value>) {
        let _ = self
            .commands
            .send(Command::Notify {
                method: method.into(),
                params,
            })
            .await;
    }

    /// Answer the agent's request `id`.
    pub async fn respond(&self, id: Value, answer: Result<Value, RpcError>) {
        let _ = self
            .commands
            .send(Command::Respond {
                id,
                answer,
                asked: None,
            })
            .await;
    }

    /// Answer the very request the adapter was told of: never another one the agent gave its
    /// number to since, as it may after withdrawing this one.
    pub async fn answer(&self, asked: Asked, answer: Result<Value, RpcError>) {
        let _ = self
            .commands
            .send(Command::Respond {
                id: asked.id,
                answer,
                asked: Some(asked.sequence),
            })
            .await;
    }

    /// Stop the agent: its holder ends it and its process group.
    pub async fn stop(&self) {
        let _ = self.commands.send(Command::Signal("SIGTERM")).await;
    }

    /// A failed launch has no turn to carry over. A program stuck before
    /// initialization may not handle SIGTERM. Only its own holder can safely
    /// stop the group, and only while this connection still controls it.
    pub(crate) async fn abort_start(&self) {
        self.stop().await;
        if !self.ended(Duration::from_secs(3)).await {
            let _ = self.commands.send(Command::Signal("SIGKILL")).await;
            self.ended(Duration::from_secs(5)).await;
        }
    }

    /// Keep `meta` in the holder's record, for the next resident.
    pub async fn note(&self, meta: Metadata) {
        let _ = self.commands.send(Command::Note(meta)).await;
    }

    /// Reserve the journal from `from` for the next resident. Whether the
    /// holder did: then this connection hands the agent over as it closes.
    pub async fn prepare(&self, from: u64) -> bool {
        let (answer, answered) = oneshot::channel();
        if self
            .commands
            .send(Command::Prepare(from, answer))
            .await
            .is_err()
        {
            return false;
        }
        answered.await.unwrap_or(false)
    }

    /// [`Rpc::prepare`] for an agent with nothing open: its holder has kept all that was noted of it
    /// before this connection closes, so the next resident never finds a turn that ended still open.
    pub async fn prepare_idle(&self) {
        self.prepare(self.seen()).await;
    }

    /// Release what [`Rpc::prepare`] reserved.
    pub async fn unpin(&self) {
        let _ = self.commands.send(Command::Unpin).await;
    }

    /// The holder's number for the last line this connection took in.
    pub fn seen(&self) -> u64 {
        *self.seen.borrow()
    }

    /// Waits, at most `within`, until the agent is gone. Whether it is.
    pub async fn ended(&self, within: std::time::Duration) -> bool {
        let mut gone = self.gone.clone();
        tokio::time::timeout(within, gone.wait_for(|gone| *gone))
            .await
            .is_ok_and(|gone| gone.is_ok())
    }

    /// Whether the agent is gone (or handed to another resident).
    pub fn is_closed(&self) -> bool {
        *self.gone.borrow()
    }

    /// Whether the native process is confirmed gone. A lost socket can leave
    /// a holder and its child going: never infer process death from it alone.
    pub(crate) fn confirmed_gone(&self) -> bool {
        self.confirmed_exit.load(Ordering::Acquire) || self.agent.gone()
    }

    pub(crate) async fn confirmed_gone_after_loss(&self) -> bool {
        self.confirmed_gone()
            || self.agent.gone_after_loss().await
            || self.confirmed_gone()
    }

    /// The last of what the agent wrote to stderr.
    pub fn stderr(&self) -> String {
        self.stderr.borrow().clone()
    }

    fn closed(&self) -> Failure {
        Failure::Closed(closing_words(&self.stderr(), None))
    }
}

/// The last three lines it wrote to stderr, or that it stopped.
fn closing_words(stderr: &str, code: Option<i32>) -> String {
    let lines = stderr.trim().lines().collect::<Vec<_>>();
    let tail = lines[lines.len().saturating_sub(3)..].join("\n");
    if !tail.is_empty() {
        return tail;
    }
    match code {
        Some(code) => format!("The agent stopped (exit code {code})."),
        None => "The connection to the agent ended.".into(),
    }
}

struct Connection {
    confirmed_exit: Arc<AtomicBool>,
    options: Options,
    writes: mpsc::Sender<Write>,
    incoming: mpsc::Sender<Incoming>,
    stderr: watch::Sender<String>,
    last: watch::Sender<u64>,
    ended: watch::Sender<bool>,
    next: u64,
    pending: HashMap<u64, oneshot::Sender<Result<Value, Failure>>>,
    /// Requests whose answers go to `incoming`.
    ordered: std::collections::HashSet<u64>,
    preparing: Option<oneshot::Sender<bool>>,
    seen: u64,
    acked: u64,
    closed: bool,
    fenced: bool,
}

impl Connection {
    async fn run(
        mut self,
        mut frames: mpsc::Receiver<Output>,
        mut commands: mpsc::Receiver<Command>,
    ) {
        let mut ack_at: Option<Instant> = None;
        let mut reading = true;
        loop {
            tokio::select! {
                frame = frames.recv(), if reading => match frame {
                    Some(frame) => {
                        if self.frame(frame).await && ack_at.is_none() {
                            ack_at = Some(Instant::now() + ACK_EVERY);
                        }
                    }
                    None => {
                        reading = false;
                        // Gone with no word of its agent's end: lost, unless a
                        // newer resident took it over (then it's that one's).
                        if !self.fenced && !self.closed {
                            self.close(Some(-1));
                            let _ = self
                                .incoming
                                .send(Incoming::Exited { code: -1, signal: Some("lost".into()) })
                                .await;
                        }
                    }
                },
                () = async { timer_fires::sleep_until(Timer::AgentAck, ack_at.expect("an ack is due")).await }, if ack_at.is_some() => {
                    ack_at = None;
                    self.acknowledge().await;
                }
                command = commands.recv() => match command {
                    Some(command) => self.command(command).await,
                    None => return,
                },
            }
        }
    }

    /// Handles one holder frame. True when it took in a new line.
    async fn frame(&mut self, frame: Output) -> bool {
        match frame {
            Output::Line {
                sequence,
                line,
                again,
            } => {
                // Each line once: what comes again is only what it asked and
                // wasn't answered.
                if sequence <= self.seen && !again {
                    return false;
                }
                self.seen = self.seen.max(sequence);
                self.last.send_replace(self.seen);
                let line = line.strip_suffix('\r').unwrap_or(&line);
                if !line.trim().is_empty()
                    && self.options.filter.as_ref().is_none_or(|keep| keep(line))
                {
                    self.receive(line, sequence).await;
                }
                true
            }
            Output::Stderr { text } => {
                self.stderr_text(text);
                false
            }
            Output::Exited { exit } => {
                let lost = matches!(exit.signal.as_deref(), Some("fenced" | "lost" | "detached"));
                let code = exit.code.unwrap_or(if lost { -1 } else { 1 });
                if !lost {
                    self.confirmed_exit.store(true, Ordering::Release);
                }
                self.close(Some(code));
                self.acknowledge().await;
                let _ = self.writes.send(Write::Bye).await;
                let _ = self
                    .incoming
                    .send(Incoming::Exited {
                        code,
                        signal: exit.signal,
                    })
                    .await;
                false
            }
            Output::Fenced { .. } => {
                // A newer resident took the agent: its answers are that one's.
                self.closed = true;
                self.fenced = true;
                self.ended.send_replace(true);
                self.pending.clear();
                false
            }
            Output::Prepared { prepared } => {
                if let Some(waiting) = self.preparing.take() {
                    let _ = waiting.send(prepared);
                }
                false
            }
            Output::Refused { refused } => {
                if let Some(waiting) = self.preparing.take() {
                    let _ = waiting.send(false);
                }
                self.stderr_text(format!("\n{refused}\n"));
                self.close(Some(1));
                let _ = self
                    .incoming
                    .send(Incoming::Exited {
                        code: 1,
                        signal: Some("replay-gap".into()),
                    })
                    .await;
                false
            }
        }
    }

    async fn receive(&mut self, line: &str, sequence: u64) {
        if self.closed {
            return;
        }
        let Ok(Value::Object(mut message)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message.remove("id");
        let params = message.remove("params").unwrap_or(Value::Null);
        let event = match (method, id) {
            (Some(method), Some(id)) => Incoming::Request {
                id,
                method,
                params,
                sequence,
            },
            (Some(method), None) => Incoming::Notification {
                method,
                params,
                sequence,
            },
            (None, Some(id)) => {
                let answer = match message.get("error") {
                    Some(error) if !error.is_null() => Err(RpcError::read(error)),
                    _ => Ok(message.remove("result").unwrap_or(Value::Null)),
                };
                if let Some(own) = id.as_u64().filter(|own| self.ordered.remove(own)) {
                    let answer = Incoming::Answer {
                        id: own,
                        answer,
                        sequence,
                    };
                    let _ = self.incoming.send(answer).await;
                    return;
                }
                let Some(waiting) = id.as_u64().and_then(|own| self.pending.remove(&own)) else {
                    let _ = self.incoming.send(Incoming::Stray { id, answer }).await;
                    return;
                };
                let _ = waiting.send(answer.map_err(Failure::Refused));
                return;
            }
            (None, None) => return,
        };
        let _ = self.incoming.send(event).await;
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Request { method, params, turn, answer, id } => {
                if self.closed {
                    return;
                }
                let own = self.next;
                self.next += 1;
                // The same ID goes to the agent, the live adapter and the
                // next resident. No other turn in a shared holder changes.
                let note = turn.map(|(native, mut meta)| {
                    meta.get_mut("turns").expect("turn metadata")[&native]["request"] = json!(own);
                    meta
                });
                let _ = id.send(own);
                if let Some(answer) = answer {
                    self.pending.insert(own, answer);
                } else {
                    self.ordered.insert(own);
                }
                let mut message = Map::new();
                message.insert("id".into(), own.into());
                message.insert("method".into(), method.into());
                if let Some(params) = params {
                    message.insert("params".into(), params);
                }
                self.write_as(message, None, note).await;
            }
            Command::Forget(id) => {
                self.pending.remove(&id);
            }
            Command::Notify { method, params } => {
                let mut message = Map::new();
                message.insert("method".into(), method.into());
                if let Some(params) = params {
                    message.insert("params".into(), params);
                }
                self.write(message).await;
            }
            Command::Respond { id, answer, asked } => {
                let mut message = Map::new();
                message.insert("id".into(), id);
                match answer {
                    Ok(result) => {
                        message.insert("result".into(), result);
                    }
                    Err(error) => {
                        message.insert(
                            "error".into(),
                            json!({ "code": error.code, "message": error.message }),
                        );
                    }
                }
                self.write_as(message, asked, None).await;
            }
            Command::Signal(signal) => {
                if !self.closed {
                    let _ = self.writes.send(Write::Signal(signal.into())).await;
                }
            }
            Command::Note(meta) => {
                if !self.closed {
                    let _ = self.writes.send(Write::Note(meta)).await;
                }
            }
            Command::Prepare(from, answer) => {
                if self.closed {
                    let _ = answer.send(false);
                    return;
                }
                self.acknowledge().await;
                self.preparing = Some(answer);
                let _ = self.writes.send(Write::Prepare(from)).await;
            }
            Command::Unpin => {
                if !self.closed {
                    let _ = self.writes.send(Write::Unpin).await;
                }
            }
        }
    }

    async fn write(&mut self, message: Map<String, Value>) {
        self.write_as(message, None, None).await;
    }

    /// `message`, answering the request that came on line `asked` if it does.
    async fn write_as(&mut self, message: Map<String, Value>, asked: Option<u64>, note: Option<Metadata>) {
        if self.closed {
            return;
        }
        let message = match self.options.framing {
            Framing::Bare => message,
            Framing::JsonRpc2 => {
                let mut framed = Map::new();
                framed.insert("jsonrpc".into(), "2.0".into());
                framed.extend(message);
                framed
            }
        };
        let line = Value::Object(message).to_string();
        let write = match (asked, note) {
            (Some(asked), _) => Write::Answer(line, asked),
            (_, Some(meta)) => Write::Noted(line, meta, link::NoteOrder::Before),
            _ => Write::Line(line),
        };
        if self.writes.send(write).await.is_err() {
            self.close(Some(-1));
            let _ = self.incoming.send(Incoming::Exited {
                code: -1, signal: Some("lost".into()),
            }).await;
        }
    }

    async fn acknowledge(&mut self) {
        if self.seen > self.acked {
            self.acked = self.seen;
            let _ = self.writes.send(Write::Ack(self.seen)).await;
        }
    }

    fn close(&mut self, code: Option<i32>) {
        self.closed = true;
        self.ended.send_replace(true);
        let why = closing_words(&self.stderr.borrow(), code);
        self.ordered.clear();
        // Nothing was reserved for a next resident, so whoever asked stops waiting.
        if let Some(waiting) = self.preparing.take() {
            let _ = waiting.send(false);
        }
        for (_, waiting) in self.pending.drain() {
            let _ = waiting.send(Err(Failure::Closed(why.clone())));
        }
    }

    fn stderr_text(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        self.stderr.send_modify(|tail| {
            tail.push_str(&text);
            let mut cut = tail.len().saturating_sub(STDERR_TAIL);
            while !tail.is_char_boundary(cut) {
                cut += 1;
            }
            tail.drain(..cut);
        });
    }
}

#[cfg(test)]
mod tests;
