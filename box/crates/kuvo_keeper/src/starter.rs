//! The small program the sign-in task and the rescue task run. It knows no network and no signatures: it
//! reads which updater runs (`own::State`), starts it, and goes back to the one before where it crashes.
//! Both tasks, and an updater that hands on to the next one, go through here.

use std::{
    fs,
    io::{self, Write as _},
    path::Path,
    time::Duration,
};

use kuvo_os::process::{ProcessIdentity, ProcessState, Spawn, Stdio};
use kuvo_store::{files, home::Home, locks};

use crate::own::{self, State};

/// How long after a new updater's first crash it's started again.
const AGAIN: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The person signed in, or the sign-in task's minute came round.
    SignIn,
    /// The rescue task's five minutes.
    Rescue,
    /// An updater hands on to the next one, and still runs.
    Next,
}

/// The updater at `home` is looked after for as long as it runs. Its exit code.
pub fn run(home: &Path, why: Why) -> io::Result<i32> {
    let run = home.join("run");
    if why == Why::Rescue && (!run.is_dir() || run.join("stopped").exists() || run.join("uninstall-stop").exists()) || home.join("backup/restoring").exists() {
        return Ok(0);
    }
    #[cfg(windows)]
    kuvo_os::windows::private_home(home, false)?;
    if why == Why::SignIn {
        crate::pause::signs_in(&run)?;
    }
    // A recurring task repairs a crashed updater. A deliberate stop stays stopped.
    if run.join("off").try_exists()? || run.join("paused").try_exists()? {
        return Ok(0);
    }
    fs::create_dir_all(&run)?;
    let log = fs::OpenOptions::new().append(true).create(true).open(run.join("keeper.log"))?;
    let done = look_after(home, why, &log);
    if let Err(error) = &done {
        let _ = writeln!(&log, "Kuvo starter: {error}");
    }
    done
}

fn look_after(home: &Path, why: Why, log: &fs::File) -> io::Result<i32> {
    let own_home = Home::new(home.to_owned())?;
    let lock = home.join("run/.starter.lock");
    // Held by the starter whose updater runs.
    let mut held = locks::try_file_lock(&lock).ok();
    let mut args: &[&str] = match why {
        Why::SignIn => &["keep"],
        Why::Rescue => &["keep", "rescue"],
        Why::Next => &["keep", "handover"],
    };
    if held.is_none() && why != Why::Next {
        let mut state = State::read(home);
        if state.overdue(own::proves(&own_home)) {
            let judged = start(home, &state.program_before(home), &["keep", "judge"], log).and_then(|mut judge| judge.wait());
            let judged = judged.is_ok_and(|status| status.success());
            state = State::read(home);
            // (An updater from before this can't say. It goes back to that one for a while then: the next
            // release reaches this computer, and brings a newer one.)
            if !judged && state.overdue(6 * own::proves(&own_home)) {
                let _ = writeln!(&*log, "Kuvo’s new updater didn’t read the release feed: the one before it goes on.");
                state.go_back(false);
                state.write(home)?;
            }
        }
        if own::makes_way(home) {
            // (The one before takes over from the one that runs. Where it can't just now, the next minute does.)
            args = &["keep", "handover"];
        } else if why == Why::SignIn {
            return Ok(0);
        }
    }
    loop {
        let state = State::read(home);
        let started = start(home, &state.program(home), args, log);
        let ended = started.and_then(|mut updater| {
            // (The one that held it goes as this one's updater takes over.)
            while held.is_none() && !updater.has_exited()? {
                held = locks::try_file_lock(&lock).ok();
                if held.is_none() {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            updater.wait()
        });
        let code = match &ended {
            Ok(status) => status.code().unwrap_or(1),
            Err(error) => {
                let _ = writeln!(&*log, "Kuvo starter: {error}");
                1
            }
        };
        let mut now = State::read(home);
        let same = now.current == state.current;
        let Some(trial) = now.trial.as_mut().filter(|_| code != 0 && code != i32::from(own::NOT_NOW) && same) else { return ended.map(|_| code) };
        trial.crashes += 1;
        let goes_back = trial.crashes >= 2;
        if goes_back {
            let _ = writeln!(&*log, "Kuvo’s new updater doesn’t run here: the one before it does again.");
            now.go_back(true);
        }
        now.write(home)?;
        if !goes_back {
            // (What was in its way for a moment isn't twice: a file that's held.)
            std::thread::sleep(AGAIN);
        }
        // (Where the one before still runs, it's asked to hand over again.)
        let owner: Option<ProcessIdentity> = files::read_state(&home.join("run/keeper-owner")).ok().flatten();
        args = if owner.is_some_and(|owner| owner.state() == ProcessState::Live) { &["keep", "handover"] } else { &["keep"] };
    }
}

fn start(home: &Path, program: &Path, args: &[&str], log: &fs::File) -> io::Result<kuvo_os::process::ChildGroup> {
    let env = std::env::vars_os().filter(|(key, _)| !key.as_encoded_bytes().starts_with(b"=") && !key.eq_ignore_ascii_case("KUVO_HOME")).collect();
    let mut command = Spawn::new(program, env);
    command.env.insert("KUVO_HOME".into(), home.as_os_str().to_owned());
    command.args = args.iter().map(Into::into).collect();
    command.cwd = Some(home.to_owned());
    command.stdout = Stdio::File(log.try_clone()?);
    command.stderr = Stdio::File(log.try_clone()?);
    command.spawn_resident(&format!("kuvo-starter-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()))
}
