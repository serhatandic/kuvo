//! The installed version, the last check, and any refusal left by the keeper.

use std::{fs, io, path::Path, time::Duration};

use kuvo_store::{
    files,
    format::{Fields, ObjectFormat},
    home::Home,
};
use kuvo_telemetry::{catalog::UpdateCode, values::Word as _};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Release, SELECTOR, fleet, prepare_command::version_order};

const BLOCKED: &str = "Kuvo updates automatically only in its usual folder on this computer.";
const STATE: ObjectFormat = ObjectFormat::additive("Box update state");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Checking,
    Downloading,
    DownloadingEngine,
    CheckingIt,
    Installing,
}

impl Step {
    pub fn words(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Downloading => "downloading",
            Self::DownloadingEngine => "downloading the engine",
            Self::CheckingIt => "checking it",
            Self::Installing => "installing",
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "result", rename_all = "lowercase")]
pub enum Outcome {
    Current {
        version: String,
    },
    Waiting {
        version: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Failed {
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        message: String,
    },
    Blocked {
        message: String,
    },
    Updated {
        from: String,
        to: String,
    },
}

#[derive(Serialize)]
struct LastUpdate {
    at: i64,
    #[serde(flatten)]
    outcome: Outcome,
}

/// When this computer last looked for a release (Unix milliseconds), by itself or asked to, whatever
/// it found.
pub fn checked(home: &Home) -> Option<i64> {
    let fields = STATE.read(&home.run().join("update.json")).ok()??.fields;
    let by_itself = fields.get("round").and_then(Value::as_str).and_then(|at| at.parse().ok());
    let found = fields.get("checked").and_then(Value::as_i64);
    let came_out = fields.get("last").and_then(|last| last["at"].as_i64());
    by_itself.max(found).max(came_out)
}

/// What came of this computer's last look for a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// It hasn't looked yet.
    Never,
    NothingNewer,
    /// A release newer than the one it runs.
    Newer,
    Failed,
    /// A release it can't take, and why.
    Blocked(String),
}

/// What came of the last look, and when it was (Unix milliseconds). A release that was found and
/// then failed here is told by its own failure (`fleet-cannot.json`, `update-cannot`), not by this.
pub fn last_look(home: &Home) -> io::Result<(Found, Option<i64>)> {
    let fields = STATE
        .read(&home.run().join("update.json"))
        .map_err(io::Error::other)?
        .map_or_else(Default::default, |state| state.fields);
    let last = fields.get("last").unwrap_or(&Value::Null);
    let word = |name: &str| last[name].as_str();
    // (A switch and a rollback are written there too: they name the release they went to, and
    // aren't looks.)
    let of_a_look = word("to").is_none();
    let at = fields
        .get("round")
        .and_then(Value::as_str)
        .and_then(|at| at.parse().ok())
        .max(fields.get("checked").and_then(Value::as_i64))
        .max(last["at"].as_i64().filter(|_| of_a_look));
    if at.is_none() {
        return Ok((Found::Never, None));
    }
    let found = match word("result") {
        Some("failed") if of_a_look && word("version").is_none() => Found::Failed,
        Some("blocked") => Found::Blocked(word("message").unwrap_or_default().to_owned()),
        // The channel can legitimately be behind an installed beta.
        Some("current") => Found::NothingNewer,
        _ => {
            let latest = fields.get("latest").and_then(Value::as_str).and_then(version_order);
            if latest > version(home)?.as_deref().and_then(version_order) {
                Found::Newer
            } else {
                Found::NothingNewer
            }
        }
    };
    Ok((found, at))
}

/// The installed version and the unlabelled 'latest' may belong to the other channel.
pub(crate) fn seen(home: &Home, channel: &str) -> io::Result<Option<String>> {
    let Some(state) = STATE.read(&home.run().join("update.json")).map_err(io::Error::other)? else {
        return Ok(None);
    };
    Ok(state.fields.get("seen").and_then(|seen| seen[channel].as_str())
        .filter(|version| version_order(version).is_some()).map(str::to_owned))
}

pub fn checked_round(home: &Home) -> io::Result<Option<String>> {
    Ok(STATE
        .read(&home.run().join("update.json"))
        .map_err(io::Error::other)?
        .and_then(|state| {
            state
                .fields
                .get("round")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }))
}

pub fn note_check(
    home: &Home,
    latest: Option<&str>,
    checked: i64,
    round: Option<&str>,
    outcome: Option<Outcome>,
) -> io::Result<()> {
    note_feed(home, latest, checked, round, outcome, None)
}

/// Remember the signed feed itself, even when the next install is an intermediate release.
pub(crate) fn note_feed(
    home: &Home,
    latest: Option<&str>,
    checked: i64,
    round: Option<&str>,
    outcome: Option<Outcome>,
    signed: Option<(&str, &str)>,
) -> io::Result<()> {
    let switched = match &outcome {
        Some(Outcome::Updated { from, to }) => Some((from.clone(), to.to_owned())),
        _ => None,
    };
    change(home, |fields| {
        if let Some((channel, version)) = signed {
            let seen = fields.entry("seen").or_insert_with(|| json!({}));
            if !seen.is_object() { *seen = json!({}); }
            if version_order(version) > seen[channel].as_str().and_then(version_order) {
                seen[channel] = version.into();
            }
        } else if matches!(outcome, Some(Outcome::Current { .. })) && latest.is_none() {
            fields.remove("latest");
        }
        if let Some(latest) = latest {
            fields.insert("latest".into(), latest.into());
            fields.insert("checked".into(), checked.into());
        }
        if let Some(round) = round {
            fields.insert("round".into(), round.into());
        }
        if let Some(outcome) = outcome {
            // The new keeper checks immediately after a shell restart. A
            // routine confirmation that the selected release is current
            // must not erase the actual successful switch verdict.
            if round.is_some()
                && let Outcome::Current { version } = &outcome
                && fields.get("last").is_some_and(|last| {
                    last["result"] == "updated" && last["to"] == *version
                })
            {
                return Ok(());
            }
            if matches!(outcome, Outcome::Updated { .. }) {
                fields.remove("trial");
            }
            fields.insert(
                "last".into(),
                serde_json::to_value(LastUpdate {
                    at: checked,
                    outcome,
                })?,
            );
        }
        Ok(())
    })?;
    if let Some((from, to)) = switched {
        append_step(home, checked, "switched", Some(&from), Some(&to), None)?;
    }
    Ok(())
}

fn change<T>(home: &Home, apply: impl FnOnce(&mut Fields) -> io::Result<T>) -> io::Result<T> {
    let path = home.run().join("update.json");
    // Keeper confirmation and the resident's checks both update this record.
    // The lock protects only the atomic local read/modify/write, never a task.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.run().join(".update-state.lock"))?;
    // Status is diagnostic; a stuck or older resident holding this lock
    // must not stop the keeper from preparing or selecting a release.
    let until = std::time::Instant::now() + Duration::from_millis(100);
    loop {
        match lock.try_lock().map_err(io::Error::from) {
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => {
                result?;
                break;
            }
        }
    }
    let mut fields = STATE
        .read(&path)
        .map_err(io::Error::other)?
        .map_or_else(Default::default, |state| state.fields);
    let result = apply(&mut fields)?;
    files::write_secret(&path, &serde_json::to_vec(&STATE.encode(fields))?)?;
    Ok(result)
}

pub fn note_last(home: &Home, at: i64, outcome: Outcome) -> io::Result<()> {
    note_check(home, None, at, None, Some(outcome))
}

/// A release was staged and is ready to switch to (``from`` is the version it
/// replaces). Kept in the append-only update steps log for the resident.
pub fn note_prepared(home: &Home, at: i64, from: &str, to: &str) -> io::Result<()> {
    append_step(home, at, "prepared", Some(from), Some(to), None)
}

/// A failed update step with its fixed reason code.
pub fn note_failure(
    home: &Home,
    at: i64,
    from: Option<&str>,
    to: Option<&str>,
    code: UpdateCode,
) -> io::Result<()> {
    append_step(home, at, "failed", from, to, Some(code))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureStage {
    Download,
    Staging,
    Start,
}

/// Why an update attempt failed, as one of the published fixed words.
pub fn failure_code(error: &io::Error, stage: FailureStage) -> UpdateCode {
    let message = error.to_string().to_ascii_lowercase();
    let disk_full = error.raw_os_error().is_some_and(|code| if cfg!(windows) { code == 39 || code == 112 } else { code == 28 })
        || message.contains("no space left")
        || message.contains("disk full")
        || message.contains("enospc");
    if disk_full {
        return UpdateCode::DiskFull;
    }
    let signature = error.kind() == io::ErrorKind::InvalidData
        || message.contains("signature")
        || message.contains("signed with a key")
        || message.contains("what the release says")
        || message.contains("damaged");
    if signature {
        return UpdateCode::Signature;
    }
    let network = error.get_ref().is_some_and(|inner| inner.is::<reqwest::Error>())
        || error.kind() == io::ErrorKind::TimedOut
        || message.contains("error sending request")
        || message.contains("timed out")
        || message.contains("connection refused")
        || message.contains("connection reset")
        || message.contains("dns")
        || message.contains("offline");
    if stage == FailureStage::Download && network {
        return UpdateCode::Network;
    }
    match stage {
        FailureStage::Download => UpdateCode::Other,
        FailureStage::Staging => UpdateCode::Stage,
        FailureStage::Start => UpdateCode::StartFailed,
    }
}

/// The shell guard and its foreground resident are separate processes. Remember
/// the exact selected trial before starting it, then settle only after the
/// guard removes `previous` and the selected release still matches.
pub(crate) fn mark_shell_trial(home: &Home, from: &Release, to: &Release) -> io::Result<()> {
    change(home, |fields| {
        fields.insert(
            "shellTrial".into(),
            json!({"from":from.to_string(),"to":to.to_string()}),
        );
        Ok(())
    })
}

pub fn settle_shell_trial(home: &Home) -> io::Result<()> {
    if home.run().join("previous").try_exists()?
        || !STATE
            .read(&home.run().join("update.json"))
            .map_err(io::Error::other)?
            .is_some_and(|state| state.fields.contains_key("shellTrial"))
    {
        return Ok(());
    }
    let (event, switched, rollback) = change(home, |fields| {
        if home.run().join("previous").try_exists()? {
            return Ok((None, None, None));
        }
        let Some(trial) = fields.remove("shellTrial") else {
            return Ok((None, None, None));
        };
        let (Some(from), Some(to)) = (
            trial["from"]
                .as_str()
                .and_then(|value| value.parse::<Release>().ok()),
            trial["to"]
                .as_str()
                .and_then(|value| value.parse::<Release>().ok()),
        ) else {
            return Ok((None, None, None));
        };
        let selected = fleet::selected(home)?;
        let at = kuvo_store::now_ms();
        if selected.as_ref() == Some(&to) {
            fields.remove("trial");
            fields.insert(
                "last".into(),
                serde_json::to_value(LastUpdate {
                    at,
                    outcome: Outcome::Updated {
                        from: from.version().into(),
                        to: to.version().into(),
                    },
                })?,
            );
            return Ok((None, Some((at, from.version().to_owned(), to.version().to_owned())), None));
        } else if selected.as_ref() == Some(&from)
            && switch_failure(home).is_some_and(|failed| {
                to.refusal(0).split_whitespace().skip(1).eq([
                    failed.version.as_str(),
                    failed.digest_prefix.as_str(),
                ])
            })
        {
            // The shell guard went back on its own, refusing that release. (A switch that never
            // started leaves no refusal, and nothing to report.)
            return Ok((
                Some(rolled_back(fields, from.version(), to.version(), at, keys_refused(home, &to))),
                None,
                Some((at, from.version().to_owned(), to.version().to_owned())),
            ));
        }
        Ok((None, None, None))
    })?;
    if let Some((at, from, to)) = switched
        && let Err(error) = append_step(home, at, "switched", Some(&from), Some(&to), None)
    {
        eprintln!("Recording the switch: {error}");
    }
    if let Some((at, from, to)) = rollback {
        append_rollback_steps(home, at, Some(&from), Some(&to));
    }
    if let Some(event) = event
        && let Err(error) = append_event(home, &event)
    {
        eprintln!("Recording the rollback: {error}");
    }
    Ok(())
}

/// Record that `to` didn't come up healthy and the keeper went back to `from` by itself, as the
/// app shows any rollback.
pub fn note_rollback(home: &Home, from: &str, to: &str) -> io::Result<()> {
    let at = kuvo_store::now_ms();
    let event = change(home, |fields| Ok(rolled_back(fields, from, to, at, false)))?;
    append_rollback_steps(home, at, Some(from), Some(to));
    append_event(home, &event)
}

/// The rollback's two steps: the health check failed, then it went back.
fn append_rollback_steps(home: &Home, at: i64, from: Option<&str>, to: Option<&str>) {
    for step in ["health_failed", "rolled_back"] {
        if let Err(error) = append_step(home, at, step, from, to, Some(UpdateCode::HealthCheck)) {
            eprintln!("Recording {step}: {error}");
        }
    }
}

/// Whether the shell guard went back from this very release because the Keychain refused its Kuvo
/// Helper the link's keys: the last line of its reason (`kuvo-start start-guard`). A guard from
/// before this writes no such line.
fn keys_refused(home: &Home, to: &Release) -> bool {
    files::text_of(&home.run().join("update-cannot-reason")).is_some_and(|said| {
        let mut lines = said.lines();
        let same = lines.next().is_some_and(|trial| {
            trial.split_whitespace().skip(1).eq(to.refusal(0).split_whitespace().skip(1))
        });
        same && lines.next_back() == Some("keychain-refused")
    })
}

/// Put the rollback in `last`, returning its line for the update log.
/// Only a started version that failed its health check writes `to` on a failed `last`;
/// feed checks, downloads and staging failures use `Outcome::Failed` (without `to`).
/// `keys_refused`: its Kuvo Helper couldn't read this Mac's keys.
fn rolled_back(fields: &mut Fields, from: &str, to: &str, at: i64, keys_refused: bool) -> Value {
    let message = if keys_refused {
        format!("{to} couldn't read Kuvo's keys in your Keychain, so this Mac went back to {from}. Your keys and conversations are safe.")
    } else {
        format!("{to} didn't run well here, so it went back to {from}. Your conversations stay as they are.")
    };
    fields.remove("trial");
    fields.insert(
        "last".into(),
        json!({"at":at,"result":"failed","from":from,"to":to,"message":message}),
    );
    json!({"at":at,"version":to,"step":"rollback","message":message})
}

/// A released updater can leave its old process marker in a migrated home.
/// A live updater, an updater that cannot be observed, or a just-created lock is busy.
/// A stale phase is not an update in progress.
// COMPAT(2027-03-11): Recognize the old TypeScript installer worker while it repairs an installation.
// Goes when no supported upgrade or recovery starts from those installations.
pub fn legacy_updating(home: &Home) -> bool {
    legacy_update_lock_active(home, |pid| {
        // Preserve the TypeScript Mac app's convention that its own PID records are
        // kept up to date; the handover's stricter check does not use that convention.
        #[cfg(target_os = "macos")]
        if kuvo_os::process::legacy_process_runs(pid, "kuvo-link") {
            return Ok(true);
        }
        #[cfg(unix)]
        return updater_running(pid);
        #[cfg(windows)]
        {
            let _ = pid;
            Ok(false)
        }
    })
}

/// The two readers of the old update lock must not start another operation just because a
/// recorded process's arguments couldn't be read. Only a confirmed non-updater is inactive.
pub(crate) fn legacy_update_lock_active(home: &Home, check: impl FnOnce(u32) -> io::Result<bool>) -> bool {
    let lock = home.run().join(".updating");
    if let Some(pid) = files::text_of(&lock.join("pid"))
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|pid| *pid != 0)
    {
        return pid > 1 && pid <= i32::MAX as u32 && check(pid).unwrap_or(true);
    }
    fs::metadata(lock)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(60))
}

/// The released lock could belong to a runtime running kuvo-link.js, or to kuvo-box update.
/// A native program can be invoked by a short name or via a differently named link.
#[cfg(unix)]
pub(crate) fn updater_running(pid: u32) -> io::Result<bool> {
    use kuvo_os::process::ProcessIdentity;

    let Some(process) = ProcessIdentity::read(pid)? else {
        return Ok(false);
    };
    let Some(line) = process.command_line()? else {
        return Ok(false);
    };
    let is_link = |path: &Path| {
        path.file_name()
            .is_some_and(|name| name == "kuvo-link" || name == "kuvo-link.js")
    };
    if line.names("kuvo-link")
        || line.args().iter().any(|arg| {
            let path = Path::new(arg);
            path.is_absolute() && path.canonicalize().is_ok_and(|path| is_link(&path))
        })
    {
        return Ok(true);
    }
    let [program, command, ..] = line.args() else {
        return Ok(false);
    };
    if command != "update" {
        return Ok(false);
    }
    let native = |path: &Path| {
        path.file_name()
            .is_some_and(|name| name == "kuvo-box" || name == "kuvo-box (deleted)")
    };
    if native(Path::new(program)) {
        return Ok(true);
    }
    // argv[0] need not name the real executable at all; consult the OS in that case.
    Ok(process.executable_path()?.is_some_and(|path| {
        native(&path) || path.canonicalize().is_ok_and(|path| native(&path))
    }))
}

fn legacy_trial_busy(home: &Home) -> bool {
    home.run().join("update-trial").exists()
        || home.run().join("previous").exists()
        || legacy_updating(home)
}

/// Read the result of a predecessor's interrupted in-place trial. The Rust
/// updater never restores that data itself; it reports what the old keeper left.
pub fn settle_legacy_trial(home: &Home) -> io::Result<()> {
    if legacy_trial_busy(home)
        || !STATE
            .read(&home.run().join("update.json"))
            .map_err(io::Error::other)?
            .is_some_and(|state| state.fields.contains_key("trial"))
    {
        return Ok(());
    }
    let (event, rollback) = change(home, |fields| {
        if legacy_trial_busy(home) {
            return Ok((None, None));
        }
        let Some(trial) = fields.get("trial") else {
            return Ok((None, None));
        };
        let Some(to) = trial["to"].as_str().map(str::to_owned) else {
            return Ok((None, None));
        };
        let from = trial["from"].as_str().map(str::to_owned);
        let before = from
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or("what it had");
        let message = if home.updates().join("rollback").exists() {
            format!(
                "{to} didn't run well here, and not all of it could go back to {before}: Kuvo updates again later. Your conversations stay as they are."
            )
        } else {
            format!(
                "{to} didn't run well here, so it went back to {before}. Your conversations stay as they are."
            )
        };
        let at = kuvo_store::now_ms();
        let mut last = json!({"at":at,"result":"failed","to":to,"message":message});
        if let Some(from) = &from {
            last["from"] = from.as_str().into();
        }
        let event = json!({"at":at,"version":to,"step":"rollback","message":message});
        let logged = (at, from.clone(), to.clone());
        fields.remove("trial");
        fields.insert("last".into(), last);
        Ok((Some(event), Some(logged)))
    })?;
    if let Some((at, from, to)) = rollback {
        append_rollback_steps(home, at, from.as_deref(), Some(&to));
    }
    if let Some(event) = event
        && let Err(error) = append_event(home, &event)
    {
        eprintln!("Recording the predecessor's rollback: {error}");
    }
    Ok(())
}

fn append_step(
    home: &Home,
    at: i64,
    step: &str,
    from: Option<&str>,
    to: Option<&str>,
    code: Option<UpdateCode>,
) -> io::Result<()> {
    let mut event = json!({"at": at, "step": step});
    if let Some(from) = from {
        event["from"] = from.into();
    }
    if let Some(to) = to {
        event["to"] = to.into();
    }
    if let Some(code) = code {
        event["code"] = code.text().into();
    }
    append_line(&home.run().join("update-steps.jsonl"), &event, 512_000)
}

fn append_event(home: &Home, event: &Value) -> io::Result<()> {
    append_line(&home.run().join("fleet-update.log"), event, 512_000)
}

fn append_line(path: &Path, event: &Value, limit: u64) -> io::Result<()> {
    let length = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() >= limit => {
            let mut rotated = path.as_os_str().to_os_string();
            rotated.push(".1");
            files::replace_synced(path, &std::path::PathBuf::from(rotated))?;
            0
        }
        Ok(meta) if meta.is_file() => files::read(path)?
            .unwrap_or_default()
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end as u64 + 1),
        Ok(_) => return Err(io::Error::other("The update log is not a regular file.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    files::append_staged_line(path, length, &line)
}

/// The release this computer has prepared and waits to switch to with the others, where one
/// is: newer than `running`, the release it runs, and not one whose trial failed here.
pub fn switch_waiting(home: &Home, running: &str) -> io::Result<Option<String>> {
    let ready = crate::read_state::<crate::manifest::ReleaseRef>(&home.run().join("fleet-ready.json"))?;
    // (One whose trial failed here isn't waited for: this computer went back and stays.)
    Ok(ready.filter(|ready| trial_failure(home, &ready.version, &ready.sha256).is_none()).map(|ready| ready.version).filter(|ready| {
        matches!((version_order(ready), version_order(running)), (Some(ready), Some(running)) if ready > running)
    }))
}

/// The version of the selected release, not the previous working release on trial.
pub fn version(home: &Home) -> io::Result<Option<String>> {
    if let Some(target) = Release::read(&home.root().join(SELECTOR))? {
        return Ok(Some(target.version().to_owned()));
    }
    Ok(files::text_of(&home.bin().join("box-version"))
        .map(|value| value.trim().to_owned())
        .filter(|value| version_order(value).is_some()))
}

/// How this computer names itself to Kuvo's own services (User-Agent), so they can answer an older
/// version in its own way. A build that isn't a release says so.
pub fn client_name(home: &Path) -> String {
    let version = Home::new(home.to_owned()).ok().and_then(|home| version(&home).ok().flatten());
    format!("Kuvo/{}", version.as_deref().unwrap_or("0.0.0-dev"))
}

pub fn read(home: &Home, profile: &Path) -> io::Result<Value> {
    if let Err(error) = settle_shell_trial(home).and_then(|_| settle_legacy_trial(home)) {
        eprintln!("Recording the completed trial: {error}");
    }
    let blocked = (home.root() != profile.join(".kuvo-code")).then_some(BLOCKED);
    let run = home.run();
    let version = version(home)?;
    let state = STATE
        .read(&run.join("update.json"))
        .map_err(io::Error::other)?
        .map_or_else(Default::default, |state| state.fields);
    let engine = files::text_of(&run.join("engine.json"))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|entry| entry["version"].as_str().map(str::to_owned));
    let mut last = state.get("last").cloned().unwrap_or(Value::Null);
    // (A recorded rollback of that same release says more: where it went back to.)
    let went_back = |failed: &Failed| {
        last["result"] == "failed" && last["to"] == failed.version.as_str() && last["from"].is_string()
    };
    if let Some(failed) = switch_failure(home)
        && !went_back(&failed)
        && last["at"]
            .as_u64()
            .is_none_or(|time| failed.at.saturating_add(1000) >= time)
    {
        last = json!({
            "result":"failed",
            "at":failed.at,
            "to":failed.version,
            "message":failed.message(),
        });
    }
    let mut answer = json!({
        "setUp":true,
        "version":version,
        "engine":engine,
        "latest":state.get("latest"),
        "last":last,
        "updating":legacy_updating(home).then(|| state.get("running").and_then(Value::as_str).unwrap_or("checking")),
        "blocked":blocked,
    });
    if let Some(engine) = state.get("engine") {
        answer["engineLast"] = engine.clone();
    }
    Ok(answer)
}

struct Failed {
    at: u64,
    version: String,
    digest_prefix: String,
}

impl Failed {
    fn message(&self) -> String {
        format!("{} didn't start here", self.version)
    }
}

fn switch_failure(home: &Home) -> Option<Failed> {
    refusal(&files::text_of(&home.run().join("update-cannot"))?)
}

/// The keeper's refusal applies only to the trial it rejected.
pub fn trial_failure(home: &Home, version: &str, sha256: &str) -> Option<String> {
    trial_failed(home, version, sha256).map(|failed| failed.message())
}

/// When the keeper refused that trial (Unix milliseconds).
pub fn trial_failed_at(home: &Home, version: &str, sha256: &str) -> Option<u64> {
    trial_failed(home, version, sha256).map(|failed| failed.at)
}

fn trial_failed(home: &Home, version: &str, sha256: &str) -> Option<Failed> {
    switch_failure(home)
        .filter(|failed| failed.version == version && sha256.starts_with(&failed.digest_prefix))
}

fn refusal(record: &str) -> Option<Failed> {
    let mut parts = record.split_whitespace();
    let at = parts.next()?.parse::<u64>().ok()?.checked_mul(1000)?;
    let version = parts.next()?;
    let digest = parts.next()?;
    version_order(version)?;
    if digest.len() != 12
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(Failed {
        at,
        version: version.into(),
        digest_prefix: digest.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: &str = "versions/0.8.0-beta.1-123456789abc/bin";
    const TO: &str = "versions/0.8.0-beta.2-ba9876543210/bin";

    fn scratch() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join(".kuvo-code")).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        (dir, home)
    }

    fn last(home: &Home) -> Value {
        read(home, Path::new("/nowhere")).unwrap()["last"].clone()
    }

    #[test]
    fn the_last_look_says_what_it_found_and_a_switch_is_no_look() {
        let (_dir, home) = scratch();
        let release: Release = FROM.parse().unwrap();
        fs::write(home.root().join(SELECTOR), FROM).unwrap();
        let running = release.version().to_owned();
        assert_eq!(last_look(&home).unwrap(), (Found::Never, None));

        // It switched to what it runs, and has looked since: the switch stays its last outcome.
        note_last(&home, 1_000, Outcome::Updated { from: "0.8.0-beta.0".into(), to: running.clone() }).unwrap();
        assert_eq!(last_look(&home).unwrap(), (Found::Never, None), "switching isn't looking");
        note_check(&home, Some(&running), 2_000, Some("2000"), Some(Outcome::Current { version: running.clone() })).unwrap();
        assert_eq!(last(&home)["result"], "updated");
        assert_eq!(last_look(&home).unwrap(), (Found::NothingNewer, Some(2_000)));

        note_check(&home, None, 3_000, Some("3000"), Some(Outcome::Failed { version: None, message: "Offline".into() })).unwrap();
        assert_eq!(last_look(&home).unwrap(), (Found::Failed, Some(3_000)));

        note_check(&home, Some("0.8.0-beta.2"), 4_000, None, Some(Outcome::Waiting { version: "0.8.0-beta.2".into(), message: None })).unwrap();
        assert_eq!(last_look(&home).unwrap(), (Found::Newer, Some(4_000)));

        note_check(&home, Some("0.8.0-beta.2"), 5_000, None, Some(Outcome::Blocked { message: "Not here yet.".into() })).unwrap();
        assert_eq!(last_look(&home).unwrap(), (Found::Blocked("Not here yet.".into()), Some(5_000)));

        // An empty feed: nothing newer, whatever an earlier look found.
        note_check(&home, None, 6_000, None, Some(Outcome::Current { version: running })).unwrap();
        assert_eq!(last_look(&home).unwrap(), (Found::NothingNewer, Some(6_000)));
    }

    #[test]
    fn a_shell_rollback_is_reported_only_when_the_guard_refused_the_release() {
        let (_dir, home) = scratch();
        let (from, to): (Release, Release) = (FROM.parse().unwrap(), TO.parse().unwrap());
        fs::write(home.root().join(SELECTOR), FROM).unwrap();

        // A switch that never started: nothing went back, so nothing is said.
        mark_shell_trial(&home, &from, &to).unwrap();
        assert_eq!(last(&home), Value::Null);
        assert!(!home.run().join("fleet-update.log").exists());

        // The shell guard refused the release and went back.
        mark_shell_trial(&home, &from, &to).unwrap();
        fs::write(home.run().join("update-cannot"), to.refusal(1_700_000_000)).unwrap();
        let last = last(&home);
        assert_eq!(last["result"], "failed");
        assert_eq!(last["from"], "0.8.0-beta.1");
        assert_eq!(last["to"], "0.8.0-beta.2");
        assert!(
            last["message"]
                .as_str()
                .unwrap()
                .contains("went back to 0.8.0-beta.1"),
            "{last}"
        );
        let log = fs::read_to_string(home.run().join("fleet-update.log")).unwrap();
        assert!(log.contains("\"step\":\"rollback\""), "{log}");
    }

    #[test]
    fn a_rollback_names_the_keychain_only_where_that_releases_helper_was_refused_its_keys() {
        let (from, to): (Release, Release) = (FROM.parse().unwrap(), TO.parse().unwrap());
        let ran_badly = "0.8.0-beta.2 didn't run well here, so it went back to 0.8.0-beta.1. Your conversations stay as they are.";
        let refused = "0.8.0-beta.2 couldn't read Kuvo's keys in your Keychain, so this Mac went back to 0.8.0-beta.1. Your keys and conversations are safe.";
        let why = "No resident answered within 120 seconds: No resident process was running.";
        let this = to.refusal(1_700_000_000);
        let this = this.trim_end();
        for (reason, message) in [
            (Some(format!("{this}\n{why}\nkeychain-refused\n")), refused),
            // Another reason, one that only mentions it, an earlier guard's, another release's, none.
            (Some(format!("{this}\n{why}\n")), ran_badly),
            (Some(format!("{this}\n{why} keychain-refused\n")), ran_badly),
            (Some(format!("{this}\n{why} The Keychain refused this release's Kuvo Helper: phone-link/key (OSStatus -25293)\n")), ran_badly),
            (Some(format!("1700000000 0.8.0-beta.2 000000000000\n{why}\nkeychain-refused\n")), ran_badly),
            (None, ran_badly),
        ] {
            let (_dir, home) = scratch();
            fs::write(home.root().join(SELECTOR), FROM).unwrap();
            mark_shell_trial(&home, &from, &to).unwrap();
            if let Some(reason) = &reason {
                fs::write(home.run().join("update-cannot-reason"), reason).unwrap();
            }
            fs::write(home.run().join("update-cannot"), to.refusal(1_700_000_000)).unwrap();
            assert_eq!(last(&home)["message"], message, "{reason:?}");
        }
    }

    #[test]
    fn the_keepers_own_rollback_report_outlasts_its_bare_refusal() {
        let (_dir, home) = scratch();
        let to: Release = TO.parse().unwrap();
        let now = jiff::Timestamp::now().as_second() as u64;
        fs::write(home.run().join("update-cannot"), to.refusal(now)).unwrap();
        note_rollback(&home, "0.8.0-beta.1", "0.8.0-beta.2").unwrap();
        let last = last(&home);
        assert_eq!(last["from"], "0.8.0-beta.1", "{last}");
        assert_eq!(last["to"], "0.8.0-beta.2");
        let log = fs::read_to_string(home.run().join("fleet-update.log")).unwrap();
        assert!(log.contains("\"step\":\"rollback\""), "{log}");
    }
    #[test]
    fn an_unreadable_update_process_does_not_clear_the_lock() {
        let (_dir, home) = scratch();
        let lock = home.run().join(".updating");
        fs::create_dir(&lock).unwrap();
        fs::write(lock.join("pid"), std::process::id().to_string()).unwrap();
        // The real lock with an OS read that couldn't be made (for example an inaccessible PID).
        assert!(legacy_update_lock_active(&home, |_| Err(
            io::ErrorKind::PermissionDenied.into()
        )));
        assert!(!legacy_update_lock_active(&home, |_| Ok(false)));
    }

    #[cfg(unix)]
    #[test]
    fn an_updater_running_through_a_symlink_still_holds_its_lock() {
        use std::os::unix::{
            fs::{PermissionsExt, symlink},
            process::CommandExt,
        };
        use std::process::{Command, Stdio};

        let (dir, home) = scratch();
        let program = dir.path().join("kuvo-box");
        let alias = dir.path().join("updater");
        // Copy the bytes, not macOS system-file metadata, before ad-hoc signing.
        fs::write(&program, fs::read("/bin/bash").unwrap()).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        #[cfg(target_os = "macos")]
        assert!(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&program)
                .status()
                .unwrap()
                .success()
        );
        symlink(&program, &alias).unwrap();
        fs::write(dir.path().join("update"), "read -r line\n").unwrap();
        let mut child = Command::new(&alias)
            .arg0("updater")
            .arg("update")
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let lock = home.run().join(".updating");
        fs::create_dir(&lock).unwrap();
        fs::write(lock.join("pid"), child.id().to_string()).unwrap();
        let during = legacy_updating(&home);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(during);
        assert!(!legacy_updating(&home));
    }

    #[cfg(unix)]
    #[test]
    fn an_updater_running_the_released_script_through_a_symlink_still_holds_its_lock() {
        use std::os::unix::fs::symlink;
        use std::process::{Command, Stdio};

        let (dir, home) = scratch();
        let script = dir.path().join("kuvo-link.js");
        let alias = dir.path().join("old-updater");
        fs::write(&script, "read -r line\n").unwrap();
        symlink(&script, &alias).unwrap();
        let mut child = Command::new("/bin/sh")
            .arg(alias)
            .arg("update")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let lock = home.run().join(".updating");
        fs::create_dir(&lock).unwrap();
        fs::write(lock.join("pid"), child.id().to_string()).unwrap();
        let during = legacy_updating(&home);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(during);
        assert!(!legacy_updating(&home));
    }
}
