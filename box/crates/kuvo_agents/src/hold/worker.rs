use super::{
    BOUNDED_JOURNAL, HANDSHAKE, PROTOCOL, RUST_HOLDER, SAFE_INTEGER, endpoint, invalid,
    journal::{Answered, Journal},
    protocol::{self, Exit, Hello, Identity, Input, Launch, Output, Ready, Record, Welcome},
};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_os::{
    ipc::{Listener, LocalStream},
    platform::{Environment, which},
    process::{ChildGroup, GroupSignal, Spawn, Stdio},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};
use kuvo_store::{moving, starting::{self, Step}};
use subtle::ConstantTimeEq;
use tokio::{
    io::{BufReader, ReadHalf, WriteHalf},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, timeout},
};

#[cfg(all(test, unix))]
mod answers;
#[cfg(all(test, unix))]
mod next_box;
#[cfg(all(test, unix))]
pub(crate) mod stand_in;

const HUNG: Duration = Duration::from_secs(60);
/// How long output may stay open after the agent itself exited.
const OUTPUT_AFTER_EXIT: Duration = Duration::from_secs(2);
const WAIT_FOR_CONTROLLER: Duration = Duration::from_secs(15 * 60);
/// How often it looks whether the next box is still on its way, once it has waited that long.
const LOOK_FOR_NEXT: Duration = Duration::from_secs(10);
/// How long another start may take to follow one that ended.
const NEXT_START: Duration = Duration::from_secs(60);

pub(super) async fn run(
    folder: &Path,
    id: &str,
    kind: protocol::HoldKind,
    boot: Launch,
) -> io::Result<()> {
    match fs::symlink_metadata(folder) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(invalid("Holder folder must be a private directory"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // (Whoever made it first: on Windows one made inside Kuvo's own folder is private as that is.)
    kuvo_store::files::private_folder(folder)?;
    let listener = endpoint(folder, id)?.bind()?;
    let record_path = folder.join(format!("{id}.json"));
    let journal_path = folder.join(format!("{id}.journal"));
    let journal = Journal::open(
        journal_path.clone(),
        kind,
        boot.spec
            .journal_bytes
            .filter(|n| *n > 0)
            .unwrap_or(64_000_000),
    )?;
    let files = Files {
        record: record_path,
        journal: journal_path,
        stop: super::client::stop_request(folder, id),
    };

    let pid = std::process::id();
    let identity = Identity {
        process: kuvo_os::process::ProcessIdentity::read(pid)?
            .ok_or_else(|| io::Error::other("Cannot identify the holder process"))?,
    };
    let mut env: Environment = std::env::vars_os().collect();
    env.retain(|name, _| !name.eq_ignore_ascii_case("BUN_BE_BUN"));
    if let Some(bun) = boot.spec.bun {
        env.insert("BUN_BE_BUN".into(), bun.into());
    }
    let _ssh = {
        env.retain(|name, _| !name.eq_ignore_ascii_case("SSH_AUTH_SOCK"));
        let home = folder.parent().and_then(Path::parent).and_then(Path::parent)
            .filter(|home| home.join("run/agents/hold") == folder);
        if let Some(home) = home {
            let registration = kuvo_store::vault_ssh::Registration::Holder {
                holder: id.into(),
                process: identity.process.clone(),
                session: boot.spec.meta.get("session").and_then(serde_json::Value::as_str).map(str::to_owned),
            };
            if let Ok(path) = kuvo_store::vault_ssh::register(home, &registration) {
                kuvo_store::vault_ssh::ready(home, &path).await;
                kuvo_store::vault_ssh::set_agent(&mut env, path);
            }
            Some(HolderSsh { home: home.to_owned(), id: id.into() })
        } else { None }
    };
    let mut command = boot.spec.command.into_iter();
    let program = command
        .next()
        .ok_or_else(|| invalid("Missing agent program"))?;
    let program_lease = crate::program_updates::store::Lease::acquire_for_executable(&program);
    let executable = which(program.as_os_str(), &env, &[]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Cannot find agent executable {}", program.display()),
        )
    });
    let mut spawn = Spawn::new(program.clone(), env);
    spawn.priority = kuvo_os::process::Priority::Background;
    spawn.args = command.map(PathBuf::into_os_string).collect();
    spawn.cwd = boot.spec.cwd.clone();
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.stderr = Stdio::Pipe;
    let mut child = match executable.and_then(|executable| {
        spawn.executable = executable;
        spawn.spawn()
    }) {
        Ok(child) => Agent::running(child, kind)?,
        Err(error) => Agent::failed(error),
    };
    let mut state = State {
        published: Vec::new(),
        record: Record {
            proto: PROTOCOL.into(),
            holder: RUST_HOLDER.into(),
            id: id.into(),
            kind,
            pid,
            child: child.group.as_ref().map(|group| group.identity().pid),
            program,
            cwd: boot.spec.cwd,
            started: kuvo_store::now_ms_u64(),
            bridge: boot.spec.bridge,
            generation: 0,
            journal_policy: BOUNDED_JOURNAL,
            exited: None,
            meta: boot.spec.meta,
            key: boot.key,
            identity,
        },
        files,
        journal,
        controller: None,
        acked: 0,
        pin_from: None,
        stderr: std::mem::take(&mut child.diagnostic),
        orphan: duration(boot.spec.orphan),
        linger: duration(boot.spec.linger),
        departure: None,
        run: folder.parent().and_then(Path::parent).map(Path::to_owned),
        next: None,
        stopping: None,
        connection_id: 0,
        portable_requests: boot.spec.portable_requests,
        lifecycle: folder.join("lifecycle.log"),
        sessions: BTreeSet::new(),
        ask_answer_requests: BTreeMap::new(),
        ask_answer_replies: BTreeMap::new(),
        ask_answer_waiters: BTreeMap::new(),
    };
    if kind == protocol::HoldKind::JsonRpc {
        state
            .record
            .meta
            .insert("askAnswerReceipts".into(), serde_json::json!({}));
    }
    state.note_sessions();
    let stopping = termination(state.files.stop.clone())?;
    state.publish()?;
    state.report("holder listening", serde_json::json!({}));
    let mut ready = serde_json::to_vec(&Ready {
        ready: PROTOCOL.into(),
        pid,
        child: state.record.child,
    })?;
    ready.push(b'\n');
    if let Err(error) = io::stdout().write_all(&ready)
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(error);
    }
    let result = state.serve(listener, child, stopping).await;
    match super::evidence::retain(folder, id) {
        Ok(true) => state.report(
            "holder journal retained",
            serde_json::json!({
                "first": state.journal.first(),
                "seq": state.journal.seq,
                "acked": state.acked,
            }),
        ),
        Ok(false) => {}
        Err(error) => state.report(
            "holder journal retention failed",
            serde_json::json!({
                "error": error.to_string(),
            }),
        ),
    }
    drop(program_lease);
    result
}

struct HolderSsh { home: PathBuf, id: String }

impl Drop for HolderSsh {
    fn drop(&mut self) {
        kuvo_store::vault_ssh::retire_holder(&self.home, &self.id);
    }
}

fn duration(ms: Option<u64>) -> Duration {
    ms.filter(|n| *n > 0 && *n <= SAFE_INTEGER)
        .map_or(WAIT_FOR_CONTROLLER, Duration::from_millis)
}

struct Files {
    record: PathBuf,
    journal: PathBuf,
    /// Where it's asked to stop (`Directory::stop_all`).
    stop: PathBuf,
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.record);
        let _ = fs::remove_file(&self.journal);
        let _ = fs::remove_file(&self.stop);
    }
}

struct Agent {
    group: Option<ChildGroup>,
    stdin: Option<mpsc::Sender<String>>,
    stdout: mpsc::Receiver<String>,
    stderr: mpsc::Receiver<String>,
    status: Option<Exit>,
    diagnostic: String,
}

impl Agent {
    fn running(mut group: ChildGroup, kind: protocol::HoldKind) -> io::Result<Self> {
        let mut input = group.stdin.take().expect("requested agent stdin pipe");
        let (stdin, mut send) = mpsc::channel::<String>(32);
        std::thread::Builder::new()
            .name("agent-input".into())
            .spawn(move || {
                while let Some(line) = send.blocking_recv() {
                    if writeln!(input, "{line}").is_err() {
                        break;
                    }
                }
            })?;
        let output = group.stdout.take().expect("requested agent stdout pipe");
        let (lines, stdout) = mpsc::channel(1);
        std::thread::Builder::new()
            .name("agent-output".into())
            .spawn(move || {
                let mut output = io::BufReader::new(output);
                let mut bytes = Vec::new();
                while output.read_until(b'\n', &mut bytes).is_ok_and(|n| n != 0) {
                    if bytes.last() == Some(&b'\n') {
                        bytes.pop();
                        if kind != protocol::HoldKind::Raw && bytes.last() == Some(&b'\r') {
                            bytes.pop();
                        }
                    }
                    let line = String::from_utf8_lossy(&bytes);
                    if (kind == protocol::HoldKind::Raw || !line.trim().is_empty())
                        && lines.blocking_send(line.into_owned()).is_err()
                    {
                        break;
                    }
                    bytes.clear();
                }
            })?;
        let diagnostic = group.stderr.take().expect("requested agent stderr pipe");
        let (chunks, stderr) = mpsc::channel(1);
        std::thread::Builder::new()
            .name("agent-stderr".into())
            .spawn(move || read_stderr(diagnostic, chunks))?;
        Ok(Self {
            group: Some(group),
            stdin: Some(stdin),
            stdout,
            stderr,
            status: None,
            diagnostic: String::new(),
        })
    }

    fn failed(error: io::Error) -> Self {
        Self {
            group: None,
            stdin: None,
            stdout: mpsc::channel(1).1,
            stderr: mpsc::channel(1).1,
            status: Some(Exit {
                code: Some(127),
                signal: None,
            }),
            diagnostic: error.to_string(),
        }
    }

    fn poll_exit(&mut self) -> io::Result<()> {
        if let Some(group) = &mut self.group
            && group.has_exited()?
        {
            let status: ExitStatus = group.wait()?;
            self.status = Some(Exit {
                code: status.code(),
                signal: GroupSignal::name_from_exit(status),
            });
            self.group.take();
            self.stdin.take();
        }
        Ok(())
    }

    fn signal(&self, signal: GroupSignal) {
        if let Some(group) = &self.group {
            let _ = group.signal(signal);
        }
    }
}

fn read_stderr(mut output: impl Read, sender: mpsc::Sender<String>) {
    let mut bytes = [0; 8196];
    let mut partial = 0;
    while let Ok(n) = output.read(&mut bytes[partial..]) {
        if n == 0 {
            if partial > 0 {
                let _ =
                    sender.blocking_send(String::from_utf8_lossy(&bytes[..partial]).into_owned());
            }
            break;
        }
        let total = partial + n;
        // UTF-8 sequences split across reads must still arrive intact.
        let mut offset = 0;
        let mut valid = total;
        while let Err(error) = std::str::from_utf8(&bytes[offset..total]) {
            offset += error.valid_up_to();
            let Some(bad) = error.error_len() else {
                valid = offset;
                break;
            };
            offset += bad;
        }
        if valid > 0
            && sender
                .blocking_send(String::from_utf8_lossy(&bytes[..valid]).into_owned())
                .is_err()
        {
            break;
        }
        bytes.copy_within(valid..total, 0);
        partial = total - valid;
    }
}

struct State {
    record: Record,
    /// The record's file as it was last written.
    published: Vec<u8>,
    files: Files,
    journal: Journal,
    controller: Option<Controller>,
    acked: u64,
    pin_from: Option<u64>,
    stderr: String,
    orphan: Duration,
    linger: Duration,
    departure: Option<Instant>,
    /// Where the next box says how far it is, and what was last seen of it, since when.
    run: Option<PathBuf>,
    next: Option<(NextBox, Instant)>,
    stopping: Option<(Instant, bool)>,
    connection_id: u64,
    portable_requests: Option<Vec<String>>,
    lifecycle: PathBuf,
    sessions: BTreeSet<String>,
    /// Native RPC request IDs for stable card-answer messages. These are
    /// owned by the held process, not by a replaceable controller.
    ask_answer_requests: BTreeMap<String, String>,
    ask_answer_replies: BTreeMap<String, serde_json::Value>,
    ask_answer_waiters: BTreeMap<String, Vec<serde_json::Value>>,
}

/// A box on its way, by what it says of its start.
#[derive(PartialEq)]
struct NextBox {
    step: Step,
    moving: Option<i64>,
    runs: bool,
}

impl NextBox {
    fn seen(run: &Path) -> Option<Self> {
        let step = starting::step(run)?;
        Some(Self {
            moving: moving::since(run, step.pid),
            runs: matches!(kuvo_os::process::ProcessIdentity::read(step.pid), Ok(Some(_))),
            step,
        })
    }

    /// How long this may stay as it is until no box is expected any more.
    /// (Its keeper ends one that takes longer, and another follows it.)
    fn may_take(&self) -> Duration {
        let start = match self {
            Self { runs: false, .. } => 0,
            Self { moving: Some(_), .. } => starting::MOVING_MS,
            _ => starting::STEP_MS,
        };
        Duration::from_millis(start as u64) + NEXT_START
    }
}

struct Connection {
    hello: Hello,
    reader: BufReader<ReadHalf<LocalStream>>,
    writer: WriteHalf<LocalStream>,
}

enum Control {
    Input(u64, Input),
    Closed(u64),
}

enum Frame {
    Welcome(Welcome),
    Output(Output),
}

struct Controller {
    writer: mpsc::Sender<Frame>,
    reader_task: JoinHandle<()>,
    fence: Option<oneshot::Sender<()>>,
    sent: u64,
    live_from: u64,
    asks: VecDeque<u64>,
    replay_through: Option<u64>,
    release_replay: bool,
    heard_end: bool,
    prepared: Option<(bool, u64)>,
    gap_sent: bool,
    pending_stderr: String,
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

impl Controller {
    fn fence(mut self) {
        if let Some(fence) = self.fence.take() {
            let _ = fence.send(());
        }
    }
}

impl State {
    fn publish(&mut self) -> io::Result<()> {
        let mut kept = self.record.clone();
        kept.meta.retain(|name, _| name != protocol::INSTRUCTIONS);
        let kept = serde_json::to_vec(&kept)?;
        if kept != self.published {
            kuvo_store::files::write_atomic(&self.files.record, &kept)?;
            self.published = kept;
        }
        Ok(())
    }

    /// A card-answer message has one native delivery, even if controllers
    /// overlap or a rollback reader retries the same durable inbox entry.
    /// Coalesce repeats and tell them the original native RPC result.
    fn note_answer_input(&mut self, line: &str) -> io::Result<bool> {
        if self.record.kind != protocol::HoldKind::JsonRpc {
            return Ok(true);
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(true);
        };
        let Some(message) = value["params"]["clientUserMessageId"]
            .as_str()
            .filter(|id| id.starts_with("msg_ask_"))
        else {
            return Ok(true);
        };
        if !matches!(value["method"].as_str(), Some("turn/start" | "turn/steer"))
            || value["id"].is_null()
        {
            return Ok(true);
        }
        if let Some(mut reply) = self.ask_answer_replies.get(message).cloned() {
            reply["id"] = value["id"].clone();
            self.append(&reply.to_string())?;
            return Ok(false);
        }
        if self
            .ask_answer_requests
            .values()
            .any(|in_flight| in_flight == message)
        {
            self.ask_answer_waiters
                .entry(message.to_owned())
                .or_default()
                .push(value["id"].clone());
            return Ok(false);
        }
        self.ask_answer_requests
            .insert(value["id"].to_string(), message.to_owned());
        self.note_answer_receipt(message, "sent")?;
        Ok(true)
    }

    fn note_answer_receipt(&mut self, message: &str, status: &str) -> io::Result<()> {
        let receipts = self
            .record
            .meta
            .get_mut("askAnswerReceipts")
            .and_then(serde_json::Value::as_object_mut)
            .expect("holder answer receipts");
        receipts.insert(message.to_owned(), status.into());
        self.publish()
    }

    fn received_line(&mut self, line: &str) -> io::Result<()> {
        if !self.ask_answer_requests.is_empty()
            && let Ok(mut value) = serde_json::from_str::<serde_json::Value>(line)
            && value.get("method").is_none()
            && !value["id"].is_null()
            && let Some(message) = self.ask_answer_requests.remove(&value["id"].to_string())
        {
            if value.get("result").is_some() {
                self.note_answer_receipt(&message, "accepted")?;
                self.ask_answer_replies
                    .insert(message.clone(), value.clone());
            } else if value["error"]["code"]
                .as_i64()
                .is_some_and(|code| (-32602..=-32600).contains(&code))
            {
                self.note_answer_receipt(&message, "refused")?;
            } else {
                // This outcome cannot establish a refusal. Never send that
                // message a second time merely because its result was uncertain.
                self.ask_answer_replies
                    .insert(message.clone(), value.clone());
            }
            self.append(line)?;
            for id in self.ask_answer_waiters.remove(&message).unwrap_or_default() {
                value["id"] = id;
                self.append(&value.to_string())?;
            }
            return Ok(());
        }
        self.append(line)
    }

    async fn serve(
        &mut self,
        mut listener: Listener,
        mut agent: Agent,
        mut termination: impl std::future::Future<Output = ()> + Unpin,
    ) -> io::Result<()> {
        let (waiting, mut handshakes) = mpsc::channel(8);
        let handshake_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
        let (commands, mut input) = mpsc::channel(16);
        let mut exited = agent
            .group
            .as_ref()
            .and_then(|group| group.identity().watch_exit().ok());
        agent.poll_exit()?;
        let mut fallback = Instant::now() + Duration::from_millis(25);
        let mut killed = None;
        let mut pending_input = None;
        let mut stdout_closed = false;
        let mut stderr_closed = false;
        let mut exit_seen: Option<Instant> = None;
        self.departure = Some(Instant::now() + self.orphan);
        loop {
            self.pump()?;
            if agent.status.is_some() {
                exit_seen.get_or_insert_with(Instant::now);
            }
            if self.record.exited.is_none()
                && stdout_closed
                && stderr_closed
                && let Some(exit) = agent.status.take()
            {
                self.report(
                    "child exited",
                    serde_json::json!({
                        "code": exit.code,
                        "signal": exit.signal,
                        "stopping": self.stopping.is_some(),
                        "stderrBytes": self.stderr.len(),
                    }),
                );
                self.record.exited = Some(exit);
                self.publish()?;
                if self.stopping.is_some() && self.controller.is_none() {
                    return Ok(());
                }
                self.departure = Some(Instant::now() + self.linger);
                continue;
            }
            let writer = self
                .controller
                .as_ref()
                .map(|controller| controller.writer.clone());
            let waiting_to_pump = self.controller.as_ref().is_some_and(|controller| {
                !controller.gap_sent
                    && (controller.sent < self.journal.seq
                        || !controller.asks.is_empty()
                        || controller.prepared.is_some()
                        || !controller.pending_stderr.is_empty()
                        || (self.record.exited.is_some() && !controller.heard_end))
            });
            let stdin = agent.stdin.clone();
            if stdin.is_none() {
                pending_input = None;
            }
            let output_deadline = exit_seen
                .filter(|_| agent.status.is_some() && !(stdout_closed && stderr_closed))
                .map(|seen| seen + OUTPUT_AFTER_EXIT);
            let stop_deadline =
                self.stopping
                    .filter(|_| agent.group.is_some())
                    .map(|(start, sent_term)| {
                        killed.map_or(
                            start + Duration::from_secs(if sent_term { 15 } else { 5 }),
                            |at: Instant| at + Duration::from_secs(1),
                        )
                    });
            let due = [
                self.departure,
                output_deadline,
                stop_deadline,
                (agent.group.is_some() && exited.is_none()).then_some(fallback),
            ]
            .into_iter()
            .flatten()
            .min();
            tokio::select! {
                stream = listener.accept() => {
                    let stream = stream?;
                    if let Ok(slot) = handshake_slots.clone().try_acquire_owned() {
                        let waiting = waiting.clone();
                        tokio::spawn(async move {
                            let _slot = slot;
                            let (reader, writer) = tokio::io::split(stream);
                            let mut reader = BufReader::new(reader);
                            if let Ok(Ok(hello)) = timeout(HANDSHAKE, protocol::read(&mut reader, protocol::MAX_HELLO)).await {
                                let _ = waiting.try_send(Connection { hello, reader, writer });
                            }
                        });
                    }
                }
                Some(connection) = handshakes.recv() => self.welcome(connection, &commands)?,
                Some(control) = input.recv(), if pending_input.is_none()
                    && self.controller.as_ref().is_none_or(|controller| controller.prepared.is_none()) => {
                    let finished = match control {
                        Control::Input(connection, frame) if self.current(connection)
                            && self.controller.as_ref().is_some_and(|controller| !controller.gap_sent) => {
                            if let Some(line) = frame.line {
                                // From here on the holder owns the whole input, even if the
                                // controller disappears or a new generation attaches before
                                // stdin has space. Never publish a note for a partial frame.
                                if let Some(meta) = frame.meta && stdin.is_some() {
                                    self.handle(Input { meta: Some(meta), ..Input::default() }, &mut agent)?;
                                }
                                pending_input = Some((line, frame.answers));
                                false
                            } else {
                                self.handle(frame, &mut agent)?
                            }
                        }
                        Control::Closed(connection) if self.current(connection) => self.detach(),
                        _ => false,
                    };
                    if finished { return Ok(()); }
                }
                line = agent.stdout.recv(), if !stdout_closed => match line {
                    Some(line) => self.received_line(&line)?,
                    None => stdout_closed = true,
                },
                chunk = agent.stderr.recv(), if !stderr_closed => match chunk {
                    Some(text) => self.stderr(text),
                    None => stderr_closed = true,
                },
                permit = async { writer.as_ref().expect("writer available").reserve().await }, if waiting_to_pump => {
                    if permit.is_err() && self.detach() { return Ok(()); }
                }
                permit = async { stdin.as_ref().expect("stdin available").reserve().await }, if pending_input.is_some() => {
                    let (line, answers) = pending_input.take().expect("pending input");
                    if let Ok(permit) = permit {
                        // The previous controller may have submitted the answer
                        // just as its successor replayed the open request. Only
                        // the first response reaches the same native process.
                        match self.journal.acknowledge_answer(&line, answers.as_deref()) {
                            Answered::Deliver => {
                                if self.note_answer_input(&line)? {
                                    permit.send(line);
                                }
                            }
                            Answered::Duplicate => {}
                            Answered::OtherRequest => self.report(
                                "answer for another request refused",
                                serde_json::json!({ "seq": self.journal.seq }),
                            ),
                        }
                    } else {
                        agent.stdin.take();
                    }
                }
                _ = &mut termination, if self.stopping.is_none() => self.stop(&mut agent, "SIGTERM")?,
                _ = async { match &mut exited {
                    Some(exit) => { let _ = exit.await; },
                    None => std::future::pending().await,
                } } => {
                    exited = None;
                    fallback = Instant::now() + Duration::from_millis(25);
                    agent.poll_exit()?;
                }
                _ = async { match due {
                    Some(at) => timer_fires::sleep_until(Timer::AgentHolderOutput, at).await,
                    None => std::future::pending().await,
                } } => {
                    agent.poll_exit()?;
                    fallback = Instant::now() + Duration::from_millis(25);
                    // Something the agent started, outside its group, may keep
                    // its output open: its exit is told a moment later all the same.
                    if agent.status.is_some() && !(stdout_closed && stderr_closed) {
                        let seen = *exit_seen.get_or_insert_with(Instant::now);
                        if seen.elapsed() >= OUTPUT_AFTER_EXIT {
                            while let Ok(line) = agent.stdout.try_recv() {
                                self.received_line(&line)?;
                            }
                            while let Ok(text) = agent.stderr.try_recv() {
                                self.stderr(text);
                            }
                            stdout_closed = true;
                            stderr_closed = true;
                        }
                    }
                    if let Some((start, sent_term)) = &mut self.stopping
                        && agent.group.is_some()
                    {
                        if start.elapsed() >= Duration::from_secs(15) {
                            if killed.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(1)) {
                                agent.signal(GroupSignal::Kill);
                                killed = Some(Instant::now());
                            }
                        } else if !*sent_term && start.elapsed() >= Duration::from_secs(5) {
                            agent.signal(GroupSignal::Terminate);
                            *sent_term = true;
                        }
                    }
                    if self.departure.is_some_and(|deadline| Instant::now() >= deadline) {
                        if self.stopping.is_none() && self.controller.is_none() && self.next_box_comes() {
                            self.departure = Some(Instant::now() + LOOK_FOR_NEXT);
                            continue;
                        }
                        if self.record.exited.is_some() { return Ok(()); }
                        self.stop(&mut agent, "orphan timeout")?;
                    }
                }
            }
        }
    }

    /// Whether a box still starts, and moves on with it: it takes up what's held here.
    fn next_box_comes(&mut self) -> bool {
        let Some(seen) = self.run.as_deref().and_then(NextBox::seen) else { return false };
        let since = match self.next.take() {
            Some((before, since)) if before == seen => since,
            _ => Instant::now(),
        };
        let comes = since.elapsed() < seen.may_take();
        self.next = Some((seen, since));
        comes
    }

    fn stop(&mut self, agent: &mut Agent, reason: &str) -> io::Result<()> {
        if self.stopping.is_none() {
            self.report(
                "holder stopping child",
                serde_json::json!({ "reason": reason }),
            );
            self.stopping = Some((Instant::now(), false));
        }
        // An agent already gone with nobody to tell leaves now, not after the linger it began with.
        self.departure =
            (self.record.exited.is_some() && self.controller.is_none()).then(Instant::now);
        agent.stdin.take();
        if self.controller.is_none() {
            self.unpin()?;
        }
        Ok(())
    }

    /// The earliest cursor needed to reconstruct a running turn. Read the
    /// recorded parent and child checkpoints, not just the transport ACK.
    fn metadata_replay_from(&self) -> Option<u64> {
        let meta = &self.record.meta;
        let turns = meta
            .get("turns")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flat_map(|turns| turns.values());
        let children = meta
            .get("claudeChildren")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .chain(
                meta.get("backgroundSessions")
                    .and_then(serde_json::Value::as_object)
                    .into_iter()
                    .flat_map(|sessions| sessions.values())
                    .flat_map(|session| {
                        session
                            .get("children")
                            .and_then(serde_json::Value::as_array)
                            .into_iter()
                            .flatten()
                    }),
            );
        turns
            .chain(children)
            .filter_map(|note| note.get("from").and_then(serde_json::Value::as_u64))
            .chain(
                meta.get("pendingReplay")
                    .and_then(serde_json::Value::as_object)
                    .into_iter()
                    .flat_map(|pending| pending.values())
                    .filter_map(serde_json::Value::as_u64),
            )
            .min()
    }

    fn replay_from(&self) -> Option<u64> {
        self.metadata_replay_from()
            .into_iter()
            .chain(self.pin_from)
            .min()
    }

    fn trim(&mut self, force: bool) -> io::Result<()> {
        let through = self.acked.min(self.replay_from().unwrap_or(u64::MAX)).min(
            self.controller
                .as_ref()
                .map_or(u64::MAX, |controller| controller.sent),
        );
        self.journal.trim_acknowledged(through, force)
    }

    fn unpin(&mut self) -> io::Result<()> {
        self.journal.pinned = false;
        self.pin_from = None;
        self.trim(self.replay_from().is_none() && self.record.meta.contains_key("turns"))
    }

    fn append(&mut self, line: &str) -> io::Result<()> {
        let before = self.journal.first();
        let retained = self.journal.append(line, self.acked)?;
        if self.journal.first() > before {
            self.report(
                "holder replay gap",
                serde_json::json!({
                    "firstMissing": before,
                    "lastMissing": self.journal.first() - 1,
                    "acked": self.acked,
                }),
            );
        }
        if !retained {
            // A single oversized line is still deliverable to a caught-up
            // live reader; it just cannot be retained in the replay buffer.
            if let Some(controller) = &mut self.controller
                && !controller.gap_sent
                && controller.sent + 1 == self.journal.seq
                && controller.asks.is_empty()
                && let Ok(permit) = controller.writer.try_reserve()
            {
                controller.sent = self.journal.seq;
                permit.send(Frame::Output(Output::Line {
                    sequence: self.journal.seq,
                    line: line.to_owned(),
                    again: false,
                }));
            }
        }
        Ok(())
    }

    fn report(&self, event: &str, details: serde_json::Value) {
        super::evidence::report(
            &self.lifecycle,
            &self.record,
            &self.sessions,
            event,
            details,
        );
    }

    fn note_sessions(&mut self) {
        let sessions = super::evidence::sessions(&self.record);
        if sessions != self.sessions {
            self.sessions = sessions;
            self.report("holder sessions recorded", serde_json::json!({}));
        }
    }

    fn detach(&mut self) -> bool {
        let heard_end = self
            .controller
            .take()
            .is_some_and(|controller| controller.heard_end);
        if self.record.exited.is_some() {
            self.stopping.is_some() || (heard_end && !self.journal.pinned)
        } else {
            self.report(
                "controller disconnected",
                serde_json::json!({
                    "seq": self.journal.seq, "acked": self.acked,
                }),
            );
            self.departure = Some(Instant::now() + self.orphan);
            self.next = None;
            false
        }
    }

    fn current(&self, connection_id: u64) -> bool {
        self.controller.is_some() && self.connection_id == connection_id
    }

    fn stderr(&mut self, text: String) {
        keep_stderr(&mut self.stderr, &text);
        if let Some(controller) = &mut self.controller
            && !controller.gap_sent
        {
            // Draining diagnostics must not depend on the socket either. If
            // the writer is busy, retain its unsent diagnostic tail.
            keep_stderr(&mut controller.pending_stderr, &text);
        }
    }

    fn welcome(
        &mut self,
        connection: Connection,
        commands: &mpsc::Sender<Control>,
    ) -> io::Result<()> {
        let Connection {
            hello,
            mut reader,
            mut writer,
        } = connection;
        let asked_from = hello
            .from
            .filter(|from| from.unsigned_abs() <= SAFE_INTEGER);
        let from = asked_from
            .map_or(self.acked, |n| n.max(0) as u64)
            .min(self.journal.seq);
        let refused = if hello.hello != PROTOCOL
            || !bool::from(hello.key.as_bytes().ct_eq(self.record.key.as_bytes()))
        {
            Some("Not this holder's key.".into())
        } else if self.stopping.is_some() || self.files.stop.exists() {
            Some("This holder is stopping.".into())
        } else if hello.generation > SAFE_INTEGER
            || hello.generation < self.record.generation
            || (hello.generation == self.record.generation && self.controller.is_some())
        {
            Some(format!(
                "A bridge of generation {} has this agent.",
                self.record.generation
            ))
        } else if hello.complete && !self.journal.range_available(from) {
            Some("The turn is no longer in the journal.".into())
        } else {
            None
        };
        if let Some(refused) = refused {
            tokio::spawn(async move {
                let _ = timeout(
                    HANDSHAKE,
                    protocol::write(&mut writer, &Output::Refused { refused }),
                )
                .await;
            });
            return Ok(());
        }

        if let Some(previous) = self.controller.take() {
            previous.fence();
        }
        if self.record.exited.is_none() {
            self.departure = None;
        }
        self.record.generation = hello.generation;
        self.publish()?;
        self.report("controller attached", serde_json::json!({}));
        let record = &self.record;
        self.connection_id += 1;
        let connection_id = self.connection_id;
        let gap = !self.journal.range_available(from);
        // An ACK proves transport receipt, not that the adapter durably
        // projected the line. Replay the surviving tail, including any
        // acknowledged terminal events, so a recovered turn can still end.
        let resume_from = hello.recover.then_some(from.max(self.journal.first() - 1));
        let welcome = Welcome {
            hello: PROTOCOL.into(),
            noted_input: true,
            pid: record.pid,
            child: record.child,
            generation: record.generation,
            seq: self.journal.seq,
            first: self.journal.first(),
            gap,
            resume_from,
            exited: record.exited.clone(),
            stderr: self.stderr.clone(),
            meta: record.meta.clone(),
        };
        let (output, frames) = mpsc::channel(8);
        let (fence, fenced) = oneshot::channel();
        let writer_commands = commands.clone();
        tokio::spawn(async move {
            write_frames(writer, frames, fenced).await;
            let _ = writer_commands.send(Control::Closed(connection_id)).await;
        });
        let commands = commands.clone();
        let reader_task = tokio::spawn(async move {
            while let Ok(frame) = protocol::read(&mut reader, protocol::MAX_FRAME).await {
                if commands
                    .send(Control::Input(connection_id, frame))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = commands.send(Control::Closed(connection_id)).await;
        });
        let from = resume_from.unwrap_or(from);
        let sent = from.max(self.journal.first() - 1);
        self.controller = Some(Controller {
            writer: output.clone(),
            reader_task,
            fence: Some(fence),
            sent,
            live_from: self.journal.seq,
            asks: self.journal.open_asks(sent).collect(),
            replay_through: self.journal.pinned.then_some(self.journal.seq),
            release_replay: !hello.complete,
            heard_end: false,
            prepared: None,
            gap_sent: false,
            pending_stderr: String::new(),
        });
        let _ = output.try_send(Frame::Welcome(welcome));
        Ok(())
    }

    fn pump(&mut self) -> io::Result<()> {
        let Some(controller) = &mut self.controller else {
            return Ok(());
        };
        if controller.gap_sent {
            return Ok(());
        }
        while let Ok(permit) = controller.writer.try_reserve() {
            if controller.sent.saturating_add(1) < self.journal.first() {
                // A reader that fell behind must never mistake a partial
                // stream for a complete turn. The writer closes after this
                // marker while the agent continues and can be taken up again.
                controller.gap_sent = true;
                controller.prepared = None;
                permit.send(Frame::Output(Output::Refused {
                    refused: format!(
                        "Some agent output could not be replayed (missing lines {} through {}).",
                        controller.sent + 1,
                        self.journal.first() - 1
                    ),
                }));
                return Ok(());
            }
            let output = if let Some(seq) = controller.asks.pop_front() {
                self.journal.ask(seq)
            } else if controller
                .prepared
                .is_some_and(|(_, through)| controller.sent >= through)
            {
                let (prepared, _) = controller.prepared.take().expect("prepared");
                Some(Output::Prepared { prepared })
            } else if controller.sent < self.journal.seq {
                controller.sent += 1;
                self.journal.replay(controller.sent, controller.live_from)?
            } else if !controller.pending_stderr.is_empty() {
                Some(Output::Stderr {
                    text: std::mem::take(&mut controller.pending_stderr),
                })
            } else {
                break;
            };
            if let Some(frame) = output {
                permit.send(Frame::Output(frame));
            }
        }
        let release = controller.release_replay
            && controller
                .replay_through
                .is_some_and(|through| through <= controller.sent);
        if release {
            controller.replay_through = None;
            self.journal.pinned = false;
            self.pin_from = None;
        }
        if let Some(exit) = &self.record.exited
            && controller.sent == self.journal.seq
            && controller.asks.is_empty()
            && controller.pending_stderr.is_empty()
            && !controller.heard_end
            && let Ok(permit) = controller.writer.try_reserve()
        {
            permit.send(Frame::Output(Output::Exited { exit: exit.clone() }));
            controller.heard_end = true;
        }
        if release {
            self.trim(self.replay_from().is_none() && self.record.meta.contains_key("turns"))?;
        }
        Ok(())
    }

    fn handle(&mut self, frame: Input, agent: &mut Agent) -> io::Result<bool> {
        if let Some(ack) = frame.ack.filter(|ack| *ack <= SAFE_INTEGER) {
            let sent = self.controller.as_ref().expect("current controller").sent;
            self.acked = self.acked.max(ack.min(sent));
            self.trim(self.replay_from().is_none() && self.record.meta.contains_key("turns"))?;
        } else if let Some(meta) = frame.meta {
            let before = self.metadata_replay_from();
            self.record.meta.extend(meta);
            // New checkpoints supersede a handover reservation for turns that
            // have since finished, including an update that was postponed.
            let after = self.metadata_replay_from();
            let advanced = before.is_some() && after.is_none_or(|after| before < Some(after));
            if advanced && self.pin_from.is_some() {
                self.pin_from = after;
                self.journal.pinned = after.is_some();
            }
            self.trim(advanced)?;
            self.publish()?;
            self.note_sessions();
        } else if let Some(from) = frame.prepare {
            let portable = self
                .portable_requests
                .as_ref()
                .is_none_or(|methods| self.journal.asks_are_portable(methods));
            let ready = portable
                && self.record.exited.is_none()
                && u64::try_from(from).is_ok_and(|from| from <= self.journal.seq);
            if ready {
                // The reservation protects acknowledged replay history only
                // while it fits. It can never stop reading the agent.
                self.journal.pinned = true;
                self.pin_from = Some(from as u64);
            }
            self.controller
                .as_mut()
                .expect("current controller")
                .prepared = Some((ready, self.journal.seq));
        } else if frame.unpin {
            let controller = self.controller.as_mut().expect("current controller");
            controller.release_replay = true;
            let heard_end = controller.heard_end;
            if controller.replay_through.is_none() {
                self.unpin()?;
            }
            return Ok(heard_end && !self.journal.pinned);
        } else if frame.end {
            self.report("controller closed stdin", serde_json::json!({}));
            agent.stdin.take();
        } else if let Some(name) = frame.signal
            && let Some(signal) = GroupSignal::from_name(&name)
        {
            self.report(
                "controller signalled child",
                serde_json::json!({ "signal": name }),
            );
            agent.signal(signal);
        } else if frame.bye {
            return Ok(self.record.exited.is_some() && !self.journal.pinned);
        }
        Ok(false)
    }
}

fn keep_stderr(tail: &mut String, text: &str) {
    tail.push_str(text);
    let mut trim = tail.len().saturating_sub(8000);
    while !tail.is_char_boundary(trim) {
        trim += 1;
    }
    tail.drain(..trim);
}

async fn write_frames(
    mut writer: WriteHalf<LocalStream>,
    mut frames: mpsc::Receiver<Frame>,
    mut fenced: oneshot::Receiver<()>,
) {
    loop {
        let result = tokio::select! {
            biased;
            result = &mut fenced => {
                if result.is_ok() {
                    let _ = timeout(Duration::from_secs(1), async {
                        while let Ok(frame) = frames.try_recv() {
                            write_frame(&mut writer, frame).await?;
                        }
                        protocol::write(&mut writer, &Output::Fenced { fenced: true }).await
                    }).await;
                }
                return;
            }
            item = frames.recv() => match item {
                Some(frame) => {
                    let gap = matches!(&frame, Frame::Output(Output::Refused { .. }));
                    let sent = timeout(HUNG, write_frame(&mut writer, frame)).await;
                    if gap { return; }
                    sent
                },
                None => return,
            }
        };
        if !matches!(result, Ok(Ok(()))) {
            return;
        }
    }
}

async fn write_frame(writer: &mut WriteHalf<LocalStream>, frame: Frame) -> io::Result<()> {
    match frame {
        Frame::Welcome(frame) => protocol::write(writer, &frame).await,
        Frame::Output(frame) => protocol::write(writer, &frame).await,
    }
}

/// When it's asked to stop: SIGTERM, or (on any system) a request beside its record.
fn termination(
    request: PathBuf,
) -> io::Result<std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>> {
    let asked = async move {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![request.clone()]);
        while !request.exists() {
            files.changed().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        let hangup = signal(SignalKind::hangup())?;
        let interrupt = signal(SignalKind::interrupt())?;
        Ok(Box::pin(async move {
            let _ignored = (hangup, interrupt);
            tokio::select! {
                _ = terminate.recv() => {}
                () = asked => {}
            }
        }))
    }
    #[cfg(windows)]
    Ok(Box::pin(asked))
}
