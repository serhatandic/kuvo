//! The resident binds group chat storage, peer mail, routes, tools and the single
//! writer for each group chat. Legacy group conversations keep their own protocol.
pub mod store;
pub mod types;
pub mod voice;
pub use types::*;

use futures_util::future::BoxFuture;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, thiserror::Error)]
pub enum GroupChatError {
    #[error("Group chats are unavailable on this computer")]
    Unsupported,
    #[error("Group chat not found")]
    Missing,
    #[error("Group chat is held for restore review")]
    Held,
    #[error("Unsupported group chat format {0}")]
    Version(u64),
    #[error("This group chat changed. Check the latest messages and try again.")]
    Conflict,
    /// Kuvo can't tell whose call it is.
    #[error("This call needs the conversation's current turn.")]
    NoTurn,
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Reply<T> = Result<T, GroupChatError>;
pub type Pending<'a, T> = BoxFuture<'a, Reply<T>>;

/// Storage owns atomic writes and format checks. None means create only.
/// `save_since` writes only what isn't as in `saved`, which is what's kept.
/// Held group chats are excluded from live enumeration. Journal operations are
/// keyed by authenticated peer, direction and delivery ID.
pub trait GroupChatStore: Send + Sync {
    fn list(&self) -> Reply<Vec<GroupChatId>>;
    fn load(&self, id: &GroupChatId) -> Reply<GroupChat>;
    fn save(&self, group_chat: &GroupChat, previous_revision: Option<u64>) -> Reply<()>;
    fn save_since(&self, group_chat: &GroupChat, saved: &GroupChat) -> Reply<()>;
    fn journals(&self) -> Reply<Vec<PeerJournal>>;
    fn save_journal(&self, journal: &PeerJournal) -> Reply<()>;
    /// Keeps `journal` in place of what was kept of that delivery.
    fn shorten_journal(&self, journal: &PeerJournal) -> Reply<()>;
    /// The same, with nothing left of what was kept.
    fn empty_journal(&self, journal: &PeerJournal) -> Reply<()>;
}

/// A result for the person who asked that bot for it, with the chat's name. `ended`: how its work
/// went, once all of it is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tell {
    pub name: String,
    pub result: GroupChatResult,
    pub ended: Vec<Ending>,
}

/// A late message can restore an instruction just as a chat is deleted. Only
/// the host's delivery for this particular member releases its conversation.
pub enum Parting {
    InstructionOnly,
    Deleted(Option<PartingTitle>),
}

/// Session adapter. Verify identity on the destination again. `lead`: what the
/// chat's host said of the leader that brings a fresh session. A returned
/// follower is for one exact prompt. Reattaching must never start a second
/// turn. Read cursors advance only on confirmed delivery.
pub trait Voice: Send + Sync {
    fn admit(
        &self,
        invitation: Invitation,
        fresh: Option<FreshSession>,
        lead: Option<StartLead>,
    ) -> Pending<'_, AdmissionReceipt>;
    fn prompt(&self, grant: Grant, page: ReadPage) -> Pending<'_, ()>;
    fn follow(&self, key: GrantKey) -> Pending<'_, TurnEnd>;
    /// What the member wrote for the chat in that turn, now over, that couldn't be posted.
    fn unposted(&self, _key: GrantKey) -> Pending<'_, Option<Unposted>> {
        Box::pin(async { Ok(None) })
    }
    /// Ends once its conversation's usage limit isn't as it was.
    fn limited(&self, _key: GrantKey, _was: Option<Limit>) -> Pending<'_, Option<Limit>> {
        Box::pin(std::future::pending())
    }
    fn cancel(&self, key: GrantKey) -> Pending<'_, ()>;
    /// Lets a member know the chat it can read and write to. `tell`: what it tells the person.
    fn inform(
        &self,
        group_chat: GroupChatRef,
        member: MemberId,
        tell: Option<Tell>,
    ) -> Pending<'_, ()>;
    /// The chat was deleted. A member that was made for it is listed as any session from then on.
    fn forget(&self, _group_chat: GroupChatRef, _member: MemberId, _parting: Parting) -> Pending<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Service resolves the authenticated origin, allocates a group chat reference at
/// creation and routes all later changes to its sole writer. Followers,
/// checks and outbox adapters submit facts. The actor owns ordering and time.
#[derive(Clone, Debug)]
pub enum Command {
    Client {
        origin: String,
        command: ClientCommand,
        /// What its message shares, kept already.
        files: Vec<SharedFile>,
    },
    Tool(ToolCall),
    Admitted(AdmissionReceipt),
    Delivered {
        key: GrantKey,
        through: u64,
    },
    Settled {
        key: GrantKey,
        end: TurnEnd,
        /// What it wrote for the chat that never got there.
        unposted: Option<Unposted>,
    },
    Limited {
        key: GrantKey,
        n: u64,
        limit: Option<Limit>,
    },
    Evidence {
        operation: Evidence,
        outcome: CheckOutcome,
    },
    /// How `member` got on with files of messages.
    Files {
        member: MemberId,
        files: Vec<GotFile>,
    },
    Delivery(Delivery),
    Task(Task),
    /// `part` can't start where it was handed to, or can't go on there. `on_its_way`: its start has
    /// left already.
    Stuck {
        part: String,
        why: Why,
        on_its_way: bool,
        /// Since when its computer is away, where it had begun.
        since: Option<u64>,
    },
    /// Its computer is there again and goes on with it. Refused where it isn't its part any more.
    Back {
        part: String,
    },
    Resume,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Receipt(Response),
    Applied,
}

/// Discussion and result writer. All changes, including deadlines, go
/// through the actor inbox. Readers observe committed snapshots only.
pub trait GroupChatActor: Send + Sync {
    fn submit(&self, group_chat: GroupChatRef, command: Command, now: u64) -> Pending<'_, Outcome>;
    fn watch(&self, group_chat: &GroupChatRef) -> Reply<watch::Receiver<Arc<GroupChat>>>;
}

/// The service supplies dispatch to the actor. Re-resolve ownership before
/// each delivery. Observe a dependency before rereading its current state.
pub trait Dispatch: Send + Sync {
    fn deliver(&self, group_chat: Arc<GroupChat>, delivery: Delivery) -> Pending<'_, ()>;
}

/// Which messages of a group chat are read: those after `after`, or, where `newest` and more than a
/// page came since, from the last page on. With `before`, only the page that ends before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reading {
    pub after: u64,
    pub newest: bool,
    pub before: Option<u64>,
}

impl From<u64> for Reading {
    fn from(after: u64) -> Self {
        Self { after, ..Self::default() }
    }
}

/// The tool bridge and route handlers call the service. Only the authenticated
/// peer receiver supplies the sender key, never the message body.
pub trait GroupChatService: Send + Sync {
    fn tool(&self, call: ToolCall) -> Pending<'_, ToolReceipt>;
    fn client(&self, origin: String, command: ClientCommand) -> Pending<'_, ClientReceipt>;
    fn receive(&self, sender: String, mail: GroupChatMail) -> Pending<'_, ()>;
    /// Whoever got a part doesn't do it, and says why.
    fn decline(&self, part: GroupChatAssignment, reason: String) -> Pending<'_, ()>;
    fn candidates(&self) -> Pending<'_, Candidates>;
    fn list(&self) -> Pending<'_, watch::Receiver<Arc<GroupChatList>>>;
    fn older(&self, cursor: GroupChatRef) -> Pending<'_, GroupChatList>;
    /// Marks each one kept here read. How many had something new.
    fn read_all(&self) -> Pending<'_, u64>;
    /// What its menu offers.
    fn actions(&self, group_chat: GroupChatRef) -> Pending<'_, serde_json::Value>;
    fn detail(&self, group_chat: GroupChatRef, reading: Reading) -> Pending<'_, watch::Receiver<Arc<GroupChatDetail>>>;
}

/// A value as agents read and write it: every tool's names are in snake_case, while group chats are
/// saved and sent between computers with the names of their routes.
pub(crate) fn for_agents(value: serde_json::Value) -> serde_json::Value {
    renamed(value, &|key| {
        key.chars().fold(String::new(), |mut name, c| {
            if c.is_ascii_uppercase() { name.push('_'); }
            name.push(c.to_ascii_lowercase());
            name
        })
    })
}

/// What an agent gave a group chat's tool, with the names it's saved and sent with.
pub(crate) fn from_agent(value: serde_json::Value) -> serde_json::Value {
    renamed(value, &|key| {
        let mut words = key.split('_');
        let first = words.next().unwrap_or_default().to_owned();
        words.fold(first, |mut name, word| {
            let mut letters = word.chars();
            name.extend(letters.next().map(|c| c.to_ascii_uppercase()));
            name.push_str(letters.as_str());
            name
        })
    })
}

fn renamed(value: serde_json::Value, name: &dyn Fn(&str) -> String) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::Object(fields) => fields.into_iter().map(|(key, value)| (name(&key), renamed(value, name))).collect(),
        Value::Array(items) => items.into_iter().map(|item| renamed(item, name)).collect(),
        value => value,
    }
}

pub mod discussion;
mod asks;
mod begins;
pub use asks::{OpenAsk, OpenAsks};
mod old_groups;
pub(crate) mod files;
mod menu;
pub mod result;
pub mod rules;
pub mod runner;
pub mod work;
mod news;
mod parts;
pub(crate) mod unposted;
mod wishes;
pub(crate) use parts::{ARCHIVED, BOT_DELETED, DELETED};
mod peer;
pub mod resident;
pub mod routes;
pub mod service;
mod view;
pub(crate) use view::bot_elsewhere;
