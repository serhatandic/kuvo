//! What the store keeps of an artifact, its versions and where they were made.
use super::*;

// The artifact clock returns a full timestamp for version and restore dates.
pub fn system_clock() -> Timestamp { Timestamp::now() }

/// Format a `Timestamp` identically to JS `Date.prototype.toISOString()` (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn stamp(ts: Timestamp) -> String {
    let ms = ts.as_millisecond();
    let dt = Timestamp::from_millisecond(ms).unwrap_or(ts).to_zoned(jiff::tz::TimeZone::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute(), dt.second(),
        ms.rem_euclid(1000) as u32
    )
}

pub(crate) fn parse_millis(iso: &str) -> Option<i64> { iso.parse::<Timestamp>().ok().map(Timestamp::as_millisecond) }
pub(crate) fn parse_seconds(iso: &str) -> Option<f64> { parse_millis(iso).map(|ms| ms as f64 / 1000.0) }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger { You, Wake, Group, Agent }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WhoKind { Agent, You, #[default] Outside }

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub kind: WhoKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VersionStatus { #[default] Added, Modified, Deleted }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineDelta { pub added: usize, pub removed: usize }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff { pub from: String }

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub n: u64,
    pub at: String,
    pub by: Who,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Trigger>,
    pub via: Vec<String>,
    pub status: VersionStatus,
    pub edits: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineDelta>,
    pub size: u64,
    pub hash: Option<String>,
    pub kept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<NoCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
}

impl Version {
    /// The hash of the copy it keeps.
    pub fn copy(&self) -> Option<&str> { self.hash.as_deref().filter(|_| self.kept) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Where {
    #[serde(default)]
    pub bots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinBy { Bot, You }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pinned {
    pub by: PinBy,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactHeader {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: Kind,
    #[serde(rename = "type")]
    pub mime: String,
    #[serde(rename = "where")]
    pub where_: Where,
    pub pinned: Option<Pinned>,
    pub gone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub living: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<bool>,
    pub updated: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    #[serde(flatten)]
    pub header: ArtifactHeader,
    pub versions: Vec<Version>,
}

impl Deref for Artifact {
    type Target = ArtifactHeader;
    fn deref(&self) -> &Self::Target { &self.header }
}
impl DerefMut for Artifact {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.header }
}

impl Artifact {
    pub fn header(&self) -> ArtifactHeader { self.header.clone() }
    pub fn from_header(header: ArtifactHeader, versions: Vec<Version>) -> Self {
        Self { header, versions }
    }
}

#[derive(Clone, Debug)]
pub struct Summary { pub header: ArtifactHeader, pub versions: usize, pub latest: Version }

#[derive(Clone, Debug, Default)]
pub struct MadeWhere {
    pub bot: Option<String>,
    pub project: Option<String>,
    pub session: Option<String>,
    pub group: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Made {
    pub by: Who,
    pub turn: Option<Turn>,
    pub group: Option<GroupRef>,
    pub trigger: Option<Trigger>,
    pub via: String,
    pub where_: MadeWhere,
    pub download: bool,
    pub patch: Option<String>,
    pub separate: bool,
    pub keep: bool,
    pub at: Option<Timestamp>,
}

impl Made {
    pub fn outside(via: impl Into<String>) -> Self {
        Self { via: via.into(), ..Default::default() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub session: Option<String>,
    pub bot: Option<String>,
    pub group: Option<String>,
    pub project: Option<String>,
    pub kind: Option<Kind>,
    pub pinned: Option<bool>,
    pub by: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StorageInfo {
    pub copies: u64,
    pub older: u64,
    pub budget: u64,
    pub free: u64,
    pub floor: u64,
    pub low: bool,
}

#[derive(Clone, Debug)]
pub struct ShownCitation { pub path: String, pub at_ms: i64 }

#[derive(Clone, Default)]
pub struct StoreOptions {
    pub bots: Option<PathBuf>,
    pub budget: Option<u64>,
    pub clock: Option<Clock>,
    pub disk: Option<DiskProbe>,
    pub shown: Vec<ShownCitation>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    UnsupportedFormat(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

impl From<kuvo_store::sqlite::Error> for StoreError {
    fn from(error: kuvo_store::sqlite::Error) -> Self {
        match error {
            kuvo_store::sqlite::Error::Format(error) => error.into(),
            other => Self::Io(io::Error::other(other)),
        }
    }
}

impl From<kuvo_store::format::Error> for StoreError {
    fn from(err: kuvo_store::format::Error) -> Self {
        match err {
            kuvo_store::format::Error::Unsupported { .. } => Self::UnsupportedFormat(err.to_string()),
            other => Self::Io(io::Error::other(other)),
        }
    }
}
