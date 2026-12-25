//! Agent-visible arguments. All fields here through GroupChatTool are supplied
//! by the caller, except for echoed IDs and keys issued by the group chat host.
//! The bridge, never the model, binds origin, operation and active grant.
use super::{EndKind, MemberId, Message, Need, GroupChatRef, GroupChatResult, GroupChatState, Stage};
use serde::{Deserialize, Serialize};

/// Resolved with the ordinary session placement and model checks at admission.
/// No starter task. Provisioning reserves the session for a deferred prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreshSession {
    pub title: String,
    pub computer: String,
    pub model: String,
    pub account: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub chat: bool,
    pub project: Option<String>,
    pub worktree: Option<bool>,
}

/// Existing picks may be unambiguous directory names until resolution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberSpec {
    Bot(String),
    Session(String),
    Fresh(FreshSession),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub name: String,
    pub purpose: String,
    pub item: Option<u64>,
    #[serde(default)]
    pub members: Vec<MemberSpec>,
    /// The person asked for this chat, in this turn. The bridge keeps it only where that turn
    /// holds a message they wrote.
    #[serde(default)]
    pub asked: bool,
}

/// A leader names a finite role once, and may fill it later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: String,
    pub role: String,
    pub member: Option<MemberId>,
    #[serde(default)]
    pub essential: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub id: String,
    pub question: String,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    /// Only from a turn of the leader's own: the one that opened the chat, or a later one.
    pub group_chat: Option<GroupChatRef>,
    pub name: Option<String>,
    pub points: Vec<Point>,
    /// A new user message sequence is required to change an existing agenda.
    pub scope_message: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Addition {
    pub member: MemberSpec,
    pub need: Need,
}

/// A grant may cover multiple eligible needs for the same point and stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Floor {
    pub point: String,
    pub stage: Option<Stage>,
    pub finding: Option<String>,
    pub decision: Option<Decision>,
    pub member: Option<MemberId>,
    pub question: Option<String>,
    #[serde(default)]
    pub needs: Vec<Need>,
    #[serde(default)]
    pub add: Vec<Addition>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub additions: Vec<Addition>,
    /// Advancing choice committed with the admissions, never a free round.
    pub floor: Floor,
}

/// The operation owner supplies this existing event reference. The host
/// verifies it is running, binds once and rechecks after subscribing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub computer: String,
    pub event: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wait {
    pub need: Need,
    pub operation: Evidence,
    pub needed_by: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Citations {
    pub messages: Vec<u64>,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub point: String,
    pub text: String,
    pub why: String,
    #[serde(default)]
    pub recommendation: bool,
    pub cites: Citations,
}

/// `forYou` asks the person: Kuvo puts the question to them with the suggestions
/// to choose from. `beforeWork` holds back the proposed work until it's answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenPoint {
    pub point: String,
    pub question: String,
    pub missing: Option<String>,
    #[serde(default)]
    pub positions: Vec<String>,
    #[serde(default)]
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub for_you: bool,
    #[serde(default)]
    pub before_work: bool,
    pub cites: Citations,
}

/// One possible answer, short enough to choose, and the member who suggests it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub text: String,
    pub by: Option<MemberId>,
}

/// Dependencies name other recipients. The host assigns durable task IDs
/// after checking there is at most one part per member and no cycles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Assignment {
    pub member: MemberId,
    pub task: String,
    #[serde(default)]
    pub depends_on: Vec<MemberId>,
    /// In a finish only: Kuvo checks it, and a result never keeps it. Only to a computer that
    /// reads it (`FROM_FEATURE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PartFrom>,
}

/// What a part comes from, as the leader says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartFrom {
    /// What the person asked for.
    Request,
    /// The member's own job. A session has none: the leader's.
    Job,
    /// The open Work Queue item with that number.
    Item(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    /// The conclusion. With `next` and what `open` asks the person, it's what they read.
    pub summary: String,
    /// What happens now.
    pub next: Option<String>,
    pub decided: Vec<Decision>,
    pub open: Vec<OpenPoint>,
    #[serde(default)]
    pub assignments: Vec<Assignment>,
    /// Request only. No authority to start work comes from this flag.
    #[serde(default)]
    pub go: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Say {
    /// Only from a turn of the member's own, never with a grant for another chat.
    pub group_chat: Option<GroupChatRef>,
    pub text: String,
    pub reply_to: Option<u64>,
    #[serde(default)]
    pub objections: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {
    pub group_chat: GroupChatRef,
    #[serde(default)]
    pub after: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestFloor {
    pub group_chat: GroupChatRef,
    pub point: String,
    pub need: Need,
    pub reason: String,
}

/// What becomes of a part the leader handed out that hasn't started. The task stays word for word
/// what it was: only who does it changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandOn {
    /// Only from a turn of the leader's own.
    pub group_chat: Option<GroupChatRef>,
    /// As Kuvo names it: the result's number and the part's in it, like "1.2".
    pub part: String,
    pub choice: PartChoice,
    /// Who takes it over, with `give`.
    pub to: Option<MemberId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartChoice {
    Give,
    /// Only its computer can do it: it starts once that's back.
    Wait,
    Drop,
}

/// The bridge wraps the exact tool name and its arguments. Open is bot-only,
/// read and request require membership, plan and say also work from a turn of
/// the member's own when they name the chat, other calls require a live grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "name",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GroupChatTool {
    GroupChatOpen(Open),
    GroupChatAdd(Add),
    GroupChatPlan(Plan),
    GroupChatFloor(Floor),
    GroupChatWait(Wait),
    GroupChatFinish(Finish),
    GroupChatPart(HandOn),
    GroupChatSay(Say),
    GroupChatPass {},
    GroupChatRead(Read),
    GroupChatRequestFloor(RequestFloor),
}

impl GroupChatTool {
    /// The chat a plan or a message names, for a turn no group chat gave.
    pub fn named(&self) -> Option<&GroupChatRef> {
        match self {
            Self::GroupChatPlan(plan) => plan.group_chat.as_ref(),
            Self::GroupChatSay(say) => say.group_chat.as_ref(),
            Self::GroupChatPart(part) => part.group_chat.as_ref(),
            _ => None,
        }
    }
}

/// The directory supplies attribution for a confirmed member. The actor
/// adds availability from admission and delivery, independent of identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderMember {
    pub member: MemberId,
    pub name: String,
    pub computer: String,
    pub available: bool,
}

/// Host projection for the reader or prompt recipient. A shortened page
/// advances only through delivered rows. Requests are for the leader.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadPage {
    pub group_chat: GroupChatRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub revision: u64,
    pub state: GroupChatState,
    pub purpose: Option<String>,
    pub members: Vec<ReaderMember>,
    pub points: Vec<Point>,
    pub question: Option<String>,
    pub eligible: Vec<Need>,
    pub requests: Vec<RequestFloor>,
    pub messages: Vec<Message>,
    pub through: u64,
    pub more: bool,
    pub result: Option<GroupChatResult>,
}

/// Host returns a receipt for each admission, including failed picks.
/// The destination confirms the identity, placement and failure reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionReceipt {
    pub operation: String,
    pub member: Option<MemberId>,
    pub status: super::Admission,
    pub computer: Option<String>,
    pub conversation: Option<String>,
    pub reason: Option<String>,
}

/// The actor saves the outcome before acknowledging an operation. A retry
/// returns that exact receipt. A changed body conflicts without replacing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolReceipt {
    pub operation: String,
    pub group_chat: GroupChatRef,
    pub revision: u64,
    pub outcome: ToolOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ToolOutcome {
    Opened {
        link: String,
        admissions: Vec<AdmissionReceipt>,
    },
    Added {
        admissions: Vec<AdmissionReceipt>,
        floor: Floor,
    },
    Planned {
        points: Vec<Point>,
    },
    Floor {
        floor: Floor,
        admissions: Vec<AdmissionReceipt>,
    },
    Waiting {
        wait: Wait,
    },
    Finished {
        result: GroupChatResult,
    },
    Said {
        sequence: u64,
    },
    Passed,
    Part {
        part: String,
        choice: PartChoice,
    },
    Read {
        page: ReadPage,
    },
    Requested {
        need: Need,
    },
    Refused {
        reason: String,
        end: Option<EndKind>,
    },
}
