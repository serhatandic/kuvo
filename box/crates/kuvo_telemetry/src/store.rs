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
/// When the setup first ran each version, kept by the main computer for `setup_current`.
pub const VERSIONS: &str = "versions.json";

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

/// Where the main computer took an "off": the setup's ID and the change of its value. `at` is the
/// "off"'s own number there and `epoch` which main computer took it (none from one that doesn't say).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Taken {
    pub setup_id: String,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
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

    /// The UTC day (`YYYY-MM-DD`) this computer's `identity.json` was made, when it exists and
    /// its timestamp can be read.
    pub fn identity_created_day(&self) -> Option<String> {
        let meta = fs::metadata(self.path("identity.json")).ok()?;
        let at = match (meta.created().ok(), meta.modified().ok()) {
            (Some(created), Some(modified)) => created.min(modified),
            (Some(at), None) | (None, Some(at)) => at,
            (None, None) => return None,
        };
        let ms = u64::try_from(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()?;
        Some(utc_day_from_ms(ms))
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

    pub(crate) fn read_named<T: serde::de::DeserializeOwned>(&self, name: &str) -> Option<T> {
        files::read(&self.path(name))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    }

    pub(crate) fn write_named<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> io::Result<()> {
        files::write_atomic_unflushed(&self.path(name), &serde_json::to_vec(value)?)
    }

    pub(crate) fn remove_named(&self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.path(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// A restart continues at the saved offset. The first opt-in and each return from off
    /// start at the end of the keeper's journal, skipping steps written before sharing began.
    pub(crate) fn start_updates(&self) -> io::Result<()> {
        let offset = self.path("update-seen");
        if offset.try_exists()? {
            return Ok(());
        }
        let run = self.folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let end = match fs::metadata(run.join("update-steps.jsonl")) {
            Ok(file) => file.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        files::write_atomic_unflushed(&offset, end.to_string().as_bytes())
    }

    /// The failures waiting, without those over a week old or, kept by another version, not on
    /// this one's list.
    pub fn queue(&self, now: u64) -> Vec<Outgoing> {
        let text = files::text_of(&self.path("queue.jsonl")).unwrap_or_default();
        let mut queue: Vec<Outgoing> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Outgoing>(line).ok())
            .filter(|event| crate::catalog::check(&event.name, &event.properties).is_ok())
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

    /// A day with just its start time has no usage. Older installations
    /// sometimes have a queue before the first daily file is written.
    pub(crate) fn has_unmarked_usage(&self, daily: &Daily, had_switch: bool) -> bool {
        !daily.counts.is_empty() || !daily.memory_mb.is_empty() || !daily.cpu_percent.is_empty()
            || daily.pauses != [0; 4] || (daily.last != 0 || !had_switch)
                && ["queue.jsonl", "crashed", "running", "limits.json", "tasks.json", "routines.json"]
                    .iter().any(|name| self.path(name).try_exists().unwrap_or(true))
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

    /// Whether the last run stopped cleanly; marks this one as running, returning the previous
    /// run's version and last known uptime in whole seconds when it didn't stop cleanly.
    pub fn began(&self, version: &str, uptime_s: u64) -> io::Result<Option<(String, Option<u64>)>> {
        let path = self.path("running");
        let previous = files::read(&path).ok().flatten().and_then(|bytes| {
            if let Ok(run) = serde_json::from_slice::<Running>(&bytes) {
                return Some((run.version, Some(run.uptime_s)));
            }
            String::from_utf8(bytes).ok().map(|version| (version.trim().to_owned(), None))
        });
        let run = Running { version: version.to_owned(), uptime_s };
        files::write_atomic_unflushed(&path, &serde_json::to_vec(&run)?)?;
        Ok(previous)
    }

    /// Keeps the last known uptime of this run, at most once a value grows.
    pub fn heartbeat(&self, uptime_s: u64) {
        let path = self.path("running");
        let Ok(Some(bytes)) = files::read(&path) else { return };
        let Ok(mut run) = serde_json::from_slice::<Running>(&bytes) else { return };
        if uptime_s <= run.uptime_s {
            return;
        }
        run.uptime_s = uptime_s;
        if let Ok(bytes) = serde_json::to_vec(&run) {
            let _ = files::write_atomic_unflushed(&path, &bytes);
        }
    }

    pub fn ended(&self) {
        let _ = fs::remove_file(self.path("running"));
    }

    /// A panic's fixed context, kept until the next start can send it.
    pub fn crash_mark(&self) -> Option<CrashMark> {
        let bytes = files::read(&self.path("crashed")).ok().flatten()?;
        if bytes.is_empty() {
            return Some(CrashMark::default());
        }
        Some(serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// The marker's own time stays the same across restarts, including a restart after the
    /// event reached the queue but before the marker was removed.
    pub(crate) fn crash_time(&self) -> Option<u64> {
        let at = fs::metadata(self.path("crashed")).ok()?.modified().ok()?;
        u64::try_from(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()
    }

    pub fn keep_crash(&self, mark: &CrashMark) -> io::Result<()> {
        files::write_atomic_unflushed(&self.path("crashed"), &serde_json::to_vec(mark)?)
    }

    pub fn clear_crash(&self) {
        let _ = fs::remove_file(self.path("crashed"));
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Running {
    version: String,
    #[serde(default)]
    uptime_s: u64,
}

/// What a crash was doing and how long it had run, kept without any error text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashMark {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_s: Option<u64>,
}

/// The daily summary's state between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Daily {
    pub last: u64,
    // COMPAT(2027-03-11): older samples lack the setup switch revision.
    // The first confirmed switch supplies it for an older daily file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<(String, u64)>,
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

/// UTC calendar date (`YYYY-MM-DD`) for `ms` milliseconds since the Unix epoch.
pub fn utc_day_from_ms(ms: u64) -> String {
    let z = (ms / DAY_MS) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Today's UTC date (`YYYY-MM-DD`).
pub fn today_utc() -> String {
    utc_day_from_ms(crate::send::now_ms())
}

/// Parse a strict `YYYY-MM-DD` UTC date into whole days since 1970-01-01. Rejects timestamps,
/// non-dates and invalid calendar days (e.g. Feb 29 on a non-leap year).
pub fn parse_utc_day(day: &str) -> Option<i64> {
    let bytes = day.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i64 = day[0..4].parse().ok()?;
    let m: u32 = day[5..7].parse().ok()?;
    let d: u32 = day[8..10].parse().ok()?;
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let round = utc_day_from_ms(u64::try_from(days).ok()?.checked_mul(DAY_MS)?);
    (round == day).then_some(days)
}

/// Whole weeks elapsed from a `YYYY-MM-DD` UTC date to `now_ms`. Returns `None` when the date is
/// invalid or lies after `now_ms`'s UTC day.
pub fn whole_weeks_since(created_day: &str, now_ms: u64) -> Option<u64> {
    let start = parse_utc_day(created_day)?;
    let today = (now_ms / DAY_MS) as i64;
    let days = u64::try_from(today.checked_sub(start)?).ok()?;
    Some(days / 7)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_day_and_whole_weeks_handle_calendar_boundaries_and_reject_bad_dates() {
        assert_eq!(utc_day_from_ms(0), "1970-01-01");
        assert_eq!(parse_utc_day("1970-01-01"), Some(0));
        assert_eq!(parse_utc_day("2024-02-29"), Some(19_782));
        assert_eq!(utc_day_from_ms(19_782 * DAY_MS), "2024-02-29");
        assert_eq!(parse_utc_day("2026-02-29"), None);
        assert_eq!(parse_utc_day("2026-12-07T00:00:00Z"), None);
        assert_eq!(parse_utc_day("2026-13-01"), None);

        let start = parse_utc_day("2026-11-09").unwrap() as u64 * DAY_MS;
        assert_eq!(whole_weeks_since("2026-11-09", start), Some(0));
        assert_eq!(whole_weeks_since("2026-11-09", start + 6 * DAY_MS), Some(0));
        assert_eq!(whole_weeks_since("2026-11-09", start + 7 * DAY_MS), Some(1));
        assert_eq!(whole_weeks_since("2026-11-09", start + 28 * DAY_MS), Some(4));
        assert_eq!(whole_weeks_since("2026-11-09", start - DAY_MS), None);
    }
}
