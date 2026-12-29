//! What a conversation waits on you for (PROTOCOL.md, "A conversation's asks", `sessions.asks`):
//! permissions and the agent's questions, its subagents' too, and what the box asks you itself
//! (something from the vault), each worded by the box, and answering them. A client draws an ask as the box says it and sends back the answer picked.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::{Error, Refusal, Result};
use crate::follow::{Follow, Followed, follow_lines};
use crate::paths;
use crate::transport::Request;

/// The asks waiting, oldest first. Each is read on its own: one this client can't read (a newer
/// kind, or one missing a field) is [`Ask::Unknown`], and the rest still show.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Asks {
    pub asks: Vec<Ask>,
    /// Why some of them couldn't be read, in the box's words: `asks` isn't all there is.
    pub unreadable: Option<String>,
    /// What its agents did at once that can be taken back.
    pub undos: Vec<TakesBack>,
}

/// Something an agent did at once that can be taken back (`Answer::undo` on its id).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TakesBack {
    pub id: String,
    /// It can't any more: what its line says instead ("Job was changed again since").
    #[serde(default)]
    pub past: Option<String>,
    /// The person said no to what it offered (`past` says so): the button that takes that back.
    #[serde(default)]
    pub undo: Option<String>,
}

impl<'de> Deserialize<'de> for Asks {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            asks: Vec<Value>,
            #[serde(default)]
            unreadable: Option<String>,
            #[serde(default)]
            undos: Vec<TakesBack>,
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(Asks { asks: raw.asks.into_iter().map(|ask| serde_json::from_value(ask).unwrap_or(Ask::Unknown)).collect(), unreadable: raw.unreadable, undos: raw.undos })
    }
}

/// One ask, as the box words it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Ask {
    /// The project question comes from the folder's own stream, never a session's agent.
    #[serde(skip)]
    Project { id: String, shown: Box<Shown> },
    Permission(Permission),
    Question(Question),
    /// Private sign-in fields share the question layout and never have saved drafts.
    Browser(#[serde(deserialize_with = "browser_fields")] Question),
    Vault(Vault),
    Elicitation(Integration),
    /// Anything else it waits on you for (a form a card can't take, an MCP server's), answered where
    /// it was asked; `dismiss`: whether it can be put away unanswered from here; `of`: where it is
    /// among the asks, in its box's words.
    Other {
        id: String,
        session: String,
        title: String,
        message: String,
        dismiss: bool,
        #[serde(default)]
        of: Option<String>,
        #[serde(default)]
        group: Option<String>,
        /// Asked by a tool that went on: its answer will arrive as a message.
        #[serde(default)]
        posted: bool,
        /// What an agent proposes (`sessions.asks.proposals`): the card to draw instead of
        /// `message`. None where this client can't read it, whose `message` then says so.
        #[serde(default, deserialize_with = "proposal_read")]
        proposal: Option<Box<Proposal>>,
        #[serde(default, deserialize_with = "shown_read")]
        shown: Option<Box<Shown>>,
    },
    /// A kind this client doesn't know yet (a newer box's): left out, the rest still read.
    #[serde(other)]
    Unknown,
}

/// What every ask says in the same way, as its box words it: a card is drawn from this alone, but
/// for what's special to its kind (a command, fields, answers to pick).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Shown {
    pub title: String,
    /// Who asks and why, or what it is, under the title.
    #[serde(default)]
    pub line: Option<String>,
    /// The asker's own words for why, whether or not `line` has them already ([`Shown::reason`]).
    #[serde(default)]
    pub why: Option<String>,
    /// How to draw the card. An unknown subject gets the plain icon and the usual actions.
    pub about: String,
    /// Something stands still until it's answered.
    pub waits: bool,
    /// Since when it waits (ms).
    #[serde(default)]
    pub at: Option<f64>,
    #[serde(default)]
    pub from: Option<From>,
    /// The session it's asked in, where that isn't the conversation it shows in.
    #[serde(default, rename = "in")]
    pub place: Option<Place>,
    /// What an answer does, or where it goes.
    #[serde(default)]
    pub note: Option<String>,
    /// When it ends by itself (ms).
    #[serde(default)]
    pub until: Option<f64>,
    /// The page of its computer's browser it's about, while that's open.
    #[serde(default)]
    pub page: Option<String>,
    /// Its buttons, where it has no choices of its own.
    #[serde(default)]
    pub yes: Option<String>,
    #[serde(default)]
    pub no: Option<String>,
}

impl Shown {
    /// The asker's reason, where the card's line doesn't say it already.
    pub fn reason(&self) -> Option<&str> {
        let why = self.why.as_deref().map(str::trim).filter(|why| !why.is_empty())?;
        (!self.line.as_deref().is_some_and(|line| line.contains(why))).then_some(why)
    }
}

/// A session, by its id and its title.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Place {
    pub session: String,
    pub title: String,
}

/// Who asks: a bot, or the coding agent `provider` is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct From {
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub bot: Option<String>,
}

/// (One this client can't read is as good as none: the ask still shows.)
fn shown_read<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<Box<Shown>>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

/// Something an agent proposes, which the person's answer on its card makes so: what it is, what
/// it would be, and what its buttons say.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    /// What it's about ("skill"): only for its icon.
    pub kind: String,
    /// What's shown, sent back with the answer: one to something older is refused.
    pub version: String,
    #[serde(default)]
    pub line: Option<String>,
    /// Goes ahead; none where it can't any more.
    #[serde(default)]
    pub accept: Option<String>,
    /// Where `accept` leads instead of answering ("service:linear"): the person does it there.
    #[serde(default)]
    pub goes: Option<String>,
    #[serde(default)]
    pub reject: Option<String>,
    /// Shows all of the texts to change, where only what differs is shown first.
    #[serde(default)]
    pub edit: Option<String>,
    /// There's nothing to answer until the person changes a text; what's said then.
    #[serde(default)]
    pub by_hand: Option<String>,
    #[serde(default)]
    pub destructive: bool,
    /// What to know before saying yes.
    #[serde(default)]
    pub warning: Option<String>,
    /// What has changed since it was proposed.
    #[serde(default)]
    pub note: Option<String>,
    /// The face of the bot it's about.
    #[serde(default, deserialize_with = "look_read")]
    pub look: Option<crate::areas::Look>,
    /// Why there's no yes just now ("Chief is reading your message"): it may be another in a moment.
    #[serde(default)]
    pub holds: Option<String>,
    pub changes: Vec<Proposed>,
    /// Several things it proposes together: these are drawn, not `changes`, which say the same to
    /// an app from before them.
    #[serde(default)]
    pub rows: Vec<ProposedRow>,
    /// `accept` for one of the rows, for two, and so on, as some are left out.
    #[serde(default)]
    pub accepts: Vec<String>,
}

/// One of several things proposed together, or what came of it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ProposedRow {
    pub id: String,
    pub title: String,
    #[serde(default, deserialize_with = "look_read")]
    pub look: Option<crate::areas::Look>,
    /// The start of what it would do.
    #[serde(default)]
    pub words: Option<String>,
    #[serde(default)]
    pub small: Option<String>,
    /// Whether it's in, where the person can leave it out.
    #[serde(default)]
    pub picked: Option<bool>,
    #[serde(default)]
    pub made: bool,
    /// Why it can't be, or couldn't.
    #[serde(default)]
    pub failed: Option<String>,
    #[serde(default)]
    pub open: Option<String>,
    #[serde(default)]
    pub changes: Vec<Proposed>,
}

impl Proposal {
    /// Which proposal it is, whatever has changed around it since.
    pub fn revision(&self) -> &str {
        self.version.split('.').next().unwrap_or_default()
    }

    /// All it sets, each by the key its text is sent back with.
    pub fn texts(&self) -> Vec<Proposed> {
        if self.rows.is_empty() { return self.changes.clone(); }
        self.rows.iter().flat_map(|row| self.of_row(&row.id)).flat_map(|row| row.changes).collect()
    }

    /// One of its rows, as a card of its own shows it.
    pub fn of_row(&self, id: &str) -> Option<Proposal> {
        let row = self.rows.iter().find(|row| row.id == id)?;
        let changes = row.changes.iter().map(|change| Proposed { key: format!("{id}/{}", change.key), ..change.clone() }).collect();
        Some(Proposal { changes, look: row.look.clone(), note: row.failed.clone(), warning: None, rows: Vec::new(), ..self.clone() })
    }
}

/// One thing a proposal sets.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Proposed {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub style: ProposedStyle,
    #[serde(default)]
    pub was: Option<String>,
    #[serde(default)]
    pub now: Option<String>,
    #[serde(default)]
    pub patch: Option<String>,
    #[serde(default)]
    pub editable: bool,
    /// It stays as it is: shown only with all of the texts.
    #[serde(default)]
    pub same: bool,
    /// It's this bot's (its part of a split), drawn with its face.
    #[serde(default)]
    pub bot: Option<String>,
    /// Under what it says ("After Mira").
    #[serde(default)]
    pub small: Option<String>,
    /// It's one fact on a line, said whole by `now`, and this is what about ("time"): only for its
    /// icon. A word this app doesn't know draws the plain one.
    #[serde(default)]
    pub fact: Option<String>,
    /// Shown once Details is pressed.
    #[serde(default)]
    pub more: bool,
    /// It's different from what the card said before.
    #[serde(default)]
    pub changed: bool,
    /// How many of its lines show until the rest is asked for.
    #[serde(default)]
    pub first: Option<usize>,
    /// All of it, line by line, with what came and went marked in its words.
    #[serde(default)]
    pub marked: Vec<MarkedLine>,
}

/// A line of a text that changed: as it is, all of it new or gone, or changed within.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MarkedLine {
    Same { text: String },
    Added { text: String },
    Removed { text: String },
    Changed { runs: Vec<MarkedRun> },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MarkedRun {
    #[serde(rename = "t")]
    pub mark: Mark,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Mark {
    #[serde(rename = " ")]
    Same,
    #[serde(rename = "+")]
    Added,
    #[serde(rename = "-")]
    Removed,
}

impl MarkedLine {
    pub fn is_same(&self) -> bool {
        matches!(self, MarkedLine::Same { .. })
    }

    /// Its words and how each is marked.
    pub fn runs(&self) -> Vec<(Mark, &str)> {
        match self {
            MarkedLine::Same { text } => vec![(Mark::Same, text)],
            MarkedLine::Added { text } => vec![(Mark::Added, text)],
            MarkedLine::Removed { text } => vec![(Mark::Removed, text)],
            MarkedLine::Changed { runs } => runs.iter().map(|run| (run.mark, run.text.as_str())).collect(),
        }
    }

    /// The line without what's marked `gone` (`Removed`: after the change, `Added`: before it);
    /// none where all of it is.
    pub fn without(&self, gone: Mark) -> Option<String> {
        let runs = self.runs();
        (!runs.iter().all(|(mark, _)| *mark == gone)).then(|| runs.into_iter().filter(|(mark, _)| *mark != gone).map(|(_, text)| text).collect())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProposedStyle {
    /// The card's own title.
    Title,
    Text,
    Markdown,
    /// `patch`, the lines that differ.
    Diff,
    /// A short value, and how a newer box's is drawn.
    #[default]
    #[serde(other)]
    Line,
}

/// A proposal once it's answered, as its conversation keeps it (`kuvo.proposal` on the answer).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ProposalRecord {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub changes: Vec<Proposed>,
    /// What came of it ("Added. …", "Not added").
    pub words: String,
    /// What it opens ("skill:release-checklist").
    #[serde(default)]
    pub open: Option<String>,
    /// Turned down: the button that opens it again.
    #[serde(default)]
    pub again: Option<String>,
    /// Done at once: the button that takes it back.
    #[serde(default)]
    pub undo: Option<String>,
    /// It's only offered: the button that shows it on a card (`undo` is then the no).
    #[serde(default)]
    pub show: Option<String>,
    /// It was taken back: what its line says from then on.
    #[serde(default)]
    pub undone: bool,
    /// Done at once (ms).
    #[serde(default)]
    pub at: Option<f64>,
    /// The face of the bot it's about.
    #[serde(default, deserialize_with = "look_read")]
    pub look: Option<crate::areas::Look>,
    /// The several things one yes made, each to open.
    #[serde(default)]
    pub rows: Vec<ProposedRow>,
}

impl ProposalRecord {
    /// The change of a bot's job it says, which is one line that opens in the side panel.
    pub fn job(&self) -> Option<&Proposed> {
        self.changes.iter().find(|change| self.kind == "bot" && change.key == "job" && !change.editable)
    }
}

fn look_read<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<crate::areas::Look>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

fn proposal_read<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<Box<Proposal>>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

impl Ask {
    pub fn id(&self) -> &str {
        match self {
            Ask::Permission(permission) => &permission.id,
            Ask::Question(question) | Ask::Browser(question) => &question.id,
            Ask::Vault(vault) => &vault.id,
            Ask::Elicitation(request) => &request.id,
            Ask::Other { id, .. } | Ask::Project { id, .. } => id,
            Ask::Unknown => "",
        }
    }

    /// Where it is among the conversation's asks, in its box's words ("2 of 3", #5617): none
    /// where it's alone.
    pub fn of(&self) -> Option<&str> {
        match self {
            Ask::Permission(permission) => permission.of.as_deref(),
            Ask::Question(question) | Ask::Browser(question) => question.of.as_deref(),
            Ask::Vault(vault) => vault.of.as_deref(),
            Ask::Elicitation(request) => request.of.as_deref(),
            Ask::Other { of, .. } => of.as_deref(),
            Ask::Project { .. } | Ask::Unknown => None,
        }
    }

    /// The group chat whose turn asks it, if any.
    pub fn group(&self) -> Option<&str> {
        match self {
            Ask::Permission(permission) => permission.group.as_deref(),
            Ask::Question(question) | Ask::Browser(question) => question.group.as_deref(),
            Ask::Vault(vault) => vault.group.as_deref(),
            Ask::Elicitation(request) => request.group.as_deref(),
            Ask::Other { group, .. } => group.as_deref(),
            Ask::Project { .. } | Ask::Unknown => None,
        }
    }

    /// How its card says it.
    pub fn shown(&self) -> Shown {
        let told = match self {
            Ask::Project { shown, .. } => return *shown.clone(),
            Ask::Permission(permission) => &permission.shown,
            Ask::Question(question) | Ask::Browser(question) => &question.shown,
            Ask::Vault(vault) => &vault.shown,
            Ask::Elicitation(request) => &request.shown,
            Ask::Other { shown, .. } => shown,
            Ask::Unknown => &None,
        };
        told.as_deref().cloned().unwrap_or_else(|| self.shown_before())
    }

    /// The same, of what a box from before `shown` says.
    // COMPAT(2027-03-11): goes with the app's other old-box fallbacks.
    fn shown_before(&self) -> Shown {
        let of = |title: &str, line: Option<&String>, about: &str, waits: bool| Shown { title: title.to_owned(), line: line.cloned(), about: about.to_owned(), waits, ..Shown::default() };
        let buttons = |shown: Shown, no: &str, yes: &str| Shown { no: Some(no.to_owned()), yes: Some(yes.to_owned()), ..shown };
        match self {
            Ask::Permission(permission) => {
                let about = if permission.command.is_some() {
                    "command"
                } else if !permission.files.is_empty() {
                    "files"
                } else if permission.folder.is_some() || permission.posted {
                    "folder"
                } else {
                    "permission"
                };
                of(&permission.title, permission.message.as_ref(), about, !permission.posted)
            }
            Ask::Question(question) => {
                let shown = match question.questions.as_slice() {
                    [asked] => of(&asked.question, asked.title.as_ref().or(Some(&question.title)), "question", !question.posted),
                    several => of(&format!("{} questions", several.len()), None, "question", !question.posted),
                };
                buttons(shown, "Skip", "Answer")
            }
            Ask::Browser(question) => buttons(of(&question.title, None, "page", true), "I Can’t Now", "Enter"),
            Ask::Vault(vault) => {
                let title = vault.suggested_title.as_ref().unwrap_or(&vault.title);
                Shown { note: vault.note.clone(), ..of(title, vault.message.as_ref(), "vault", !vault.posted) }
            }
            Ask::Elicitation(request) => {
                let link = matches!(request.request, IntegrationRequest::Url { .. });
                let shown = of(&request.title, Some(&request.message), "integration", true);
                if link { buttons(shown, "Don’t Open", "Open Link") } else { buttons(shown, "Don’t Send", "Send") }
            }
            Ask::Other { title, message, posted, proposal, .. } => match proposal {
                Some(proposal) => of(title, proposal.line.as_ref(), if proposal.destructive { "delete" } else { &proposal.kind }, !posted),
                None => Shown { no: Some("Don’t Answer".into()), ..of(title, Some(message), "other", !posted) },
            },
            Ask::Project { shown, .. } => *shown.clone(),
            Ask::Unknown => Shown::default(),
        }
    }

    /// The answers its keys give, as its box marks them (#5617); none
    /// for an ask that has none.
    pub fn keys(&self) -> Option<&Keys> {
        match self {
            Ask::Permission(permission) => permission.keys.as_ref(),
            Ask::Vault(vault) => vault.keys.as_ref(),
            _ => None,
        }
    }
}

pub use kuvo_protocol::elicitation::{Input, Kind, sign_in_address};

/// An integration the owner has allowed this client to answer. Unsupported
/// schemas and links arrive as Ask::Other and never reach the form controls.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Integration {
    pub id: String,
    pub session: String,
    pub title: String,
    pub message: String,
    pub dismiss: bool,
    pub of: Option<String>,
    pub group: Option<String>,
    #[serde(default, deserialize_with = "shown_read")]
    pub shown: Option<Box<Shown>>,
    #[serde(flatten)]
    pub request: IntegrationRequest,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum IntegrationRequest {
    Form { fields: Vec<Input> },
    Url { url: String },
}

/// The answers a card's keys give, each one of its choices' `answer` (#5617): Return's, and
/// Escape's. None where a key gives none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Keys {
    #[serde(default, rename = "return")]
    pub enter: Option<String>,
    #[serde(default)]
    pub escape: Option<String>,
}

impl Keys {
    /// The answer `key` (`enter`, `escape`) gives.
    pub fn of(&self, key: &str) -> Option<&str> {
        match key {
            "enter" => self.enter.as_deref(),
            "escape" => self.escape.as_deref(),
            _ => None,
        }
    }
}

/// A permission: what the card's title says, the engine's words, the whole command line it would
/// run, the changes it would make, what it covers, and its answers in their order.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Permission {
    pub id: String,
    pub session: String,
    pub title: String,
    pub message: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub files: Vec<Changes>,
    #[serde(default)]
    pub resources: Vec<String>,
    pub choices: Vec<Choice>,
    /// Asked by a tool that went on: its answer will arrive as a message.
    #[serde(default)]
    pub posted: bool,
    /// A folder to pick with the answer, filled in with the one to offer.
    #[serde(default)]
    pub folder: Option<FolderAsked>,
    #[serde(default)]
    pub keys: Option<Keys>,
    #[serde(default)]
    pub of: Option<String>,
    /// The group chat whose turn asks it (its id), where one does: shown and answered there too.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default, deserialize_with = "shown_read")]
    pub shown: Option<Box<Shown>>,
}

/// The folder a permission asks for: what it's for, and the one offered (a full path there).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FolderAsked {
    pub label: String,
    pub path: String,
}

/// A file a permission would change: its patch, as a step's changes are kept.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Changes {
    pub file: String,
    pub patch: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: Option<String>,
}

/// One answer an ask offers: `once`, `always`, `reject`, or `instead` (Don't Allow, with your
/// words, which opens a line for them: its `placeholder`). `named`: what Always names, shown as
/// code after its title, and `after`, words after that; `help`: what it does whole (its hover
/// text); `spoken`: as a screen reader says it. `item`: the vault's item it gives, sent with the
/// answer. `confirm`: it makes a grant, which a client makes sure is you first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choice {
    pub answer: String,
    pub title: String,
    pub named: Option<String>,
    pub placeholder: Option<String>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub spoken: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub confirm: bool,
}

/// What the agent asks of the vault: to use an item (`need` "use") or an item it needs ("item"),
/// its words, the site it's for, why nothing can be given here (`note`), and its answers.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Vault {
    pub id: String,
    pub session: String,
    pub need: String,
    #[serde(default)]
    pub posted: bool,
    #[serde(rename = "suggestedItem")]
    pub suggested_item: Option<String>,
    #[serde(rename = "suggestedTitle")]
    pub suggested_title: Option<String>,
    pub title: String,
    pub message: Option<String>,
    pub site: Option<String>,
    pub note: Option<String>,
    #[serde(rename = "addApiKey")]
    pub add_api_key: Option<AddApiKey>,
    #[serde(rename = "addItem")]
    pub add_item: Option<AddItem>,
    #[serde(rename = "saveItem")]
    pub save_item: Option<AddItem>,
    #[serde(rename = "saveConflict")]
    pub save_conflict: Option<SaveConflict>,
    pub choices: Vec<Choice>,
    /// The command it would run with them (`vault_run`), whole.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub keys: Option<Keys>,
    #[serde(default)]
    pub of: Option<String>,
    /// The group chat whose turn asks it (its id), where one does: shown and answered there too.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default, deserialize_with = "shown_read")]
    pub shown: Option<Box<Shown>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind { ApiKey, SignIn, SshKey, File, Note }

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddItem {
    pub form: AddApiKey,
    pub kind: ItemKind,
    pub site_label: Option<String>,
    pub username_label: Option<String>,
}

impl Vault {
    pub fn entry(&self) -> Option<AddItem> {
        self.save_item.clone().or_else(|| self.add_item.clone()).or_else(|| self.add_api_key.clone().map(|form| AddItem {
            form, kind: ItemKind::ApiKey, site_label: None, username_label: None,
        }))
    }
}

/// A name something else in the Vault has, and what can be done about it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConflict {
    pub name: String,
    pub notice: String,
    /// The free name Keep Both saves it under.
    pub copy: String,
    pub keep_both: String,
    /// The version Replace takes the place of, where it can be replaced.
    pub replace: Option<String>,
    pub replace_title: String,
}

pub enum SaveError {
    /// It isn't saved, or that couldn't be confirmed.
    Failed(String),
    /// It's saved, but whoever asked couldn't be told.
    Untold(String),
    /// Nothing's saved: the name is something else's.
    Taken(SaveConflict),
}

pub enum SaveMode {
    /// Saved, and given to the one that asked, once.
    GiveOnce,
    /// Saved, and given to nobody.
    Save,
    /// The same, in place of this version of an item.
    Replace(String),
}

/// Input from the open card. Never part of an ask reply or a draft.
pub struct NewItem {
    pub mode: SaveMode,
    pub name: String,
    pub value: String,
    pub site: Option<String>,
    pub username: Option<String>,
}

/// The box offers this action only after checking the requested kind. Never carries a secret.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddApiKey {
    pub name: String,
    pub title: String,
    pub placeholder: String,
    pub save_as: String,
    pub rename: String,
    pub done: String,
    pub only_here: bool,
    pub storage: String,
    pub save: String,
    pub save_failed: String,
    pub answer_failed: String,
}

// A missing masking instruction must never turn a password into visible text.
fn browser_fields<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Question, D::Error> {
    let card = Question::deserialize(deserializer)?;
    if card.questions.iter().any(|field| field.masked.is_none()) {
        return Err(serde::de::Error::missing_field("masked"));
    }
    Ok(card)
}

/// The agent's questions or the browser's sign-in fields.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Question {
    pub id: String,
    pub session: String,
    pub title: String,
    pub questions: Vec<Asked>,
    /// Its answer will arrive as a message. Older computers omit this.
    #[serde(default)]
    pub posted: bool,
    #[serde(default)]
    pub of: Option<String>,
    /// The group chat whose turn asks it (its id), where one does: shown and answered there too.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default, deserialize_with = "shown_read")]
    pub shown: Option<Box<Shown>>,
}

/// One of a question's: what it asks, its choices, whether it takes several, words of your own,
/// and whether it must be answered.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Asked {
    pub key: String,
    /// Only browser fields specify masking. Neither kind is saved as a draft.
    #[serde(default)]
    pub masked: Option<bool>,
    pub title: Option<String>,
    pub question: String,
    #[serde(default)]
    pub options: Vec<Choose>,
    pub multiple: bool,
    pub custom: bool,
    pub required: bool,
    /// The answer you gave, where it's shown again to change.
    #[serde(default)]
    pub picked: Option<String>,
    /// Where it is among its ask's questions, in its box's words ("Question 2 of 3", #5617): none
    /// where it's alone.
    #[serde(default)]
    pub of: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choose {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

/// An answer, as the box takes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Answer {
    /// A permission's: `once`, `always` or `reject`; `instead` with your words. The box's own asks'
    /// the same, with the vault's item a choice gives.
    Permission {
        answer: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        item: Option<String>,
        /// The folder picked on its card, where it asks for one.
        #[serde(skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    /// A question's answers, by each question's key: a choice's value, your words, or several.
    Questions { answers: serde_json::Map<String, Value> },
    Integration {
        answer: Decision,
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<serde_json::Map<String, Value>>,
    },
    /// A question put away unanswered.
    Dismiss { dismiss: bool },
    /// A proposal's `once` or `reject`, to the `version` shown, with the texts the person changed.
    Proposal {
        answer: &'static str,
        version: String,
        #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
        edited: serde_json::Map<String, Value>,
        /// The rows it's for, where there are some.
        #[serde(skip_serializing_if = "Option::is_none")]
        picked: Option<Vec<String>>,
    },
    /// One turned down, opened again; or one done at once, taken back.
    Again { answer: &'static str },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Accept,
    Decline,
}

impl Answer {
    pub fn permission(answer: &str, message: Option<String>) -> Answer {
        Answer::Permission { answer: answer.to_owned(), message, item: None, folder: None }
    }

    /// One of the choices an ask offers, as it is (with the item it gives).
    pub fn choice(choice: &Choice) -> Answer {
        Answer::Permission { answer: choice.answer.clone(), message: None, item: choice.item.clone(), folder: None }
    }

    /// With the folder picked on its card.
    pub fn in_folder(self, picked: String) -> Answer {
        match self {
            Answer::Permission { answer, message, item, .. } => Answer::Permission { answer, message, item, folder: Some(picked) },
            other => other,
        }
    }

    /// A proposal goes ahead as it's shown, with the texts changed on its card.
    /// `picked`: which of its rows, where it has some.
    pub fn accept(version: &str, edited: serde_json::Map<String, Value>, picked: Option<Vec<String>>) -> Answer {
        Answer::Proposal { answer: "once", version: version.to_owned(), edited, picked }
    }

    /// Not now.
    pub fn turn_down(version: &str) -> Answer {
        Answer::Proposal { answer: "reject", version: version.to_owned(), edited: Default::default(), picked: None }
    }

    pub fn again() -> Answer {
        Answer::Again { answer: "again" }
    }

    /// Takes back what was done at once.
    pub fn undo() -> Answer {
        Answer::Again { answer: "undo" }
    }

    /// Puts what an agent only offered on a card.
    pub fn show() -> Answer {
        Answer::Again { answer: "show" }
    }

    pub fn dismiss() -> Answer {
        Answer::Dismiss { dismiss: true }
    }

    /// Each question's answer: one value, or several for one that takes several.
    pub fn questions(answers: impl IntoIterator<Item = (String, Vec<String>, bool)>) -> Answer {
        let answers = answers.into_iter().map(|(key, values, multiple)| (key, if multiple { json!(values) } else { json!(values.into_iter().next().unwrap_or_default()) })).collect();
        Answer::Questions { answers }
    }
}

/// Where a conversation's asks are.
pub fn route(session: &str) -> String {
    format!("kuvo/sessions/{}/asks", paths::segment(session))
}

impl BoxClient {
    /// What `session` waits on you for now.
    pub fn asks(&self, session: &str) -> Result<Asks> {
        self.get(&route(session))
    }

    /// Follows `session`'s asks: those now, and again as they change.
    pub fn follow_asks(&self, session: &str) -> Follow<Followed<Asks>> {
        follow_lines(self, format!("{}/events", route(session)))
    }

    /// Follow another computer's asks through this box's line.
    pub fn follow_peer_asks(&self, session: &str, computer: &str) -> Follow<Followed<Asks>> {
        follow_lines(self, crate::messages::peer_route(computer, session, "asks/events"))
    }

    /// A session can be on a peer. Only the local Vault may take the value, and
    /// only with support for an explicit empty grant list (never retry without it).
    pub fn local_vault(&self) -> Option<BoxClient> {
        let local = self.setup_reader();
        local.here().then_some(local)
    }

    /// Reserve the request at its owner before handing the item to this computer.
    /// The owner sees only a ticket and the saved item's identity, never the value.
    pub fn save_requested_item(&self, session: &str, ask: &str, entry: AddItem, input: NewItem) -> std::result::Result<(), SaveError> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let offer = entry.form;
        let NewItem { name, value, site, username, mode } = input;
        let save = !matches!(mode, SaveMode::GiveOnce);
        let feature = if save { crate::vault::REQUEST_SAVE } else { crate::vault::REQUEST_KEY };
        #[derive(Deserialize)]
        struct Saved { item: Item, revision: Option<String> }
        #[derive(Deserialize)]
        struct Item { id: String, changed: u64 }

        let Some(local) = self.local_vault() else { return Err(SaveError::Failed(offer.save_failed)) };
        match local.has_feature(feature) {
            Ok(true) => {}
            Ok(false) if save => return Err(SaveError::Failed("Nothing was saved: Kuvo on this computer has to finish updating first.".into())),
            _ => return Err(SaveError::Failed(offer.save_failed)),
        }
        // (A refusal says why, like what's wrong with a pasted key, and never repeats the value.)
        let refused = |refusal: Refusal, unsaid: &str| SaveError::Failed(if refusal.has_words() { refusal.message } else { unsaid.to_owned() });
        let path = format!("kuvo/vault/asks/{}", paths::segment(ask));
        let ticket = Self::new_id();
        let action = |answer: &str| json!({"answer":answer, "ticket":ticket, "session":session});
        let release = || { let _ = self.send(&Request::post(&path, action("releaseKey"))); };
        let mut reserve = action(if save { "reserveSave" } else { "reserveKey" });
        if save { reserve["name"] = json!(name); }
        if let SaveMode::Replace(stamp) = &mode { reserve["replaceSaved"] = json!(stamp); }
        let request = Request::post(&path, reserve);
        match self.send(&request) {
            Ok(reply) if reply.is_success() => {}
            Ok(reply) => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Taken { save_conflict: SaveConflict }
                return Err(match crate::client::read::<Taken>(&request, &reply) {
                    Ok(taken) if save => SaveError::Taken(taken.save_conflict),
                    _ => refused(Refusal::from_answer(reply.status, &reply.body), &offer.save_failed),
                });
            }
            // (Nothing was sent to be saved: it's open again, also where only the reply was lost.)
            Err(_) => {
                release();
                return Err(SaveError::Failed(offer.save_failed));
            }
        }
        let mut body = json!({"name":name, "who":[], "onlyHere":offer.only_here, "inlineKey":true, "values":{}});
        if let SaveMode::Replace(stamp) = mode { body["replaceSaved"] = json!(stamp); }
        let (kind, field, value) = match entry.kind {
            ItemKind::ApiKey => ("key", "value", value),
            ItemKind::SshKey => ("key", "private_key", value),
            ItemKind::Note => ("note", "text", value),
            ItemKind::SignIn => {
                body["sites"] = json!([site]);
                body["username"] = json!(username);
                ("login", "password", value)
            }
            ItemKind::File => {
                body["fileName"] = json!(name);
                ("file", "file", STANDARD.encode(value))
            }
        };
        body["kind"] = json!(kind);
        body["values"][field] = Value::String(value);
        let saved: Saved = match local.value(&Request::post("kuvo/vault/items", body)) {
            Ok(saved) => saved,
            Err(error) => {
                // Only a definite refusal can undo the reservation. A missing
                // acknowledgement doesn't tell us whether the main committed.
                // (What's only saved can be tried again all the same: nobody's given anything, and
                // one that did arrive has its name taken.)
                let definite = matches!(&error, Error::Refused(refusal) if (400..500).contains(&refusal.status));
                if definite || save { release(); }
                return Err(match error {
                    Error::Refused(refusal) if definite => refused(refusal, &offer.save_failed),
                    _ => SaveError::Failed(offer.save_failed),
                });
            }
        };
        let mut finish = action(if save { "saved" } else { "allowKey" });
        finish["item"] = json!(saved.item.id);
        finish["changed"] = json!(saved.item.changed);
        finish["revision"] = json!(saved.revision);
        let request = Request::post(path.clone(), finish);
        // Retry only the receipt, never the add. A slow peer can still be
        // answered from the saved items after this bounded wait. What's only saved has no such
        // second way, so its owner gets longer.
        let tries = if save { 60 } else { 10 };
        for attempt in 0..=tries {
            match self.send(&request) {
                Ok(reply) if reply.is_success() => return Ok(()),
                Ok(reply) if reply.status == 425 || save && reply.status >= 500 => {}
                Err(_) if save => {}
                _ => break,
            }
            if attempt < tries { std::thread::sleep(std::time::Duration::from_millis(500)); }
        }
        // (A request to save isn't opened again, which would have it saved twice: its reservation
        // runs out, and whoever asked hears that it couldn't be confirmed.)
        if save { return Err(SaveError::Untold(offer.answer_failed)); }
        release();
        Err(SaveError::Failed(offer.answer_failed))
    }

    /// Answers `ask` in `session`. A refusal says why (an answer that didn't fit, or one already
    /// answered: `404`).
    pub fn answer_ask(&self, session: &str, ask: &str, answer: &Answer) -> Result<()> {
        let body = serde_json::to_value(answer).map_err(|_| Error::BadAnswer("That couldn’t be sent.".into()))?;
        let response = self.send(&Request::post(format!("{}/{}", route(session), paths::segment(ask)), body))?;
        if response.is_success() { Ok(()) } else { Err(Error::Refused(Refusal::from_answer(response.status, &response.body))) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_read_as_the_box_words_them() {
        let asks: Asks = serde_json::from_value(json!({ "asks": [
            { "id": "per_1", "kind": "permission", "session": "ses_1", "title": "Allow running this command?", "message": null, "command": "git push", "files": [], "resources": ["git push"], "choices": [
                { "answer": "once", "title": "Allow Once", "named": null, "placeholder": null },
                { "answer": "always", "title": "Always Allow", "named": "git push", "placeholder": null }
            ] },
            { "id": "frm_1", "kind": "question", "session": "ses_sub", "title": "Question", "questions": [
                { "key": "q0", "title": "Database", "question": "Which one?", "options": [{ "value": "pg", "label": "Postgres", "description": null }], "multiple": false, "custom": true, "required": true }
            ] },
            { "id": "frm_2", "kind": "other", "session": "ses_1", "title": "Linear", "message": "Needs your answer.", "dismiss": true },
            { "id": "zzz_1", "kind": "poll", "session": "ses_1", "anything": [1, 2] },
            { "id": "q_1", "kind": "vault", "session": "ses_1", "need": "item", "title": "Scout needs a key", "message": null, "site": null, "note": null, "choices": [
                { "answer": "always", "title": "Always Give", "named": "OpenAI", "placeholder": null, "help": null, "spoken": null, "after": "for every chat", "item": "itm_1", "confirm": true }
            ] }
        ] })).unwrap();
        assert_eq!(asks.asks[3], Ask::Unknown, "a newer kind doesn't spoil the rest");
        assert!(matches!(&asks.asks[4], Ask::Vault(vault) if vault.choices[0].confirm && vault.choices[0].item.as_deref() == Some("itm_1") && vault.choices[0].after.as_deref() == Some("for every chat")));
        assert!(matches!(&asks.asks[0], Ask::Permission(permission) if permission.choices[1].named.as_deref() == Some("git push")));
        assert!(matches!(&asks.asks[1], Ask::Question(question) if question.questions[0].options[0].label == "Postgres"));
        assert_eq!(asks.asks[2].id(), "frm_2");
        assert_eq!(asks.unreadable, None);
        let some: Asks = serde_json::from_value(json!({ "asks": [], "unreadable": "Couldn't read the vault's requests." })).unwrap();
        assert_eq!(some.unreadable.as_deref(), Some("Couldn't read the vault's requests."), "none read isn't none asked");
    }

    #[test]
    fn answers_go_as_the_box_takes_them() {
        assert_eq!(serde_json::to_value(Answer::permission("instead", Some("Use a branch".into()))).unwrap(), json!({ "answer": "instead", "message": "Use a branch" }));
        assert_eq!(serde_json::to_value(Answer::permission("once", None)).unwrap(), json!({ "answer": "once" }));
        let give = Choice { answer: "once".into(), title: "Give".into(), named: Some("OpenAI".into()), placeholder: None, help: None, spoken: None, after: None, item: Some("itm_1".into()), confirm: false };
        assert_eq!(serde_json::to_value(Answer::choice(&give)).unwrap(), json!({ "answer": "once", "item": "itm_1" }));
        let answers = Answer::questions([("q0".into(), vec!["pg".into()], false), ("q1".into(), vec!["a".into(), "b".into()], true)]);
        assert_eq!(serde_json::to_value(answers).unwrap(), json!({ "answers": { "q0": "pg", "q1": ["a", "b"] } }));
        assert_eq!(serde_json::to_value(Answer::dismiss()).unwrap(), json!({ "dismiss": true }));
    }
}

#[cfg(test)]
mod shown_tests {
    use super::*;
    use serde_json::json;

    fn read(ask: Value) -> Shown {
        serde_json::from_value::<Asks>(json!({ "asks": [ask] })).unwrap().asks[0].shown()
    }

    /// What a box says of its ask is what shows; one from before says it with what it has, and one
    /// that can't be read is no worse than none.
    #[test]
    fn an_ask_says_what_its_box_says_or_what_an_older_one_would() {
        let mut ask = json!({ "id": "per", "kind": "permission", "session": "ses", "title": "Allow running this command?", "message": null, "command": "npm test", "choices": [] });
        let before = read(ask.clone());
        assert_eq!((before.title.as_str(), before.about.as_str(), before.waits, before.from), ("Allow running this command?", "command", true, None));
        ask["shown"] = json!({ "title": "Run this command?", "line": "Codex says: “To check it”", "about": "command", "waits": false, "at": 7,
            "from": { "name": "Codex", "provider": "codex-cli" }, "later": true });
        let now = read(ask.clone());
        assert_eq!((now.title.as_str(), now.line.as_deref(), now.waits, now.at), ("Run this command?", Some("Codex says: “To check it”"), false, Some(7.)));
        assert_eq!(now.from.unwrap().provider.as_deref(), Some("codex-cli"));
        ask["shown"] = json!({ "title": 4 });
        assert_eq!(read(ask).title, "Allow running this command?");
    }

    /// A reason is said once: on a line of its own only where the card's line is about something else.
    #[test]
    fn a_reason_the_line_already_says_isnt_said_again() {
        let reason = |line: Value, why: Value| {
            let ask = json!({ "id": "per", "kind": "permission", "session": "ses", "title": "Go on?", "choices": [],
                "shown": { "title": "Go on?", "about": "folder", "waits": false, "line": line, "why": why } });
            read(ask).reason().map(str::to_owned)
        };
        assert_eq!(reason(json!("From MacBook"), json!("The tests take an hour.")).as_deref(), Some("The tests take an hour."));
        assert_eq!(reason(json!("Mira says: “The tests take an hour.”"), json!("The tests take an hour.")), None);
        assert_eq!(reason(json!("In Uploads: Mira says: “It’s İzmir”"), json!("It’s İzmir")), None);
        for none in [Value::Null, json!(""), json!("  ")] {
            assert_eq!(reason(json!("From MacBook"), none), None);
        }
    }
}
