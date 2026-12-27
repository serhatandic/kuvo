//! Scheduling and the small memory floor for new background work. No idle polling:
//! callers wait only when they have a background start to make.

#[cfg(unix)]
use std::io;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// The nice value of agents and all they start.
#[cfg(unix)]
const LOWERED: i32 = if cfg!(target_os = "macos") { 20 } else { 15 };

/// Whether this process runs at the low priority of an agent, or of something as low.
#[cfg(unix)]
pub fn lowered() -> bool {
    runs_lowered(0)
}

/// The same of another process. (One that's gone doesn't.)
#[cfg(unix)]
pub fn runs_lowered(pid: u32) -> bool {
    // SAFETY: it only reads; 0 is the calling thread.
    unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as _) >= LOWERED }
}

/// Kuvo's own processes run at the ordinary priority also where what started them doesn't: an agent's
/// shell, or Windows' Task Scheduler, whose tasks are below normal. Call it before the first thread starts.
/// Without root, Linux and macOS don't let a process raise itself: there `kuvo-start` has another start it.
pub fn run_at_ordinary_priority() {
    #[cfg(unix)]
    if lowered() {
        // SAFETY: both act on the calling thread alone, the only one so far.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 0);
            // (IOPRIO_WHO_PROCESS, and no class of its own: disk access follows the nice value again.)
            #[cfg(target_os = "linux")]
            libc::syscall(libc::SYS_ioprio_set, 1, 0, 0);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetPriorityClass, IDLE_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS, SetPriorityClass,
        };
        // SAFETY: this process's own pseudo handle.
        unsafe {
            if [BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS].contains(&GetPriorityClass(GetCurrentProcess())) {
                SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
            }
        }
    }
}

#[cfg(unix)]
pub(super) fn lower_child() -> io::Result<()> {
    let target = LOWERED;
    // SAFETY: these calls act on the calling child only. Never attempt to undo
    // a lower priority inherited from its parent (which needs privilege).
    unsafe {
        if libc::getpriority(libc::PRIO_PROCESS, 0) < target
            && libc::setpriority(libc::PRIO_PROCESS, 0, target) != 0
        {
            return Err(io::Error::last_os_error());
        }
        #[cfg(target_os = "linux")]
        {
            // IOPRIO_WHO_PROCESS = 1, IOPRIO_CLASS_IDLE = 3 (class starts at bit 13).
            // Some kernel/filesystem combinations do not allow I/O priority changes.
            let _ = libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
        }
    }
    Ok(())
}

/// Has the calling thread yield to interactive work, for as long as it lives: only for one of its
/// own, never a runtime's. (A Mac lowers whole processes, so nothing changes there.)
pub fn lower_this_thread() {
    #[cfg(target_os = "linux")]
    let _ = lower_child();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: the calling thread's own pseudo handle; it changes that thread alone.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }
}

/// As `lower_this_thread`, on a Mac too: for long work nobody waits for.
pub fn quiet_this_thread() {
    lower_this_thread();
    #[cfg(target_os = "macos")]
    // SAFETY: it changes the calling thread alone.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0)
    };
}

/// How busy this computer's processors were in the last minute: 1.0 is all of them. None where the
/// system doesn't say.
pub fn load() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut averages = [0.0];
        // SAFETY: room for the one average asked for.
        let read = unsafe { libc::getloadavg(averages.as_mut_ptr(), 1) };
        let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
        (read == 1).then(|| averages[0] / cores as f64)
    }
    #[cfg(not(unix))]
    None
}

/// A short background subprocess using Tokio's piped I/O and kill-on-drop.
/// Like the owned process group's background starts, it yields to interactive work.
pub fn background_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = tokio::process::Command::new("/usr/sbin/taskpolicy");
        command.args(["-c", "utility"]).arg(program);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = tokio::process::Command::new(program);
    #[cfg(unix)]
    // SAFETY: only async-signal-safe priority syscalls on the new child.
    unsafe {
        command.pre_exec(lower_child);
    }
    #[cfg(windows)]
    command.creation_flags(0x00004000); // BELOW_NORMAL_PRIORITY_CLASS
    command
}

tokio::task_local! {
    /// Whether a person waits for what this task does: one can start to while it's under way.
    static SOMEONE_WAITS: Arc<AtomicBool>;
}

/// Does `work` as what a person asked for and waits for: what it starts through `background` keeps the
/// ordinary priority, and `wait_for_background_memory` never holds it. It covers this task alone: work it
/// hands to another task or thread takes `background()` along.
pub async fn while_someone_waits<F: Future>(work: F) -> F::Output {
    waited_for(Arc::new(AtomicBool::new(true)), work).await
}

/// The same, once `asked` is set: work Kuvo began by itself, that a person then asks for.
pub async fn waited_for<F: Future>(asked: Arc<AtomicBool>, work: F) -> F::Output {
    SOMEONE_WAITS.scope(asked, work).await
}

fn someone_waits() -> bool {
    SOMEONE_WAITS.try_with(|asked| asked.load(Ordering::Relaxed)).unwrap_or(false)
}

/// The priority of a program started here for Kuvo's own work: low, unless a person waits for it.
pub fn background() -> super::Priority {
    if someone_waits() { super::Priority::Inherit } else { super::Priority::Background }
}

/// Wait before starting another agent or heavy command; never stop existing
/// work. Call before starting the process's own handshake or execution timeout.
/// What a person waits for is never held.
pub async fn wait_for_background_memory() {
    admitted(critical).await;
}

async fn admitted(critical: impl FnMut() -> bool) {
    let mut critical = critical;
    wait_while_critical(|| !someone_waits() && critical()).await;
}

/// A start being held for memory can be withdrawn without waiting for pressure
/// to clear. Once admitted, the usual process owner handles its lifetime.
pub async fn wait_for_background_memory_or_cancel(cancelled: impl Future<Output = ()>) -> bool {
    wait_while_critical_or_cancel(|| !someone_waits() && critical(), cancelled).await
}

async fn wait_while_critical_or_cancel(
    critical: impl FnMut() -> bool,
    cancelled: impl Future<Output = ()>,
) -> bool {
    tokio::select! {
        biased;
        () = cancelled => false,
        () = wait_while_critical(critical) => true,
    }
}

async fn wait_while_critical(mut critical: impl FnMut() -> bool) {
    while critical() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(target_os = "macos")]
fn critical() -> bool {
    let mut pressure = 0_i32;
    let mut size = size_of_val(&pressure);
    // SAFETY: the sysctl writes an integer into a buffer of its exact advertised size.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut pressure as *mut i32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    result == 0 && size == size_of_val(&pressure) && pressure >= 4
}

#[cfg(target_os = "linux")]
fn critical() -> bool {
    // Linux has no system-wide normal/warning/critical enum. MemAvailable is
    // the kernel's estimate after reclaimable caches: leave a small 64 MiB floor.
    std::fs::read_to_string("/proc/meminfo").is_ok_and(|info| {
        info.lines()
            .find_map(|line| {
                line.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .is_some_and(|kb| kb < 64 * 1024)
    })
}

#[cfg(windows)]
fn critical() -> bool {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Memory::{
        CreateMemoryResourceNotification, LowMemoryResourceNotification,
        QueryMemoryResourceNotification,
    };
    // SAFETY: the returned handle is newly owned, or null on error.
    let handle = unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: take sole ownership of the notification handle.
    let _owner = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut low = 0;
    // SAFETY: the handle is alive and low is a writable BOOL.
    (unsafe { QueryMemoryResourceNotification(handle, &mut low) }) != 0 && low != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn background_start_waits_until_critical_pressure_clears() {
        let pressure = Arc::new(AtomicBool::new(true));
        let current = pressure.clone();
        let start = tokio::spawn(async move {
            wait_while_critical(|| current.load(Ordering::SeqCst)).await;
            // A real process, not a fake memory or launch result.
            let mut spawn = super::super::Spawn::new(
                std::env::current_exe().unwrap(),
                crate::platform::Environment::new(),
            );
            spawn.args.push("--list".into());
            spawn.priority = super::super::Priority::Background;
            let mut child = spawn.spawn().unwrap();
            child.wait().unwrap()
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(!start.is_finished(), "started under critical pressure");
        pressure.store(false, Ordering::SeqCst);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), start)
                .await
                .expect("start did not resume after pressure cleared")
                .unwrap()
                .success()
        );
    }

    /// Memory stays critical: Kuvo's own work waits, what a person waits for starts at once.
    #[tokio::test(start_paused = true)]
    async fn what_a_person_waits_for_is_neither_held_for_memory_nor_lowered() {
        let held = tokio::time::timeout(Duration::from_secs(3600), admitted(|| true)).await;
        assert!(held.is_err(), "work nobody waits for started under critical pressure");
        assert_eq!(background(), super::super::Priority::Background);

        let at = tokio::time::Instant::now();
        let asked = while_someone_waits(async {
            admitted(|| true).await;
            background()
        });
        assert_eq!(asked.await, super::super::Priority::Inherit);
        assert_eq!(tokio::time::Instant::now(), at);
        assert_eq!(background(), super::super::Priority::Background, "only while it's waited for");

        // Begun by Kuvo itself, then asked for.
        let asked = Arc::new(AtomicBool::new(false));
        let held = tokio::spawn(waited_for(asked.clone(), admitted(|| true)));
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!held.is_finished());
        asked.store(true, Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), held).await.expect("it goes on once asked for").unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_background_start_does_not_wait_for_memory_or_spawn() {
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let start = tokio::spawn(async move {
            wait_while_critical_or_cancel(|| true, async {
                let _ = cancelled.await;
            })
            .await
        });
        tokio::task::yield_now().await;
        assert!(!start.is_finished());
        let at = tokio::time::Instant::now();
        cancel.send(()).unwrap();
        assert!(
            !tokio::time::timeout(Duration::from_millis(1), start)
                .await
                .expect("start remained blocked by memory after cancellation")
                .unwrap(),
            "a cancelled start was admitted"
        );
        assert_eq!(
            tokio::time::Instant::now(),
            at,
            "cancellation waited for memory"
        );
    }
}
