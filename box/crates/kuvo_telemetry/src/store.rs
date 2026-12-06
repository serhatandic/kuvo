//! What analytics keep on disk, in `run/analytics`: the computer's random IDs, its own switch,
//! the failures waiting to be sent, and the log of what was sent.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DAY_MS: u64 = 86_400_000;
/// The failure queue's caps.
pub const QUEUE_EVENTS: usize = 1000;
pub const QUEUE_BYTES: usize = 1 << 20;
pub(crate) const QUEUE_DAYS: u64 = 7;
/// The sent log keeps a week, and at most this much.
pub(crate) const LOG_BYTES: u64 = 1 << 20;

/// An event as it goes out: its name, when it happened (ms since 1970) and its properties.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outgoing {
    pub name: String,
    pub at: u64,
    pub properties: Map<String, Value>,
}

impl Outgoing {
    pub fn size(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |bytes| bytes.len() + 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub install: String,
    pub setup: String,
}

pub fn random_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("no system randomness"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The switch as this computer keeps it for itself: whether it's on (never set: on), whether
/// the first-launch note was shown here, and an "off" made here that the setup hasn't taken yet
/// (`pending_off`); or there but unreadable, which is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Local {
    Kept { enabled: Option<bool>, noted: bool, pending_off: Option<PendingOff> },
    Unreadable,
}

/// An "off" made on this computer, held here until the setup has it: `id` tells one from another
/// (the time it was made here, compared with nothing), and `taken` is the setup and the change of
/// its value that took it, once the main computer said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOff {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<Taken>,
}

/// Where the main computer took an "off": the setup's ID and the change of its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Taken {
    pub setup_id: String,
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub struct Store {
    folder: PathBuf,
}

impl Store {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn log_path(&self) -> PathBuf {
        self.folder.join("sent.log")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// The computer's IDs, made the first time (then `true`).
    pub fn identity(&self) -> io::Result<(Identity, bool)> {
        let path = self.path("identity.json");
        let valid = |id: &str| crate::values::Id::new(id).is_some();
        if let Some(bytes) = files::read(&path)?
            && let Ok(identity) = serde_json::from_slice::<Identity>(&bytes)
            && valid(&identity.install)
            && valid(&identity.setup)
        {
            return Ok((identity, false));
        }
        let identity = Identity { install: random_id()?, setup: random_id()? };
        files::write_atomic(&path, &serde_json::to_vec(&identity)?)?;
        Ok((identity, true))
    }

    pub fn local(&self) -> Local {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Switch {
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            noted: bool,
            #[serde(default, rename = "pendingOff")]
            pending_off: Option<PendingOff>,
        }
        match files::read(&self.path("switch.json")) {
            Ok(None) => Local::Kept { enabled: None, noted: false, pending_off: None },
            Ok(Some(bytes)) => serde_json::from_slice::<Switch>(&bytes).map_or(Local::Unreadable, |switch| {
                Local::Kept { enabled: switch.enabled, noted: switch.noted, pending_off: switch.pending_off }
            }),
            Err(_) => Local::Unreadable,
        }
    }

    pub fn set_local(&self, enabled: Option<bool>, noted: bool, pending_off: Option<PendingOff>) -> io::Result<()> {
        let mut switch = serde_json::Map::new();
        if let Some(enabled) = enabled {
            switch.insert("enabled".into(), enabled.into());
        }
        switch.insert("noted".into(), noted.into());
        if let Some(pending) = pending_off {
            switch.insert("pendingOff".into(), serde_json::to_value(pending)?);
        }
        files::write_atomic(&self.path("switch.json"), &serde_json::to_vec(&switch)?)
    }

    /// The failures waiting, without those over a week old.
    pub fn queue(&self, now: u64) -> Vec<Outgoing> {
        let text = files::text_of(&self.path("queue.jsonl")).unwrap_or_default();
        let mut queue: Vec<Outgoing> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        trim_queue(&mut queue, now);
        queue
    }

    pub(crate) fn keep_queue(&self, queue: &[Outgoing]) -> io::Result<()> {
        let path = self.path("queue.jsonl");
        if queue.is_empty() {
            return match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let mut bytes = Vec::new();
        for event in queue {
            serde_json::to_writer(&mut bytes, event)?;
            bytes.push(b'\n');
        }
        files::write_atomic(&path, &bytes)
    }

    /// Add what was sent to the log, keeping it to a week and its cap.
    pub fn log(&self, sent: &[Outgoing], now: u64) -> io::Result<()> {
        let path = self.log_path();
        files::create_private_dirs(&self.folder)?;
        let mut file = fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let mut bytes = Vec::new();
        for event in sent {
            serde_json::to_writer(&mut bytes, event)?;
            bytes.push(b'\n');
        }
        file.write_all(&bytes)?;
        if file.metadata()?.len() > LOG_BYTES {
            let mut kept = self.sent(now);
            let mut total: u64 = kept.iter().map(|event| event.size() as u64).sum();
            while total > LOG_BYTES / 2 && !kept.is_empty() {
                total -= kept.remove(0).size() as u64;
            }
            let mut bytes = Vec::new();
            for event in &kept {
                serde_json::to_writer(&mut bytes, event)?;
                bytes.push(b'\n');
            }
            files::write_atomic_unflushed(&path, &bytes)?;
        }
        Ok(())
    }

    /// What the log holds from the last week, oldest first.
    pub fn sent(&self, now: u64) -> Vec<Outgoing> {
        let text = files::text_of(&self.log_path()).unwrap_or_default();
        text.lines()
            .filter_map(|line| serde_json::from_str::<Outgoing>(line).ok())
            .filter(|event| now.saturating_sub(event.at) <= QUEUE_DAYS * DAY_MS)
            .collect()
    }

    /// When the last daily events went, and the samples taken since.
    pub fn daily(&self) -> Daily {
        files::read(&self.path("daily.json"))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn keep_daily(&self, daily: &Daily) -> io::Result<()> {
        files::write_atomic_unflushed(&self.path("daily.json"), &serde_json::to_vec(daily)?)
    }

    /// Whether the last run stopped cleanly; marks this one as running.
    pub fn began(&self, version: &str) -> io::Result<Option<String>> {
        let path = self.path("running");
        let previous = files::text_of(&path);
        files::write_atomic_unflushed(&path, version.as_bytes())?;
        Ok(previous)
    }

    pub fn ended(&self) {
        let _ = fs::remove_file(self.path("running"));
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

/// The daily summary's state between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Daily {
    pub last: u64,
    #[serde(default)]
    pub memory_mb: Vec<u64>,
    #[serde(default)]
    pub cpu_percent: Vec<f64>,
    #[serde(default)]
    pub pauses: [u64; 4],
    #[serde(default)]
    pub counts: std::collections::BTreeMap<String, u64>,
}

/// Over a week old goes, then the oldest until it's within its caps.
pub fn trim_queue(queue: &mut Vec<Outgoing>, now: u64) {
    queue.retain(|event| now.saturating_sub(event.at) <= QUEUE_DAYS * DAY_MS);
    let overflow = queue.len().saturating_sub(QUEUE_EVENTS);
    queue.drain(..overflow);
    let mut total: usize = queue.iter().map(Outgoing::size).sum();
    while total > QUEUE_BYTES && !queue.is_empty() {
        total -= queue.remove(0).size();
    }
}
