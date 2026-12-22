//! What the rail's areas list, as a box says it (PROTOCOL.md): its bots with what each is doing now
//! (`kuvo/bots`) and group chats (`kuvo/groups`), the Work Queue's counts
//! (`kuvo/work-queue` with `counts=1`), your computers (`kuvo/computers`), the plan limits of every
//! account across them with each one's rings and levels (`kuvo/agents/api/kuvo/limits`'s `rows`),
//! and how many things wait on you in each area (`kuvo/waiting`). The box counts, levels and picks
//! the rings; this reads them.

use serde::Deserialize;

use crate::bot_words;
use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::paths::segment;
use crate::transport::Request;
use crate::follow::{Follow, Followed, follow_lines, follow_lines_filter_map};

/// A member of this setup, as a merged list identifies it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SetupComputer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameSaveStatus {
    Pending,
    Committed,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct NameSaveProof {
    d: String,
    s: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct ComputerNameSave {
    pub setup: String,
    pub epoch: u64,
    pub operation: String,
    pub proof: NameSaveProof,
    pub status: NameSaveStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// How removing a computer stands, as the box answered it (`removal`, PROTOCOL.md "Computers"):
/// its state (`unlinked`, `wipe-pending`, `wiped`, `saving`…), its words where it gave any, and
/// the reinstall offer where this computer's last setup was wiped.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ComputerRemoval {
    #[serde(default)]
    pub removal: Option<RemovalState>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub offer: Option<crate::setup::SetupOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RemovalState {
    #[serde(default)]
    pub state: String,
    #[serde(default, rename = "accessRemoved")]
    pub access_removed: bool,
}

impl ComputerRemoval {
    pub fn state(&self) -> Option<&str> {
        self.removal.as_ref().map(|removal| removal.state.as_str())
    }
}

/// Removing Kuvo from a computer, as its own box describes it (`GET kuvo/removal`, #5111): the
/// sheet's words, its two choices (never one picked for you), the uncommitted work that All Data
/// would delete, and what's said once each is done. `state`: a removal is under way there;
/// `problem`: one stopped, in the box's words; `why`: it can't be removed from there at all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalSheet {
    pub computer: String,
    pub title: String,
    pub line: String,
    #[serde(default)]
    pub main_moves: Option<String>,
    #[serde(default)]
    pub choices: Vec<RemovalChoice>,
    #[serde(default)]
    pub uncommitted: Vec<UncommittedTree>,
    #[serde(default)]
    pub discard: Option<String>,
    pub button: String,
    pub done: RemovalDone,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RemovalChoice {
    /// `keep` or `all`.
    pub id: String,
    pub title: String,
    pub line: String,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct UncommittedTree {
    pub project: String,
    pub worktree: String,
    pub files: u64,
    pub path: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RemovalDone {
    pub keep: RemovalWords,
    pub all: RemovalWords,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RemovalWords {
    pub title: String,
    pub line: String,
}

impl RemovalSheet {
    pub fn choice(&self, id: &str) -> Option<&RemovalChoice> {
        self.choices.iter().find(|choice| choice.id == id)
    }

    /// What's said once `choice` is done.
    pub fn done(&self, choice: &str) -> &RemovalWords {
        self.done.for_choice(choice)
    }
}

impl RemovalDone {
    pub fn for_choice(&self, choice: &str) -> &RemovalWords {
        if choice == "all" { &self.all } else { &self.keep }
    }
}

/// A removal started (`POST kuvo/removal`): its words while it goes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RemovalStarted {
    pub state: String,
    pub title: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerRename {
    /// The box said only the name it saved (the route's plain answer).
    Named { name: String },
    Shared { name: Option<String>, save: ComputerNameSave },
}

// MARK: Bots

/// A bot's look, as the box sends it: a colour, a shape and a face, by name. One a newer box names
/// that a client doesn't know is drawn as the client's own fallback (graphite, round), as the Mac's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Look {
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub shape: String,
    #[serde(default)]
    pub face: String,
}

/// What a bot is doing now, as facts (`bots.now`): how many of its sessions are at work, how many
/// wait on you, and, with neither, when the newest of them last changed (ms); how many of those at
/// work are thinking and how many are blocked (stopped on an error or a limit you haven't seen);
/// and the one state the box says it's in, since when (`bots.state`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct BotNow {
    #[serde(default)]
    pub waking: bool,
    #[serde(default)]
    pub working: usize,
    #[serde(default)]
    pub asking: usize,
    #[serde(default)]
    pub finished: Option<f64>,
    #[serde(default)]
    pub thinking: usize,
    #[serde(default)]
    pub blocked: usize,
    /// What blocked the newest blocked one: `error` or `limit` (a word a newer box may add to).
    #[serde(default, rename = "blockedBy")]
    pub blocked_by: Option<String>,
    #[serde(default)]
    pub state: BotState,
    /// Since when (ms), as the box saw it change.
    #[serde(default)]
    pub since: Option<f64>,
    /// Done, after work that took a while, where its box says so.
    #[serde(default, rename = "longWork")]
    pub long_work: bool,
}

/// The one state a box says a bot is in (`bots.now.state`): which it is, by its precedence, is the
/// box's, so every client draws the same bot the same way. (Offline isn't one: a box can't say it
/// can't be reached, so a client draws that itself.) One a newer box names is drawn idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotState {
    #[default]
    Idle,
    Working,
    Thinking,
    NeedsYou,
    Blocked,
    Done,
    Asleep,
}

impl BotState {
    /// The box's word for it.
    pub fn name(self) -> &'static str {
        match self {
            BotState::Idle => "idle",
            BotState::Working => "working",
            BotState::Thinking => "thinking",
            BotState::NeedsYou => "needsYou",
            BotState::Blocked => "blocked",
            BotState::Done => "done",
            BotState::Asleep => "asleep",
        }
    }
}

impl BotNow {
    /// As a row is worded from it.
    pub fn doing(&self) -> bot_words::Doing<'_> {
        bot_words::Doing {
            state: self.state.name(),
            working: self.working as u64,
            asking: self.asking as u64,
            waking: self.waking,
            blocked_by: self.blocked_by.as_deref(),
            finished: self.finished,
        }
    }
}

impl Bot {
    /// The facts its row is worded from.
    pub fn row(&self) -> bot_words::Row<'_> {
        bot_words::Row {
            doing: Some(self.now.doing()),
            paused: self.paused,
            unfinished: self.unfinished,
            wake: self.wakes_short.as_deref().zip(self.wakes_words.as_deref()),
            there: None,
        }
    }
}

impl<'de> Deserialize<'de> for BotState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(deserializer)?.as_deref() {
            Some("working") => BotState::Working,
            Some("thinking") => BotState::Thinking,
            Some("needsYou") => BotState::NeedsYou,
            Some("blocked") => BotState::Blocked,
            Some("done") => BotState::Done,
            Some("asleep") => BotState::Asleep,
            _ => BotState::Idle,
        })
    }
}

/// One bot, as `kuvo/bots` lists it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Bot {
    pub id: String,
    pub session: String,
    pub name: String,
    pub look: Look,
    /// What it does, in a few words.
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub wakes: Option<f64>,
    /// Its next wake as the box words it: "in 3h" (`due now` once due), and "3h" for a badge.
    #[serde(default, rename = "wakesWords")]
    pub wakes_words: Option<String>,
    #[serde(default, rename = "wakesShort")]
    pub wakes_short: Option<String>,
    /// Its conversation's wake chip, as the box words it ("Waking up…", "Wakes in 3h"), and the
    /// same without its waking, for when that isn't fresh.
    #[serde(default, rename = "wakeChip")]
    pub wake_chip: Option<String>,
    #[serde(default, rename = "wakeScheduled")]
    pub wake_scheduled: Option<String>,
    #[serde(default)]
    pub watching: usize,
    #[serde(default)]
    pub machine: Option<String>,
    /// What it's doing now.
    #[serde(default)]
    pub now: BotNow,
    /// Plain subtitle when the bot's last reply takes priority over activity.
    #[serde(default, rename = "lastReply", deserialize_with = "lenient")]
    pub last_reply: Option<String>,
    /// That in its box's words, and the mark beside its name. None: nothing to say or mark, or a
    /// box from before it worded them.
    #[serde(default, deserialize_with = "lenient")]
    pub line: Option<bot_words::Line>,
    #[serde(default, deserialize_with = "lenient")]
    pub mark: Option<bot_words::Mark>,
    /// Its model and effort in its box's words ("Opus 5.5 · High"). None: not known there yet, or
    /// a box from before it worded them.
    #[serde(default, rename = "modelWords")]
    pub model_words: Option<String>,
    /// All of its job (`job` is its line).
    #[serde(default, rename = "jobDetails")]
    pub job_details: String,
    /// Its personality, by id; none: the model's own way.
    #[serde(default)]
    pub personality: Option<String>,
    /// The model it runs on, where the box says one.
    #[serde(default, deserialize_with = "lenient")]
    pub model: Option<crate::typed::ModelRef>,
    /// The project it works in, as the box names it; none: a folder of its own.
    #[serde(default)]
    pub project: Option<String>,
    /// Its conversation is with the coding agents.
    #[serde(default)]
    pub agents: bool,
    /// What deleting it takes with it, in its box's words (`bots.deletes`).
    #[serde(default, deserialize_with = "readable")]
    pub deletes: Vec<DeleteLine>,
    /// Its making never finished (no description in its folder): there only to be deleted.
    #[serde(default)]
    pub unfinished: bool,
}

/// One thing deleting a bot does, in the words of the box that says it: by what it is (a word a
/// newer box may add to), and whether it stays rather than goes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeleteLine {
    #[serde(default)]
    pub what: String,
    pub words: String,
    #[serde(default)]
    pub kept: bool,
}

/// One group chat, as `kuvo/groups` lists it.
pub use crate::groups::Group;

// MARK: Computers

/// A service named by the box.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct NamedService {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ComputerNotice {
    pub title: String,
    pub detail: String,
}

/// One of your computers, as a box knows it (`kuvo/computers`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Computer {
    #[serde(default, rename = "reachTitles")]
    pub reach_titles: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub notice: Option<ComputerNotice>,
    /// The same standing in words about its settings, for where they would show.
    #[serde(default, rename = "settingsNotice")]
    pub settings_notice: Option<ComputerNotice>,
    #[serde(default, rename = "workingTitle")]
    pub working_title: Option<String>,
    /// Its box's public key (`""` for the box itself while it has none).
    #[serde(default)]
    pub key: String,
    pub name: String,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// `mac` or `machine` (0.7's split, for older boxes only: draw `system_type`).
    #[serde(default)]
    pub kind: String,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// `mac`, `linux`, `windows` or `unknown`: its icon. None from a box before it said.
    #[serde(default, rename = "systemType")]
    pub system_type: Option<String>,
    /// When it was last heard from (Unix ms), where it's away.
    #[serde(default, rename = "lastSeen", deserialize_with = "millis")]
    pub last_seen: Option<i64>,
    /// The same as the box words it: "5m ago".
    #[serde(default, rename = "lastSeenWords")]
    pub last_seen_words: Option<String>,
    /// A rented sandbox: its plan, state and renewal. None on your own computers.
    #[serde(default, deserialize_with = "readable_one")]
    pub sandbox: Option<crate::plans::Rental>,
    /// The box that answered.
    #[serde(default)]
    pub here: bool,
    /// A machine's name on its Mac.
    #[serde(default)]
    pub id: Option<String>,
    /// `connected`, `connecting`, or `away`.
    #[serde(default)]
    pub reach: String,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The desktop app's version on a Mac, or Kuvo's on older machines.
    #[serde(default)]
    pub version: Option<String>,
    /// The installed version of Kuvo.
    #[serde(default)]
    pub kuvo: Option<String>,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    /// How many of its sessions are at work, when the box supplied a count.
    #[serde(default)]
    pub working: Option<usize>,
    /// Which of its sessions are at work, newest first (the first few), as it said them.
    #[serde(default, rename = "atWork", deserialize_with = "readable")]
    pub at_work: Vec<AtWork>,
    /// The services whose plan limits it reads.
    #[serde(default)]
    pub limits: Vec<String>,
    #[serde(default, rename = "limitServices")]
    pub limit_services: Vec<NamedService>,
    /// What its box has (its `kuvo/info` `features`), whole, for the update gate; none where it
    /// didn't say.
    #[serde(default)]
    pub features: Option<Vec<String>>,
    #[serde(default)]
    pub compatibility: crate::info::Compatibility,
    /// What can be done with it from this box now, in the box's order and words.
    #[serde(default, deserialize_with = "readable")]
    pub actions: Vec<ComputerAction>,
    /// Where its box is on the relay, and which relay (`computers.reach`): one of your own
    /// computers a paired device reaches directly.
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub relay: Option<String>,
    /// Possible SSH destinations, checked with this device's own SSH setup.
    #[serde(default)]
    pub ssh: Vec<String>,
    #[serde(default, rename = "sshDistro")]
    pub ssh_distro: Option<String>,
    /// Bringing its Kuvo up to this box's (`computers.update`), where the box that set it up over
    /// SSH says: how that stands, in its words. None: it's up to date, or no box here updates it.
    #[serde(default, deserialize_with = "readable_one")]
    pub update: Option<ComputerUpdate>,
    #[serde(default, rename = "fleetUpdate", deserialize_with = "readable_one")]
    pub fleet_update: Option<FleetUpdate>,
    /// This Mac's own row: the newer Kuvo version this Mac runs than the desktop app that last
    /// opened with it, which checks for its own update then (once for each version).
    #[serde(default, rename = "appCheck")]
    pub app_check: Option<String>,
    /// A machine still joining (in `Computers::joining`): where it stands, the box's word; its
    /// `title` (short) and `detail` (the line) say it.
    #[serde(default, deserialize_with = "readable_one")]
    pub joining: Option<Joining>,
    /// How it stands, at its row's right, in the box's words.
    /// COMPAT(2027-03-11): none from an older box; its removal is filed with the app's other old-box fallbacks.
    #[serde(default, deserialize_with = "readable_one")]
    pub status: Option<RowStatus>,
    /// The one line under its name on its page; from the same box as `status`.
    #[serde(default)]
    pub line: Option<String>,
    /// What's said of it where its Kuvo is older than the app (`compatibility`).
    #[serde(default, rename = "compatibilityNotice", deserialize_with = "readable_one")]
    pub compatibility_notice: Option<ComputerNotice>,
    /// It can be made the main computer now.
    #[serde(default, rename = "makeMain", deserialize_with = "readable_one")]
    pub make_main: Option<MakeMain>,
}

/// How a computer stands at its row's right. `tone`: `quiet` (no words), `busy` (a spinner), `away`
/// or `plain`; one a newer box adds is drawn as `plain`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RowStatus {
    pub tone: String,
    #[serde(default)]
    pub words: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct MakeMain {
    pub label: String,
}

/// Where a machine still joining stands, as the box says it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Joining {
    #[serde(default)]
    pub state: JoiningState,
}

/// `starting` (its first try a moment ago), `waiting` (Try Again offered) or `trying` (under way);
/// a word a newer box adds reads as waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoiningState {
    Starting,
    Trying,
    #[default]
    #[serde(other)]
    Waiting,
}

impl Computer {
    /// Try Again is offered: it's waiting for its next try.
    pub fn joining_waits(&self) -> bool {
        self.joining.as_ref().is_some_and(|joining| joining.state == JoiningState::Waiting)
    }
}

/// How bringing a computer's Kuvo up to date stands, as the box that does it says (every word the
/// box's, drawn as it is).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ComputerUpdate {
    /// `waiting` (it updates by itself once nothing's at work there), `updating` (under way now)
    /// or `failed` (it couldn't, and tries again later).
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// It has waited a long while (over a day) for nothing to be at work there.
    #[serde(default)]
    pub long: bool,
    pub action: Option<ComputerAction>,
}

impl ComputerUpdate {
    pub fn is_updating(&self) -> bool {
        self.state == "updating"
    }
}

/** What can be done with a computer from the box that lists it, in the box's words. */
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ComputerAction {
    /// `rename`, `connect`, `remove`, `setup`, `uninstall`, `update` (brings
    /// its Kuvo up to this box's now: `POST kuvo/computers/<key>/update`) or, on the box's own
    /// row, `update-here` (it takes the release waiting for it now: `POST kuvo/update {now}`).
    pub id: String,
    pub label: String,
    /// Where it asks first, the box's question.
    #[serde(default)]
    pub confirm: Option<crate::accounts::Confirm>,
    /// It can't be done now: why, to show beside it.
    #[serde(default)]
    pub why: Option<String>,
    /// What its row in Manage is about, and a line saying what it does, in the box's words.
    /// COMPAT(2027-03-11): none from an older box; the app words its row then.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub line: Option<String>,
    /// The address the Box offers for an SSH setup action.
    pub address: Option<String>,
    /// On `remove`, the removals the box allows: none drawn where it doesn't say.
    #[serde(default)]
    pub removal: Option<Removals>,
}

/// The removals the box allows for one of your computers (`removal` on its `remove` action), all
/// its decision: `unlink`, `wipe`, whether it's the last computer of its setup (only wiped), and
/// where it's the main computer, the box's words for who takes its role first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Removals {
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub last: bool,
    #[serde(default, rename = "handOver")]
    pub hand_over: Option<String>,
    /// Where it's away: the words of the sheet that unlinks it now (never a wipe for later).
    #[serde(default)]
    pub away: Option<AwayRemoval>,
}

/// Removing a computer that's away, in its lister's words: unlinked now, its files left alone
/// until it's back and Kuvo is removed from it here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AwayRemoval {
    pub title: String,
    pub line: String,
    pub note: String,
    pub button: String,
}

impl Removals {
    pub fn unlinks(&self) -> bool {
        self.choices.iter().any(|choice| choice == "unlink")
    }

    pub fn wipes(&self) -> bool {
        self.choices.iter().any(|choice| choice == "wipe")
    }
}

/// Adding computers, as a box says it (`computers.add`, PROTOCOL.md "Computers", Adding one):
/// whether it adds them (`why`, in its words, where it doesn't), the hosts to suggest, and its
/// tries, those under way first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Adding {
    #[serde(default)]
    pub can: bool,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default, deserialize_with = "readable")]
    pub tries: Vec<AddTry>,
}

/// A try at adding a computer over SSH, setting one up again or uninstalling Kuvo Code from one,
/// as its box runs it: every word is the box's.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddTry {
    pub id: String,
    /// `add`, `setup`, `uninstall` or `update`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub name: String,
    /// `working`, `asking`, `stopping`, `failed` or `done`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub steps: Vec<AddStep>,
    #[serde(default)]
    pub credentials: Vec<String>,
    #[serde(default)]
    pub question: Option<AddQuestion>,
    #[serde(default)]
    pub failure: Option<AddFailure>,
    #[serde(default, rename = "retryKey")]
    pub retry_key: Option<String>,
    /// The computer it came to.
    #[serde(default)]
    pub computer: Option<AddedComputer>,
    /// It was one of your computers already, at another address.
    #[serde(default)]
    pub known: bool,
}

impl AddTry {
    /// Still going: working, asking you, or stopping.
    pub fn under_way(&self) -> bool {
        !matches!(self.state.as_str(), "failed" | "done")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddStep {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// `waiting`, `now`, `done` or `failed`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub detail: Option<String>,
    /// How far a copy has got, in bytes.
    #[serde(default)]
    pub sent: Option<u64>,
    #[serde(default)]
    pub total: Option<u64>,
}

/// What a try asks before it goes on: facts to look at (a host key's fingerprint), and its answers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddQuestion {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub message: String,
    /// This ask's number, which an answer names so one meant for an earlier ask isn't taken for it.
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub facts: Vec<AddFact>,
    #[serde(default)]
    pub answers: Vec<AddAnswer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddFact {
    pub label: String,
    #[serde(default)]
    pub value: String,
    /// Drawn in the code font (a fingerprint).
    #[serde(default)]
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddAnswer {
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// `primary`, `plain` or `danger`.
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddFailure {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub message: String,
    /// Trying again could go otherwise.
    #[serde(default)]
    pub again: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AddedComputer {
    pub key: String,
    #[serde(default)]
    pub name: String,
}

/// A setup code the main computer made for a server with no app (`POST kuvo/computers/add/code`):
/// the code, and when it ends (ms). It is short-lived and works once.
#[derive(Clone, PartialEq, Deserialize)]
pub struct SetupCode {
    pub code: String,
    pub ticket: Option<String>,
    pub problem: Option<String>,
    #[serde(default)]
    pub expires: f64,
}

#[derive(Clone, Default, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum SetupPairing {
    #[default]
    Waiting,
    Request { request: String, name: String, system: String, source: String, number: String },
    Approved { name: String, key: String },
    Denied,
}

#[derive(Deserialize)]
struct Tried {
    #[serde(rename = "try")]
    tried: AddTry,
}

/// A session at work on a computer: its id there, its title, and as the box says them, its
/// project, the bot it's for, the agent, since when (ms), and whether it waits for its computer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct AtWork {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub bot: Option<String>,
    #[serde(default, rename = "botId")]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default, deserialize_with = "millis")]
    pub since: Option<i64>,
    /// How long, as the box words it for a row: "3h", "now".
    #[serde(default, rename = "sinceShort")]
    pub since_short: Option<String>,
    #[serde(default)]
    pub waiting: bool,
}

/// A moment in Unix ms, whole or not; none where it isn't a number.
fn millis<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<i64>, D::Error> {
    let value: Option<serde_json::Value> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.as_f64()).filter(|ms| ms.is_finite()).map(|ms| ms as i64))
}

impl Computer {
    /// The update control offered by the box that supplied this row.
    pub fn update_action(&self) -> Option<&ComputerAction> {
        self.update.as_ref()?.action.as_ref()
    }

    /// Display words for this app’s local reach state, supplied by kuvo/computers.
    pub fn reach_title(&self, state: &str) -> String {
        self.reach_titles.get(state).cloned().unwrap_or_default()
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Older machines reported Kuvo in `version`. On a Mac that field names the desktop app.
    pub fn kuvo_version(&self) -> Option<&str> {
        self.kuvo.as_deref().or_else(|| if self.kind == "machine" { self.version.as_deref() } else { None })
    }

    pub fn is_mac(&self) -> bool {
        self.kind == "mac"
    }

    /// Short OS label for this computer, derived from what its box reported in `system`.
    /// A headless computer added over SSH (`kind == "machine"`) may run macOS or Linux, so
    /// `system` takes precedence and an unknown machine reports `""` rather than assuming Linux.
    pub fn os_label(&self) -> &'static str {
        if let Some(system) = self.system.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let lower = system.to_ascii_lowercase();
            if lower.starts_with("macos") || lower.starts_with("mac os") || lower == "mac" || lower.starts_with("darwin") {
                return "macOS";
            }
            if lower.starts_with("windows") {
                return "Windows";
            }
            return "Linux";
        }
        if self.is_mac() { "macOS" } else { "" }
    }

    /// Compatibility as the listing box reports it.
    pub fn is_older(&self) -> bool {
        self.compatibility.is_held()
    }

    pub fn is_behind(&self) -> bool {
        self.compatibility.is_older()
    }

    /// What the box offers to do with it, by id (`rename`, `connect`, `remove`).
    pub fn action(&self, id: &str) -> Option<&ComputerAction> {
        self.actions.iter().find(|action| action.id == id)
    }
}

/// Progress toward the accepted release on one computer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetUpdate {
    pub target_sha256: Option<String>,
    pub current_sha256: Option<String>,
    pub requires_update: Option<bool>,
    pub current: Option<String>,
    pub target: String,
    pub state: String,
    pub stage: Option<String>,
    pub running_turns: Option<u64>,
    pub reason: Option<String>,
    pub rolled_back_to: Option<String>,
    pub next_retry_at: Option<u64>,
    pub failed_at: Option<u64>,
    pub last_failure_at: Option<u64>,
    /// Try Again is offered on its row (`POST kuvo/update/retry` with its key, asked of the box
    /// that lists your computers).
    pub can_retry: bool,
    pub fixable: Option<bool>,
    pub line: FleetLine,
}

/// What a computer's row in the setup's update shows, all the box's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FleetLine {
    pub words: String,
    /// `done`, `working`, `warning` (it can't update for a reason you can fix), `blocked` (it can't
    /// until the next release) or `off`.
    pub tone: String,
    /// Where it's `warning`, the few words a narrow place shows.
    #[serde(default)]
    pub short: Option<String>,
    pub brief: String,
    /// How far along its way it is, as the box says: `getting-ready`, `ready`, `switching`,
    /// `done` or `off`. Absent when it can’t update.
    #[serde(default)]
    pub phase: Option<String>,
    /// Getting ready, how far, in thousandths, where the box knows.
    #[serde(default, deserialize_with = "thousandths")]
    pub fill: Option<u16>,
}

/// A share from 0 to 1, kept in thousandths (so the line stays `Eq`); none where it isn't one.
fn thousandths<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<u16>, D::Error> {
    let value: Option<serde_json::Value> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.as_f64()).filter(|share| share.is_finite()).map(|share| (share.clamp(0., 1.) * 1000.).round() as u16))
}

/// Progress across the setup, included in every Computers snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FleetUpdateSummary {
    #[serde(rename = "targetSha256")]
    pub target_sha256: Option<String>,
    pub target: String,
    pub stage: String,
    pub done: usize,
    pub updating: usize,
    pub behind: usize,
    pub failed: usize,
    pub dismissed: bool,
    pub failures: Vec<String>,
    pub shown: Option<bool>,
    pub title: Option<String>,
    pub detail: Option<String>,
    /// The quiet line a list of the computers draws under `title` (where it's a warning, how the
    /// rest stand).
    #[serde(default)]
    pub note: Option<String>,
    pub warning: Option<bool>,
    /// Which computers are offline while the rest are up to date, and how long the setup has waited.
    #[serde(default, deserialize_with = "lenient")]
    pub waiting: Option<FleetWaiting>,
    /// Where the setup's update is, as the box says: `getting-ready`, `ready`, `switching`,
    /// `waiting` (the rest up to date, some off) or `done`. Absent when none can update.
    #[serde(default)]
    pub phase: Option<String>,
}

/// The setup's update waiting on computers that are off, as the box says it (ms).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FleetWaiting {
    #[serde(default)]
    pub computers: Vec<String>,
    pub since: i64,
    /// From this moment it shows as waiting, still, not at work.
    pub still: i64,
}

/// Your computers, the answering box first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(remote = "Self")]
pub struct Computers {
    #[serde(default, deserialize_with = "readable")]
    pub computers: Vec<Computer>,
    #[serde(default, rename = "fleetUpdate", deserialize_with = "readable_one")]
    pub fleet_update: Option<FleetUpdateSummary>,
    /// Machines the box is bringing in that aren't among `computers` yet.
    #[serde(default, deserialize_with = "readable")]
    pub joining: Vec<Computer>,
    /// The main computer's key.
    #[serde(default, rename = "mainComputer")]
    pub main_computer: Option<String>,
    /// The setup's one update state, said once for all your computers.
    #[serde(default, rename = "setupUpdate", deserialize_with = "readable_one")]
    pub setup_update: Option<SetupUpdate>,
    /// Whether a quiet sandbox offer applies (no sandbox, and work waits on an away computer).
    #[serde(default, rename = "offerSandbox")]
    pub offer_sandbox: bool,
}

impl<'de> Deserialize<'de> for Computers {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let mut said = Self::deserialize(deserializer)?;
        said.only_known_updates();
        Ok(said)
    }
}

impl Computers {
    /// COMPAT(2027-03-11): a box that doesn't name the computers updating (`setupUpdate.updating`)
    /// calls every one behind the release getting ready. Only one switching, or getting it this
    /// far, is known to be: the others are read as behind, and the setup as updating only with one.
    fn only_known_updates(&mut self) {
        let Some(update) = self.setup_update.as_mut().filter(|update| update.updating.is_none()) else { return };
        let mut under_way = false;
        for computer in &mut self.computers {
            let Some(row) = computer.fleet_update.as_mut() else { continue };
            if row.state == "getting-ready" && row.line.fill.is_none() {
                let words = row.current.as_deref().map_or("On an older version", crate::update_menu::short).to_owned();
                row.state = "behind".into();
                row.line = FleetLine { words: words.clone(), tone: "off".into(), short: None, brief: words, phase: None, fill: None };
                update.behind_reasons.remove(&computer.key);
            } else {
                under_way |= matches!(row.state.as_str(), "getting-ready" | "updating");
            }
        }
        if update.state == "updating" && !under_way {
            update.state = "unknown".into();
            (update.title, update.words, update.reason) = (None, None, None);
        }
    }
}

/// The setup's one update (`setupUpdate`): its state, the version, and the computers away or
/// behind, by name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct SetupUpdate {
    /// `up-to-date`, `ready`, `updating`, `needs-attention` or `unknown`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub away: Vec<NamedComputer>,
    #[serde(default)]
    pub behind: Vec<NamedComputer>,
    /// The box's words for where the whole update stands, for the header line; none from a box that
    /// doesn't say (older clients derive their own).
    #[serde(default)]
    pub reason: Option<String>,
    /// The box's words for why each computer, by its key, is behind.
    #[serde(default, rename = "behindReasons")]
    pub behind_reasons: std::collections::HashMap<String, String>,
    /// The computers downloading, preparing or switching now, as each says of itself; none from a
    /// box that doesn't say.
    #[serde(default)]
    pub updating: Option<Vec<NamedComputer>>,
    /// Where it stands, said once, and what's said under it; no title where there's nothing to say,
    /// or from a box that doesn't say.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub words: Option<String>,
}

/// An installed app as its computer's box updates it (`kuvo/box/app`, `update`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AppUpdate {
    /// The version that opens.
    pub installed: String,
    /// That version, where the app that's open is an older one.
    #[serde(default)]
    pub waiting: Option<AppWaiting>,
    /// Why the app isn't as new as it could be, in the box's words.
    #[serde(default)]
    pub said: Option<String>,
    /// The version that didn't open, so the app went back from it.
    #[serde(default)]
    pub back: Option<AppWentBack>,
    /// When its computer last looked for a release (ms).
    #[serde(default)]
    pub checked: Option<f64>,
    /// It looks for one, or makes one ready.
    #[serde(default)]
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AppWentBack {
    pub version: String,
    /// One sentence of it, in the box's words.
    pub words: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AppWaiting {
    pub version: String,
    /// Since when (ms).
    #[serde(default)]
    pub since: f64,
}

#[derive(Deserialize)]
struct AppStands {
    #[serde(default)]
    update: Option<AppUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct NamedComputer {
    pub key: String,
    #[serde(default)]
    pub name: String,
}

// MARK: Plan limits

/// How close a share is to its limit, as the box says it. A word a newer box names that this
/// doesn't know (or none) is `Unknown`, drawn quiet: the window stays, uncoloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Calm,
    Near,
    Over,
    #[default]
    #[serde(other)]
    Unknown,
}

/// One of an account's two rings, as the box picks it (`limits.rings`): the window it shows, its
/// share and when it starts over, and its level.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Ring {
    /// The window's `id`.
    pub window: String,
    pub used: f32,
    #[serde(default, rename = "resetsAt")]
    pub resets_at: Option<f64>,
    #[serde(default)]
    pub level: Level,
    /// How its reading stands, in the box's word (`state`: `fresh`, `stale`, `expired`), and until
    /// when a `fresh` one is current (`freshUntil`); none from a box before it said them.
    #[serde(default, deserialize_with = "readable_one")]
    pub state: Option<String>,
    #[serde(default, rename = "freshUntil", deserialize_with = "readable_one")]
    pub fresh_until: Option<f64>,
}

impl Ring {
    /// Whether its reading is current at `now`, as the box says: one it calls `fresh` until its
    /// `freshUntil` passes, with or without word from the box since; any other word is old. None
    /// where the box says nothing of it.
    pub fn current_at(&self, now: f64) -> Option<bool> {
        let state = self.state.as_deref()?;
        Some(state == "fresh" && self.fresh_until.is_none_or(|until| now < until))
    }
}

/// An account's rings: the short window (a 5-hour session) outside, the long one (the week) inside;
/// one where its plan has one window, none where it has none.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Rings {
    #[serde(default, deserialize_with = "lenient")]
    pub short: Option<Ring>,
    #[serde(default, deserialize_with = "lenient")]
    pub long: Option<Ring>,
}

/// One window of a plan's limits.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LimitWindow {
    pub id: String,
    /// How much of it is gone, 0 to 1.
    pub used: f32,
    #[serde(default, rename = "resetsAt")]
    pub resets_at: Option<f64>,
    #[serde(default)]
    pub minutes: Option<u32>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// How close it is to its limit, in the box's word.
    #[serde(default)]
    pub level: Level,
    /// Its name, as the box says it (`title`): "Session", "Weekly", "Sonnet", "Premium requests".
    #[serde(default)]
    pub title: String,
    /// It started over since it was read, as the box says (`expired`): not read since, `used` 0.
    #[serde(default)]
    pub expired: bool,
}

/// A value a newer box may say in a way this doesn't know (a ring, a look): none, not the whole
/// answer lost.
pub(crate) fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Option<T>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// How a ring pin went (`limits/ring-pin`).
#[derive(Debug)]
pub enum RingPinOutcome {
    /// Saved: the limits as they are now.
    Saved(Box<UsageSnapshot>),
    /// Waiting for the main computer: the limits' events say when it's taken, and the receipt of its
    /// `operation` how it went ([`BoxClient::ring_pin_receipt`]); none where the box named none.
    Pending { operation: Option<String> },
    /// The pins changed since the card was read: read it again. With what the box said.
    Changed(crate::Refusal),
}

/// How a ring pin that waited for the main computer stands, by its receipt (`data/edits/:operation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RingPinReceipt {
    /// Not answered yet: it may still be taken.
    Pending,
    /// The main computer took it.
    Accepted,
    Changed(Option<String>),
    /// The main computer didn't take it, and why, where it said.
    Refused(Option<String>),
    /// It can't be known: the box has no such receipt, or one this app doesn't know.
    Unknown,
}

/// Display-ready plan limits for the Usage page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LimitDisplay {
    pub title: String,
    pub computers: Vec<RowBox>,
    pub status: Option<LimitStatus>,
    #[serde(deserialize_with = "readable")]
    pub meters: Vec<UsageMeter>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LimitStatus {
    pub words: String,
    pub warning: bool,
}

/// A countdown label starts at this instant. Before the first label, show the local reset date.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ResetLabel {
    pub at: f64,
    pub words: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSnapshot {
    #[serde(default)]
    pub pending_computers: Vec<SetupComputer>,
    #[serde(deserialize_with = "readable")]
    pub rows: Vec<Account>,
    /// The rings in display order.
    #[serde(deserialize_with = "readable")]
    pub rail: Vec<RailItem>,
    pub usage_updated_at: Option<f64>,
    pub refresh_completed_at: Option<f64>,
    #[serde(default)]
    pub refresh_pending: bool,
    #[serde(default)]
    pub refresh_failed: bool,
    /// Which saved ring pins this reading saw (`ringPinsVersion`), sent back with a pin as `based`;
    /// none from a box before pins.
    #[serde(default)]
    pub ring_pins_version: Option<String>,
    /// When the first of the cards' words changes by the clock alone (`wordsChangeAt`): read again
    /// then. None from a box before it, or where none do.
    #[serde(default)]
    pub words_change_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageMeter {
    pub title: String,
    pub share: f32,
    pub value: String,
    pub level: Level,
    pub read_at: f64,
    pub resets_at: Option<f64>,
    #[serde(default)]
    pub reset_labels: Vec<ResetLabel>,
    /// Time left before the client must mark this snapshot old, as decided by the box.
    pub fresh_for_ms: u64,
}

impl UsageMeter {
    pub fn old_at(&self, elapsed: std::time::Duration) -> bool {
        elapsed >= std::time::Duration::from_millis(self.fresh_for_ms)
    }
}

/// An account across your computers, as the limits' `rows` list it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Account {
    /// Stable identity of this limits row across readings.
    #[serde(default)]
    pub id: Option<String>,
    /// Its mark and colour: `claude`, `codex`, `grok`, `cursor`, `antigravity`, `copilot`,
    /// `openrouter`, `zai`, `ollama`, `opencode`.
    pub service: String,
    /// Its name, as the box says it (`title`): "Claude", "Claude · Work", "ChatGPT", told apart from
    /// another row of that name ("Claude · hetzner").
    #[serde(default)]
    pub title: String,
    /// The coding agent whose sign-in it is (`claude`…); none for the engine's.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default, deserialize_with = "readable")]
    pub windows: Vec<LimitWindow>,
    /// The circles to draw for it, as the box picks them.
    #[serde(default)]
    pub rings: Rings,
    /// Its plan isn't active now, as the box says (`ended`): no ring is drawn for it, and where
    /// accounts are listed it says its plan ended.
    #[serde(default)]
    pub ended: bool,
    /// The computers it's signed in on, as the box says (`boxes`).
    #[serde(default, deserialize_with = "readable")]
    pub boxes: Vec<RowBox>,
    #[serde(default, deserialize_with = "lenient")]
    pub usage: Option<LimitDisplay>,
    pub card: Card,
}

/// A piece of a card's line, as the box words it, in its tone: whole (`words`) until they change
/// (`words_change_at`, ms since 1970).
/// One sends its text alone, then the moment `at` to write in this computer's time (`as`: `time`,
/// `date`, or `in`: how long from now).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardWord {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub at: Option<f64>,
    #[serde(default, rename = "as")]
    pub written_as: Option<String>,
    #[serde(default)]
    pub words: Option<String>,
    #[serde(default, rename = "wordsChangeAt")]
    pub words_change_at: Option<f64>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub strong: bool,
}

/// How a window, an account or its mark stands, in the box's word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardTone {
    Calm,
    Warning,
    Danger,
    #[default]
    #[serde(other)]
    Unknown,
}

/// One window on a card: its name, what's left of it for its bar, and the rest of its line.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardLine {
    #[serde(default)]
    pub window: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub left: f32,
    #[serde(default)]
    pub tone: CardTone,
    #[serde(default, deserialize_with = "readable")]
    pub words: Vec<CardWord>,
    /// Its reading is old (over 30 minutes, the box's word): drawn muted, never in its tone.
    #[serde(default)]
    pub stale: bool,
    /// The same deadline as its meter, including windows without a ring.
    #[serde(default, rename = "freshUntil")]
    pub fresh_until: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    pub age: Option<CardWord>,
    /// When it resets, written short for a row's last column; none where the box knows no reset.
    #[serde(default, deserialize_with = "lenient")]
    pub resets: Option<CardWord>,
    /// Its title in its two parts, where the box gives them: what leads it ("Claude and GPT") and
    /// its span ("5-hour"). A row too narrow for both shortens the lead and keeps the span.
    #[serde(default, deserialize_with = "lenient")]
    pub lead: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub span: Option<String>,
    /// Its whole name, as its row says it ("5 hours", "Fable · Week"); none from an older box.
    #[serde(default, deserialize_with = "lenient")]
    pub name: Option<String>,
    /// What its row says beside the name ("resets in 2h 3m", "not read yet").
    #[serde(default, deserialize_with = "readable")]
    pub says: Vec<CardWord>,
    /// How much is used isn't known (never read, or started over since it was).
    #[serde(default)]
    pub unread: bool,
    /// The pause set on it holds turns now.
    #[serde(default)]
    pub paused: bool,
    /// The pause that can be set on it; none where it takes none.
    #[serde(default, deserialize_with = "lenient")]
    pub pause: Option<LinePause>,
}

/// The pause a limit takes, as the box says it: the window it's set for, and the share it pauses
/// at (0: none is set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct LinePause {
    pub minutes: u32,
    #[serde(default)]
    pub percent: u8,
}

/// How current a card is, in the box's words, for its foot ("Updated 3m ago").
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardFoot {
    #[serde(default, deserialize_with = "readable")]
    pub words: Vec<CardWord>,
    /// Nothing on the card is current.
    #[serde(default)]
    pub old: bool,
    /// The last try to read failed; `why` says how.
    #[serde(default)]
    pub warn: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub why: Option<String>,
}

/// An account's fullest limit, as its row in a list of accounts says it ("53%", "Signed out").
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardFullest {
    pub text: String,
    /// `warning`, `danger` or `muted`; none for a plain figure.
    #[serde(default, deserialize_with = "lenient")]
    pub tone: Option<String>,
}

/// A window that needs you, as the box says it at a card's foot: its account's row where it names
/// one of several (`row`), its window, and the words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardInsight {
    #[serde(default)]
    pub row: Option<String>,
    #[serde(default)]
    pub window: String,
    #[serde(default, deserialize_with = "readable")]
    pub words: Vec<CardWord>,
}

/// What a card offers to do about an account, in the box's words (`sign-in`: a client opens
/// Accounts).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardAction {
    pub id: String,
    pub label: String,
    /// Why it's offered ("Signed out on every computer"); none from an older box.
    #[serde(default, deserialize_with = "lenient")]
    pub words: Option<String>,
}

/// What asking before a reset is used says, in the box's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardConfirm {
    #[serde(default, deserialize_with = "readable")]
    pub title: Vec<CardWord>,
    #[serde(default)]
    pub message: String,
    pub button: String,
    pub cancel: String,
}

/// An account's resets, where one can be used now.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardResets {
    #[serde(default, deserialize_with = "readable")]
    pub words: Vec<CardWord>,
    pub action: String,
    pub confirm: CardConfirm,
}

/// When lines' readings stop being current (`freshness[].at`): from the first, a line is greyed
/// at its own `freshUntil`. (Its `header`, "1 of 4 limits current", was for released clients;
/// a card's head always says when it was updated, and an old line says so itself.)
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CardFreshness {
    pub at: f64,
}

/// An account's card, as the box words it (PROTOCOL.md, "Cards and the rail").
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "lenient")]
    pub dot: Option<CardTone>,
    #[serde(default)]
    pub tone: CardTone,
    #[serde(default)]
    pub left: Option<f32>,
    #[serde(default, deserialize_with = "readable")]
    pub lines: Vec<CardLine>,
    #[serde(default)]
    pub note: Option<String>,
    /// Its numbers aren't current: as of when (`asOf`), said quietly; empty where they are.
    #[serde(default, deserialize_with = "readable")]
    pub as_of: Vec<CardWord>,
    /// When its newest numbers were read (`updated`: "Updated 3m ago"), beside its refresh. An
    /// older box sends it only where every reading is current.
    #[serde(default, deserialize_with = "readable")]
    pub updated: Vec<CardWord>,
    #[serde(default, deserialize_with = "readable")]
    pub freshness: Vec<CardFreshness>,
    /// Limits read longer ago than their whole window, so started over since (`unread`): a line
    /// each after `lines`, with no figure; none from an older box.
    #[serde(default, deserialize_with = "readable")]
    pub unread: Vec<CardLine>,
    /// All its readings are old (the box's word, with `asOf`): its ring is drawn muted.
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub in_use: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub resets: Option<CardResets>,
    /// What needs you, at most two, the most pressing first; empty where nothing does.
    #[serde(default, deserialize_with = "readable")]
    pub insights: Vec<CardInsight>,
    /// Its row's tooltip, in the box's words; empty where there's none.
    #[serde(default, deserialize_with = "readable")]
    pub tip: Vec<CardWord>,
    #[serde(default, deserialize_with = "lenient")]
    pub action: Option<CardAction>,
    /// Whether this account can be pinned to its agent's ring, the box's words for doing it, and
    /// where it's pinned, what that is (`ringPin`); none from a box before pins.
    #[serde(default, deserialize_with = "lenient")]
    pub ring_pin: Option<RingPin>,
    /// How current it is, at its foot; none from an older box.
    #[serde(default, deserialize_with = "lenient")]
    pub foot: Option<CardFoot>,
    /// Why there are no limits to show, or what the figures leave out.
    #[serde(default, deserialize_with = "lenient")]
    pub about: Option<String>,
    /// What tells this account from its agent's others: its email or label, else its computers.
    #[serde(default, deserialize_with = "lenient")]
    pub who: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub fullest: Option<CardFullest>,
}

/// Pinning an account to its agent's ring, as the box offers it (`card.ringPin`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RingPin {
    #[serde(default)]
    pub allowed: bool,
    /// What pressing it does, in the box's words ("Show on ring", "Choose automatically").
    #[serde(default)]
    pub label: Option<String>,
    /// Where it's pinned, what that is ("Shown on ring").
    #[serde(default)]
    pub status: Option<String>,
}

/// The arc a ring draws, as the box says it (`rail[].meter`): what's left of the window that
/// stops its account, in its tone, until `freshUntil` (Unix ms). No `left`: unknown, no figure.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RailMeter {
    #[serde(default)]
    pub window: Option<String>,
    #[serde(default)]
    pub left: Option<f32>,
    #[serde(default)]
    pub tone: CardTone,
    #[serde(default)]
    pub fresh_until: Option<f64>,
}

impl RailMeter {
    /// What's left as of `now`, where it's known and still current.
    pub fn left_at(&self, now: f64) -> Option<f32> {
        self.left.filter(|_| self.tone != CardTone::Unknown && self.fresh_until.is_none_or(|until| now < until))
    }
}

/// One account's mark in an agent's strip.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StripMark {
    pub row: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub left: Option<f32>,
    #[serde(default)]
    pub tone: CardTone,
    #[serde(default, deserialize_with = "readable")]
    pub heading: Vec<CardWord>,
    /// The window its closed row shows, as the box says.
    #[serde(default)]
    pub line: Option<String>,
}

/// One ring on the rail, as the box lays them out: an account's, or an agent's many accounts'.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RailItem {
    #[serde(default)]
    pub key: String,
    pub rows: Vec<String>,
    pub ring: String,
    pub selected: String,
    #[serde(default)]
    pub title: String,
    /// The agent's name alone ("Claude"); none from an older box.
    #[serde(default, deserialize_with = "lenient")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub dot: Option<CardTone>,
    #[serde(default)]
    pub count: Option<usize>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default, deserialize_with = "readable")]
    pub strip: Vec<StripMark>,
    /// What needs you across its accounts, each named by its account: at most two.
    #[serde(default, deserialize_with = "readable")]
    pub insights: Vec<CardInsight>,
    /// When its accounts' numbers were last read (`updated`), beside its refresh; empty where one
    /// isn't current.
    #[serde(default, deserialize_with = "readable")]
    pub updated: Vec<CardWord>,
    /// Its ring's arc (`meter`); none from a box before it, which draws the account's `rings`.
    #[serde(default, deserialize_with = "lenient")]
    pub meter: Option<RailMeter>,
    /// The account pinned to this ring (its row), where one is.
    #[serde(default)]
    pub pinned: Option<String>,
    /// The accounts that can be pinned to it (their rows).
    #[serde(default, rename = "pinOptions")]
    pub pin_options: Vec<String>,
}

/// A computer an account is signed in on, as a row says it: `here`, the computer whose box answered.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RowBox {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub here: bool,
}

/// A list's items this can read: one it can't is left out, not all of them (KuvoClient's `Readable`).
pub(crate) fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Vec<T>, D::Error> {
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect())
}

/// One value, or none where it isn't one this client reads (a newer box's shape).
pub(crate) fn readable_one<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Option<T>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

impl Account {
    /// The rings to draw, outside first, each as its share and level: the box's short ring, then
    /// its long one (one where it says one, none where none). One whose window started over is
    /// empty, in its place, as the box says it (PROTOCOL.md, "Rings and levels").
    pub fn rings(&self) -> Vec<(f32, Level)> {
        self.each_ring().map(|ring| (ring.used, ring.level)).collect()
    }

    /// The same rings, as the box says each.
    pub fn each_ring(&self) -> impl Iterator<Item = &Ring> {
        [&self.rings.short, &self.rings.long].into_iter().flatten()
    }

    /// Whether a ring's reading is old at `now`: as the box says of that ring, where it does (#5803);
    /// else as it says of the whole card (`card.stale`, a box before it).
    pub fn ring_old_at(&self, ring: &Ring, now: f64) -> bool {
        ring.current_at(now).map_or_else(|| self.card.stale, |current| !current)
    }

    /// When the next of its rings or card lines stops being current.
    pub fn next_old_at(&self, now: f64) -> Option<f64> {
        let rings = self.each_ring().filter(|ring| ring.state.as_deref() == Some("fresh")).filter_map(|ring| ring.fresh_until);
        let lines = self.card.lines.iter().filter_map(|line| line.fresh_until);
        rings.chain(lines).filter(|until| *until > now).min_by(f64::total_cmp)
    }

    /// Signed in on the computer whose box answered (one of its `boxes` is `here`).
    pub fn here(&self) -> bool {
        self.boxes.iter().any(|each| each.here)
    }
}

// MARK: What waits on you

/// What's at work in Kuvo on a computer, as its box says it (`kuvo/box/at-work`): of it, what this
/// app reads: whether that box is shown in its computer's menu bar (a Mac's own box, run by Kuvo
/// Helper), how many of its sessions are at work, and whether anything would stop with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct HereAtWork {
    #[serde(default)]
    pub applies: bool,
    #[serde(default)]
    pub working: usize,
    #[serde(default)]
    pub busy: bool,
}

/// How many things wait on you in each area, across the box, as it counts them (`kuvo/waiting`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Waiting {
    pub dock: Option<usize>,
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<SetupComputer>,
    #[serde(default)]
    pub sessions: usize,
    #[serde(default)]
    pub bots: usize,
    #[serde(default)]
    pub queue: usize,
}

impl BoxClient {
    /// The bots that live on this box.
    pub fn bots(&self) -> Result<Vec<Bot>> {
        #[derive(Deserialize)]
        struct Answer {
            bots: Vec<serde_json::Value>,
        }
        let answer: Answer = self.get("kuvo/bots")?;
        // One a newer box lists in a shape this can't read is left out, not the whole list.
        Ok(answer.bots.into_iter().filter_map(|bot| serde_json::from_value(bot).ok()).collect())
    }

    /// Your computers as one list, the box that answers first.
    pub fn computers(&self) -> Result<Vec<Computer>> {
        Ok(self.computers_snapshot()?.computers)
    }

    pub fn computers_snapshot(&self) -> Result<Computers> {
        self.get("kuvo/computers")
    }

    /// Try Again on a machine still joining (its `id`): its next try at once.
    pub fn retry_joining(&self, id: &str) -> Result<()> {
        self.value::<serde_json::Value>(&Request::post("kuvo/computers/joining/retry", serde_json::json!({ "id": id }))).map(drop)
    }

    /// Try Again for one of your computers (`key`), asked of the box that lists them, which passes
    /// it on to that computer; only while `sha256`'s pack is still the accepted release.
    pub fn retry_fleet_release(&self, key: &str, target: &str, sha256: Option<&str>) -> Result<FleetUpdate> {
        let mut body = serde_json::json!({ "target": target, "key": key });
        if let Some(hash) = sha256 {
            body["targetSha256"] = hash.into();
        }
        self.value(&Request::post("kuvo/update/retry", body))
    }

    /// Begins a rename and retains the Box's signed receipt if the setup uses shared saves.
    pub fn rename_computer_with_receipt(&self, key: &str, name: &str) -> Result<ComputerRename> {
        let response = self.send(&Request {
            method: "PATCH".into(),
            path: format!("kuvo/computers/{}", segment(key)),
            headers: Vec::new(),
            body: Some(serde_json::json!({ "name": name })),
        })?;
        #[derive(Deserialize)]
        struct Named { name: String }
        #[derive(Deserialize)]
        struct Saved {
            name: Option<String>,
            #[serde(flatten)]
            save: ComputerNameSave,
        }
        if matches!(response.status, 200 | 202 | 409)
            && let Ok(Saved { name, save }) = serde_json::from_slice(&response.body)
        {
            return Ok(ComputerRename::Shared { name, save });
        }
        Ok(ComputerRename::Named { name: crate::client::decode::<Named>(&response)?.name })
    }

    /// Removes one of your computers from your setup, as its `removal` allows: unlinked, or unlinked
    /// and wiped (`wipe`: now where it's reached, else the next time it is). How that stands, as the
    /// box says it, with its reinstall offer where this computer's last setup is wiped.
    /// What removing Kuvo from the computer this client reaches does, as its box says.
    pub fn removal_sheet(&self) -> Result<RemovalSheet> {
        self.value(&Request::get("kuvo/removal"))
    }

    /// Removes Kuvo from the computer this client reaches: `choice` `keep` or `all`, `discard`
    /// the uncommitted worktrees the box listed, where All Data deletes them.
    pub fn remove_kuvo(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted> {
        let mut body = serde_json::json!({ "choice": choice });
        if let Some(discard) = discard {
            body["discard"] = serde_json::json!(discard);
        }
        self.value(&Request::post("kuvo/removal", body))
    }

    pub fn unlink_computer(&self, key: &str, wipe: bool) -> Result<ComputerRemoval> {
        let route = if wipe { "unlink-and-wipe" } else { "unlink" };
        self.value(&Request::post(format!("kuvo/computers/{}/{route}", segment(key)), serde_json::json!({})))
    }

    /// Reaches one of your computers that's away again, from the box asked.
    pub fn connect_computer(&self, key: &str) -> Result<()> {
        self.done(&Request::post(format!("kuvo/computers/{}/connect", segment(key)), serde_json::json!({})))
    }

    /// Adding computers, as this box says it now (`computers.add`).
    pub fn adding(&self) -> Result<Adding> {
        self.get("kuvo/computers/add")
    }

    /// Follows it: now, and again as a try changes.
    pub fn follow_adding(&self) -> Follow<Followed<Adding>> {
        follow_lines(self, "kuvo/computers/add/events".into())
    }

    /// Asks the main computer for a short-lived, single-use setup code for a server with no app
    /// (`kuvo/computers/add/code`), refused in its words.
    pub fn add_setup_code(&self) -> Result<SetupCode> {
        self.value(&Request::post("kuvo/computers/add/code", serde_json::json!({"short":true})))
    }

    pub fn setup_pairing(&self, ticket: &str, action: &str, request: Option<&str>) -> Result<SetupPairing> {
        let mut body = serde_json::json!({"ticket":ticket,"action":action});
        if let Some(request) = request {
            body["request"] = request.into();
        }
        self.value(&Request::post("kuvo/computers/add/pairing", body))
    }

    /// Asks the box to add the computer at `destination` (a Host from its `~/.ssh/config`, a
    /// host's name or `user@host`): the try it began. Refused in its words.
    pub fn add_computer(&self, destination: &str) -> Result<AddTry> {
        Ok(self.value::<Tried>(&Request::post("kuvo/computers/add", serde_json::json!({ "destination": destination })))?.tried)
    }

    /// Answers what the try `id` asks (its ask numbered `at`), with one of its answers' ids.
    pub fn answer_add(&self, id: &str, at: u64, answer: &str) -> Result<AddTry> {
        Ok(self.value::<Tried>(&Request::post(format!("kuvo/computers/add/{}/answer", segment(id)), serde_json::json!({ "answer": answer, "at": at })))?.tried)
    }

    /// Stops the try `id`, or forgets one that's over.
    pub fn end_add(&self, id: &str) -> Result<()> {
        self.done(&Request::delete(format!("kuvo/computers/add/{}", segment(id))))
    }

    /// Sets a machine this box added over SSH up again, at the address it was added under.
    pub fn setup_computer(&self, key: &str) -> Result<AddTry> {
        Ok(self.value::<Tried>(&Request::post(format!("kuvo/computers/{}/setup", segment(key)), serde_json::json!({})))?.tried)
    }

    /// Brings the Kuvo of a machine this box set up over SSH up to its own now (`computers.update`),
    /// whatever is at work there: asked of the box that lists it, never of that machine's own.
    pub fn update_computer(&self, key: &str) -> Result<AddTry> {
        Ok(self.value::<Tried>(&Request::post(format!("kuvo/computers/{}/update", segment(key)), serde_json::json!({})))?.tried)
    }

    /// Brings this box itself up to the release waiting for it, now (`kuvo/update {now}`,
    /// `computers.update.here`: its own row's `update-here`), whatever is at work on it.
    pub fn update_here(&self) -> Result<()> {
        self.value::<serde_json::Value>(&Request::post("kuvo/update", serde_json::json!({ "now": true }))).map(|_| ())
    }

    /// Uninstalls Kuvo Code from a machine this box added over SSH, and removes it.
    pub fn uninstall_computer(&self, key: &str) -> Result<AddTry> {
        Ok(self.value::<Tried>(&Request::post(format!("kuvo/computers/{}/uninstall", segment(key)), serde_json::json!({})))?.tried)
    }

    /// Follows your computers: the list now, and again as it changes.
    pub fn follow_computers(&self) -> Follow<Followed<Computers>> {
        follow_lines(self, "kuvo/computers/events".into())
    }

    /// Every account across your computers, in the box's order (its limits' `rows`).
    pub fn accounts(&self) -> Result<Vec<Account>> {
        self.usage_snapshot().map(|snapshot| snapshot.rows)
    }

    pub fn usage_snapshot(&self) -> Result<UsageSnapshot> {
        self.read_usage(&Request::get("kuvo/agents/api/kuvo/limits"))
    }

    /// Reads every account's plan limits again now (`limits/refresh`, a card's ↻), answered with
    /// the snapshot once the box has.
    pub fn refresh_limits(&self) -> Result<UsageSnapshot> {
        self.read_usage(&Request::post("kuvo/agents/api/kuvo/limits/refresh", serde_json::json!({})))
    }

    /// Asks the box for a read without starting coding agents, as the app comes to the user's
    /// attention (`limits/attention`), answered with the snapshot. An older box has no such route.
    pub fn attend_limits(&self) -> Result<UsageSnapshot> {
        self.read_usage(&Request::post("kuvo/agents/api/kuvo/limits/attention", serde_json::json!({})))
    }

    fn read_usage(&self, request: &Request) -> Result<UsageSnapshot> {
        #[derive(Deserialize)]
        struct Answer {
            data: UsageSnapshot,
        }
        self.value::<Answer>(request).map(|answer| answer.data)
    }

    /// Uses one of an account's resets (`limits/reset`: asked, then confirmed, at once: the user
    /// already confirmed it on its card). `None` where it went through (or its maker took it);
    /// otherwise the box's words for why not.
    pub fn use_limit_reset(&self, row: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Offer {
            confirm: String,
        }
        #[derive(Deserialize)]
        struct Done {
            outcome: String,
            #[serde(default)]
            message: Option<String>,
        }
        #[derive(Deserialize)]
        struct Answer<T> {
            data: T,
        }
        let route = "kuvo/agents/api/kuvo/limits/reset";
        let offer = self.value::<Answer<Offer>>(&Request::post(route, serde_json::json!({ "row": row })))?.data;
        let done = self.value::<Answer<Done>>(&Request::post(route, serde_json::json!({ "row": row, "confirm": offer.confirm })))?.data;
        Ok(match done.outcome.as_str() {
            "reset" | "unconfirmed" => None,
            _ => Some(done.message.unwrap_or_else(|| "The reset wasn\u{2019}t used.".to_owned())),
        })
    }

    /// Pins `row` to `agent`'s ring, or (`None`) lets the box choose again (`limits/ring-pin`),
    /// `based` on the pins the card was read with (`ringPinsVersion`).
    pub fn set_ring_pin(&self, agent: &str, row: Option<&str>, based: Option<&str>) -> Result<RingPinOutcome> {
        let request = Request::put("kuvo/agents/api/kuvo/limits/ring-pin", serde_json::json!({ "agent": agent, "row": row, "based": based }));
        let response = self.send(&request)?;
        match response.status {
            200 => {
                #[derive(Deserialize)]
                struct Answer {
                    data: UsageSnapshot,
                }
                Ok(RingPinOutcome::Saved(Box::new(serde_json::from_slice::<Answer>(&response.body).map_err(|error| Error::BadAnswer(error.to_string()))?.data)))
            }
            202 => {
                // (Waiting all the same where it can't be read: the limits still say when it's taken.)
                let answer: serde_json::Value = serde_json::from_slice(&response.body).unwrap_or_default();
                Ok(RingPinOutcome::Pending { operation: answer["data"]["operation"].as_str().filter(|operation| !operation.is_empty()).map(str::to_owned) })
            }
            409 => Ok(RingPinOutcome::Changed(crate::error::Refusal::from_answer(409, &response.body))),
            status => Err(Error::Refused(crate::error::Refusal::from_answer(status, &response.body))),
        }
    }

    /// How a pin that waited (`RingPinOutcome::Pending`) stands now. An error says nothing of the
    /// pin: ask again.
    pub fn ring_pin_receipt(&self, operation: &str) -> Result<RingPinReceipt> {
        #[derive(Deserialize)]
        struct Receipt {
            operation: String,
            status: String,
            #[serde(default)]
            message: Option<String>,
        }
        #[derive(Deserialize)]
        struct Answer {
            receipt: Receipt,
        }
        let receipt = match self.get::<Answer>(&format!("kuvo/data/edits/{}", crate::paths::segment(operation))) {
            Ok(answer) => answer.receipt,
            Err(error) if error.status() == Some(404) => return Ok(RingPinReceipt::Unknown),
            Err(error) => return Err(error),
        };
        if receipt.operation != operation {
            return Err(Error::BadAnswer("The receipt is for another change.".into()));
        }
        Ok(match receipt.status.as_str() {
            "pending" => RingPinReceipt::Pending,
            "committed" => RingPinReceipt::Accepted,
            "refresh" => RingPinReceipt::Changed(receipt.message),
            "interrupted" | "capacity" | "deleted" => RingPinReceipt::Refused(receipt.message),
            _ => RingPinReceipt::Unknown,
        })
    }

    /// A signal to read the latest snapshot, also sent when first connecting to cover missed events.
    pub fn follow_usage(&self) -> Follow<Followed<serde_json::Value>> {
        let route = "kuvo/agents/api/kuvo/limits";
        follow_lines_filter_map(self, format!("{route}/events"), |line: serde_json::Value| {
            (line["heartbeat"].as_bool() != Some(true)).then_some(line)
        })
    }

    /// What's at work in Kuvo on this box's computer, as it says it for its menu bar.
    pub fn at_work(&self) -> Result<HereAtWork> {
        self.get("kuvo/box/at-work")
    }

    /// Tells Kuvo on this Mac where this app is installed and its version (`kuvo/box/app`'s `desktop`
    /// and `version`), so the menu bar's Open Kuvo opens this very app, never an older copy with the
    /// same bundle ID, and Kuvo says when it runs a newer version than this app (`appCheck`). A box
    /// that doesn't take it (an older one, one in the app's folder) refuses; that's all.
    pub fn register_desktop(&self, bundle: &str, version: &str) -> Result<()> {
        let response = self.send(&Request::post("kuvo/box/app", serde_json::json!({ "desktop": bundle, "version": version })))?;
        if response.is_success() {
            Ok(())
        } else {
            Err(Error::Refused(crate::error::Refusal::from_answer(response.status, &response.body)))
        }
    }

    /// How this computer's installed app stands, where its box updates it (Windows and Linux).
    pub fn app_update(&self) -> Result<Option<AppUpdate>> {
        self.get::<AppStands>("kuvo/box/app").map(|stands| stands.update)
    }

    /// How many things wait on you in each area across your computers.
    pub fn waiting(&self) -> Result<Waiting> {
        self.get("kuvo/setup/waiting/counts")
    }

    /// Follows the setup's waiting counts as they change. A box still starting (`503`) is said as
    /// `Failed`: the counts kept from before aren't confirmed until the next line.
    pub fn follow_waiting(&self) -> Follow<Followed<Waiting>> {
        crate::follow::follow_lines_saying_unready(self, "kuvo/setup/waiting/counts/events".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_the_box_lists_in_an_unknown_shape_leaves_the_rest() {
        let bots: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"id":"bot_1","session":"ses_1","name":"Mira","look":{"color":"sky","shape":"round","face":"calm"},"job":"Looks after the website","paused":false,"watching":0,"agents":false,"folder":"/x","jobDetails":"","now":{"working":1,"asking":0}},
                {"id":"bot_2","name":"No session"}]"#,
        )
        .unwrap();
        let read: Vec<Bot> = bots.into_iter().filter_map(|bot| serde_json::from_value(bot).ok()).collect();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].now, BotNow { working: 1, asking: 0, ..BotNow::default() });
    }

    /// The one state the box says a bot is in, with its facts (`bots.state`); a word a newer box
    /// adds is read as idle, and the rest of the bot stays.
    #[test]
    fn a_bots_state_is_read_as_the_box_says_it() {
        let now = |json: &str| serde_json::from_str::<BotNow>(json).unwrap();
        let blocked = now(r#"{"working":0,"asking":0,"blocked":1,"blockedBy":"limit","state":"blocked","since":5}"#);
        assert_eq!((blocked.state, blocked.blocked, blocked.blocked_by.as_deref(), blocked.since), (BotState::Blocked, 1, Some("limit"), Some(5.)));
        assert_eq!(now(r#"{"working":2,"asking":0,"thinking":2,"state":"thinking","since":1}"#).thinking, 2);
        assert_eq!(now(r#"{"working":0,"asking":0,"state":"napping","since":1}"#).state, BotState::Idle);
    }

    #[test]
    fn a_window_in_a_shape_this_cant_read_is_left_out() {
        let row: Account = serde_json::from_str(r#"{"card":{},"service":"claude","label":"Work","windows":[{"id":"five_hour","used":0.4,"read":1,"source":"usage","level":"calm","span":"short"},{"id":"newer"}],"rings":{"short":{"window":"five_hour","used":0.4,"level":"calm"}}}"#).unwrap();
        assert_eq!(row.windows.len(), 1);
        assert_eq!(row.windows[0].level, Level::Calm);
        // A level a newer box names keeps its window, uncoloured.
        let newer: Account = serde_json::from_str(r#"{"card":{},"service":"claude","windows":[{"id":"w","used":0.4,"level":"dire"}],"rings":{"short":{"window":"w","used":0.4,"level":"dire"}}}"#).unwrap();
        assert_eq!((newer.windows.len(), newer.windows[0].level, newer.rings.short.map(|ring| ring.level)), (1, Level::Unknown, Some(Level::Unknown)));
    }

    /// Every name is the box's (`limits.titles`): drawn as it says, with no table of its own.
    #[test]
    fn accounts_and_windows_are_named_as_the_box_says() {
        let row: Account = serde_json::from_str(r#"{"card":{},"service":"claude","agent":"claude","label":"Work","title":"Claude · hetzner","windows":[{"id":"five_hour","title":"Session","used":0.4,"level":"calm"},{"id":"x","title":"Premium requests","used":0,"expired":true}]}"#).unwrap();
        assert_eq!(row.title, "Claude · hetzner");
        assert_eq!(row.windows.iter().map(|window| (window.title.as_str(), window.expired)).collect::<Vec<_>>(), vec![("Session", false), ("Premium requests", true)]);
    }

    #[test]
    fn usage_display_keeps_the_box_words_and_deadline() {
        use std::time::Duration;
        let account: Account = serde_json::from_value(serde_json::json!({
            "service": "claude", "card": {},
            "usage": {
                "title": "Claude",
                "computers": [{ "name": "Studio", "here": true }],
                "status": { "words": "Check the sign-in.", "warning": true },
                "meters": [
                    { "title": "Weekly", "share": 0.7, "value": "70%", "level": "calm", "readAt": 1000, "resetsAt": 2000, "freshForMs": 500 },
                    { "title": "Unreadable meter" }
                ]
            }
        })).unwrap();
        let display = account.usage.unwrap();
        assert_eq!(display.title, "Claude");
        assert_eq!(display.computers[0].name, "Studio");
        assert_eq!(display.status.unwrap().words, "Check the sign-in.");
        assert_eq!(display.meters.len(), 1);
        let meter = &display.meters[0];
        assert_eq!(meter.value, "70%");
        assert_eq!(meter.read_at, 1000.);
        assert_eq!(meter.resets_at, Some(2000.));
        assert!(!meter.old_at(Duration::from_millis(499)));
        assert!(meter.old_at(Duration::from_millis(500)));
        let older: Account = serde_json::from_value(serde_json::json!({ "service": "claude", "card": {} })).unwrap();
        assert!(older.usage.is_none());
    }

    /// A piece's finished words come with when they change; an older box's piece has neither.
    #[test]
    fn a_cards_words_come_whole_with_their_next_change() {
        let snapshot: UsageSnapshot = serde_json::from_str(r#"{"rows":[],"rail":[],"wordsChangeAt":60}"#).unwrap();
        assert_eq!(snapshot.words_change_at, Some(60.));
        let card: Card = serde_json::from_str(r#"{"lines":[{"window":"a","resets":{"text":"","at":90,"as":"in","words":"2h 10m","wordsChangeAt":60}},{"window":"b","resets":{"text":"","at":90,"as":"in"}}]}"#).unwrap();
        let said = |ix: usize| card.lines[ix].resets.clone().map(|word| (word.words, word.words_change_at, word.at)).unwrap();
        assert_eq!(said(0), (Some("2h 10m".to_owned()), Some(60.), Some(90.)));
        assert_eq!(said(1), (None, None, Some(90.)));
    }

    /// A card and a line say they're old only where the box says so.
    #[test]
    fn stale_cards_and_lines_are_the_box_word() {
        let card = |json: &str| serde_json::from_str::<Card>(json).unwrap();
        let old = card(r#"{"stale":true,"asOf":[{"text":"as of ","at":1,"as":"time"}],"lines":[{"window":"a","stale":true},{"window":"b"}]}"#);
        assert!(old.stale && old.lines[0].stale && !old.lines[1].stale);
        let older = card(r#"{"lines":[{"window":"a"}]}"#);
        assert!(!older.stale && !older.lines[0].stale);
    }

    /// The rings are the box's: its short one outside and its long one inside, each with its level;
    /// one where it says one, none where none. Nothing is picked or levelled here.
    #[test]
    fn the_rings_are_the_ones_the_box_says() {
        let row = |json: &str| serde_json::from_str::<Account>(json).unwrap();
        // The fullest window is a model's: it's no ring, as the box didn't pick it.
        let both = row(r#"{"card":{},"service":"claude","windows":[{"id":"week","used":0.2,"level":"calm","span":"long"},{"id":"model","used":0.95,"level":"over"},{"id":"five","used":0.75,"level":"near","span":"short"}],"rings":{"short":{"window":"five","used":0.75,"level":"near"},"long":{"window":"week","used":0.2,"level":"calm"}}}"#);
        assert_eq!(both.rings(), vec![(0.75, Level::Near), (0.2, Level::Calm)], "the short window outside, the long inside");
        let one = row(r#"{"card":{},"service":"grok","windows":[{"id":"week","used":0.2,"level":"calm","span":"long"}],"rings":{"long":{"window":"week","used":0.2,"level":"calm"}}}"#);
        assert_eq!(one.rings(), vec![(0.2, Level::Calm)]);
        let none = row(r#"{"card":{},"service":"ollama","windows":[],"rings":{}}"#);
        assert!(none.rings().is_empty());
        let started_over = row(r#"{"card":{},"service":"codex","rings":{"short":{"window":"five","used":0,"level":"calm"},"long":{"window":"week","used":0.2,"level":"calm"}}}"#);
        assert_eq!(started_over.rings(), vec![(0., Level::Calm), (0.2, Level::Calm)], "one that started over keeps its place, empty, as the box says");
        // A level a newer box names keeps its ring, uncoloured; a ring this can't read at all
        // leaves the account, with its other ring.
        let newer = row(r#"{"card":{},"service":"claude","rings":{"short":{"window":"x","used":0.3,"level":"dire"},"long":{"window":"week","used":0.2,"level":"calm"}}}"#);
        assert_eq!(newer.rings(), vec![(0.3, Level::Unknown), (0.2, Level::Calm)]);
        let unread = row(r#"{"card":{},"service":"claude","rings":{"short":{"window":"x","used":"most"},"long":{"window":"week","used":0.2,"level":"calm"}}}"#);
        assert_eq!(unread.rings(), vec![(0.2, Level::Calm)]);
    }

    #[test]
    fn computer_service_titles_are_the_box_words() {
        let computer: Computer = serde_json::from_str(r#"{"key":"","name":"Studio","limitServices":[{"id":"codex","title":"A plan named by the box"}]}"#).unwrap();
        assert_eq!(computer.limit_services[0].title, "A plan named by the box");
    }

    #[test]
    fn your_computers_read_as_the_box_says_them() {
        let said: Computers = serde_json::from_str(
            r#"{"computers":[{"key":"","name":"Studio","kind":"mac","here":true,"reach":"connected","version":"0.8.0","engine":"2.3.0","system":"macOS 15.1","via":"here","working":2,"limits":["claude"]},
                {"key":"k1","name":"devbox","kind":"machine","id":"devbox","reach":"connecting","via":"relay","working":0,"limits":[]},
                {"key":"k2"}]}"#,
        )
        .unwrap();
        assert_eq!(said.computers.len(), 2, "one in a shape this can't read is left out");
        assert!(said.computers[0].here && said.computers[0].is_mac());
        assert_eq!(said.computers[1].reach, "connecting");
        // What's at work is said where the box said it; one that never said has no count at all.
        assert_eq!(said.computers[0].working, Some(2));
        let facts: Computer = serde_json::from_str(r#"{"key":"k3","name":"mini","kind":"machine","reach":"connected","via":"relay","atWork":[{"id":"ses_1","title":"Ship it"},{"id":"ses_2"},{"title":"no id"}],"actions":[{"id":"connect","label":"Connect"},{"label":"no id"}],"limits":[]}"#).unwrap();
        assert_eq!((facts.working, facts.at_work.len(), facts.at_work[1].title.as_deref()), (None, 2, None));
        assert_eq!((facts.actions.len(), facts.action("connect").map(|action| action.label.as_str())), (1, Some("Connect")));
        let waits: Computer = serde_json::from_str(r#"{"key":"k4","name":"attic","actions":[{"id":"remove","label":"Remove","why":"Quit the old app first."}]}"#).unwrap();
        assert_eq!(waits.action("remove").and_then(|action| action.why.as_deref()), Some("Quit the old app first."));
    }

    /// An older box calls each computer behind the release getting ready: only one it knows to be is.
    #[test]
    fn an_older_box_has_computers_updating_only_where_it_knows() {
        use serde_json::{Value, json};
        let list = |fill: Value, updating: Option<Value>| {
            let row = |key: &str, fill: Value| json!({ "key": key, "name": key, "reach": "connected", "fleetUpdate": {
                "current": "0.8.0-beta.100", "target": "0.8.0-beta.101", "state": "getting-ready", "canRetry": false,
                "line": { "words": "Getting ready…", "brief": "Getting ready…", "tone": "working", "phase": "getting-ready", "fill": fill } } });
            let mut list = json!({
                "computers": [row("lab", fill), row("ci", Value::Null)],
                "setupUpdate": { "state": "updating", "version": "0.8.0-beta.101", "away": [], "behind": [{ "key": "lab", "name": "lab" }, { "key": "ci", "name": "ci" }],
                    "title": "Getting ready…", "words": "2 still to switch", "reason": "2 still to switch", "behindReasons": { "lab": "Getting ready…", "ci": "Getting ready…" } },
            });
            if let Some(updating) = updating {
                list["setupUpdate"]["updating"] = updating;
            }
            let said: Computers = serde_json::from_value(list).unwrap();
            let phases: Vec<_> = said.computers.iter().map(|computer| computer.fleet_update.as_ref().unwrap().line.phase.is_some()).collect();
            let update = said.setup_update.unwrap();
            (phases, update.state, update.title.is_some(), update.behind.len(), update.behind_reasons.len())
        };
        assert_eq!(list(Value::Null, None), (vec![false, false], "unknown".into(), false, 2, 0), "neither is known to be");
        assert_eq!(list(json!(0.4), None), (vec![true, false], "updating".into(), true, 2, 1), "one is, this far");
        assert_eq!(list(Value::Null, Some(json!([]))), (vec![true, true], "updating".into(), true, 2, 2), "a newer box is taken at its word");
    }

    #[test]
    fn computers_display_the_box_compatibility_report() {
        let row = |facts| serde_json::from_value::<super::Computer>(facts).unwrap();
        let older = row(serde_json::json!({ "name": "devbox", "features": ["sessions.list"], "compatibility": { "state": "behind" } }));
        assert!(older.is_behind() && !older.is_older());
        let unknown = row(serde_json::json!({ "name": "devbox", "features": ["sessions.list"] }));
        assert!(!unknown.is_behind() && !unknown.is_older());
    }

    #[test]
    fn computer_os_label_uses_reported_system_not_machine_kind() {
        let computer = |kind: &str, system: Option<&str>| super::Computer {
            kind: kind.into(),
            system: system.map(str::to_owned),
            ..Default::default()
        };
        assert_eq!(computer("machine", Some("macOS 15.1")).os_label(), "macOS");
        assert_eq!(computer("machine", Some("macOS")).os_label(), "macOS");
        assert_eq!(computer("machine", Some("Darwin 24.1.0")).os_label(), "macOS");
        assert_eq!(computer("machine", Some("Ubuntu 24.04.1 LTS")).os_label(), "Linux");
        assert_eq!(computer("machine", Some("Linux")).os_label(), "Linux");
        assert_eq!(computer("machine", Some("Windows 11")).os_label(), "Windows");
        assert_eq!(computer("machine", None).os_label(), "");
        assert_eq!(computer("mac", None).os_label(), "macOS");
        assert_eq!(computer("mac", Some("macOS 15.1")).os_label(), "macOS");
    }
}

#[cfg(test)]
mod computer_action_tests {
    use super::*;
    use crate::setup::SetupLeadershipReply;
    use crate::transport::{Closer, Response, Stream, Transport};
    use serde_json::{Value, json};

    struct ActionBox;

    impl Transport for ActionBox {
        fn send(&self, request: &Request) -> Result<Response> {
            let pending = json!({ "setup": "setup", "epoch": 2, "operation": "operation", "proof": { "d": "document", "s": "signature" },
                "status": "pending", "pending": true, "message": "Waiting for the main computer." });
            let (status, value): (u16, Value) = match (request.method.as_str(), request.route()) {
                ("GET", "kuvo/info") => (200, json!({ "kind": "machine", "name": "Box", "features": crate::gate::REQUIRED })),
                ("PATCH", "kuvo/computers/peer") => (202, pending),
                ("PATCH", "kuvo/computers/old") => (200, json!({ "name": "Original Box" })),
                ("PATCH", "kuvo/computers/refused") => (409, json!({ "message": "A rename is already waiting." })),
                ("POST", "kuvo/setup/handover") => {
                    assert_eq!(request.body, Some(json!({ "primary": "peer", "epoch": 2 })));
                    (202, json!({ "primary": "peer", "epoch": 3 }))
                }
                _ => panic!("unexpected request {request:?}"),
            };
            Ok(Response { status, content_type: Some("application/json".into()), body: serde_json::to_vec(&value).unwrap() })
        }

        fn open(&self, _: &Request, _: &dyn Fn(Closer) -> bool) -> Result<Stream> { unreachable!() }
        fn streams(&self) -> bool { false }
        fn describe(&self) -> String { "Action box".into() }
    }

    #[test]
    fn computer_actions_keep_pending_receipts() {
        let client = BoxClient::new(ActionBox);
        let ComputerRename::Shared { name: None, save } = client.rename_computer_with_receipt("peer", "New name").unwrap() else {
            panic!("expected pending shared rename");
        };
        assert_eq!(save.status, NameSaveStatus::Pending);
        assert_eq!(client.rename_computer_with_receipt("old", "Original Box").unwrap(),
            ComputerRename::Named { name: "Original Box".into() });
        assert!(matches!(client.rename_computer_with_receipt("refused", "Refused"), Err(Error::Refused(_))));
        assert!(matches!(client.hand_over_setup("peer", 2).unwrap(), SetupLeadershipReply::Accepted(position) if position.epoch == 3));
    }
}

#[cfg(test)]
mod ring_pin_tests {
    use super::*;
    use crate::transport::{Closer, Response, Stream, Transport};
    use serde_json::{Value, json};

    /// A box that answers a pin, and the receipt of `op_1`, as given.
    struct PinBox {
        pin: (u16, Value),
        receipt: (u16, Value),
    }

    impl Transport for PinBox {
        fn send(&self, request: &Request) -> Result<Response> {
            let (status, value) = match (request.method.as_str(), request.route()) {
                ("GET", "kuvo/info") => (200, json!({ "kind": "machine", "name": "Box", "features": crate::gate::REQUIRED })),
                ("PUT", "kuvo/agents/api/kuvo/limits/ring-pin") => self.pin.clone(),
                ("GET", "kuvo/data/edits/op_1") => self.receipt.clone(),
                _ => panic!("unexpected request {request:?}"),
            };
            Ok(Response { status, content_type: Some("application/json".into()), body: serde_json::to_vec(&value).unwrap() })
        }

        fn open(&self, _: &Request, _: &dyn Fn(Closer) -> bool) -> Result<Stream> { unreachable!() }
        fn streams(&self) -> bool { false }
        fn describe(&self) -> String { "Pin box".into() }
    }

    fn pinned(status: u16, value: Value) -> Result<RingPinOutcome> {
        BoxClient::new(PinBox { pin: (status, value), receipt: (500, json!({})) }).set_ring_pin("claude", Some("claude#one"), None)
    }

    fn receipt(status: u16, value: Value) -> Result<RingPinReceipt> {
        BoxClient::new(PinBox { pin: (500, json!({})), receipt: (status, value) }).ring_pin_receipt("op_1")
    }

    #[test]
    fn a_waiting_pin_keeps_the_operation_its_receipt_is_under() {
        let waiting = pinned(202, json!({ "data": { "operation": "op_1", "status": "pending", "message": "Saved here." } }));
        assert!(matches!(waiting, Ok(RingPinOutcome::Pending { operation: Some(operation) }) if operation == "op_1"));
        assert!(matches!(pinned(202, json!({ "data": {} })), Ok(RingPinOutcome::Pending { operation: None })), "still waiting, with none named");
        assert!(matches!(pinned(409, json!({ "message": "The ring changed." })), Ok(RingPinOutcome::Changed(said)) if said.message == "The ring changed."));
    }

    /// Waiting, taken, refused and not known are four answers; a box that can't say just now is none.
    #[test]
    fn a_receipt_says_only_whats_known_of_its_pin() {
        let said = |status: &str, message: Option<&str>| {
            let mut receipt = json!({ "operation": "op_1", "status": status });
            if let Some(message) = message {
                receipt["message"] = json!(message);
            }
            json!({ "receipt": receipt, "recovery": {} })
        };
        assert_eq!(receipt(200, said("pending", Some("Saved here."))).unwrap(), RingPinReceipt::Pending);
        assert_eq!(receipt(200, said("committed", None)).unwrap(), RingPinReceipt::Accepted);
        assert_eq!(receipt(200, said("refresh", None)).unwrap(), RingPinReceipt::Changed(None));
        assert_eq!(receipt(200, said("interrupted", Some("Try again."))).unwrap(), RingPinReceipt::Refused(Some("Try again.".into())));
        assert_eq!(receipt(200, said("capacity", Some("Too many."))).unwrap(), RingPinReceipt::Refused(Some("Too many.".into())));
        assert_eq!(receipt(200, said("a newer word", None)).unwrap(), RingPinReceipt::Unknown);
        assert_eq!(receipt(404, json!({ "message": "There is no such edit on this computer." })).unwrap(), RingPinReceipt::Unknown);
        assert!(receipt(503, json!({ "message": "Starting." })).is_err());
        let other = json!({ "receipt": { "operation": "op_2", "status": "committed" }, "recovery": {} });
        assert!(receipt(200, other).is_err(), "another change's receipt says nothing of this one");
    }
}

/// Local desktop enrollment. Only the resident can confirm membership.
#[derive(Debug, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum DesktopJoin {
    Ready { name: String },
    Blocked { message: String },
    Invalid { name: String },
    Requesting,
    Waiting { name: String, number: String },
    Approved { name: String },
    Joined { name: String, primary: String },
    Denied,
    Expired,
    Offline,
}

impl BoxClient {
    pub fn desktop_join(&self, action: &str, code: Option<&str>) -> Result<DesktopJoin> {
        let mut body = serde_json::json!({"action":action});
        if let Some(code) = code {
            body["code"] = code.into();
        }
        self.value(&Request::post("kuvo/computers/join", body))
    }
}
