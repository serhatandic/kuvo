//! The stopped machine path has no resident or keeper to stop. Retain its home
//! and work and clear its local application identity and credential stores.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::process::{ProcessIdentity, ProcessState};
use kuvo_store::{
    files::{remove_file_synced, remove_tree_synced},
    home::Home,
    layout::{self, Layout},
    locks::OwnedLock,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Error,
    actor::{LINK, validate_disk},
    cleanup,
    model::{Link, Role},
    storage::Files,
};

#[cfg(unix)]
mod resident;
#[cfg(unix)]
pub use resident::wait_for_stop;

const STOPPED: &str = "Kuvo Code is stopped on this computer and won't start again. Its folder stays, with your sessions and settings.";
const DESKTOP: &str = "Kuvo Code couldn’t delete this desktop’s local identity.";
const CREDENTIALS: &str =
    "Kuvo Code couldn’t clear all its keys and sign-ins. Run uninstall again.";
const MAIN_UNINSTALL: &str = "Choose another main computer first.";
const DESKTOP_NOT_REVOKED: &str =
    "Kuvo Code couldn’t confirm that your main computer revoked this desktop’s access.";

pub(crate) const KEEPER: &str = "keeper";
const PROCESSES: &[(&str, &str)] = &[
    ("run/box.pid", KEEPER),
    ("run/engine.json", "engine"),
    ("run/agents.pid", "coding agents"),
    ("run/link.pid", "link"),
    ("run/serve.json", "server"),
    ("run/box-services.json", "box services"),
    ("run/browser.pid", "browser"),
];

pub struct Outcome {
    pub status: u8,
    pub value: Value,
    pub note: Option<String>,
}

#[derive(Default)]
pub struct StartupEntries {
    pub launch_agent: Option<bool>,
    pub crontab: Option<bool>,
    /// WSL 2's Windows sign-in task.
    pub windows_task: Option<bool>,
}

pub fn run(
    home: &Home,
    check: bool,
    startup: impl FnOnce(bool) -> io::Result<StartupEntries>,
) -> Outcome {
    if app_owned(home.root()) {
        return refusal(
            "Kuvo on this Mac runs in Kuvo Code's own folder: remove Kuvo Code itself (its background work goes with it).",
        );
    }
    match stopped_machine(home, check, startup) {
        Ok(outcome) => outcome,
        Err(error) => refusal(&error.to_string()),
    }
}

/// Stops a live resident that has no keeper's script to stop it, then uninstalls as `run` does.
/// Refused, what asked the resident to stop goes: Kuvo stays installed, so it can start again.
#[cfg(unix)]
pub fn stop_and_run(
    home: &Home,
    startup: impl FnOnce(bool) -> io::Result<StartupEntries>,
) -> io::Result<Outcome> {
    let was_off = home.run().join("off").exists();
    // (The startup entries' removal runs tasks of its own: it isn't called from this runtime.)
    let stopped = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(resident::stop_live(home));
    let outcome = stopped.unwrap_or_else(|| run(home, false, startup));
    if outcome.value["result"] == "refused" && !was_off {
        resident::forget_stop(home);
    }
    Ok(outcome)
}

fn app_owned(root: &Path) -> bool {
    root.parent()
        .and_then(Path::file_name)
        .and_then(|part| part.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().starts_with("run.kuvo.code"))
}

pub(crate) fn log_cleanup(files: &Files, detail: impl std::fmt::Display) {
    use std::io::Write as _;
    let path = files.path("run/uninstall.log");
    let mut options = fs::OpenOptions::new();
    kuvo_os::files::private_on_create(kuvo_os::files::no_follow_no_wait(
        options.create(true).append(true),
    ));
    if let Ok(mut log) = options.open(path)
        && log.metadata().is_ok_and(|metadata| metadata.is_file())
    {
        let _ = writeln!(log, "{detail}");
    }
}

fn stopped_machine(
    home: &Home,
    check: bool,
    startup: impl FnOnce(bool) -> io::Result<StartupEntries>,
) -> Result<Outcome, Error> {
    let root = home.root();
    if !home.bin().join("kuvo-start").is_file() && !home.run().is_dir() {
        return Ok(refusal("There’s no Kuvo Code box in this folder."));
    }
    if !fs::symlink_metadata(root).is_ok_and(|entry| entry.is_dir())
        || !fs::symlink_metadata(home.run()).is_ok_and(|entry| entry.is_dir())
        || layout::inspect(home)? != Layout::Current
    {
        return Ok(refusal(
            "Kuvo Code couldn’t confirm this installation’s folder.",
        ));
    }
    let files = Files::new(root.canonicalize().map_err(|source| at(root, source))?);
    if check {
        let entries = startup(true).map_err(|source| at(root, source))?;
        return run_check(&files, root, entries).map(|value| Outcome {
            status: 0,
            value,
            note: None,
        });
    }
    validate_disk(&files)?;
    if let Some(link) = files.read::<Link>(LINK)?
        && needs_handover(&link)?
    {
        return Ok(refusal(MAIN_UNINSTALL));
    }
    let owner = files.path("run/.client-owner");
    let Ok(_owner) = OwnedLock::acquire(&owner, Duration::ZERO) else {
        return Ok(refusal(
            "Kuvo Code is still running. Stop it before uninstalling.",
        ));
    };
    let _link = claim(&files, "run/.link.lock")?;
    if layout::inspect(home)? != Layout::Current {
        return Ok(refusal(
            "Kuvo Code couldn’t confirm this installation’s folder.",
        ));
    }
    validate_disk(&files)?;
    let running = live_processes(&files)?;
    if !running.is_empty() {
        return Ok(refusal(
            "Kuvo Code is still running. Stop it before uninstalling.",
        ));
    }
    let mac = fs::read_to_string(files.path("box/kind")).is_ok_and(|kind| kind.trim() == "mac");
    let link: Option<Link> = files.read(LINK)?;
    if let Some(link) = link {
        // A member may have joined since the read before we obtained the lock.
        if needs_handover(&link)? {
            return Ok(refusal(MAIN_UNINSTALL));
        }
        if desktop_key(&files).is_some_and(|key| desktop_granted(&link, &key)) {
            return Ok(refusal(DESKTOP_NOT_REVOKED));
        }
        if removal_in_progress(&link) {
            return Ok(refusal(
                "Kuvo Code couldn’t confirm this computer’s removal had finished.",
            ));
        }
    }
    if files.path("run/host.json").exists() {
        return Ok(refusal(
            "Kuvo Code couldn’t confirm it had stopped this Mac’s background work.",
        ));
    }
    if let Some(backup) = files.read::<Value>("backup/configuration.json")?
        && backup["enabled"] != false
    {
        return Ok(refusal(
            "The verified pre-wipe backup could not be confirmed.",
        ));
    }
    // Fence periodic rescue before removing startup entries. An already-started
    // updater sees this marker and drops ownership before startup removal.
    // If they can't all be removed, Kuvo stays installed and startable: a mark
    // left behind would keep it from starting, and updating, ever again.
    let was_off = files.path("run/off").exists();
    files.write_bytes("run/off", b"")?;
    let removed = remove_startup_entries(&files, mac, startup);
    if !matches!(removed, Ok(Ok(_)))
        && !was_off
        && let Err(error) = remove_file_synced(&files.path("run/off"))
    {
        eprintln!("uninstall: Kuvo stays marked off: {error}");
    }
    let entries = match removed? {
        Ok(entries) => entries,
        Err(reason) => return Ok(refusal(reason)),
    };
    for needed in ["run/serve.needed", "run/link.needed"] {
        remove_file_synced(&files.path(needed))
            .map_err(|source| at(&files.path(needed), source))?;
    }
    let identity = files.path("desktop");
    let desktop = remove_tree_synced(&identity);
    let credentials = cleanup::clear(&files).and_then(|()| {
        remove_file_synced(&files.path("run/launch.env"))?;
        remove_file_synced(&files.path("run/launch.notes"))
    });
    for error in [&desktop, &credentials]
        .into_iter()
        .filter_map(|result| result.as_ref().err())
    {
        eprintln!("uninstall cleanup: {error}");
    }
    let problem = match (desktop, credentials) {
        (Err(_), _) => Some(DESKTOP),
        (_, Err(_)) => Some(CREDENTIALS),
        (Ok(()), Ok(())) => None,
    };
    let note = problem.map_or_else(
        || STOPPED.to_owned(),
        |problem| format!("{STOPPED} {problem}"),
    );
    let complete = problem.is_none();
    Ok(Outcome {
        status: u8::from(!complete),
        value: json!({"result": if complete { "uninstalled" } else { "unfinished" }, "stopped": true,
            "launchAgent": entries.launch_agent.unwrap_or(false), "crontab": entries.crontab.unwrap_or(false), "startsAgain": [], "left": [root], "message": note}),
        note: Some(note),
    })
}

/// Removes the startup entries and confirms they're gone, or says why that couldn't be confirmed.
fn remove_startup_entries(
    files: &Files,
    mac: bool,
    startup: impl FnOnce(bool) -> io::Result<StartupEntries>,
) -> Result<Result<StartupEntries, &'static str>, Error> {
    const UNCONFIRMED: &str = "Kuvo Code couldn’t confirm its startup entries were removed.";
    let entries = startup(false).map_err(|source| at(files.root(), source))?;
    // WSL 2's Windows sign-in task removes its record once it's gone.
    if files.path("run/wsl-task").exists() {
        return Ok(Err(UNCONFIRMED));
    }
    if mac && entries.launch_agent.is_none() {
        return Ok(Err(
            "Kuvo Code couldn’t confirm it had stopped this Mac’s background work.",
        ));
    }
    if files.path("bin/kuvo-start").exists()
        && if kuvo_os::platform::ON_MAC {
            entries.launch_agent.is_none()
        } else {
            entries.crontab.is_none()
        }
    {
        return Ok(Err(UNCONFIRMED));
    }
    Ok(Ok(entries))
}

fn removal_in_progress(link: &Link) -> bool {
    ["localWipe", "localUnlink", "removalSource"]
        .iter()
        .any(|field| link.extra.get(*field).is_some_and(|value| !value.is_null()))
}

fn desktop_key(files: &Files) -> Option<String> {
    use kuvo_wire::keys::{Identity, decode_exact, encode};

    if !fs::symlink_metadata(files.path("desktop")).is_ok_and(|meta| meta.is_dir()) {
        return None;
    }
    let key = kuvo_store::files::text_of(&files.path("desktop/identity"))
        .and_then(|identity| Identity::from_kept(&identity))
        .map(|identity| encode(&identity.public()));
    key.or_else(|| {
        let kept = files.read::<Value>("desktop/boxes.json").ok().flatten()?;
        let key = kept["paired"].as_str()?;
        decode_exact::<32>(key).map(|_| key.into())
    })
}

fn desktop_granted(link: &Link, key: &str) -> bool {
    let names = |entry: &Value| entry["key"] == key;
    if let Ok(roster) = link.member_list() {
        return roster.devices().any(names);
    }
    link.extra
        .get("phones")
        .and_then(Value::as_array)
        .is_some_and(|devices| devices.iter().any(names))
}

fn needs_handover(link: &Link) -> Result<bool, Error> {
    let Ok(setup) = link.setup() else {
        return Ok(false);
    };
    Ok(setup.role == Role::Primary
        && link
            .member_list()?
            .boxes
            .iter()
            .any(|peer| peer.key != setup.position.primary))
}

fn run_check(files: &Files, home: &Path, entries: StartupEntries) -> Result<Value, Error> {
    let link: Link = files.read(LINK)?.unwrap_or_default();
    let computers = link
        .member_list()
        .map_or(0, |roster| roster.boxes.len().saturating_sub(1));
    let phones = link
        .extra
        .get("phones")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let kind = fs::read_to_string(files.path("box/kind")).ok();
    let running = live_processes(files)?;
    let (bots, wakes) = scheduled_work(files)?;
    Ok(
        json!({"folder": home, "kind": kind.as_deref().map(str::trim).unwrap_or("machine"),
        "running": running, "starts": starts(&entries),
        "bots": bots, "wakes": wakes, "phones": phones, "computers": computers}),
    )
}

fn starts(entries: &StartupEntries) -> Value {
    let task = entries.windows_task == Some(true);
    let mut starts = json!({"launchAgent": entries.launch_agent.unwrap_or(false),
        "crontab": entries.crontab.unwrap_or(false),
        "checked": entries.launch_agent.is_some() || entries.crontab.is_some() || task});
    if task {
        starts["windowsTask"] = json!(true);
    }
    starts
}

#[derive(Deserialize)]
struct MoveRecord {
    #[serde(rename = "id")]
    _id: String,
    #[serde(rename = "thing")]
    _thing: String,
    #[serde(rename = "peer")]
    _peer: String,
    role: MoveRole,
    stage: Option<String>,
    sessions: Vec<String>,
    #[serde(default)]
    failed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum MoveRole {
    From,
    To,
}

fn scheduled_work(files: &Files) -> Result<(usize, usize), Error> {
    let mut away = HashSet::new();
    for name in files.names("run/moves")? {
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        if !named(id, "mov_") {
            continue;
        }
        let Ok(Some(record)) = files.read::<Value>(&format!("run/moves/{name}")) else {
            continue;
        };
        if record
            .get("formatVersion")
            .is_some_and(|version| !matches!(version.as_u64(), Some(0 | 1)))
        {
            return Err(Error::Version("move journal"));
        }
        let Ok(record) = serde_json::from_value::<MoveRecord>(record) else {
            continue;
        };
        let switched = matches!(record.stage.as_deref(), Some("switching" | "finishing"));
        if !record.failed && matches!(record.role, MoveRole::From) == switched {
            away.extend(record.sessions);
        }
    }
    let mut bots = 0;
    let mut wakes = 0;
    for collection in ["bots", "wakes"] {
        for name in files.names(collection)? {
            let folder = format!("{collection}/{name}");
            let Ok(session) = fs::read_to_string(files.path(&format!("{folder}/session"))) else {
                continue;
            };
            let session = session.trim();
            if session.is_empty() {
                continue;
            }
            if collection == "bots"
                && named(&name, "bot_")
                && let Ok(Some(bot)) = files.read::<Value>(&format!("{folder}/bot.json"))
                && bot["kuvo"] == 1
                && bot["id"] == name
                && bot["name"].is_string()
            {
                bots += 1;
            }
            if away.contains(session) {
                continue;
            }
            wakes += files
                .names(&format!("{folder}/wakes"))?
                .into_iter()
                .filter(|name| {
                    let due = name.split('-').next().unwrap_or_default();
                    let decimal = due.split_once('.');
                    let digits = |part: &str| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    };
                    decimal.map_or_else(
                        || digits(due),
                        |(whole, fraction)| digits(whole) && digits(fraction),
                    )
                })
                .count();
            wakes += files
                .names(&format!("{folder}/watches"))?
                .into_iter()
                .filter(|name| {
                    fs::read_to_string(files.path(&format!("{folder}/watches/{name}/check")))
                        .is_ok_and(|check| !check.is_empty())
                })
                .count();
        }
    }
    Ok((bots, wakes))
}

fn named(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// Whether process `pid` is another account's: a number noted before the computer lost its power may be
/// anything's by now, and Kuvo's own are this account's.
fn anothers(pid: u32) -> bool {
    let Some(own) = kuvo_os::platform::effective_user_id() else { return false };
    // (Linux only: `Uid:` with the real one, then the effective one. What can't be read counts as Kuvo's.)
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| status.lines().find_map(|line| line.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok()))
        .is_some_and(|user| user != own)
}

pub(crate) fn live_processes(files: &Files) -> Result<Vec<&'static str>, Error> {
    let mut running = Vec::new();
    for (file, role) in PROCESSES {
        let Some(record) = files.read::<Value>(file)? else {
            continue;
        };
        let Some(pid) = record
            .as_u64()
            .or_else(|| record["pid"].as_u64())
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
        else {
            continue;
        };
        if pid != std::process::id()
            && ProcessIdentity::read(pid)
                .map_err(|source| at(&files.path(file), source))?
                .is_some()
            && !anothers(pid)
        {
            running.push(*role);
        }
    }
    if agents_held(files)? {
        running.push("coding agents' processes");
    }
    Ok(running)
}

/// Whether a coding agent's holder still runs here, as its record in `run/agents/hold` names it.
/// What ended holders leave there (their last output in `evidence`, `lifecycle.log`, the record of
/// one that was killed) isn't one. A record that can't be read may be.
fn agents_held(files: &Files) -> Result<bool, Error> {
    const HOLD: &str = "run/agents/hold";
    let names = files.names(HOLD)?;
    for name in &names {
        if let Some(id) = name.strip_suffix(".json") {
            let Some(record) = files.read::<Value>(&format!("{HOLD}/{id}.json"))? else {
                continue;
            };
            let process = serde_json::from_value::<ProcessIdentity>(record["process"].clone());
            let gone = match (process, record["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())) {
                (Ok(process), _) => process.state() == ProcessState::Stale,
                // (A holder from before 0.8 noted only its number.)
                (Err(_), Some(pid)) => matches!(ProcessIdentity::read(pid), Ok(None)),
                (Err(_), None) => false,
            };
            if !gone {
                return Ok(true);
            }
        } else if let Some(id) = name.strip_suffix(".journal")
            && !names.contains(&format!("{id}.json"))
        {
            // (One just starting writes its journal before its record; one that never got to it
            // left its journal long ago.)
            let journal = files.path(&format!("{HOLD}/{name}"));
            if fs::metadata(&journal)
                .and_then(|entry| entry.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < Duration::from_secs(60)))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn claim(files: &Files, path: &str) -> Result<OwnedLock, Error> {
    let path = files.path(path);
    OwnedLock::acquire(&path, Duration::from_secs(3)).map_err(|source| at(&path, source))
}

fn at(path: &Path, source: io::Error) -> Error {
    Error::File {
        action: "checking uninstall at",
        path: PathBuf::from(path),
        source,
    }
}

fn refusal(message: &str) -> Outcome {
    Outcome {
        status: 1,
        value: json!({"result": "refused", "message": message}),
        note: Some(message.into()),
    }
}
