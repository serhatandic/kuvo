use super::*;
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio as ChildStdio},
    thread,
    time::Instant,
};

#[cfg(target_os = "linux")]
pub(super) fn exit_wait(
    identity: &ProcessIdentity,
) -> io::Result<Box<dyn FnOnce() -> io::Result<()> + Send>> {
    use std::os::fd::AsRawFd;
    if identity.state() == ProcessState::Stale {
        return Ok(Box::new(|| Ok(())));
    }
    let pid = Pid::from_raw(identity.pid as i32).ok_or(io::ErrorKind::InvalidInput)?;
    let fd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())?;
    if identity.state() == ProcessState::Stale {
        return Ok(Box::new(|| Ok(())));
    }
    Ok(Box::new(move || {
        let mut poll = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            // SAFETY: the owned pidfd and writable single poll record live for the call.
            if unsafe { libc::poll(&mut poll, 1, -1) } > 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }))
}

#[cfg(target_os = "macos")]
pub(super) fn exit_wait(
    identity: &ProcessIdentity,
) -> io::Result<Box<dyn FnOnce() -> io::Result<()> + Send>> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    if identity.state() == ProcessState::Stale {
        return Ok(Box::new(|| Ok(())));
    }
    // SAFETY: kqueue returns a new owned descriptor or an error.
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful kqueue call returned a new descriptor, not yet owned
    // by any Rust object. OwnedFd takes sole ownership and closes it on drop.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let event = libc::kevent {
        ident: identity.pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: a single live event registers notification of that PID, without signalling it.
    if unsafe {
        libc::kevent(
            fd.as_raw_fd(),
            &event,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    } < 0
    {
        if identity.state() == ProcessState::Stale {
            return Ok(Box::new(|| Ok(())));
        }
        return Err(io::Error::last_os_error());
    }
    if identity.state() == ProcessState::Stale {
        return Ok(Box::new(|| Ok(())));
    }
    Ok(Box::new(move || {
        loop {
            // SAFETY: kevent contains integer fields and a raw pointer, all valid when zeroed.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            // SAFETY: fd is held live by OwnedFd; there is no input list, and event is a
            // writable, correctly aligned single output entry for this blocking call.
            if unsafe {
                libc::kevent(
                    fd.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    &mut event,
                    1,
                    std::ptr::null(),
                )
            } > 0
            {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }))
}

pub(super) struct Owner {
    child: Child,
    status: Option<ExitStatus>,
    leave_running: bool,
}

impl Owner {
    pub(super) fn send_signal(&self, signal: GroupSignal) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        self.signal(match signal {
            GroupSignal::Hangup => Signal::HUP,
            GroupSignal::Interrupt => Signal::INT,
            GroupSignal::Quit => Signal::QUIT,
            GroupSignal::Kill => Signal::KILL,
            GroupSignal::Terminate => Signal::TERM,
            GroupSignal::User1 => Signal::USR1,
            GroupSignal::User2 => Signal::USR2,
        })
    }
    pub(super) fn leave_running_on_drop(&mut self) {
        self.leave_running = true;
    }

    pub(super) fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    pub(super) fn work(&self, so_far: &mut super::GroupWork) {
        // (Reaped, its number can be another group's.)
        if self.status.is_none() {
            so_far.add(group_work(self.child.id()));
        }
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        // The leader is still our unreaped child, so its PID (also the PGID) cannot be recycled.
        let pid = Pid::from_raw(self.child.id() as i32).expect("positive child PID");
        match kill_process_group(pid, signal) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            // Darwin can reject a group signal while its last process is exiting, before
            // waitid observes the exit. A single-PID signal still works on our pinned leader.
            #[cfg(target_os = "macos")]
            Err(rustix::io::Errno::PERM) if !group_has_live_members(self.child.id())? => {
                match rustix::process::kill_process(pid, signal) {
                    Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
                    Err(error) => Err(error.into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Signals the leader and all it started. Once the leader has ended, what's left may run as another
    /// user and be out of reach: that takes nothing from how the leader ended.
    fn signal_all(&self, signal: Signal) -> io::Result<()> {
        // If another component unexpectedly reaped the leader, there is no longer a safe PGID.
        let exited = self.has_exited()?;
        match self.signal(signal) {
            Err(error) if exited && error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            sent => sent,
        }
    }

    pub(super) fn has_exited(&self) -> io::Result<bool> {
        if self.status.is_some() {
            return Ok(true);
        }
        self.observe_exit(libc::WEXITED | libc::WNOHANG | libc::WNOWAIT)
    }

    fn observe_exit(&self, options: libc::c_int) -> io::Result<bool> {
        // SAFETY: zeroed siginfo is a valid writable output buffer for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        loop {
            // SAFETY: PID is our child and info is valid for the duration of the call.
            let result = unsafe { libc::waitid(libc::P_PID, self.child.id(), &mut info, options) };
            if result == 0 {
                // (Darwin also reports a child that's only stopped, though it's asked about exits.)
                let ended = matches!(info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED);
                // SAFETY: successful waitid initializes the child status, or leaves it zeroed.
                return Ok(ended && unsafe { info.si_pid() } != 0);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    pub(super) fn stop(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        self.signal_all(Signal::TERM)?;
        let start = Instant::now();
        loop {
            if self.has_exited()? && !group_has_live_members(self.child.id())? {
                break;
            }
            let left = grace.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            thread::sleep(left.min(Duration::from_millis(10)));
        }
        self.finish()
    }

    pub(super) fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        while !self.observe_exit(libc::WEXITED | libc::WNOWAIT)? {
            thread::sleep(Duration::from_millis(100));
        }
        self.finish()
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        self.signal_all(Signal::KILL)?;
        let status = self.child.wait()?;
        self.status = Some(status);
        Ok(status)
    }
}

pub(super) fn signal_from_exit(status: ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    let signal = status.signal()?;
    Some(
        match signal {
            libc::SIGHUP => "SIGHUP",
            libc::SIGINT => "SIGINT",
            libc::SIGQUIT => "SIGQUIT",
            libc::SIGILL => "SIGILL",
            libc::SIGTRAP => "SIGTRAP",
            libc::SIGABRT => "SIGABRT",
            libc::SIGBUS => "SIGBUS",
            libc::SIGFPE => "SIGFPE",
            libc::SIGKILL => "SIGKILL",
            libc::SIGUSR1 => "SIGUSR1",
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGUSR2 => "SIGUSR2",
            libc::SIGPIPE => "SIGPIPE",
            libc::SIGALRM => "SIGALRM",
            libc::SIGTERM => "SIGTERM",
            _ => return None,
        }
        .into(),
    )
}

impl Drop for Owner {
    fn drop(&mut self) {
        if !self.leave_running && self.status.is_none() {
            let _ = self.finish();
        }
    }
}

pub(super) fn spawn(
    spec: &Spawn,
    _recovery_name: Option<&str>,
    _resident: bool,
    console: Option<&crate::pty::Console>,
) -> io::Result<ChildGroup> {
    spawn_with_pipe(spec, console, None)
}

/// Chrome's DevTools transport is the child's descriptor 3 (read) and 4
/// (write). Hold the original pipe ends through spawn, and use private
/// duplicates above both destination descriptors to avoid a dup2 collision.
pub(super) fn spawn_debug_pipe(
    spec: &Spawn,
) -> io::Result<(
    ChildGroup,
    tokio::net::unix::pipe::Sender,
    tokio::net::unix::pipe::Receiver,
)> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let (child_input, parent_output) = io::pipe()?;
    let (parent_input, child_output) = io::pipe()?;
    let duplicate = |fd| {
        // SAFETY: fcntl duplicates a live descriptor without changing its owner.
        let made = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
        if made < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful duplicate is a new descriptor owned here.
        Ok(unsafe { OwnedFd::from_raw_fd(made) })
    };
    let extra = (
        duplicate(child_input.as_raw_fd())?,
        duplicate(child_output.as_raw_fd())?,
    );
    let child = spawn_with_pipe(spec, None, Some(extra))?;
    drop((child_input, child_output));
    Ok((
        child,
        tokio::net::unix::pipe::Sender::from_owned_fd(parent_output.into())?,
        tokio::net::unix::pipe::Receiver::from_owned_fd(parent_input.into())?,
    ))
}

fn spawn_with_pipe(
    spec: &Spawn,
    console: Option<&crate::pty::Console>,
    extra: Option<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)>,
) -> io::Result<ChildGroup> {
    if !matches!(spec.executable, Executable::Native(_)) {
        return Err(invalid_path(spec.executable.path()));
    }
    #[cfg(target_os = "macos")]
    let mut command = if spec.priority == Priority::Background {
        // taskpolicy execs the program in place, applying an inherited utility QoS clamp.
        // Keep the ordinary missing-program error rather than starting the wrapper for it.
        std::fs::metadata(spec.executable.path())?;
        let mut command = Command::new("/usr/sbin/taskpolicy");
        command.args(["-c", "utility"]).arg(spec.executable.path());
        command
    } else {
        Command::new(spec.executable.path())
    };
    #[cfg(target_os = "linux")]
    let mut command = Command::new(spec.executable.path());
    command.args(&spec.args).env_clear().envs(&spec.env);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    let background = spec.priority == Priority::Background;
    // A terminal's program has the terminal as all three, and as its controlling terminal.
    if let Some(console) = console {
        let terminal = console.terminal();
        command
            .stdin(terminal.try_clone()?)
            .stdout(terminal.try_clone()?)
            .stderr(terminal.try_clone()?);
        // SAFETY: setsid, the TIOCSCTTY ioctl and the priority syscalls are async-signal-safe and
        // act only on the new child. The new session's leader takes its stdin, the terminal, as
        // its controlling terminal.
        unsafe {
            command.pre_exec(move || {
                rustix::process::setsid()?;
                rustix::process::ioctl_tiocsctty(std::os::fd::BorrowedFd::borrow_raw(0))?;
                if background {
                    super::priority::lower_child()?;
                }
                Ok(())
            });
        }
        return started(command);
    }
    let (stdin, child_stdin) = match &spec.stdin {
        Stdio::Pipe => {
            let (read, write) = io::pipe()?;
            (Some(write), read.into())
        }
        Stdio::Null => (None, ChildStdio::null()),
        Stdio::Inherit => (None, ChildStdio::inherit()),
        Stdio::File(file) => (None, file.try_clone()?.into()),
    };
    let (stdout, child_stdout) = output(&spec.stdout)?;
    let (stderr, child_stderr) = output(&spec.stderr)?;
    command
        .stdin(child_stdin)
        .stdout(child_stdout)
        .stderr(child_stderr);
    // SAFETY: setsid, priority and descriptor setup operate only on the new child.
    unsafe {
        command.pre_exec(move || {
            rustix::process::setsid()?;
            if let Some((input, output)) = &extra {
                use std::os::fd::AsRawFd;
                if libc::dup2(input.as_raw_fd(), 3) < 0 || libc::dup2(output.as_raw_fd(), 4) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if background {
                super::priority::lower_child()?;
            }
            Ok(())
        });
    }
    let mut group = started(command)?;
    (group.stdin, group.stdout, group.stderr) = (stdin, stdout, stderr);
    Ok(group)
}

fn started(mut command: Command) -> io::Result<ChildGroup> {
    let owner = Owner {
        child: command.spawn()?,
        status: None,
        leave_running: false,
    };
    let pid = owner.child.id();
    let identity = ProcessIdentity {
        pid,
        start_identity: start_identity(pid, start_record(pid), || owner.has_exited())?,
    };
    Ok(ChildGroup {
        owner,
        identity,
        stdin: None,
        stdout: None,
        stderr: None,
    })
}

/// A child's start identity from its process record. The process may have exited already: Linux
/// still describes it while it's unreaped, but macOS can stop describing a child that exits at
/// once (a quick `ssh … true` under load). Unreaped, its PID can't name another process, so it's
/// known as exited, which no live process ever matches. One the system won't describe to this account
/// (a program with root's rights, on a Linux that hides other accounts' processes) runs all the same:
/// it isn't stopped for that, and its state is Unknown.
fn start_identity(
    pid: u32,
    record: io::Result<Option<(String, bool)>>,
    exited: impl FnOnce() -> io::Result<bool>,
) -> io::Result<String> {
    match record {
        Ok(Some((start, _))) => Ok(start),
        Ok(None) if exited()? => Ok(format!("exited:{pid}")),
        Ok(None) => Err(io::Error::other("child start identity is unavailable")),
        Err(error) if matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound) => Ok(String::new()),
        Err(error) => Err(error),
    }
}

fn output(mode: &Stdio) -> io::Result<(Option<PipeReader>, ChildStdio)> {
    Ok(match mode {
        Stdio::Pipe => {
            let (read, write) = io::pipe()?;
            (Some(read), write.into())
        }
        Stdio::Null => (None, ChildStdio::null()),
        Stdio::Inherit => (None, ChildStdio::inherit()),
        Stdio::File(file) => (None, file.try_clone()?.into()),
    })
}

pub(super) fn read_start(pid: u32) -> io::Result<Option<String>> {
    Ok(start_record(pid)?.and_then(|(start, live)| live.then_some(start)))
}

/// What each live member of `group` has done, its leader among them.
#[cfg(target_os = "linux")]
pub(super) fn group_work(group: u32) -> Vec<((u32, String), (u64, Duration))> {
    // SAFETY: sysconf is a pure query; a non-positive answer means an unknown tick rate.
    let ticks = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|ticks| *ticks > 0).unwrap_or(100);
    let Ok(processes) = std::fs::read_dir("/proc") else { return Vec::new() };
    processes
        .filter_map(|process| process.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            // SAFETY: getpgid only queries a PID.
            if unsafe { libc::getpgid(i32::try_from(pid).ok()?) } != group as i32 {
                return None;
            }
            let stat = linux_stat(pid).ok()??;
            if stat.group != group || !stat.live {
                return None;
            }
            // (Every write a process makes counts here, to a file in memory too.)
            let written = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()
                .and_then(|text| text.lines().find_map(|line| line.strip_prefix("wchar:")?.trim().parse().ok()))
                .unwrap_or(0);
            Some(((pid, stat.start.to_string()), (written, Duration::from_millis(stat.cpu_ticks.saturating_mul(1000) / ticks))))
        })
        .collect()
}

/// (macOS doesn't add what an ended process wrote to its parent's, as Linux does: one that comes and
/// goes between two looks isn't counted.)
#[cfg(target_os = "macos")]
pub(super) fn group_work(group: u32) -> Vec<((u32, String), (u64, Duration))> {
    let (numer, denom) = mach_timebase();
    let mut members = vec![0_i32; 32];
    let count = loop {
        // SAFETY: members is writable for its advertised length.
        let count = unsafe { libc::proc_listpgrppids(group as i32, members.as_mut_ptr().cast(), size_of_val(members.as_slice()) as i32) };
        let count = usize::try_from(count).unwrap_or(0);
        if count < members.len() {
            break count;
        }
        members.resize(members.len() * 2, 0);
    };
    members[..count]
        .iter()
        .filter(|pid| **pid > 0)
        .filter_map(|&pid| {
            let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
            // SAFETY: the buffer has the type RUSAGE_INFO_V4 fills.
            if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast()) } != 0 {
                return None;
            }
            // SAFETY: zeroed, then filled by the successful call above.
            let usage = unsafe { usage.assume_init() };
            let ticks = usage.ri_user_time.saturating_add(usage.ri_system_time);
            let busy = Duration::from_nanos(ticks.saturating_mul(numer) / denom);
            Some(((pid as u32, usage.ri_proc_start_abstime.to_string()), (usage.ri_logical_writes, busy)))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn group_has_live_members(group: u32) -> io::Result<bool> {
    for process in std::fs::read_dir("/proc")? {
        let process = process?;
        let name = process.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        if pid == group || pid > i32::MAX as u32 {
            continue;
        }
        // SAFETY: getpgid only queries a PID. Kernel threads can return group zero.
        let candidate_group = unsafe { libc::getpgid(pid as i32) };
        if candidate_group == group as i32 {
            match linux_stat(pid) {
                Ok(Some(stat)) if stat.group == group && stat.live => return Ok(true),
                Err(error) if error.kind() != io::ErrorKind::PermissionDenied => return Err(error),
                _ => {}
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn group_has_live_members(group: u32) -> io::Result<bool> {
    let mut members = vec![0_i32; 32];
    loop {
        // SAFETY: members is writable for its advertised length, and the group leader is pinned.
        let count = unsafe {
            libc::proc_listpgrppids(
                group as i32,
                members.as_mut_ptr().cast(),
                size_of_val(members.as_slice()) as i32,
            )
        };
        if count <= 0 {
            return Ok(false);
        }
        let count = count as usize;
        for &pid in &members[..count.min(members.len())] {
            if pid <= 0 || pid as u32 == group {
                continue;
            }
            // Darwin's group signal and getpgid both look up live processes. A PID
            // can still be listed while exiting, even when neither lookup can find it.
            match rustix::process::getpgid(Pid::from_raw(pid)) {
                Ok(pgid) if pgid.as_raw_pid() == group as i32 => return Ok(true),
                Ok(_) | Err(rustix::io::Errno::SRCH) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if count < members.len() {
            return Ok(false);
        }
        members.resize(members.len() * 2, 0);
    }
}

#[cfg(target_os = "linux")]
struct LinuxStat {
    parent: u32,
    group: u32,
    start: u64,
    /// Its processor time, its own and the system's for it.
    cpu_ticks: u64,
    live: bool,
    stopped: bool,
}

#[cfg(target_os = "linux")]
fn linux_stat(pid: u32) -> io::Result<Option<LinuxStat>> {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            // A procfs with hidepid can answer ENOENT for a live process as well.
            if let Ok(pid) = i32::try_from(pid)
                && pid > 0
                // SAFETY: signal 0 only checks existence, never signals the process.
                && unsafe { libc::kill(pid, 0) } == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return Ok(None);
            }
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(|| io::Error::other("invalid process stat"))?;
    let mut fields = stat[end + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let state = fields
        .next()
        .ok_or_else(|| io::Error::other("missing process state"))?;
    let parent = fields
        .next()
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(|| io::Error::other("missing parent process ID"))?;
    let group = fields
        .next()
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(|| io::Error::other("missing process group ID"))?;
    let mut ticks = || fields.next().and_then(|field| std::str::from_utf8(field).ok()?.parse::<u64>().ok()).unwrap_or(0);
    // (Eight fields lie between the group and these two.)
    let _ = (0..8).map(|_| ticks()).count();
    let cpu_ticks = ticks().saturating_add(ticks());
    let start = fields
        .nth(6)
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(|| io::Error::other("missing process start time"))?;
    Ok(Some(LinuxStat {
        parent,
        group,
        start,
        cpu_ticks,
        live: !matches!(state, b"Z" | b"X" | b"x"),
        stopped: matches!(state, b"T" | b"t"),
    }))
}

#[cfg(target_os = "linux")]
pub(super) fn parent_pid(pid: u32) -> io::Result<Option<u32>> {
    Ok(linux_stat(pid)?.map(|stat| stat.parent).filter(|pid| *pid != 0))
}

#[cfg(target_os = "linux")]
pub(super) fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()
        .map(|id| id.trim().to_owned()).filter(|id| !id.is_empty())
}

#[cfg(target_os = "macos")]
pub(super) fn boot_id() -> Option<String> {
    let mut id = [0u8; 64];
    let mut len = id.len();
    // SAFETY: sysctlbyname gets a writable buffer with its actual capacity.
    let result = unsafe {
        libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), id.as_mut_ptr().cast(),
            &mut len, std::ptr::null_mut(), 0)
    };
    (result == 0 && len > 1).then(|| String::from_utf8_lossy(&id[..len - 1]).into_owned())
}

#[cfg(target_os = "linux")]
pub(super) fn users(pid: u32) -> Option<(u32, u32)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut ids = status.lines().find_map(|line| line.strip_prefix("Uid:"))?.split_whitespace();
    Some((ids.next()?.parse().ok()?, ids.next()?.parse().ok()?))
}

#[cfg(target_os = "macos")]
pub(super) fn users(pid: u32) -> Option<(u32, u32)> {
    let record = mac_record(pid).ok()??;
    Some((record.real_user, record.user))
}

#[cfg(target_os = "linux")]
fn start_record(pid: u32) -> io::Result<Option<(String, bool)>> {
    let Some(stat) = linux_stat(pid)? else {
        return Ok(None);
    };
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(Some((format!("{}:{}", boot.trim(), stat.start), stat.live)))
}

#[cfg(target_os = "macos")]
fn start_record(pid: u32) -> io::Result<Option<(String, bool)>> {
    Ok(mac_record(pid)?.map(|record| (
        format!("{}:{:06}", record.start.0, record.start.1),
        record.status != libc::SZOMB,
    )))
}

#[cfg(target_os = "linux")]
pub(super) fn paused(pid: u32) -> io::Result<bool> {
    Ok(linux_stat(pid)?.is_some_and(|stat| stat.stopped))
}

#[cfg(target_os = "macos")]
pub(super) fn paused(pid: u32) -> io::Result<bool> {
    Ok(mac_record(pid)?.is_some_and(|record| record.status == libc::SSTOP))
}

/// What macOS says of a process, whoever it runs as.
#[cfg(target_os = "macos")]
struct MacRecord {
    /// Seconds and microseconds.
    start: (u64, u64),
    status: u32,
    user: u32,
    real_user: u32,
}

#[cfg(target_os = "macos")]
fn mac_record(pid: u32) -> io::Result<Option<MacRecord>> {
    match bsd_info(pid) {
        Ok(info) => Ok(info.map(|info| MacRecord {
            start: (info.pbi_start_tvsec, info.pbi_start_tvusec),
            status: info.pbi_status,
            user: info.pbi_uid,
            real_user: info.pbi_ruid,
        })),
        // It describes only this account's own processes. A child that took root's rights as it started
        // (`crontab`) isn't one, and is in the list `ps` reads.
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => listed_record(pid),
        Err(error) => Err(error),
    }
}

/// A process's record in the system's list (`KERN_PROC_PID`), which has every account's and the ended
/// ones nobody has reaped. Its start is the one `bsd_info` gives.
#[cfg(target_os = "macos")]
fn listed_record(pid: u32) -> io::Result<Option<MacRecord>> {
    // `struct kinfo_proc` (<sys/sysctl.h>), which the libc crate doesn't have for macOS: its size, and
    // where the fields read here are. The same on both kinds of Mac.
    const SIZE: usize = 648;
    const STATUS: usize = 36;
    const PID: usize = 40;
    const REAL_USER: usize = 392;
    const USER: usize = 420;
    let pid = i32::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid process ID"))?;
    let mut record = [0_u8; SIZE];
    let mut size = SIZE;
    let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    // SAFETY: the output buffer is writable for the advertised length.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 4, record.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if size == 0 {
        return Ok(None);
    }
    let word = |at: usize| u32::from_ne_bytes(record[at..at + 4].try_into().expect("four bytes"));
    if size != SIZE || word(PID) != pid as u32 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unreadable process record"));
    }
    Ok(Some(MacRecord {
        start: (u64::from_ne_bytes(record[..8].try_into().expect("eight bytes")), u64::from(word(8))),
        status: u32::from(record[STATUS]),
        user: word(USER),
        real_user: word(REAL_USER),
    }))
}

#[cfg(target_os = "macos")]
pub(super) fn parent_pid(pid: u32) -> io::Result<Option<u32>> {
    Ok(bsd_info(pid)?.map(|info| info.pbi_ppid))
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> io::Result<Option<libc::proc_bsdinfo>> {
    use std::mem::{MaybeUninit, size_of};
    let pid = i32::try_from(pid)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid process ID"))?;
    let mut record = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // PROC_PIDTBSDINFO with arg 1 also finds unreaped zombies. With arg 0
    // Darwin returns ESRCH for them even though kill(pid, 0) still succeeds.
    // Read their status rather than treating an exited writer as unknown.
    const INCLUDE_ZOMBIES: u64 = 1;
    // SAFETY: the output buffer has the advertised length and type for PROC_PIDTBSDINFO.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            INCLUDE_ZOMBIES,
            record.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        let error = io::Error::last_os_error();
        // SAFETY: signal 0 only checks existence.
        let exists = unsafe { libc::kill(pid, 0) };
        return if exists == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // SAFETY: proc_pidinfo returned the full size of the initialized structure.
    Ok(Some(unsafe { record.assume_init() }))
}

#[cfg(target_os = "linux")]
pub(super) fn executable(pid: u32) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
}

#[cfg(target_os = "macos")]
pub(super) fn executable(pid: u32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the output buffer is writable for the advertised length.
    let read = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if read <= 0 {
        return Err(io::Error::last_os_error());
    }
    let end = path
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(read as usize);
    Ok(PathBuf::from(OsStr::from_bytes(&path[..end])))
}

/// The arguments a process was started with, as the system keeps them (not as `ps` prints them).
#[cfg(target_os = "linux")]
pub(super) fn arguments(pid: u32) -> io::Result<Vec<OsString>> {
    linux_arguments(&std::fs::read(format!("/proc/{pid}/cmdline"))?)
}

#[cfg(any(target_os = "linux", test))]
fn linux_arguments(bytes: &[u8]) -> io::Result<Vec<OsString>> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = bytes.strip_suffix(&[0]).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "unreadable process arguments")
    })?;
    Ok(bytes
        .split(|byte| *byte == 0)
        .map(|arg| OsStr::from_bytes(arg).to_owned())
        .collect())
}

/// The arguments a process of this account was started with (`KERN_PROCARGS2`): another
/// account's can't be read.
#[cfg(target_os = "macos")]
pub(super) fn arguments(pid: u32) -> io::Result<Vec<OsString>> {
    Ok(procargs(&argument_record(pid)?)?.0)
}

#[cfg(target_os = "macos")]
fn argument_record(pid: u32) -> io::Result<Vec<u8>> {
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    let mut most: libc::c_int = 0;
    let mut size = size_of::<libc::c_int>();
    let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: the output is a writable c_int of the advertised size.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 2, (&raw mut most).cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0_u8; usize::try_from(most).map_err(io::Error::other)?];
    let mut size = buffer.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: the output buffer is writable for the advertised length.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    buffer.truncate(size);
    Ok(buffer)
}

#[cfg(target_os = "macos")]
fn procargs(bytes: &[u8]) -> io::Result<(Vec<OsString>, &[u8])> {
    split_procargs(bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unreadable process arguments"))
}

/// `KERN_PROCARGS2`'s layout: the argument count, the executable's path, padding, then the
/// arguments, each ending in a zero byte (the environment follows).
#[cfg(any(target_os = "macos", test))]
fn split_procargs(bytes: &[u8]) -> Option<(Vec<OsString>, &[u8])> {
    use std::os::unix::ffi::OsStrExt;
    let (count, rest) = bytes.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    if count == 0 {
        return None;
    }
    // The executable path occupies whole user-address-sized words (both supported Mac
    // architectures are 64-bit). Skipping all zero bytes would also skip an empty argv[0]
    // and shift the remaining arguments, possibly reading an environment word as the last.
    let path_end = rest.iter().position(|byte| *byte == 0)? + 1;
    let arguments_start = path_end.next_multiple_of(8);
    if rest
        .get(path_end..arguments_start)?
        .iter()
        .any(|byte| *byte != 0)
    {
        return None;
    }
    let mut rest = rest.get(arguments_start..)?;
    let mut arguments = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        let end = rest.iter().position(|byte| *byte == 0)?;
        arguments.push(OsStr::from_bytes(&rest[..end]).to_owned());
        rest = &rest[end + 1..];
    }
    Some((arguments, rest))
}

/// Only inspect the launch environment of a process of this account. Keep its contents private.
#[cfg(target_os = "macos")]
pub(super) fn launched_for(pid: u32, home: &Path) -> io::Result<bool> {
    let Some(record) = mac_record(pid)? else { return Ok(false) };
    if record.user != rustix::process::geteuid().as_raw()
        || record.real_user != rustix::process::getuid().as_raw()
    {
        return Ok(false);
    }
    matches_home(procargs(&argument_record(pid)?)?.1, home)
}

#[cfg(target_os = "linux")]
pub(super) fn launched_for(pid: u32, home: &Path) -> io::Result<bool> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let Some(ids) = status.lines().find_map(|line| line.strip_prefix("Uid:")) else {
        return Ok(false);
    };
    let mut ids = ids.split_whitespace().map(|id| id.parse::<u32>().ok());
    if ids.next().flatten() != crate::platform::user_id()
        || ids.next().flatten() != crate::platform::effective_user_id()
    {
        return Ok(false);
    }
    matches_home(&std::fs::read(format!("/proc/{pid}/environ"))?, home)
}

fn matches_home(environment: &[u8], home: &Path) -> io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let mut homes = environment
        .split_inclusive(|byte| *byte == 0)
        .filter_map(|field| field.strip_prefix(b"KUVO_HOME="));
    let Some(value) = homes.next().and_then(|value| value.strip_suffix(&[0])) else {
        return Ok(false);
    };
    let path = Path::new(OsStr::from_bytes(value));
    Ok(homes.next().is_none() && path.is_absolute() && path.canonicalize()? == home.canonicalize()?)
}

pub(super) struct Adopted {
    identity: ProcessIdentity,
    #[cfg(target_os = "linux")]
    pidfd: Option<std::os::fd::OwnedFd>,
}

impl Adopted {
    pub(super) fn open(
        identity: ProcessIdentity,
        _recovery_name: Option<&str>,
    ) -> io::Result<Option<Self>> {
        #[cfg(target_os = "linux")]
        let pidfd = match rustix::process::pidfd_open(
            Pid::from_raw(identity.pid as i32).expect("validated PID"),
            rustix::process::PidfdFlags::empty(),
        ) {
            Ok(fd) => Some(fd),
            Err(rustix::io::Errno::NOSYS) => None,
            Err(rustix::io::Errno::SRCH) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok((identity.state() == ProcessState::Live).then_some(Self {
            identity,
            #[cfg(target_os = "linux")]
            pidfd,
        }))
    }

    pub(super) fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        match self.identity.state() {
            ProcessState::Stale => return Ok(()),
            ProcessState::Unknown => return Err(io::Error::other("engine identity unavailable")),
            ProcessState::Live => {}
        }
        let pid = Pid::from_raw(self.identity.pid as i32).expect("validated PID");
        #[cfg(target_os = "linux")]
        let result = match &self.pidfd {
            Some(fd) => rustix::process::pidfd_send_signal(fd, signal),
            None => rustix::process::kill_process(pid, signal),
        };
        #[cfg(target_os = "macos")]
        let result = rustix::process::kill_process(pid, signal);
        match result {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn wait(&self, duration: Duration) -> bool {
        let until = Instant::now() + duration;
        loop {
            if self.identity.state() == ProcessState::Stale {
                return true;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            thread::sleep(left.min(Duration::from_millis(25)));
        }
    }

    pub(super) fn terminate(&self) -> io::Result<()> {
        self.signal(Signal::TERM)
    }

    pub(super) fn force_stop(&self) -> io::Result<()> {
        self.signal(Signal::KILL)
    }

    pub(super) fn wait_for_exit(&self, remaining: Duration) -> io::Result<()> {
        if self.wait(remaining) {
            Ok(())
        } else {
            Err(io::Error::other("the adopted worker did not exit"))
        }
    }

    pub(super) fn stop(&mut self, grace: Duration) -> io::Result<()> {
        self.terminate()?;
        if self.wait(grace) {
            return Ok(());
        }
        self.force_stop()?;
        self.wait_for_exit(Duration::from_secs(5))
    }

    /// As `stop`, for a process that leads its own group: the whole group (it and the processes
    /// it started inline) is asked to stop, and after the grace killed. Processes that started a
    /// session of their own are never in it.
    pub(super) fn stop_group(&mut self, grace: Duration) -> io::Result<()> {
        let leader = Pid::from_raw(self.identity.pid as i32).expect("validated PID");
        let leads = self.identity.state() == ProcessState::Live
            && rustix::process::getpgid(Some(leader)).is_ok_and(|group| group == leader);
        if !leads {
            return self.stop(grace);
        }
        let group = self.identity.pid;
        // A group's ID can't be given to another process while any member lives, so the group is
        // signalled only while its verified leader or another member still runs.
        let signal = |signal: Signal| -> io::Result<()> {
            if self.identity.state() != ProcessState::Live && !group_has_live_members(group)? {
                return Ok(());
            }
            match kill_process_group(leader, signal) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
                // Darwin can refuse a group signal while the group's last process exits: the
                // verified leader, if that's all that's left, is signalled by itself.
                #[cfg(target_os = "macos")]
                Err(rustix::io::Errno::PERM) if !group_has_live_members(group)? => {
                    if self.identity.state() == ProcessState::Live {
                        match rustix::process::kill_process(leader, signal) {
                            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                            Err(error) => return Err(error.into()),
                        }
                    }
                    Ok(())
                }
                Err(error) => Err(error.into()),
            }
        };
        let gone = |until: Instant| -> io::Result<bool> {
            loop {
                if self.identity.state() == ProcessState::Stale && !group_has_live_members(group)? {
                    return Ok(true);
                }
                if Instant::now() >= until {
                    return Ok(false);
                }
                thread::sleep(Duration::from_millis(25));
            }
        };
        signal(Signal::TERM)?;
        if gone(Instant::now() + grace)? {
            return Ok(());
        }
        signal(Signal::KILL)?;
        if gone(Instant::now() + Duration::from_secs(5))? {
            Ok(())
        } else {
            Err(io::Error::other("the adopted process group did not exit"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::start_identity;

    #[test]
    fn a_child_that_exited_before_its_record_was_read_is_known_as_exited() {
        assert_eq!(
            start_identity(41, Ok(Some(("1:000002".into(), false))), || Ok(true)).unwrap(),
            "1:000002"
        );
        assert_eq!(start_identity(41, Ok(None), || Ok(true)).unwrap(), "exited:41");
        let running = start_identity(41, Ok(None), || Ok(false)).unwrap_err();
        assert_eq!(running.to_string(), "child start identity is unavailable");
    }

    #[test]
    fn a_child_the_system_wont_describe_is_started_all_the_same_and_never_called_gone() {
        for hidden in [libc::EPERM, libc::EACCES, libc::ENOENT] {
            let start_identity = start_identity(41, Err(std::io::Error::from_raw_os_error(hidden)), || Ok(false)).unwrap();
            assert_eq!(super::ProcessIdentity { pid: 41, start_identity }.state(), super::ProcessState::Unknown);
        }
        assert!(start_identity(41, Err(std::io::Error::from_raw_os_error(libc::EIO)), || Ok(false)).is_err());
    }

    #[test]
    fn a_linux_record_without_complete_arguments_is_unreadable_not_empty() {
        assert!(super::linux_arguments(b"").is_err());
        assert!(super::linux_arguments(b"kuvo-box\0upda").is_err());
        assert_eq!(super::linux_arguments(b"\0").unwrap(), [""]);
        assert_eq!(
            super::linux_arguments(b"\0update\0a b\0").unwrap(),
            ["", "update", "a b"]
        );
    }

    #[test]
    fn only_one_complete_absolute_kuvo_home_identifies_the_home() {
        let home = std::path::Path::new("/");
        assert!(super::matches_home(b"OTHER=/x\0KUVO_HOME=/\0", home).unwrap());
        for environment in [
            b"OTHER_KUVO_HOME=/\0".as_slice(),
            b"KUVO_HOME=/",
            b"KUVO_HOME=.\0",
            b"KUVO_HOME=/\0KUVO_HOME=/x\0",
        ] {
            assert!(!super::matches_home(environment, home).unwrap());
        }
    }

    #[test]
    fn the_kernels_argument_record_reads_as_its_arguments_with_spaces_kept() {
        let mut record = 2_i32.to_ne_bytes().to_vec();
        record.extend(b"/bin/bash\0\0\0\0\0\0\0sh\0a b\0HOME=/x\0");
        let (args, environment) = super::split_procargs(&record).unwrap();
        assert_eq!(args, ["sh", "a b"]);
        assert_eq!(environment, b"HOME=/x\0");
        assert_eq!(super::split_procargs(&record[..record.len() - 12]), None, "a cut-off record isn't read");
    }
}
/// Linux's process table from `/proc`: each live process of this account.
#[cfg(target_os = "linux")]
pub(super) fn table() -> io::Result<Vec<super::ProcessInfo>> {
    let ticks = {
        // SAFETY: sysconf is a pure query; a non-positive answer means an unknown tick rate.
        let found = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if found > 0 { found as u64 } else { 100 }
    };
    let boot_ms = std::fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("btime "))?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
        .saturating_mul(1000);
    let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|text| text.trim().to_owned())
        .unwrap_or_default();
    let mut rows = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        if crate::process::of_another_account(pid) {
            continue;
        }
        let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(end) = stat.iter().rposition(|byte| *byte == b')') else {
            continue;
        };
        let fields: Vec<&[u8]> = stat[end + 1..]
            .split(|byte| byte.is_ascii_whitespace())
            .filter(|field| !field.is_empty())
            .collect();
        let number = |index: usize| -> Option<u64> {
            std::str::from_utf8(*fields.get(index)?).ok()?.parse().ok()
        };
        let Some(state) = fields.first().copied() else {
            continue;
        };
        if matches!(state, b"Z" | b"X" | b"x") {
            continue;
        }
        let Some(ppid) = number(1).and_then(|value| u32::try_from(value).ok()) else {
            continue;
        };
        let Some(utime) = number(11) else { continue };
        let Some(stime) = number(12) else { continue };
        let Some(start) = number(19) else { continue };
        rows.push(super::ProcessInfo {
            pid,
            ppid,
            cpu_ms: Some((utime + stime).saturating_mul(1000) / ticks),
            started_ms: Some(boot_ms.saturating_add(start.saturating_mul(1000) / ticks)),
            identity: ProcessIdentity {
                pid,
                start_identity: format!("{boot_id}:{start}"),
            },
        });
    }
    Ok(rows)
}

/// macOS's process table of this account: each live process, with its parent, start and CPU.
#[cfg(target_os = "macos")]
pub(super) fn table() -> io::Result<Vec<super::ProcessInfo>> {
    // (Darwin's proc_listpids type for every process ID; libc omits this constant.)
    const PROC_ALL_PIDS: u32 = 1;
    // SAFETY: a null buffer with zero length asks only for the required byte count.
    let needed = unsafe {
        libc::proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0)
    };
    if needed <= 0 {
        return Ok(Vec::new());
    }
    let mut pids = vec![0_i32; needed as usize / std::mem::size_of::<i32>() + 64];
    // SAFETY: pids is writable for its advertised length; the call only fills that buffer.
    let read = unsafe {
        libc::proc_listpids(
            PROC_ALL_PIDS,
            0,
            pids.as_mut_ptr().cast(),
            size_of_val(pids.as_slice()) as i32,
        )
    };
    if read <= 0 {
        return Ok(Vec::new());
    }
    let count = (read as usize / std::mem::size_of::<i32>()).min(pids.len());
    let own = rustix::process::geteuid().as_raw();
    let timebase = mach_timebase();
    let mut rows = Vec::new();
    for &raw in &pids[..count] {
        let pid = raw.max(0) as u32;
        if pid == 0 {
            continue;
        }
        // Get parent, birth and CPU together. A second PID lookup
        // could supply a replacement process's CPU for the old row.
        let (bsd, cpu_ms) = match task_info(raw, timebase) {
            Ok((bsd, cpu)) => (bsd, Some(cpu)),
            Err(_) => {
                let Ok(Some(bsd)) = bsd_info(pid) else { continue };
                (bsd, None)
            }
        };
        if bsd.pbi_status == libc::SZOMB || bsd.pbi_uid != own {
            continue;
        }
        rows.push(super::ProcessInfo {
            pid,
            ppid: bsd.pbi_ppid,
            cpu_ms,
            started_ms: Some(
                u64::from(bsd.pbi_start_tvsec)
                    .saturating_mul(1000)
                    .saturating_add(u64::from(bsd.pbi_start_tvusec) / 1000),
            ),
            identity: ProcessIdentity {
                pid,
                start_identity: format!("{}:{:06}", bsd.pbi_start_tvsec, bsd.pbi_start_tvusec),
            },
        });
    }
    Ok(rows)
}

/// Darwin's task CPU times are in mach absolute-time units; their timebase turns them into ns.
#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn mach_timebase() -> (u64, u64) {
    let mut info = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: the system fills the writable timebase structure.
    let status = unsafe { libc::mach_timebase_info(&mut info) };
    if status == 0 && info.denom != 0 && info.numer != 0 {
        (u64::from(info.numer), u64::from(info.denom))
    } else {
        (1, 1)
    }
}

/// Its processor time so far, from Darwin's task info converted to milliseconds.
#[cfg(target_os = "macos")]
fn task_info(pid: i32, timebase: (u64, u64)) -> io::Result<(libc::proc_bsdinfo, u64)> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskallinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_taskallinfo>() as i32;
    // SAFETY: the buffer has the advertised length and type for PROC_PIDTASKALLINFO.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKALLINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: proc_pidinfo filled the whole structure when it returned its size.
    let info = unsafe { info.assume_init() };
    let ticks = info.ptinfo.pti_total_user.saturating_add(info.ptinfo.pti_total_system);
    let (numer, denom) = timebase;
    Ok((info.pbsd, ticks.saturating_mul(numer).saturating_div(denom) / 1_000_000))
}

pub(super) fn awake_millis() -> io::Result<i64> {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(not(target_os = "macos"))]
    let clock = libc::CLOCK_MONOTONIC;
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes the timespec on success.
    if unsafe { libc::clock_gettime(clock, time.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: clock_gettime succeeded above, so the timespec is initialized.
    let time = unsafe { time.assume_init() };
    Ok((time.tv_sec as i64).saturating_mul(1000) + (time.tv_nsec as i64 / 1_000_000))
}
