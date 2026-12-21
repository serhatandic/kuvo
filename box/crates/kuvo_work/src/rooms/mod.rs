//! The resident binds room storage, peer mail, routes, tools and the single
//! writer for each room. Legacy group conversations keep their own protocol.
pub mod store;
pub mod types;
pub mod voice;
pub use types::*;

use futures_util::future::BoxFuture;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, thiserror::Error)]
pub enum RoomError {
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
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Reply<T> = Result<T, RoomError>;
pub type Pending<'a, T> = BoxFuture<'a, Reply<T>>;

/// Storage owns atomic writes and format checks. None means create only.
/// Held rooms are excluded from live enumeration. Journal operations are
/// keyed by authenticated peer, direction and delivery ID.
pub trait RoomStore: Send + Sync {
    fn list(&self) -> Reply<Vec<RoomId>>;
    fn load(&self, id: &RoomId) -> Reply<Room>;
    fn save(&self, room: &Room, previous_revision: Option<u64>) -> Reply<()>;
    fn journals(&self) -> Reply<Vec<PeerJournal>>;
    fn save_journal(&self, journal: &PeerJournal) -> Reply<()>;
}

/// Session adapter. Verify identity on the destination again. A returned
/// follower is for one exact prompt. Reattaching must never start a second
/// turn. Read cursors advance only on confirmed delivery.
pub trait Voice: Send + Sync {
    fn admit(
        &self,
        invitation: Invitation,
        fresh: Option<FreshSession>,
    ) -> Pending<'_, AdmissionReceipt>;
    fn prompt(&self, grant: Grant, page: ReadPage) -> Pending<'_, ()>;
    fn follow(&self, key: GrantKey) -> Pending<'_, Settlement>;
    fn cancel(&self, key: GrantKey) -> Pending<'_, ()>;
    fn inform(
        &self,
        room: RoomRef,
        member: MemberId,
        result: Option<RoomResult>,
    ) -> Pending<'_, ()>;
}

/// Service resolves the authenticated origin, allocates a room reference at
/// creation and routes all later changes to its sole writer. Followers,
/// checks and outbox adapters submit facts. The actor owns ordering and time.
#[derive(Clone, Debug)]
pub enum Command {
    Client {
        origin: String,
        command: ClientCommand,
    },
    Tool(ToolCall),
    Admitted(AdmissionReceipt),
    Delivered {
        key: GrantKey,
        through: u64,
    },
    Settled {
        key: GrantKey,
        outcome: Settlement,
    },
    Evidence {
        operation: Evidence,
        outcome: CheckOutcome,
    },
    Delivery(Delivery),
    Task(Task),
    Resume,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Receipt(Response),
    Applied,
}

/// Discussion and result writer. All changes, including deadlines, go
/// through the actor inbox. Readers observe committed snapshots only.
pub trait RoomActor: Send + Sync {
    fn submit(&self, room: RoomRef, command: Command, now: u64) -> Pending<'_, Outcome>;
    fn watch(&self, room: &RoomRef) -> Reply<watch::Receiver<Arc<Room>>>;
}

/// The service supplies dispatch to the actor. Re-resolve ownership before
/// each delivery. Observe a dependency before rereading its current state.
pub trait Dispatch: Send + Sync {
    fn deliver(&self, room: Arc<Room>, delivery: Delivery) -> Pending<'_, ()>;
}

/// The tool bridge and route handlers call the service. Only the authenticated
/// peer receiver supplies the sender key, never the message body.
pub trait RoomService: Send + Sync {
    fn tool(&self, call: ToolCall) -> Pending<'_, ToolReceipt>;
    fn client(&self, origin: String, command: ClientCommand) -> Pending<'_, ClientReceipt>;
    fn receive(&self, sender: String, mail: RoomMail) -> Pending<'_, ()>;
    fn candidates(&self) -> Pending<'_, Candidates>;
    fn list(&self) -> Pending<'_, watch::Receiver<Arc<RoomList>>>;
    fn older(&self, cursor: RoomRef) -> Pending<'_, RoomList>;
    fn detail(&self, room: RoomRef, after: u64) -> Pending<'_, watch::Receiver<Arc<RoomDetail>>>;
}

pub mod discussion;
pub mod result;
pub mod rules;
pub mod runner;
pub mod work;
mod news;
mod peer;
pub mod resident;
pub mod routes;
pub mod service;
mod view;
