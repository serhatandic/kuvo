use std::{fs, io, path::Path, time::Duration};

use kuvo_os::{
    platform::Environment,
    process::{AdoptedProcess, ChildGroup, ProcessIdentity, ProcessState, Spawn, Stdio},
};
use kuvo_store::files;
use serde::{Deserialize, Serialize};

use crate::{Release, moved};

#[derive(Deserialize, Serialize)]
struct Record {
    release: String,
    identity: ProcessIdentity,
    job: String,
}

enum Process {
    Child(ChildGroup),
    Adopted(AdoptedProcess),
}

pub(crate) struct Worker {
    pub release: Release,
    process: Process,
}

impl Worker {
    pub fn adopt(home: &Path, record: &Path) -> io::Result<Option<Self>> {
        let Some(bytes) = files::read(record)? else {
            return Ok(None);
        };
        let Record {
            release,
            identity,
            job,
        } = serde_json::from_slice(&bytes)?;
        let release: Release = release.parse()?;
        match identity.state() {
            ProcessState::Stale => return Ok(None),
            ProcessState::Unknown if kuvo_store::locks::cannot_own(record, identity.pid) => {
                return Ok(None);
            }
            ProcessState::Unknown => {
                return Err(io::Error::other("Couldn't verify the recorded resident"));
            }
            ProcessState::Live => {}
        }
        let program = release.executable(home).canonicalize()?;
        let adopted = AdoptedProcess::open_resident(
            &identity,
            |actual| {
                actual.canonicalize().is_ok_and(|actual| actual == program)
                    || moved::program(home, &identity, moved::Role::Resident).as_ref() == Some(&program)
            },
            &job,
        )?;
        Ok(adopted.map(|process| Self {
            release,
            process: Process::Adopted(process),
        }))
    }

    /// The resident that holds this home without a record, as one is whose keeper died while starting
    /// it: the process is there before its record can be. It runs in a session of its own and keeps
    /// the home's lock, so no other can start beside it. It's kept, and recorded, only where this
    /// home's discovery record names that very process, by its number and its start (a number alone
    /// may be another home's box by now), it's the one named in the resident lock, and it serves
    /// this home from its own release. A record without a start, from an earlier release, names no process
    /// for certain: nothing is kept by it. (On Windows a resident ends with its keeper's job.)
    #[cfg(unix)]
    pub fn adopt_unrecorded(home: &Path, record: &Path) -> io::Result<Option<Self>> {
        let run = home.join("run");
        let Some((pid, start)) =
            files::read_process::<kuvo_server::ServeRecord>(&run.join("serve.json"))?
                .and_then(|serve| Some((serve.pid, serve.start_identity?)))
        else {
            return Ok(None);
        };
        let holder = format!("owner-{pid}-");
        let holds = match fs::read_dir(run.join(".client-owner")) {
            Ok(mut entries) => entries.any(|entry| {
                entry.is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with(&holder))
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        if !holds {
            return Ok(None);
        }
        let root = home.canonicalize()?;
        let mut release = None;
        let adopted = AdoptedProcess::open(
            pid,
            Some(&start),
            |program| {
                release = program
                    .canonicalize()
                    .ok()
                    .and_then(|program| release_of(&root, &program))
                    .or_else(|| {
                        let identity = ProcessIdentity { pid, start_identity: start.clone() };
                        let installed = moved::program(&root, &identity, moved::Role::Resident)?;
                        release_of(&root, &installed)
                    });
                release.is_some()
            },
            None,
        )?;
        let (Some(process), Some(release)) = (adopted, release) else {
            return Ok(None);
        };
        let serves = process
            .identity()
            .command_line()?
            .is_some_and(|line| line.args().get(1).is_some_and(|verb| verb == "serve"));
        // Another home can run this same release. Even the PID and start match if its
        // discovery record and lock were copied together.
        if !serves || !process.identity().launched_for(home)? {
            return Ok(None);
        }
        write_record(record, &release, process.identity(), job_name())?;
        Ok(Some(Self {
            release,
            process: Process::Adopted(process),
        }))
    }

    pub fn start(
        home: &Path,
        record: &Path,
        release: Release,
        mut env: Environment,
    ) -> io::Result<Self> {
        release.validate(home)?;
        env.retain(|name, _| {
            // Windows shells may supply per-drive working directories as =C:.
            // The resident has an explicit working directory.
            !name.is_empty()
                && !name.as_encoded_bytes().contains(&b'=')
                && ![
                    "KUVO_HOME",
                    "KUVO_SETTINGS",
                    "BUN_BE_BUN",
                    "BUN_RUNTIME_TRANSPILER_CACHE_PATH",
                ]
                .iter()
                .any(|key| name.to_string_lossy().eq_ignore_ascii_case(key))
        });
        env.insert("KUVO_HOME".into(), home.as_os_str().to_owned());
        let mut launch = Spawn::new(release.executable(home), env);
        launch.args.push("serve".into());
        if cfg!(windows) {
            launch.args.push("--supervised".into());
        }
        let workspace = home.join("workspace");
        launch.cwd = Some(if workspace.is_dir() {
            workspace
        } else {
            home.to_owned()
        });
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join("run/serve.log"))?;
        launch.stdout = Stdio::File(log.try_clone()?);
        launch.stderr = Stdio::File(log);
        let job = job_name();
        let mut child = launch.spawn_resident(&job)?;
        write_record(record, &release, child.identity(), job)?;
        if cfg!(unix) {
            child.leave_running_on_drop();
        }
        Ok(Self {
            release,
            process: Process::Child(child),
        })
    }

    pub fn identity(&self) -> &ProcessIdentity {
        match &self.process {
            Process::Child(child) => child.identity(),
            Process::Adopted(process) => process.identity(),
        }
    }

    /// Reap an exited child. The group/job can still own stragglers after the resident exits.
    /// Keep the exit status when this keeper was its parent.
    pub fn finished(&mut self) -> io::Result<Option<String>> {
        match &mut self.process {
            Process::Child(child) if child.has_exited()? => {
                let status = child.wait()?;
                Ok(Some(format!(
                    "The resident exited ({status}) before answering the health request"
                )))
            }
            Process::Adopted(process) if process.identity().state() == ProcessState::Stale => Ok(
                Some("The resident exited before answering the health request".into()),
            ),
            _ => Ok(None),
        }
    }

    /// Stop the resident: to make way for the next one (`next`: a release switch or a rollback; it
    /// hands its coding agents over) or for good (turned off or paused; they stop with it).
    ///
    /// It is asked first, then after `STOP_GRACE` killed with its process group (on Windows, its
    /// job), however hung it is. Holders and recoverable workers run in sessions of their own and
    /// keep running for the next resident.
    pub async fn stop(mut self, run: &Path, next: bool) -> io::Result<()> {
        let request = run.join("keeper-stop");
        // Asking is best-effort: a full disk or a damaged run folder must not keep a hung
        // resident running. A kept resident still hands its agents over when stopped from outside.
        if next && let Err(error) = announce_next(run, self.identity()) {
            eprintln!("Naming the resident that makes way: {error}");
        }
        // (Read on every system as the resident stops; a Windows one also waits for it.)
        if let Err(error) = files::write_secret(
            &request,
            &serde_json::to_vec(&StopRequest {
                identity: self.identity().clone(),
                // COMPAT(0.8.0 residents): [review 2027-03-11] they read whether another comes after them here.
                // Goes when no supported resident needs the old next-resident handover field.
                next: Some(next),
            })?,
        ) {
            eprintln!("Asking the resident to stop: {error}");
        }
        #[cfg(windows)]
        if let Ok(endpoint) = stop_endpoint(run) {
            // A connection is only a wake-up; the resident still verifies the durable identity.
            let _ = endpoint.connect().await;
        }
        let result = tokio::task::spawn_blocking(move || match &mut self.process {
            Process::Child(child) => child.stop(STOP_GRACE, |_| {}).map(|_| ()),
            Process::Adopted(process) => {
                #[cfg(windows)]
                {
                    let until = std::time::Instant::now() + STOP_GRACE;
                    while process.identity().state() == ProcessState::Live
                        && std::time::Instant::now() < until
                    {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                process.stop_group(STOP_GRACE)
            }
        })
        .await
        .map_err(io::Error::other)?;
        result.and_then(|()| files::remove_file_synced(&request))
    }
}

fn job_name() -> String {
    format!("kuvo-resident-{}", uuid::Uuid::new_v4())
}

fn write_record(
    record: &Path,
    release: &Release,
    identity: &ProcessIdentity,
    job: String,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(&Record {
        release: release.to_string(),
        identity: identity.clone(),
        job,
    })?;
    files::write_secret(record, &bytes)
}

/// The release of the home at `root` whose box `program` is (both with their links resolved).
#[cfg(unix)]
fn release_of(root: &Path, program: &Path) -> Option<Release> {
    let release: Release = program
        .strip_prefix(root)
        .ok()?
        .parent()?
        .to_str()?
        .parse()
        .ok()?;
    (release.executable(root) == program).then_some(release)
}

/// How long a resident has to stop by itself before it's killed. A healthy one stops within a few
/// seconds: it gives open connections 1.5 s and lets go of its holders without waiting on them.
/// Ten seconds leaves a busy disk room for its last writes, while a hung one delays the switch by
/// at most this, well inside the two-minute trial that follows.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(10);

/// What a keeper asks of the resident it stops: the resident it names, and whether another comes
/// after it. (A keeper from before this said only the first, and only on Windows.)
#[derive(Deserialize, Serialize)]
struct StopRequest {
    #[serde(flatten)]
    identity: ProcessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<bool>,
}

/// Where a switch to another release, or a rollback, says which resident makes way for a next one:
/// the one signal that it hands its coding agents over, whichever keeper runs it (Kuvo Helper, the
/// shell keeper or `kuvo-box keep`), written by the step that starts it before it begins to stop.
const NEXT_RESIDENT: &str = "next-resident.json";

/// Say that `resident` makes way for a next one as it stops.
pub(crate) fn announce_next(run: &Path, resident: &ProcessIdentity) -> io::Result<()> {
    files::write_secret(&run.join(NEXT_RESIDENT), &serde_json::to_vec(resident)?)
}

/// Take back what `announce_next` said, for a switch that didn't start after all.
#[cfg(any(unix, test))]
pub(crate) fn withdraw_next(run: &Path) -> io::Result<()> {
    files::remove_file_synced(&run.join(NEXT_RESIDENT))
}

/// Whether a resident comes after this one as it stops, so its coding agents are handed over rather
/// than stopped with it: a switch or a rollback named it as making way, or its keeper keeps it and
/// will start it again (a stop from outside it). Not when it's turned off, paused or stopped, when
/// its keeper stopped it for good, nor when no keeper keeps it.
pub fn next_resident_coming(home: &Path) -> bool {
    let Ok(Some(this)) = ProcessIdentity::read(std::process::id()) else {
        return false;
    };
    let run = home.join("run");
    let read = |name: &str| files::read(&run.join(name)).ok().flatten();
    if read("keeper-stop")
        .and_then(|bytes| serde_json::from_slice::<StopRequest>(&bytes).ok())
        .is_some_and(|request| request.identity == this && request.next == Some(false))
    {
        return false;
    }
    let named = read(NEXT_RESIDENT)
        .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok())
        .is_some_and(|resident| resident == this);
    let kept = read("keeper-resident.json")
        .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
        .is_some_and(|record| record.identity == this);
    (named || kept)
        && ["off", "paused", "stopped"]
            .iter()
            .all(|marker| !run.join(marker).exists())
}

/// Settle what a resident killed mid-stop, or a keeper killed mid-switch, left in `run`. The next
/// resident calls this as it starts, holding the resident lock and the home's epoch:
/// - a stop request or a handover naming a process that's gone is dropped;
/// - an unfinished claim of the resident lock, by a process that's gone, is removed;
/// - store drafts no write has finished for a minute are removed (never published: nothing is
///   lost).
///
/// Journals need nothing more: each keeps only complete lines, and its next append or read drops
/// a last line cut short. Release selection and trials are the keeper's own to finish.
pub fn recover_abandoned(home: &Path) -> io::Result<()> {
    let run = home.join("run");
    for name in ["keeper-stop", NEXT_RESIDENT] {
        let path = run.join(name);
        let named = files::read(&path)?
            .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok());
        if named.is_some_and(|named| named.state() == ProcessState::Stale) {
            files::remove_file_synced(&path)?;
        }
    }
    kuvo_store::locks::sweep_abandoned_claims(&run.join(".client-owner"))?;
    files::sweep_drafts(&run, Duration::from_secs(60))?;
    Ok(())
}

/// Forget a signal naming this resident once it has stopped by it.
pub fn spent_next_resident(home: &Path) {
    let path = home.join("run").join(NEXT_RESIDENT);
    let named = files::read(&path)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok());
    if named.is_some() && named == ProcessIdentity::read(std::process::id()).ok().flatten() {
        let _ = files::remove_file_synced(&path);
    }
}

/// Read a supervising Helper's launch pipe to its end, and say whether the Helper comes back as it
/// goes (`{"returns":true}`, a line of its own): macOS's Quit & Reopen, after a permission is allowed.
pub fn helper_returns(pipe: &mut impl io::BufRead) -> bool {
    #[derive(Deserialize)]
    struct Leaving {
        returns: bool,
    }
    let mut returns = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        match pipe.read_until(b'\n', &mut line) {
            Ok(1..) => {
                if let Ok(leaving) = serde_json::from_slice::<Leaving>(&line) {
                    returns = leaving.returns;
                }
            }
            _ => return returns,
        }
    }
}

/// Wait for a supervising Helper to close its resident's launch pipe.
pub async fn wait_for_helper(
    home: &Path,
    ended: Option<tokio::sync::oneshot::Receiver<bool>>,
    replacing: impl FnOnce() -> bool,
) {
    if let Some(ended) = ended {
        let returns = ended.await.unwrap_or(false);
        // Helper closes this pipe when it replaces itself, when macOS has it quit and opened
        // again (it says so first), and when it quits. Name the resident for the first two only.
        // The off/paused/stopped markers still take precedence in next_resident_coming.
        if returns || replacing() {
            let result = ProcessIdentity::read(std::process::id()).and_then(|identity| {
                identity.map_or(Ok(()), |identity| {
                    announce_next(&home.join("run"), &identity)
                })
            });
            if let Err(error) = result {
                eprintln!("Recording the Helper's resident handover: {error}");
            }
        }
    } else {
        std::future::pending::<()>().await;
    }
}

pub async fn wait_for_stop(home: &Path) {
    let Ok(Some(identity)) = ProcessIdentity::read(std::process::id()) else {
        return std::future::pending().await;
    };
    let run = home.join("run");
    let path = run.join("keeper-stop");
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    files.set_files(vec![path.clone(), run.join("socket.key")]);
    #[cfg(windows)]
    let mut listener = None;
    loop {
        if files::read(&path)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok())
            .as_ref()
            == Some(&identity)
        {
            return;
        }
        #[cfg(windows)]
        {
            if listener.is_none() {
                listener = stop_endpoint(&run)
                    .and_then(|endpoint| endpoint.bind())
                    .ok();
            }
            tokio::select! {
                _ = files.changed() => {},
                _ = async { match &mut listener { Some(listener) => { let _ = listener.accept().await; }, None => std::future::pending().await } } => {},
            }
        }
        #[cfg(not(windows))]
        files.changed().await;
    }
}

#[cfg(windows)]
fn stop_endpoint(run: &Path) -> io::Result<kuvo_os::ipc::Endpoint> {
    let mut key = [0; 32];
    let text = fs::read_to_string(run.join("socket.key"))?;
    hex::decode_to_slice(text.trim(), &mut key).map_err(io::Error::other)?;
    kuvo_os::ipc::Endpoint::new(
        &run.join("keeper-stop.sock"),
        &key,
        kuvo_os::ipc::Channel::Keeper,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_owner_with_an_unverifiable_number_blocks_only_a_possible_resident() {
        let home = tempfile::tempdir().unwrap();
        let record = home.path().join("resident");
        let release = "versions/0.8.0-beta.57-123456789abc/bin".parse().unwrap();
        let adopt = |pid| {
            let identity = ProcessIdentity { pid, start_identity: String::new() };
            assert_eq!(identity.state(), ProcessState::Unknown);
            write_record(&record, &release, &identity, "job".into()).unwrap();
            Worker::adopt(home.path(), &record)
        };
        assert!(adopt(std::process::id()).is_err());
        #[cfg(windows)]
        assert!(adopt(4).is_ok_and(|worker| worker.is_none()));
        #[cfg(unix)]
        if kuvo_os::process::of_another_account(1) {
            assert!(adopt(1).is_ok_and(|worker| worker.is_none()));
        }
    }

    #[tokio::test]
    async fn a_helper_replacing_itself_hands_over_the_resident() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let (helper, ended) = tokio::sync::oneshot::channel();
        assert!(!next_resident_coming(home.path()));
        helper.send(false).unwrap();
        wait_for_helper(home.path(), Some(ended), || true).await;
        let named: ProcessIdentity =
            serde_json::from_slice(&fs::read(run.join(NEXT_RESIDENT)).unwrap()).unwrap();
        assert_eq!(
            Some(named),
            ProcessIdentity::read(std::process::id()).unwrap()
        );
        assert!(next_resident_coming(home.path()));
        spent_next_resident(home.path());
        assert!(!next_resident_coming(home.path()));

        // An ordinary Quit, without a replacement bundle, does not keep agents.
        let (helper, ended) = tokio::sync::oneshot::channel();
        helper.send(false).unwrap();
        wait_for_helper(home.path(), Some(ended), || false).await;
        assert!(!next_resident_coming(home.path()));
        assert!(!run.join(NEXT_RESIDENT).exists());

        // macOS's Quit & Reopen: the same Helper comes back, and says so before it goes.
        for (said, returns) in [("", false), ("{\"returns\":true}\n", true), ("{\"returns\":false}\n", false), ("not json\n", false), ("{\"returns\":true}", true)] {
            assert_eq!(helper_returns(&mut said.as_bytes()), returns, "{said}");
        }
        let (helper, ended) = tokio::sync::oneshot::channel();
        helper.send(true).unwrap();
        wait_for_helper(home.path(), Some(ended), || false).await;
        assert!(next_resident_coming(home.path()));
        spent_next_resident(home.path());

        // Closing the same pipe when Kuvo is turned off is not a handover.
        fs::write(run.join("off"), "").unwrap();
        let (helper, ended) = tokio::sync::oneshot::channel();
        helper.send(true).unwrap();
        wait_for_helper(home.path(), Some(ended), || true).await;
        assert!(!next_resident_coming(home.path()));
        spent_next_resident(home.path());
    }

    #[tokio::test]
    async fn stop_notification_only_answers_the_named_resident() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let identity = ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        let other = ProcessIdentity {
            start_identity: "other".into(),
            ..identity.clone()
        };
        files::write_secret(
            &run.join("keeper-stop"),
            &serde_json::to_vec(&other).unwrap(),
        )
        .unwrap();
        let mut waiting = Box::pin(wait_for_stop(home.path()));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut waiting)
                .await
                .is_err()
        );
        files::write_secret(
            &run.join("keeper-stop"),
            &serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap();
    }

    #[test]
    fn a_new_resident_settles_what_a_killed_one_left_and_nothing_live() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let this = ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        let killed = ProcessIdentity {
            start_identity: "killed".into(),
            ..this.clone()
        };
        // The stop request to a resident killed through it; a handover naming a live one.
        let mut request = serde_json::to_value(&killed).unwrap();
        request["next"] = true.into();
        fs::write(run.join("keeper-stop"), request.to_string()).unwrap();
        announce_next(&run, &this).unwrap();
        // A resident-lock claim its killed claimer never finished, and one under way here.
        let mut gone = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let gone_pid = gone.id();
        gone.wait().unwrap();
        let abandoned = run.join(".client-owner.pending-killed");
        fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join(format!("owner-{gone_pid}-0123456789abcdef")), "").unwrap();
        let under_way = run.join(".client-owner.pending-live");
        fs::create_dir(&under_way).unwrap();
        fs::write(
            under_way.join(format!("owner-{}-0123456789abcdef", std::process::id())),
            "",
        )
        .unwrap();
        // A draft a killed write left two minutes ago, and one being written now.
        let old = run.join(".kuvo-write-killed");
        fs::write(&old, "half").unwrap();
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        fs::write(run.join(".kuvo-write-now"), "being written").unwrap();

        recover_abandoned(home.path()).unwrap();
        assert!(!run.join("keeper-stop").exists());
        assert!(run.join(NEXT_RESIDENT).exists(), "a live resident's handover stays");
        assert!(!abandoned.exists());
        assert!(under_way.exists(), "a live claimer's claim stays");
        assert!(!old.exists());
        assert!(run.join(".kuvo-write-now").exists());
        // Nothing left to settle: a second pass changes nothing.
        recover_abandoned(home.path()).unwrap();
        assert!(under_way.exists());
    }

    #[test]
    fn a_resident_hands_its_agents_over_only_when_another_comes_after_it() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        fs::create_dir_all(&run).unwrap();
        let this = ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        // No keeper keeps it and nothing named it: a stop is for good.
        assert!(!next_resident_coming(home.path()));
        // A switch or a rollback named it as making way, whichever keeper runs it.
        announce_next(&run, &this).unwrap();
        assert!(next_resident_coming(home.path()));
        // Its keeper stopping it for good says so, whatever was said before.
        let mut off = serde_json::to_value(&this).unwrap();
        off["next"] = false.into();
        fs::write(run.join("keeper-stop"), off.to_string()).unwrap();
        assert!(!next_resident_coming(home.path()));
        fs::remove_file(run.join("keeper-stop")).unwrap();
        // Turned off here: no next one, even named.
        fs::write(run.join("off"), "").unwrap();
        assert!(!next_resident_coming(home.path()));
        fs::remove_file(run.join("off")).unwrap();
        // One named for another resident isn't this one's.
        let other = serde_json::json!({ "pid": 1, "startIdentity": "other" });
        fs::write(run.join(NEXT_RESIDENT), other.to_string()).unwrap();
        assert!(!next_resident_coming(home.path()));
        withdraw_next(&run).unwrap();
        // Kept, and stopped from outside its keeper (or by an older keeper's request): it comes back
        // unless it's off or paused.
        let kept = serde_json::json!({ "release": "0.8.0", "identity": this, "job": "job" });
        fs::write(run.join("keeper-resident.json"), kept.to_string()).unwrap();
        let mut older = serde_json::to_value(&this).unwrap();
        older["next"] = true.into();
        fs::write(run.join("keeper-stop"), older.to_string()).unwrap();
        assert!(next_resident_coming(home.path()));
        fs::write(run.join("off"), "").unwrap();
        assert!(!next_resident_coming(home.path()));
    }
}
