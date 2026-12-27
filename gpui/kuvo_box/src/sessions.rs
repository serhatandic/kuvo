//! Session lists (PROTOCOL.md, "Session lists", `sessions.list`): what each session is and the
//! project it's filed under, which the box works out, so a client draws its sidebar from facts and
//! works nothing out. What's here is only taking the box's lines in and the drawing's order, held
//! to `protocol/vectors/session-lists.json` as KuvoClient's `SessionLists` is.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The list now (`since`: only what changed after it, where the box can still say).
pub fn route(since: Option<&str>) -> String {
    format!("kuvo/sessions/list{}", query(since))
}

/// The list now, then a line for each change.
pub fn events_route(since: Option<&str>) -> String {
    format!("kuvo/sessions/list/events{}", query(since))
}

fn query(since: Option<&str>) -> String {
    match since.filter(|since| !since.is_empty()) {
        Some(since) => format!("?since={}", crate::paths::query_value(since)),
        None => String::new(),
    }
}

/// What a session is. One a newer box names that this doesn't know shows nowhere.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Kind(pub String);

impl Kind {
    /// A project's session.
    pub fn is_project(&self) -> bool {
        self.0 == "project"
    }
    /// A conversation of no project.
    pub fn is_chat(&self) -> bool {
        self.0 == "chat"
    }
}

/// One session, as its box says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub kind: Kind,
    /// The project it's filed under (a project's session's), the folder as its box names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub directory: String,
    /// The title it was given, to be edited: none until it has one. What to call it is
    /// [`Facts::shown_title`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What its box calls it, with or without a title of its own.
    #[serde(default, rename = "displayTitle", skip_serializing_if = "Option::is_none")]
    pub display_title: Option<String>,
    /// The coding agent it runs on, by its id (`claude-code`); none where its box doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default)]
    pub created: f64,
    /// When it last changed (ms): the lists' order.
    pub updated: f64,
    /// The session it works for (a subagent's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Its subagents' sessions, in the order its box lists them (those at work or waiting on you
    /// first, then the newest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<Vec<String>>,
    /// Its sub-sessions, as the box orders them (`SUB_SESSIONS`): its subagents, its side chats, and
    /// the sessions and reviews it started. None when it has none.
    #[serde(default, rename = "subSessions", skip_serializing_if = "Option::is_none")]
    pub sub_sessions: Option<Vec<String>>,
    /// How a subagent takes your messages, as its box says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Messages>,
    /// The box's work lineage, from the lead to this session's immediate starter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<Vec<String>>,
    #[serde(default, rename = "reviewPart", skip_serializing_if = "Option::is_none")]
    pub review_part: Option<bool>,
    /// The conversation it's a side chat of: it opens there, in its tab.
    #[serde(default, rename = "sideOf", skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    #[serde(default, rename = "childOnly", skip_serializing_if = "Option::is_none")]
    pub child_only: Option<bool>,
    #[serde(default, rename = "ownAsk", skip_serializing_if = "Option::is_none")]
    pub own_ask: Option<bool>,
    #[serde(default, rename = "childAsk", skip_serializing_if = "Option::is_none")]
    pub child_ask: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// At work: its own turn, or what it left running (Background work).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<bool>,
    /// Whether it's at work by its box's one rule, the Activity card's and the Subagents tab's
    /// (#5606, #5751): never only for a command it left running.
    #[serde(default, rename = "atWork")]
    pub at_work: bool,
    /// Since when it's waited on you (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<f64>,
    /// This copy isn't its box's own (it moved, or is on its way there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<bool>,
    /// The bot it is, or works for, by its id (as `kuvo/bots` lists it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// Its model is reasoning now, as the box debounces it (`bots.state`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    /// It stopped on an error or a limit you haven't seen, or retries one for long: which (`error`,
    /// `limit`; a word a newer box may add to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// Its turn may be stuck: a command with no new output and little CPU, or an agent producing
    /// nothing; with the box's own words, and whether to show it as stuck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled: Option<Stalled>,
    /// It's retrying what stopped it (a limit, an error), as its engine says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrying: Option<bool>,
    /// It ended a turn you haven't read: when (ms, its `time.idle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<f64>,
    /// The branch its folder has checked out, where its computer says (`sessions.pull`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Its pull request on GitHub, as its computer read it (`sessions.pull`); none where it has
    /// none, or its computer doesn't say.
    #[serde(default, deserialize_with = "readable_pull", skip_serializing_if = "Option::is_none")]
    pub pull: Option<Pull>,
    /// Where its project belongs, while the session is away from it (`moves.projects`): it's listed
    /// there still.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<AwayFrom>,
    /// Another of your computers' session, as the setup's list says (none: this computer's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<OnComputer>,
}

/// The computer a session went from with its project's files, and the trip it's on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AwayFrom {
    pub computer: String,
    pub name: String,
    pub trip: String,
}

/// A stuck session's facts, as its box words them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stalled {
    /// `noOutput` or `silent`; a word a newer box may add to.
    pub reason: String,
    /// Since when it has been stuck (ms).
    #[serde(default)]
    pub since: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, rename = "commandId", skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    /// Shown as stuck; otherwise it may still be working where its computer can't see (a quiet
    /// command), and its row says only how long it has been quiet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub warning: bool,
}

impl Stalled {
    pub fn words(&self) -> &str {
        self.words.as_deref().unwrap_or("Stuck")
    }
}

/// A session's pull request, as its computer reads it (`docs/architecture/session-prs.md`). The
/// computer picks the one state and its words (`display`); a client draws them and works out
/// nothing of its own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Pull {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// GitHub's head branch (it can differ from the local one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, rename = "baseBranch", skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    /// Its one state and words; none from a computer before it said them (nothing is drawn then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
}

/// A pull request this can't read is none, never the whole list lost over one decoration.
fn readable_pull<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Pull>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// The one state of a pull request to draw, in the words to draw beside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub state: PullState,
    /// What the state says (`2 of 7 checks failing`, `Ready to merge`).
    pub words: String,
    /// Other problems under it, in the computer's order (`Changes requested by dana`).
    #[serde(default)]
    pub also: Vec<String>,
}

/// Where a pull request stands, by the computer's precedence: merged or closed, draft, conflicts,
/// failing, changes requested, running, approved, waiting for review. One a newer computer names
/// that this doesn't know draws nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullState {
    Draft,
    Running,
    WaitingReview,
    ChangesRequested,
    Approved,
    Failing,
    Conflicts,
    Merged,
    Closed,
    #[serde(other)]
    Unknown,
}

impl PullState {
    /// The word the computer says it by (and tests name it by).
    pub fn wire(self) -> &'static str {
        match self {
            PullState::Draft => "draft",
            PullState::Running => "running",
            PullState::WaitingReview => "waiting-review",
            PullState::ChangesRequested => "changes-requested",
            PullState::Approved => "approved",
            PullState::Failing => "failing",
            PullState::Conflicts => "conflicts",
            PullState::Merged => "merged",
            PullState::Closed => "closed",
            PullState::Unknown => "unknown",
        }
    }
}

/// Where a session or project from the setup's list runs, when it isn't this computer, and how
/// that computer stands, as the nearest box says (PROTOCOL.md, "Setup-wide list topics").
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OnComputer {
    /// Its public key, to address its routes.
    pub id: String,
    pub name: String,
    /// Not answering now: its rows are its last copy.
    pub away: bool,
    /// When its last copy came (ms), while it's away.
    #[serde(default, rename = "lastSeen")]
    pub last_seen: Option<f64>,
    /// Away only to switch to a new release.
    #[serde(default)]
    pub updating: bool,
    /// What can be done with the row now (`open`, `manage`): none while it's away.
    pub actions: Vec<String>,
}

impl OnComputer {
    /// Whether the row can be opened now.
    pub fn opens(&self) -> bool {
        self.actions.iter().any(|action| action == "open")
    }

    /// Whether its menu's actions can be used now.
    pub fn manages(&self) -> bool {
        self.actions.iter().any(|action| action == "manage")
    }
}

/// How a subagent takes your messages: `direct`, through its `parent` (which passes them on), or
/// `none`, with `note` saying why in words to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Messages {
    pub via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Messages {
    /// Whether a message can't reach it at all.
    pub fn refused(&self) -> bool {
        self.via == "none"
    }
}

/// COMPAT(2027-03-11): what a session without a title is called where its box doesn't say
/// (`displayTitle`), or hasn't listed it yet. Goes, but for one not listed yet, once every box says.
pub const UNTITLED: &str = "New Session";

impl Facts {
    /// Whether it's at work or waiting on you.
    pub fn is_ongoing(&self) -> bool {
        self.is_at_work() || self.asked.is_some()
    }
    /// Whether its row shows it at work, by its box's one rule (`atWork`): never only for a command
    /// it left running.
    pub fn is_at_work(&self) -> bool {
        self.at_work
    }
    /// What to call it, as its box says.
    pub fn shown_title(&self) -> &str {
        self.display_title.as_deref().unwrap_or_else(|| self.title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(UNTITLED))
    }
    pub fn is_pinned(&self) -> bool {
        self.pinned == Some(true)
    }
    pub fn is_archived(&self) -> bool {
        self.archived == Some(true)
    }
    pub fn is_running(&self) -> bool {
        self.running == Some(true)
    }
    /// Since when a row says it's been still: none while it's at work (its spinner says that),
    /// and when it last changed once it stops, its turn's end being its last change.
    pub fn still_since(&self) -> Option<f64> {
        (!self.is_at_work()).then_some(self.updated)
    }
}

/// A project the lists show: its name where its list gives one, when its newest session changed
/// (none for one with none), and its sums as the box counts them: how many of its sessions wait on
/// you, and how many are at work (never one that waits).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Project {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What its box calls it, with or without a name of its own ([`project_name`]).
    #[serde(default, rename = "displayName", skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<f64>,
    #[serde(default, deserialize_with = "count")]
    pub asking: usize,
    #[serde(default, deserialize_with = "count")]
    pub working: usize,
    /// The first page in display order, and the size of the whole list.
    pub shown: Vec<String>,
    pub total: u64,
    /// What "Show more" adds next; none once all show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<ShowMore>,
    /// Its sessions that bots started, where the list keeps them apart ([`BY_BOTS`]).
    #[serde(default, rename = "byBots", skip_serializing_if = "Option::is_none")]
    pub by_bots: Option<ByBots>,
    /// Another of your computers' project, as the setup's list says (none: this computer's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<OnComputer>,
}

/// The sessions bots started in a project or in Chats, all of them and not only those a page shows:
/// how many, how many of them are at work, and how many have a reply you haven't read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ByBots {
    #[serde(default, deserialize_with = "count")]
    pub total: usize,
    #[serde(default, deserialize_with = "count")]
    pub working: usize,
    #[serde(default, deserialize_with = "count")]
    pub unread: usize,
}

/// What "Show more" under a project's list adds next: `count` more, asked for with `cursor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowMore {
    pub cursor: String,
    pub count: u64,
}

/// A list that isn't a project's, as its box cuts it: its first sessions in the order they show,
/// how many it has in all, and what "Show more" adds.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CutList {
    pub shown: Vec<String>,
    #[serde(default)]
    pub total: u64,
    /// When its newest session changed: its order may have, past those it shows first.
    #[serde(default)]
    pub updated: Option<f64>,
    #[serde(default)]
    pub more: Option<ShowMore>,
    /// Its sessions that bots started, where the list keeps them apart ([`BY_BOTS`]).
    #[serde(default, rename = "byBots")]
    pub by_bots: Option<ByBots>,
}

/// A list as far as a cursor shows it (`kuvo/sessions/page`): its sessions in the box's
/// order, how many it has in all, and what "Show more" adds next.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Page {
    #[serde(default)]
    pub project: String,
    pub sessions: Vec<String>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub more: Option<ShowMore>,
}

/// Whether a box pages its projects' lists.
pub const LIST_PAGES: &str = "sessions.list.pages";

/// Project `project`'s list as far as `cursor` (its `more`'s) shows it.
pub fn page_route(project: &str, cursor: &str) -> String {
    format!("kuvo/sessions/page?project={}&cursor={}", crate::paths::query_value(project), crate::paths::query_value(cursor))
}

/// The sessions bots started in `project` (or Chats), as far as `cursor` shows them: the first page
/// without one.
pub fn by_bots_route(project: &str, cursor: Option<&str>) -> String {
    let cursor = cursor.map(|cursor| format!("&cursor={}", crate::paths::query_value(cursor))).unwrap_or_default();
    format!("kuvo/sessions/page?project={}&bots=only{cursor}", crate::paths::query_value(project))
}

/// A count as the box says it; one a newer box says in a way this can't read is none, not the
/// whole list lost.
fn count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<usize, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_u64().map(|count| count as usize).unwrap_or(0))
}

/// What a session waiting on you asks, in a few words: its kind (`permission`, `question`,
/// `vault`, `other`; any other kind is shown the same way), and the box's words
/// for it, written to follow a name ("asks to run a command").
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Asks {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub summary: String,
}

/// A session waiting on you, as "Needs you" lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NeedsYou {
    pub session: String,
    #[serde(default)]
    pub asks: Asks,
}

/// Archived rows in the box's grouping and order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArchivedGroup {
    pub directory: String,
    pub title: String,
    pub kind: String,
    pub sessions: Vec<String>,
}

/// A line from the box: whole (`full`), or what changed since the line before.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Line {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub at: String,
    #[serde(rename = "archivedGroups")]
    pub archived_groups: Vec<ArchivedGroup>,
    #[serde(default)]
    pub full: Option<bool>,
    #[serde(default)]
    pub sessions: HashMap<String, Facts>,
    #[serde(default)]
    pub gone: Option<Vec<String>>,
    #[serde(default)]
    pub projects: HashMap<String, Project>,
    #[serde(default, rename = "projectOrder")]
    pub project_order: Option<Vec<String>>,
    #[serde(default, rename = "startProject", deserialize_with = "start_project")]
    pub start_project: Option<Option<String>>,
    /// The sessions waiting on you that the lists show, the one that asked last first: whole in
    /// every line.
    #[serde(default, rename = "needsYou", deserialize_with = "crate::accounts::readable")]
    pub needs_you: Vec<NeedsYou>,
    /// What the box couldn't read yet (`bridge`): its sessions are as last read.
    #[serde(default)]
    pub pending: Option<Vec<String>>,
    /// The complete unread list, even on a delta.
    #[serde(rename = "unreadSessions")]
    pub unread_sessions: Vec<UnreadTarget>,
    /// Chats as the box cuts it: whole in every line; none from a box before it did.
    #[serde(default)]
    pub chats: Option<CutList>,
}

/// An unread conversation reachable in Sessions, and the root/project where it is listed.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UnreadTarget {
    pub session: String,
    pub root: String,
    pub project: Option<String>,
    pub unread: f64,
    /// A bot started it, where the list keeps those apart ([`BY_BOTS`]).
    #[serde(default, rename = "byBot")]
    pub by_bot: bool,
}

pub const LIST_START: &str = "sessions.list.start";

/// Whether a box serves the setup-wide lists on its line.
pub const SETUP_LISTS: &str = "line.setup-lists";

/// The setup's sessions and projects, across your computers.
pub const MERGED_SESSIONS: &str = "line.merged-sessions";
/// (With a session another started only under that one, where the box says sub-sessions; an
/// earlier one reads the route without it.)
pub const MERGED_SESSIONS_ROUTE: &str = "kuvo/setup/sessions/list/events?started=under";

/// Whether the merged list says each session's sub-sessions (`subSessions`).
pub const SUB_SESSIONS: &str = "sessions.sub-sessions";

/// Whether the merged list can say only what changed: each line after the first has only the
/// sessions changed since the one before, rather than every one again.
pub const MERGED_SESSIONS_CHANGES: &str = "line.merged-sessions.changes";

/// The merged list, each line after the first with only the sessions changed.
pub const MERGED_SESSIONS_CHANGES_ROUTE: &str = "kuvo/setup/sessions/list/events?started=under&changes=rows";

/// Whether the merged list can keep the sessions bots started apart from yours: left out of the
/// projects' lists and Chats, and counted there (`byBots`).
pub const BY_BOTS: &str = "sessions.by-bots";

/// The merged list read once, as [`merged_changes_route`] follows it.
#[cfg(feature = "stand-in")]
pub(crate) fn merged_route(by_bots: bool) -> String {
    if by_bots { format!("{MERGED_SESSIONS_ROUTE}&bots=apart") } else { MERGED_SESSIONS_ROUTE.to_owned() }
}

/// The merged list a client follows, with the bots' sessions apart where its box can say them so.
pub fn merged_changes_route(by_bots: bool) -> String {
    // COMPAT(2027-06-24): a box before `sessions.by-bots` lists them among yours. Goes when every
    // supported box has it.
    if by_bots { format!("{MERGED_SESSIONS_CHANGES_ROUTE}&bots=apart") } else { MERGED_SESSIONS_CHANGES_ROUTE.to_owned() }
}

fn start_project<'de, D: serde::Deserializer<'de>>(decoder: D) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(decoder).map(Some)
}

impl Line {
    pub(crate) fn check_start(self, required: bool) -> Result<Self, crate::Error> {
        if required && (self.start_project.is_none() || self.project_order.is_none()) {
            return Err(crate::Error::BadAnswer("The session list didn’t say its project order or where a new one starts.".into()));
        }
        Ok(self)
    }
}

/// A box's list as a client keeps it, line after line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Listing {
    at: Option<String>,
    sessions: HashMap<String, Facts>,
    projects: HashMap<String, Project>,
    project_order: Option<Vec<String>>,
    start_project: Option<Option<String>>,
    needs_you: Vec<NeedsYou>,
    archived_groups: Vec<ArchivedGroup>,
    /// What it said of sessions it has let go since (deleted there, or moved away), for a row a
    /// client still holds as it goes.
    former: HashMap<String, Facts>,
    pending: Vec<String>,
    pending_computers: Vec<crate::areas::SetupComputer>,
    unread_sessions: Vec<UnreadTarget>,
    chats: Option<CutList>,
    drawn: Drawn,
}

/// The sidebar worked out from a listing, kept until its next line: every row drawn asks for it,
/// and with hundreds of projects working it out for each would take longer than drawing them.
#[derive(Debug, Clone, Default)]
struct Drawn(std::sync::OnceLock<std::sync::Arc<Sidebar>>);

/// (It says nothing the lists it's from don't.)
impl PartialEq for Drawn {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The computer and native folder from a remote project key in the merged list
/// (`<computer key>:<folder>`): split at the colon after the computer's key, never at a drive
/// letter's (`key_win:C:\Users\sam\billing` is the folder `C:\Users\sam\billing` on `key_win`; a
/// folder of this computer's, `C:\Users\sam` or `C:/Users/sam`, names no other computer).
pub fn project_elsewhere(key: &str) -> Option<(&str, &str)> {
    let (computer, directory) = key.split_once(':')?;
    let drive = computer.len() == 1 && computer.chars().all(|letter| letter.is_ascii_alphabetic());
    (absolute_folder(directory) && !computer.is_empty() && !drive && !computer.contains(['/', '\\'])).then_some((computer, directory))
}

/// Whether `folder` is a whole path on its computer: `/…` (macOS, Linux), or on Windows a drive's
/// (`C:\…`, `C:/…`) or a share's (`\\server\…`).
fn absolute_folder(folder: &str) -> bool {
    let bytes = folder.as_bytes();
    folder.starts_with('/') || folder.starts_with("\\\\") || bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/')
}

impl Listing {
    pub fn new() -> Listing {
        Listing::default()
    }

    /// Where it's at: given back as `since` to resume after a dropped stream.
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }

    /// Whether its box has said it yet.
    pub fn is_read(&self) -> bool {
        self.at.is_some()
    }

    pub fn sessions(&self) -> &HashMap<String, Facts> {
        &self.sessions
    }

    pub fn projects(&self) -> &HashMap<String, Project> {
        &self.projects
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Where a new conversation starts: a project or Chats. None before the list is read or on an older box.
    pub fn start_project(&self) -> Option<Option<&str>> {
        self.start_project.as_ref().map(Option::as_deref)
    }

    /// Every archived session, in the box's groups and order.
    pub fn archived_groups(&self) -> &[ArchivedGroup] {
        &self.archived_groups
    }

    /// The archived groups of the sessions the lists show, projects' and chats': a bot's stay with
    /// their bot.
    pub fn archived_yours(&self) -> impl Iterator<Item = &ArchivedGroup> {
        self.archived_groups.iter().filter(|group| matches!(group.kind.as_str(), "project" | "chat") && !group.sessions.is_empty())
    }

    /// "Needs you": the sessions waiting on you, in the box's order, each with what it asks.
    pub fn needs_you(&self) -> &[NeedsYou] {
        &self.needs_you
    }

    /// What the box couldn't read yet (`["bridge"]`): its sessions there are as last read.
    pub fn pending(&self) -> &[String] {
        &self.pending
    }

    /// What its box says of session `id`: as it's listed, else as it was before it was let go.
    pub fn facts(&self, id: &str) -> Option<&Facts> {
        self.sessions.get(id).or_else(|| self.former.get(id))
    }

    /// Session `id`'s sub-sessions, in the box's order.
    pub fn sub_sessions(&self, id: &str) -> &[String] {
        self.facts(id).and_then(|facts| facts.sub_sessions.as_deref()).unwrap_or_default()
    }

    /// The session `id` is a sub-session of, as the box lists them.
    pub fn lead_of(&self, id: &str) -> Option<&str> {
        self.sessions
            .iter()
            .find(|(_, facts)| facts.sub_sessions.as_ref().is_some_and(|subs| subs.iter().any(|sub| sub == id)))
            .map(|(lead, _)| lead.as_str())
    }

    /// The unread targets in the order supplied by the box.
    pub fn unread_sessions(&self) -> &[UnreadTarget] {
        &self.unread_sessions
    }

    pub fn session_unread(&self, id: &str) -> bool {
        self.unread_sessions.iter().any(|target| target.session == id)
    }

    /// The unread targets among your own sessions: those of the ones bots started are the bots' to
    /// say, where the list keeps them apart.
    pub fn unread_yours(&self) -> impl Iterator<Item = &UnreadTarget> {
        self.unread_sessions.iter().filter(|target| !target.by_bot)
    }

    /// The unread target ids under a project (or Chats, with no project key), for folded rows
    /// and the Show more row to draw against the current visible root ids.
    pub fn unread_under<'a>(&'a self, project: Option<&'a str>) -> impl Iterator<Item = &'a UnreadTarget> {
        self.unread_yours().filter(move |target| target.project.as_deref() == project)
    }

    /// COMPAT(2027-03-11): none from an older box, whose chats [`Listing::sidebar`] puts in order.
    /// Chats, as the box orders and cuts it.
    pub fn chats(&self) -> Option<&CutList> {
        self.chats.as_ref()
    }

    /// Project `key` as the box lists it.
    pub fn project(&self, key: &str) -> Option<&Project> {
        self.projects.get(key)
    }

    /// What bots started in `project` (none: Chats) and its list leaves out.
    pub fn by_bots(&self, project: Option<&str>) -> Option<ByBots> {
        match project {
            Some(key) => self.project(key)?.by_bots,
            None => self.chats()?.by_bots,
        }
    }

    /// The computer session `id` is on, where it's another of yours.
    pub fn computer_of(&self, id: &str) -> Option<&OnComputer> {
        self.facts(id)?.on.as_ref()
    }

    pub fn pending_computers(&self) -> &[crate::areas::SetupComputer] {
        &self.pending_computers
    }

    /// `line` taken in: a whole one in place of what was, else what changed. Whether anything did.
    pub fn take(&mut self, line: Line) -> bool {
        self.drawn = Drawn::default();
        let was_read = self.at.is_some();
        // (What changed, from the line's own rows: a line of a few rows doesn't copy and compare
        // every session the list holds, #5346.)
        let sessions_changed = if line.full == Some(true) {
            self.sessions != line.sessions
        } else {
            line.sessions.iter().any(|(id, facts)| self.sessions.get(id) != Some(facts))
                || line.gone.iter().flatten().any(|id| self.sessions.contains_key(id))
        };
        let projects_changed = self.projects != line.projects;
        let before = (std::mem::take(&mut self.pending), std::mem::take(&mut self.needs_you));
        let archived_changed = self.archived_groups != line.archived_groups;
        let start_changed = self.start_project != line.start_project;
        let order_changed = self.project_order != line.project_order;
        let coverage_changed = self.pending_computers != line.pending_computers;
        let unread_changed = self.unread_sessions != line.unread_sessions;
        let chats_changed = self.chats != line.chats;
        self.chats = line.chats;
        self.unread_sessions = line.unread_sessions;
        self.pending_computers = line.pending_computers;
        self.project_order = line.project_order;
        self.start_project = line.start_project;
        self.archived_groups = line.archived_groups;
        self.at = Some(line.at);
        if line.full == Some(true) {
            for (id, facts) in self.sessions.drain() {
                if !line.sessions.contains_key(&id) {
                    self.former.insert(id, facts);
                }
            }
            self.sessions = line.sessions.clone();
        } else {
            for (id, facts) in &line.sessions {
                self.sessions.insert(id.clone(), facts.clone());
            }
            for id in line.gone.iter().flatten() {
                if let Some(facts) = self.sessions.remove(id) {
                    self.former.insert(id.clone(), facts);
                }
            }
        }
        for id in line.sessions.keys() {
            self.former.remove(id);
        }
        if self.former.len() > 500 {
            self.former.clear();
        }
        self.projects = line.projects;
        self.needs_you = line.needs_you;
        self.pending = line.pending.unwrap_or_default();
        chats_changed || unread_changed || coverage_changed || archived_changed || start_changed || order_changed || !was_read || sessions_changed || projects_changed || before.0 != self.pending || before.1 != self.needs_you
    }

    /// The sidebar a client draws from it ([`sidebar`]).
    pub fn sidebar(&self) -> std::sync::Arc<Sidebar> {
        self.drawn.0.get_or_init(|| std::sync::Arc::new(sidebar_with_order(&self.sessions, &self.projects, self.project_order.as_deref()))).clone()
    }
}

/// Where a session shows in the lists: under its project, or in Chats.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Place {
    Project(String),
    Chat,
}

/// The folder a session's side panel shows: its own, but none for a chat in its computer's chats
/// folder (`chats`, where its box says that is) or one whose chats folder isn't known.
pub fn panel_folder<'a>(facts: &'a Facts, chats: Option<&str>) -> Option<&'a str> {
    let in_chats = || chats.is_none_or(|chats| Path::new(&facts.directory).starts_with(chats));
    (!facts.kind.is_chat() || !in_chats()).then_some(facts.directory.as_str())
}

/// Where `facts`' session shows: a project's session under its project, a chat in Chats, unless
/// its box says it's archived; any other kind, or one its box hasn't listed, nowhere.
pub fn place(facts: Option<&Facts>) -> Option<Place> {
    let facts = facts?;
    if facts.is_archived() {
        return None;
    }
    if facts.kind.is_project() {
        Some(Place::Project(facts.project.clone().unwrap_or_else(|| facts.directory.clone())))
    } else if facts.kind.is_chat() {
        Some(Place::Chat)
    } else {
        None
    }
}

/// What a client's sidebar shows, as the box's facts say: pinned and Chats newest first; the
/// projects by their newest session shown, those with none last, ties by name (its list's name,
/// else its folder's last part; Finder's order); each project's sessions newest first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sidebar {
    pub pinned: Vec<String>,
    pub chats: Vec<String>,
    pub projects: Vec<ProjectGroup>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectGroup {
    pub directory: String,
    pub name: String,
    pub sessions: Vec<String>,
    /// The computer it's on, where that tells it from another group of the same name.
    pub computer: Option<String>,
    /// Another computer's project (`directory` is the list's key for it, not a folder here).
    pub elsewhere: bool,
}

/// The sidebar for `sessions` and `projects` as a box lists them.
pub fn sidebar(sessions: &HashMap<String, Facts>, projects: &HashMap<String, Project>) -> Sidebar {
    sidebar_with_order(sessions, projects, None)
}

fn sidebar_with_order(sessions: &HashMap<String, Facts>, projects: &HashMap<String, Project>, order: Option<&[String]>) -> Sidebar {
    let shown: Vec<(&String, &Facts, Place)> = sessions.iter().filter_map(|(id, facts)| place(Some(facts)).map(|place| (id, facts, place))).collect();
    let newest = |mut rows: Vec<(&String, &Facts)>| -> Vec<String> {
        rows.sort_by(|a, b| b.1.updated.partial_cmp(&a.1.updated).unwrap_or(Ordering::Equal).then_with(|| a.0.cmp(b.0)));
        rows.into_iter().map(|(id, _)| id.clone()).collect()
    };
    let pinned = newest(shown.iter().filter(|(_, facts, _)| facts.is_pinned()).map(|(id, facts, _)| (*id, *facts)).collect());
    let chats = newest(shown.iter().filter(|(_, _, place)| *place == Place::Chat).map(|(id, facts, _)| (*id, *facts)).collect());

    let mut grouped: BTreeMap<String, Vec<(&String, &Facts)>> = BTreeMap::new();
    for (id, facts, place) in &shown {
        if let Place::Project(directory) = place {
            grouped.entry(directory.clone()).or_default().push((id, facts));
        }
    }
    for directory in projects.keys() {
        grouped.entry(directory.clone()).or_default();
    }
    let mut groups: Vec<(f64, ProjectGroup)> = grouped
        .into_iter()
        .map(|(directory, rows)| {
            let top = rows.iter().map(|(_, facts)| facts.updated).fold(None, |most: Option<f64>, updated| Some(most.map_or(updated, |most| most.max(updated))));
            let name = project_name(&directory, projects);
            let on = projects.get(&directory).and_then(|project| project.on.as_ref()).or_else(|| rows.first().and_then(|(_, facts)| facts.on.as_ref())).cloned();
            (top.unwrap_or(0.0), ProjectGroup { name, sessions: newest(rows), elsewhere: on.is_some(), computer: on.map(|on| on.name), directory })
        })
        .collect();
    if let Some(order) = order {
        // (Another computer's projects aren't in this one's order: after it, newest first.)
        let ranks: HashMap<&str, usize> = order.iter().enumerate().map(|(index, id)| (id.as_str(), index)).collect();
        groups.sort_by(|(left, a), (right, b)| {
            let rank = |group: &ProjectGroup| ranks.get(group.directory.as_str()).copied().unwrap_or(usize::MAX);
            rank(a).cmp(&rank(b)).then_with(|| right.partial_cmp(left).unwrap_or(Ordering::Equal)).then_with(|| finder_order(&a.name, &b.name))
        });
    } else {
        groups.sort_by(|(left, a), (right, b)| {
            right.partial_cmp(left).unwrap_or(Ordering::Equal).then_with(|| finder_order(&a.name, &b.name)).then_with(|| a.directory.cmp(&b.directory))
        });
    }
    let mut projects: Vec<ProjectGroup> = groups.into_iter().map(|(_, group)| group).collect();
    // A group names its computer only where another group has the same name.
    let mut names: HashMap<String, usize> = HashMap::new();
    for group in &projects {
        *names.entry(group.name.clone()).or_default() += 1;
    }
    for group in &mut projects {
        if names.get(&group.name).copied().unwrap_or_default() < 2 {
            group.computer = None;
        }
    }
    Sidebar { pinned, chats, projects }
}

/// What to call a project, as its box says.
/// COMPAT(2027-03-11): where it doesn't (`displayName`), by its own name, else its folder's.
pub fn project_name(directory: &str, projects: &HashMap<String, Project>) -> String {
    if let Some(name) = projects.get(directory).and_then(|project| project.display_name.clone().or_else(|| project.name.clone())) {
        return name;
    }
    let trimmed = directory.trim_end_matches('/');
    trimmed.rsplit('/').next().filter(|last| !last.is_empty()).unwrap_or(directory).to_owned()
}

/// Finder's order for names: case-insensitive, numbers by their value ("web2" before "web10").
pub(crate) fn finder_order(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(digit) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(digit);
                        chars.next();
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (x, y) = (number(&mut left), number(&mut right));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                left.next();
                right.next();
            }
        }
    }
}

#[cfg(test)]
mod project_key_tests {
    use super::project_elsewhere;

    /// Another computer's project key, with a macOS or Linux folder and with a Windows one: split
    /// at the colon after its computer's key, never at a drive letter's (#5347).
    #[test]
    fn another_computers_project_key_splits_after_its_key_never_at_a_drive_letter() {
        assert_eq!(project_elsewhere("key_devbox:/home/sam/billing"), Some(("key_devbox", "/home/sam/billing")));
        assert_eq!(project_elsewhere(r"key_win:C:\Users\sam\billing"), Some(("key_win", r"C:\Users\sam\billing")));
        assert_eq!(project_elsewhere("key_win:D:/work/api"), Some(("key_win", "D:/work/api")));
        assert_eq!(project_elsewhere(r"key_win:\\nas\projects\site"), Some(("key_win", r"\\nas\projects\site")));
        assert_eq!(project_elsewhere("key_mac:/Users/sam/a:b"), Some(("key_mac", "/Users/sam/a:b")), "a colon in the folder stays in it");
    }

    /// This computer's own folders are no other computer's: Unix and Windows paths, colons and all.
    #[test]
    fn this_computers_folder_names_no_other_computer() {
        for folder in ["/Users/sam/website", "/Users/sam/a:b", r"C:\Users\sam\billing", "C:/Users/sam/billing", r"\\nas\projects\site", "relative:thing", ""] {
            assert_eq!(project_elsewhere(folder), None, "{folder}");
        }
    }
}

#[cfg(test)]
mod shown_tests {
    use super::*;
    use serde_json::json;

    fn line(more: serde_json::Value) -> Line {
        let mut line = json!({
            "at": "1", "full": true, "archivedGroups": [], "unreadSessions": [],
            "sessions": { "ses_a": { "kind": "chat", "directory": "/chats", "updated": 1 }, "ses_b": { "kind": "chat", "directory": "/chats", "updated": 2, "title": "Plan" } },
            "projects": { "/work/garden": { "shown": [], "total": 0, "asking": 0, "working": 0 } },
        });
        for (field, value) in more.as_object().unwrap() {
            line[field] = value.clone();
        }
        serde_json::from_value(line).expect("the line reads")
    }

    /// What to call a row is its box's to say; its own title stays none, so it can still be named.
    #[test]
    fn a_row_is_called_what_its_box_says_and_keeps_its_own_title() {
        let mut listing = Listing::new();
        listing.take(line(json!({
            "sessions": { "ses_a": { "kind": "chat", "directory": "/chats", "updated": 1, "displayTitle": "Untitled there" } },
            "projects": { "/work/garden": { "shown": [], "total": 0, "asking": 0, "working": 0, "displayName": "The garden" } },
        })));
        let facts = listing.facts("ses_a").unwrap();
        assert_eq!((facts.shown_title(), facts.title.as_deref()), ("Untitled there", None));
        assert_eq!(project_name("/work/garden", listing.projects()), "The garden");
        assert_eq!(listing.project("/work/garden").unwrap().name, None);
        assert_eq!(listing.named("untitled there"), ["ses_a"], "the search finds it by those words");
    }

    /// A box before it said them: named as they always were, with its chats put in order here.
    #[test]
    fn an_older_boxs_rows_and_chats_read_as_they_did() {
        let mut listing = Listing::new();
        listing.take(line(json!({})));
        assert_eq!(listing.facts("ses_a").unwrap().shown_title(), "New Session");
        assert_eq!(listing.facts("ses_b").unwrap().shown_title(), "Plan");
        assert_eq!(project_name("/work/garden", listing.projects()), "garden");
        assert_eq!(listing.chats(), None);
        assert_eq!(listing.sidebar().chats, ["ses_b", "ses_a"]);
    }

    /// Chats is the box's, in its order; a line that changes it alone is a change.
    #[test]
    fn chats_are_the_boxs_and_a_change_of_them_alone_is_told() {
        let cut = |shown: serde_json::Value, total: u64| line(json!({ "chats": { "shown": shown, "total": total, "more": { "cursor": "m5000.0", "count": 1 } } }));
        let mut listing = Listing::new();
        assert!(listing.take(cut(json!(["ses_a"]), 2)));
        assert_eq!(listing.chats().unwrap().shown, ["ses_a"]);
        assert_eq!(listing.chats().unwrap().more.as_ref().map(|more| more.count), Some(1));
        assert!(!listing.take(cut(json!(["ses_a"]), 2)));
        assert!(listing.take(cut(json!(["ses_b"]), 2)));
        let none = line(json!({ "sessions": {}, "chats": { "shown": [], "total": 0 } }));
        listing.take(none);
        assert!(listing.chats().unwrap().shown.is_empty(), "none is a list too");
    }
}

#[cfg(test)]
mod pull_tests {
    use super::*;

    fn facts(pull: serde_json::Value) -> Facts {
        serde_json::from_value(serde_json::json!({ "kind": "project", "directory": "/work/api", "updated": 1.0, "pull": pull })).expect("the row reads")
    }

    #[test]
    fn a_pull_request_reads_with_the_computers_state_and_words() {
        let pull = facts(serde_json::json!({ "number": 318, "display": { "state": "changes-requested", "words": "Changes requested by dana", "also": ["2 of 7 checks failing"] } })).pull.expect("a pull request");
        let display = pull.display.expect("its display");
        assert_eq!((display.state, display.words.as_str(), display.also.len()), (PullState::ChangesRequested, "Changes requested by dana", 1));
    }

    #[test]
    fn a_state_a_newer_computer_names_reads_as_unknown_and_an_older_one_sends_none() {
        let newer = facts(serde_json::json!({ "number": 1, "display": { "state": "parked", "words": "Parked" } })).pull.and_then(|pull| pull.display);
        assert_eq!(newer.map(|display| display.state), Some(PullState::Unknown));
        assert_eq!(facts(serde_json::json!({ "number": 1 })).pull.and_then(|pull| pull.display), None);
    }

    #[test]
    fn a_pull_request_that_cant_be_read_is_left_out_and_the_row_stays() {
        assert_eq!(facts(serde_json::json!({ "title": "no number" })).pull, None);
        assert_eq!(facts(serde_json::json!({ "number": 4, "display": { "state": "draft" } })).pull.and_then(|pull| pull.display), None);
    }
}
