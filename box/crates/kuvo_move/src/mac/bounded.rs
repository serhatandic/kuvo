//! The commands a move runs, each with an end of its own: one that never answers ends as a failure,
//! and the move is taken back as after any other. A copy may take as long as it takes while it gets
//! anywhere, and a question macOS asks as long as the person needs.
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

/// What only reads or tells the system something.
const ANSWERS: Duration = Duration::from_secs(30);
/// Everything this account has open, on a Mac with much of it.
const OPEN_FILES: Duration = Duration::from_secs(180);
/// How long a copy may have moved nothing at all.
const STALLED: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(20);
const LOOK: Duration = Duration::from_secs(1);

const NO_ANSWER: &str = "This Mac took too long to answer, so Kuvo stopped and left everything as it was. Restart this Mac, then try again.";
const NO_PROGRESS: &str = "Copying your sessions got nowhere for 10 minutes, so Kuvo stopped and left everything as it was. Restart this Mac, then try again.";

pub(super) fn output(command: &mut Command) -> io::Result<Output> {
    let started = Instant::now();
    run(command, NO_ANSWER, |_| started.elapsed() >= ANSWERS)
}

pub(super) fn open_files(command: &mut Command) -> io::Result<Output> {
    let started = Instant::now();
    run(command, NO_ANSWER, |_| started.elapsed() >= OPEN_FILES)
}

/// Copies an entry with `cp`, for as long as that moves anything.
pub(super) fn clone(from: &Path, to: &Path, allow_copy: bool) -> io::Result<()> {
    kuvo_store::files::clone_mac_entry(from, to, allow_copy, copy)
}

pub(super) fn copy(command: &mut Command) -> io::Result<Output> {
    // (A test's: a copy that stops, and how soon that shows.)
    let (stand_in, limit) = (std::env::var_os("KUVO_TEST_MOVE_COPIER"), std::env::var("KUVO_TEST_MOVE_STALLS_MS").ok());
    let limit = limit.and_then(|ms| ms.parse().ok()).map_or(STALLED, Duration::from_millis);
    let mut stood_in = stand_in.map(|program| {
        let mut other = Command::new(program);
        other.args(command.get_args());
        other
    });
    let mut idle = Idle::new(limit);
    run(stood_in.as_mut().unwrap_or(command), NO_PROGRESS, |pid| idle.over(kuvo_os::process::work_done(pid)))
}

/// How long a number hasn't changed.
struct Idle {
    limit: Duration,
    last: Option<u64>,
    since: Instant,
    looked: Option<Instant>,
}

impl Idle {
    fn new(limit: Duration) -> Self {
        Self { limit, last: None, since: Instant::now(), looked: None }
    }

    fn over(&mut self, now: Option<u64>) -> bool {
        if self.looked.is_some_and(|at| at.elapsed() < LOOK.min(self.limit / 4)) {
            return false;
        }
        self.looked = Some(Instant::now());
        // (What can't be counted any more has ended, or is about to.)
        if now != self.last || now.is_none() {
            (self.last, self.since) = (now, Instant::now());
        }
        self.since.elapsed() >= self.limit
    }
}

fn run(command: &mut Command, why: &str, mut over: impl FnMut(u32) -> bool) -> io::Result<Output> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().map(read);
    let stderr = child.stderr.take().map(read);
    // (Most end at once, and a move runs many of them.)
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if over(child.id()) {
            end(&mut child);
            eprintln!("Ended {:?}, which got nowhere.", command.get_program());
            return Err(io::Error::new(io::ErrorKind::TimedOut, why));
        }
        thread::sleep(pause);
        pause = POLL.min(pause * 2);
    };
    let whole = |reader: Option<thread::JoinHandle<Vec<u8>>>| reader.and_then(|reader| reader.join().ok()).unwrap_or_default();
    Ok(Output { status, stdout: whole(stdout), stderr: whole(stderr) })
}

/// Ends it, without waiting for one the system can't end (it waits on a disk that doesn't answer).
fn end(child: &mut Child) {
    let _ = child.kill();
    let asked = Instant::now();
    while asked.elapsed() < Duration::from_secs(5) && matches!(child.try_wait(), Ok(None)) {
        thread::sleep(POLL);
    }
}

fn read(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut said = Vec::new();
        let _ = pipe.read_to_end(&mut said);
        said
    })
}

/// How long something has worked, not counting while macOS asks the person about it.
pub(super) struct Working<'a> {
    limit: Duration,
    worked: Duration,
    seen: Instant,
    looked: Option<Instant>,
    asks: bool,
    /// Told as macOS starts to ask, and as it's answered.
    asking: &'a mut dyn FnMut(bool),
}

impl<'a> Working<'a> {
    pub(super) fn new(limit: Duration, asking: &'a mut dyn FnMut(bool)) -> Self {
        Self { limit, worked: Duration::ZERO, seen: Instant::now(), looked: None, asks: false, asking }
    }

    /// Whether it has had its time. Asked again and again while it runs.
    pub(super) fn over(&mut self) -> bool {
        self.over_while(macos_asks)
    }

    fn over_while(&mut self, macos_asks: impl FnOnce() -> bool) -> bool {
        let passed = std::mem::replace(&mut self.seen, Instant::now()).elapsed();
        if !self.asks {
            self.worked += passed;
        }
        if self.looked.is_none_or(|at| at.elapsed() >= LOOK) {
            self.looked = Some(Instant::now());
            let asks = macos_asks();
            if asks != self.asks {
                self.asks = asks;
                (self.asking)(asks);
            }
        }
        !self.asks && self.worked >= self.limit
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        if self.asks {
            (self.asking)(false);
        }
    }
}

/// Whether macOS shows its password question now: the program that draws it runs only while it does.
fn macos_asks() -> bool {
    if let Some(file) = std::env::var_os("KUVO_TEST_KEYCHAIN_ASKS") {
        return PathBuf::from(file).exists();
    }
    output(Command::new("/bin/ps").env_clear().args(["-axo", "comm="])).is_ok_and(|list| {
        String::from_utf8_lossy(&list.stdout).lines().any(|program| program.trim_end().ends_with("/SecurityAgent"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_never_answers_is_ended() {
        let started = Instant::now();
        let error = run(Command::new("/bin/sleep").arg("60"), NO_ANSWER, |_| started.elapsed() > Duration::from_millis(100)).unwrap_err();
        assert_eq!((error.kind(), error.to_string().as_str()), (io::ErrorKind::TimedOut, NO_ANSWER));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_copy_goes_on_while_it_moves_anything_and_ends_once_it_doesnt() {
        let limit = Duration::from_millis(600);
        let copies = |script: &str| {
            let (mut idle, started) = (Idle::new(limit), Instant::now());
            let ended = run(Command::new("/bin/sh").args(["-c", script]), NO_PROGRESS, |pid| idle.over(kuvo_os::process::work_done(pid)));
            (ended.map(|output| output.status.success()).map_err(|error| error.kind()), started.elapsed())
        };
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("copied");
        // (Three times as long as it may stand still.)
        let (slow, took) = copies(&format!("n=0; while [ $n -lt 36 ]; do echo more >>'{}'; n=$((n+1)); /bin/sleep 0.05; done", file.display()));
        assert_eq!(slow, Ok(true), "a slow one is waited for");
        assert!(took > limit * 2, "{took:?}");
        assert_eq!(copies("exec /bin/sleep 60").0, Err(io::ErrorKind::TimedOut));
    }

    #[test]
    fn time_macos_waits_for_the_person_doesnt_count() {
        let mut said = Vec::new();
        let mut asking = |asks| said.push(asks);
        let mut working = Working::new(Duration::from_secs(5), &mut asking);
        let minute = |working: &mut Working, asks: bool| {
            working.seen = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
            working.looked = None;
            working.over_while(|| asks)
        };
        working.over_while(|| true);
        assert!(!minute(&mut working, true));
        assert!(!minute(&mut working, true));
        assert!(!minute(&mut working, false), "answered just now");
        assert!(minute(&mut working, false), "it has its own time again");
        drop(working);
        assert_eq!(said, [true, false]);
    }
}
