//! Private durable state of one group chat, separate from the public projections.
//! The host actor writes every field. It commits a single revision before
//! dispatch. IDs in this file are stable across retries and leader moves.
pub use kuvo_protocol::group_chats::*;
use serde::{Deserialize, Serialize};

/// The authenticated opening path determines the creator. Bot ID is the
/// leader on bot creation. A user picks one existing bot on its current host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Creator {
    User,
    Bot(String),
}

/// The queue resolves the optional number to its stable ID at opening.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemLink {
    pub id: String,
    pub number: u64,
}

/// Directory facts are last confirmed attribution, never routing authority.
/// Admission comes from the destination. A failed pick remains visible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub spec: MemberSpec,
    pub name: String,
    pub computer_name: Option<String>,
    pub model: Option<String>,
    pub admission: AdmissionReceipt,
    pub answer_by: Option<u64>,
    pub unavailable: Option<String>,
    pub read_through: u64,
}

/// The reducer reserves and settles keys, including a pass or a missing
/// reply. The replacement of a role never changes its spend history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Obligation {
    pub need: Need,
    pub member: Option<MemberId>,
    pub grant: Option<String>,
    pub settled: Option<Disposition>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Disposition {
    Said(u64),
    Passed,
    Unavailable(Settlement),
    Evidence(String),
}

/// The host assigns an ID and pins the raising member and source message.
/// On entering resolve it freezes this list. Answer and rebuttal each refer
/// to a separate obligation, never to new objections from those replies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Objection {
    pub id: String,
    pub author: MemberId,
    pub message: u64,
    pub text: String,
    pub answer: Option<u64>,
    pub rebuttal: Option<u64>,
}

/// Leader supplies plan, findings and final decision. Host enforces stage
/// progression and records the user message that authorized a scope change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgendaPoint {
    pub plan: Point,
    pub scope_message: Option<u64>,
    pub stage: Stage,
    pub needs: Vec<Obligation>,
    pub findings: Vec<String>,
    pub objections: Vec<Objection>,
    pub decision: Option<Decision>,
}

/// The host binds the wait. The operation owner supplies the durable outcome.
/// Retain prior bindings so completion races cannot replenish a need.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub wait: Wait,
    pub outcome: Option<CheckOutcome>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckOutcome {
    Completed(String),
    Failed(String),
    Cancelled,
    Lost,
    Overdue,
}

/// Result writer allocates task IDs and resolves prerequisite IDs. Work
/// dispatcher supplies status and report, independently of group chat closure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub assignment: Assignment,
    pub depends_on: Vec<String>,
    pub status: TaskStatus,
    pub report: Option<String>,
}

/// Host records origin and canonical request digest with each response.
/// Reusing the same operation at that origin requires the same digest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub origin: String,
    pub operation: String,
    pub digest: String,
    pub response: Response,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Response {
    Client(ClientReceipt),
    Tool(ToolReceipt),
}

/// Actor allocates a deterministic delivery ID and persists intent. Only
/// the appropriate adapter changes status after an acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub effect: Effect,
    pub status: DeliveryStatus,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Effect {
    Admit(Invitation),
    Prompt(Grant),
    Cancel(GrantKey),
    Observe(Wait),
    Card(MemberId),
    Note(ItemLink),
    Task(String),
}

/// Sealed v1 document. Host sets the header, revision and clock. The actor
/// orders all public rows and user reply targets, tracks the live grant,
/// requests and wait, and commits closure, result, tasks and outbox together.
/// Only a validated first send supplies purpose in a user-created group chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChat {
    pub kuvo: u32,
    pub group_chat: GroupChatRef,
    pub creator: Creator,
    pub leader: String,
    pub name: String,
    pub item: Option<ItemLink>,
    pub purpose: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub revision: u64,
    pub state: GroupChatState,
    pub members: Vec<Member>,
    pub agenda: Vec<AgendaPoint>,
    pub messages: Vec<Message>,
    pub viewed_through: u64,
    pub mentions: Vec<MemberId>,
    pub grant: Option<Grant>,
    pub requests: Vec<RequestFloor>,
    pub checks: Vec<Check>,
    pub result: Option<GroupChatResult>,
    pub tasks: Vec<Task>,
    pub outbox: Vec<Delivery>,
    pub receipts: Vec<Receipt>,
}

/// Each computer journals peer sends and receives separately. The peer
/// adapter supplies authenticated counterpart, direction, payload, digest
/// and acknowledgement. The outer journal has its own storage version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeerJournal {
    pub kuvo: u32,
    pub peer: String,
    pub direction: Direction,
    pub mail: GroupChatMail,
    pub digest: String,
    pub acknowledged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Incoming,
    Outgoing,
}
