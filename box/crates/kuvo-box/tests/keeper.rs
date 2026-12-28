//! Drive the real keeper and resident in scratch installs. A damaged executable
//! stands in for a bad pack. The independent holder stands in for row 4.1.

#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use kuvo_keeper::SELECTOR;
use kuvo_os::process::{ProcessIdentity, ProcessState};
use serde_json::{Value, json};

const INITIAL: &str = "versions/0.8.0-beta.1-123456789abc/bin";
const GOOD: &str = "versions/0.8.0-beta.2-123456789abc/bin";
const BAD: &str = "versions/0.8.0-beta.3-ba9876543210/bin";

fn until<T>(duration: Duration, description: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + duration;
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < until, "{description}");
        thread::sleep(Duration::from_millis(100));
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Computer {
    scratch: tempfile::TempDir,
    home: PathBuf,
    binary: PathBuf,
}

impl Computer {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("state");
        #[cfg(windows)]
        kuvo_os::windows::private_home(&home, true).unwrap();
        Self::initialize(&home);
        fs::create_dir_all(home.join("run")).unwrap();
        fs::create_dir_all(home.join("box")).unwrap();
        fs::create_dir(scratch.path().join("profile")).unwrap();
        let binary = std::env::var_os("KUVO_TEST_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_kuvo-box").into())
            .into();
        Self {
            scratch,
            home,
            binary,
        }
    }

    fn initialize(home: &std::path::Path) {
        // The installer commits an empty home's layout before publishing its first pack.
        kuvo_store::layout::open(&kuvo_store::home::Home::new(home.to_owned()).unwrap()).unwrap();
    }

    fn command(&self) -> Command {
        self.command_for(&self.binary)
    }

    fn command_for(&self, program: &std::path::Path) -> Command {
        let mut command = Command::new(program);
        let profile = self.scratch.path().join("profile");
        command
            .env_clear()
            .env("KUVO_HOME", &self.home)
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("APPDATA", &profile)
            .env("LOCALAPPDATA", &profile)
            .env("TEMP", &profile)
            .env("TMP", &profile)
            .env("TMPDIR", &profile)
            .stdin(Stdio::null());
        #[cfg(windows)]
        command
            .env("SystemRoot", std::env::var_os("SystemRoot").unwrap())
            // The unsigned cross-build can bring its runtime DLLs beside the binary.
            .env("PATH", self.binary.parent().unwrap());
        command
    }

    fn stage(&self, target: &str, version: &str, good: bool) -> PathBuf {
        let bin = self.home.join(target);
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            bin.join("../box.json"),
            json!({"kuvo":"box/1","version":version,"launch":"rust"}).to_string(),
        )
        .unwrap();
        let executable = bin.join(format!("kuvo-box{}", std::env::consts::EXE_SUFFIX));
        if good {
            test_program::copy(&self.binary, &executable).unwrap();
        } else {
            fs::write(&executable, "damaged executable").unwrap();
        }
        executable
    }

    fn control(&self, options: &[&str]) {
        let finished = self.command().arg("keep").args(options).output().unwrap();
        assert!(
            finished.status.success(),
            "{options:?}: {}",
            String::from_utf8_lossy(&finished.stderr)
        );
    }

    fn keeper(&self) -> ChildGuard {
        ChildGuard(self.command().arg("keep").spawn().unwrap())
    }

    /// Run the native keeper in a process with a controllable Tokio clock.
    /// An explicitly supplied binary always runs with its own clock.
    fn keeper_with_clock(&self) -> Command {
        if std::env::var_os("KUVO_TEST_BIN").is_some() {
            let mut command = self.command();
            command.arg("keep");
            return command;
        }
        let mut command = self.command_for(&std::env::current_exe().unwrap());
        command
            .args(["--exact", "a_ready_release_stays_selected_and_a_damaged_release_rolls_code_back", "--nocapture"])
            .stdout(Stdio::null())
            .env("KUVO_TEST_TRIAL_CLOCK", "1")
            .stdin(Stdio::piped());
        command
    }

    /// `program` serves this home as a keeper starts it, with no keeper behind it.
    #[cfg(unix)]
    fn serve(&self, program: &std::path::Path) -> ChildGuard {
        use std::os::unix::process::CommandExt;
        let mut launch = Command::new(program);
        launch.env_clear();
        for (name, value) in self.command().get_envs() {
            if let Some(value) = value {
                launch.env(name, value);
            }
        }
        ChildGuard(
            launch
                .arg("serve")
                .current_dir(&self.home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(File::create(self.home.join("run/serve.log")).unwrap())
                .process_group(0)
                .spawn()
                .unwrap(),
        )
    }

    fn wait_for_keeper(&self, keeper: &ChildGuard) {
        until(
            Duration::from_secs(20),
            "keeper claims this scratch home",
            || {
                let pid = fs::read_to_string(self.home.join("run/box.pid")).ok()?;
                (pid.trim().parse::<u32>().ok()? == keeper.0.id()).then_some(())
            },
        );
    }

    fn ready(&self, after: Option<&ProcessIdentity>) -> ProcessIdentity {
        until(
            kuvo_keeper::fleet::keeper_trial_limit(),
            "resident answers authenticated kuvo/info",
            || {
                let pid = fs::read_to_string(self.home.join("run/link.pid")).ok()?;
                let identity = ProcessIdentity::read(pid.parse().ok()?).ok()??;
                if after == Some(&identity) {
                    return None;
                }
                let reply = self.command().args(["resident-info", &pid]).output().ok()?;
                if !reply.status.success() {
                    return None;
                }
                let body: Value = serde_json::from_slice(&reply.stdout).ok()?;
                assert_eq!(body["serverBuild"], env!("CARGO_PKG_VERSION"));
                assert_eq!(
                    fs::read(self.home.join("run/link.version")).unwrap(),
                    env!("CARGO_PKG_VERSION").as_bytes()
                );
                Some(identity)
            },
        )
    }

    fn wait_exit(keeper: &mut ChildGuard) {
        drop(keeper.0.stdin.take());
        until(
            Duration::from_secs(20),
            "keeper exits after stopping the resident",
            || keeper.0.try_wait().unwrap(),
        );
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        if thread::panicking()
            && let Ok(log) = fs::read_to_string(self.home.join("run/serve.log"))
        {
            eprintln!("scratch resident log:\n{log}");
        }
        // The keeper guard is dropped first on panic. Off re-adopts any
        // surviving resident from this test's records and shuts it down.
        let _ = self.command().args(["keep", "off"]).status();
    }
}

#[test]
fn a_keeper_restart_recovers_the_resident_and_pause_ends_the_start() {
    let computer = Computer::new();
    computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.control(&["select", INITIAL]);
    let mut keeper = computer.keeper();
    computer.wait_for_keeper(&keeper);
    let resident = computer.ready(None);

    let successor = ChildGuard(
        computer
            .command()
            .args(["keep", "handover"])
            .spawn()
            .unwrap(),
    );
    Computer::wait_exit(&mut keeper);
    computer.wait_for_keeper(&successor);
    assert_eq!(
        computer.ready(None),
        resident,
        "planned handover leaves the resident running"
    );
    let mut keeper = successor;
    keeper.0.kill().unwrap();
    Computer::wait_exit(&mut keeper);
    #[cfg(unix)]
    assert_eq!(
        resident.state(),
        ProcessState::Live,
        "keeper exit leaves the Unix resident"
    );
    #[cfg(windows)]
    until(
        Duration::from_secs(10),
        "keeper's job handle closure stops its resident",
        || (resident.state() == ProcessState::Stale).then_some(()),
    );

    let mut keeper = computer.keeper();
    computer.wait_for_keeper(&keeper);
    #[cfg(unix)]
    assert_eq!(
        computer.ready(None),
        resident,
        "the restarted keeper adopts the same resident"
    );
    #[cfg(windows)]
    let resident = computer.ready(Some(&resident));

    #[cfg(unix)]
    {
        let refused = computer.command().args(["keep", "pause"]).output().unwrap();
        assert!(!refused.status.success());
        assert!(!computer.home.join("run/paused").exists());
        fs::write(computer.home.join("box/kind"), "mac\n").unwrap();
    }
    computer.control(&["pause"]);
    Computer::wait_exit(&mut keeper);
    assert_eq!(resident.state(), ProcessState::Stale);
    assert!(computer.home.join("run/paused").is_file());
    let mut resumed = computer.keeper();
    computer.wait_for_keeper(&resumed);
    let again = computer.ready(Some(&resident));
    assert!(!computer.home.join("run/paused").exists());
    fs::write(computer.home.join("run/link.needed"), "").unwrap();
    computer.control(&["off"]);
    Computer::wait_exit(&mut resumed);
    assert_eq!(again.state(), ProcessState::Stale);
    assert!(!computer.home.join("run/link.needed").exists());
    assert!(computer.home.join("run/off").is_file());
}

const HOLD_OR_RESUME: u8 = 0;

/// The same keeper entry point as `kuvo-box keep`. Only its timer advances,
/// on the parent's signal after a real process has exited. Other processes
/// (including every resident, select, off and resident-info) run as usual.
fn keep_on_test_clock() {
    use tokio::io::AsyncReadExt as _;
    let home = kuvo_store::home::Home::new(std::env::var_os("KUVO_HOME").unwrap().into()).unwrap();
    assert!(kuvo_keeper::prepare_command::is_scratch(&home).unwrap());
    let clock = async {
        let mut input = tokio::io::stdin();
        while let Ok(seconds) = input.read_u8().await {
            if seconds == HOLD_OR_RESUME {
                // Hold this single-thread runtime between rounds until the
                // parent has changed the selection and ended the old process.
                fs::write(home.run().join("keeper-held"), "").unwrap();
                let mut resume = [0];
                std::io::stdin().read_exact(&mut resume).unwrap();
                assert_eq!(resume, [HOLD_OR_RESUME]);
                continue;
            }
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds.into())).await;
            tokio::time::resume();
        }
        std::future::pending().await
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(kuvo_keeper::execute(
        &home, std::env::vars_os().collect(), kuvo_keeper::Command::Run, clock,
    )).unwrap();
}

fn advance(keeper: &mut ChildGuard, seconds: u8) {
    use std::io::Write as _;
    if let Some(clock) = &mut keeper.0.stdin {
        clock.write_all(&[seconds]).unwrap();
    }
}

#[test]
fn a_ready_release_stays_selected_and_a_damaged_release_rolls_code_back() {
    if std::env::var_os("KUVO_TEST_TRIAL_CLOCK").is_some() {
        return keep_on_test_clock();
    }
    damaged_release(false);
}

#[test]
fn a_release_is_tried_even_when_the_previous_resident_exits_during_selection() {
    damaged_release(true);
}

fn damaged_release(old_exits: bool) {
    let computer = Computer::new();
    computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.stage(GOOD, "0.8.0-beta.2", true);
    computer.stage(BAD, "0.8.0-beta.3", false);
    // Crash before replacing the selector: the intent matches the current release.
    computer.control(&["select", INITIAL]);
    fs::write(computer.home.join("run/previous"), INITIAL).unwrap();
    let mut keeper = ChildGuard(computer.keeper_with_clock().spawn().unwrap());
    let first = computer.ready(None);
    assert!(!computer.home.join("run/previous").exists());
    let selector = computer.home.join(SELECTOR);
    let mut reader = File::open(&selector).unwrap();
    computer.control(&["select", GOOD]);
    let mut old_contents = String::new();
    reader.read_to_string(&mut old_contents).unwrap();
    assert_eq!(old_contents, INITIAL);
    assert_eq!(fs::read_to_string(&selector).unwrap(), GOOD);
    let second = computer.ready(Some(&first));
    until(Duration::from_secs(10), "healthy trial commits", || {
        (!computer.home.join("run/previous").exists()).then_some(())
    });
    eprintln!("good release confirmed");

    if old_exits {
        if keeper.0.stdin.is_some() {
            advance(&mut keeper, HOLD_OR_RESUME);
            until(Duration::from_secs(10), "keeper holds its next round", || {
                computer.home.join("run/keeper-held").exists().then_some(())
            });
        }
        end(&second);
    }
    computer.control(&["select", BAD]);
    let racing = computer
        .command()
        .args(["keep", "select", INITIAL])
        .output()
        .unwrap();
    assert!(
        !racing.status.success(),
        "a second switch cannot displace a pending trial"
    );
    until(
        Duration::from_secs(25),
        "trial stops the old resident",
        || (second.state() == ProcessState::Stale).then_some(()),
    );
    let notes = computer.home.join("data/notes");
    fs::create_dir_all(notes.parent().unwrap()).unwrap();
    fs::write(&notes, "written during trial\n").unwrap();
    eprintln!("bad release selected, resident stopped and a new write made");
    assert_eq!(fs::read_to_string(&selector).unwrap(), BAD);
    if keeper.0.stdin.is_some() {
        // A stale PID alone doesn't say the keeper has seen the switch. It
        // removes this record after reaping the old resident, before starting
        // the selected release. The clock is read between rounds.
        let record = computer.home.join("run/keeper-resident.json");
        if old_exits {
            assert!(record.exists());
            advance(&mut keeper, HOLD_OR_RESUME);
        }
        until(
            Duration::from_secs(10),
            "keeper reaps the previous resident",
            || (!record.exists()).then_some(()),
        );
        eprintln!("keeper reaped the previous resident, advancing the trial clock");
    }
    advance(&mut keeper, 120);
    until(Duration::from_secs(135), "bad release rolls back", || {
        (fs::read_to_string(&selector).ok()?.as_str() == GOOD).then_some(())
    });
    assert_eq!(computer.ready(Some(&second)).state(), ProcessState::Live);
    assert_eq!(
        fs::read_to_string(&notes).unwrap(),
        "written during trial\n"
    );
    let refusal = fs::read_to_string(computer.home.join("run/update-cannot")).unwrap();
    let parts: Vec<_> = refusal.split_whitespace().collect();
    assert!(parts[0].parse::<u64>().unwrap() > 0);
    assert_eq!(&parts[1..], ["0.8.0-beta.3", "ba9876543210"]);
    let reason = fs::read_to_string(computer.home.join("run/update-cannot-reason")).unwrap();
    assert!(reason.starts_with(&refusal), "{reason}");
    assert!(
        reason.contains("No resident answered within 120 seconds"),
        "{reason}"
    );
    assert!(reason.contains("could not start"), "{reason}");
    // It says so, by the releases' names.
    let status = kuvo_keeper::update_status::read(
        &kuvo_store::home::Home::new(computer.home.clone()).unwrap(),
        &computer.scratch.path().join("profile"),
    )
    .unwrap();
    assert_eq!(status["last"]["result"], "failed", "{status}");
    assert_eq!(status["last"]["from"], "0.8.0-beta.2");
    assert_eq!(status["last"]["to"], "0.8.0-beta.3");

    reader.seek(SeekFrom::Start(0)).unwrap();
    old_contents.clear();
    reader.read_to_string(&mut old_contents).unwrap();
    assert_eq!(old_contents, INITIAL);
    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}

/// A computer the shell keeper keeps running, with these releases, the first one selected.
#[cfg(unix)]
fn shell_computer(releases: &[(&str, &str)]) -> Computer {
    use std::os::unix::fs::{self, PermissionsExt as _};
    let mut computer = Computer::new();
    computer.home = computer.scratch.path().join("profile/.kuvo-code");
    Computer::initialize(&computer.home);
    std::fs::create_dir_all(computer.home.join("run")).unwrap();
    for (target, version) in releases {
        computer.stage(target, version, *target != BAD);
        let bin = computer.home.join(target);
        std::fs::create_dir(bin.join("opencode-plugins")).unwrap();
        test_program::write(
            bin.join("kuvo-start"),
            include_str!("../../../resources/keeper/kuvo-start").replace("@ENGINE@", "2.2.6"),
        )
        .unwrap();
        let launch = bin.join("kuvo-setsid");
        test_program::write(
            &launch,
            include_str!("../../../resources/keeper/kuvo-setsid"),
        )
        .unwrap();
        std::fs::set_permissions(launch, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(bin.join("kuvo-agents.js"), "// old bridge").unwrap();
        std::fs::write(bin.join("kuvo-link.js"), "// old link").unwrap();
    }
    let engine = computer.home.join("engine/2.2.6/opencode");
    std::fs::create_dir_all(engine.parent().unwrap()).unwrap();
    std::fs::write(
        &engine,
        "#!/bin/sh\nprintf called > \"$KUVO_HOME/run/split-worker\"\n",
    )
    .unwrap();
    std::fs::set_permissions(engine, std::fs::Permissions::from_mode(0o700)).unwrap();
    for file in ["link.needed", "serve.needed", "engine.now"] {
        std::fs::write(computer.home.join("run").join(file), "").unwrap();
    }
    fs::symlink(releases[0].0, computer.home.join("bin")).unwrap();
    computer
}

/// `kuvo-start <verb>` as this computer's account runs it, with nothing of the real one's environment.
#[cfg(unix)]
fn shell_command(computer: &Computer, verb: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .env_clear()
        .env("HOME", computer.scratch.path().join("profile"))
        .env("PATH", "/usr/bin:/bin")
        .env("KUVO_TEST_RELAY", "ws://127.0.0.1:9")
        .env("KUVO_TEST_KEEP_ROUND", "1")
        .stdin(Stdio::null())
        .arg(computer.home.join("bin/kuvo-start"))
        .arg(verb);
    command
}

#[cfg(unix)]
struct ShellStop(Command);

#[cfg(unix)]
impl Drop for ShellStop {
    fn drop(&mut self) {
        let _ = self.0.status();
    }
}

#[cfg(target_os = "linux")]
fn nice(pid: u32) -> i64 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.rsplit_once(')').unwrap().1.split_whitespace().nth(16).unwrap().parse().unwrap()
}

/// As an agent's shell starts it: at nice 15 with idle disk access. `may_raise`: as root, which can raise
/// itself again; otherwise as anyone else, also where the test runs as root.
#[cfg(target_os = "linux")]
fn low(mut start: Command, may_raise: bool) -> Command {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: only system calls, on the new child alone. (24 and 23: PR_CAPBSET_DROP, CAP_SYS_NICE.)
    unsafe {
        start.pre_exec(move || {
            if !may_raise {
                libc::prctl(24, 23, 0, 0, 0);
            }
            libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
            if libc::setpriority(libc::PRIO_PROCESS, 0, 15) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        });
    }
    start
}

/// Kuvo's updater, as the resident (`updates`) or cron (`rescue`) starts it.
#[cfg(target_os = "linux")]
fn updater(computer: &Computer, verb: &str) -> Command {
    let mut updater = computer.command();
    updater
        .args(["keep", verb])
        .env("PATH", "/usr/bin:/bin")
        .env("KUVO_TEST_RELAY", "ws://127.0.0.1:9")
        .env("KUVO_TEST_KEEP_ROUND", "1")
        .env("KUVO_TEST_RELEASES", "http://127.0.0.1:9/releases")
        .env("KUVO_TEST_RELEASE_KEY", "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=");
    updater
}

#[cfg(target_os = "linux")]
fn updates_owner(computer: &Computer) -> Option<u64> {
    let owner = fs::read(computer.home.join("run/keeper-updater-owner")).ok()?;
    serde_json::from_slice::<serde_json::Value>(&owner).ok()?["pid"].as_u64()
}

#[cfg(target_os = "linux")]
fn from_an_agent(computer: &Computer, verb: &str, may_raise: bool) {
    let done = low(shell_command(computer, verb), may_raise).output().unwrap();
    assert!(done.status.success(), "{done:?}");
}

/// The keeper and the resident that run now, each at the ordinary priority.
#[cfg(target_os = "linux")]
fn runs_at_ordinary_priority(computer: &Computer) {
    let resident = computer.ready(None);
    let keeper: u32 = fs::read_to_string(computer.home.join("run/box.pid")).unwrap().trim().parse().unwrap();
    let log = fs::read_to_string(computer.home.join("run/keeper.log")).unwrap();
    assert_eq!((nice(keeper), nice(resident.pid)), (0, 0), "{log}");
    for pid in [keeper, resident.pid] {
        // SAFETY: it only reads the disk class of a process of this test's.
        let class = unsafe { libc::syscall(libc::SYS_ioprio_get, 1, pid) } >> 13;
        assert_ne!(class, 3, "idle disk access");
    }
}

/// An agent starts Kuvo without being root, so nothing it starts can raise itself: Kuvo's updater, which
/// runs at the ordinary priority, starts the keeper instead.
#[cfg(target_os = "linux")]
#[test]
fn kuvo_started_by_an_agent_runs_at_the_ordinary_priority() {
    if kuvo_os::process::lowered() {
        eprintln!("skipped: this test runs at an agent's low priority itself, and so would the updater");
        return;
    }
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let run = computer.home.join("run");
    let _off = ShellStop(shell_command(&computer, "off"));
    let _updater = ChildGuard(updater(&computer, "updates").spawn().unwrap());
    until(Duration::from_secs(20), "the updater runs", || run.join("keeper-updater-owner").exists().then_some(()));
    from_an_agent(&computer, "box", false);
    runs_at_ordinary_priority(&computer);
    assert!(!run.join("keeper.asked").exists());

    // A request left behind doesn't replace a keeper that runs.
    let keeper = fs::read_to_string(run.join("box.pid")).unwrap();
    fs::write(run.join("keeper.asked"), std::process::id().to_string()).unwrap();
    until(Duration::from_secs(15), "the updater looks", || (!run.join("keeper.asked").exists()).then_some(()));
    thread::sleep(Duration::from_secs(2));
    assert_eq!(fs::read_to_string(run.join("box.pid")).unwrap(), keeper);

    // The agent stops Kuvo and starts it again, as a switch by hand does. A stop ends the updater too.
    let first = computer.ready(None);
    from_an_agent(&computer, "pause", false);
    assert_eq!(first.state(), ProcessState::Stale);
    until(Duration::from_secs(20), "the updater lets go", || (!run.join("keeper-updater-owner").exists()).then_some(()));
    from_an_agent(&computer, "box", false);
    runs_at_ordinary_priority(&computer);
}

/// On a slow computer the new keeper takes long to come up: the one that asked for it waits, rather than
/// start Kuvo low meanwhile.
#[cfg(target_os = "linux")]
#[test]
fn a_keeper_that_comes_up_late_is_waited_for() {
    use std::os::unix::fs::PermissionsExt as _;
    if kuvo_os::process::lowered() {
        eprintln!("skipped: this test runs at an agent's low priority itself, and so would the updater");
        return;
    }
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let run = computer.home.join("run");
    let _off = ShellStop(shell_command(&computer, "off"));
    let tools = computer.scratch.path().join("tools");
    fs::create_dir(&tools).unwrap();
    // Only the updater sees this rm. Hold its first call to simulate a late keeper registration.
    test_program::write(tools.join("rm"), format!("#!/bin/sh\nmkdir '{}/slow' 2>/dev/null && sleep 18\nexec /bin/rm \"$@\"\n", tools.display())).unwrap();
    fs::set_permissions(tools.join("rm"), fs::Permissions::from_mode(0o700)).unwrap();
    let _updater = ChildGuard(updater(&computer, "updates").env("PATH", format!("{}:/usr/bin:/bin", tools.display())).spawn().unwrap());
    until(Duration::from_secs(20), "the updater runs", || updates_owner(&computer));
    from_an_agent(&computer, "box", false);
    assert!(tools.join("slow").exists());
    runs_at_ordinary_priority(&computer);
    let log = fs::read_to_string(run.join("keeper.log")).unwrap();
    assert_eq!(log.matches("is watching this computer").count(), 1, "{log}");
    until(Duration::from_secs(5), "nothing is left of the request", || (!run.join("keeper.asked").exists() && !run.join("keeper.taken").exists()).then_some(()));
}

/// An updater that an agent's start of Kuvo left at low priority can't help: nobody waits for it, and
/// it leaves the updates to cron's as that comes round.
#[cfg(target_os = "linux")]
#[test]
fn a_low_updater_isnt_waited_for_and_gives_way_to_crons() {
    if kuvo_os::process::lowered() {
        eprintln!("skipped: this test runs at an agent's low priority itself, and so would cron's updater");
        return;
    }
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let run = computer.home.join("run");
    let _off = ShellStop(shell_command(&computer, "off"));
    let first = ChildGuard(low(updater(&computer, "updates"), false).spawn().unwrap());
    until(Duration::from_secs(20), "the updater runs", || updates_owner(&computer));
    assert_eq!(nice(first.0.id()), 15);
    let asked = Instant::now();
    from_an_agent(&computer, "box", false);
    assert!(asked.elapsed() < Duration::from_secs(9), "{:?}", asked.elapsed());
    assert!(fs::read_to_string(run.join("keeper.log")).unwrap().contains("stays at the low priority"));

    let crons = ChildGuard(updater(&computer, "rescue").spawn().unwrap());
    until(Duration::from_secs(20), "cron's has the updates", || (updates_owner(&computer) == Some(crons.0.id().into())).then_some(()));
    until(Duration::from_secs(5), "the mark goes", || (!run.join("updater.gives-way").exists()).then_some(()));

    // Kuvo stopped and started by an agent now runs as it should again.
    from_an_agent(&computer, "pause", false);
    from_an_agent(&computer, "box", false);
    runs_at_ordinary_priority(&computer);
}

/// Where nothing on the computer can start it at the ordinary priority, it starts all the same.
#[cfg(target_os = "linux")]
#[test]
fn kuvo_started_by_an_agent_starts_also_where_nothing_can_raise_it() {
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let _off = ShellStop(shell_command(&computer, "off"));
    from_an_agent(&computer, "box", false);
    assert_eq!(nice(computer.ready(None).pid), 15);
    assert!(fs::read_to_string(computer.home.join("run/keeper.log")).unwrap().contains("stays at the low priority"));
}

/// Kuvo is stopped or turned off while a keeper from an agent's shell still waits for another to start in
/// its place: it stays so.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_holds_while_a_keeper_from_an_agent_still_waits() {
    for verb in ["pause", "off"] {
        let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
        let run = computer.home.join("run");
        let _off = ShellStop(shell_command(&computer, "off"));
        // (An agent's stop before it: the keeper waits for an updater, and none is there.)
        fs::write(run.join("paused.low"), "").unwrap();
        fs::write(run.join("paused"), "").unwrap();
        let log = || fs::read_to_string(run.join("keeper.log")).unwrap_or_default();
        thread::scope(|scope| {
            let starts = scope.spawn(|| low(shell_command(&computer, "box"), false).output().unwrap());
            until(Duration::from_secs(10), "it asks", || run.join("keeper.asked").exists().then_some(()));
            assert!(shell_command(&computer, verb).status().unwrap().success());
            until(Duration::from_secs(25), "it leaves", || log().contains("stopped meanwhile").then_some(()));
            assert!(!starts.join().unwrap().status.success());
        });
        let mark = if verb == "off" { "off" } else { "paused" };
        assert!(run.join(mark).exists() && !run.join("box.pid").exists() && !run.join("keeper.asked").exists());
        assert!(!log().contains("is watching"), "{}", log());
    }
}

/// As root, as on a rented computer, the keeper raises itself. (Run by `sudo` where the tests aren't root.)
#[cfg(target_os = "linux")]
#[test]
fn kuvo_started_by_an_agent_as_root_raises_itself() {
    // SAFETY: it only reads.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("skipped: only root can raise itself");
        return;
    }
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let _off = ShellStop(shell_command(&computer, "off"));
    from_an_agent(&computer, "box", true);
    runs_at_ordinary_priority(&computer);
}

/// Quit Kuvo in the tray on Linux: all of it stops and stays so, the rescue job's rounds too, until
/// Kuvo is opened, which starts it as it was.
#[cfg(target_os = "linux")]
#[test]
fn a_paused_linux_computer_stays_stopped_until_kuvo_is_opened() {
    let computer = shell_computer(&[(INITIAL, "0.8.0-beta.1")]);
    let run = computer.home.join("run");
    let _off = ShellStop(shell_command(&computer, "off"));
    assert!(shell_command(&computer, "box").status().unwrap().success());
    let first = computer.ready(None);
    let kept = computer.home.join("data/notes");
    fs::write(&kept, "from before").unwrap();

    // (As the tray and the stop route ask for it, from inside the process that's stopped.)
    let paused = shell_command(&computer, "pause").output().unwrap();
    assert!(paused.status.success(), "{paused:?}");
    until(Duration::from_secs(20), "the resident stops", || (first.state() == ProcessState::Stale).then_some(()));
    assert!(run.join("paused").exists() && !run.join("box.pid").exists());
    let rescued = computer.command().args(["keep", "rescue"]).output().unwrap();
    assert!(rescued.status.success(), "{rescued:?}");
    thread::sleep(Duration::from_secs(3));
    assert!(run.join("paused").exists() && !run.join("box.pid").exists(), "nothing starts it meanwhile");
    assert_eq!(first.state(), ProcessState::Stale);

    assert!(shell_command(&computer, "box").status().unwrap().success());
    computer.ready(Some(&first));
    assert!(!run.join("paused").exists());
    assert_eq!(fs::read_to_string(kept).unwrap(), "from before");
}

#[cfg(unix)]
#[test]
fn the_shell_keeper_confirms_a_rust_switch_and_rolls_back_without_ending_a_holder() {
    use std::os::unix::{fs::PermissionsExt as _, process::CommandExt};

    let computer = shell_computer(&[
        (INITIAL, "0.8.0-beta.1"),
        (GOOD, "0.8.0-beta.2"),
        (BAD, "0.8.0-beta.3"),
    ]);
    let command = |verb: &str| shell_command(&computer, verb);
    // Hold a keeper round after it reads the old link. The updater can complete
    // the whole switch before that round gets to look at run/previous.
    let run = computer.home.join("run");
    let tools = computer.scratch.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    let tool = |name: &str, script: &str| {
        let path = tools.join(name);
        test_program::write(&path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    tool(
        "readlink",
        r#"#!/bin/sh
PATH=/usr/bin:/bin
readlink "$@" || exit 1
run="$HOME/.kuvo-code/run"
if [ "$1" = "$HOME/.kuvo-code/bin" ] && [ -f "$run/pause-read" ]; then
    touch "$run/link-read"
    while [ -f "$run/pause-read" ]; do sleep 0.1; done
fi
"#,
    );
    // Only advance the trial clock once the damaged resident has failed to start.
    tool(
        "date",
        r#"#!/bin/sh
run="$HOME/.kuvo-code/run"
if [ "$1" != +%s ]; then PATH=/usr/bin:/bin exec date "$@"; fi
if [ -f "$run/elapsed" ]; then
    echo 1120
else
    echo 1000
    if [ ! -x "$HOME/.kuvo-code/bin/kuvo-box" ]; then touch "$run/clock-read"; fi
fi
"#,
    );
    let mut keeper = ChildGuard(
        command("keep")
            .env(
                "PATH",
                std::env::join_paths([tools.as_path(), "/usr/bin".as_ref(), "/bin".as_ref()])
                    .unwrap(),
            )
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let _off = ShellStop(command("off"));
    let first = computer.ready(None);

    // A real, detached stand-in for an agent's holder, with its live turn on stdin.
    let holder_file = computer.home.join("run/holder-reply");
    let holder_script = computer.home.join("run/kuvo-hold-1234.js");
    std::fs::write(&holder_script, "/bin/cat\n").unwrap();
    let mut holder = ChildGuard(
        Command::new("/bin/sh")
            .arg(&holder_script)
            .args(["hold", "deadbeef", "fixture"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(File::create(&holder_file).unwrap())
            .spawn()
            .unwrap(),
    );
    let holders = computer.home.join("run/agents/hold");
    std::fs::create_dir_all(&holders).unwrap();
    std::fs::write(holders.join("deadbeef.json"), format!(
        "{{\"proto\":\"hold/1\",\"holder\":\"fixture\",\"id\":\"deadbeef\",\"kind\":\"codex\",\"pid\":{},\"fixture\":true}}",
        holder.0.id()
    )).unwrap();
    let mut turn = holder.0.stdin.take().unwrap();
    use std::io::Write as _;
    turn.write_all(b"turn before switch\n").unwrap();
    until(Duration::from_secs(5), "holder received the turn", || {
        (std::fs::read_to_string(&holder_file).ok()? == "turn before switch\n").then_some(())
    });

    let switch = |from: &str, to: &str| {
        std::fs::write(run.join("pause-read"), "").unwrap();
        until(
            Duration::from_secs(30),
            "keeper read the old selection",
            || run.join("link-read").exists().then_some(()),
        );
        std::fs::remove_file(run.join("link-read")).unwrap();
        std::fs::write(run.join("previous"), from).unwrap();
        let switched = command("stop")
            .args(["--switch", to, "keep"])
            .output()
            .unwrap();
        assert!(
            switched.status.success(),
            "stop --switch: {} (stdout: {:?}, stderr: {:?})",
            switched.status,
            String::from_utf8_lossy(&switched.stdout),
            String::from_utf8_lossy(&switched.stderr)
        );
        assert_eq!(
            std::fs::read_link(computer.home.join("bin")).unwrap(),
            PathBuf::from(to)
        );
        std::fs::remove_file(run.join("serve.log")).unwrap();
        std::fs::remove_file(run.join("pause-read")).unwrap();
    };
    let log = run.join("update-start.log");
    std::fs::write(&log, "old-entry\n").unwrap();
    switch(INITIAL, GOOD);
    let second = computer.ready(Some(&first));
    until(
        Duration::from_secs(10),
        "shell start guard confirms the Rust generation",
        || (!computer.home.join("run/previous").exists()).then_some(()),
    );
    assert_eq!(
        std::fs::read_link(computer.home.join("bin")).unwrap(),
        PathBuf::from(GOOD)
    );
    assert_eq!(keeper.0.try_wait().unwrap(), None);
    let records = std::fs::read_to_string(log).unwrap();
    assert_eq!(records.lines().next(), Some("old-entry"));
    assert!(records.lines().skip(1).any(|line| line.contains("0.8.0-beta.2")));
    assert!(!computer.home.join("run/split-worker").exists());
    assert!(!computer.home.join("run/agents.pid").exists());

    turn.write_all(b"turn after switch\n").unwrap();
    until(
        Duration::from_secs(5),
        "holder answered after switch",
        || {
            (std::fs::read_to_string(&holder_file).ok()?
                == "turn before switch\nturn after switch\n")
                .then_some(())
        },
    );
    eprintln!("shell keeper confirmed the Rust switch, holder still answering");

    switch(GOOD, BAD);
    until(
        Duration::from_secs(30),
        "damaged resident fails to launch",
        || (std::fs::metadata(run.join("serve.log")).ok()?.len() > 0).then_some(()),
    );
    assert_eq!(
        std::fs::read_to_string(run.join("previous"))
            .as_deref()
            .ok(),
        Some(GOOD),
        "the damaged release must still have a rollback target"
    );
    until(Duration::from_secs(30), "guard starts the trial", || {
        run.join("clock-read").exists().then_some(())
    });
    let notes = computer.home.join("data/notes");
    std::fs::write(&notes, "from the shell trial").unwrap();
    std::fs::write(run.join("elapsed"), "").unwrap();
    until(
        Duration::from_secs(30),
        "shell guard rolls back the damaged Rust release",
        || {
            (std::fs::read_link(computer.home.join("bin")).ok()? == std::path::Path::new(GOOD))
                .then_some(())
        },
    );
    let restored = computer.ready(Some(&second));
    assert_eq!(
        restored
            .executable_path()
            .unwrap()
            .unwrap()
            .canonicalize()
            .unwrap(),
        computer
            .home
            .join(GOOD)
            .join("kuvo-box")
            .canonicalize()
            .unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(run.join("update-cannot")).unwrap(),
        "1120 0.8.0-beta.3 ba9876543210\n"
    );
    assert_eq!(
        std::fs::read_to_string(notes).unwrap(),
        "from the shell trial"
    );
    turn.write_all(b"turn after rollback\n").unwrap();
    drop(turn);
    assert!(holder.0.wait().unwrap().success());
    assert_eq!(
        std::fs::read_to_string(holder_file).unwrap(),
        "turn before switch\nturn after switch\nturn after rollback\n"
    );
    assert!(command("off").status().unwrap().success());
    Computer::wait_exit(&mut keeper);
    assert_eq!(restored.state(), ProcessState::Stale);
}

#[cfg(unix)]
#[test]
fn a_failed_switch_says_why_on_stderr() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let mut computer = Computer::new();
    computer.home = computer.scratch.path().join("profile/.kuvo-code");
    Computer::initialize(&computer.home);
    fs::create_dir_all(computer.home.join("run")).unwrap();
    for target in [INITIAL, GOOD] {
        computer.stage(target, "0.8.0-beta.1", false);
        let launcher = computer.home.join(target).join("kuvo-start");
        test_program::write(
            &launcher,
            include_str!("../../../resources/keeper/kuvo-start").replace("@ENGINE@", "2.2.6"),
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    }
    symlink(INITIAL, computer.home.join("bin")).unwrap();
    fs::write(computer.home.join("run/previous"), INITIAL).unwrap();
    fs::write(computer.home.join("run/off"), "").unwrap();
    // A regular file where select_bin makes its link makes that step fail.
    fs::write(computer.home.join("bin.new"), "").unwrap();
    let finished = Command::new("/bin/sh")
        .env_clear()
        .env("HOME", computer.scratch.path().join("profile"))
        .env("PATH", "/usr/bin:/bin")
        .arg(computer.home.join("bin/kuvo-start"))
        .args(["stop", "--switch", GOOD, "keep"])
        .output()
        .unwrap();
    assert!(!finished.status.success(), "the switch should fail at select_bin");
    let stderr = String::from_utf8_lossy(&finished.stderr);
    assert!(stderr.contains("Kuvo couldn’t switch releases"), "{stderr}");
    assert!(stderr.contains("The new release couldn't be selected."), "{stderr}");
    assert!(!computer.home.join("run/previous").exists());
}

#[cfg(unix)]
#[test]
fn the_rust_keeper_refuses_a_manifest_without_a_native_launch_identity() {
    let computer = Computer::new();
    let home = computer.scratch.path().join("profile/.kuvo-code");
    let run = home.join("run");
    let bin = home.join("bin");
    fs::create_dir_all(&run).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let keeper = bin.join("kuvo-start");
    fs::write(
        &keeper,
        include_str!("../../../resources/keeper/kuvo-start").replace("@ENGINE@", "2.2.6"),
    )
    .unwrap();
    fs::write(
        home.join("box.json"),
        r#"{"kuvo":"box/1","files":{"launch":"rust"}}"#,
    )
    .unwrap();
    let ran = Command::new("/bin/sh")
        .env_clear()
        .env("HOME", computer.scratch.path().join("profile"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .arg(&keeper)
        .arg("keep")
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains("Rust release isn't selected"),
        "{:?}",
        ran.stderr
    );
    assert!(!run.join("box.pid").exists());
}

/// The stand-in for a hung box: the keeper launches this test binary as a release's `kuvo-box
/// serve` (the test filter is `serve`). It never stops when asked, never answers, and keeps a
/// worker in its process group and a holder in a session of its own. Elsewhere it does nothing.
#[cfg(unix)]
#[test]
fn hung_box_stand_in_serve() {
    use std::os::unix::process::CommandExt;
    if std::env::var_os("KUVO_TEST_HUNG_BOX").is_none() {
        return;
    }
    let run = PathBuf::from(std::env::var_os("KUVO_HOME").unwrap()).join("run");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // Taking SIGTERM, and never acting on it.
        let _ignored =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let worker = Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; exec sleep 600"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let holder = Command::new("/bin/sleep")
            .arg("600")
            .process_group(0)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        fs::write(run.join("hung-worker"), worker.id().to_string()).unwrap();
        fs::write(run.join("hung-holder"), holder.id().to_string()).unwrap();
        std::future::pending::<()>().await
    });
}

/// Kill, by exact PID, what a scenario's stand-ins started and left running.
#[cfg(unix)]
struct Leftovers(Vec<ProcessIdentity>);

#[cfg(unix)]
impl Drop for Leftovers {
    fn drop(&mut self) {
        for process in &self.0 {
            if process.state() == ProcessState::Live {
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", &process.pid.to_string()])
                    .status();
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_hung_box_is_killed_with_its_workers_at_the_switch_and_its_holder_lives_on() {
    let computer = Computer::new();
    let hung = computer.home.join(INITIAL);
    fs::create_dir_all(&hung).unwrap();
    fs::write(
        hung.join("../box.json"),
        json!({"kuvo":"box/1","version":"0.8.0-beta.1","launch":"rust"}).to_string(),
    )
    .unwrap();
    test_program::copy(std::env::current_exe().unwrap(), hung.join("kuvo-box")).unwrap();
    computer.stage(GOOD, "0.8.0-beta.2", true);
    computer.control(&["select", INITIAL]);
    let keeper = || {
        ChildGuard(
            computer
                .command()
                .env("KUVO_TEST_HUNG_BOX", "1")
                .arg("keep")
                .spawn()
                .unwrap(),
        )
    };
    let mut first = keeper();
    computer.wait_for_keeper(&first);
    let identity = |name: &str| {
        until(Duration::from_secs(20), name, || {
            let pid = fs::read_to_string(computer.home.join("run").join(name)).ok()?;
            ProcessIdentity::read(pid.trim().parse().ok()?).ok()?
        })
    };
    let worker = identity("hung-worker");
    let holder = identity("hung-holder");
    // (The keeper notes the box it started once that runs: its workers can be there first.)
    let record = until(Duration::from_secs(20), "the keeper's note of its box", || {
        serde_json::from_slice::<Value>(&fs::read(computer.home.join("run/keeper-resident.json")).ok()?).ok()
    });
    let resident: ProcessIdentity = serde_json::from_value(record["identity"].clone()).unwrap();
    let _leftovers = Leftovers(vec![resident.clone(), worker.clone(), holder.clone()]);

    // A keeper restart adopts the hung box, as the rescue job's start would.
    first.0.kill().unwrap();
    Computer::wait_exit(&mut first);
    assert_eq!(resident.state(), ProcessState::Live);
    let second = keeper();
    computer.wait_for_keeper(&second);

    computer.control(&["select", GOOD]);
    let asked = Instant::now();
    until(
        Duration::from_secs(40),
        "the hung box and the worker in its group are killed",
        || {
            (resident.state() == ProcessState::Stale && worker.state() == ProcessState::Stale)
                .then_some(())
        },
    );
    assert!(
        asked.elapsed() >= Duration::from_secs(8),
        "it had its grace first: {:?}",
        asked.elapsed()
    );
    assert_eq!(
        holder.state(),
        ProcessState::Live,
        "a holder in its own session lives on"
    );
    computer.ready(None);
    until(Duration::from_secs(20), "the next release is confirmed", || {
        (!computer.home.join("run/previous").exists()).then_some(())
    });
    assert_eq!(
        fs::read_to_string(computer.home.join(SELECTOR)).unwrap(),
        GOOD
    );
    drop(second);
}

/// Time as the keeper counts it, moved on by half a minute at a time: far faster than it goes by.
#[cfg(unix)]
struct MadeUpTime(PathBuf, i64);

#[cfg(unix)]
impl MadeUpTime {
    fn new(computer: &Computer) -> Self {
        let clock = computer.home.join("run/test-keeper-lease-clock.json");
        fs::write(&clock, format!("{:>12}", 0)).unwrap();
        Self(clock, 0)
    }

    /// (Written where it is: the folder may be one nothing can be written to. Always as long as it was,
    /// so nobody reads half of it.)
    fn half_a_minute(&mut self) {
        use std::io::Write as _;
        self.1 += 30_000;
        let mut clock = fs::OpenOptions::new().write(true).open(&self.0).unwrap();
        clock.write_all(format!("{:>12}", self.1).as_bytes()).unwrap();
        thread::sleep(Duration::from_millis(500));
    }

    fn minutes(&mut self, minutes: u32) {
        (0..minutes * 2).for_each(|_| self.half_a_minute());
    }

    /// How many seconds go by until this process ends, at most so many minutes; more on a busy computer,
    /// where the keeper needs its own time to notice and to stop it (up to a minute as it goes by). How
    /// long it may stay silent to the second is `silence.rs`'s own tests'.
    fn until_it_ends(&mut self, process: &ProcessIdentity, minutes: i64) -> i64 {
        let (from, began) = (self.1, Instant::now());
        while process.state() == ProcessState::Live {
            assert!(self.1 - from < minutes * 60_000 || began.elapsed() < Duration::from_secs(60), "it's still there after {minutes} minutes");
            self.half_a_minute();
        }
        (self.1 - from) / 1000
    }
}

/// The starts of `silent_box_stand_in_serve` in this home.
#[cfg(unix)]
fn stand_ins(computer: &Computer) -> Vec<ProcessIdentity> {
    let starts = fs::read_to_string(computer.home.join("run/stand-in-starts")).unwrap_or_default();
    starts.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[cfg(unix)]
fn nth_stand_in(computer: &Computer, nth: usize) -> ProcessIdentity {
    until(Duration::from_secs(40), "another box is started", || stand_ins(computer).get(nth - 1).cloned())
}

#[cfg(unix)]
fn writable(run: &std::path::Path, writable: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(run, fs::Permissions::from_mode(if writable { 0o700 } else { 0o500 })).unwrap();
}

/// A release whose box is this test binary (`silent_box_stand_in_serve`).
#[cfg(unix)]
fn stage_stand_in(computer: &Computer) -> PathBuf {
    let bin = computer.home.join(INITIAL);
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(computer.home.join("run")).unwrap();
    fs::write(bin.join("../box.json"), json!({"kuvo":"box/1","version":"0.8.0-beta.1","launch":"rust"}).to_string()).unwrap();
    test_program::copy(std::env::current_exe().unwrap(), bin.join("kuvo-box")).unwrap();
    bin.join("kuvo-box")
}

/// The trial must wake on its own even if the selected resident neither exits
/// nor answers a single health request.
#[cfg(unix)]
#[test]
fn a_trial_ends_while_its_resident_is_still_running_and_never_answers() {
    let computer = Computer::new();
    computer.stage(GOOD, "0.8.0-beta.2", true);
    stage_stand_in(&computer);
    computer.control(&["select", GOOD]);
    computer.control(&["select", INITIAL]);
    let run = computer.home.join("run");
    fs::write(run.join("link.version"), env!("CARGO_PKG_VERSION")).unwrap();
    let mut keeper = ChildGuard(
        computer.keeper_with_clock().env("KUVO_TEST_SILENT_BOX", "").spawn().unwrap(),
    );
    let resident = nth_stand_in(&computer, 1);
    assert_eq!(resident.state(), ProcessState::Live);
    assert_eq!(fs::read_to_string(run.join("previous")).unwrap(), GOOD);
    advance(&mut keeper, 120);
    // An external binary uses its own real clock.
    let limit = if keeper.0.stdin.is_some() { 20 } else { 135 };
    until(Duration::from_secs(limit), "the silent trial rolls back", || {
        (fs::read_to_string(computer.home.join(SELECTOR)).ok()? == GOOD).then_some(())
    });
    assert_eq!(resident.state(), ProcessState::Stale);
    assert_eq!(stand_ins(&computer).len(), 1);
    assert!(fs::read_to_string(run.join("update-cannot-reason")).unwrap()
        .contains("No resident answered within 120 seconds"));
    computer.ready(Some(&resident));
    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}

/// A box that answers is left alone, and so is one a debugger stopped. One that hangs is started again
/// once its next can write its files, and where that one hangs too, at most three times.
#[cfg(unix)]
#[test]
fn a_silent_box_is_started_again_three_times_and_only_where_the_next_can_run() {
    let computer = Computer::new();
    stage_stand_in(&computer);
    computer.control(&["select", INITIAL]);
    let run = computer.home.join("run");
    let mode = run.join("stand-in-mode");
    fs::write(&mode, "answers").unwrap();
    let mut time = MadeUpTime::new(&computer);
    let mut keeper = ChildGuard(computer.keeper_with_clock().env("KUVO_TEST_LEASE_CLOCK", "1").env("KUVO_TEST_SILENT_BOX", "").spawn().unwrap());
    computer.wait_for_keeper(&keeper);
    let first = nth_stand_in(&computer, 1);
    let _leftovers = Leftovers(vec![first.clone()]);
    let signal = |name: &str| assert!(Command::new("/bin/kill").args([name, &first.pid.to_string()]).status().unwrap().success());
    time.minutes(6);
    signal("-STOP");
    time.minutes(5);
    signal("-CONT");
    assert_eq!(first.state(), ProcessState::Live);
    // One request is stuck in it, and it answers every other.
    fs::write(&mode, "all but one").unwrap();
    time.minutes(6);
    assert!(run.join("stand-in-stuck").exists());
    assert_eq!(first.state(), ProcessState::Live, "it answers");

    // From here on none of them answers, and none gets past its first step.
    fs::write(&mode, "starts").unwrap();
    writable(&run, false);
    time.minutes(8);
    writable(&run, true);
    assert_eq!(first.state(), ProcessState::Live, "the next one couldn't write its files");
    assert!(!run.join("keeper-restarts.json").exists());
    time.until_it_ends(&first, 4);
    advance(&mut keeper, 15);
    let next = nth_stand_in(&computer, 2);
    // (The one after it hangs before it gets even there.)
    fs::write(&mode, "hangs at once").unwrap();
    let after = time.until_it_ends(&next, 5);
    assert!(after >= 150, "it has longer to start: {after}");
    advance(&mut keeper, 15);
    let next = nth_stand_in(&computer, 3);
    let after = time.until_it_ends(&next, 4);
    assert!(after >= 90, "{after}");
    advance(&mut keeper, 15);
    let last = nth_stand_in(&computer, 4);
    time.minutes(12);
    assert_eq!(last.state(), ProcessState::Live, "it's left as it is");
    assert_eq!(stand_ins(&computer).len(), 4);
    let restarts: Vec<i64> = serde_json::from_slice(&fs::read(run.join("keeper-restarts.json")).unwrap()).unwrap();
    assert_eq!(restarts.len(), 3);
    assert!(!run.join("update-cannot").exists(), "nothing is held against the release");
    assert_eq!(fs::read_to_string(computer.home.join(SELECTOR)).unwrap(), INITIAL);

    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}

/// On a disk with too little room the release that runs isn't ended for another, which waits for its trial
/// until there's room. Where none runs, one is started all the same.
#[test]
fn a_release_changes_only_where_the_next_can_write_its_files_and_one_always_runs() {
    let computer = Computer::new();
    computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.stage(GOOD, "0.8.0-beta.2", true);
    computer.control(&["select", INITIAL]);
    let mut keeper = computer.keeper();
    let first = computer.ready(None);
    let run = computer.home.join("run");
    // (Small files can still be written: only the megabyte the next one needs can't.)
    let room = run.join("keeper-room");
    fs::create_dir(&room).unwrap();
    computer.control(&["select", GOOD]);
    thread::sleep(Duration::from_secs(20));
    assert_eq!(first.state(), ProcessState::Live, "it goes on");
    assert_eq!(computer.ready(None), first);
    assert_eq!(fs::read_to_string(run.join("previous")).unwrap(), INITIAL, "the other isn't confirmed by the one that runs");
    assert!(!run.join("update-cannot").exists(), "and isn't refused");

    end(&first);
    let second = computer.ready(Some(&first));
    until(Duration::from_secs(20), "the next release is confirmed", || (!run.join("previous").exists()).then_some(()));
    end(&second);
    let third = computer.ready(Some(&second));
    assert!(room.is_dir(), "there's still no room");

    // With room again it changes by itself.
    computer.control(&["select", INITIAL]);
    thread::sleep(Duration::from_secs(5));
    assert_eq!(third.state(), ProcessState::Live);
    fs::remove_dir(&room).unwrap();
    assert_ne!(computer.ready(Some(&third)), third);
    until(Duration::from_secs(20), "it's confirmed", || (!run.join("previous").exists()).then_some(()));
    assert_eq!(fs::read_to_string(computer.home.join(SELECTOR)).unwrap(), INITIAL);

    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}

/// Ends this very process at once, as a crash does.
fn end(process: &ProcessIdentity) {
    let pid = process.pid.to_string();
    let ended = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).status()
    } else {
        Command::new("/bin/kill").args(["-KILL", &pid]).status()
    };
    assert!(ended.unwrap().success());
}

/// Macs and Linux computers have the shell keeper: the updater beside it is what notices, and ends the
/// box for its keeper (this test) to start the next.
#[cfg(unix)]
#[test]
fn a_silent_box_the_shell_keeper_runs_is_ended_for_the_next_too() {
    let mut computer = Computer::new();
    computer.home = computer.scratch.path().join("profile/.kuvo-code");
    Computer::initialize(&computer.home);
    let program = stage_stand_in(&computer);
    let run = computer.home.join("run");
    fs::write(run.join("stand-in-mode"), "answers").unwrap();
    let mut time = MadeUpTime::new(&computer);
    let start = || {
        let mut resident = Command::new(&program);
        resident.env_clear().env("KUVO_HOME", &computer.home).env("KUVO_TEST_SILENT_BOX", "").arg("serve").stdin(Stdio::null()).stdout(Stdio::null());
        ChildGuard(resident.spawn().unwrap())
    };
    // (Gone also for this test, which is its parent.)
    let ends = |time: &mut MadeUpTime, resident: &mut ChildGuard, minutes: u32| (0..minutes * 2).any(|_| {
        time.half_a_minute();
        resident.0.try_wait().unwrap().is_some()
    });
    let mut resident = start();
    nth_stand_in(&computer, 1);
    let mut updater = ChildGuard(
        computer
            .command()
            .args(["keep", "updates"])
            .env("KUVO_TEST_RELEASES", "http://127.0.0.1:9/releases")
            .env("KUVO_TEST_RELEASE_KEY", "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=")
            .env("KUVO_TEST_LEASE_CLOCK", "1")
            .spawn()
            .unwrap(),
    );
    until(Duration::from_secs(20), "the updater runs", || run.join("keeper-updater-owner").exists().then_some(()));
    // (It looks every five seconds which box runs.)
    thread::sleep(Duration::from_secs(6));
    assert!(!ends(&mut time, &mut resident, 6), "it answers");

    fs::write(run.join("stand-in-mode"), "starts").unwrap();
    writable(&run, false);
    let ended = ends(&mut time, &mut resident, 8);
    writable(&run, true);
    assert!(!ended, "the next one couldn't write its files");
    for nth in 2..=4 {
        assert!(ends(&mut time, &mut resident, 20), "it's ended");
        assert_eq!(fs::read_to_string(run.join("silent-box-next")).unwrap(), "true", "its agents go on");
        resident = start();
        nth_stand_in(&computer, nth);
        thread::sleep(Duration::from_secs(6));
    }
    assert!(!ends(&mut time, &mut resident, 12), "it was started again often enough");
    assert!(updater.0.try_wait().unwrap().is_none(), "the updater goes on");
}

/// Restart Kuvo leaves a box that brings data over to it, and says so, and one whose next couldn't write
/// its files.
#[cfg(unix)]
#[test]
fn restart_waits_for_data_brought_over_and_for_room() {
    let mut computer = Computer::new();
    computer.home = computer.scratch.path().join("profile/state");
    Computer::initialize(&computer.home);
    let program = stage_stand_in(&computer);
    let run = computer.home.join("run");
    let mut resident = Command::new(program);
    resident.env_clear().env("KUVO_HOME", &computer.home).env("KUVO_TEST_SILENT_BOX", "").arg("serve").stdin(Stdio::null()).stdout(Stdio::null());
    let mut resident = ChildGuard(resident.spawn().unwrap());
    nth_stand_in(&computer, 1);
    let asked = |verb: &str| {
        let asked = computer.command().args([verb, "state"]).output().unwrap();
        (asked.status.success(), serde_json::from_slice::<Value>(&asked.stdout).unwrap())
    };
    let since = |minutes: i64| fs::write(run.join("serve.moving"), format!("{} {}\n", resident.0.id(), kuvo_store::now_ms() - minutes * 60_000)).unwrap();
    since(20);
    assert_eq!(asked("restart"), (true, json!({"result":"nothing","moving":true})));
    since(40);
    writable(&run, false);
    let (went, said) = asked("restart");
    writable(&run, true);
    assert!(!went && said["result"] == "failed" && said["message"].as_str().unwrap().contains("space"), "{said}");
    assert!(resident.0.try_wait().unwrap().is_none());
    fs::remove_file(run.join("serve.json")).unwrap();
}

/// Restart Kuvo, as the app's installer asks it: a box that answers is left alone, one that doesn't is
/// ended at once, and its keeper starts the next.
#[cfg(unix)]
#[test]
fn restart_ends_only_a_box_that_doesnt_answer() {
    let computer = Computer::new();
    computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.control(&["select", INITIAL]);
    let restart = || {
        let ran = computer.command().env("HOME", computer.scratch.path()).args(["restart", "state"]).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        serde_json::from_slice::<Value>(&ran.stdout).unwrap()
    };
    assert_eq!(restart(), json!({"result":"nothing"}), "nothing runs");
    let mut keeper = ChildGuard(computer.command().arg("keep").spawn().unwrap());
    computer.wait_for_keeper(&keeper);
    let resident = computer.ready(None);
    let _leftovers = Leftovers(vec![resident.clone()]);
    assert_eq!(restart(), json!({"result":"nothing"}), "it answers");
    assert_eq!(resident.state(), ProcessState::Live);

    // (Not while its first start still sets up its Work Queue: that's data it brings over.)
    let signal = |name: &str| assert!(Command::new("/bin/kill").args([name, &resident.pid.to_string()]).status().unwrap().success());
    until(Duration::from_secs(20), "it's stopped between two pieces of work", || {
        signal("-STOP");
        let moving = computer.home.join("run/serve.moving").exists();
        if moving {
            signal("-CONT");
        }
        (!moving).then_some(())
    });
    assert_eq!(restart(), json!({"result":"done"}));
    assert_eq!(resident.state(), ProcessState::Stale);
    assert_ne!(computer.ready(Some(&resident)), resident);

    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}

/// The stand-in for a box that takes requests and answers none, and still stops when asked (the test
/// filter is `serve`): it notes whether another comes after it, which is what a box goes by to hand
/// its coding agents over rather than stop them. It answers for as long as `run/stand-in-mode` says
/// `answers`; started where that says `starts`, it stays at its first step. Elsewhere it does nothing.
#[cfg(unix)]
#[test]
fn silent_box_stand_in_serve() {
    use std::io::Write as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let Some(starts) = std::env::var_os("KUVO_TEST_SILENT_BOX") else { return };
    let home = PathBuf::from(std::env::var_os("KUVO_HOME").unwrap());
    let run = home.join("run");
    let mode = {
        let mode = run.join("stand-in-mode");
        move || fs::read_to_string(&mode).unwrap_or_default()
    };
    let _lock = kuvo_store::locks::OwnedLock::acquire(&run.join(".client-owner"), Duration::from_secs(5)).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut asked = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let started = kuvo_store::now_ms();
        let generation = format!("5b0c0a52-6f0b-4c39-9d0e-{started:012x}");
        let record = json!({"formatVersion":1,"pid":std::process::id(),"port":port.local_addr().unwrap().port(),"password":"none","kept":false,"startedAt":started,"generation":generation});
        let generation = serde_json::from_value::<kuvo_server::ServeRecord>(record.clone()).unwrap().generation;
        if mode() == "hangs at once" {
        } else if mode() == "starts" {
            kuvo_keeper::note_startup(&home, generation, "Tidying saved projects");
        } else if starts != "starting" {
            kuvo_keeper::note_serving(&home, generation);
        }
        fs::write(run.join("serve.json"), record.to_string()).unwrap();
        let this = ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        let mut noted = fs::OpenOptions::new().create(true).append(true).open(run.join("stand-in-starts")).unwrap();
        writeln!(noted, "{}", serde_json::to_string(&this).unwrap()).unwrap();
        let stuck = run.join("stand-in-stuck");
        tokio::spawn(async move {
            loop {
                let (mut request, _) = port.accept().await.unwrap();
                let (mode, stuck) = (mode.clone(), stuck.clone());
                tokio::spawn(async move {
                    let _ = request.read(&mut [0; 4096]).await;
                    if mode() == "all but one" && !stuck.exists() {
                        fs::write(&stuck, "").unwrap();
                        std::future::pending::<()>().await;
                    }
                    while !["answers", "all but one"].contains(&mode().as_str()) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    let _ = request.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
                });
            }
        });
        asked.recv().await;
        fs::write(run.join("silent-box-next"), kuvo_keeper::next_resident_coming(&home).to_string()).unwrap();
    });
}

/// A box that answers nothing may still hear that it's to stop. Whoever keeps it, its agents go on:
/// it's told that another comes after it. One that's only starting is left alone.
#[cfg(unix)]
#[test]
fn restart_hands_the_agents_over_and_leaves_a_box_thats_starting() {
    let restart = |keeper: &str, starts: &str, ends: bool| {
        let mut computer = Computer::new();
        // (`restart` names the home by its folder in the account's.)
        computer.home = computer.scratch.path().join("profile/state");
        Computer::initialize(&computer.home);
        let mut resident = Command::new(stage_stand_in(&computer));
        resident.env_clear().env("KUVO_HOME", &computer.home).env("KUVO_TEST_SILENT_BOX", starts).arg("serve").stdin(Stdio::null()).stdout(Stdio::null());
        let mut resident = ChildGuard(resident.spawn().unwrap());
        let run = computer.home.join("run");
        until(Duration::from_secs(20), "the silent box is recorded", || run.join("serve.json").exists().then_some(()));
        if keeper == "native" {
            fs::write(computer.home.join(SELECTOR), INITIAL).unwrap();
            let identity = ProcessIdentity::read(resident.0.id()).unwrap().unwrap();
            fs::write(run.join("keeper-resident.json"), json!({"release":INITIAL,"identity":identity,"job":"none"}).to_string()).unwrap();
        }
        let asked = computer.command().args(["restart", "state"]).output().unwrap();
        assert!(asked.status.success(), "{keeper}: {asked:?}");
        let said: Value = serde_json::from_slice(&asked.stdout).unwrap();
        assert_eq!(said, json!({"result": if ends { "done" } else { "nothing" }}), "{keeper} {starts}");
        if ends {
            until(Duration::from_secs(5), "it stopped", || resident.0.try_wait().unwrap());
            assert_eq!(fs::read_to_string(run.join("silent-box-next")).unwrap(), "true", "{keeper}: its agents go on");
            let again = computer.command().args(["restart", "state"]).output().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&again.stdout).unwrap(), json!({"result":"nothing"}), "{keeper}: its record is all that's left");
        } else {
            assert!(resident.0.try_wait().unwrap().is_none());
        }
        fs::remove_file(run.join("serve.json")).unwrap();
        let _ = fs::remove_file(run.join("keeper-resident.json"));
    };
    // The shell and native installs have separate residents and homes. Keep
    // both real 30-second probes, with neither waiting behind the other.
    thread::scope(|scope| {
        scope.spawn(|| restart("shell", "", true));
        restart("native", "", true);
        restart("shell", "starting", false);
    });
}

#[test]
fn a_box_another_has_replaced_stops_without_another_write() {
    let computer = Computer::new();
    computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.control(&["select", INITIAL]);
    let _keeper = computer.keeper();
    let resident = computer.ready(None);
    let epoch = computer.home.join("run/resident-epoch");
    assert!(!fs::read_to_string(&epoch).unwrap().is_empty());
    // Another resident's claim, as one that started after this one was given up for stopped.
    fs::write(&epoch, "a newer box").unwrap();
    until(Duration::from_secs(10), "the replaced box stops", || {
        (resident.state() == ProcessState::Stale).then_some(())
    });
    assert_eq!(fs::read_to_string(&epoch).unwrap(), "a newer box");
}

/// A rollback (going back to the release before a failed trial) killed after any of its steps,
/// as `rollback` orders them: the next keeper finishes it, the earlier release selected and its
/// trial's markers (`run/previous`, `run/keeper-rollback`) gone.
#[test]
fn a_keeper_finishes_a_rollback_killed_at_any_step() {
    // What each step of `rollback` has written when the keeper dies after it.
    let cuts: [(&str, &[&str]); 5] = [
        ("the decision", &[]),
        ("the refusal", &["update-cannot"]),
        ("the refusal with a reason", &["update-cannot", "reason"]),
        ("the selector", &["update-cannot", "selector"]),
        ("the trial's previous release", &["update-cannot", "selector", "no previous"]),
    ];
    for (cut, written) in cuts {
        let computer = Computer::new();
        computer.stage(INITIAL, "0.8.0-beta.1", true);
        computer.stage(GOOD, "0.8.0-beta.2", true);
        computer.control(&["select", INITIAL]);
        computer.control(&["select", GOOD]);
        let run = computer.home.join("run");
        fs::write(run.join("keeper-rollback"), GOOD).unwrap();
        fs::write(run.join("update-engine-hold.json"), "{}").unwrap();
        let reported = "The resident could not start (PermissionDenied)";
        if written.contains(&"reason") {
            let refusal = "123 0.8.0-beta.2 123456789abc\n";
            fs::write(run.join("update-cannot-reason"), format!("{refusal}{reported}\n")).unwrap();
            fs::write(run.join("update-cannot"), refusal).unwrap();
        } else if written.contains(&"update-cannot") {
            fs::write(run.join("update-cannot"), "0.8.0-beta.2 refused\n").unwrap();
        }
        if written.contains(&"selector") {
            fs::write(computer.home.join(SELECTOR), INITIAL).unwrap();
        }
        if written.contains(&"no previous") {
            fs::remove_file(run.join("update-engine-hold.json")).unwrap();
            fs::remove_file(run.join("previous")).unwrap();
        }
        let mut keeper = computer.keeper();
        computer.ready(None);
        assert_eq!(
            fs::read_to_string(computer.home.join(SELECTOR)).unwrap(),
            INITIAL,
            "killed after {cut}"
        );
        for file in ["keeper-rollback", "previous", "update-engine-hold.json"] {
            assert!(!run.join(file).exists(), "killed after {cut}: {file}");
        }
        if written.contains(&"reason") {
            let refusal = fs::read_to_string(run.join("update-cannot")).unwrap();
            let reason = fs::read_to_string(run.join("update-cannot-reason")).unwrap();
            assert_eq!(reason, format!("{refusal}{reported}\n"));
        }
        computer.control(&["off"]);
        Computer::wait_exit(&mut keeper);
    }
}

/// The keeper died during a release's trial, its resident left running. Normally that resident is
/// recorded (`run/keeper-resident.json`); where the keeper died while starting it, it runs before its
/// record is there. Either way the next keeper keeps that very resident and finishes the trial,
/// rather than starting others beside it, which the home's lock turns away, until the trial runs out.
/// The disk is as the dead keeper leaves it and the resident is started as a keeper starts it, so no
/// part of this depends on when a process is killed. (On Windows a resident ends with its keeper.)
#[cfg(unix)]
#[test]
fn a_keeper_restarted_during_a_trial_keeps_the_resident_it_finds_and_confirms_the_release() {
    for recorded in [true, false] {
        let case = if recorded {
            "recorded"
        } else {
            "killed before its record"
        };
        let computer = Computer::new();
        computer.stage(INITIAL, "0.8.0-beta.1", true);
        computer.stage(GOOD, "0.8.0-beta.2", true);
        computer.control(&["select", INITIAL]);
        computer.control(&["select", GOOD]);
        let run = computer.home.join("run");
        assert_eq!(fs::read_to_string(run.join("previous")).unwrap(), INITIAL);
        let left = computer.serve(&computer.home.join(GOOD).join("kuvo-box"));
        let resident = computer.ready(None);
        assert_eq!(resident.pid, left.0.id());
        let published: Value =
            serde_json::from_slice(&fs::read(run.join("serve.json")).unwrap()).unwrap();
        assert_eq!(
            published["startIdentity"], resident.start_identity,
            "{case}"
        );
        let record = run.join("keeper-resident.json");
        if recorded {
            let row = json!({"release": GOOD, "identity": resident, "job": "kuvo-resident-left"});
            fs::write(&record, row.to_string()).unwrap();
        }
        assert!(
            run.join("previous").exists(),
            "{case}: no keeper has ended the trial yet"
        );

        let mut keeper = computer.keeper();
        computer.wait_for_keeper(&keeper);
        until(
            Duration::from_secs(30),
            &format!("{case}: the trial is confirmed"),
            || (!run.join("previous").exists()).then_some(()),
        );
        assert_eq!(
            fs::read_to_string(computer.home.join(SELECTOR)).unwrap(),
            GOOD,
            "{case}"
        );
        assert!(
            !run.join("update-cannot").exists(),
            "{case}: nothing is refused"
        );
        let status: Value =
            serde_json::from_slice(&fs::read(run.join("update.json")).unwrap()).unwrap();
        assert_eq!(status["last"]["result"], "updated", "{case}: {status}");
        assert_eq!(status["last"]["from"], "0.8.0-beta.1", "{case}");
        assert_eq!(status["last"]["to"], "0.8.0-beta.2", "{case}");
        assert_eq!(
            computer.ready(None),
            resident,
            "{case}: the same resident goes on"
        );
        let kept: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        assert_eq!(kept["release"], GOOD, "{case}");
        assert_eq!(kept["identity"], json!(resident), "{case}");

        // It's the keeper's own from now on: turned off, it stops with it.
        computer.control(&["off"]);
        Computer::wait_exit(&mut keeper);
        assert_eq!(resident.state(), ProcessState::Stale, "{case}");
    }
}

/// After a power cut a home's discovery record and its lock can name a number that another home's
/// resident has by now, even one that runs this home's own program. A copy of the other home's
/// discovery and lock even has the right start. Neither may cause this keeper to take it over.
#[cfg(unix)]
#[test]
fn a_keeper_never_takes_another_homes_resident_for_its_own() {
    enum Start {
        Copied,
        Earlier,
        Missing,
    }
    for (case, start, trial) in [
        ("copied discovery and lock", Start::Copied, true),
        ("another start, in a trial", Start::Earlier, true),
        ("another start, with no trial", Start::Earlier, false),
        ("no start, in a trial", Start::Missing, true),
    ] {
        let computer = Computer::new();
        computer.stage(INITIAL, "0.8.0-beta.1", true);
        computer.stage(GOOD, "0.8.0-beta.2", true);
        computer.control(&["select", INITIAL]);
        if trial {
            computer.control(&["select", GOOD]);
        }
        let selected = if trial { GOOD } else { INITIAL };
        let run = computer.home.join("run");

        let other = Computer::new();
        let serving = other.serve(&computer.home.join(selected).join("kuvo-box"));
        let foreign = other.ready(None);
        assert_eq!(foreign.pid, serving.0.id(), "{case}");

        let mut stale: Value =
            serde_json::from_slice(&fs::read(other.home.join("run/serve.json")).unwrap()).unwrap();
        let fields = stale.as_object_mut().unwrap();
        match start {
            Start::Copied => {}
            Start::Earlier => {
                let earlier = format!("{}0", foreign.start_identity);
                fields.insert("startIdentity".into(), earlier.into());
            }
            Start::Missing => {
                fields.remove("startIdentity");
            }
        }
        fs::write(run.join("serve.json"), stale.to_string()).unwrap();
        let lock = run.join(".client-owner");
        fs::create_dir(&lock).unwrap();
        let marker = fs::read_dir(other.home.join("run/.client-owner"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        fs::copy(marker.path(), lock.join(marker.file_name())).unwrap();

        let mut keeper = ChildGuard(computer.keeper_with_clock().spawn().unwrap());
        computer.wait_for_keeper(&keeper);
        let never_kept = || {
            if let Ok(kept) = fs::read(run.join("keeper-resident.json")) {
                let kept: Value = serde_json::from_slice(&kept).unwrap();
                assert_ne!(
                    kept["identity"],
                    json!(foreign),
                    "{case}: another home's was kept"
                );
            }
        };
        // (The lock goes by the number alone, so it turns this home's own away while that one runs:
        // the sign that the keeper has looked, kept nothing and started its own.)
        until(
            Duration::from_secs(30),
            &format!("{case}: the keeper starts its own resident"),
            || {
                never_kept();
                fs::read_to_string(run.join("serve.log"))
                    .ok()?
                    .contains("The resident box already runs")
                    .then_some(())
            },
        );
        never_kept();
        assert_eq!(
            other.ready(None),
            foreign,
            "{case}: the other home's goes on"
        );
        assert_eq!(run.join("previous").exists(), trial, "{case}");
        assert!(
            !run.join("update-cannot").exists(),
            "{case}: nothing is refused"
        );

        drop(serving);
        // The keeper's pause after being turned away counts against the same trial.
        advance(&mut keeper, 15);
        let own = computer.ready(None);
        assert_ne!(own, foreign, "{case}");
        until(
            Duration::from_secs(30),
            &format!("{case}: no trial is left"),
            || (!run.join("previous").exists()).then_some(()),
        );
        assert_eq!(
            fs::read_to_string(computer.home.join(SELECTOR)).unwrap(),
            selected,
            "{case}"
        );
        assert!(
            !run.join("update-cannot").exists(),
            "{case}: nothing is refused"
        );
    }
}

/// What a power cut leaves of the discovery record never keeps a home from starting.
#[cfg(unix)]
#[test]
fn a_damaged_or_old_discovery_record_never_prevents_a_start() {
    let gone = {
        let process = ChildGuard(
            Command::new("/bin/cat")
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        ProcessIdentity::read(process.0.id()).unwrap().unwrap()
    };
    let whole = json!({
        "formatVersion": 1,
        "pid": gone.pid,
        "port": 9,
        "password": "of a resident that's gone",
        "kept": false,
        "startedAt": 1,
        "generation": "00000000-0000-4000-8000-000000000000",
        "startIdentity": gone.start_identity,
    });
    let mut mistyped = whole.clone();
    mistyped["startIdentity"] = json!(1);
    let whole = whole.to_string();
    for (case, record) in [
        ("cut off", whole[..whole.len() / 2].to_owned()),
        ("empty", String::new()),
        ("mistyped", mistyped.to_string()),
        ("of a process that's gone", whole.clone()),
    ] {
        let computer = Computer::new();
        computer.stage(INITIAL, "0.8.0-beta.1", true);
        computer.control(&["select", INITIAL]);
        let run = computer.home.join("run");
        fs::write(run.join("serve.json"), record).unwrap();
        fs::write(run.join("link.pid"), "").unwrap();
        let lock = run.join(".client-owner");
        fs::create_dir(&lock).unwrap();
        fs::write(
            lock.join(format!("owner-{}-0123456789abcdef", gone.pid)),
            "",
        )
        .unwrap();

        let keeper = computer.keeper();
        computer.wait_for_keeper(&keeper);
        let resident = computer.ready(None);
        let published: Value =
            serde_json::from_slice(&fs::read(run.join("serve.json")).unwrap()).unwrap();
        assert_eq!(published["pid"], resident.pid, "{case}");
        assert_eq!(
            published["startIdentity"], resident.start_identity,
            "{case}"
        );
        let kept: Value =
            serde_json::from_slice(&fs::read(run.join("keeper-resident.json")).unwrap()).unwrap();
        assert_eq!(kept["identity"], json!(resident), "{case}");
    }
}

#[test]
fn a_future_layout_never_opens_a_resident_or_changes_the_layout_marker() {
    let mut computer = Computer::new();
    // Let the installed binary select itself. Its first launch can spend the
    // whole ten seconds loading the fresh copy before it even sees the marker.
    computer.binary = computer.stage(INITIAL, "0.8.0-beta.1", true);
    computer.control(&["select", INITIAL]);
    let marker = computer.home.join("folder-version.json");
    let future = b"{\"version\":2147483647}\n";
    fs::write(&marker, future).unwrap();
    let mut keeper = computer.keeper();
    computer.wait_for_keeper(&keeper);
    until(
        Duration::from_secs(10),
        "resident reports a future layout",
        || {
            let log = fs::read_to_string(computer.home.join("run/serve.log")).ok()?;
            log.contains("2147483647").then_some(())
        },
    );
    assert!(!computer.home.join("run/link.pid").exists());
    assert!(!computer.home.join("run/serve.json").exists());
    assert_eq!(fs::read(marker).unwrap(), future);
    computer.control(&["off"]);
    Computer::wait_exit(&mut keeper);
}
