//! The independent keeper follows the signed release schedule.
//! Only authenticated signed releases cross this interface; the keeper does
//! not read the resident's setup or depend on its event loop.
use std::{fs, io, path::{Path, PathBuf}, time::Duration};

use kuvo_store::{files, home::Home, kuvo_updates};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use crate::{
    fleet::{self, Candidate, Fetcher},
    manifest::ReleaseRef,
    update_status::{self, Outcome, Step},
};

/// Where every public channel's signed feed is, and the second address it's asked for at only where the
/// first can't be reached or has no such file (`crate::fetch`).
pub use kuvo_installed_app::releases::{RELEASES, SECOND_RELEASES};

/// The folder a public channel's feed is in, under [`RELEASES`]. A computer gets betas or only full
/// releases as a person chose (`kuvo_store::kuvo_updates`); where nobody did, by the version it runs.
///
/// | Chosen, else its version | Channel | Folder              |
/// |--------------------------|---------|---------------------|
/// | betas, `0.8.0-beta.N`    | Beta    | `download/beta/`    |
/// | releases, `0.8.0`        | Stable  | `latest/download/`  |
///
/// A computer on a beta that's to get only full releases stays on it until one that's newer is out:
/// no feed ever takes a computer back.
///
/// GitHub's `latest` skips prereleases, so a prerelease channel's feed is on a fixed tag (named
/// after the channel) that each of its releases refreshes, as a stable release refreshes it too.
/// In each folder, a computer reads `boxes.json` until it runs 0.8.0, confirmed; that one stays
/// 0.8.0's once 0.8.0 is out, so every older version gets 0.8.0 and nothing newer. Past it, it
/// reads `boxes-current.json` (`crate::stone`). (The Mac app's Sparkle feed follows the same rule:
/// scripts/build-desktop-app.sh.)
const BETA: &str = "download/beta";
const STABLE: &str = "latest/download";

/// The signed feed for a computer that gets `betas` or not, under `releases` (GitHub's, or a
/// test's), as it's `past` 0.8.0 or not.
fn public_feed(releases: &str, betas: bool, past: bool) -> String {
    let folder = if betas { BETA } else { STABLE };
    format!(
        "{}/{folder}/{}",
        releases.trim_end_matches('/'),
        crate::stone::feed_name(past)
    )
}

/// Where Kuvo's releases are for this home: GitHub's, or in a scratch home a test's stand-in
/// (`KUVO_TEST_RELEASES`; none where the test names only a feed).
pub(crate) fn releases(home: &Home) -> Option<String> {
    if crate::prepare_command::is_scratch(home).ok()? {
        std::env::var("KUVO_TEST_RELEASES").ok()
    } else {
        Some(RELEASES.to_owned())
    }
}

/// Their second address for this home: a test's own (`KUVO_TEST_SECOND_RELEASES`) in a scratch home,
/// which never asks the real one.
pub(crate) fn second_releases(home: &Home) -> Option<String> {
    if crate::prepare_command::is_scratch(home).ok()? {
        std::env::var("KUVO_TEST_SECOND_RELEASES").ok()
    } else {
        Some(SECOND_RELEASES.to_owned())
    }
}

const CHECK: Duration = Duration::from_secs(300);
const FEED: &str = "keeper-feed.json";
const FEED_FAILURE: &str = "keeper-feed-failure.json";
const UNREACHABLE_MS: i64 = 10 * 60_000;
const CHECK_NOW: &str = "keeper-check-now";
/// Why it couldn't get a release ready, and when: tried again a minute later.
const FAILED: &str = "fleet-cannot.json";
const AGAIN_MS: i64 = 60_000;
const PEER_CHECK: &str = "keeper-check-peer";
const PEER_INTERVAL: Duration = Duration::from_secs(60);
/// The updater that last read and verified the feed by itself.
pub(crate) const VERIFIED: &str = "keeper-verified";
const CHECKING: &str = "keeper-checking";
/// Which process has the updates.
pub(crate) const OWNER: &str = "keeper-updater-owner";
/// The step it's at with a release, in `run/`: there only while it works on one.
pub const STEP: &str = "keeper-update-step";

/// COMPAT(2027-03-11): True only for a native keeper that implements this local interface.
/// Older keepers must continue to work with a new resident during migration.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub fn owns_updates(home: &Home) -> bool {
    use kuvo_os::process::{ProcessIdentity, ProcessState};
    files::read_state::<ProcessIdentity>(&home.run().join(OWNER))
        .ok()
        .flatten()
        .is_some_and(|owner| owner.state() == ProcessState::Live)
}

/// Old supervisors survive a release switch. Bootstrap the new rescue job even
/// while their updater owns the feed; the child will exit after registration.
/// Where an updater replaces itself, the one that runs has the updates, also while it just takes them over,
/// and one from before that is replaced (`own::replace_the_old`).
pub fn needs_compat_start(home: &Home, scratch: bool) -> bool {
    if crate::own::here(home) && crate::own::runs(home) {
        return false;
    }
    !owns_updates(home) || (!scratch && !crate::rescue::installed(home))
}

/// Let go of the updater's ownership record, unless a keeper given updating already holds it.
pub(crate) fn release_ownership(home: &Home) -> io::Result<()> {
    use kuvo_os::process::ProcessIdentity;
    let path = home.run().join(OWNER);
    let this = ProcessIdentity::read(std::process::id())?;
    if files::read_state::<ProcessIdentity>(&path)?.is_none_or(|owner| Some(owner) == this) {
        files::remove_file_synced(&path)?;
    }
    Ok(())
}

/// Start `program` as this home's updater, as the resident's compatible start does.
pub(crate) fn start_updater(
    home: &Home,
    program: &Path,
    env: &kuvo_os::platform::Environment,
) -> io::Result<kuvo_os::process::ChildGroup> {
    let mut launch = kuvo_os::process::Spawn::new(program, env.clone());
    launch.args = vec!["keep".into(), "updates".into()];
    launch
        .env
        .insert("KUVO_HOME".into(), home.root().as_os_str().into());
    launch.cwd = Some(home.root().to_owned());
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home.run().join("keeper-updates.log"))?;
    launch.stdout = kuvo_os::process::Stdio::File(log.try_clone()?);
    launch.stderr = kuvo_os::process::Stdio::File(log);
    launch.spawn()
}

/// An updater at the ordinary priority, cron's, asks for the updates of one that an agent's start of Kuvo
/// left at low priority, which leaves between two rounds. So updates never stop where cron doesn't run.
const GIVE_WAY: &str = "updater.gives-way";

async fn after_a_low_one(home: &Home) -> io::Result<Option<crate::lease::Lease>> {
    #[cfg(unix)]
    if !kuvo_os::process::lowered()
        && !fleet::stopped(home)
        && files::read_state::<kuvo_os::process::ProcessIdentity>(&home.run().join(OWNER))?
            .is_some_and(|owner| owner.state() == kuvo_os::process::ProcessState::Live && kuvo_os::process::runs_lowered(owner.pid))
    {
        files::write_secret(&home.run().join(GIVE_WAY), b"")?;
        // (One in the middle of an update goes on: cron comes round again.)
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            match crate::lease::Lease::take(home, crate::lease::UPDATER) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                taken => return taken.map(Some),
            }
        }
    }
    let _ = home;
    Ok(None)
}

fn gives_way(home: &Home) -> bool {
    #[cfg(unix)]
    return kuvo_os::process::lowered() && home.run().join(GIVE_WAY).exists();
    #[cfg(not(unix))]
    {
        let _ = home;
        false
    }
}

async fn starts_keepers(home: &Home) {
    #[cfg(unix)]
    crate::shell_kept::start_when_asked(home).await;
    #[cfg(not(unix))]
    {
        let _ = home;
        std::future::pending::<()>().await;
    }
}

/// Recovery is authorized only by a verified, due release, never merely by a
/// process having opened the staging lock. A scheduled rescue tick can do this
/// even when the update thread itself has stalled in staging.
pub(crate) fn due(home: &Home) -> bool {
    let keys = fleet::trusted_keys(home);
    let installed = fleet::installed(home).ok().and_then(|(version, _)| version);
    read_feed(home, &keys)
        .filter(|candidate| candidate.newer_than(installed.as_deref()))
        .filter(|candidate| {
            candidate.local().is_ok_and(|local| {
                update_status::trial_failure(home, &local.version, &local.sha256).is_none()
            })
        })
        .is_some_and(|candidate| candidate.switch_at() <= clock_now(home))
}
pub(crate) fn recover_due_locks(home: &Home) {
    if due(home) && crate::rescue::allowed(home) {
        for name in [crate::lease::STAGING, crate::lease::SELECTION] {
            if let Err(error) = crate::lease::recover(home, name, true) {
                eprintln!("Recovering Kuvo's update lease: {error}");
            }
        }
    }
}

pub fn feed_candidate(home: &Home, keys: &[String]) -> Option<Candidate> {
    read_feed(home, keys)
}

fn read_feed(home: &Home, keys: &[String]) -> Option<Candidate> {
    let bytes =
        crate::staging::read_release(&home.run().join(FEED), 2 * crate::staging::MAX_ENVELOPE)
            .ok()?;
    let record: FeedOffer = serde_json::from_slice(&bytes).ok()?;
    if record.channel != channel(home, keys)?.url {
        return None;
    }
    // (A box/2 release this computer can't take yet is no offer, wherever it came from.)
    Candidate::verify(record.envelope, keys)
        .ok()
        .filter(|candidate| candidate.admitted(home, keys).is_ok())
}

pub fn request_check(home: &Home) -> io::Result<()> {
    files::write_secret(&home.run().join(CHECK_NOW), b"")
}

/// A person wants a failed update tried now, as they may just have put right what stopped it: what
/// keeps the updater from its next try for a minute is let go of, and it looks for a release at once.
/// (One that didn't start here stays refused until a later one is out.)
pub fn try_again(home: &Home) -> io::Result<()> {
    files::remove_file_synced(&home.run().join(FAILED))?;
    request_check(home)
}

/// One empty marker for all peers. Older keepers ignore it. A hint supplies
/// nothing to the release verifier and never asks the app to retry.
pub fn nudge(home: &Home) -> io::Result<()> {
    let path = home.run().join(PEER_CHECK);
    if !path.try_exists()? {
        files::write_atomic_unflushed(&path, b"")?;
    }
    Ok(())
}

/// A regular check also covers pending hints. Consume the marker before the
/// request so hints arriving during it can prompt a check in the next minute.
fn take_peer_check(path: &Path, now: Instant, after: &mut Instant, regular: bool) -> bool {
    if (!regular && now < *after) || !path.exists() {
        return false;
    }
    *after = now + PEER_INTERVAL;
    let _ = fs::remove_file(path);
    true
}

pub fn progress(home: &Home) -> Option<String> {
    if !owns_updates(home) {
        return None;
    }
    // The keeper sets CHECKING before removing the manual request. Follow that
    // handoff from the request to the check, then to any work on the release.
    let run = home.run();
    let checking = run.join(CHECK_NOW).exists() || run.join(CHECKING).exists();
    files::text_of(&run.join(STEP)).or_else(|| checking.then(|| Step::Checking.words().to_owned()))
}

/// The files [`busy`] goes by, to follow it as it changes.
pub fn busy_in(home: &Home) -> Vec<PathBuf> {
    [CHECK_NOW, CHECKING, STEP, OWNER].map(|name| home.run().join(name)).into()
}

/// What the updater is doing at this moment, by its own word. A release it knows of isn't one it's
/// getting: it can be waiting to try again, held up, or not running at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Nothing,
    /// Looking for a release, or asked to.
    Looking,
    /// Downloading a release or making it ready.
    Preparing,
    /// Putting the prepared release in its place.
    Installing,
}

pub fn doing(home: &Home) -> Doing {
    match progress(home).as_deref() {
        Some(step) if step == Step::Installing.words() => Doing::Installing,
        Some(step) if step != Step::Checking.words() => Doing::Preparing,
        Some(_) => Doing::Looking,
        None => Doing::Nothing,
    }
}

/// Whether a release is being put in place or tried right now, so its server is meant to be down a
/// moment. A trial counts for as long as one may last: a release that never came up isn't one.
pub fn switching(home: &Home) -> bool {
    let on_trial = || {
        fleet::trial_release(home).ok().flatten().is_some()
            && fs::metadata(home.run().join("previous"))
                .and_then(|previous| previous.modified())
                .is_ok_and(|begun| begun.elapsed().map_or(true, |lasted| lasted < fleet::keeper_trial_limit()))
    };
    doing(home) == Doing::Installing || on_trial()
}

pub fn busy(home: &Home) -> bool {
    home.run().join(CHECK_NOW).exists() || progress(home).is_some()
}

pub(crate) fn clock_now(home: &Home) -> i64 {
    let now = kuvo_store::now_ms();
    if std::env::var_os("KUVO_TEST_KEEPER_CLOCK").is_some()
        && crate::prepare_command::is_scratch(home).unwrap_or(false)
        && let Ok(Some(offset)) =
            files::read_state::<i64>(&home.run().join("test-keeper-clock.json"))
    {
        return now.saturating_add(offset);
    }
    now
}

fn step(home: &Home, step: Option<Step>) {
    let path = home.run().join(STEP);
    let result = match step {
        Some(step) => files::write_secret(&path, step.words().as_bytes()),
        None => files::remove_file_synced(&path),
    };
    if let Err(error) = result {
        eprintln!("Recording keeper update progress: {error}");
    }
}

/// Keep the step visible through the outcome write, including its error paths.
/// After a crash, progress ignores a dead owner and the next updater clears STEP on startup.
struct ActiveStep<'a>(&'a Home);

impl<'a> ActiveStep<'a> {
    fn begin(home: &'a Home, phase: Step) -> Self {
        step(home, Some(phase));
        Self(home)
    }
}

impl Drop for ActiveStep<'_> {
    fn drop(&mut self) {
        step(self.0, None);
    }
}

#[derive(Deserialize, Serialize)]
struct FeedOffer {
    channel: String,
    envelope: String,
}

#[derive(Deserialize, Serialize)]
struct FeedFailure {
    channel: String,
    since: i64,
    unreachable: bool,
    /// Why its last check failed (none: a keeper from before said no why). Kept as it was
    /// written, so a cause a newer keeper names that this one doesn't know reads as none, and the
    /// record is still read (`FeedFailure::cause`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cause: Option<Value>,
}

impl FeedFailure {
    fn cause(&self) -> Option<FeedCause> {
        serde_json::from_value(self.cause.clone()?).ok()
    }
}

/// Why a feed check failed.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase", tag = "kind")]
pub enum FeedCause {
    /// The feed's host name couldn't be looked up (DNS).
    Lookup,
    /// No connection could be made to it.
    Connect,
    /// It didn't answer in time.
    Timeout,
    /// It answered with an error status.
    Answer { status: u16 },
}

impl FeedCause {
    /// What a failed request says of why: its lookup, its connection, its time or its answer.
    fn of(error: &reqwest::Error) -> Option<Self> {
        if let Some(status) = error.status() {
            return Some(Self::Answer {
                status: status.as_u16(),
            });
        }
        if error.is_timeout() {
            return Some(Self::Timeout);
        }
        // (A failed lookup says so only in its words: "dns error", "failed to lookup address".)
        let mut source: Option<&dyn std::error::Error> = Some(error);
        while let Some(each) = source {
            let words = each.to_string().to_ascii_lowercase();
            if words.contains("dns error")
                || words.contains("lookup address")
                || words.contains("name or service not known")
            {
                return Some(Self::Lookup);
            }
            source = each.source();
        }
        error.is_connect().then_some(Self::Connect)
    }
}

/// A feed this computer hasn't reached for a while: since when, why (as its last check said), and
/// the host it tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedTrouble {
    pub since: i64,
    pub cause: Option<FeedCause>,
    pub host: Option<String>,
}

pub fn feed_trouble(home: &Home, keys: &[String]) -> Option<FeedTrouble> {
    let channel = channel(home, keys)?;
    files::read_state::<FeedFailure>(&home.run().join(FEED_FAILURE))
        .ok()
        .flatten()
        .filter(|failure| failure.channel == channel.url && failure.unreachable)
        .map(|failure| FeedTrouble {
            since: failure.since,
            cause: failure.cause(),
            host: reqwest::Url::parse(&failure.channel)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
        })
}

/// Whether its last feed check failed, however long ago that began.
pub fn feed_failing(home: &Home, keys: &[String]) -> bool {
    channel(home, keys).is_some_and(|channel| {
        files::read_state::<FeedFailure>(&home.run().join(FEED_FAILURE))
            .ok()
            .flatten()
            .is_some_and(|failure| failure.channel == channel.url)
    })
}

pub fn feed_failure_since(home: &Home, keys: &[String]) -> Option<i64> {
    feed_trouble(home, keys).map(|trouble| trouble.since)
}

pub fn feed_unreachable(home: &Home, keys: &[String]) -> bool {
    feed_failure_since(home, keys).is_some()
}

fn record_feed_access(
    home: &Home,
    url: &str,
    failed: Option<Option<FeedCause>>,
    now: i64,
) -> io::Result<()> {
    let path = home.run().join(FEED_FAILURE);
    let Some(cause) = failed else {
        return files::remove_file_synced(&path);
    };
    let since = files::read_state::<FeedFailure>(&path)?
        .filter(|failure| failure.channel == url)
        .map_or(now, |failure| failure.since);
    let failure = FeedFailure {
        channel: url.into(),
        since,
        unreachable: now.saturating_sub(since) >= UNREACHABLE_MS,
        cause: cause.map(|cause| serde_json::to_value(cause).expect("a cause is JSON")),
    };
    files::write_secret(&path, &serde_json::to_vec(&failure)?)
}

#[derive(Serialize)]
struct Failure {
    #[serde(flatten)]
    release: ReleaseRef,
    reason: String,
    fixable: bool,
    download: bool,
    at: i64,
}

enum PreparationError {
    Archive(io::Error),
    Stage(io::Error),
}

impl PreparationError {
    fn details(self) -> (io::Error, bool) {
        match self {
            Self::Archive(error) => (error, true),
            Self::Stage(error) => (error, false),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Channel {
    url: String,
    /// The confirmed version only counts against a list on its own channel.
    installed: Option<String>,
    name: &'static str,
}

fn channel(home: &Home, keys: &[String]) -> Option<Channel> {
    // During a trial the previous working release still owns the channel.
    let (version, working) = fleet::installed(home).ok()?;
    let betas = kuvo_updates::gets_betas(kuvo_updates::betas(home.root()), version.as_deref().unwrap_or_default());
    let name = if betas { "beta" } else { "stable" };
    let installed = version.filter(|v| kuvo_updates::gets_betas(None, v) == betas);
    // A scratch home reads a test's feed, or picks its channel's feed under a test's stand-in
    // for the releases (KUVO_TEST_RELEASES) as it would on GitHub.
    let releases = if crate::prepare_command::is_scratch(home).ok()? {
        match std::env::var("KUVO_TEST_RELEASES") {
            Ok(releases) => releases,
            Err(_) => {
                return Some(Channel {
                    name,
                    installed,
                    url: std::env::var("KUVO_TEST_RELEASE_FEED").ok()?,
                });
            }
        }
    } else {
        RELEASES.to_owned()
    };
    let past = crate::stone::past(home, keys);
    let private = working
        .and_then(|release| fleet::installed_envelope(home, &release))
        .and_then(|envelope| Candidate::verify(envelope, keys).ok())
        .and_then(|candidate| candidate.private_feed(past));
    Some(Channel {
        name,
        installed,
        url: private.unwrap_or_else(|| public_feed(&releases, betas, past)),
    })
}

enum Takeover {
    Taken,
    Failed,
    Offline,
}

pub struct Updater {
    home: Home,
    keys: Vec<String>,
    fetcher: Fetcher,
    /// The release whose keeper this updater last offered the rescue job (once each).
    adopted: std::sync::Mutex<Option<crate::Release>>,
    /// A person asked to look now: the app's part, where it waited to try again, does too.
    checks: tokio::sync::Notify,
    /// Whether this process read and verified the feed.
    verified: std::sync::atomic::AtomicBool,
    /// There's something for the update loop: this process works, or the feed names a release.
    works: tokio::sync::Notify,
    began: std::time::Instant,
    /// It stays ([`Self::settles`]).
    settled: std::sync::atomic::AtomicBool,
    /// The releases whose updater this one offered its place (Windows); where something was in the way, when
    /// it's tried again.
    offered: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Option<std::time::Instant>>>,
}

/// How long a keeper given updates has to take them before the one handing over goes back to the
/// last good keeper and carries on itself. It starts in well under a second.
const TAKE_OVER: Duration = Duration::from_secs(30);

/// How long after a try at replacing this updater that was cut short the next one is made.
const REPLACED_AGAIN: Duration = Duration::from_secs(10 * 60);
/// How long an updater has to read the feed first, where it already knows of a release.
const FIRST_LOOK: Duration = Duration::from_secs(25);

impl Updater {
    pub fn for_home(home: &Home, profile: &Path) -> Option<Self> {
        let scratch = crate::prepare_command::is_scratch(home).ok()?;
        if scratch {
            std::env::var("KUVO_TEST_RELEASES")
                .or_else(|_| std::env::var("KUVO_TEST_RELEASE_FEED"))
                .ok()?;
            std::env::var("KUVO_TEST_RELEASE_KEY").ok()?;
        } else if !fleet::checked_home(home, profile) {
            return None;
        }
        Some(Self {
            home: home.clone(),
            keys: fleet::trusted_keys(home),
            fetcher: Fetcher::of(home),
            adopted: std::sync::Mutex::new(None),
            checks: tokio::sync::Notify::new(),
            verified: std::sync::atomic::AtomicBool::new(false),
            works: tokio::sync::Notify::new(),
            began: std::time::Instant::now(),
            settled: std::sync::atomic::AtomicBool::new(false),
            offered: std::sync::Mutex::default(),
        })
    }

    /// Whether the release feed can be read and verified here now.
    pub async fn reads_feed(&self) -> bool {
        match channel(&self.home, &self.keys) {
            Some(channel) => matches!(self.newest(&channel).await, Ok(Some(_))),
            None => false,
        }
    }

    /// The channel's newest release, as its feed has it.
    async fn newest(&self, channel: &Channel) -> io::Result<Option<fleet::FeedRelease>> {
        let home = &self.home;
        let seen = update_status::seen(home, channel.name);
        // Older keepers only have the signed offer, which records its exact feed URL.
        let offered = read_feed(home, &self.keys);
        let known = [channel.installed.as_deref(), seen.as_deref(), offered.as_ref().map(Candidate::version)]
            .into_iter().flatten().max_by_key(|version| crate::prepare_command::version_order(version));
        let answer = self.fetcher.check_newest(&channel.url, &self.keys, known).await?;
        if let Some(release) = &answer
            && release.newer_than(seen.as_deref())
            && let Err(error) = update_status::remember(home, channel.name, release.version())
        {
            eprintln!("Recording the signed release: {error}");
        }
        if answer.is_none() && known.is_some() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "The update list wasn’t found (404)."));
        }
        Ok(answer)
    }

    /// The feed was read and verified by this very process: it's a working updater.
    fn verified(&self) {
        if self.verified.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let noted = (|| {
            let this = kuvo_os::process::ProcessIdentity::read(std::process::id())?;
            files::write_secret(&self.home.run().join(VERIFIED), &serde_json::to_vec(&this)?)
        })();
        if let Err(error) = noted {
            self.verified.store(false, std::sync::atomic::Ordering::Relaxed);
            eprintln!("Noting that this updater works: {error}");
        }
        self.works.notify_one();
    }

    /// This updater read the feed by itself and has run for a while: it stays (Windows). When it's to be asked
    /// again, where that's still to come.
    fn settles(&self) -> Option<tokio::time::Instant> {
        let home = &self.home;
        if !crate::own::here(home) || !self.verified.load(std::sync::atomic::Ordering::Relaxed) || self.settled.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let stays = self.began + crate::own::stays(home);
        if std::time::Instant::now() < stays {
            return Some(tokio::time::Instant::from_std(stays));
        }
        match crate::own::proved(home) {
            Ok(()) => {
                self.settled.store(true, std::sync::atomic::Ordering::Relaxed);
                None
            }
            Err(error) => {
                eprintln!("Noting that this updater stays: {error}");
                Some(tokio::time::Instant::now() + Duration::from_secs(60))
            }
        }
    }

    /// A round can be driven with an injected time in a disposable installation.
    /// Feed failures don't erase a verified offer or restart its clock.
    /// `Ok(true)`: the rescue job has a newer keeper, which should take updating over.
    async fn round(&self, now: i64) -> io::Result<bool> {
        self.release_round(now).await?;
        self.keeper_round().await
    }

    /// Once a release is confirmed (no trial under way), offer its keeper to the rescue job.
    async fn keeper_round(&self) -> io::Result<bool> {
        let home = &self.home;
        if fleet::stopped(home)
            || home.root().join("backup/restoring").exists()
            || home.run().join("previous").exists()
        {
            return Ok(false);
        }
        let Some(selected) = fleet::selected(home)? else {
            return Ok(false);
        };
        // (Where a program that runs can't be replaced. It was done before the box's switch, unless
        // something was in the way then.)
        if crate::own::here(home) {
            self.replace_itself(selected).await;
            return Ok(false);
        }
        {
            let mut adopted = self
                .adopted
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if adopted.as_ref() == Some(&selected) {
                return Ok(false);
            }
            *adopted = Some(selected.clone());
        }
        let owned = home.clone();
        let adoption = tokio::task::spawn_blocking(move || {
            crate::rescue::adopt_release_keeper(&owned, &selected)
        })
        .await
        .map_err(io::Error::other)?;
        match adoption {
            Ok(crate::rescue::Adoption::Replaced) => Ok(true),
            Ok(crate::rescue::Adoption::Refused(reason)) => {
                eprintln!("Kuvo keeps its keeper: {reason}");
                Ok(false)
            }
            Ok(crate::rescue::Adoption::Unchanged) => Ok(false),
            Err(error) => {
                eprintln!("Taking the release's keeper: {error}");
                Ok(false)
            }
        }
    }

    async fn release_round(&self, now: i64) -> io::Result<()> {
        let home = &self.home;
        // Old Unix and native supervisors continue to record trial verdicts.
        // Status is best-effort, never a prerequisite for selection.
        if let Err(error) = update_status::settle_shell_trial(home)
            .and_then(|()| update_status::settle_legacy_trial(home))
        {
            eprintln!("Recording a previous update: {error}");
        }
        if fleet::stopped(home)
            || home.root().join("backup/restoring").exists()
            || home.run().join("previous").exists()
        {
            return Ok(());
        }
        let Some(installed) = fleet::installed(home)?.0 else {
            return Ok(());
        };
        let Some(candidate) =
            read_feed(home, &self.keys).filter(|candidate| candidate.newer_than(Some(&installed)))
        else {
            return Ok(());
        };
        let switch_at = candidate.switch_at();
        let local = candidate.local()?;
        let staged = files::read_state::<ReleaseRef>(&home.run().join("fleet-ready.json"))?;
        if staged.is_some_and(|pin| pin.version == local.version && pin.sha256 != local.sha256) {
            return Ok(());
        }
        if update_status::trial_failure(home, &local.version, &local.sha256).is_some() {
            return Ok(());
        }
        if now >= switch_at {
            // The staging or selection lock can be held even when the pack
            // has already been prepared (for example by an old repair).
            recover_due_locks(home);
        }
        if !candidate.is_prepared(home)? {
            let failure_path = home.run().join(FAILED);
            // Download and staging retries belong to the keeper alone.
            let failed = files::read_state::<serde_json::Value>(&failure_path)?;
            if failed.is_some_and(|failed| {
                failed["version"] == local.version
                    && failed["sha256"] == local.sha256
                    && now.saturating_sub(failed["at"].as_i64().unwrap_or(0)) < AGAIN_MS
            }) {
                return Ok(());
            }
            let _preparing = ActiveStep::begin(home, Step::Downloading);
            if let Err(failure) = self.prepare(&candidate).await {
                let (error, download) = failure.details();
                if error.kind() != io::ErrorKind::WouldBlock {
                    let reason: String = fleet::release_error_message(&error)
                        .chars()
                        .take(300)
                        .collect();
                    let at = kuvo_store::now_ms();
                    let code = update_status::failure_code(
                        &error,
                        if download { update_status::FailureStage::Download } else { update_status::FailureStage::Staging },
                    );
                    files::write_secret(
                        &failure_path,
                        &serde_json::to_vec(&Failure {
                            release: local,
                            reason: reason.clone(),
                            fixable: true,
                            download,
                            at,
                        })?,
                    )?;
                    update_status::note_last(
                        home,
                        at,
                        Outcome::Failed {
                            version: (!download).then(|| candidate.version().into()),
                            message: reason,
                        },
                    )?;
                    let _ = update_status::note_failure(
                        home,
                        at,
                        Some(&installed),
                        Some(candidate.version()),
                        code,
                    );
                }
                return Ok(());
            }
            files::remove_file_synced(&failure_path)?;
            if let Err(error) = update_status::note_last(
                home,
                now,
                Outcome::Waiting {
                    version: candidate.version().into(),
                    message: None,
                },
            ) {
                eprintln!("Recording preparation: {error}");
            }
            if let Err(error) = update_status::note_prepared(home, now, &installed, candidate.version()) {
                eprintln!("Recording the prepared release: {error}");
            }
        }
        // (Another release, or a choice about betas, may have come while this one was made ready.)
        let still_counts = || read_feed(home, &self.keys).is_some_and(|newest| newest.envelope() == candidate.envelope());
        if !still_counts() {
            return Ok(());
        }
        if let Ok(release) = local.target() {
            // (An updater that just started on a release it knew already: its feed is read in a moment, and
            // the updater is replaced before the box. Without a network the box doesn't wait for that.)
            if crate::own::here(home) && !self.verified.load(std::sync::atomic::Ordering::Relaxed) && self.began.elapsed() < FIRST_LOOK {
                return Ok(());
            }
            self.replace_itself(release).await;
        }
        if clock_now(home) >= switch_at
            && still_counts()
            && !home.root().join("backup/restoring").exists()
            && !update_status::legacy_updating(home)
        {
            // Preparation can run beside a turn. Selection waits for a gap
            // between turns and for a rental draining for sleep to wake.
            let _switch = if kuvo_os::rental::rented(home.root()) {
                match kuvo_store::rental::switch(home.root()) {
                    Ok(guard) => Some(guard),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            let _installing = ActiveStep::begin(home, Step::Installing);
            if let Err(error) = candidate.activate(home, clock_now(home)).await {
                let at = kuvo_store::now_ms();
                let code = update_status::failure_code(&error, update_status::FailureStage::Start);
                let _ = update_status::note_failure(
                    home,
                    at,
                    Some(&installed),
                    Some(candidate.version()),
                    code,
                );
                return Err(error);
            }
        }
        Ok(())
    }

    /// The release's updater, where it's another, takes over before the box is switched to it (Windows).
    /// This process ends then. Where it can't, this one goes on and updates the box itself.
    async fn replace_itself(&self, release: crate::Release) {
        let home = &self.home;
        // (Never without a feed this one just read: whether the next one can is what's compared.)
        if !crate::own::here(home) || !self.verified.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let whose = release.folder(home.root());
        let offered = || {
            self.offered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        if offered().get(&whose).is_some_and(|again| again.is_none_or(|again| std::time::Instant::now() < again)) {
            return;
        }
        offered().insert(whose.clone(), None);
        let (there, keys) = (home.clone(), self.keys.clone());
        let put = tokio::task::spawn_blocking(move || crate::own::put(&there, &release, &keys));
        let done = match put.await.map_err(io::Error::other).flatten() {
            Ok(crate::own::Put::Named) => crate::own::hand_on(home).await,
            Ok(crate::own::Put::Nothing) => Ok(false),
            Ok(crate::own::Put::Later) => {
                offered().insert(whose, Some(std::time::Instant::now() + Duration::from_secs(60)));
                return;
            }
            Err(error) => Err(error),
        };
        match done {
            // (This process ends now; the new one does the rest.)
            Ok(true) => tokio::time::sleep(TAKE_OVER).await,
            Ok(false) => {}
            Err(error) => {
                eprintln!("Replacing the updater: {error}");
                offered().insert(whose, Some(std::time::Instant::now() + REPLACED_AGAIN));
            }
        }
    }

    async fn check_feed(&self, manual: bool) -> io::Result<()> {
        let home = &self.home;
        if manual {
            self.checks.notify_one();
            files::remove_file_synced(&home.run().join(CHECK_NOW))?;
        }
        // A failed status write must not delay the next scheduled check.
        let note = |latest: Option<&str>, at: i64, outcome| {
            let marker = at.to_string();
            let round = (!manual).then_some(marker.as_str());
            if let Err(error) = update_status::note_check(home, latest, at, round, outcome) {
                eprintln!("Recording the update check: {error}");
            }
        };
        let Some(_) = fleet::installed(home)?.0 else {
            note(None, kuvo_store::now_ms(), Some(Outcome::Blocked {
                message: "This computer’s box version is unknown.".into(),
            }));
            return Ok(());
        };
        let Some(checked_channel) = channel(home, &self.keys) else {
            return Ok(());
        };
        let result = self.newest(&checked_channel).await;
        if channel(home, &self.keys).is_none_or(|channel| channel != checked_channel) {
            return Ok(());
        }
        let now = clock_now(home);
        if let Err(error) = record_feed_access(
            home,
            &checked_channel.url,
            result.as_ref().err().and_then(|error| {
                error
                    .get_ref()
                    .and_then(|source| source.downcast_ref::<reqwest::Error>())
                    .map(FeedCause::of)
            }),
            now,
        ) {
            eprintln!("Recording feed reachability: {error}");
        }
        let Some(installed) = fleet::installed(home)?.0 else {
            return Ok(());
        };
        let installed = installed.as_str();
        if matches!(result, Ok(Some(_))) {
            self.verified();
        }
        match result {
            Ok(Some(fetched)) => {
                let mut version = fetched.version().to_owned();
                if fetched.newer_than(Some(installed)) {
                    let mut candidate = fetched.into_shared()?;
                    // A box/2 release this computer can't take yet is never kept as its offer: the
                    // stop on the way to it is.
                    let mut stop = false;
                    if let Err(behind) = candidate.admitted(home, &self.keys) {
                        let blocked = |message: String| {
                            note(Some(&version), now, Some(Outcome::Blocked { message }));
                            Ok(())
                        };
                        let releases = releases(home);
                        candidate = match crate::stone::next_stop(home, releases.as_deref(), &candidate, &self.keys, &self.fetcher).await {
                            Ok(Some(next)) => next,
                            Ok(None) => return blocked(behind.to_string()),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                return blocked(format!("{behind} {error}"));
                            }
                            Err(error) => return Err(error),
                        };
                        // (The stop's own record was read meanwhile.)
                        if channel(home, &self.keys).is_none_or(|channel| channel != checked_channel)
                            || candidate.admitted(home, &self.keys).is_err()
                        {
                            return Ok(());
                        }
                        stop = true;
                        // One further on that it was offered before and is ready to switch to
                        // stays; one that isn't may never be. (The same one stays as it was: a
                        // stop's record can say another time than its feed did.)
                        if let Some(old) = read_feed(home, &self.keys)
                            && (old.local().ok() == candidate.local().ok()
                                || (old.newer_than(Some(candidate.version())) && old.is_prepared(home).unwrap_or(false)))
                        {
                            candidate = old;
                        }
                        candidate.version().clone_into(&mut version);
                    }
                    let local = candidate.local()?;
                    let old = read_feed(home, &self.keys);
                    if files::read_state::<ReleaseRef>(&home.run().join("fleet-ready.json"))?
                        .is_some_and(|staged| {
                            staged.version == local.version && staged.sha256 != local.sha256
                        })
                    {
                        return Err(io::Error::other(
                            "The signed release changed its pack under the same version.",
                        ));
                    }
                    if let Some(old) = &old
                        && old.version() == candidate.version()
                        && (old.local()? != local || old.switch_at() != candidate.switch_at())
                    {
                        return Err(io::Error::other(
                            "The signed release changed its pack under the same version.",
                        ));
                    }
                    if old.as_ref().is_none_or(|old| {
                        stop
                            || candidate.newer_than(Some(old.version()))
                            || old.local().ok().as_ref() == Some(&local)
                    }) {
                        let record = FeedOffer {
                            channel: checked_channel.url.clone(),
                            envelope: candidate.envelope().into(),
                        };
                        let bytes = serde_json::to_vec(&record)?;
                        let path = home.run().join(FEED);
                        if files::read(&path)?.as_deref() != Some(bytes.as_slice()) {
                            files::write_secret(&path, &bytes)?;
                        }
                        // (Told here too: a watch that was set up just now may not have seen it.)
                        self.works.notify_one();
                    }
                    // A second sighting of a refused digest is not a new
                    // trial. Retain the keeper's rollback verdict.
                    let outcome = update_status::trial_failure(home, &local.version, &local.sha256)
                        .is_none()
                        .then(|| Outcome::Waiting {
                            version: version.clone(),
                            message: None,
                        });
                    note(Some(&version), now, outcome);
                } else {
                    note(Some(&version), now, Some(Outcome::Current { version: installed.to_owned() }));
                }
            }
            Ok(None) => note(None, now, Some(Outcome::Current { version: installed.to_owned() })),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    async fn prepare(&self, candidate: &Candidate) -> Result<(), PreparationError> {
        let pack = candidate
            .archive(&self.home, &self.keys, &self.fetcher)
            .await
            .map_err(PreparationError::Archive)?;
        // COMPAT(2027-03-11): The embedded bridge remains signed for legacy admission and repair;
        // ordinary updates no longer fetch a second archive to offer peers.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        candidate
            .bridge(&self.keys)
            .map_err(PreparationError::Stage)?;
        let home = self.home.clone();
        candidate
            .clone()
            .prepare_file(self.home.clone(), pack, move |phase| {
                step(&home, Some(phase))
            })
            .await
            .map_err(PreparationError::Stage)
    }

    /// The independent updater for shell-kept installations. Both the compatible
    /// start and the rescue job use this same local ownership lock.
    pub async fn standalone(
        home: &Home,
        profile: &Path,
        env: &kuvo_os::platform::Environment,
        rescuing: bool,
    ) -> io::Result<()> {
        let Some(updater) = Self::for_home(home, profile) else {
            return Ok(());
        };
        let lock = match crate::lease::Lease::take(home, crate::lease::UPDATER) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => match after_a_low_one(home).await? {
                Some(lock) => lock,
                None => return Ok(()),
            },
            Err(error) => return Err(error),
        };
        files::remove_file_synced(&home.run().join(GIVE_WAY))?;
        if rescuing {
            if !crate::rescue::allowed(home) {
                return Ok(());
            }
            crate::rescue::install_best_effort(home, env);
        }
        let owner = kuvo_os::process::ProcessIdentity::read(std::process::id())?
            .ok_or_else(|| io::Error::other("Couldn't identify the updater"))?;
        files::write_secret(
            &home.run().join(OWNER),
            &serde_json::to_vec(&owner)?,
        )?;
        tokio::select! {
            () = updater.run(lock, env.clone()) => {},
            () = crate::silence::watch_shell_kept(home) => {},
            () = starts_keepers(home) => {},
        }
        release_ownership(home)?;
        #[cfg(unix)]
        crate::shell_kept::start_after_an_agents_stop(home).await;
        Ok(())
    }

    /// Check and update until stopped, holding the updater lock. A newer keeper adopted for the
    /// rescue job takes updating over from here; one that doesn't is replaced by the last good one,
    /// and this keeper carries on.
    pub(crate) async fn run(self, lock: crate::lease::Lease, env: kuvo_os::platform::Environment) {
        step(&self.home, None);
        let _ = files::remove_file_synced(&self.home.run().join(CHECKING));
        let mut lock = Some(lock);
        while let Some(held) = lock.take() {
            let adopted = tokio::select! {
                () = self.feed_loop() => false,
                adopted = self.update_loop() => adopted,
                () = held.heartbeat() => false,
                () = crate::app::run(&self.home, &self.keys, &self.fetcher, &self.checks) => false,
            };
            if !adopted {
                return;
            }
            lock = self.hand_over(held, &env).await;
        }
    }

    /// Give updating to the rescue program just adopted: let go of the lock, start it, and wait
    /// for it to own updates. If it doesn't, go back to the last good keeper and take the lock
    /// again (unless another keeper has it by then).
    async fn hand_over(
        &self,
        lock: crate::lease::Lease,
        env: &kuvo_os::platform::Environment,
    ) -> Option<crate::lease::Lease> {
        use kuvo_os::process::{ProcessIdentity, ProcessState};
        let home = &self.home;
        let this = ProcessIdentity::read(std::process::id()).ok().flatten();
        drop(lock);
        let taken = || {
            files::read_state::<ProcessIdentity>(&home.run().join(OWNER))
                .ok()
                .flatten()
                .is_some_and(|owner| {
                    Some(&owner) != this.as_ref() && owner.state() == ProcessState::Live
                })
        };
        match start_updater(home, &crate::rescue::program(home), env) {
            Ok(mut child) => {
                let until = tokio::time::Instant::now() + TAKE_OVER;
                let outcome = loop {
                    // (One that has already ended won't take over, unless another updater took the
                    // lock first: given a moment to say so.)
                    let ended = child.has_exited().unwrap_or(true);
                    if ended {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    if taken() {
                        break self.works_too(&mut child).await;
                    }
                    if ended || tokio::time::Instant::now() >= until {
                        break Takeover::Failed;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                };
                let refuse = match outcome {
                    Takeover::Taken => {
                        child.leave_running_on_drop();
                        return None;
                    }
                    Takeover::Failed => true,
                    Takeover::Offline => false,
                };
                eprintln!("Kuvo couldn't confirm the new updater and goes back to the last good one.");
                // Only the process started here, by its own handle.
                let _ =
                    tokio::task::spawn_blocking(move || child.stop(Duration::from_secs(5), |_| {}))
                        .await;
                let owned = home.clone();
                match tokio::task::spawn_blocking(move || crate::rescue::restore_last_good(&owned, refuse))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => eprintln!("Going back to the last good keeper: {error}"),
                    Err(error) => eprintln!("Going back to the last good keeper: {error}"),
                }
            }
            // (Nothing says the new keeper is bad: it stays for the next start, and this one goes on.)
            Err(error) => eprintln!("Starting the new keeper: {error}"),
        }
        // (Held for a moment where another updater looked whether it's needed: without this one there may be
        // none until the rescue job's next time.)
        let until = tokio::time::Instant::now() + TAKE_OVER;
        let lock = loop {
            match crate::lease::Lease::take(home, crate::lease::UPDATER) {
                Ok(lock) => break lock,
                Err(error) if taken() || tokio::time::Instant::now() >= until => {
                    eprintln!("Another keeper has the updates: {error}");
                    return None;
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        };
        if let Some(this) = this
            && let Err(error) = files::write_secret(
                &home.run().join(OWNER),
                &serde_json::to_vec(&this).unwrap_or_default(),
            )
        {
            eprintln!("Recording the updater's ownership: {error}");
        }
        Some(lock)
    }

    /// Only reject a running updater if we can verify the feed and it can't.
    /// A rental can go to sleep offline. End the trial there without refusing
    /// the digest, so the last good updater can carry on and a later start can retry.
    async fn works_too(&self, child: &mut kuvo_os::process::ChildGroup) -> Takeover {
        let home = &self.home;
        let rental = cfg!(target_os = "linux") && kuvo_os::rental::rented(home.root());
        let verified = || {
            files::read_state::<kuvo_os::process::ProcessIdentity>(&home.run().join(VERIFIED))
                .ok().flatten().as_ref() == Some(child.identity())
        };
        let mut until = tokio::time::Instant::now() + crate::own::proves(home);
        let mut last_chance = false;
        loop {
            if verified() {
                return Takeover::Taken;
            }
            if child.has_exited().unwrap_or(true) {
                // (Another took its place, or it was stopped with the box.)
                return if owns_updates(home) || self.finished() { Takeover::Taken } else { Takeover::Failed };
            }
            if tokio::time::Instant::now() >= until {
                let readable = if rental {
                    tokio::time::timeout(crate::own::last_chance(home), self.reads_feed())
                        .await.unwrap_or(false)
                } else {
                    self.reads_feed().await
                };
                if verified() {
                    return Takeover::Taken;
                }
                if !readable {
                    if rental {
                        return Takeover::Offline;
                    }
                    last_chance = false;
                    until = tokio::time::Instant::now() + crate::own::proves(home);
                } else if last_chance {
                    return Takeover::Failed;
                } else {
                    // (It may have looked while the network was away, and wait for its next time: asked now.)
                    last_chance = true;
                    if let Err(error) = request_check(home) {
                        eprintln!("Asking the new keeper to look: {error}");
                    }
                    until = tokio::time::Instant::now() + crate::own::last_chance(home);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn feed_loop(&self) {
        let home = &self.home;
        let peer_check = home.run().join(PEER_CHECK);
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![
            home.run().join(CHECK_NOW),
            peer_check.clone(),
            home.run().join("off"),
            home.run().join("paused"),
            home.run().join("stopped"),
            home.run().join("previous"),
            home.root().join(kuvo_updates::FILE),
            home.root().join(crate::SELECTOR),
            home.root().join(kuvo_store::layout::FILE),
            home.bin(),
            home.root().join("backup/restoring"),
        ]);
        let mut next = tokio::time::Instant::now();
        let mut peer_after = next;
        let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 31;
        let mut backoff = CHECK;
        let mut last_channel = channel(home, &self.keys);
        let confirmed = || fleet::installed(home).ok().and_then(|(version, _)| version);
        let mut last_confirmed = confirmed();
        loop {
            if self.finished() {
                return;
            }
            let current_channel = channel(home, &self.keys);
            // (A release that's confirmed can be a stop on the way to a newer one: looked for at once.)
            let current_confirmed = confirmed();
            if last_channel != current_channel || last_confirmed != current_confirmed {
                last_channel = current_channel;
                last_confirmed = current_confirmed;
                next = tokio::time::Instant::now();
                backoff = CHECK;
            }
            let manual = home.run().join(CHECK_NOW).exists();
            let now = Instant::now();
            let regular = manual || now >= next;
            let restoring = home.root().join("backup/restoring").exists();
            let nudged = !restoring && take_peer_check(&peer_check, now, &mut peer_after, regular);
            if !restoring && (regular || nudged) {
                if fleet::stopped(home) {
                    if let Err(error) = update_status::note_last(
                        home,
                        kuvo_store::now_ms(),
                        Outcome::Blocked {
                            message: "This computer’s box is stopped.".into(),
                        },
                    ) {
                        eprintln!("Recording the update check: {error}");
                    }
                    let _ = files::remove_file_synced(&home.run().join(CHECK_NOW));
                } else {
                    let _ = files::write_secret(&home.run().join(CHECKING), b"");
                    match self.check_feed(manual).await {
                        Ok(()) => backoff = CHECK,
                        Err(error) => {
                            eprintln!("Checking Kuvo's release: {error}");
                            // An extra check must never push the regular check back.
                            if regular {
                                backoff = (backoff * 2).min(Duration::from_secs(30 * 60));
                            }
                            let at = kuvo_store::now_ms();
                            let round = at.to_string();
                            let _ = update_status::note_check(
                                home,
                                None,
                                at,
                                (!manual).then_some(round.as_str()),
                                Some(Outcome::Failed {
                                    version: None,
                                    message: fleet::release_error_message(&error)
                                        .chars()
                                        .take(300)
                                        .collect(),
                                }),
                            );
                        }
                    }
                    let _ = files::remove_file_synced(&home.run().join(CHECKING));
                }
                if regular {
                    next = tokio::time::Instant::now() + backoff + Duration::from_secs(jitter);
                }
            } else if now >= next {
                next = tokio::time::Instant::now() + CHECK;
            }
            let wake = if now < peer_after && peer_check.exists() {
                next.min(peer_after)
            } else {
                next
            };
            tokio::select! {
                _ = files.changed() => {},
                _ = tokio::time::sleep_until(wake) => {},
            }
        }
    }

    fn finished(&self) -> bool {
        self.home.run().join("off").exists()
            || self.home.run().join("paused").exists()
            || !self.home.root().exists()
    }

    /// Returns (true) once the rescue job has adopted a newer keeper.
    async fn update_loop(&self) -> bool {
        let home = &self.home;
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![
            home.run().join(FEED),
            home.run().join("test-keeper-clock.json"),
            home.run().join(GIVE_WAY),
            home.run().join("previous"),
            home.run().join(FAILED),
            home.run().join("off"),
            home.run().join("paused"),
            home.run().join("stopped"),
            home.root().join(crate::SELECTOR),
            home.bin(),
            home.root().join("backup/restoring"),
        ]);
        loop {
            if self.finished() || gives_way(home) {
                return false;
            }
            let settles = self.settles();
            match self.round(clock_now(home)).await {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => eprintln!("Kuvo keeper updates: {error}"),
            }
            let installed = fleet::installed(home)
                .ok()
                .and_then(|(installed, _)| installed);
            let pending = feed_candidate(home, &self.keys)
                .filter(|candidate| candidate.newer_than(installed.as_deref()));
            let mut wake = None;
            if let Some(candidate) = pending {
                // A failed stage or selection retries independently of the feed.
                wake = Some(tokio::time::Instant::now() + Duration::from_secs(30));
                let left = candidate.switch_at().saturating_sub(clock_now(home));
                if left > 0 {
                    wake = wake.map(|wake| {
                        wake.min(tokio::time::Instant::now() + Duration::from_millis(left as u64))
                    });
                }
            }
            let again = self
                .offered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .values()
                .flatten()
                .filter(|again| **again > std::time::Instant::now())
                .min()
                .map(|again| tokio::time::Instant::from_std(*again));
            wake = [wake, again, settles].into_iter().flatten().min();
            tokio::select! {
                _ = files.changed() => {},
                () = self.works.notified() => {},
                _ = async { match wake { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OWNER, RELEASES, public_feed};

    #[test]
    fn a_flood_leaves_one_check_pending_until_the_next_minute() {
        use super::{Duration, Home, Instant, PEER_CHECK, nudge, take_peer_check};
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        let marker = home.run().join(PEER_CHECK);
        let start = Instant::now();
        let mut after = start;
        let mut checks = Vec::new();
        for second in 0..120 {
            nudge(&home).unwrap();
            let now = start + Duration::from_secs(second);
            if take_peer_check(&marker, now, &mut after, false) {
                checks.push(second);
            }
        }
        assert_eq!(checks, [0, 60]);
        let next = start + Duration::from_secs(120);
        assert!(take_peer_check(&marker, next, &mut after, false));
        assert!(!marker.exists());
    }

    /// Only an updater that runs is at work: what a stopped one left behind is not.
    #[test]
    fn it_is_preparing_only_while_a_live_updater_says_so() {
        use super::{CHECK_NOW, CHECKING, Doing, Home, Step, doing, step};
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        step(&home, Some(Step::Downloading));
        assert_eq!(doing(&home), Doing::Nothing, "no updater runs");
        let this = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        std::fs::write(home.run().join(OWNER), serde_json::to_vec(&this).unwrap()).unwrap();
        for (at, does) in [
            (Step::Downloading, Doing::Preparing),
            (Step::DownloadingEngine, Doing::Preparing),
            (Step::CheckingIt, Doing::Preparing),
            (Step::Installing, Doing::Installing),
        ] {
            step(&home, Some(at));
            assert_eq!(doing(&home), does, "{at:?}");
        }
        step(&home, None);
        assert_eq!(doing(&home), Doing::Nothing);
        for marker in [CHECKING, CHECK_NOW] {
            std::fs::write(home.run().join(marker), b"").unwrap();
            assert_eq!(doing(&home), Doing::Looking, "{marker}");
            std::fs::remove_file(home.run().join(marker)).unwrap();
        }
    }

    #[test]
    fn a_failed_outcome_write_still_ends_preparation() {
        use super::{ActiveStep, Home, Outcome, STEP, Step, update_status};
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        let marker = home.run().join(STEP);
        std::fs::create_dir_all(home.run().join(".update-state.lock")).unwrap();
        let finish = || {
            let _preparing = ActiveStep::begin(&home, Step::Downloading);
            assert!(marker.exists());
            update_status::note_last(&home, 100, Outcome::Failed { version: None, message: "Download failed".into() })
        };
        assert!(finish().is_err());
        assert!(!marker.exists());
    }

    #[test]
    fn trying_again_lets_go_of_a_failure_but_not_of_a_refused_release() {
        use super::{CHECK_NOW, FAILED, Home, try_again};
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        for each in [FAILED, "update-cannot"] {
            std::fs::write(home.run().join(each), "kept").unwrap();
        }
        try_again(&home).unwrap();
        assert!(!home.run().join(FAILED).exists());
        assert!(home.run().join("update-cannot").exists());
        assert!(home.run().join(CHECK_NOW).exists());
        try_again(&home).expect("nothing failed is no error");
    }

    #[test]
    fn it_is_switching_while_a_release_is_put_in_place_or_on_trial() {
        use super::{Home, Step, fleet, step, switching};
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().to_owned()).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        assert!(!switching(&home));

        let this = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        std::fs::write(home.run().join(OWNER), serde_json::to_vec(&this).unwrap()).unwrap();
        step(&home, Some(Step::Downloading));
        assert!(!switching(&home), "a download leaves the server running");
        step(&home, Some(Step::Installing));
        assert!(switching(&home));
        step(&home, None);

        // On trial: the one before it is kept until it's known to work.
        let release = |version: &str| format!("versions/{version}-{}/bin", "a".repeat(12));
        std::fs::write(home.root().join(crate::SELECTOR), release("0.8.0-beta.2")).unwrap();
        let previous = home.run().join("previous");
        std::fs::write(&previous, release("0.8.0-beta.1")).unwrap();
        assert!(switching(&home));
        let long_ago = std::time::SystemTime::now() - fleet::keeper_trial_limit() * 2;
        std::fs::File::options().write(true).open(&previous).unwrap().set_modified(long_ago).unwrap();
        assert!(!switching(&home), "it never came up");
    }

    #[test]
    fn a_beta_reads_the_beta_tag_and_a_release_reads_the_latest() {
        let feed = |betas| public_feed(RELEASES, betas, false);
        let beta = "https://github.com/serhatandic/kuvo/releases/download/beta/boxes.json";
        let stable = "https://github.com/serhatandic/kuvo/releases/latest/download/boxes.json";
        assert_eq!(feed(true), beta);
        assert_eq!(feed(false), stable);
        assert_eq!(
            public_feed("http://127.0.0.1:9/releases/", true, false),
            "http://127.0.0.1:9/releases/download/beta/boxes.json"
        );
    }

    #[test]
    fn past_0_8_0_a_computer_reads_the_live_feeds() {
        let feed = |betas| public_feed(RELEASES, betas, true);
        assert_eq!(
            feed(false),
            "https://github.com/serhatandic/kuvo/releases/latest/download/boxes-current.json"
        );
        assert_eq!(
            feed(true),
            "https://github.com/serhatandic/kuvo/releases/download/beta/boxes-current.json"
        );
    }

    /// Why a feed check failed, from a real request: a host name that can't be looked up, a port
    /// nothing listens on, and a feed that answers with an error. And a cause a newer keeper names
    /// reads as none, its record still read.
    #[tokio::test]
    async fn a_failed_check_says_why() {
        use super::FeedCause;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap();
        let cause = |url: &'static str| {
            let client = client.clone();
            async move {
                let error = client
                    .get(url)
                    .send()
                    .await
                    .and_then(reqwest::Response::error_for_status)
                    .unwrap_err();
                FeedCause::of(&error)
            }
        };
        // (A name lookup that fails, as the system's does, at once: no real DNS asked.)
        struct NoName;
        impl reqwest::dns::Resolve for NoName {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async {
                    Err(std::io::Error::other(
                        "failed to lookup address information: nodename nor servname provided, or not known",
                    )
                    .into())
                })
            }
        }
        let unnamed = reqwest::Client::builder()
            .dns_resolver(std::sync::Arc::new(NoName))
            .build()
            .unwrap();
        let error = unnamed
            .get("http://feed.example.ts.net/boxes.json")
            .send()
            .await
            .unwrap_err();
        assert_eq!(FeedCause::of(&error), Some(FeedCause::Lookup), "{error:?}");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let refused = format!("http://127.0.0.1:{port}/boxes.json").leak();
        assert_eq!(cause(refused).await, Some(FeedCause::Connect));
        let feed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let answering = format!("http://{}/boxes.json", feed.local_addr().unwrap()).leak();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = feed.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        });
        assert_eq!(
            cause(answering).await,
            Some(FeedCause::Answer { status: 503 })
        );
        let newer: super::FeedFailure = serde_json::from_value(serde_json::json!({
            "channel": "https://feed.example/boxes.json", "since": 1, "unreachable": true,
            "cause": { "kind": "proxy" },
        }))
        .unwrap();
        assert_eq!((newer.unreachable, newer.cause()), (true, None));
        let known: super::FeedFailure = serde_json::from_value(serde_json::json!({
            "channel": "https://feed.example/boxes.json", "since": 1, "unreachable": true,
            "cause": { "kind": "answer", "status": 503 },
        }))
        .unwrap();
        assert_eq!(known.cause(), Some(FeedCause::Answer { status: 503 }));
    }
}
