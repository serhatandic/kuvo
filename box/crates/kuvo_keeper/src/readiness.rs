use std::{io, path::Path, time::Duration};

use kuvo_os::process::ProcessIdentity;
use kuvo_server::ServeRecord;
use kuvo_store::{files, home::Home, starting};
use serde_json::Value;

pub(crate) fn probe_client() -> io::Result<reqwest::Client> {
    client(Duration::from_secs(2))
}

pub(crate) fn client(waits: Duration) -> io::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(waits)
        // (Each request on a connection of its own: what's wrong with one says nothing of the next.)
        .pool_max_idle_per_host(0)
        .build()
        .map_err(io::Error::other)
}

/// Readiness belongs to the resident that published this generation. An old listener
/// on the same port, an earlier resident, or a server still binding does not pass.
pub async fn resident_info(home: &Path, pid: u32) -> io::Result<Option<Value>> {
    probe(&probe_client()?, &home.join("run"), pid).await
}

pub(crate) async fn probe(
    client: &reqwest::Client,
    run: &Path,
    pid: u32,
) -> io::Result<Option<Value>> {
    Ok(check(client, run, pid).await?.ok())
}

/// Write only fixed startup milestones. The latest one is always kept, for the keeper to see that this
/// start moves on. During a trial it's also kept beside the trial: on an older shell
/// keeper the last milestone remains even when the replacement's serve.log is
/// truncated by the rollback. It identifies the trial and process, not user data.
pub fn note_startup(home: &Path, generation: uuid::Uuid, phase: &str) {
    let run = home.join("run");
    if let Err(error) = starting::note(&run, phase) {
        eprintln!("Noting how far this start is: {error}");
    }
    let Ok(Some(previous)) = crate::Release::read(&run.join("previous")) else {
        return;
    };
    let Some(release) = selected_release(home) else {
        return;
    };
    if previous == release {
        return;
    }
    let entry = format!(
        "{}\n{}\n{}\n{}\n",
        std::process::id(),
        release,
        generation,
        phase
    );
    if let Err(error) =
        files::write_atomic_unflushed(&run.join("update-startup-progress"), entry.as_bytes())
    {
        eprintln!("Recording startup progress: {error}");
    }
}

fn selected_release(home: &Path) -> Option<crate::Release> {
    files::text_of(&home.join(crate::SELECTOR))
        .or_else(|| {
            std::fs::read_link(home.join("bin"))
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
        })
        .and_then(|text| text.trim().parse().ok())
}

pub async fn resident_info_diagnostic(home: &Path, pid: u32) -> io::Result<Value> {
    check(&probe_client()?, &home.join("run"), pid)
        .await?
        .map_err(io::Error::other)
}

/// The process of the resident recorded here.
pub(crate) fn resident(home: &Home) -> io::Result<Option<u32>> {
    let Some(record) = files::read(&home.run().join("serve.json"))? else { return Ok(None) };
    Ok(Some(serde_json::from_slice::<ServeRecord>(&record)?.pid))
}

/// Whether the resident recorded here runs: that very process, not another program given its number
/// since. A record nobody can read names none.
pub fn resident_runs(home: &Home) -> io::Result<bool> {
    let Some(bytes) = files::read(&home.run().join("serve.json"))? else { return Ok(false) };
    let Ok(record) = serde_json::from_slice::<ServeRecord>(&bytes) else { return Ok(false) };
    let process = match ProcessIdentity::read(record.pid) {
        Ok(Some(process)) if !kuvo_os::process::of_another_account(record.pid) => process,
        Ok(_) => return Ok(false),
        // (Windows: the system's own, or another account's.)
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(false),
        Err(error) => return Err(error),
    };
    // (One from a release that didn't say when it started is known by what it was started as.)
    match record.start_identity {
        Some(started) => Ok(process.start_identity == started),
        None => Ok(process.command_line()?.is_some_and(|line| line.names("serve"))),
    }
}

/// Names the start of the resident that takes requests now. It's recorded, and its port is open, long
/// before that: until then it's starting.
const ANSWERS: &str = "serve.answers";

/// The resident takes requests from here on.
pub fn note_serving(home: &Path, generation: uuid::Uuid) {
    if let Err(error) = files::write_atomic_unflushed(&home.join("run").join(ANSWERS), generation.to_string().as_bytes()) {
        eprintln!("Noting that this start takes requests: {error}");
    }
    if let Err(error) = starting::over(&home.join("run")) {
        eprintln!("Noting that this start is over: {error}");
    }
}

/// Where the resident `pid` is with its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    /// It takes requests.
    Over,
    /// It's at a step it reached at this time.
    At { reached: i64, step: String },
    /// It doesn't say how far it is: one from before this, or it hasn't got to its first step.
    Unsaid,
}

pub(crate) fn start(run: &Path, pid: u32) -> io::Result<Start> {
    let Some(record) = record(run, pid)? else { return Ok(Start::Unsaid) };
    if files::text_of(&run.join(ANSWERS)).is_some_and(|start| start.trim() == record.generation.to_string()) {
        return Ok(Start::Over);
    }
    Ok(match starting::step(run).filter(|step| step.pid == pid) {
        Some(step) => Start::At { reached: step.reached, step: step.name },
        None => Start::Unsaid,
    })
}

/// When the resident `pid` says it started.
pub(crate) fn started_at(run: &Path, pid: u32) -> io::Result<Option<i64>> {
    Ok(record(run, pid)?.and_then(|record| i64::try_from(record.started_at).ok()))
}

/// Whether the resident gives any answer at all, right or wrong. None: it has no record to ask it by.
pub(crate) async fn answers(client: &reqwest::Client, run: &Path, pid: u32) -> io::Result<Option<bool>> {
    let Some(record) = record(run, pid)? else { return Ok(None) };
    Ok(Some(ask(client, &record).await.is_ok()))
}

fn record(run: &Path, pid: u32) -> io::Result<Option<ServeRecord>> {
    Ok(files::read(&run.join("serve.json"))?
        .and_then(|bytes| serde_json::from_slice::<ServeRecord>(&bytes).ok())
        .filter(|record| record.pid == pid))
}

async fn ask(client: &reqwest::Client, record: &ServeRecord) -> reqwest::Result<reqwest::Response> {
    let endpoint = format!("http://127.0.0.1:{}/kuvo/info", record.port);
    client.get(endpoint).basic_auth("opencode", Some(&record.password)).send().await
}

pub(crate) async fn check(
    client: &reqwest::Client,
    run: &Path,
    pid: u32,
) -> io::Result<Result<Value, String>> {
    let Some(record) = record(run, pid)? else {
        return Ok(Err(
            "The resident has not published a discovery record for this start".into(),
        ));
    };
    let failure = |reason: &str| {
        let progress = files::text_of(&run.join("update-startup-progress")).and_then(|entry| {
            let mut lines = entry.lines();
            (lines.next()?.parse::<u32>().ok()? == pid).then_some(())?;
            let release = lines.next()?.parse::<crate::Release>().ok()?;
            (Some(release) == selected_release(run.parent()?)).then_some(())?;
            (lines.next()?.parse::<uuid::Uuid>().ok()? == record.generation).then_some(())?;
            Some(lines.next()?.to_owned())
        });
        Err(match progress {
            Some(phase) => format!("{reason}; last startup step: {phase}"),
            None => reason.to_owned(),
        })
    };
    let Some(build) = files::read(&run.join("link.version"))? else {
        return Ok(failure("The resident has not published its build"));
    };
    let Ok(reply) = ask(client, &record).await else {
        return Ok(failure("No resident answered the local health request"));
    };
    if reply.status() != 200 {
        return Ok(failure("The local health request did not return HTTP 200"));
    }
    let Ok(body) = reply.json::<Value>().await else {
        return Ok(failure("The resident returned an unreadable health reply"));
    };
    let generation = record.generation.to_string();
    if body["serverGeneration"].as_str() != Some(&generation) {
        return Ok(failure("The resident answered for a different start"));
    }
    if !body["serverBuild"]
        .as_str()
        .is_some_and(|value| value.as_bytes() == build)
    {
        return Ok(failure("The resident answered for a different build"));
    }
    Ok(Ok(body))
}
