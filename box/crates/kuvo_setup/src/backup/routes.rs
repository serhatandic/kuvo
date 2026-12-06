//! Resident entry points. Requests carrying paths or keys require the local app.
use kuvo_os::timer_fires::{self, Timer};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use http::header::{CACHE_CONTROL, HeaderValue};
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    routes::get_kuvo_box_backups_status as health,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, Caller, LocalOrigin, Refusal, Registry, RouteReply, Transport};
use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Backups, Destination, DestinationStore, DiskStore, Error, PointId, Reason, RecoveryKey,
    RestorePoint, Result, Source, SshStore, expired_points,
};
use crate::{SetupHandle, model::Link, storage::Files};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    version: u64,
    enabled: bool,
    source: Source,
    key: String,
    dest: Destination,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk: Option<u64>,
    projects: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<RestorePoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_daily: Option<RestorePoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Why the last try failed, in kind (`error` keeps its words): what the row says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
    /// When backups were turned on (ms): days are counted from it until the first one is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HealthConfig {
    enabled: bool,
    dest: Destination,
    disk: Option<u64>,
    last: Option<VerifiedAt>,
    last_daily: Option<VerifiedAt>,
    error: Option<String>,
    #[serde(default)]
    failure: Option<Failure>,
    #[serde(default)]
    enabled_at: Option<i64>,
}

impl HealthConfig {
    fn failed(&self) -> bool {
        self.error.as_ref().is_some_and(|error| !error.is_empty())
    }
}

#[derive(Deserialize)]
struct VerifiedAt {
    at: i64,
}

/// Why a backup failed, as a computer's backup row says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Failure {
    DiskFull,
    DiskAway,
    ComputerAway,
    NotMember,
    NotJoined,
    #[serde(other)]
    Other,
}

impl Failure {
    fn of(error: &Error) -> Self {
        match error {
            Error::Io(error)
                if error.kind() == std::io::ErrorKind::StorageFull
                    || error.raw_os_error() == Some(NO_SPACE) =>
            {
                Self::DiskFull
            }
            Error::Message(DISK_AWAY) => Self::DiskAway,
            Error::Message(COMPUTER_AWAY) => Self::ComputerAway,
            Error::Message(NOT_MEMBER) => Self::NotMember,
            Error::Message(NOT_JOINED) => Self::NotJoined,
            _ => Self::Other,
        }
    }

    /// Its plain reason, after "Backup failed · ", naming where backups go (`to`).
    fn reason(self, to: Option<&str>) -> String {
        let to = to.unwrap_or("the backup computer");
        match self {
            Self::DiskFull => "disk full".into(),
            Self::DiskAway => "backup disk not connected".into(),
            Self::ComputerAway => format!("{to} couldn’t be reached"),
            Self::NotMember => format!("{to} isn’t in your setup any more"),
            Self::NotJoined => "this computer is still joining your setup".into(),
            Self::Other => "it didn’t finish".into(),
        }
    }
}

/// ENOSPC, on the systems a box runs on (Windows says it as `StorageFull`).
const NO_SPACE: i32 = 28;
const DISK_AWAY: &str = "Reconnect the selected backup disk.";
const COMPUTER_AWAY: &str = "Choose an enrolled computer that supports Relay backups.";
const NOT_MEMBER: &str = "Choose a current member of this setup for backups.";
const NOT_JOINED: &str = "Wait for accepted backup membership.";
const DAY_MS: i64 = 86_400_000;
/// Missed days before the bell says so: one night off doesn't count, a second missed day does.
pub const MISSED_DAYS_TOLD: i64 = 2;

/// Whole days with no backup between the last one (or turning backups on, `since`) and today, in
/// the days the daily backup counts (UTC): today, still to come, isn't one.
pub fn missed_days(since: i64, now: i64) -> i64 {
    (now.div_euclid(DAY_MS) - since.div_euclid(DAY_MS) - 1).max(0)
}

/// What the bell says once backups have missed days in a row (`MISSED_DAYS_TOLD`), in the box's
/// words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedNotice {
    pub title: String,
    pub body: String,
}

/// Tells the bell (the box's notices) what backups missed.
pub type Tell = Arc<dyn Fn(MissedNotice) + Send + Sync>;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    confirm: Option<bool>,
    enabled: Option<bool>,
    destination: Option<Value>,
    projects: Option<Value>,
    source: Option<String>,
    id: Option<String>,
    recovery_key: Option<String>,
    previous: Option<String>,
    replacement: Option<String>,
    kind: Option<String>,
    operation: Option<String>,
    decision: Option<String>,
    /// Back Up Now from a computer's row: started, and answered at once (`{started}`).
    start: Option<bool>,
}

/// A backup under way, counted while it lasts.
struct Running<'a>(&'a AtomicUsize);

impl<'a> Running<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Service {
    /// Backups under way now (a daily one, or Back Up Now).
    running: AtomicUsize,
    tell: Option<Tell>,
    backups: Backups,
    setup: SetupHandle,
    account: PathBuf,
    relay: Option<super::relay::mail::PeerMail>,
    vault: Option<Arc<dyn super::vault::VaultBackend>>,
    queue_review: Option<Arc<dyn super::QueueReview>>,
}

impl Service {
    fn config_path(&self) -> PathBuf {
        self.backups.root().join("backup/configuration.json")
    }

    fn read_config<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>> {
        files::read(&self.config_path())?
            .map(|bytes| {
                let value: Value = serde_json::from_slice(&bytes)?;
                if value.get("version").and_then(Value::as_u64) != Some(1) {
                    return Err(Error::Message("Unsupported backup configuration."));
                }
                Ok(serde_json::from_value(value)?)
            })
            .transpose()
    }

    fn config(&self) -> Result<Option<Config>> {
        self.read_config()
    }

    fn save(&self, config: &Config) -> Result<()> {
        files::write_secret(&self.config_path(), &serde_json::to_vec(config)?)?;
        Ok(())
    }

    fn link(&self) -> Result<Option<Link>> {
        Files::new(self.backups.root().to_owned())
            .read(crate::actor::LINK)
            .map_err(|error| Error::Detail(error.to_string()))
    }

    fn boundary(&self, restoring: bool) -> Result<super::boundary::Boundary> {
        let files = Files::new(self.backups.root().to_owned());
        let roots = self.backups.roots.clone();
        if restoring {
            Ok(
                super::boundary::Boundary::read(files, self.setup.clone(), roots, true)?
                    .with_relay(self.relay.clone()),
            )
        } else {
            super::boundary::Boundary::capture_from(files, self.setup.clone(), roots)
        }
    }

    fn health(&self, config: Option<&HealthConfig>) -> Value {
        let available = config.map(|config| self.available(&config.dest, config.disk));
        json!({
            "enabled": config.is_some_and(|config| config.enabled),
            "destinationKind": config.map(|config| match config.dest {
                Destination::Disk { .. } => "disk",
                Destination::Computer { .. } => "computer",
            }),
            "destinationAvailable": available,
            "lastVerifiedAt": config.and_then(|config| config.last.as_ref().map(|point| point.at)),
            "attention": config.is_some_and(HealthConfig::failed),
            "row": self.row(config, jiff::Timestamp::now().as_millisecond()),
        })
    }

    /// Where backups go, as people say it: the computer's name, or the disk folder's.
    fn destination_name(&self, dest: &Destination) -> Option<String> {
        match dest {
            Destination::Computer { computer, .. } => {
                let key = kuvo_wire::keys::decode_exact::<32>(computer)?;
                let rosters = self.setup.rosters();
                let roster = rosters.borrow();
                let name = roster.as_ref()?.member(&key)?.name.clone();
                (!name.trim().is_empty()).then_some(name)
            }
            Destination::Disk { path } => {
                path.file_name().map(|name| name.to_string_lossy().into_owned())
            }
        }
    }

    /// The computer's one backup row (PROTOCOL.md, "Backups"): how it stands, in words, and Back
    /// Up Now (Try Again after a failure) where one can start: on, none under way, and today's not
    /// made yet or the last try failed. (One made today is kept: Back Up Now never replaces it.)
    fn row(&self, config: Option<&HealthConfig>, now: i64) -> Value {
        let word = |text: String| json!({ "text": text });
        let Some(config) = config.filter(|config| config.enabled) else {
            return json!({ "tone": "off", "words": [word("Backups are off.".into())] });
        };
        let to = self.destination_name(&config.dest);
        if self.running.load(Ordering::SeqCst) > 0 {
            return json!({ "tone": "calm", "running": true, "words": [word("Backing up now…".into())] });
        }
        let made_today = config
            .last_daily
            .as_ref()
            .is_some_and(|point| point.at.div_euclid(DAY_MS) == now.div_euclid(DAY_MS));
        let action = |label: &str| json!({ "id": "now", "label": label });
        if config.failed() {
            let reason = config.failure.unwrap_or(Failure::Other).reason(to.as_deref());
            return json!({
                "tone": "warning",
                "words": [word(format!("Backup failed · {reason}"))],
                "action": action("Try Again"),
            });
        }
        let kept = match &to {
            Some(to) => format!(" (encrypted, on {to})"),
            None => " (encrypted)".into(),
        };
        let words = match &config.last {
            Some(last) => vec![
                word("Backup · ".into()),
                json!({ "text": "", "at": last.at, "as": "day" }),
                word(kept),
            ],
            None => vec![word(format!("Backup · the first runs soon{kept}"))],
        };
        let mut row = json!({ "tone": "calm", "words": words });
        if !made_today {
            row["action"] = action("Back Up Now");
        }
        row
    }

    /// Tells the bell, once, where backups have missed `MISSED_DAYS_TOLD` days or more in a row
    /// (counted from the last one made, or from turning them on). A new backup starts it over.
    fn tell_missed(&self, now: i64) -> Result<()> {
        let Some(tell) = &self.tell else { return Ok(()) };
        let Some(config) = self.read_config::<HealthConfig>()?.filter(|config| config.enabled) else {
            return Ok(());
        };
        // (From the later of the last backup and turning them on, or onto somewhere new.)
        let Some(since) = config.last.as_ref().map(|last| last.at).max(config.enabled_at) else {
            return Ok(());
        };
        let missed = missed_days(since, now);
        if missed < MISSED_DAYS_TOLD {
            return Ok(());
        }
        let told = self.backups.root().join("backup/missed-told.json");
        let said: Option<Value> = files::read(&told)?.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if said.as_ref().and_then(|said| said["since"].as_i64()) == Some(since) {
            return Ok(());
        }
        files::write_secret(&told, &serde_json::to_vec(&json!({ "since": since }))?)?;
        let body = if config.failed() {
            let reason = config.failure.unwrap_or(Failure::Other).reason(self.destination_name(&config.dest).as_deref());
            format!("The last try failed: {reason}.")
        } else {
            "No backup has run here since.".into()
        };
        tell(MissedNotice { title: format!("Backups missed {missed} days"), body });
        Ok(())
    }

    fn status(&self, config: Option<&Config>) -> Result<Value> {
        let roster = self.setup.rosters().borrow().clone();
        let local = roster
            .as_ref()
            .and_then(|roster| roster.here.map(|key| kuvo_wire::keys::encode(&key)));
        let computers: Vec<_> = roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|member| {
                let key = kuvo_wire::keys::encode(&member.key);
                let relay = self.relay.as_ref().is_some_and(|mail| mail.available(&key));
                let ssh = config.and_then(|config| match &config.dest {
                    Destination::Computer { computer, ssh } if computer == &key => ssh.as_ref(),
                    _ => None,
                });
                if !relay && ssh.is_none() {
                    return None;
                }
                let mut peer = json!({ "key": key, "name": member.name });
                if relay {
                    peer["relay"] = json!(true);
                }
                if let Some(ssh) = ssh {
                    peer["ssh"] = json!(ssh);
                }
                Some(peer)
            })
            .collect();
        let mut status = json!({
            "computer": local,
            "enabled": config.is_some_and(|config| config.enabled),
            "computers": computers,
            "defaultDestination": if computers.is_empty() { "disk" } else { "computer" },
            "destination": config.map(|config| &config.dest),
            "source": config.map(|config| &config.source),
            "projects": config.map(|config| config.projects.as_slice()).unwrap_or_default(),
            "destinationAvailable": config.map(|config| self.available(&config.dest, config.disk)),
            "lastVerifiedRestorePoint": config.and_then(|config| config.last.as_ref()),
        });
        if let Some(error) = config
            .and_then(|config| config.error.as_ref())
            .filter(|error| !error.is_empty())
        {
            status["error"] = json!(error);
        }
        if config.is_none_or(|config| config.last.is_none()) {
            status["restorePointStatus"] = json!("no separate backup");
        }
        Ok(status)
    }

    fn available(&self, dest: &Destination, disk: Option<u64>) -> bool {
        match dest {
            Destination::Disk { path } => self.separate_disk(path).is_ok_and(|id| Some(id) == disk),
            Destination::Computer {
                computer,
                ssh: Some(_),
            } => self.member(computer),
            Destination::Computer {
                computer,
                ssh: None,
            } => self
                .relay
                .as_ref()
                .is_some_and(|relay| relay.available(computer)),
        }
    }

    fn separate_disk(&self, path: &Path) -> Result<u64> {
        let device = |path| {
            files::file_stamp(path)?
                .map(|stamp| stamp.device)
                .ok_or_else(|| {
                    Error::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "Backup folder is unavailable.",
                    ))
                })
        };
        let id = device(path)?;
        if id == device(self.backups.root())? {
            return Err(Error::Message("Choose a folder on a separate disk."));
        }
        Ok(id)
    }

    fn member(&self, key: &str) -> bool {
        let Some(key) = kuvo_wire::keys::decode_exact::<32>(key) else {
            return false;
        };
        self.setup
            .rosters()
            .borrow()
            .as_ref()
            .is_some_and(|roster| roster.member(&key).is_some())
    }

    fn store(&self, dest: &Destination, source: &Source) -> Result<Box<dyn DestinationStore>> {
        let root = self.backups.root();
        match dest {
            Destination::Disk { path } => Ok(Box::new(DiskStore::open(path, root, source)?)),
            Destination::Computer {
                ssh: Some(target), ..
            } => {
                let store = SshStore::new(root, &self.account, target, source)?;
                Ok(Box::new(store))
            }
            Destination::Computer {
                computer,
                ssh: None,
            } => {
                let relay = self
                    .relay
                    .as_ref()
                    .filter(|relay| relay.available(computer))
                    .ok_or(Error::Message(COMPUTER_AWAY))?;
                let setup = self
                    .link()?
                    .and_then(|link| link.0.setup.map(|setup| setup.position.id))
                    .ok_or(Error::Message(NOT_JOINED))?;
                Ok(Box::new(super::relay::Store::new(
                    computer.clone(),
                    setup,
                    source.clone(),
                    relay.clone(),
                )))
            }
        }
    }

    /// Today's backup, made now where there's none yet (or the last try failed).
    fn before(&self, kept: &mut Config, scratch: &Path) -> Result<Option<RestorePoint>> {
        if !kept.enabled {
            return Ok(None);
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let id = PointId::generate(Reason::Daily, now)?;
        if let Some(point) = &kept.last_daily
            && id.day() == point.id.day()
            && kept.error.is_none()
        {
            return Ok(Some(point.clone()));
        }
        let work: Result<Option<RestorePoint>> = (|| {
            let authority = self.boundary(false)?;
            if let Destination::Disk { path } = &kept.dest
                && files::file_stamp(path)?.map(|stamp| stamp.device) != kept.disk
            {
                return Err(Error::Message(DISK_AWAY));
            }
            if let Destination::Computer {
                computer,
                ssh: Some(target),
            } = &kept.dest
            {
                if !self.member(computer) {
                    return Err(Error::Message(NOT_MEMBER));
                }
                let store =
                    SshStore::new(self.backups.root(), &self.account, target, &kept.source)?;
                store.verify(computer, &self.backups.root().join("backup"))?;
            }
            let store = self.store(&kept.dest, &kept.source)?;
            let key = RecoveryKey::parse(&kept.key)?;
            let point = self.backups.export_locked(
                &*store,
                super::PointTarget {
                    source: &kept.source,
                    key: &key,
                    id: &id,
                    at: now,
                },
                &authority,
                super::CaptureSelection {
                    projects: &kept.projects,
                    attachments: None,
                },
                scratch,
                || Ok(()),
            )?;
            kept.last = Some(point.clone());
            kept.last_daily = Some(point.clone());
            kept.error = None;
            kept.failure = None;
            self.save(kept)?;
            for expired in expired_points(&store.list()?, now)? {
                store.erase(&expired)?;
            }
            Ok(Some(point))
        })();
        if let Err(error) = &work {
            kept.error = Some(error.to_string());
            kept.failure = Some(Failure::of(error));
            // (A configuration from before `enabledAt`, never backed up: missed days count from
            // its first failed try. One backed up before counts from that backup.)
            if kept.last.is_none() {
                kept.enabled_at.get_or_insert(now);
            }
            self.save(kept)?;
        }
        work
    }

    fn destination(&self, request: Request, kept: Option<Config>) -> Result<Value> {
        if request.enabled == Some(false) {
            let (_guard, _scratch) = self.backups.scratch()?;
            let mut kept = self.config()?;
            if let Some(kept) = &mut kept {
                kept.enabled = false;
                self.save(kept)?;
            }
            return self.status(kept.as_ref());
        }
        let dest = destination(request.destination)?;
        let projects =
            super::projects::selected(request.projects, &self.backups.roots, &self.account)?;
        if request.confirm != Some(true) {
            let preview: Vec<_> = projects
                .iter()
                .map(|folder| json!({ "folder": folder, "gitStatus": "unavailable" }))
                .collect();
            return Ok(
                json!({ "destination": dest, "current": self.status(kept.as_ref())?, "projects": preview }),
            );
        }
        let (_guard, _scratch) = self.backups.scratch()?;
        let kept = self.config()?;
        let disk = match &dest {
            Destination::Disk { path } => {
                let disk = self.separate_disk(path)?;
                if projects
                    .iter()
                    .any(|folder| folder.starts_with(path) || path.starts_with(folder))
                {
                    return Err(Error::Message(
                        "Choose a backup folder separate from the selected projects.",
                    ));
                }
                disk
            }
            Destination::Computer { computer, .. } => {
                if !self.member(computer) {
                    return Err(Error::Message(
                        "Choose a current member of this setup for backups.",
                    ));
                }
                0
            }
        };
        let source = kept
            .as_ref()
            .map(|config| config.source.clone())
            .map_or_else(Source::generate, Ok)?;
        let key = match &kept {
            Some(config) => config.key.clone(),
            None => RecoveryKey::generate()?.expose(),
        };
        if let Destination::Computer {
            computer,
            ssh: Some(target),
        } = &dest
        {
            let store = SshStore::new(self.backups.root(), &self.account, target, &source)?;
            store.verify(computer, &self.backups.root().join("backup"))?;
        }
        self.store(&dest, &source)?.list()?;
        // (Turned on again, or onto somewhere new: missed days count from now.)
        let enabled_at = kept
            .as_ref()
            .filter(|config| config.enabled && config.dest == dest)
            .and_then(|config| config.enabled_at)
            .unwrap_or_else(|| jiff::Timestamp::now().as_millisecond());
        let (last, last_daily) = kept
            .filter(|config| config.dest == dest)
            .map_or((None, None), |config| (config.last, config.last_daily));
        let config = Config {
            version: 1,
            enabled: true,
            key,
            source,
            disk: matches!(dest, Destination::Disk { .. }).then_some(disk),
            dest,
            projects,
            last,
            last_daily,
            error: None,
            failure: None,
            enabled_at: Some(enabled_at),
        };
        self.save(&config)?;
        let mut status = self.status(Some(&config))?;
        status["recoveryKey"] = json!(config.key);
        Ok(status)
    }

    fn handle(&self, action: Action, request: Request) -> Result<(u16, Value)> {
        let mut config = self.config()?;
        let reply = match action {
            Action::Read => {
                let mut status = self.status(config.as_ref())?;
                if let Some(journal) =
                    files::read(&self.backups.root().join("backup/restore.json"))?
                {
                    let mut journal: Value = serde_json::from_slice(&journal)?;
                    if let Some(journal) = journal.as_object_mut() {
                        journal.shift_remove("formatVersion");
                    }
                    status["restore"] = journal;
                }
                status
            }
            Action::Destination => self.destination(request, config)?,
            Action::Pending => super::pending::list(&self.backups, self.queue_review.as_deref())?,
            Action::ReviewPending => {
                if request.kind.as_deref() != Some("queueItem") {
                    return Err(Error::Message(
                        "Check whether this work already ran, then confirm it’s still due.",
                    ));
                }
                let review = self
                    .queue_review
                    .as_deref()
                    .ok_or(Error::Message("Work Queue review is unavailable."))?;
                super::pending::settle(
                    &self.backups,
                    review,
                    request.id.as_deref().unwrap_or_default(),
                    request.operation.as_deref().unwrap_or_default(),
                    request.decision.as_deref().unwrap_or_default(),
                )?
            }
            Action::Match => {
                let _operation = self.backups.scratch()?;
                let source = request.source.unwrap_or_default().try_into().map_err(|_| {
                    Error::Message("Choose the old computer and its new membership.")
                })?;
                let command = crate::actor::Command::BackupMatch {
                    source,
                    previous: request.previous.unwrap_or_default(),
                    replacement: request.replacement.unwrap_or_default(),
                };
                let response = tokio::runtime::Handle::current().block_on(self.setup.request(command))
                    .map_err(|_| Error::Message("On the main computer, remove the old membership and add the replacement with fresh keys first."))?;
                return Ok((response.status, response.value));
            }
            Action::Now => {
                if config.as_ref().is_none_or(|config| !config.enabled) {
                    return Ok((200, json!({ "point": null })));
                }
                let _running = Running::start(&self.running);
                // Read and publish configuration under the same operation lock.
                let (_guard, scratch) = self.backups.scratch()?;
                config = self.config()?;
                json!({ "point": config.as_mut().map(|config| self.before(config, scratch.path())).transpose()?.flatten() })
            }
            Action::VaultExport | Action::VaultImport => {
                let dest = destination(
                    request
                        .destination
                        .or_else(|| config.as_ref().map(|kept| json!(kept.dest))),
                )?;
                if request.confirm != Some(true) {
                    return Ok((
                        400,
                        json!({ "message": "Confirm this backup operation first." }),
                    ));
                }
                let Some(vault) = self.vault.as_deref().filter(|vault| vault.holds_vault()) else {
                    return Ok((
                        503,
                        json!({ "message": "Open the vault on this computer first." }),
                    ));
                };
                let source = request
                    .source
                    .or_else(|| config.as_ref().map(|kept| kept.source.to_string()));
                if matches!(action, Action::VaultExport) {
                    let Some(kept) = config.filter(|kept| {
                        kept.enabled
                            && kept.dest == dest
                            && source.as_deref() == Some(kept.source.0.as_str())
                    }) else {
                        return Err(Error::Message(
                            "Choose a separate backup destination before exporting the vault.",
                        ));
                    };
                    let store = self.store(&dest, &kept.source)?;
                    json!(self.backups.export_vault(
                        &*store,
                        &kept.source,
                        vault,
                        jiff::Timestamp::now().as_millisecond(),
                    )?)
                } else {
                    let Some(key) = request.recovery_key else {
                        return Ok((
                            400,
                            json!({ "message": "Choose a restore point and enter its recovery key." }),
                        ));
                    };
                    let id: PointId = request
                        .id
                        .unwrap_or_default()
                        .try_into()
                        .map_err(|_| Error::Message("Choose a vault export."))?;
                    if id.reason() != Reason::Vault {
                        return Err(Error::Message("Choose a vault export."));
                    }
                    let source: Source = source.unwrap_or_default().try_into()?;
                    let store = self.store(&dest, &source)?;
                    json!(self.backups.import_vault(
                        &*store,
                        &source,
                        &id,
                        &RecoveryKey::parse(&key)?,
                        vault
                    )?)
                }
            }
            Action::Points | Action::Restore | Action::Erase => {
                let dest = request
                    .destination
                    .or_else(|| config.as_ref().map(|config| json!(config.dest)));
                let dest = destination(dest)?;
                let source = request
                    .source
                    .map(Source::try_from)
                    .transpose()?
                    .or_else(|| config.as_ref().map(|config| config.source.clone()))
                    .ok_or(Error::Message("Choose the backup's computer."))?;
                if matches!(action, Action::Points) {
                    return Ok((
                        200,
                        json!({ "points": self.store(&dest, &source)?.list()? }),
                    ));
                }
                if request.confirm != Some(true) {
                    return Ok((
                        400,
                        json!({ "message": "Confirm this backup operation first." }),
                    ));
                }
                if matches!(action, Action::Restore) && request.recovery_key.is_none() {
                    return Ok((
                        400,
                        json!({ "message": "Choose a restore point and enter its recovery key." }),
                    ));
                }
                let id: PointId = request.id.unwrap_or_default().try_into()?;
                let store = self.store(&dest, &source)?;
                if matches!(action, Action::Erase) {
                    let (_guard, _scratch) = self.backups.scratch()?;
                    store.erase(&id)?;
                    if let Some(mut kept) = self
                        .config()?
                        .filter(|config| config.dest == dest && config.source == source)
                    {
                        if kept.last.as_ref().is_some_and(|point| point.id == id) {
                            kept.last = None;
                        }
                        if kept.last_daily.as_ref().is_some_and(|point| point.id == id) {
                            kept.last_daily = None;
                        }
                        self.save(&kept)?;
                    }
                    json!({ "erased": id })
                } else {
                    let key = RecoveryKey::parse(&request.recovery_key.expect("checked key"))?;
                    json!(
                        self.backups
                            .restore_with(&*store, &source, &key, &id, || self.boundary(true))?
                    )
                }
            }
        };
        Ok((200, reply))
    }
}

fn destination(given: Option<Value>) -> Result<Destination> {
    let invalid =
        || Error::Message("Choose an enrolled backup computer or a folder on a connected disk.");
    let given = given.ok_or_else(invalid)?;
    if given.get("ssh").is_some_and(Value::is_null) {
        return Err(invalid());
    }
    match serde_json::from_value(given).map_err(|_| invalid())? {
        Destination::Disk { path }
            if path.is_absolute() && !path.to_string_lossy().contains('\0') =>
        {
            let path = path.canonicalize().unwrap_or(path);
            Ok(Destination::Disk { path: kuvo_os::platform::conventional_path(path) })
        }
        Destination::Computer { computer, ssh }
            if super::url_token(&computer, 43)
                && ssh.as_deref().is_none_or(super::destination::valid_ssh) =>
        {
            Ok(Destination::Computer { computer, ssh })
        }
        _ => Err(invalid()),
    }
}

#[derive(Clone, Copy)]
enum Action {
    Read,
    Destination,
    Now,
    Match,
    Pending,
    ReviewPending,
    Points,
    Restore,
    Erase,
    VaultExport,
    VaultImport,
}

fn local_app(caller: &Caller) -> bool {
    matches!(
        caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App | LocalOrigin::Mac,
            ..
        })
    )
}

fn no_store<R: RouteSpec>(mut answer: RouteReply<R>) -> RouteReply<R> {
    answer
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

// The local-app operations are legacy routes in TS. Keep their looser decoding
// and register exact paths so they never fall through to the engine.
macro_rules! legacy {
    ($name:ident, $method:literal, $path:literal, $body:expr) => {
        struct $name;
        impl RouteSpec for $name {
            type Body = Request;
            const ROUTE: &'static Route = &Route {
                method: $method,
                path: concat!("kuvo/box/backups", $path),
                feature: "box.backups",
                answers: &[
                    (200, &ANY),
                    (400, &ANY),
                    (403, &ANY),
                    (409, &ANY),
                    (503, &ANY),
                ],
                body: $body,
            };
        }
        impl JsonStatus<200> for $name {
            type Body = Value;
        }
        impl JsonStatus<400> for $name {
            type Body = Value;
        }
        impl JsonStatus<403> for $name {
            type Body = Value;
        }
        impl JsonStatus<409> for $name {
            type Body = Value;
        }
        impl JsonStatus<503> for $name {
            type Body = Value;
        }
    };
}
static ANY: Shape = Shape::Primitive(Primitive::Any);
legacy!(Read, "GET", "", None);
legacy!(Pending, "GET", "/pending", None);
legacy!(ReviewPending, "POST", "/pending", Some(&ANY));
legacy!(Configure, "POST", "/destination", Some(&ANY));
legacy!(Now, "POST", "/now", Some(&ANY));
legacy!(Match, "POST", "/match", Some(&ANY));
legacy!(Points, "POST", "/points", Some(&ANY));
legacy!(Restore, "POST", "/restore", Some(&ANY));
legacy!(Erase, "POST", "/erase", Some(&ANY));
legacy!(VaultExport, "POST", "/vault", Some(&ANY));
legacy!(VaultImport, "POST", "/vault/import", Some(&ANY));

/// Whether a paired device may ask too: only what carries no paths or keys (Back Up Now).
fn paired_may(action: Action) -> bool {
    matches!(action, Action::Now)
}

fn register_local<R>(routes: &mut Registry, service: &Arc<Service>, action: Action)
where
    R: RouteSpec<Body = Request>
        + JsonStatus<200, Body = Value>
        + JsonStatus<400, Body = Value>
        + JsonStatus<403, Body = Value>
        + JsonStatus<409, Body = Value>
        + JsonStatus<503, Body = Value>,
{
    let service = service.clone();
    routes.register_decoded::<R, _, _, _>(
        Access::Any,
        |body| {
            let value: Value = serde_json::from_slice(body).unwrap_or_default();
            Ok(serde_json::from_value(value).unwrap_or_default())
        },
        move |call| {
            let service = service.clone();
            async move {
                let paired = paired_may(action) && call.request.caller.pairing().is_some();
                if !local_app(&call.request.caller) && !paired {
                    return Ok(no_store(RouteReply::json::<403>(
                        json!({ "message": "Open backups on this computer." }),
                    )));
                }
                // Back Up Now from a computer's row: started, and answered at once; its row says
                // it's under way until it ends.
                if matches!(action, Action::Now) && call.body.start == Some(true) {
                    let enabled = service
                        .read_config::<HealthConfig>()
                        .ok()
                        .flatten()
                        .is_some_and(|config| config.enabled);
                    // (One at a time: two devices asking together start one.)
                    if !enabled || service.running.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                        return Ok(no_store(RouteReply::json::<200>(json!({ "started": false }))));
                    }
                    tokio::spawn(async move {
                        let work = service.clone();
                        let _ = on_own_thread(move || work.handle(Action::Now, Request::default())).await;
                        service.running.fetch_sub(1, Ordering::SeqCst);
                        let _ = on_own_thread(move || service.tell_missed(jiff::Timestamp::now().as_millisecond())).await;
                    });
                    return Ok(no_store(RouteReply::json::<200>(json!({ "started": true }))));
                }
                let reply = on_own_thread(move || service.handle(action, call.body)).await;
                Ok(no_store(match reply {
                    Ok(Ok((200, value))) => RouteReply::json::<200>(value),
                    Ok(Ok((400, value))) => RouteReply::json::<400>(value),
                    Ok(Ok((409, value))) => RouteReply::json::<409>(value),
                    Ok(Ok((503, value))) => RouteReply::json::<503>(value),
                    Ok(Err(error)) => {
                        RouteReply::json::<409>(json!({ "message": error.to_string() }))
                    }
                    _ => {
                        return Err(Refusal::new(
                            http::StatusCode::SERVICE_UNAVAILABLE,
                            "Backup status is unavailable.",
                        ));
                    }
                }))
            }
        },
    );
}

/// A backup step runs on a thread of its own, not the capped blocking pool: it can copy for
/// minutes over SSH or Relay, and some steps wait on the runtime (`Handle::block_on`: the setup
/// actor, Relay mail), which needs the pool.
async fn on_own_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<T> {
    kuvo_os::threads::own_thread("kuvo-backup", work).await
}

pub fn register(
    routes: &mut Registry,
    home: Home,
    account: PathBuf,
    setup: SetupHandle,
    relay: Option<super::relay::mail::PeerMail>,
    vault: Option<Arc<dyn super::vault::VaultBackend>>,
    queue_review: Option<Arc<dyn super::QueueReview>>,
    tell: Option<Tell>,
) -> Resident {
    let service = Arc::new(Service {
        running: AtomicUsize::new(0),
        tell,
        backups: Backups::with_environment(home, &std::env::vars_os().collect()),
        setup,
        account,
        relay,
        vault,
        queue_review,
    });
    let health = service.clone();
    routes.register::<health::Spec, _, _>(Access::Any, move |call| {
        let service = health.clone();
        async move {
            if !local_app(&call.request.caller) && call.request.caller.pairing().is_none() {
                return Ok(no_store(RouteReply::json::<403>(health::Status403 {
                    message: "Open backup status from a paired Kuvo Code client.".into(),
                })));
            }
            let status = tokio::task::spawn_blocking(move || {
                let config = service.read_config()?;
                Ok::<_, Error>(service.health(config.as_ref()))
            })
            .await;
            let status = status
                .ok()
                .and_then(Result::ok)
                .and_then(|value| serde_json::from_value(value).ok());
            Ok(no_store(match status {
                Some(status) => RouteReply::json::<200>(status),
                None => RouteReply::json::<503>(health::Status503 {
                    message: "Backup status is unavailable.".into(),
                }),
            }))
        }
    });
    register_local::<Read>(routes, &service, Action::Read);
    register_local::<Pending>(routes, &service, Action::Pending);
    register_local::<ReviewPending>(routes, &service, Action::ReviewPending);
    register_local::<Configure>(routes, &service, Action::Destination);
    register_local::<Now>(routes, &service, Action::Now);
    register_local::<Match>(routes, &service, Action::Match);
    register_local::<Points>(routes, &service, Action::Points);
    register_local::<Restore>(routes, &service, Action::Restore);
    register_local::<Erase>(routes, &service, Action::Erase);
    register_local::<VaultExport>(routes, &service, Action::VaultExport);
    register_local::<VaultImport>(routes, &service, Action::VaultImport);
    let daily = service.clone();
    let task = tokio::spawn(async move {
        use std::time::Duration;
        use tokio::time::Instant;
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![daily.config_path()]);
        let mut selection = None;
        let mut retry = None;
        loop {
            let due = match daily.config() {
                Ok(Some(config)) if config.enabled => {
                    let chosen = json!([config.source, config.dest, config.disk, config.projects]);
                    if selection.as_ref() != Some(&chosen) {
                        selection = Some(chosen);
                        retry = Some(Instant::now() + Duration::from_secs(60));
                    }
                    let now = jiff::Timestamp::now();
                    let today = now.strftime("%Y-%m-%d").to_string();
                    if config.last_daily.as_ref().is_some_and(|point| point.id.day() == today)
                        && config.error.is_none() {
                        retry = None;
                        let ms = now.as_millisecond();
                        let midnight = 86_400_000 - ms.rem_euclid(86_400_000);
                        Some(Instant::now() + Duration::from_millis(midnight as u64))
                    } else {
                        Some(*retry.get_or_insert_with(Instant::now))
                    }
                }
                _ => { selection = None; retry = None; None }
            };
            let Some(due) = due else { files.changed().await; continue; };
            tokio::select! {
                _ = files.changed() => continue,
                _ = timer_fires::sleep_until(Timer::BackupDaily, due) => {},
            }
            let service = daily.clone();
            let _ = on_own_thread(move || service.handle(Action::Now, Request::default())).await;
            // (After its own try, so a computer back from days off catches up before the bell
            // hears of missed days.)
            let told = daily.clone();
            let _ = on_own_thread(move || told.tell_missed(jiff::Timestamp::now().as_millisecond())).await;
            // A failed scheduled export is real work; keep its retry, including
            // across the configuration's own newly written error field.
            retry = Some(Instant::now() + Duration::from_secs(15 * 60));
        }
    });
    Resident { service, task }
}

/// Keeps the backup service and its scheduler alive for this resident.
pub struct Resident {
    service: Arc<Service>,
    task: tokio::task::JoinHandle<()>,
}

impl Resident {
    /// Tells the bell where backups have missed days by `now` (ms), once a streak: what the
    /// scheduler does each time it looks.
    pub fn tell_missed(&self, now: i64) -> Result<()> {
        self.service.tell_missed(now)
    }

    /// Verify the current configured point before the removal owner commits its
    /// receipt. Call on a blocking worker, as readback may use SSH or Relay.
    pub fn verify_configured_wipe<T>(
        &self,
        source: &Source,
        id: &PointId,
        commit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let service = &self.service;
        let backups = &service.backups;
        let (_guard, scratch) = backups.scratch()?;
        let kept = service
            .config()?
            .filter(|kept| &kept.source == source)
            .ok_or(Error::Message("The pre-wipe backup configuration changed."))?;
        if let Destination::Disk { path } = &kept.dest
            && files::file_stamp(path)?.map(|stamp| stamp.device) != kept.disk
        {
            return Err(Error::Message("Reconnect the selected backup disk."));
        }
        let store = service.store(&kept.dest, source)?;
        backups.verify_locked(
            &*store,
            source,
            &RecoveryKey::parse(&kept.key)?,
            id,
            scratch.path(),
        )?;
        commit()
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_said_by_its_kind() {
        let full = Error::Io(std::io::Error::from_raw_os_error(NO_SPACE));
        assert_eq!(Failure::of(&full), Failure::DiskFull);
        assert_eq!(Failure::of(&Error::Io(std::io::ErrorKind::StorageFull.into())), Failure::DiskFull);
        assert_eq!(Failure::of(&Error::Message(DISK_AWAY)), Failure::DiskAway);
        assert_eq!(Failure::of(&Error::Message(COMPUTER_AWAY)), Failure::ComputerAway);
        assert_eq!(Failure::of(&Error::Detail("ssh: connection refused".into())), Failure::Other);
        assert_eq!(Failure::ComputerAway.reason(Some("studio-mini")), "studio-mini couldn’t be reached");
        assert_eq!(Failure::DiskFull.reason(None), "disk full");
    }
}
