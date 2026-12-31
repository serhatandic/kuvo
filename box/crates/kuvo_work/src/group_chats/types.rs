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
    /// Set while its computer hasn't answered the invitation, from when.
    pub invited_at: Option<u64>,
    pub unavailable: Option<String>,
    pub read_through: u64,
}

/// The reducer reserves and settles keys. Someone who didn't answer stays in
/// `missed` and leaves the question open: the leader asks someone else or
/// records it as unresolved. Nobody is asked the same thing twice by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Obligation {
    pub need: Need,
    pub member: Option<MemberId>,
    pub grant: Option<String>,
    pub settled: Option<Disposition>,
    pub missed: Vec<Miss>,
}

/// `message` is the last one there was then. A newer message from the person
/// allows asking the same member again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Miss {
    pub member: Option<MemberId>,
    pub how: Settlement,
    pub message: u64,
    /// It can be asked again at once: Kuvo couldn't post its answer, its turn was cut off, or the
    /// leader took the point up again from a turn of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

/// An answer that couldn't be posted, until the leader's next turn has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub member: MemberId,
    pub why: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Disposition {
    Said(u64),
    Passed,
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
    /// The result that recorded this point. A later result leaves it alone
    /// unless it says something about it.
    pub recorded: Option<String>,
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
    /// Why it can't start as things are. The leader hears of it once and says what becomes of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<Stuck>,
    /// Who had it before and never started it, first to last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<Given>,
}

impl Task {
    /// The part as it goes to whoever has it now. Handed on, it's another one to them: what was
    /// said of the earlier one says nothing of this one.
    pub fn attempt(&self) -> String {
        match self.given.len() {
            0 => self.id.clone(),
            n => format!("{}_on_{n}_task_0", self.id),
        }
    }

    pub fn ended(&self) -> bool {
        !matches!(self.status, TaskStatus::Proposed | TaskStatus::Pending | TaskStatus::Started)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stuck {
    pub why: Why,
    pub at: u64,
    pub heard: Heard,
    /// Its start left this computer and nobody answered it yet, so it can still begin there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_its_way: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Given {
    pub member: MemberId,
    pub why: Why,
}

/// What keeps a part from starting. All but `Away` are for good.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// Its computer, by name.
    Away(String),
    Left(String),
    /// It was away for so long that nobody waits for it any more.
    Lost(String),
    Deleted,
    Archived,
    /// Its computer is there, and still it couldn't be begun for as long as one may be away.
    Unable,
    /// Whoever got it doesn't take it, in the words its computer gave.
    Declined(String),
    /// The leader gave it on by itself.
    Chosen,
}

/// How far the leader is with something it's to hear of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Heard {
    No,
    /// In the turn it has now.
    Now,
    Yes,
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

/// Why nothing is due, and since when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    pub reason: RestReason,
    pub at: u64,
    pub member: Option<MemberId>,
    /// That turn didn't end by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

/// Why the leader has another turn though nothing new came in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Again {
    /// Its turn was cut off halfway, and nobody meant to stop it.
    Cut,
    /// It ended without a decision. This one is the last by itself.
    Undecided,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RestReason {
    Result,
    /// The leader said something and had nothing more to do.
    Answered,
    Stopped,
    /// The leader's turn ended without anything for the group chat.
    NoAnswer,
    Failed,
    Unavailable,
    /// An older version closed it.
    Earlier,
}

/// `to` are the members still to answer, in order. Empty: it's for the leader.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub message: u64,
    pub to: Vec<MemberId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reserved {
    pub id: String,
    pub member: MemberId,
    pub question: String,
    pub needs: Vec<Need>,
}

/// One result with what followed from it. `leader` wrote it, and its work is
/// checked against that bot's permissions even if another leads later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub result: GroupChatResult,
    pub at: u64,
    pub leader: String,
    pub tasks: Vec<Task>,
    /// What the person made of the questions it left to them.
    pub answers: Vec<Answered>,
    /// The person doesn't want its work handed out now.
    pub aside: bool,
    /// What gave the go-ahead for each of its assignments, in a result written before `wishes`
    /// said it for all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<WorkSource>,
    /// What the person had asked for when this work was handed out. Each part goes with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wishes: Vec<Wish>,
    /// All its work has ended, and whether the person was told what came of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<Heard>,
}

/// What the person asked for, as Kuvo itself recorded it: never what an agent passes in, nor what
/// was quoted or pasted in a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wish {
    pub from: WishFrom,
    pub words: String,
    /// The bot whose conversation, item or job it is. None: they wrote it in the chat itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// The work for it has ended, or they said no to it. It's still passed on, for what it says of
    /// how they want things, but new work needs something newer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub used: bool,
    /// They said no to work for it, and asked for it no more since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

impl Wish {
    /// The item the leader said a part comes from, whoever wrote it.
    pub fn named_item(&self) -> bool {
        matches!(self.from, WishFrom::Item(_)) && self.bot.is_none()
    }

    pub fn same(&self, other: &Self) -> bool {
        (&self.from, &self.words, &self.bot) == (&other.from, &other.words, &other.bot)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WishFrom {
    /// Their message to the bot, by ID.
    Message(String),
    /// Their message in the chat, by sequence.
    Chat(u64),
    /// The Work Queue item they gave the bot: its title, an empty line and its text.
    Item(String),
    Job,
}

/// `question` is its place among the open ones. None: the person skipped it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answered {
    pub question: usize,
    pub text: Option<String>,
    pub at: u64,
}

/// `n` counts what was said of this turn's limit. Its last word is the one that counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limited {
    pub grant: String,
    pub n: u64,
    pub limit: Option<Limit>,
}

/// Actor allocates a deterministic delivery ID and persists intent. Only
/// the appropriate adapter changes status after an acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub effect: Effect,
    /// Only while telling a session made for this chat that the chat is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<PartingTitle>,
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
    /// `tell`: it's the bot the person asked, which tells them.
    Card { member: MemberId, result: String, #[serde(default)] tell: bool },
    Note { item: ItemLink, result: String },
    Task(String),
    /// The chat was deleted: this member is no longer told of it.
    Forget(MemberId),
}

/// Sealed v2 document. Host sets the header, revision and clock. The actor
/// orders all public rows and user reply targets, tracks the live grant,
/// requests and wait, and commits closure, result, tasks and outbox together.
/// Only a validated first send supplies purpose in a user-created group chat.
/// A group chat never ends. It works, waits for someone, or rests: then nothing
/// is due, and only a message or a member's own words take it up again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChat {
    pub kuvo: u32,
    pub group_chat: GroupChatRef,
    pub creator: Creator,
    pub leader: String,
    pub name: String,
    /// The person named it, so its leader's plans don't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub named: bool,
    /// The person deleted it. Nothing of what was in it is left, and nothing goes on in it. Its record
    /// stays so that what a member still sends finds no chat, and its last deliveries are finished.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    pub item: Option<ItemLink>,
    pub purpose: Option<String>,
    /// Who the person asked for this chat, in that bot's own conversation. It tells them the
    /// first result there, whoever leads by then.
    pub asked_of: Option<MemberId>,
    pub created_at: u64,
    pub updated_at: u64,
    pub revision: u64,
    pub state: GroupChatState,
    pub rest: Option<Rest>,
    pub members: Vec<Member>,
    pub agenda: Vec<AgendaPoint>,
    pub messages: Vec<Message>,
    /// The messages of a 0.7.2 group chat that came last, by their old IDs (`old_groups`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought: Vec<String>,
    pub viewed_through: u64,
    /// Messages from the person not dealt with yet, in order.
    pub asked: Vec<Asked>,
    /// The newest of them that the leader isn't through with, however its turns went. Work that
    /// hasn't started waits for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unheard: Option<u64>,
    /// What the person asked this chat for, in the order they did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wishes: Vec<Wish>,
    /// Messages that may still change what is discussed.
    pub scopes: Vec<u64>,
    /// Questions the leader gave to someone who hasn't joined yet.
    pub reserved: Vec<Reserved>,
    /// Answers that couldn't be posted, for the leader's next turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unposted: Vec<Kept>,
    /// Something new happened that the leader hasn't had a turn for.
    pub leader_due: bool,
    /// The leader's turns in a row in which nobody answered and nothing else came in. One whose
    /// question is still open isn't counted.
    #[serde(default)]
    pub alone: u32,
    /// The leader's turn, due or live, is another go at the one before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Again>,
    pub grant: Option<Grant>,
    /// The live turn's conversation stopped at a usage limit.
    pub limited: Option<Limited>,
    pub requests: Vec<RequestFloor>,
    pub checks: Vec<Check>,
    pub results: Vec<Recorded>,
    pub outbox: Vec<Delivery>,
    /// The `Forget`s of a deleted chat. An older Kuvo doesn't know them, and reads no chat at all with
    /// one in its outbox.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partings: Vec<Delivery>,
    /// Names for starts still awaiting an admission receipt when the chat was deleted.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub starting_titles: std::collections::BTreeMap<String, PartingTitle>,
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
    /// It never left this computer. One from before this was noted may have.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Incoming,
    Outgoing,
}
