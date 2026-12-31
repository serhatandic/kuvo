//! Own a child and its Unix process group or Windows job until the work finishes.

use crate::platform::{Environment, Executable};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io::{self, PipeReader, PipeWriter},
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

#[cfg(unix)]
#[path = "process/unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod sys;

mod descriptors;
pub use descriptors::{OPEN_FILES_WANTED, raise_open_files, raised_open_files};
mod there;
pub use there::working_in;
mod work;
pub use work::GroupWork;
mod priority;
#[cfg(unix)]
pub use priority::{lowered, runs_lowered};
pub use priority::{
    background_command, load, lower_this_thread, quiet_this_thread, run_at_ordinary_priority,
    background, wait_for_background_memory, wait_for_background_memory_or_cancel, waited_for, while_someone_waits,
};

/// Milliseconds of awake time since boot, comparable across processes. Unlike
/// wall time this does not jump after clock corrections or during suspension.
pub fn awake_millis() -> io::Result<i64> {
    sys::awake_millis()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_identity: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessState {
    Live,
    Stale,
    Unknown,
}

/// Whether someone stopped this process where it stands (a debugger, `kill -STOP`): it can't do anything
/// until they let it go on. (Windows has no one state for that: never, there.)
pub fn paused(pid: u32) -> io::Result<bool> {
    #[cfg(unix)]
    return sys::paused(pid);
    #[cfg(not(unix))]
    {
        let _ = pid;
        Ok(false)
    }
}

impl ProcessIdentity {
    /// None means the OS confirmed that the process is gone.
    pub fn read(pid: u32) -> io::Result<Option<Self>> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zero is not a process ID",
            ));
        }
        Ok(sys::read_start(pid)?.map(|start_identity| Self {
            pid,
            start_identity,
        }))
    }

    /// Sample a child owned by a different process (the agent holder). Never
    /// credit a replacement that inherited the PID with the original's work.
    pub fn work(&self, so_far: &mut GroupWork) {
        #[cfg(unix)]
        if self.state() == ProcessState::Live {
            so_far.add(sys::group_work(self.pid));
        }
        #[cfg(windows)]
        let _ = sys::process_work(self, so_far);
    }

    /// A one-shot notification of this exact process exiting. The wait belongs to a detached
    /// OS thread (not the runtime's blocking pool, so keeper handover need not wait for it).
    pub fn watch_exit(&self) -> io::Result<tokio::sync::oneshot::Receiver<io::Result<()>>> {
        let (send, receive) = tokio::sync::oneshot::channel();
        let wait = sys::exit_wait(self)?;
        std::thread::Builder::new()
            .name("process-exit".into())
            .spawn(move || {
                let _ = send.send(wait());
            })?;
        Ok(receive)
    }

    /// The executable of this exact live process, not one that reused its PID.
    /// A process whose identity can't be confirmed is an error, not gone.
    pub fn executable_path(&self) -> io::Result<Option<PathBuf>> {
        match self.state() {
            ProcessState::Stale => return Ok(None),
            ProcessState::Unknown => return Err(unknown_process()),
            ProcessState::Live => {}
        }
        let read = sys::executable(self.pid);
        match self.state() {
            ProcessState::Stale => Ok(None),
            ProcessState::Unknown => Err(unknown_process()),
            ProcessState::Live => read.map(Some),
        }
    }

    /// The arguments this exact process was started with, as the system keeps them; none
    /// only once it is gone (or its PID is another's). Unreadable arguments or an unconfirmed
    /// process are errors, not evidence that the process is gone.
    pub fn command_line(&self) -> io::Result<Option<CommandLine>> {
        match self.state() {
            ProcessState::Stale => return Ok(None),
            ProcessState::Unknown => return Err(unknown_process()),
            ProcessState::Live => {}
        }
        let read = sys::arguments(self.pid);
        match self.state() {
            ProcessState::Stale => Ok(None),
            ProcessState::Unknown => Err(unknown_process()),
            ProcessState::Live => {
                let arguments = read?;
                if arguments.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unreadable process arguments",
                    ));
                }
                #[cfg(windows)]
                let arguments = arguments.into_iter().map(OsString::from).collect();
                Ok(Some(CommandLine(arguments)))
            }
        }
    }

    /// Check the live process's account and KUVO_HOME independently of files in the home.
    #[cfg(unix)]
    pub fn launched_for(&self, home: &Path) -> io::Result<bool> {
        if self.state() != ProcessState::Live {
            return Ok(false);
        }
        Ok(sys::launched_for(self.pid, home)? && self.state() == ProcessState::Live)
    }

    pub fn state(&self) -> ProcessState {
        if self.start_identity.is_empty() {
            return ProcessState::Unknown;
        }
        #[cfg(windows)]
        if self.start_identity.starts_with('0')
            || self.start_identity.len() > 20
            || !self
                .start_identity
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        {
            return ProcessState::Unknown;
        }
        match Self::read(self.pid) {
            Ok(Some(current)) if current == *self => ProcessState::Live,
            Ok(_) => ProcessState::Stale,
            Err(_) => ProcessState::Unknown,
        }
    }
}

fn unknown_process() -> io::Error {
    io::Error::other("Kuvo couldn't confirm which process this is.")
}

/// What a process was started with: its arguments as a list, the program first. Recognize a
/// process by whole arguments here, never by searching the text `ps` prints, which quoting and
/// look-alike words fool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandLine(pub Vec<OsString>);

impl CommandLine {
    pub fn args(&self) -> &[OsString] {
        &self.0
    }

    /// Whether it runs `name`: one of its arguments is that word (`… box tool-command-worker`)
    /// or a file of that name, or that name with `.js` (the program `…/opencode`, the script a
    /// runtime runs, `…/kuvo-link.js`). A longer name, or the name inside another argument, isn't.
    pub fn names(&self, name: &str) -> bool {
        let script = format!("{name}.js");
        self.0.iter().any(|arg| {
            Path::new(arg)
                .file_name()
                .is_some_and(|file| file == name || file == script.as_str())
        })
    }
}

/// A program's exit code as a shell says it: 128 and the signal that stopped it, -1 for neither.
pub fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or(status.signal().map(|signal| 128 + signal))
            .unwrap_or(-1)
    }
    #[cfg(not(unix))]
    status.code().unwrap_or(-1)
}

/// Recognize legacy PID-only records kept by the TypeScript box: the process `pid` runs `name`
/// (`CommandLine::names`). Never signal the process. The Mac app's own PID records retain
/// their predecessor's convention; otherwise a failed observation uses the old reader.
/// Queries guarding an update use the fallible process reads, so uncertainty stays busy.
// COMPAT(2027-03-11): Old TypeScript PID-only records. Goes once no supported upgrade,
// repair or rollback can reach those installations.
#[cfg(unix)]
pub fn legacy_process_runs(pid: u32, name: &str) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return false;
    }
    let identity = ProcessIdentity::read(pid);
    if matches!(identity, Ok(None)) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if crate::mac_box::started_by_mac_app()
        || (std::env::var_os("KUVO_AGENTS_HOME").is_some()
            && std::env::var_os("KUVO_AGENTS_REMOTE").is_none())
    {
        return true;
    }
    let line = match identity {
        Ok(Some(process)) => process.command_line(),
        Ok(None) => return false,
        // The start couldn't be read; its arguments may still be, as before.
        Err(_) => sys::arguments(pid).map(|arguments| Some(CommandLine(arguments))),
    };
    match line {
        Ok(Some(line)) => line.names(name),
        Ok(None) => false,
        Err(_) => legacy_unreadable(pid, name),
    }
}

/// Only when the structured read failed: the released Linux reader's answer.
#[cfg(target_os = "linux")]
fn legacy_unreadable(pid: u32, name: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|line| String::from_utf8_lossy(&line).contains(name))
}

/// Only when the structured read failed: the released Mac reader's answer.
#[cfg(target_os = "macos")]
fn legacy_unreadable(pid: u32, name: &str) -> bool {
    std::process::Command::new("/bin/ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .map_or(true, |output| {
            !output.status.success() || String::from_utf8_lossy(&output.stdout).contains(name)
        })
}

#[cfg(windows)]
pub fn legacy_process_runs(_pid: u32, _name: &str) -> bool {
    // The TypeScript box never matched old PID-only records on Windows.
    false
}

/// The live parent from the kernel. A sandbox can deny execution of ps.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn parent(pid: u32) -> io::Result<Option<ProcessIdentity>> {
    let Some(child) = ProcessIdentity::read(pid)? else { return Ok(None) };
    let Some(parent) = sys::parent_pid(pid)? else { return Ok(None) };
    Ok(ProcessIdentity::read(parent)?.filter(|_| child.state() == ProcessState::Live))
}

/// Windows has no process groups: a command's work is its process tree. Each running
/// process's parent as Windows recorded it; that parent may since have exited and its PID
/// been reused, so compare start times before trusting a link.
#[cfg(windows)]
pub fn process_parents() -> io::Result<std::collections::HashMap<u32, u32>> {
    sys::parents()
}

#[cfg(windows)]
pub fn listed_program(pid: u32) -> io::Result<Option<OsString>> {
    sys::listed_program(pid)
}

/// When a running process started (Windows file time), none once it's gone.
#[cfg(windows)]
pub fn process_started(pid: u32) -> Option<u64> {
    sys::read_start(pid).ok().flatten()?.parse().ok()
}

/// The arguments a process of this account was started with; none for another account's, or
/// one that has gone (a client checking that a record's process is the box it names).
#[cfg(windows)]
pub fn own_arguments(pid: u32) -> Option<Vec<String>> {
    let own = crate::windows::user_sid().ok()?;
    if crate::windows::user_sid_of(pid).ok()? != own {
        return None;
    }
    sys::arguments(pid)
        .ok()
        .filter(|arguments| !arguments.is_empty())
}

/// Read only a matching Windows process's arguments, checking its creation
/// identity around both the executable and command-line queries.
#[cfg(windows)]
pub(crate) fn candidate_arguments(
    pid: u32,
    matching: impl FnOnce(&Path) -> bool,
) -> io::Result<Option<(ProcessIdentity, Vec<String>)>> {
    let Some(identity) = ProcessIdentity::read(pid)? else {
        return Ok(None);
    };
    if !matching(&sys::executable(pid)?) || identity.state() != ProcessState::Live {
        return Ok(None);
    }
    let args = sys::arguments(pid)?;
    if identity.state() != ProcessState::Live {
        return Ok(None);
    }
    Ok(Some((identity, args)))
}

/// Whether a process runs a program from this folder: here, one whose command line names a path
/// in it; on Windows, one whose executable is in it. When the processes can't be listed, one is.
#[cfg(unix)]
pub fn program_running_in(folder: &Path) -> bool {
    let prefix = format!(
        "{}/",
        folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_owned())
            .display()
    );
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc").map_or(true, |entries| {
            entries
                .filter_map(Result::ok)
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                })
                .any(|e| {
                    std::fs::read(e.path().join("cmdline"))
                        .is_ok_and(|b| String::from_utf8_lossy(&b).contains(&prefix))
                })
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new("/bin/ps")
            .args(["-axww", "-o", "command="])
            .output()
            .map_or(true, |o| {
                !o.status.success() || String::from_utf8_lossy(&o.stdout).contains(&prefix)
            })
    }
}

#[cfg(windows)]
pub fn program_running_in(folder: &Path) -> bool {
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    process_parents().map_or(true, |processes| {
        processes.keys().any(|pid| {
            sys::executable(*pid)
                .ok()
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| p.starts_with(&folder))
        })
    })
}

/// Each listening TCP socket's owner and port, IPv4 and IPv6.
#[cfg(windows)]
pub fn tcp_listeners() -> io::Result<Vec<(u32, u16)>> {
    sys::tcp_listeners()
}

/// A running process of this account, as an observation of the process table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Processor time the process has used so far; none where the system wouldn't say.
    pub cpu_ms: Option<u64>,
    /// When the process started (Unix milliseconds), where the system says.
    pub started_ms: Option<u64>,
    /// Its exact start identity, for telling a reused PID from the process seen.
    pub identity: ProcessIdentity,
}

/// Whether `row` is a child of `parent`, not just a process naming its PID as its parent. On
/// Windows a process keeps its parent's PID after the parent ends, and the PID is soon reused, so
/// a child must also have started no earlier than its parent, and one whose start isn't known
/// isn't taken for one. Use the same check on Unix across separate reads of the two rows.
pub fn started_under(row: &ProcessInfo, parent: &ProcessInfo) -> bool {
    if row.ppid != parent.pid || row.pid == parent.pid {
        return false;
    }
    // Windows identities are decimal FILETIMEs. Milliseconds can hide
    // the order of an orphan's birth and its parent's PID being reused.
    match (row.started_ms, parent.started_ms) {
        (Some(child), Some(start)) if child == start => {
            match (row.identity.start_identity.parse::<u64>(), parent.identity.start_identity.parse::<u64>()) {
                (Ok(child), Ok(parent)) => child >= parent,
                _ => true, // Unix start identities include the boot id or a separator.
            }
        }
        (Some(child), Some(parent)) => child > parent,
        _ => false,
    }
}

/// Every live process of this account, as one snapshot. One that exits mid-read is skipped.
pub fn process_table() -> io::Result<Vec<ProcessInfo>> {
    sys::table()
}

/// Include new descendants only through parents that still have the
/// recorded identity. Keep the originals even when already reparented.
fn command_tree(known: &[ProcessIdentity], table: &[ProcessInfo]) -> Vec<ProcessIdentity> {
    use std::collections::{HashMap, HashSet};

    let by_pid: HashMap<_, _> = table.iter().map(|row| (row.pid, row)).collect();
    let mut children = HashMap::<u32, Vec<&ProcessInfo>>::new();
    for row in table {
        if by_pid.get(&row.ppid).is_some_and(|parent| started_under(row, parent)) {
            children.entry(row.ppid).or_default().push(row);
        }
    }
    let mut all = known.to_vec();
    let mut live: HashSet<_> = known.iter()
        .filter(|known| by_pid.get(&known.pid).is_some_and(|row| row.identity == **known))
        .map(|known| known.pid)
        .collect();
    let mut pending: Vec<_> = live.iter().copied().collect();
    while let Some(pid) = pending.pop() {
        for child in children.remove(&pid).unwrap_or_default() {
            if live.insert(child.pid) {
                all.push(child.identity.clone());
                pending.push(child.pid);
            }
        }
    }
    all
}

/// Issue every forced stop before waiting on any one process. Even a
/// failed request or timeout must not spare the rest of the command.
fn terminate_batch<T>(
    processes: &[T],
    terminate: impl Fn(&T) -> io::Result<()>,
    wait: impl Fn(&T, Duration) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    for process in processes {
        result = result.and(terminate(process));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    for process in processes {
        result = result.and(wait(process, deadline.saturating_duration_since(std::time::Instant::now())));
    }
    result
}

/// Stop these exact processes and their descendants: SIGTERM, then SIGKILL after `grace`, or
/// termination on Windows. Each process is checked against its start identity before signalling,
/// so a recycled PID is never touched. Descendants still alive after their parent are included
/// from the current table when their parent's identity matched.
pub fn stop_processes(identities: &[ProcessIdentity], grace: Duration) -> io::Result<()> {
    if identities.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no process identity was given to stop",
        ));
    }
    // The caller already sampled these identities. A second snapshot
    // only adds descendants born in the meantime.
    let all = match process_table() {
        Ok(table) => command_tree(identities, &table),
        Err(_) => identities.to_vec(),
    };
    let mut opened = Vec::new();
    let mut unavailable = Vec::new();
    for identity in all {
        // A setuid child can be signalable even when /proc/PID/exe is
        // private. Only the recorded birth identity matters here.
        match AdoptedProcess::open_identity(&identity) {
            Ok(Some(process)) => opened.push(process),
            Ok(None) => {}
            Err(error) => unavailable.push(format!("{} ({error})", identity.pid)),
        }
    }
    let result = if unavailable.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Kuvo couldn’t stop {}",
            unavailable.join(", ")
        )))
    };
    if opened.is_empty() {
        return result.and(Err(io::Error::new(
            io::ErrorKind::NotFound,
            "none of the command's processes was open or running",
        )));
    }
    #[cfg(unix)]
    {
        for process in &opened {
            // Even if the request fails, try the forced stop below.
            let _ = process.terminate();
        }
        let until = std::time::Instant::now() + grace;
        while std::time::Instant::now() < until
            && opened.iter().any(|process| process.identity().state() == ProcessState::Live)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    #[cfg(windows)]
    let _ = grace; // Windows termination has no graceful phase.
    let stopped = terminate_batch(
        &opened,
        |process| process.0.force_stop(),
        |process, left| process.0.wait_for_exit(left),
    );
    result.and(stopped)
}

#[derive(Default, Debug)]
pub enum Stdio {
    #[default]
    Null,
    Pipe,
    Inherit,
    File(std::fs::File),
}

/// Lower a command and everything it starts, without lowering its owner.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Priority {
    #[default]
    Inherit,
    Background,
}

pub struct Spawn {
    pub executable: Executable,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Environment,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    pub priority: Priority,
}

impl Spawn {
    pub fn new(program: impl Into<PathBuf>, env: Environment) -> Self {
        Self {
            executable: Executable::Native(program.into()),
            args: Vec::new(),
            cwd: None,
            env,
            stdin: Stdio::Null,
            stdout: Stdio::Null,
            stderr: Stdio::Null,
            priority: Priority::Inherit,
        }
    }

    pub fn spawn(&self) -> io::Result<ChildGroup> {
        self.launch(None, false, None)
    }

    /// Supervise this resident while leaving nested workers to their own owners.
    /// On Windows the job is kill-on-close, with silent breakaway for descendants.
    pub fn spawn_resident(&self, job_name: &str) -> io::Result<ChildGroup> {
        self.launch_named(job_name, true)
    }

    /// Start a worker that can be handed over to the next resident after it is recorded.
    /// The unique recovery name identifies the process tree on Windows.
    pub fn spawn_recoverable(&self, recovery_name: &str) -> io::Result<ChildGroup> {
        self.launch_named(recovery_name, false)
    }

    /// The same, for a worker that outlives what started it: on Windows it leaves the job this one is
    /// in, where that lets it, so it isn't ended with it.
    pub fn spawn_outliving(&self, recovery_name: &str) -> io::Result<ChildGroup> {
        #[cfg(windows)]
        if let Ok(worker) = sys::spawn_leaving(self, recovery_name) {
            return Ok(worker);
        }
        self.spawn_recoverable(recovery_name)
    }

    fn launch_named(&self, recovery_name: &str, resident: bool) -> io::Result<ChildGroup> {
        if recovery_name.is_empty()
            || !recovery_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid recovery name",
            ));
        }
        self.launch(Some(recovery_name), resident, None)
    }

    #[cfg(unix)]
    pub fn spawn_debug_pipe(
        &self,
    ) -> io::Result<(
        ChildGroup,
        tokio::net::unix::pipe::Sender,
        tokio::net::unix::pipe::Receiver,
    )> {
        self.validate()?;
        sys::spawn_debug_pipe(self)
    }

    #[cfg(windows)]
    pub fn spawn_debug_pipe(&self) -> io::Result<(ChildGroup, tokio::fs::File, tokio::fs::File)> {
        self.validate()?;
        sys::spawn_debug_pipe(self)
    }

    pub(crate) fn launch(
        &self,
        recovery_name: Option<&str>,
        resident: bool,
        console: Option<&crate::pty::Console>,
    ) -> io::Result<ChildGroup> {
        self.validate()?;
        sys::spawn(self, recovery_name, resident, console)
    }

    fn validate(&self) -> io::Result<()> {
        let valid = |value: &OsStr| !value.as_encoded_bytes().contains(&0);
        if !self.executable.path().is_absolute()
            || self.cwd.as_deref().is_some_and(|path| !path.is_absolute())
            || self.args.iter().any(|arg| !valid(arg))
            || self.env.iter().any(|(name, value)| {
                name.is_empty()
                    || !valid(name)
                    || name.as_encoded_bytes().contains(&b'=')
                    || !valid(value)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "process requires an absolute executable and valid arguments, directory and environment",
            ));
        }
        Ok(())
    }
}

pub struct ChildGroup {
    owner: sys::Owner,
    identity: ProcessIdentity,
    pub stdin: Option<PipeWriter>,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroupSignal {
    Hangup,
    Interrupt,
    Quit,
    Kill,
    Terminate,
    User1,
    User2,
}

impl GroupSignal {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "SIGHUP" => Self::Hangup,
            "SIGINT" => Self::Interrupt,
            "SIGQUIT" => Self::Quit,
            "SIGKILL" => Self::Kill,
            "SIGTERM" => Self::Terminate,
            "SIGUSR1" => Self::User1,
            "SIGUSR2" => Self::User2,
            _ => return None,
        })
    }

    pub fn name_from_exit(status: ExitStatus) -> Option<String> {
        sys::signal_from_exit(status)
    }
}

impl ChildGroup {
    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    /// Keep the worker alive when the resident exits. Call only after publishing
    /// the recovery record. Explicit stop and wait still own the process tree.
    pub fn leave_running_on_drop(&mut self) {
        self.owner.leave_running_on_drop();
    }

    /// Request application-level shutdown before waiting. Unix also sends SIGTERM to the group.
    /// On Windows, a headless process should exit through its own protocol or stdin EOF.
    /// Call on a blocking worker in an async application.
    pub fn stop(
        &mut self,
        grace: Duration,
        request: impl FnOnce(&mut Self),
    ) -> io::Result<ExitStatus> {
        if let Some(status) = self.owner.status() {
            return Ok(status);
        }
        request(self);
        self.stdin.take();
        self.owner.stop(grace)
    }

    /// Wait for the leader's exit and clean up remaining group members. This call blocks.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.stdin.take();
        self.owner.wait()
    }

    /// True once the leader has exited, without giving up ownership of its group.
    pub fn has_exited(&self) -> io::Result<bool> {
        self.owner.has_exited()
    }

    pub fn signal(&self, signal: GroupSignal) -> io::Result<()> {
        self.owner.send_signal(signal)
    }

    /// Adds to `so_far` what the leader and all it started have done since it was last asked. What a
    /// member did after that and before it ended isn't in it on Unix.
    pub fn work(&self, so_far: &mut GroupWork) {
        self.owner.work(so_far);
    }
}

pub(crate) fn invalid_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("not an executable path: {}", path.display()),
    )
}

/// A live process opened by its birth identity. Recovery of a specific
/// program also checks its executable.
pub struct AdoptedProcess(sys::Adopted);

/// The boot's random identifier is independent of clock changes and sleep.
/// Linux already includes this in each process's start identity.
pub fn boot_id() -> Option<&'static str> {
    static BOOT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BOOT.get_or_init(sys::boot_id).as_deref()
}

/// Whether process `pid` is another account's: a number noted before the computer lost its power may be
/// anything's by now, and Kuvo's own are this account's.
#[cfg(target_os = "linux")]
pub fn of_another_account(pid: u32) -> bool {
    sys::users(pid).is_some_and(|(real, _)| real != rustix::process::geteuid().as_raw())
}

#[cfg(target_os = "macos")]
pub fn of_another_account(pid: u32) -> bool {
    sys::users(pid).is_some_and(|(real, effective)| {
        real != rustix::process::getuid().as_raw() && effective != rustix::process::geteuid().as_raw()
    })
}

#[cfg(windows)]
pub fn of_another_account(pid: u32) -> bool {
    // PID 4 is System, including when its token is inaccessible.
    pid == 4 || matches!((crate::windows::user_sid(), crate::windows::user_sid_of(pid)),
        (Ok(ours), Ok(theirs)) if ours != theirs)
}

/// An installer may be running as root. Compare the process with the writer of
/// the record, and keep the claim if either account is unknown.
pub fn different_file_owner(pid: u32, path: &Path) -> bool {
    #[cfg(unix)]
    {
        let Some(owner) = path.symlink_metadata().ok().and_then(|m| crate::files::owner(&m)) else {
            return false;
        };
        sys::users(pid).is_some_and(|(real, effective)| real != owner && effective != owner)
    }
    #[cfg(windows)]
    {
        pid == 4 || crate::windows::different_file_owner(pid, path).unwrap_or(false)
    }
}

impl AdoptedProcess {
    /// Open a known process by PID and birth alone. The platform rechecks
    /// the identity after acquiring its handle. Only a confirmed exit or
    /// PID reuse counts as gone.
    pub fn open_identity(identity: &ProcessIdentity) -> io::Result<Option<Self>> {
        match identity.state() {
            ProcessState::Stale => return Ok(None),
            ProcessState::Unknown => return Err(unknown_process()),
            ProcessState::Live => {}
        }
        match sys::Adopted::open(identity.clone(), None) {
            Ok(Some(process)) => Ok(Some(Self(process))),
            _ if identity.state() == ProcessState::Stale => Ok(None),
            Ok(None) => Err(unknown_process()),
            Err(error) => Err(error),
        }
    }

    pub fn open(
        pid: u32,
        expected_start: Option<&str>,
        matches_executable: impl FnOnce(&Path) -> bool,
        recovery_name: Option<&str>,
    ) -> io::Result<Option<Self>> {
        let Some(identity) = Self::identify(pid, matches_executable)? else {
            return Ok(None);
        };
        if expected_start.is_some_and(|start| start != identity.start_identity) {
            return Ok(None);
        }
        sys::Adopted::open(identity, recovery_name).map(|worker| worker.map(Self))
    }

    /// Process `pid`, where it runs a program that matches. Only asked about, so it needs no right to
    /// end it: on Windows a program run as administrator can still be told from one that's gone.
    pub fn identify(
        pid: u32,
        matches_executable: impl FnOnce(&Path) -> bool,
    ) -> io::Result<Option<ProcessIdentity>> {
        let Some(identity) = ProcessIdentity::read(pid)? else {
            return Ok(None);
        };
        #[cfg(all(test, unix))]
        if stop_tests::HIDDEN_EXECUTABLE.get() == Some(pid) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let executable = match sys::executable(pid) {
            Ok(path) => path,
            Err(_) if identity.state() == ProcessState::Stale => return Ok(None),
            Err(error) => return Err(error),
        };
        let its = matches_executable(&executable) && identity.state() == ProcessState::Live;
        Ok(its.then_some(identity))
    }

    pub fn identity(&self) -> &ProcessIdentity {
        self.0.identity()
    }

    /// On Windows, retain the job before asking the previous supervisor to leave.
    /// An open process handle alone does not keep the job alive.
    pub fn open_resident(
        identity: &ProcessIdentity,
        matches_executable: impl FnOnce(&Path) -> bool,
        job_name: &str,
    ) -> io::Result<Option<Self>> {
        let resident = Self::open(
            identity.pid,
            Some(&identity.start_identity),
            matches_executable,
            Some(job_name),
        )?;
        #[cfg(windows)]
        let resident = resident.filter(|resident| resident.0.has_job());
        Ok(resident)
    }

    pub fn stop(&mut self, grace: Duration) -> io::Result<()> {
        self.0.stop(grace)
    }

    /// Stop it and, after the grace, whatever is left of its process group (on Windows, its job):
    /// a hung resident and the workers it started inline. Processes in a session (Windows: a job)
    /// of their own, such as agent holders, are never touched.
    pub fn stop_group(&mut self, grace: Duration) -> io::Result<()> {
        #[cfg(unix)]
        return self.0.stop_group(grace);
        #[cfg(windows)]
        self.0.stop(grace)
    }

    /// Ask it to stop (SIGTERM), without waiting for it to.
    #[cfg(unix)]
    pub fn terminate(&self) -> io::Result<()> {
        self.0.terminate()
    }
}

/// What a process has done so far: bytes read, written and handed to files, and processor time, as one
/// number that only grows while it gets anywhere. None once it's gone.
#[cfg(target_os = "macos")]
pub fn work_done(pid: u32) -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer has the type RUSAGE_INFO_V4 fills.
    let read = unsafe { libc::proc_pid_rusage(i32::try_from(pid).ok()?, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast()) };
    if read != 0 {
        return None;
    }
    // SAFETY: zeroed, then filled by the successful call above.
    let usage = unsafe { usage.assume_init() };
    Some([usage.ri_diskio_bytesread, usage.ri_diskio_byteswritten, usage.ri_logical_writes, usage.ri_user_time, usage.ri_system_time]
        .into_iter()
        .fold(0, u64::wrapping_add))
}

/// This process's memory in use (bytes) and the processor time it has had, where the platform
/// says them cheaply.
#[cfg(unix)]
pub fn own_usage() -> Option<(u64, std::time::Duration)> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage fills the whole structure it's given when it returns 0.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: initialized by the successful call above.
    let usage = unsafe { usage.assume_init() };
    let time = |t: libc::timeval| {
        std::time::Duration::new(t.tv_sec.max(0) as u64, (t.tv_usec.max(0) as u32) * 1000)
    };
    Some((own_memory()?, time(usage.ru_utime) + time(usage.ru_stime)))
}

#[cfg(not(unix))]
pub fn own_usage() -> Option<(u64, std::time::Duration)> {
    None
}

#[cfg(target_os = "linux")]
fn own_memory() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(pages * u64::try_from(page).ok()?)
}

#[cfg(target_os = "macos")]
fn own_memory() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    // SAFETY: the buffer has the advertised length and type for PROC_PIDTASKINFO.
    let read = unsafe {
        libc::proc_pidinfo(
            std::process::id() as i32,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // SAFETY: proc_pidinfo filled the whole structure when it returned its size.
    (read == size).then(|| unsafe { info.assume_init() }.pti_resident_size)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn own_memory() -> Option<u64> {
    None
}

#[cfg(test)]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_stops_a_large_tree_before_waiting_for_any_exit() {
        use std::cell::Cell;

        // The parent cannot finish until the last worker receives termination.
        let rows: Vec<_> = (1..=512u32)
            .map(|pid| ProcessInfo {
                pid,
                ppid: pid / 2,
                started_ms: Some(u64::from(pid)),
                cpu_ms: None,
                identity: ProcessIdentity { pid, start_identity: pid.to_string() },
            })
            .collect();
        let tree = command_tree(&[rows[0].identity.clone()], &rows);
        assert_eq!(tree.len(), rows.len());
        let live = Cell::new(tree.len());
        let result = terminate_batch(
            &tree,
            |_| { live.set(live.get() - 1); Ok(()) },
            |_, _| if live.get() == 0 { Ok(()) } else { Err(io::ErrorKind::TimedOut.into()) },
        );
        assert!(result.is_ok());
    }

    #[test]
    fn windows_does_not_adopt_an_older_orphan_in_the_same_millisecond() {
        let row = |pid, ppid, birth: u64| ProcessInfo {
            pid, ppid, started_ms: Some(birth / 10_000), cpu_ms: None,
            identity: ProcessIdentity { pid, start_identity: birth.to_string() },
        };
        let parent = row(4, 1, 50100);
        assert!(!started_under(&row(5, 4, 50099), &parent));
        let child = row(6, 4, 50101);
        let orphan = row(5, 4, 50099);
        let old = row(4, 1, 50098).identity;
        let rows = [parent.clone(), orphan, child.clone()];
        assert_eq!(command_tree(&[old.clone()], &rows), [old]);
        assert_eq!(command_tree(&[parent.identity.clone()], &rows), [parent.identity, child.identity]);
    }
}

#[cfg(all(test, unix))]
mod stop_tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    thread_local! {
        // Model /proc/<pid>/exe on a setuid child without giving the test privileges.
        pub(super) static HIDDEN_EXECUTABLE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn a_failed_forced_stop_does_not_spare_later_processes() {
        let live = std::cell::RefCell::new(vec![1, 2, 3]);
        let result = terminate_batch(
            &[1, 2, 3],
            |pid| {
                if *pid != 1 {
                    live.borrow_mut().retain(|other| other != pid);
                }
                Ok(())
            },
            |pid, _| {
                if live.borrow().contains(pid) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(live.into_inner(), vec![1]);
    }

    #[test]
    fn an_unreadable_executable_does_not_prevent_stopping_the_tree() {
        let mut spec = Spawn::new("/bin/sh", Environment::new());
        spec.args = [
            "-c".into(),
            r#"trap '' TERM; /bin/sleep 30 & echo "$!"; wait"#.into(),
        ].into();
        spec.stdout = Stdio::Pipe;
        let mut shell = spec.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(shell.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let worker = ProcessIdentity::read(line.trim().parse().unwrap()).unwrap().unwrap();
        HIDDEN_EXECUTABLE.set(Some(worker.pid));
        assert_eq!(
            AdoptedProcess::identify(worker.pid, |_| true).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let result = stop_processes(std::slice::from_ref(shell.identity()), Duration::ZERO);
        HIDDEN_EXECUTABLE.set(None);
        assert_eq!(worker.state(), ProcessState::Stale);
        assert_eq!(shell.identity().state(), ProcessState::Stale);
        result.unwrap();
        shell.wait().unwrap();
    }

    #[test]
    fn an_unverifiable_process_is_reported_but_the_rest_are_stopped() {
        let mut spec = Spawn::new("/bin/sleep", Environment::new());
        spec.args.push("30".into());
        let protected = spec.spawn().unwrap();
        let mut other = spec.spawn().unwrap();
        let mut unknown = protected.identity().clone();
        unknown.start_identity.clear();
        let result = stop_processes(&[unknown, other.identity().clone()], Duration::ZERO);
        assert!(result.is_err());
        assert_eq!(protected.identity().state(), ProcessState::Live);
        assert_eq!(other.identity().state(), ProcessState::Stale);
        other.wait().unwrap();
    }
}
