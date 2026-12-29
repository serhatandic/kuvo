use super::{
    HANDSHAKE, PROTOCOL, RUST_HOLDER, SAFE_INTEGER, endpoint, invalid,
    protocol::{self, Hello, Input, Launch, Metadata, Ready, Spec},
    valid_id,
};
use super::{AgentProcess, HoldKind, Output, Record, Welcome};
use kuvo_os::{
    ipc::LocalStream,
    platform::Environment,
    process::{ProcessState, Spawn, Stdio},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    io::{BufRead, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{BufReader, ReadHalf, WriteHalf},
    time::timeout,
};

#[derive(Clone)]
pub struct Directory {
    folder: PathBuf,
}

impl Directory {
    pub fn for_home(home: &kuvo_store::home::Home) -> Self {
        Self {
            folder: home.run().join("agents/hold"),
        }
    }

    pub async fn records(&self) -> io::Result<Vec<Record>> {
        let folder = self.folder.clone();
        tokio::task::spawn_blocking(move || records(&folder, false)).await?
    }

    /// A specific live Rust holder, for the authority keeping its SSH socket.
    pub fn record(&self, id: &str) -> Option<Record> {
        if !valid_id(id) { return None; }
        let path = self.folder.join(format!("{id}.json"));
        if !fs::symlink_metadata(&path).ok()?.is_file() { return None; }
        let record: Record = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (record.proto == PROTOCOL && record.holder == RUST_HOLDER && record.id == id
            && record.identity.process.pid == record.pid
            && record.identity.process.state() == ProcessState::Live
            && record.exited.is_none()).then_some(record)
    }

    /// Retention cannot distinguish an unreadable holder from one still using the files.
    /// It does not clean up stale records or write anything while checking them.
    pub(crate) async fn retention_records(&self) -> io::Result<Vec<Record>> {
        let folder = self.folder.clone();
        tokio::task::spawn_blocking(move || records(&folder, true)).await?
    }

    /// Inspect a bounded snapshot of the native output already in a holder.
    /// No controller is opened or changed. A rotating journal can leave an
    /// older inode here; callers must use only positive evidence, not infer
    /// anything from absent lines. A partial last line is never evidence.
    pub(crate) async fn inspect_journal<T: Send + 'static>(
        &self,
        id: &str,
        inspect: impl FnOnce(&mut dyn BufRead) -> T + Send + 'static,
    ) -> io::Result<T> {
        if !valid_id(id) {
            return Err(invalid("Invalid holder ID"));
        }
        let path = self.folder.join(format!("{id}.journal"));
        tokio::task::spawn_blocking(move || {
            let mut file = fs::File::open(path)?;
            let len = file.metadata()?.len();
            if len > 64_000_000 {
                return Err(invalid("Holder journal exceeds the snapshot limit"));
            }
            // Partial eviction replaces the file, so this descriptor keeps
            // the original prefix. Full eviction can truncate in place.
            let mut prefix = vec![0; len.min(4096) as usize];
            file.read_exact(&mut prefix)?;
            file.seek(SeekFrom::Start(0))?;
            let result = inspect(&mut io::BufReader::new((&mut file).take(len)));
            file.seek(SeekFrom::Start(0))?;
            let mut check = vec![0; prefix.len()];
            file.read_exact(&mut check)?;
            if check != prefix || file.metadata()?.len() < len {
                return Err(invalid("Holder journal changed while it was inspected"));
            }
            Ok(result)
        })
        .await?
    }

    /// Ask every agent held here to stop, as the box stops for good (no resident comes after it to
    /// take them up): each holder stops its agent as on SIGTERM, and goes once it has. Nothing waits.
    pub async fn stop_all(&self) -> io::Result<()> {
        for record in self.records().await? {
            self.stop(&record)?;
        }
        Ok(())
    }

    /// Ask one held agent to stop, as `stop_all` does; a resident never takes it up again.
    pub fn stop(&self, record: &Record) -> io::Result<()> {
        if record.identity.process.state() != ProcessState::Live {
            return Ok(());
        }
        // (Any system: a Windows holder has no SIGTERM to hear.)
        kuvo_store::files::write_atomic(&stop_request(&self.folder, &record.id), b"")?;
        // The stop request can already be taking effect. Linux can lose /proc/PID/exe
        // before the holder exits. Its recorded PID and start time identify it throughout.
        #[cfg(unix)]
        if let Some(holder) = kuvo_os::process::AdoptedProcess::open_identity(&record.identity.process)? {
            holder.terminate()?;
        }
        Ok(())
    }

    pub async fn start(&self, binary: &Path, options: Start) -> io::Result<Controller> {
        self.start_cancellable(binary, options, std::future::pending())
            .await
    }

    /// Only cancel the memory admission wait, not the bounded holder handshake:
    /// once launch has begun its controller must own and settle the process.
    pub async fn start_cancellable(
        &self,
        binary: &Path,
        options: Start,
        cancelled: impl Future<Output = ()> + Send,
    ) -> io::Result<Controller> {
        // The holder remains responsive at normal priority; defer its new agent before
        // starting the holder's readiness deadline, not while carrying an existing turn.
        if !kuvo_os::process::wait_for_background_memory_or_cancel(cancelled).await {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The agent start was cancelled.",
            ));
        }

        let mut random = [0; 30];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let id = hex::encode(&random[..6]);
        let key = hex::encode(&random[6..]);
        let Start {
            command,
            cwd,
            kind,
            env,
            meta,
            limits,
            portable_requests,
        } = options;
        let launch = Launch {
            key: key.clone(),
            spec: Spec {
                command,
                cwd,
                bridge: Some(std::process::id()),
                bun: env
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("BUN_BE_BUN"))
                    .map(|(_, value)| value.to_string_lossy().into_owned()),
                meta,
                journal_bytes: limits.journal_bytes,
                linger: limits.linger.map(as_millis),
                orphan: limits.orphan.map(as_millis),
                portable_requests,
            },
        };
        let payload = serde_json::to_vec(&launch)?;
        let recovery_name = format!("holder-{id}");
        let mut spawn = Spawn::new(binary, env);
        spawn.args = vec![
            "hold".into(),
            self.folder.as_os_str().into(),
            id.clone().into(),
            kind.name().into(),
        ];
        spawn.stdin = Stdio::Pipe;
        spawn.stdout = Stdio::Pipe;
        let ready = timeout(
            HANDSHAKE,
            tokio::task::spawn_blocking(move || -> io::Result<Ready> {
                let mut worker = spawn.spawn_recoverable(&recovery_name)?;
                worker
                    .stdin
                    .take()
                    .expect("requested bootstrap pipe")
                    .write_all(&payload)?;
                let stdout = worker.stdout.take().expect("requested readiness pipe");
                let mut line = String::new();
                io::BufReader::new(stdout).read_line(&mut line)?;
                let ready: Ready = serde_json::from_str(&line)
                    .map_err(|_| invalid("Holder stopped before it was ready"))?;
                if ready.ready != PROTOCOL || ready.pid != worker.identity().pid {
                    return Err(invalid("Unexpected holder readiness"));
                }
                worker.leave_running_on_drop();
                // Reap the child even when its controller detaches. This OS thread
                // belongs to the process, so joining it never holds up resident exit.
                std::thread::Builder::new()
                    .name("reap-holder".into())
                    .spawn(move || {
                        let _ = worker.wait();
                    })?;
                Ok(ready)
            }),
        )
        .await???;

        connect(
            &self.folder,
            &id,
            &key,
            ready.pid,
            1,
            None,
            false,
            false,
            false,
        )
        .await
    }

    /// Use the next generation and the adapter’s requested replay policy.
    /// Adapter-specific compatibility is decided by the adapter before it claims the record.
    pub async fn adopt(&self, record: &Record, replay: Replay) -> io::Result<Controller> {
        if record.proto != PROTOCOL
            || record.holder != RUST_HOLDER
            || record.identity.process.pid != record.pid
            || record.identity.process.state() != ProcessState::Live
            || stop_request(&self.folder, &record.id).exists()
        {
            return Err(invalid("The recorded Rust holder is unavailable"));
        }
        let (from, complete, recover) = match replay {
            Replay::Idle => (Some(SAFE_INTEGER as i64), false, false),
            Replay::Acknowledged => (None, false, true),
            Replay::Complete(from) => (Some(from.min(SAFE_INTEGER) as i64), true, false),
            Replay::Recover(from) => (Some(from.min(SAFE_INTEGER) as i64), false, true),
        };
        let generation = record
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("Invalid recorded holder generation"))?;
        let mut controller = connect(
            &self.folder,
            &record.id,
            &record.key,
            record.pid,
            generation,
            from,
            complete,
            recover,
            !record.bounded_journal(),
        )
        .await?;

        // Predecessors replay open asks only through the cursor explicitly
        // requested by the resident, not the first available journal line.
        // If a range is already missing, claim the surviving boundary once
        // more so an evicted, unanswered request is not left waiting forever.
        if recover
            && controller.welcome.gap
            && controller.welcome.resume_from.is_none()
            && let Some(next) = generation
                .checked_add(1)
                .filter(|next| *next <= SAFE_INTEGER)
            && let Ok(replacement) = connect(
                &self.folder,
                &record.id,
                &record.key,
                record.pid,
                next,
                Some(controller.cursor.min(SAFE_INTEGER) as i64),
                false,
                true,
                true,
            )
            .await
        {
            controller = replacement;
            controller.welcome.gap = true;
        }
        Ok(controller)
    }
}

fn as_millis(duration: Duration) -> u64 {
    duration.as_millis().min(SAFE_INTEGER as u128) as u64
}

/// Where a holder is asked to stop: beside its record.
pub(super) fn stop_request(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("{id}.stop"))
}

fn records(folder: &Path, strict: bool) -> io::Result<Vec<Record>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut records = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .filter(|id| valid_id(id))
        else {
            continue;
        };
        if !entry.file_type()?.is_file() {
            if strict {
                return Err(invalid("Unreadable holder record."));
            }
            continue;
        }
        let bytes = match fs::read(entry.path()) {
            Ok(bytes) => bytes,
            Err(error) if strict => return Err(error),
            Err(_) => continue,
        };
        let record = match serde_json::from_slice::<Record>(&bytes) {
            Ok(record) => record,
            Err(error) => {
                let Some(gone) = settled_legacy_holder(&bytes, id) else {
                    if strict {
                        return Err(error.into());
                    }
                    continue;
                };
                // The released TypeScript bridge can leave a terminal
                // hold/1 record during the one-time Rust migration. It has
                // no Rust process identity and cannot be adopted. It must
                // not make every native holder/attachment read fail.
                if strict && !gone {
                    return Err(error.into());
                }
                if !strict && gone {
                    // Retain its final journal before discarding stale control
                    // files. A still-live holder is never touched here.
                    if super::evidence::retain(folder, id).is_ok() {
                        for suffix in [".json", ".sock", ".stop"] {
                            let _ = kuvo_store::files::remove_file_synced(
                                &folder.join(format!("{id}{suffix}")),
                            );
                        }
                    }
                }
                continue;
            }
        };
        if record.proto != PROTOCOL
            || record.holder != RUST_HOLDER
            || record.id != id
            || record.identity.process.pid != record.pid
        {
            if strict {
                return Err(invalid("Unrecognized holder record."));
            }
            continue;
        }
        match record.identity.process.state() {
            ProcessState::Live => records.push(record),
            ProcessState::Unknown if strict => return Err(invalid("A holder's state is unknown.")),
            ProcessState::Unknown => {}
            ProcessState::Stale if strict => {}
            ProcessState::Stale => {
                #[cfg(unix)]
                {
                    if super::evidence::retain(folder, id).is_ok_and(|retained| retained) {
                        super::evidence::report(
                            &folder.join("lifecycle.log"),
                            &record,
                            &super::evidence::sessions(&record),
                            "stale holder journal retained",
                            serde_json::json!({}),
                        );
                    }
                    if let Some(home) = folder.parent().and_then(Path::parent).and_then(Path::parent) {
                        kuvo_store::vault_ssh::retire_holder(home, id);
                    }
                    for suffix in [".json", ".journal", ".sock"] {
                        let _ = fs::remove_file(folder.join(format!("{id}{suffix}")));
                    }
                }
            }
        }
    }
    records.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(records)
}

/// COMPAT(2027-03-11): A terminal old-protocol holder recorded the agent's exit and closure of
/// its output streams. Only `true` proves the holder process itself is gone,
/// allowing strict reads and retirement of its private control files.
/// Unknown, unreadable and live un-settled records still fail closed.
/// Goes when no supported predecessor holder can remain running or be resumed.
fn settled_legacy_holder(bytes: &[u8], id: &str) -> Option<bool> {
    let row: Value = serde_json::from_slice(bytes).ok()?;
    let holder = row["holder"].as_str()?;
    if row["proto"].as_str()? != PROTOCOL
        || row["id"].as_str()? != id
        || holder.len() != 16
        || !holder.bytes().all(|byte| byte.is_ascii_hexdigit())
        || row.get("process").is_some()
        || row["exited"]["heardAll"].as_bool() != Some(true)
        || (row["exited"]["code"].as_i64().is_none() && row["exited"]["signal"].as_str().is_none())
    {
        return None;
    }
    let pid = u32::try_from(row["pid"].as_u64()?)
        .ok()
        .filter(|pid| *pid > 1)?;
    Some(matches!(
        kuvo_os::process::ProcessIdentity::read(pid),
        Ok(None)
    ))
}

pub struct Start {
    pub command: Vec<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub env: Environment,
    pub kind: HoldKind,
    pub meta: Metadata,
    pub limits: Limits,
    /// When set, transfer waits until all other agent requests are settled.
    pub portable_requests: Option<Vec<String>>,
}

#[derive(Default)]
pub struct Limits {
    pub journal_bytes: Option<u64>,
    pub linger: Option<Duration>,
    pub orphan: Option<Duration>,
}

#[derive(Clone, Copy)]
pub enum Replay {
    Idle,
    Acknowledged,
    Complete(u64),
    /// Replay the active range, or the surviving suffix with a gap marker.
    /// Even acknowledged retained lines can contain an unsaved turn completion.
    Recover(u64),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnNote {
    pub session: String,
    pub from: u64,
    /// An earlier replay range was evicted. Preserve saved rows before projecting a suffix.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replay_gap: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestId>,
    /// Its earlier prompts' requests: what their answers say they used is the turn's too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    Text(String),
}

impl Record {
    pub fn bounded_journal(&self) -> bool {
        self.journal_policy == super::BOUNDED_JOURNAL
    }

    pub fn turns(&self) -> serde_json::Result<BTreeMap<String, TurnNote>> {
        self.meta
            .get("turns")
            .cloned()
            .map_or_else(|| Ok(BTreeMap::new()), serde_json::from_value)
    }
}

/// Dropping the connection leaves the agent running for the next resident.
pub struct Controller {
    pub holder_id: String,
    pub welcome: Welcome,
    /// Position immediately before the first replayed line.
    pub cursor: u64,
    pub input: ControllerInput,
    pub output: ControllerOutput,
    pub(crate) attachment: Attachment,
}

/// What it takes to attach again to the same holder after only the connection went.
pub(crate) struct Attachment {
    folder: PathBuf,
    id: String,
    key: String,
    pid: u32,
    child: Option<u32>,
    generation: u64,
    legacy_journal: bool,
}

impl Attachment {
    /// The holder's record while it's still this controller's to take up: the very process it
    /// attached to, running the same agent, claimed by no newer controller and not asked to stop.
    pub(crate) async fn record(&self, agent: &AgentProcess) -> Option<Record> {
        let (folder, id) = (self.folder.clone(), self.id.clone());
        let record = tokio::task::spawn_blocking(move || {
            let stopping = stop_request(&folder, &id).exists();
            Directory { folder }.record(&id).filter(|_| !stopping)
        })
        .await
        .ok()
        .flatten()?;
        (record.key == self.key
            && record.generation == self.generation
            && record.child == self.child
            && agent.is_held_by(&record.identity.process))
        .then_some(record)
    }

    /// Attaches under the generation this controller already has. The holder takes that only
    /// while no newer controller claimed it and none is attached, so this never takes an agent
    /// from a successor. Everything after `cursor` comes, or it fails: never a part of it.
    pub(crate) async fn resume(&self, cursor: u64) -> io::Result<Controller> {
        let controller = connect(
            &self.folder,
            &self.id,
            &self.key,
            self.pid,
            self.generation,
            Some(cursor.min(SAFE_INTEGER) as i64),
            true,
            false,
            self.legacy_journal,
        )
        .await?;
        if controller.cursor != cursor || controller.welcome.child != self.child {
            return Err(invalid("Not the holder this connection had"));
        }
        Ok(controller)
    }
}

pub struct ControllerInput {
    writer: WriteHalf<LocalStream>,
    legacy_journal: bool,
    pub(crate) noted_input: bool,
}
pub struct ControllerOutput(BufReader<ReadHalf<LocalStream>>);

impl ControllerInput {
    pub(crate) async fn write_noted(&mut self, line: String, meta: Metadata) -> io::Result<()> {
        debug_assert!(self.noted_input);
        self.send(Input { line: Some(line), meta: Some(meta), ..Input::default() }).await
    }

    pub async fn write(&mut self, line: impl Into<String>) -> io::Result<()> {
        self.send(Input {
            line: Some(line.into()),
            ..Input::default()
        })
        .await
    }

    /// An answer to the agent's request whose line has `digest` (`line_digest`): a holder that
    /// has another request open under its number never passes it on.
    pub async fn answer(&mut self, line: impl Into<String>, digest: String) -> io::Result<()> {
        self.send(Input {
            line: Some(line.into()),
            answers: Some(digest),
            ..Input::default()
        })
        .await
    }

    pub async fn acknowledge(&mut self, sequence: u64) -> io::Result<()> {
        self.send(Input {
            ack: Some(sequence),
            ..Input::default()
        })
        .await
    }

    pub async fn note(&mut self, meta: Metadata) -> io::Result<()> {
        self.send(Input {
            meta: Some(meta),
            ..Input::default()
        })
        .await
    }

    /// Reserve the replay range for the next resident. Read the Prepared output
    /// before allowing the old resident to exit.
    pub async fn prepare(&mut self, from: u64) -> io::Result<()> {
        self.send(Input {
            prepare: Some(from.min(SAFE_INTEGER) as i64),
            ..Input::default()
        })
        .await?;
        if self.legacy_journal {
            // A predecessor must not carry the unsafe pin across another update.
            self.unpin().await?;
        }
        Ok(())
    }

    pub async fn unpin(&mut self) -> io::Result<()> {
        self.send(Input {
            unpin: true,
            ..Input::default()
        })
        .await
    }

    pub async fn end(&mut self) -> io::Result<()> {
        self.send(Input {
            end: true,
            ..Input::default()
        })
        .await
    }

    pub async fn signal(&mut self, signal: &str) -> io::Result<()> {
        self.send(Input {
            signal: Some(signal.into()),
            ..Input::default()
        })
        .await
    }

    pub async fn bye(&mut self) -> io::Result<()> {
        self.send(Input {
            bye: true,
            ..Input::default()
        })
        .await
    }

    async fn send(&mut self, input: Input) -> io::Result<()> {
        protocol::write(&mut self.writer, &input).await
    }
}

impl ControllerOutput {
    pub async fn next(&mut self) -> io::Result<Output> {
        protocol::read(&mut self.0, protocol::MAX_FRAME).await
    }
}

async fn connect(
    folder: &Path,
    id: &str,
    key: &str,
    pid: u32,
    generation: u64,
    from: Option<i64>,
    complete: bool,
    recover: bool,
    legacy_journal: bool,
) -> io::Result<Controller> {
    timeout(HANDSHAKE, async {
        let stream = endpoint(folder, id)?.connect().await?;
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        protocol::write(
            &mut writer,
            &Hello {
                hello: PROTOCOL.into(),
                key: key.into(),
                generation,
                from,
                complete,
                recover,
            },
        )
        .await?;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Answer {
            Welcome(Welcome),
            Refused { refused: String },
        }
        let welcome = match protocol::read(&mut reader, protocol::MAX_FRAME).await? {
            Answer::Welcome(welcome) => welcome,
            Answer::Refused { refused } => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, refused));
            }
        };
        if welcome.hello != PROTOCOL
            || welcome.pid != pid
            || welcome.generation != generation
            || welcome.first == 0
            || welcome.first > welcome.seq.saturating_add(1)
            || welcome
                .resume_from
                .is_some_and(|cursor| cursor > welcome.seq || cursor < welcome.first - 1)
            || (complete && welcome.gap)
        {
            return Err(invalid("Unexpected holder response"));
        }
        let cursor = welcome.resume_from.unwrap_or_else(|| {
            from.map_or(0, |from| (from.max(0) as u64).min(welcome.seq))
                .max(welcome.first - 1)
        });
        Ok(Controller {
            holder_id: id.into(),
            attachment: Attachment {
                folder: folder.to_owned(),
                id: id.into(),
                key: key.into(),
                pid,
                child: welcome.child,
                generation,
                legacy_journal,
            },
            input: ControllerInput {
                writer,
                legacy_journal,
                noted_input: welcome.noted_input,
            },
            welcome,
            cursor,
            output: ControllerOutput(reader),
        })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_prompt_and_its_number_survive_the_same_socket_cut() {
        let (wire, mut agent) = crate::hold::stand_in::Wire::start().await;
        let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
        let (rpc, _incoming) = crate::rpc::Rpc::over(controller, crate::rpc::Options::default());
        let mut turns = serde_json::json!({"native":{"session":"ses_chat","turn":"msg_work","from":0}});
        let meta = Metadata::from_iter([("turns".into(), turns.clone())]);
        let id = rpc.send_noted("session/prompt", None, Some(("native", meta))).await.unwrap();
        assert_eq!(agent.hear().await["id"], id);
        wire.cut(0);
        turns["native"]["request"] = id.into();
        assert_eq!(agent.record().meta.get("turns"), Some(&turns));
        agent.finish().await;
    }

    #[test]
    fn a_cut_holder_record_still_blocks_retention_on_rollback() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        assert!(records(dir, true).unwrap().is_empty());
        for bytes in ["", r#"{"id":"a0f7f8ca58ab","#] {
            fs::write(dir.join("a0f7f8ca58ab.json"), bytes).unwrap();
            assert!(records(dir, true).is_err());
            assert!(records(dir, false).unwrap().is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_settled_released_holder_does_not_block_native_holder_reads() {
        let scratch = tempfile::tempdir().unwrap();
        let id = "a0f7f8ca58ab";
        let record = scratch.path().join(format!("{id}.json"));
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let gone = child.id();
        assert!(child.wait().unwrap().success());
        let mut old = serde_json::json!({"proto":"hold/1","holder":"8ae0e39181f985d8",
            "id":id,"kind":"jsonrpc","pid":gone,"exited":{"code":null,"signal":"SIGTERM","heardAll":true}});
        let journal = scratch.path().join(format!("{id}.journal"));
        fs::write(&journal, b"final delivered output\n").unwrap();
        fs::write(&record, old.to_string()).unwrap();
        assert!(records(scratch.path(), true).unwrap().is_empty());
        assert!(
            record.exists(),
            "the read-only retention check does not mutate it"
        );
        assert!(records(scratch.path(), false).unwrap().is_empty());
        assert!(!record.exists());
        assert_eq!(
            fs::read(
                scratch
                    .path()
                    .join("evidence")
                    .join(format!("{id}.journal"))
            )
            .unwrap(),
            b"final delivered output\n"
        );

        old["pid"] = std::process::id().into();
        fs::write(&record, old.to_string()).unwrap();
        assert!(records(scratch.path(), true).is_err(), "stream closure is not proof of acknowledgement while the holder lives");
        assert!(records(scratch.path(), false).unwrap().is_empty());
        assert!(
            record.exists(),
            "a process which might still own the record is untouched"
        );
        old["exited"]["heardAll"] = false.into();
        fs::write(&record, old.to_string()).unwrap();
        assert!(
            records(scratch.path(), true).is_err(),
            "undelivered old output still fences retention"
        );
    }

    #[tokio::test]
    async fn a_cancelled_start_creates_no_holder() {
        #[cfg(unix)]
        let scratch = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(windows)]
        let scratch = tempfile::tempdir().unwrap();
        let directory = Directory {
            folder: scratch.path().join("hold"),
        };
        let binary = std::env::current_exe().unwrap();
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        let result = directory
            .start_cancellable(
                &binary,
                Start {
                    command: vec![binary.clone()],
                    cwd: None,
                    env: Environment::new(),
                    kind: HoldKind::JsonRpc,
                    meta: Metadata::new(),
                    limits: Limits::default(),
                    portable_requests: None,
                },
                cancelled.cancelled(),
            )
            .await;
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Interrupted));
        assert!(!directory.folder.exists());
    }
}
