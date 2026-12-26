//! Threads of their own, outside tokio's blocking pool.
//!
//! The box caps its blocking pool (`runtime`), so blocking work must not hold a pool thread for
//! minutes, and must never wait on something that itself needs a pool thread: with the pool full,
//! both would wait on each other for good. Work like that runs here instead: a long wait (an SSH
//! command, an install, a lock held for minutes, the Keychain), or a wait on the runtime from
//! blocking code (`Handle::block_on`).
//!
//! The thread enters the caller's runtime, as a pool thread does, so `Handle::current()`,
//! `tokio::spawn` and `Handle::block_on` work there.

use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, mpsc},
    thread,
};

use tokio::{runtime::{Handle, RuntimeFlavor}, sync::oneshot};

/// The most threads the box's blocking pool keeps. Tokio's default is 512: bursts of short
/// blocking work (file reads, git, SQLite) grew the pool to hundreds of idle threads that fought
/// over its lock (#5260, #5598). 64 is still generous; never go below about 32. A cap is safe only
/// because nothing on the pool waits on the runtime or for minutes: that work runs here, on threads
/// of its own, so a full pool always drains.
pub const BLOCKING_THREADS: usize = 64;

/// The box's runtime: two async workers and a capped blocking pool.
pub fn runtime() -> io::Result<tokio::runtime::Runtime> {
    runtime_builder().build()
}

/// The same before it's built, for a program that adds to it.
pub fn runtime_builder() -> tokio::runtime::Builder {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.worker_threads(2).max_blocking_threads(BLOCKING_THREADS).enable_all();
    builder
}

/// How many threads this process has now, where the system says (for tests and reports).
pub fn count() -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: proc_taskinfo is a plain C struct of integers, so all-zero is valid.
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: `info` is a properly sized, writable `proc_taskinfo` for this flavor.
        let read = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        (read == size).then_some(info.pti_threadnum as usize)
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("Threads:"))?
            .trim()
            .parse()
            .ok()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Run `work` on a new thread of its own and wait for its result without holding an async worker
/// or a blocking-pool thread. Like `spawn_blocking`, the work carries on if the wait is dropped.
pub async fn own_thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    let (answer, answered) = oneshot::channel();
    let runtime = Handle::try_current().ok();
    thread::Builder::new().name(name.into()).spawn(move || {
        let _entered = runtime.as_ref().map(Handle::enter);
        let _ = answer.send(work());
    })?;
    answered
        .await
        .map_err(|_| io::Error::other(format!("{name} stopped")))
}

/// Run short blocking work where it's called from. On an async worker, that one's other tasks go on
/// meanwhile, on another thread.
pub fn in_place<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// Run `work` off the runtime: in the blocking pool, or where nobody waits for it (`quiet`) on a
/// thread of its own that yields to other work.
pub async fn off_runtime<T: Send + 'static>(quiet: bool, work: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    if !quiet {
        return Ok(tokio::task::spawn_blocking(work).await?);
    }
    own_thread("kuvo-quiet", move || {
        crate::process::quiet_this_thread();
        work()
    })
    .await
}

type Job = Box<dyn FnOnce() + Send>;

/// One thread of its own that runs its jobs in order, for work that is already done one at a time
/// (behind one lock) and may wait long. Started by the first job; it ends when the lane is dropped.
pub struct Lane {
    name: &'static str,
    jobs: Mutex<Jobs>,
}

enum Jobs {
    Idle,
    Running(mpsc::Sender<Job>, thread::JoinHandle<()>),
    Closed,
}

impl Lane {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            jobs: Mutex::new(Jobs::Idle),
        }
    }

    /// Run `work` on the lane's thread, after the jobs before it, and wait for its result without
    /// holding an async worker. A job whose caller stopped waiting before its turn never starts
    /// (once started, it finishes). A job that panics answers an error; the lane carries on.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<T> {
        self.run_job(work, true).await
    }

    /// For writes whose effects are needed even if nobody waits for the result.
    /// Never use this to take a value out of a store on behalf of a caller.
    pub async fn run_to_end<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<T> {
        self.run_job(work, false).await
    }

    async fn run_job<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        cancel_on_drop: bool,
    ) -> io::Result<T> {
        let (answer, answered) = oneshot::channel();
        let runtime = Handle::try_current().ok();
        self.send(Box::new(move || {
            if cancel_on_drop && answer.is_closed() {
                return;
            }
            let _entered = runtime.as_ref().map(Handle::enter);
            let _ = answer.send(work());
        }))?;
        answered
            .await
            .map_err(|_| io::Error::other(format!("{} stopped", self.name)))
    }

    fn send(&self, job: Job) -> io::Result<()> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // (A lane whose thread has gone starts another.)
        let job = match &*jobs {
            Jobs::Running(sender, _) => match sender.send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::SendError(job)) => job,
            },
            Jobs::Idle => job,
            Jobs::Closed => return Err(io::Error::other(format!("{} closed", self.name))),
        };
        let (sender, receiver) = mpsc::channel::<Job>();
        let worker = thread::Builder::new().name(self.name.into()).spawn(move || {
            for job in receiver {
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
        })?;
        sender
            .send(job)
            .map_err(|_| io::Error::other(format!("{} stopped", self.name)))?;
        *jobs = Jobs::Running(sender, worker);
        Ok(())
    }

    /// Stop accepting jobs and wait for the lane to empty. Call once from the
    /// owning thread, after stopping producers, for jobs independent of Tokio.
    pub fn shutdown(&self) {
        let running = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::replace(&mut *jobs, Jobs::Closed)
        };
        if let Jobs::Running(sender, worker) = running {
            drop(sender);
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_done_in_place_holds_up_no_other_task() {
        let done = runtime().unwrap().block_on(async {
            let (told, waits): (Vec<_>, Vec<_>) = (0..4).map(|_| mpsc::channel::<()>()).unzip();
            // More than there are async workers, each waiting for a task that comes after them.
            let waits: Vec<_> = waits.into_iter().map(|wait| tokio::spawn(async move {
                in_place(|| wait.recv_timeout(std::time::Duration::from_secs(20)).is_ok())
            })).collect();
            tokio::spawn(async move { told.iter().for_each(|told| told.send(()).unwrap()) }).await.unwrap();
            let mut done = Vec::new();
            for wait in waits {
                done.push(wait.await.unwrap());
            }
            done
        });
        assert_eq!(done, [true; 4]);
        assert_eq!(in_place(|| 1), 1);
    }

    #[tokio::test]
    async fn a_lane_runs_its_jobs_in_order_and_survives_a_panic() {
        let lane = Lane::new("kuvo-test-lane");
        let first = lane.run(|| thread::current().name().map(str::to_owned));
        assert_eq!(first.await.unwrap().as_deref(), Some("kuvo-test-lane"));
        assert!(lane.run(|| panic!("a job's own bug")).await.is_err());
        // The same lane answers after the panic, and its thread sees the runtime.
        assert_eq!(lane.run(|| Handle::current().block_on(async { 2 })).await.unwrap(), 2);
        // A job whose caller stopped waiting while it queued never starts.
        let lane = std::sync::Arc::new(lane);
        let (started, running) = mpsc::channel::<()>();
        let (open, gate) = mpsc::channel::<()>();
        let busy = tokio::spawn({
            let lane = lane.clone();
            async move {
                lane.run(move || {
                    started.send(()).unwrap();
                    gate.recv().is_ok()
                })
                .await
            }
        });
        tokio::task::spawn_blocking(move || running.recv().unwrap()).await.unwrap();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let marked = ran.clone();
            let given_up = lane.run(move || marked.store(true, std::sync::atomic::Ordering::SeqCst));
            tokio::pin!(given_up);
            // (Polled once, so it is queued behind the busy job, then given up.)
            tokio::select! {
                biased;
                _ = &mut given_up => panic!("it ran while the lane was busy"),
                () = std::future::ready(()) => {}
            }
        }
        open.send(()).unwrap();
        assert!(busy.await.unwrap().unwrap());
        lane.run(|| ()).await.unwrap();
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn shutdown_finishes_accepted_writes_before_the_home_can_be_erased() {
        let lane = Lane::new("kuvo-test-writes");
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("saved");
        let write = path.clone();
        let (release, gate) = mpsc::channel();
        let runtime = runtime().unwrap();
        runtime.block_on(async {
            let job = lane.run_to_end(move || {
                gate.recv().unwrap();
                std::fs::write(write, "done").unwrap();
            });
            tokio::select! {
                biased;
                _ = job => unreachable!(),
                () = std::future::ready(()) => {}
            }
        });
        drop(runtime);
        release.send(()).unwrap();
        lane.shutdown();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "done");
        home.close().unwrap();
        let later = lane.run_to_end(move || std::fs::write(path, "late"));
        assert!(super::runtime().unwrap().block_on(later).is_err());
    }

    #[tokio::test]
    async fn an_own_thread_can_wait_on_the_runtime() {
        let answer = own_thread("kuvo-test-thread", || {
            Handle::current().block_on(async { tokio::task::spawn_blocking(|| 3).await.unwrap() })
        });
        assert_eq!(answer.await.unwrap(), 3);
    }
}
