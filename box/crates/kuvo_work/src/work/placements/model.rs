//! What a placement is, as it's kept and as it's told.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a project got there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Clone,
    Copy,
}

/// Where a placement stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waking,
    Checking,
    Cloning,
    Copying,
    Updating,
    Ready,
    Waiting,
    Failed,
    Cancelled,
}

impl State {
    /// Still on its way: something runs for it.
    pub fn busy(self) -> bool {
        matches!(self, Self::Waking | Self::Checking | Self::Cloning | Self::Copying | Self::Updating)
    }
}

/// What a waiting placement waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    /// Nothing to clone from, and the computer it's copied from is away.
    #[serde(alias = "no_remote_and_mac_away")]
    ComputerAway,
    /// The remote needs a key there's none of, and the computer it's copied from is away.
    NoKey,
}

/// What failed for good (until it's tried again).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailCode {
    CloneFailed,
    CopyFailed,
    /// The computer it's on answered that it has no such project (any more).
    ProjectGone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub computer: String,
    pub reason: WaitReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: FailCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// The `.env`-style files the computer it came from keeps out of git, and what's been done about
/// them: never sent unless that computer's project says to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Env {
    pub found: Vec<String>,
    pub copied: bool,
    pub asked: bool,
}

/// What was last placed: the commit and the working files' digest, so later changes on either
/// side are told apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placed {
    pub head: Option<String>,
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, String>,
    /// Local baselines for shared configuration. Never put these digests
    /// in a pack request, a bring-back or the regular file deletion set.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env_files: std::collections::BTreeMap<String, String>,
    /// Files of the person's here that the last refresh left as they are, where the source has its
    /// own.
    #[serde(default, rename = "keptEnv", skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
    /// Where Kuvo left each branch it took the copy off: one that's elsewhere now has commits made
    /// here.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub branches: std::collections::BTreeMap<String, String>,
}

/// A project from another of your computers being put on this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub id: String,
    /// The computer it comes from (its key).
    pub from: String,
    /// Its folder there.
    pub source: String,
    /// The project's own ID there, once that computer said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub name: String,
    /// The address it's cloned from, as listed there (or given).
    #[serde(default)]
    pub remote: Option<String>,
    /// A folder reserved before its source identified itself as a legacy peer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
    /// Its folder here, once there's one.
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub how: Option<How>,
    pub state: State,
    #[serde(default)]
    pub progress: Option<Progress>,
    #[serde(default)]
    pub waiting: Option<Waiting>,
    /// Whether what's on the computer it comes from (unsaved or unpushed work) was looked at.
    #[serde(default)]
    pub from_checked: bool,
    /// Ready: whether it matches that computer as last seen.
    #[serde(default)]
    pub current: Option<bool>,
    #[serde(default)]
    pub behind_reason: Option<String>,
    #[serde(default)]
    pub env: Env,
    #[serde(default)]
    pub error: Option<Failure>,
    #[serde(default)]
    pub placed: Option<Placed>,
    /// Asked to send only the env files next.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub env_only: bool,
    /// The pack being pulled from the computer it comes from, pulled on from where it stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulling: Option<super::pack::Built>,
    /// The sessions here that work in it: what's sent to them waits while it isn't here yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
    /// What's being brought back to the computer it came from, as it was when it was packed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bringing: Option<super::bring_back::Bringing>,
    /// What was last brought back, as it was then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brought: Option<Placed>,
    /// The last bring-back, as the computer it came from told it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bring_back: Option<BringBack>,
}

impl Placement {
    /// The reserved directory of a first trip cannot run a queued turn
    /// until admission, including across a failed attempt or a restart.
    pub(super) fn reservation(&self) -> bool {
        self.directory.as_deref().is_some_and(|d| {
            let trip = self.id.replacen("plc_", "mov_", 1);
            std::path::Path::new(d).ends_with(std::path::Path::new("run/trips").join(trip).join("work"))
        })
    }
    pub fn holds(&self) -> bool {
        self.state.busy()
            || (self.placed.is_none()
                && self.state != State::Ready
                && (self.reservation() || !matches!(self.state, State::Failed | State::Cancelled)))
    }
}

/// What's kept: `<home>/box/placements.json`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    #[serde(default = "version")]
    pub format_version: u32,
    #[serde(default)]
    pub placements: Vec<Placement>,
}

fn version() -> u32 { 1 }

impl Default for Kept {
    fn default() -> Self { Self { format_version: version(), placements: Vec::new() } }
}

/// Where bringing a placement's changes back stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BringState {
    Fetching,
    Applying,
    Done,
    Failed,
}

/// Why bringing changes back failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BringCode {
    /// The computer it's on isn't answering.
    #[serde(alias = "sandbox_away")]
    ComputerAway,
    NotARepository,
    CopyFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BringFailure {
    pub code: BringCode,
    pub message: String,
}

/// What was done to a project on another computer, brought back to this one on a new branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BringBack {
    pub id: String,
    pub state: BringState,
    pub branch: Option<String>,
    pub commits: u64,
    pub files: u64,
    pub error: Option<BringFailure>,
}

/// What changed in a placement on the computer it was put on, since it was placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub commits: u64,
    pub files: u64,
}

impl Placement {
    /// As a client reads it: with what changed here since, and its words. `out`: files here that
    /// couldn't go back in their place, by the folder they're in.
    pub fn told(&self, changes: Option<Changes>, brought_current: bool, local: bool, out: &[(String, Vec<String>)], names: super::project_shown::Names<'_>) -> Value {
        let mut told = serde_json::to_value(self).unwrap_or_default();
        if let Some(fields) = told.as_object_mut() {
            fields.remove("placed");
            fields.remove("envOnly");
            fields.remove("pulling");
            fields.remove("sessions");
            fields.remove("bringing");
            fields.remove("brought");
            fields.remove("bringBack");
            fields.insert("changes".into(), serde_json::to_value(changes).unwrap_or_default());
            let mut shown = super::project_shown::shown(self, changes.as_ref(), brought_current, names);
            let mut choice = super::project_shown::env_shown(self, names);
            // Older clients always draw a checkbox for an env card, even
            // without an action. Give the destination the reason on its line.
            if local && choice.take().is_some() && let Some(line) = &mut shown {
                line.words.push_str(&format!(" Only {}, where this project comes from, can share its .env files.", names.from));
            }
            for (folder, files) in out {
                super::project_shown::out_of_place(&mut shown, &self.name, folder, files, names);
            }
            fields.insert("shown".into(), serde_json::to_value(shown).unwrap_or_default());
            if let Some(env) = fields.get_mut("env").and_then(Value::as_object_mut) {
                env.insert("shown".into(), serde_json::to_value(choice).unwrap_or_default());
            }
        }
        told
    }
}
