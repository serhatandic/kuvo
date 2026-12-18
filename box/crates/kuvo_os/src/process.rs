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
mod priority;
pub use priority::{
    background_command, lower_this_thread, wait_for_background_memory,
    wait_for_background_memory_or_cancel,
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
    #[cfg(unix)]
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

/// Windows has no process groups: a command's work is its process tree. Each running
/// process's parent as Windows recorded it; that parent may since have exited and its PID
/// been reused, so compare start times before trusting a link.
#[cfg(windows)]
pub fn process_parents() -> io::Result<std::collections::HashMap<u32, u32>> {
    sys::parents()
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
/// isn't taken for one. Elsewhere an orphan is handed to another parent, so the PID says.
pub fn started_under(row: &ProcessInfo, parent: &ProcessInfo) -> bool {
    if row.ppid != parent.pid || row.pid == parent.pid {
        return false;
    }
    match (row.started_ms, parent.started_ms) {
        (Some(child), Some(parent)) => child >= parent,
        _ => !cfg!(windows),
    }
}

/// Every live process of this account, as one snapshot. One that exits mid-read is skipped.
pub fn process_table() -> io::Result<Vec<ProcessInfo>> {
    sys::table()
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
    let mut all = identities.to_vec();
    if let Ok(table) = process_table() {
        let by_pid: std::collections::HashMap<u32, &ProcessInfo> =
            table.iter().map(|row| (row.pid, row)).collect();
        let mut roots: std::collections::HashSet<u32> = identities
            .iter()
            .filter(|known| by_pid.get(&known.pid).is_some_and(|row| row.identity == **known))
            .map(|known| known.pid)
            .collect();
        loop {
            let mut added = false;
            for row in &table {
                if roots.contains(&row.pid) {
                    continue;
                }
                if roots.contains(&row.ppid)
                    && by_pid.get(&row.ppid).is_some_and(|parent| started_under(row, parent))
                    && !all.contains(&row.identity)
                {
                    roots.insert(row.pid);
                    all.push(row.identity.clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
    }
    // (Only exact live identities, never a recycled PID.)
    let mut opened: Vec<(ProcessIdentity, AdoptedProcess)> = Vec::new();
    for identity in &all {
        if let Ok(Some(process)) =
            AdoptedProcess::open(identity.pid, Some(&identity.start_identity), |_| true, None)
        {
            opened.push((identity.clone(), process));
        }
    }
    if opened.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "none of the command's processes was open or running",
        ));
    }
    #[cfg(unix)]
    {
        let mut signalled = false;
        let mut last_error = None;
        for (_, process) in &opened {
            match process.terminate() {
                Ok(()) => signalled = true,
                Err(error) => last_error = Some(error),
            }
        }
        if !signalled {
            return Err(last_error.unwrap_or_else(|| {
                io::Error::other("none of the command's processes could be signalled")
            }));
        }
        let until = std::time::Instant::now() + grace;
        while std::time::Instant::now() < until
            && opened.iter().any(|(identity, _)| identity.state() == ProcessState::Live)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        for (identity, mut process) in opened {
            if identity.state() == ProcessState::Live {
                let _ = process.stop(Duration::ZERO);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let mut last_error = None;
        let mut stopped = false;
        for (_, mut process) in opened {
            match process.stop(grace) {
                Ok(()) => stopped = true,
                Err(error) => last_error = Some(error),
            }
        }
        if !stopped {
            return Err(last_error.unwrap_or_else(|| {
                io::Error::other("none of the command's processes could be stopped")
            }));
        }
    }
    Ok(())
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
}

pub(crate) fn invalid_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("not an executable path: {}", path.display()),
    )
}

/// A worker started by an earlier resident. Its executable is checked before
/// opening it and its start identity guards against recycled process IDs.
pub struct AdoptedProcess(sys::Adopted);

/// Whether process `pid` is another account's: a number noted before the computer lost its power may be
/// anything's by now, and Kuvo's own are this account's.
pub fn of_another_account(pid: u32) -> bool {
    let Some(own) = crate::platform::effective_user_id() else { return false };
    // (Linux only: `Uid:` with the real one, then the effective one. What can't be read counts as Kuvo's.)
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| status.lines().find_map(|line| line.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok()))
        .is_some_and(|user| user != own)
}

impl AdoptedProcess {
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
