//! A Kuvo tool that runs one shell command in the background: it starts the command detached in
//! the conversation's folder with the environment and shell permission rules an agent command
//! gets, writes its output to a log file, shows it among the conversation's background work and,
//! when it ends, wakes the conversation once with its exit status, duration, output tail and log
//! path. Commands still marked running when the box starts again are reported as interrupted by a
//! restart once, never listed as running.

use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use kuvo_agents::{
    background::{Background, CommandSource, Printed, WorkOrder, now},
    permissions::{
        ConfigLocation, Standing, command_standing, external_directory_pattern, folder_outside,
        folder_standing,
    },
};
use kuvo_engine::Engine;
use kuvo_os::{
    process::{AdoptedProcess, ChildGroup, ProcessIdentity, Stdio, exit_code},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// How long a wake that couldn't be delivered waits each time before it's tried again: about nine
/// minutes in all.
const WAKE_AGAIN: [Duration; 6] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
];

/// What a command is called where nothing says what it's for.
const UNNAMED: &str = "Background command";

/// How long a command's record and log stay after it ended and its conversation was told.
const KEPT_FOR_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// How long after a command ended its message may still wait for its turn, across a restart.
const WAKE_WAITS_MS: u64 = 6 * 60 * 60 * 1000;

/// What the tool answers at once: the command's id and its log file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Started {
    pub id: String,
    pub log: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Running,
    Done,
    Interrupted,
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: String,
    session: String,
    command: String,
    note: String,
    folder: String,
    log: String,
    started: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_identity: Option<String>,
    state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(default)]
    woken: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    service: bool,
}

impl Record {
    fn service(&self) -> bool {
        self.service
            || self.duration_ms.is_some_and(|ms| ms >= kuvo_agents::background::AT_WORK_LIMIT)
    }
}

struct Waking {
    session: String,
    sent: bool,
    since: Instant,
    // Held through a failed admission and its retries. After admission
    // the inbox owns this wait, including after a restart.
    _delivery: Option<kuvo_agents::background::CommandDelivery>,
}

struct Running {
    finished: watch::Receiver<State>,
    turn: Option<String>,
    sibling_ended: bool,
    process: Option<ProcessIdentity>,
    service: bool,
    // Concurrent exits in this conversation reach its inbox in order.
    delivery: Arc<tokio::sync::Mutex<()>>,
    session: String,
    cancel: CancellationToken,
    suppress: Arc<AtomicBool>,
}

struct Inner {
    home: PathBuf,
    dir: PathBuf,
    background: std::sync::OnceLock<Background>,
    running: Mutex<HashMap<String, Running>>,
    // The commands that ended and whose wake-up may not have begun a turn yet, by id: the
    // conversation of each, whether the message is there, and since when.
    waking: Mutex<HashMap<String, Waking>>,
}

/// The conversation's background commands, shared by the tool, the background-work list and the
/// stop paths.
#[derive(Clone)]
pub struct BackgroundCommands {
    inner: Arc<Inner>,
}

impl BackgroundCommands {
    pub fn new(home: &Path) -> Self {
        Self {
            inner: Arc::new(Inner {
                home: home.to_owned(),
                dir: home.join("run/background-commands"),
                background: std::sync::OnceLock::new(),
                running: Mutex::default(),
                waking: Mutex::default(),
            }),
        }
    }

    /// The background work list the commands show in and can be stopped through.
    pub fn attach(&self, background: Background) {
        let _ = self.inner.background.set(background);
    }

    /// Runs one command for the conversation, after asking as its own shell commands would.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_tool(
        &self,
        engine: &Engine,
        args: &Map<String, Value>,
        session: &str,
        caller: &str,
        data: &Value,
        is_mac: bool,
        cancel: &CancellationToken,
    ) -> Result<Started, String> {
        let given = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let Some(command) = given("command") else {
            return Err("Give the command to run (command).".into());
        };
        let Some(conversation_folder) = data["location"]["directory"]
            .as_str()
            .or_else(|| data["directory"].as_str())
            .map(str::trim)
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
        else {
            return Err("This conversation has no folder to run in.".into());
        };
        let folder = match given("folder") {
            Some(folder) => {
                let path = PathBuf::from(folder);
                if !path.is_absolute() {
                    return Err("Give the folder as a full path (folder).".into());
                }
                path
            }
            None => conversation_folder.clone(),
        };
        let inside = engine.folders().enter(&folder).await.map_err(|error| error.to_string())?;
        if !folder.is_dir() {
            return Err(format!("There's no folder at {}.", folder.display()));
        }
        let note = given("note").unwrap_or(UNNAMED).to_owned();

        let location = if is_mac {
            ConfigLocation::Desktop
        } else {
            ConfigLocation::Machine
        };
        let refused = || "Settings › Permissions don’t let this command run.".to_owned();
        let standing = command_standing(&self.inner.home, location, &conversation_folder, &data, command)
            .await
            .map_err(|_| {
                "Kuvo couldn’t check this computer’s permissions for this command, so it didn’t run."
                    .to_owned()
            })?;
        if standing == Standing::Refused {
            return Err(refused());
        }
        let outside = folder_outside(&conversation_folder, &folder);
        let folder_standing =
            folder_standing(&self.inner.home, location, &conversation_folder, &data, &folder)
                .await
                .map_err(|_| {
                    "Kuvo couldn’t check this computer’s permissions for this command, so it didn’t run."
                        .to_owned()
                })?;
        if folder_standing == Standing::Refused {
            return Err(refused());
        }
        let differs = outside || folder_outside(&folder, &conversation_folder);
        let shown = differs.then(|| folder.to_string_lossy().into_owned());
        let outside_pattern = outside.then(|| external_directory_pattern(&folder));
        let Some(source) = engine.agent_source() else {
            return Err(
                "Kuvo couldn’t ask about this command: the coding agents aren’t running.".into(),
            );
        };
        let turn = source.current_turn(session).await.ok().flatten();
        match source
            .approve_command(
                session,
                caller,
                command,
                shown.as_deref(),
                outside_pattern.as_deref(),
                None,
                None,
                cancel.clone(),
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => return Err("The user didn’t let this command run.".into()),
            Err(error) => {
                return Err(format!("Kuvo couldn’t ask about this command: {error}"));
            }
        }
        if cancel.is_cancelled() {
            return Err("The user didn’t let this command run.".into());
        }

        let id = {
            let mut bytes = [0u8; 8];
            getrandom::fill(&mut bytes)
                .map_err(|_| "Kuvo couldn’t make an id for the command.".to_owned())?;
            format!("bg_{}", hex::encode(bytes))
        };
        let dir = &self.inner.dir;
        kuvo_store::files::create_private_dirs(dir)
            .map_err(|error| format!("Kuvo couldn’t prepare the background log folder: {error}"))?;
        let log = dir.join(format!("{id}.log"));
        let record_path = dir.join(format!("{id}.json"));
        let log_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log)
            .map_err(|error| format!("Kuvo couldn’t make the command’s log file: {error}"))?;
        let started = now();
        let mut record = Record {
            id: id.clone(),
            session: session.to_owned(),
            command: command.to_owned(),
            note,
            folder: folder.to_string_lossy().into_owned(),
            log: log.to_string_lossy().into_owned(),
            started,
            pid: None,
            start_identity: None,
            state: State::Running,
            exit: None,
            duration_ms: None,
            woken: false,
            service: false,
        };
        write_record(&record_path, &record)
            .map_err(|error| format!("Kuvo couldn’t keep the background command’s record: {error}"))?;

        let environment = kuvo_services::vault::command_environment();
        let mut spawn = kuvo_agents::login_path::agent_shell(environment, &folder, command)
            .map_err(|error| format!("Kuvo couldn’t start the command: {error}"))?;
        spawn.stdout = Stdio::File(
            log_file
                .try_clone()
                .map_err(|error| format!("Kuvo couldn’t start the command: {error}"))?,
        );
        spawn.stderr = Stdio::File(log_file);
        let child = match spawn.spawn() {
            Ok(child) => child,
            Err(error) => {
                record.state = State::Stopped;
                record.woken = true;
                let _ = write_record(&record_path, &record);
                return Err(format!("Kuvo couldn’t start the command: {error}"));
            }
        };
        let identity = child.identity().clone();
        record.pid = Some(identity.pid);
        record.start_identity = Some(identity.start_identity.clone());
        if let Err(error) = write_record(&record_path, &record) {
            drop(child);
            return Err(format!("Kuvo couldn’t keep the background command’s record: {error}"));
        }

        let cancel_child = CancellationToken::new();
        let suppress = Arc::new(AtomicBool::new(false));
        let (done, done_rx) = watch::channel(State::Running);
        let source = Arc::new(FileCommand {
            log: log.clone(),
            cancel: cancel_child.clone(),
            done: done_rx.clone(),
        });
        let delivery = {
            let mut running = self
                .inner
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let delivery = running.values().find(|other| other.session == session)
                .map(|other| other.delivery.clone()).unwrap_or_default();
            running.insert(
                id.clone(),
                Running {
                    finished: done_rx.clone(),
                    turn,
                    sibling_ended: false,
                    process: Some(identity),
                    service: false,
                    delivery: delivery.clone(),
                    session: session.to_owned(),
                    cancel: cancel_child.clone(),
                    suppress: suppress.clone(),
                },
            );
            delivery
        };
        if let Some(background) = self.inner.background.get() {
            background.restore(
                kuvo_agents::background::Command {
                    id: id.clone(),
                    running: true,
                    command: command.to_owned(),
                    title: (record.note != UNNAMED).then(|| record.note.clone()),
                    cwd: folder.to_string_lossy().into_owned(),
                    exit: None,
                    session: session.to_owned(),
                    started,
                    order: WorkOrder::next(),
                    foreground: false,
                },
                source,
            );
            let commands = self.clone();
            let job = id.clone();
            tokio::spawn(async move { commands.follow_log(job, done_rx).await });
        }
        let commands = self.clone();
        let engine = engine.clone();
        tokio::spawn(async move {
            let waited =
                kuvo_os::threads::own_thread("kuvo-background-command", move || {
                    wait_child(child, cancel_child)
                })
                .await;
            drop(inside);
            let (exit, stopped) = match waited {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("Kuvo could not wait for a background command: {error}");
                    (None, false)
                }
            };
            record.exit = exit;
            record.state = if stopped { State::Stopped } else { State::Done };
            commands
                .finish(engine, record, record_path, delivery, suppress, done)
                .await;
        });
        Ok(Started { id, log })
    }

    // A server may only open its socket after the launching turn ended.
    // Check on changes to its own log, never on an interval. A server usually
    // announces itself early. Space out later checks for chatty builds.
    async fn follow_log(&self, id: String, mut done: watch::Receiver<State>) {
        use kuvo_os::watch::{Backend, Notice, WatchHub};
        let Ok(mut log) = WatchHub::default().subscribe(&self.inner.dir, Default::default()).await else { return };
        let name = PathBuf::from(format!("{id}.log"));
        let mut pause = Duration::from_secs(1);
        while log.backend() == Backend::Native {
            tokio::select! {
                _ = done.changed() => return,
                notice = log.recv() => match notice {
                    Some(Notice::Changed { paths }) if !paths.contains(&name) => continue,
                    Some(Notice::Rescan | Notice::Changed { .. }) => {}
                    _ => return,
                }
            }
            tokio::select! {
                _ = done.changed() => return,
                _ = tokio::time::sleep(pause) => {}
            }
            // Consume notices for output already covered by this snapshot.
            while let Some(notice) = log.try_recv() {
                if matches!(notice, Notice::Failed(_)) || *done.borrow() != State::Running { return; }
            }
            let Some(background) = self.inner.background.get() else { return };
            let Some(job) = background.command(&id).filter(|job| job.running) else { return };
            if log.backend() != Backend::Native || background.service(&id) { return; }
            self.check_listener(background, job).await;
            if background.service(&id) { return; }
            pause = (pause * 2).min(Duration::from_secs(60));
        }
    }

    /// At turn end (including commands that print nothing) and on adoption.
    pub(super) async fn check_listeners(&self, session: Option<&str>) {
        let Some(background) = self.inner.background.get() else { return };
        for job in background.commands() {
            if job.running && !job.foreground && session.is_none_or(|id| job.session == id)
                && !background.service(&job.id)
            {
                self.check_listener(background, job).await;
            }
        }
    }

    async fn check_listener(&self, background: &Background, job: kuvo_agents::background::Command) {
        use super::watch::services::{Root, ports};
        let owned = self.inner.running.lock().unwrap_or_else(|e| e.into_inner())
            .get(&job.id).and_then(|running| running.process.clone());
        let root = if let Some(identity) = owned {
            Root::Owned(identity)
        } else {
            let Some(native) = background.process(&job.id).await else { return };
            let (Some(pid), Some(started)) = (native.pid, native.started) else { return };
            Root::Named { pid, started }
        };
        let listening = ports(root).await;
        if listening.is_empty() { return; }
        // Serialize the durable service mark with exit. A late observation
        // must never put a finished command back into the running state.
        let mut running = self.inner.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(own) = running.get_mut(&job.id) {
            if own.process.is_none() || own.service { return; }
            own.service = true;
            let path = self.inner.dir.join(format!("{}.json", job.id));
            if let Ok(Some(mut record)) = kuvo_store::files::read_state::<Record>(&path) {
                record.service = true;
                if let Err(error) = write_record(&path, &record) {
                    eprintln!("Kuvo could not keep the background command’s service state: {error}");
                }
            }
        }
        background.listening(&job, listening);
    }

    async fn finish(
        &self,
        engine: Engine,
        mut record: Record,
        record_path: PathBuf,
        delivery: Arc<tokio::sync::Mutex<()>>,
        suppress: Arc<AtomicBool>,
        done: watch::Sender<State>,
    ) {
        record.duration_ms = Some(now().saturating_sub(record.started));
        if let Some(running) = self.inner.running.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&record.id) {
            running.process = None;
            record.service = running.service;
        }
        // (Before it's no longer listed as running: its conversation is never at rest in between.)
        if !suppress.load(Ordering::SeqCst) {
            self.waking(&record, false);
        }
        if let Some(background) = self.inner.background.get() {
            background.end(&record.id, record.exit);
        }
        if suppress.load(Ordering::SeqCst) {
            self.all_waking().remove(&record.id);
            record.state = State::Stopped;
            record.woken = true;
        }
        let _ = write_record(&record_path, &record);
        let _turn = delivery.lock().await;
        done.send_replace(record.state);
        if !record.woken {
            let woke = self.wake(&engine, &record).await;
            record.woken = woke;
            let _ = write_record(&record_path, &record);
            if !woke {
                self.wake_again(engine, record.clone(), record_path);
            }
        }
        {
            let mut running = self
                .inner
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if running
                .get(&record.id)
                .is_some_and(|each| each.session == record.session)
            {
                running.remove(&record.id);
            }
        }
    }

    /// Only the live handle created for this session and command can stop it.
    /// The waiter owns the children and sends the one completion wake.
    pub(super) async fn stop_one(&self, session: &str, id: &str) -> Result<(), &'static str> {
        let mut finished = {
            let running = self.inner.running.lock().unwrap_or_else(|e| e.into_inner());
            let Some(command) = running.get(id).filter(|command| command.session == session) else {
                return Err("No such background command is running in that session.");
            };
            if command.cancel.is_cancelled() || *command.finished.borrow() != State::Running {
                return Err("That command already ended or is stopping.");
            }
            command.cancel.cancel();
            command.finished.clone()
        };
        let ended = finished.wait_for(|state| *state != State::Running);
        match tokio::time::timeout(Duration::from_secs(10), ended).await {
            Ok(Ok(state)) if *state == State::Stopped => Ok(()),
            Ok(Ok(_)) => Err("The command ended before it could be stopped."),
            _ => Err("Kuvo asked the command to stop but couldn't confirm it had ended."),
        }
    }

    /// Stops every command running for `session`; none of them wakes the conversation.
    pub fn stop_session(&self, session: &str) {
        let targets: Vec<(CancellationToken, Arc<AtomicBool>)> = {
            let running = self
                .inner
                .running
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            running
                .values()
                .filter(|each| each.session == session)
                .map(|each| (each.cancel.clone(), each.suppress.clone()))
                .collect()
        };
        for (cancel, suppress) in targets {
            suppress.store(true, Ordering::SeqCst);
            cancel.cancel();
        }
    }

    /// On start: every command still marked running was lost with the box that ran it, so its
    /// conversation hears once that it was interrupted by a restart, and none is listed as running.
    pub async fn recover(&self, engine: &Engine) {
        for (path, mut record) in self.records() {
            if self.is_running(&record.id) {
                continue;
            }
            // (One that ended and was told about more than a week ago goes, with its log.)
            let ended = record.started.saturating_add(record.duration_ms.unwrap_or(0));
            if record.state != State::Running && record.woken && now().saturating_sub(ended) > KEPT_FOR_MS {
                let _ = std::fs::remove_file(path.with_extension("log"));
                let _ = std::fs::remove_file(&path);
                continue;
            }
            match record.state {
                State::Running => {
                    if let (Some(pid), Some(start)) = (record.pid, record.start_identity.clone()) {
                        let _ = kuvo_os::threads::own_thread("kuvo-background-stop", move || {
                            stop_leftover(ProcessIdentity { pid, start_identity: start })
                        })
                        .await;
                    }
                    record.state = State::Interrupted;
                    record.exit = None;
                    record.woken = false;
                    let _ = write_record(&path, &record);
                    let woke = self.wake(engine, &record).await;
                    record.woken = woke;
                    let _ = write_record(&path, &record);
                    if !woke {
                        self.wake_again(engine.clone(), record, path);
                    }
                }
                State::Done | State::Interrupted | State::Stopped if !record.woken => {
                    if self.wake(engine, &record).await {
                        record.woken = true;
                        let _ = write_record(&path, &record);
                    } else {
                        self.wake_again(engine.clone(), record, path);
                    }
                }
                _ => {}
            }
        }
    }

    /// The commands kept here, the oldest first.
    fn records(&self) -> Vec<(PathBuf, Record)> {
        let entries = match kuvo_store::files::list_checked(&self.inner.dir) {
            Ok(entries) => entries,
            Err(_) => return Vec::new(),
        };
        let mut records = Vec::new();
        for entry in entries {
            let Some(name) = entry.to_str() else { continue };
            if !name.ends_with(".json") {
                continue;
            }
            let path = self.inner.dir.join(name);
            if let Ok(Some(record)) = kuvo_store::files::read_state::<Record>(&path) {
                records.push((path, record));
            }
        }
        records.sort_by(|a, b| {
            a.1.started
                .cmp(&b.1.started)
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        records
    }

    /// As the box starts, before anyone looks at what its sessions did: whose commands ended or were
    /// cut off as it stopped, their wake-ups still to come (`recover` sends them, which takes a while).
    pub fn expect_wakes(&self) {
        for (_, record) in &self.records() {
            let ended = record.started.saturating_add(record.duration_ms.unwrap_or(0));
            let waits = match record.state {
                State::Running => true,
                State::Done | State::Interrupted => !record.woken || now().saturating_sub(ended) < WAKE_WAITS_MS,
                State::Stopped => !record.woken,
            };
            if waits && !self.is_running(&record.id) {
                self.waking(record, record.woken);
            }
        }
    }

    pub(super) fn command_waits(&self) -> std::collections::BTreeMap<String, u64> {
        self.inner.background.get().map(|jobs| jobs.command_waits(now())).unwrap_or_default()
    }

    fn is_running(&self, id: &str) -> bool {
        self.inner.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains_key(id)
    }

    fn all_waking(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waking>> {
        self.inner.waking.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn waking(&self, record: &Record, sent: bool) {
        if record.service() {
            return;
        }
        let mut waking = self.all_waking();
        // (Only a session someone started is ever asked about: the others' go here.)
        waking.retain(|_, job| job.since.elapsed().as_millis() < u128::from(WAKE_WAITS_MS));
        let delivery = if sent { None } else {
            self.inner.background.get().map(|jobs| jobs.delivering_result(&record.id, &record.session))
        };
        waking.insert(record.id.clone(), Waking {
            session: record.session.clone(), sent, since: Instant::now(), _delivery: delivery,
        });
    }

    /// Whether the end of a command of `session`'s is still to wake it: the message is on its way,
    /// or waits for its turn. Not while the conversation's queue is held, as it then may never come.
    pub async fn wake_comes(&self, engine: &Engine, session: &str) -> bool {
        let of: Vec<(String, bool)> = self.all_waking().iter()
            .filter(|(_, job)| job.session == session)
            .map(|(id, job)| (id.clone(), job.sent))
            .collect();
        let Some(wake) = engine.agents_wake_engine().filter(|_| !of.is_empty()) else {
            return !of.is_empty();
        };
        if wake.stopped(session).await {
            return false;
        }
        for (id, sent) in of {
            // (Where that can't be read, it may wait.)
            if !sent || wake.waits_occurrence(session, &occurrence(&id)).await.unwrap_or(true) {
                return true;
            }
            self.all_waking().remove(&id);
        }
        false
    }

    /// A wake that couldn't be delivered (its conversation moving, its rented computer paused)
    /// is tried again a few times while the box runs, and once more on its next start after that.
    fn wake_again(&self, engine: Engine, mut record: Record, path: PathBuf) {
        let commands = self.clone();
        tokio::spawn(async move {
            for delay in WAKE_AGAIN {
                tokio::time::sleep(delay).await;
                if commands.wake(&engine, &record).await {
                    record.woken = true;
                    let _ = write_record(&path, &record);
                    return;
                }
            }
            commands.all_waking().remove(&record.id);
        });
    }

    async fn wake(&self, engine: &Engine, record: &Record) -> bool {
        let woke = self.wake_now(engine, record).await;
        if woke {
            self.waking(record, true);
        }
        woke
    }

    // Only live commands can still finish together. The inbox owns the wait once
    // admitted. Recovery and retries of a missed admission need no new window.
    fn wake_at(&self, record: &Record) -> u64 {
        let ended = record.started.saturating_add(record.duration_ms.unwrap_or(0));
        let mut running = self.inner.running.lock().unwrap_or_else(|e| e.into_inner());
        let Some(this) = running.get(&record.id) else { return ended };
        let turn = this.turn.clone();
        let sibling_ended = this.sibling_ended;
        let mut another = false;
        let mut sibling = false;
        for other in running.values_mut() {
            if other.service || other.session != record.session || *other.finished.borrow() != State::Running {
                continue;
            }
            another = true;
            if turn.is_some() && other.turn == turn {
                other.sibling_ended = true;
                sibling = true;
            }
        }
        if record.exit != Some(0) || (sibling_ended && !another) {
            ended
        } else if sibling {
            ended.saturating_add(kuvo_agents::background::COMMAND_WAIT_MS)
        } else {
            kuvo_engine::routine_at()
        }
    }

    async fn wake_now(&self, engine: &Engine, record: &Record) -> bool {
        let Some(wake) = engine.agents_wake_engine() else {
            return false;
        };
        if wake.stopped_by_you(&record.session).await {
            return true;
        }
        let (message, summary) = match record.state {
            State::Interrupted => (interrupted_message(record), "Background command interrupted"),
            State::Stopped => (finished_message(record), "Background command stopped"),
            _ => (finished_message(record), "Background command ended"),
        };
        match wake
            .deliver_command(&record.session, &occurrence(&record.id), &message, summary, self.wake_at(record), record.service())
            .await
        {
            Ok(_) => true,
            Err(error) => {
                eprintln!(
                    "Kuvo could not wake {} about its background command: {error}",
                    record.session
                );
                false
            }
        }
    }
}

/// The wake-up that says the command `id` ended.
fn occurrence(id: &str) -> String {
    format!("{}{id}", kuvo_store::message_origin::BACKGROUND_COMMAND)
}

struct FileCommand {
    log: PathBuf,
    cancel: CancellationToken,
    done: watch::Receiver<State>,
}

impl CommandSource for FileCommand {
    fn output(&self) -> BoxFuture<'_, Printed> {
        let log = self.log.clone();
        Box::pin(async move {
            match tokio::task::spawn_blocking(move || read_printed(&log)).await {
                Ok(Ok(printed)) => printed,
                _ => Printed::default(),
            }
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.cancel.cancel();
            let mut done = self.done.clone();
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                done.wait_for(|state| *state != State::Running),
            )
            .await;
        })
    }
}

fn wait_child(mut child: ChildGroup, cancel: CancellationToken) -> (Option<i32>, bool) {
    loop {
        match child.has_exited() {
            Ok(true) => return (child.wait().ok().map(exit_code), false),
            Ok(false) => {}
            Err(_) => return (None, false),
        }
        if cancel.is_cancelled() {
            // A build can give children their own groups. Identify the tree
            // before the shell exits and they are reparented. Windows owns a job.
            let grace = Duration::from_secs(3);
            #[cfg(unix)]
            let _ = kuvo_os::process::stop_processes(std::slice::from_ref(child.identity()), grace);
            let status = child.stop(grace, |_| {}).ok();
            return (status.map(exit_code), status.is_some());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stop_leftover(identity: ProcessIdentity) {
    if let Ok(Some(mut process)) = AdoptedProcess::open_identity(&identity) {
        #[cfg(unix)]
        let _ = kuvo_os::process::stop_processes(&[identity], Duration::from_secs(2));
        let _ = process.stop_group(Duration::from_secs(2));
    }
}

fn write_record(path: &Path, record: &Record) -> io::Result<()> {
    let bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
    kuvo_store::files::write_atomic(path, &bytes)
}

fn read_printed(path: &Path) -> io::Result<Printed> {
    let mut file = std::fs::File::open(path)?;
    let total = file.metadata()?.len();
    let keep = 64 * 1024u64;
    let start = total.saturating_sub(keep);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let output = String::from_utf8_lossy(&bytes).into_owned();
    Ok(Printed { output, total })
}

fn tail_lines(path: &Path, max_lines: usize) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let Ok(metadata) = file.metadata() else {
        return String::new();
    };
    let keep = 128 * 1024u64;
    let start = metadata.len().saturating_sub(keep);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end_matches(['\n', '\r']);
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(max_lines);
    let mut tail = lines[from..].join("\n");
    while tail.chars().count() > 8_000 {
        if tail.contains('\n') {
            tail = tail.split_once('\n').map_or(String::new(), |(_, rest)| rest.to_owned());
        } else {
            let count = tail.chars().count();
            tail = tail.chars().skip(count - 8_000).collect();
        }
    }
    tail
}

fn duration_words(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        let seconds = ms / 1_000;
        format!("{}m {}s", seconds / 60, seconds % 60)
    }
}

fn finished_message(record: &Record) -> String {
    let outcome = if record.state == State::Stopped { "stopped" } else { "ended" };
    let exit = record
        .exit
        .map_or_else(|| "unknown".to_owned(), |code| code.to_string());
    let duration = duration_words(record.duration_ms.unwrap_or(0));
    let tail = tail_lines(Path::new(&record.log), 40);
    let mut text = format!(
        "Background command {outcome}.\nNote: {}\nCommand: {}\nExit status: {}\nDuration: {}\nLog: {}\n",
        record.note, record.command, exit, duration, record.log
    );
    if tail.trim().is_empty() {
        text.push_str("Last 40 lines of output: (none)\n");
    } else {
        text.push_str("Last 40 lines of output:\n");
        text.push_str(&tail);
        text.push('\n');
    }
    text
}

fn interrupted_message(record: &Record) -> String {
    format!(
        "Background command interrupted by a restart.\nThe command was interrupted by a restart and did not finish.\nNote: {}\nCommand: {}\nLog: {}\n",
        record.note, record.command, record.log
    )
}

pub(super) fn command_id(id: &str) -> bool {
    id.strip_prefix("bg_").is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl super::Work {
    pub fn group_chat_checks(&self) -> BackgroundCommands {
        self.background_commands.clone()
    }
}

impl BackgroundCommands {
    /// Require the live command and its owning conversation at binding.
    pub fn group_chat_running(&self, session: &str, event: &str) -> bool {
        self.inner.running.lock().unwrap_or_else(|e| e.into_inner())
            .get(event).is_some_and(|running| running.session == session && *running.finished.borrow() == State::Running)
    }

    /// Subscribe before rereading the record. A completion between validation
    /// and observation, including across restart, is still visible. No command
    /// text, paths or log output can cross this boundary.
    pub async fn group_chat_outcome(&self, session: &str, event: &str) -> crate::group_chats::CheckOutcome {
        use crate::group_chats::CheckOutcome;
        if !command_id(event) {
            return CheckOutcome::Lost;
        }
        let mut finished = self.inner.running.lock().unwrap_or_else(|e| e.into_inner())
            .get(event).filter(|r| r.session == session).map(|r| r.finished.clone());
        let path = self.inner.dir.join(format!("{event}.json"));
        loop {
            let Ok(Some(record)) = kuvo_store::files::read_state::<Record>(&path) else {return CheckOutcome::Lost};
            if record.id != event || record.session != session {return CheckOutcome::Lost}
            match record.state {
                State::Done => return match record.exit {
                    Some(0) => CheckOutcome::Completed("The command succeeded.".into()),
                    Some(code) => CheckOutcome::Failed(format!("The command exited with code {code}.")),
                    None => CheckOutcome::Failed("The command ended without an exit code.".into()),
                },
                State::Stopped => return CheckOutcome::Cancelled,
                State::Interrupted => return CheckOutcome::Lost,
                State::Running => {
                    let Some(mut signal) = finished.take() else {return CheckOutcome::Lost};
                    if signal.wait_for(|state| *state != State::Running).await.is_err() {return CheckOutcome::Lost}
                }
            }
        }
    }
}

#[cfg(test)]
mod listener_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_chatty_command_spaces_out_listener_checks() {
        use kuvo_agents::background::CommandProcess;
        use tokio::{sync::mpsc, time::Instant};

        struct Build(mpsc::UnboundedSender<Instant>);
        impl CommandSource for Build {
            fn output(&self) -> BoxFuture<'_, Printed> { unreachable!() }
            fn stop(&self) -> BoxFuture<'_, ()> { unreachable!() }
            fn process(&self) -> BoxFuture<'_, CommandProcess> {
                self.0.send(Instant::now()).unwrap();
                Box::pin(async { CommandProcess::default() })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let commands = BackgroundCommands::new(home.path());
        std::fs::create_dir_all(&commands.inner.dir).unwrap();
        let background = Background::default();
        let (checked, mut looks) = mpsc::unbounded_channel();
        let id = background.add("ses_test", "", "build", Arc::new(Build(checked)), now(), WorkOrder::next(), false);
        commands.attach(background);
        let path = commands.inner.dir.join(format!("{id}.log"));
        let (done, finished) = watch::channel(State::Running);
        let mut last = Instant::now();
        let follower = tokio::spawn(async move { commands.follow_log(id, finished).await });
        // The initial rescan covers the first output. Each new line then triggers
        // one more check. Only the delay in follow_log advances the paused clock.
        for (line, seconds) in [1, 2, 4, 8, 16, 32, 60, 60].into_iter().enumerate() {
            if line > 0 {
                std::fs::write(&path, line.to_string()).unwrap();
            }
            let at = looks.recv().await.unwrap();
            assert_eq!(at.duration_since(last).as_secs(), seconds);
            last = at;
        }
        done.send_replace(State::Done);
        follower.await.unwrap();
    }
}

#[cfg(test)]
mod group_chat_tests {
    use super::*;
    use crate::group_chats::CheckOutcome;

    #[tokio::test]
    async fn group_chat_check_replays_only_the_owners_exit_status_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let commands = BackgroundCommands::new(home.path());
        let event = "bg_1234567890abcdef";
        let path = commands.inner.dir.join(format!("{event}.json"));
        kuvo_store::files::create_private_dirs(&commands.inner.dir).unwrap();
        let mut command = Record {
            id: event.into(), session: "ses_builder".into(), command: "private".into(),
            note: "private".into(), folder: "private".into(), log: "private".into(),
            state: State::Running, started: 10, pid: None, start_identity: None,
            exit: None, duration_ms: None, woken: false, service: false,
        };
        write_record(&path, &command).unwrap();
        let (done, finished) = watch::channel(State::Running);
        commands.inner.running.lock().unwrap().insert(event.into(), Running {
            session: command.session.clone(), finished, turn: None, sibling_ended: false, process: None,
            service: false,
            delivery: Default::default(), cancel: CancellationToken::new(),
            suppress: Arc::new(AtomicBool::new(false)),
        });
        assert!(commands.group_chat_running("ses_builder", event));
        let waiting = commands.group_chat_outcome("ses_builder", event);
        tokio::pin!(waiting);
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        command.state = State::Done;
        command.exit = Some(9);
        write_record(&path, &command).unwrap();
        done.send_replace(State::Done);
        let result = waiting.await;
        assert!(matches!(&result, CheckOutcome::Failed(words) if words.contains('9') && !words.contains("private")));
        let recovered = BackgroundCommands::new(home.path());
        assert_eq!(recovered.group_chat_outcome("ses_builder", event).await, result);
        assert_eq!(recovered.group_chat_outcome("ses_guest", event).await, CheckOutcome::Lost);
        assert!(!recovered.group_chat_running("ses_builder", event));
    }
}
