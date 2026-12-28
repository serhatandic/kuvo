//! Update status and peer reminders to check this computer's feed.
//! COMPAT(2027-03-11): The retained legacy installer repair.
//! Goes once no supported upgrade, repair or rollback can reach this older installation.

mod progress;
mod released_machines;
mod retry;
mod summary;

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use kuvo_keeper::{
    fleet::{self, Candidate, Fetcher},
    manifest::{local_target, update_keys},
    prepare_command::is_scratch,
    update_status, updater,
};
use kuvo_peers::{
    directory::{CannotUpdate, ComputerKey, FeedProblem, PreparedRelease, UpdateFacts, UpdaterFacts},
    reach::UpdatePresence,
    setup_lists::{BridgeAdmission, BridgeUpdate, Reader, ResidentPeers, UpdatePublication, View},
};
use kuvo_setup::SetupHandle;
use kuvo_store::home::Home;
use serde_json::Value;
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

const UPDATING: &str = "It's updating already.";
/// How often an update under way is looked at again, for an updater that ended without a word.
const STILL_WORKING: Duration = Duration::from_secs(30);

pub struct Worker {
    home: Home,
    checks: mpsc::Sender<Check>,
    reader: Reader,
    task: JoinHandle<()>,
    _compat_updater: Option<kuvo_os::process::ChildGroup>,
    /// Replaces a keeper that can't replace itself (Windows, one from before).
    replaces: JoinHandle<()>,
}

/// The rental lease can check whether the independent keeper is doing work
/// and prompt it to check after the guest wakes. Neither operation authorizes
/// a release; the keeper still follows only the signed schedule.
pub(crate) struct RentalWake {
    home: Home,
    standby: Option<kuvo_store::rental::Standby>,
}

impl RentalWake {
    pub(crate) fn woke(&mut self) {
        self.standby = None;
        if let Err(error) = updater::request_check(&self.home) {
            eprintln!("Requesting a release check after wake: {error}");
        }
    }

    pub(crate) fn home(&self) -> Home {
        self.home.clone()
    }

    pub(crate) fn can_sleep(&mut self, overdue: Duration) -> bool {
        self.standby = kuvo_store::rental::standby(self.home.root(), overdue);
        self.standby.is_some()
    }
}

impl Worker {
    pub(crate) fn rental_wake(&self) -> RentalWake {
        RentalWake {
            home: self.home.clone(),
            standby: None,
        }
    }

    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.task.abort();
        self.replaces.abort();
    }
}

enum Check {
    JoiningRetry(String, oneshot::Sender<bool>),
}

fn update_config(home: &Home, profile: &Path) -> Option<(Vec<String>, bool)> {
    // (A test's feed, or its stand-in for the releases the keeper picks a channel's feed under.)
    let config = std::env::var("KUVO_TEST_RELEASE_FEED")
        .or_else(|_| std::env::var("KUVO_TEST_RELEASES"))
        .ok()
        .zip(std::env::var("KUVO_TEST_RELEASE_KEY").ok());
    let scratch = is_scratch(home).ok()?;
    match config {
        Some((_, key)) if scratch => Some((update_keys(Some(&key)), true)),
        _ if !scratch && fleet::checked_home(home, profile) => Some((update_keys(None), false)),
        _ => None,
    }
}

pub fn resident_pack(home: &Home, profile: &Path) -> Option<kuvo_keeper::Release> {
    let (keys, _) = update_config(home, profile)?;
    fleet::resident_pack(home, &keys)
}

pub fn installed_bridge(home: &Home, profile: &Path) -> Option<BridgeAdmission> {
    let (key, _) = update_config(home, profile)?;
    let selected = fleet::selected(home).ok()??;
    let running = Candidate::verify(fleet::installed_envelope(home, &selected)?, &key).ok()?;
    if running.local().ok()?.target().ok()? != selected {
        return None;
    }
    let bridge = running.bridge(&key).ok()??.local().ok()?;
    let local_trial = fleet::installed(home).ok()?.1.is_some_and(|working| {
        working != selected && bridge.target().is_ok_and(|target| target == working)
    });
    Some(BridgeAdmission {
        release: PreparedRelease {
            version: bridge.version,
            sha256: bridge.sha256,
        },
        local_trial,
    })
}

/// The retained manual engine copies have their own lifetime, including on a
/// machine that never checks a feed and a Mac whose Helper serves it.
pub fn sweep_backups(home: Home, _own_mac: bool) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_targets(Vec::new(), vec![(home.updates().join("backups"), false)]);
        loop {
            let current = home.clone();
            let due = match tokio::task::spawn_blocking(move || {
                fleet::prune_engine_backups_until(&current)
            })
            .await
            .map_err(io::Error::other)
            .and_then(|result| result)
            {
                // Convert a SystemTime deadline to a monotonic timer without rounding.
                Ok(Some(at)) => Some(
                    Instant::now()
                        + at.duration_since(std::time::SystemTime::now())
                            .unwrap_or_default(),
                ),
                Ok(None) => None,
                Err(error) => {
                    eprintln!("Removing expired engine backup copies: {error}");
                    Some(Instant::now() + Duration::from_secs(60))
                }
            };
            tokio::select! {
                _ = files.changed() => {},
                _ = async {
                    match due {
                        Some(at) => timer_fires::sleep_until(Timer::BackupPrune, at).await,
                        None => std::future::pending().await,
                    }
                } => {},
            }
        }
    })
}

/// Announce the confirmed signed build before the rental's first worker round.
fn rental_installation(home: &Home, keys: &[String]) -> Option<UpdateFacts> {
    let working = fleet::installed(home).ok()?.1?;
    let signed = Candidate::verify(fleet::installed_envelope(home, &working)?, keys).ok()?;
    let pack = signed.local().ok()?;
    (pack.target().ok()? == working).then_some(UpdateFacts {
        kuvo: Some(pack.version),
        release_target: Some(local_target().ok()?.into()),
        installed_sha256: Some(pack.sha256),
        ..UpdateFacts::default()
    })
}

pub async fn start(
    home: Home,
    profile: &Path,
    peers: Arc<ResidentPeers>,
    setup: SetupHandle,
    _engine: kuvo_engine::Engine,
) -> Option<Worker> {
    let (key, scratch) = update_config(&home, profile)?;
    if kuvo_os::rental::rented(home.root()) {
        if let Some(facts) = rental_installation(&home, &key) {
            peers.announce_update(Arc::new(UpdatePublication {
                facts,
                ..UpdatePublication::default()
            })).await;
        }
    }
    let (checks, mut requests) = mpsc::channel(8);
    let compat_updater = start_compat_updater(&home, scratch);
    let replaces = tokio::spawn(kuvo_keeper::own::replace_the_old(home.clone()));
    let reader = peers.reader();
    let summary = summary::History::load(&home);
    let mut status = StatusPublisher {
        home: home.clone(),
        peers,
        setup,
        key,
        fetcher: Fetcher::of(&home),
        released_machines: released_machines::Checks::new(scratch),
        last_sent: None,
        nudges: BTreeMap::new(),
        summary,
    };
    let task = tokio::spawn(async move {
        let mut peers = status.peers.reader();
        let mut view = peers.view();
        let mut setup = status.setup.clone();
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        let home = &status.home;
        files.set_files(vec![
            home.root().join(kuvo_keeper::SELECTOR),
            home.bin(),
            home.root().join("machines.json"),
            // (Betas or not: which feed its last look and its offer have to be of.)
            home.root().join(kuvo_store::kuvo_updates::FILE),
            home.run().join("previous"),
            home.run().join("fleet-ready.json"),
            home.run().join("keeper-feed.json"),
            home.run().join("keeper-feed-failure.json"),
            home.run().join("fleet-cannot.json"),
            home.run().join("update-cannot"),
            // (What its updater is doing, and how its last look for a release went.)
            home.run().join(updater::STEP),
            home.run().join("update.json"),
        ]);
        loop {
            if let Err(error) = status.round().await {
                eprintln!("Reading Kuvo's update status: {error}");
            }
            let deadline = status.next_round();
            tokio::select! {
                _ = async { match deadline { Some(at) => timer_fires::sleep_until(Timer::UpdateDeadline, at).await, None => std::future::pending().await } } => {},
                changed = update_peers_changed(&mut peers, &mut view) => if changed.is_err() { return },
                changed = setup.changed() => if !changed { return },
                _ = files.changed() => {},
                request = requests.recv() => match request {
                    Some(Check::JoiningRetry(id, answer)) => {
                        let _ = answer.send(status.released_machines.retry(&status.home, &id).unwrap_or(false));
                    }
                    None => return,
                }
            }
        }
    });
    Some(Worker {
        home,
        checks,
        reader,
        task,
        _compat_updater: compat_updater,
        replaces,
    })
}

/// Bootstrap the independent updater and its rescue job from a compatible
/// resident, including when the previous release still owns updates.
fn start_compat_updater(home: &Home, scratch: bool) -> Option<kuvo_os::process::ChildGroup> {
    if !updater::needs_compat_start(home, scratch) {
        return None;
    }
    let result = (|| -> io::Result<_> {
        let mut launch =
            kuvo_os::process::Spawn::new(std::env::current_exe()?, std::env::vars_os().collect());
        launch.args = vec!["keep".into(), "updates".into()];
        launch
            .env
            .insert("KUVO_HOME".into(), home.root().as_os_str().into());
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.run().join("keeper-updates.log"))?;
        launch.stdout = kuvo_os::process::Stdio::File(log.try_clone()?);
        launch.stderr = kuvo_os::process::Stdio::File(log);
        let mut child = launch.spawn()?;
        // A disposable direct-resident fixture owns its child and stops it.
        // Installed computers keep the updater across resident exits.
        if !scratch {
            child.leave_running_on_drop();
        }
        Ok(child)
    })();
    match result {
        Ok(child) => Some(child),
        Err(error) => {
            eprintln!("Starting the separate updater: {error}");
            None
        }
    }
}

/// Transfer chunks, conversation mail and local publications also advance the shared
/// peer watch. Do not run a fleet round for every chunk; only changes to the inputs
/// of the update status rows need an immediate round.
async fn update_peers_changed(
    peers: &mut Reader,
    before: &mut Arc<View>,
) -> Result<(), watch::error::RecvError> {
    loop {
        peers.changed().await?;
        let now = peers.now();
        let after = peers.view();
        let changed = before.relay_connected != after.relay_connected
            || before.roster.here != after.roster.here
            || before.roster.main != after.roster.main
            || before.roster.name != after.roster.name
            || before.roster.members.len() != after.roster.members.len()
            || before
                .roster
                .members
                .iter()
                .zip(&after.roster.members)
                .any(|(a, b)| {
                    a.key != b.key
                        || a.address != b.address
                        || a.name != b.name
                        || a.kind != b.kind
                        || before.advertises(&a.key, kuvo_peers::manage::RENTAL_GUEST_FEATURE)
                            != after.advertises(&b.key, kuvo_peers::manage::RENTAL_GUEST_FEATURE)
                        || before.peer_updates(&a.key, now) != after.peer_updates(&b.key, now)
                });
        *before = after;
        if changed {
            return Ok(());
        }
    }
}

#[derive(Clone)]
struct Status {
    home: Home,
    profile: PathBuf,
    reader: Option<Reader>,
}

impl Status {
    async fn read(&self) -> io::Result<Value> {
        let mut body = update_status::read(&self.home, &self.profile)?;
        let keys = fleet::trusted_keys(&self.home);
        let pending_ready = updater::feed_candidate(&self.home, &keys)
            .filter(|candidate| {
                candidate.newer_than(
                    fleet::installed(&self.home)
                        .ok()
                        .and_then(|(version, _)| version)
                        .as_deref(),
                )
            })
            .is_some_and(|candidate| candidate.is_prepared(&self.home).unwrap_or(false));
        let running = fleet::installed(&self.home)
            .ok()
            .and_then(|(version, _)| version);
        let candidate = updater::feed_candidate(&self.home, &keys);
        let newest = match &self.reader {
            Some(reader) => setup_newest(
                &reader.view(),
                reader.now(),
                [running.as_deref(), candidate.as_ref().map(Candidate::version)],
            ),
            None => newest([running.as_deref(), candidate.as_ref().map(Candidate::version)]
                .into_iter()
                .flatten())
            .map(str::to_owned),
        };
        // (Up to date, whatever its own feed check says, where it runs the newest version any of
        // its computers knows of: a failed check isn't a failed update.)
        let up_to_date = !behind(running.as_deref(), newest.as_deref());
        // (A failed check says no version and no release it went to: a rollback or a release that
        // didn't switch says one.)
        let failed_check = body["last"]["result"] == "failed"
            && body["last"].get("from").is_none()
            && body["last"].get("to").is_none()
            && body["last"]["version"].is_null();
        if up_to_date && failed_check && updater::feed_failing(&self.home, &keys) {
            body["last"] = Value::Null;
        }
        if !pending_ready
            && fleet::trial_release(&self.home)?.is_none()
            && !up_to_date
            && let Some(trouble) = updater::feed_trouble(&self.home, &keys)
        {
            let name = self
                .reader
                .as_ref()
                .map(|reader| reader.view().roster.local().name.clone())
                .unwrap_or_else(|| "This computer".into());
            body["last"] = serde_json::json!({
                "at": trouble.since,
                "result": "failed",
                "message": feed_warning(&name, Some(&feed_problem(&trouble))),
            });
        }
        Ok(body)
    }
}

/// How far this computer is with the release its own row names next, as `kuvo/info` says it
/// (`releaseStep`); none where the row has nothing next. The row says which release that is; whether
/// it's being worked on now, only the updater knows.
pub(crate) fn release_step(row: &kuvo_protocol::routes::types::PostKuvoUpdateRetryStatus202, doing: updater::Doing) -> Option<&'static str> {
    use kuvo_protocol::routes::types::{PostKuvoUpdateRetryStatus202 as Row, PostKuvoUpdateRetryStatus202ObjectState as State};
    use updater::Doing;
    let prepared = match row {
        Row::Updating(_) => true,
        Row::Behind(_) => false,
        Row::Object(row) => match row.state {
            State::Ready => true,
            State::GettingReady => false,
            State::Off => return Some("off"),
        },
        Row::UpToDate(_) | Row::Cannot(_) | Row::Failed(_) => return None,
    };
    Some(match (prepared, doing) {
        (true, Doing::Installing) => "switching",
        (true, _) => "ready",
        (false, Doing::Preparing | Doing::Installing) => "getting-ready",
        (false, _) => "found",
    })
}

/// What this computer's updater says of itself, as the others hear it: what it's working on, and how
/// its last look went. A look under way isn't told: each would send word twice, every few minutes.
fn updater_facts(home: &Home, release: Option<&str>) -> UpdaterFacts {
    use updater::Doing;
    let doing = match updater::doing(home) {
        Doing::Preparing => Some(UpdaterFacts::PREPARING),
        Doing::Installing => Some(UpdaterFacts::INSTALLING),
        Doing::Nothing | Doing::Looking => None,
    };
    let (check, checked, problem) = last_look(home, Doing::Nothing);
    UpdaterFacts {
        doing: doing.map(str::to_owned),
        check,
        checked_at: checked.and_then(|at| at.as_i64()),
        problem: problem.map(|why| why.chars().take(300).collect()),
        release: release.map(str::to_owned),
    }
}

/// How this computer's last look for a release went, as `kuvo/info` says it (`releaseCheck`,
/// `releaseChecked`, `releaseCheckProblem`); nothing where its record can't be read.
pub(crate) fn last_look(home: &Home, doing: updater::Doing) -> (Option<String>, Option<serde_json::Number>, Option<String>) {
    use kuvo_protocol::update_menu::Looked;
    use update_status::Found;
    let (found, at) = match update_status::last_look(home) {
        Ok(look) => look,
        Err(error) => {
            eprintln!("Reading the last update check: {error}");
            return (None, None, None);
        }
    };
    let (looked, problem) = match found {
        _ if doing == updater::Doing::Looking => (Looked::Checking, None),
        Found::Never => (Looked::Never, None),
        Found::NothingNewer => (Looked::NothingNewer, None),
        Found::Newer => (Looked::Found, None),
        Found::Failed => (Looked::Failed, None),
        Found::Blocked(why) => (Looked::Blocked, Some(why).filter(|why| !why.is_empty())),
    };
    (Some(looked.word().into()), at.map(Into::into), problem)
}

pub fn register_check(
    routes: &mut kuvo_server::Registry,
    home: Home,
    profile: PathBuf,
    worker: Option<&Worker>,
) {
    use kuvo_protocol::routes::{get_kuvo_update as read, post_kuvo_update as update};
    use kuvo_server::{Access, Refusal, RouteReply};

    let checks = worker.map(|worker| worker.checks.clone());
    let status = Status {
        home,
        profile,
        reader: worker.map(|worker| worker.reader.clone()),
    };
    let read_status = status.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |_| {
        let status = read_status.clone();
        async move {
            let result: io::Result<_> =
                async { Ok(serde_json::from_value(status.read().await?)?) }.await;
            result.map(RouteReply::json::<200>).map_err(|error| {
                Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            })
        }
    });
    retry::register(routes);
    retry::register_joining(routes, checks.clone());
    register_offer(routes);
    routes.register_decoded::<update::Spec, _, _, _>(
        Access::Any,
        |body| {
            serde_json::from_slice(body).map_err(|_| {
                Refusal::new(http::StatusCode::BAD_REQUEST, "Say to update now (now).")
            })
        },
        move |_| {
            let status = status.clone();
            async move {
                let internal = |error: io::Error| {
                    Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                };
                let busy = || Refusal::new(http::StatusCode::CONFLICT, UPDATING);
                let home = status.home.clone();
                let mut status = status.read().await.map_err(internal)?;
                if let Some(blocked) = status["blocked"].as_str() {
                    return Err(Refusal::new(http::StatusCode::CONFLICT, blocked));
                }
                if fleet::stopped(&home) {
                    return Err(Refusal::new(
                        http::StatusCode::CONFLICT,
                        "This computer’s box is stopped.",
                    ));
                }
                if !updater::owns_updates(&home) || updater::busy(&home) {
                    return Err(busy());
                }
                // (One that couldn't be made ready waits no longer for its next try.)
                updater::try_again(&home).map_err(internal)?;
                status["updating"] = "checking".into();
                serde_json::from_value(status)
                    .map(RouteReply::json::<202>)
                    .map_err(|error| internal(error.into()))
            }
        },
    );
}

fn register_offer(routes: &mut kuvo_server::Registry) {
    use kuvo_protocol::routes::post_kuvo_box_update as offer;
    use kuvo_server::{Access, Refusal};
    routes.register::<offer::Spec, _, _>(Access::Any, move |_| async move {
        Err(Refusal::new(
            http::StatusCode::CONFLICT,
            "Updates come from Kuvo’s signed release feed.",
        ))
    });
}

pub fn register_helper_stop(routes: &mut kuvo_server::Registry, home: Home, mac: bool) {
    use kuvo_protocol::routes::post_kuvo_box_stop as stop;
    use kuvo_server::{Access, Caller, Refusal, RouteReply, Transport};

    routes.register::<stop::Spec, _, _>(Access::Any, move |call| {
        let home = home.clone();
        async move {
            if !matches!(call.request.caller, Caller::Local(Transport::Http { .. })) {
                return Err(Refusal::new(
                    http::StatusCode::FORBIDDEN,
                    format!("Kuvo on this {kind} is stopped only on this {kind}.", kind = kuvo_os::platform::KIND_NAME),
                ));
            }
            if !crate::box_at_work::stops(home.root(), mac) {
                return Err(Refusal::new(
                    http::StatusCode::CONFLICT,
                    "Kuvo is stopped this way only where its app can start it again.",
                ));
            }
            kuvo_keeper::pause::pause(&home).map_err(|error| {
                Refusal::new(
                    http::StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Kuvo on this {} couldn't be stopped: {error}", kuvo_os::platform::KIND_NAME),
                )
            })?;
            Ok(RouteReply::json::<202>(stop::Status202 {
                stopping: Default::default(),
            }))
        }
    });
}

struct StatusPublisher {
    home: Home,
    peers: Arc<ResidentPeers>,
    setup: SetupHandle,
    key: Vec<String>,
    fetcher: Fetcher,
    released_machines: released_machines::Checks,
    last_sent: Option<Arc<UpdatePublication>>,
    /// Last newer version heard from each peer, so periodic announcements don't repeat the hint.
    nudges: BTreeMap<ComputerKey, String>,
    summary: summary::History,
}

/// Why `name` can't update, as its feed check last failed (none: a computer from before said no
/// why), with advice that fits.
fn feed_warning(name: &str, problem: Option<&FeedProblem>) -> String {
    match problem.map(|problem| (problem.cause.as_str(), problem.host.as_deref(), problem.status)) {
        Some(("lookup", Some(host), _)) => format!(
            "{name} can't look up {host}, where Kuvo's release feed is, so it can't update. Check its DNS settings."
        ),
        Some(("lookup", None, _)) => format!(
            "{name} can't look up the address of Kuvo's release feed, so it can't update. Check its DNS settings."
        ),
        Some(("timeout", ..)) => format!(
            "Kuvo's release feed didn't answer {name} in time, so it can't update. Check its internet connection."
        ),
        Some(("answer", _, Some(status))) => format!(
            "Kuvo's release feed answered {name} with an error ({status}), so it can't update yet. It tries again by itself."
        ),
        _ => format!(
            "{name} can't reach Kuvo's release feed, so it can't update. Check its internet connection."
        ),
    }
}

/// A feed's trouble as computers tell each other.
fn feed_problem(trouble: &updater::FeedTrouble) -> FeedProblem {
    use updater::FeedCause;
    let (cause, status) = match trouble.cause {
        Some(FeedCause::Lookup) => ("lookup", None),
        Some(FeedCause::Connect) => ("connect", None),
        Some(FeedCause::Timeout) => ("timeout", None),
        Some(FeedCause::Answer { status }) => ("answer", Some(status)),
        None => ("unknown", None),
    };
    FeedProblem {
        cause: cause.into(),
        host: trouble.host.clone(),
        status,
    }
}

/// The newest of `versions`, by release order.
fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    versions
        .into_iter()
        .filter_map(|version| Some((kuvo_store::release_version::order(version)?, version)))
        .max()
        .map(|(_, version)| version)
}

fn peer_newest(facts: &UpdateFacts) -> Option<&str> {
    newest(
        [
            facts.kuvo.as_deref(),
            facts.staged.as_ref().map(|ready| ready.version.as_str()),
            facts.switching.as_ref().map(|ready| ready.version.as_str()),
        ]
        .into_iter()
        .flatten(),
    )
}

/// The newest version any computer of the setup has, by what each said last (what it runs, has
/// ready or switches to), with `own`: this computer's.
fn setup_newest<'a>(view: &View, now: kuvo_peers::reach::Millis, own: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    let mut versions: Vec<String> = own.into_iter().flatten().map(str::to_owned).collect();
    for peer in &view.roster.members {
        if let Some(facts) = view.peer_update(&peer.key, now).1
            && let Some(version) = peer_newest(&facts)
        {
            versions.push(version.to_owned());
        }
    }
    newest(versions.iter().map(String::as_str)).map(str::to_owned)
}

/// Whether a computer running `running` is behind `newest`: only then can it fail to update.
fn behind(running: Option<&str>, newest: Option<&str>) -> bool {
    use kuvo_store::release_version::order;
    newest.and_then(order) > running.and_then(order)
}

/// A computer that can't update to `target`, the newest version its setup knows of, as its feed
/// is unreachable.
fn feed_warning_row(
    name: &str,
    facts: &UpdateFacts,
    target: &str,
    release: Option<&Candidate>,
) -> kuvo_protocol::routes::types::PostKuvoUpdateRetryStatus202 {
    let sha256 = release
        .filter(|release| release.version() == target)
        .and_then(|release| {
            facts
                .release_target
                .as_deref()
                .and_then(|target| release.pack_digest(target))
        });
    let mut row = CannotUpdate {
        release: PreparedRelease {
            version: target.into(),
            sha256: sha256.unwrap_or("").into(),
        },
        reason: feed_warning(name, facts.feed_problem.as_ref()),
        fixable: true,
        refused: false,
    }
    .row(facts.kuvo.clone(), facts.installed_sha256.clone(), false);
    if let kuvo_protocol::routes::types::PostKuvoUpdateRetryStatus202::Cannot(ref mut row) = row {
        row.target_sha256 = sha256.map(str::to_owned);
    }
    row
}

impl StatusPublisher {
    fn next_round(&self) -> Option<Instant> {
        let view = self.peers.reader().view();
        let primary = view.roster.main.is_none() && view.roster.members.is_empty()
            || view.roster.main.is_some() && view.roster.main == view.roster.here;
        // (An updater that ends in the middle writes nothing more: what it was doing is read again
        // while the others are told it's at it.)
        let working = self
            .last_sent
            .as_ref()
            .and_then(|sent| sent.facts.updater.as_ref())
            .is_some_and(UpdaterFacts::under_way)
            .then(|| Instant::now() + STILL_WORKING);
        // Else only the existing authenticated installer repair has a timer here.
        let repair = (primary
            && self.home.root().join("machines.json").is_file()
            && self
                .last_sent
                .as_ref()
                .is_some_and(|sent| sent.facts.installed_sha256.is_some()))
        .then(|| {
            self.released_machines
                .deadline()
                .max(Instant::now() + Duration::from_secs(2))
        });
        [working, repair].into_iter().flatten().min()
    }

    async fn round(&mut self) -> io::Result<()> {
        let (version, working) = fleet::installed(&self.home)?;
        let reader = self.peers.reader();
        let view = reader.view();
        let now = reader.now();
        let main = view.roster.main;
        let standalone = main.is_none() && view.roster.members.is_empty();
        let local_main = main.is_some() && main == view.roster.here;
        let running = working
            .as_ref()
            .and_then(|working| fleet::installed_envelope(&self.home, working))
            .and_then(|body| Candidate::verify(body, &self.key).ok())
            .filter(|signed| {
                !kuvo_os::rental::rented(self.home.root())
                    || signed.local().ok().and_then(|pack| pack.target().ok()).as_ref() == working.as_ref()
            });
        let candidate = updater::feed_candidate(&self.home, &self.key)
            .filter(|candidate| candidate.newer_than(version.as_deref()));
        self.released_machines
            .tick(
                &self.home,
                running
                    .as_ref()
                    .filter(|_| (local_main || standalone) && candidate.is_none()),
                &self.fetcher,
                &self.setup,
                standalone,
            )
            .await;
        let target = local_target()?;
        let installed_sha256 = running
            .as_ref()
            .and_then(|running| running.local().ok())
            .map(|pack| pack.sha256);
        let trial = fleet::trial_release(&self.home)?.and_then(|selected| {
            let envelope = fleet::installed_envelope(&self.home, &selected)?;
            let release = Candidate::verify(envelope, &self.key).ok()?;
            let local = release.local().ok()?;
            (local.target().ok()? == selected).then_some((
                release,
                PreparedRelease {
                    version: local.version,
                    sha256: local.sha256,
                },
            ))
        });
        let mut facts = UpdateFacts {
            betas: version.as_deref().map(|version| kuvo_store::kuvo_updates::gets_betas(kuvo_store::kuvo_updates::betas(self.home.root()), version)),
            kuvo: version,
            release_target: Some(target.into()),
            installed_sha256,
            // COMPAT(2027-03-11): Readers from before the independent keeper still learn the
            // confirmed signed release this way. A new keeper ignores peer
            // choices and always follows its own feed.
            // Goes when all supported peers, clients and rollback releases use the replacement.
            running_manifest: running
                .as_ref()
                .map(|release| release.envelope().to_owned()),
            switching: trial.as_ref().map(|(_, local)| local.clone()),
            feed_unreachable: updater::feed_unreachable(&self.home, &self.key),
            feed_problem: updater::feed_trouble(&self.home, &self.key).as_ref().map(feed_problem),
            updater: Some(updater_facts(&self.home, candidate.as_ref().map(Candidate::version))),
            ..UpdateFacts::default()
        };
        if let Some(candidate) = &candidate {
            let local = candidate.local()?;
            let prepared = PreparedRelease {
                version: local.version,
                sha256: local.sha256,
            };
            facts.cannot = retry::Failure::for_release(&self.home, &prepared)?;
            if candidate.is_prepared(&self.home)? {
                facts.cannot = None;
                facts.staged = Some(prepared);
            }
        }
        let signed_release = trial
            .as_ref()
            .map(|(release, _)| release)
            .or(candidate.as_ref())
            .or(running.as_ref());
        let here = view.roster.local();
        // Can't update only where a newer version than it runs is known in the setup: one that
        // runs the newest is up to date, whatever its own feed check says.
        let newest = setup_newest(
            &view,
            now,
            [facts.kuvo.as_deref(), signed_release.map(Candidate::version)],
        );
        let cannot = |facts: &UpdateFacts| {
            facts
                .feed_unreachable
                .then_some(newest.as_deref())
                .flatten()
                .filter(|newest| behind(facts.kuvo.as_deref(), Some(newest)))
        };
        let local_row =
            if let Some(target) = cannot(&facts).filter(|_| facts.staged.is_none() && facts.switching.is_none()) {
                Some(feed_warning_row(&here.name, &facts, target, signed_release))
            } else {
                signed_release.map(|release| {
                    progress::row(release, Some(&facts), UpdatePresence::default(), false, now)
                })
            };
        let members = view.roster.members_by_name();
        // The existing announcement of a staged, switching or running version is the
        // nudge. Only a request to check goes to the keeper, never the peer's offer.
        let known = signed_release
            .map(Candidate::version)
            .or(facts.kuvo.as_deref());
        let mut nudges = BTreeMap::new();
        let peer_rows: BTreeMap<_, _> = members
            .iter()
            .filter_map(|peer| {
                let (presence, facts) = view.peer_update(&peer.key, now);
                if let Some(version) = facts.as_ref().and_then(peer_newest)
                    && behind(known, Some(version))
                {
                    nudges.insert(peer.key, version.to_owned());
                }
                let target = facts.as_ref().and_then(cannot);
                let row = if let Some((facts, target)) = facts.as_ref().zip(target).filter(|(facts, _)| {
                    let pending = facts
                        .staged
                        .iter()
                        .chain(facts.switching.iter())
                        .any(|ready| {
                            signed_release.is_none_or(|release| {
                                release.version() == ready.version
                                    && facts
                                        .release_target
                                        .as_deref()
                                        .and_then(|target| release.pack_digest(target))
                                        == Some(ready.sha256.as_str())
                            })
                        });
                    presence.away_for.is_none() && !pending
                }) {
                    feed_warning_row(&peer.name, facts, target, signed_release)
                } else {
                    let rental = view.advertises(&peer.key, kuvo_peers::manage::RENTAL_GUEST_FEATURE);
                    progress::row(signed_release?, facts.as_ref(), presence, rental, now)
                };
                Some((peer.key, row))
            })
            .collect();
        if nudges
            .iter()
            .any(|(key, version)| self.nudges.get(key) != Some(version))
            && let Err(error) = updater::nudge(&self.home)
        {
            eprintln!("Requesting an early release check: {error}");
        }
        self.nudges = nudges;
        let summary = signed_release.and_then(|release| {
            let local = local_row.as_ref()?;
            let named = std::iter::once((here.name.as_str(), local)).chain(
                members
                    .iter()
                    .filter_map(|peer| Some((peer.name.as_str(), peer_rows.get(&peer.key)?))),
            );
            Some(self.summary.summarize(
                release,
                release.pack_digest(target).map(str::to_owned),
                named,
                now,
            ))
        });
        // COMPAT(2027-03-11): Returning TypeScript computers too old to read a native target
        // first take the stored, signed bridge. Publish its manifest only to
        // those legacy readers; there is no regular peer pack transport.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let bridge = if local_main {
            running
                .as_ref()
                .and_then(|running| running.bridge(&self.key).ok().flatten())
                .and_then(|bridge| {
                    let reference = bridge.local().ok()?;
                    let recipients = view
                        .roster
                        .members
                        .iter()
                        .filter_map(|peer| {
                            let (_, facts) = view.peer_updates(&peer.key, now);
                            (facts.release_target.is_none()
                                && bridge.newer_than(facts.kuvo.as_deref()))
                            .then_some(peer.key)
                        })
                        .collect();
                    Some(BridgeUpdate {
                        recipients,
                        facts: UpdateFacts {
                            kuvo: Some(reference.version),
                            installed_sha256: Some(reference.sha256),
                            running_manifest: Some(bridge.envelope().to_owned()),
                            ..UpdateFacts::default()
                        },
                    })
                })
        } else {
            None
        };
        let publication = UpdatePublication {
            facts,
            bridge,
            local_row,
            peer_rows,
            summary,
        };
        if self.last_sent.as_deref() != Some(&publication) {
            let publication = Arc::new(publication);
            self.last_sent = Some(Arc::clone(&publication));
            self.peers.announce_update(publication).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod feed_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_check_finishing_during_a_status_read_never_reports_the_previous_failure_as_final() {
        finish_during_read(false).await;
        finish_during_read(true).await;
    }

    #[cfg(unix)]
    async fn finish_during_read(legacy: bool) {
        use kuvo_os::process::ProcessIdentity;
        use std::{fs, process};

        let profile = tempfile::tempdir().unwrap();
        let home = Home::new(profile.path().join(".kuvo-code")).unwrap();
        let run = home.run();
        fs::create_dir_all(&run).unwrap();
        let status = Status { home: home.clone(), profile: profile.path().to_owned(), reader: None };
        let failure = |message: &str| update_status::Outcome::Failed { version: None, message: message.into() };
        update_status::note_last(&home, 100, failure("Missing list")).unwrap();
        if legacy {
            fs::create_dir(run.join(".updating")).unwrap();
        } else {
            let owner = ProcessIdentity::read(process::id()).unwrap().unwrap();
            fs::write(run.join("keeper-updater-owner"), serde_json::to_vec(&owner).unwrap()).unwrap();
            fs::write(run.join("keeper-checking"), b"").unwrap();
        }
        assert_eq!(status.read().await.unwrap()["updating"], "checking");

        // Opening the engine record meets the reader inside its request. Hold EOF until
        // the keeper has saved the new result and retired the check marker.
        let pipe = run.join("engine.json");
        assert!(process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let writer = pipe.clone();
        let finish = std::thread::spawn(move || {
            let _writer = fs::OpenOptions::new().write(true).open(&writer).unwrap();
            update_status::note_last(&home, 200, failure("Untrusted list")).unwrap();
            if legacy {
                fs::remove_dir(run.join(".updating")).unwrap();
            } else {
                fs::remove_file(run.join("keeper-checking")).unwrap();
            }
            fs::remove_file(writer).unwrap();
        });
        let during = status.read().await.unwrap();
        // Joining would block if the reader skipped the pipe.
        assert!(!pipe.exists(), "the status read skipped the engine record");
        finish.join().unwrap();
        assert!(during["updating"] == "checking" || during["last"]["at"] == 200, "{during}");
        let after = status.read().await.unwrap();
        assert!(after["updating"].is_null());
        assert_eq!(after["last"]["message"], "Untrusted list");
    }

    #[test]
    fn a_release_it_only_knows_of_is_not_one_its_getting_ready() {
        use updater::Doing::*;
        let row = |state: &str, more: Value| {
            let mut row = serde_json::json!({ "current": "0.8.0-beta.1", "target": "0.8.0-beta.2", "canRetry": false, "state": state });
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            serde_json::from_value(row).expect("a row as the route has it")
        };
        let plain = |state| row(state, serde_json::json!({}));
        let switching = || row("updating", serde_json::json!({ "stage": "switching" }));
        for (row, doing, says) in [
            (plain("behind"), Nothing, Some("found")),
            (plain("behind"), Looking, Some("found")),
            // (The updater began since the row was made.)
            (plain("behind"), Preparing, Some("getting-ready")),
            (plain("getting-ready"), Preparing, Some("getting-ready")),
            (plain("getting-ready"), Nothing, Some("found")),
            (plain("ready"), Nothing, Some("ready")),
            (plain("ready"), Installing, Some("switching")),
            (switching(), Installing, Some("switching")),
            (switching(), Nothing, Some("ready")),
            (plain("up-to-date"), Nothing, None),
        ] {
            assert_eq!(release_step(&row, doing), says, "{row:?}, {doing:?}");
        }
    }

    #[test]
    fn a_computer_behind_the_newest_version_its_setup_knows_is_told_why_it_cant_update() {
        assert_eq!(newest(["0.8.0-beta.9", "0.8.0-beta.61", "0.8.0-beta.60"]), Some("0.8.0-beta.61"));
        assert!(!behind(Some("0.8.0-beta.61"), Some("0.8.0-beta.61")), "up to date on the newest");
        assert!(!behind(Some("0.8.0-beta.61"), None));
        assert!(behind(Some("0.8.0-beta.61"), Some("0.8.0-beta.62")));
        let problem = |cause: &str, host: Option<&str>, status| FeedProblem { cause: cause.into(), host: host.map(str::to_owned), status };
        assert_eq!(
            feed_warning("hetzner", Some(&problem("lookup", Some("mini.example.ts.net"), None))),
            "hetzner can't look up mini.example.ts.net, where Kuvo's release feed is, so it can't update. Check its DNS settings."
        );
        assert_eq!(
            feed_warning("hetzner", Some(&problem("answer", None, Some(503)))),
            "Kuvo's release feed answered hetzner with an error (503), so it can't update yet. It tries again by itself."
        );
        // (A computer from before says no why: what it said before.)
        let before = "hetzner can't reach Kuvo's release feed, so it can't update. Check its internet connection.";
        assert_eq!(feed_warning("hetzner", None), before);
        assert_eq!(feed_warning("hetzner", Some(&problem("connect", None, None))), before);
    }
}
