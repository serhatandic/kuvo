//! Authenticated peer mail. Both ends must advertise group_chats.v2. The receiver
//! derives the sender from transport and rechecks ownership and membership.
//! Never put private turns, logs, transcripts or session starter tasks here.
use super::*;
use serde::{Deserialize, Serialize};

/// The engine supplies call identity, exact prompt and any independently
/// verified work reference. The recipient must resolve it before each action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolCall {
    pub operation: String,
    pub computer: String,
    pub conversation: String,
    pub member: MemberId,
    pub prompt: String,
    pub grant: Option<GrantKey>,
    pub work_source: Option<WorkSource>,
    pub tool: GroupChatTool,
    /// All of an answer that was too long for a message. Only the group chat's computer sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<SharedFile>,
}

/// How a member's computer got on with a file. No `why`: the member has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GotFile {
    pub message: u64,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkSource {
    UserMessage(String),
    Task(String),
    SessionLineage(String),
    Job(String),
    Delegation(String),
}

/// The host reserves the member identity and admission operation. The
/// directory pins the destination and the leader's current bot identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    pub group_chat: GroupChatRef,
    pub operation: String,
    pub leader: String,
    pub member: MemberId,
    pub computer: String,
    pub work_source: Option<WorkSource>,
}

/// Only for a session started for this chat. Its computer checks the original
/// name against the conversation before it uses the chat's last name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartingTitle {
    pub member: String,
    pub chat: String,
}

impl PartingTitle {
    /// Keep the whole member name within the same 80 characters as a suggested
    /// conversation title. Only the part that fits travels with the deletion.
    pub fn new(member: &str, chat: &str) -> Option<Self> {
        let member = member.trim();
        let room = 80usize.saturating_sub(member.chars().count() + " · ".chars().count());
        let chat: String = chat.trim().chars().take(room).collect();
        let chat = chat.trim_end();
        (!member.is_empty() && !chat.is_empty()).then(|| Self { member: member.into(), chat: chat.into() })
    }
}

/// A usage limit Kuvo goes on after by itself, and when, if that's known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    pub until: Option<u64>,
}

/// Produced by the voice follower when that exact turn ended, or by the host
/// where the person went on without it. Never from the time that passed.
/// Public words travel only via GroupChatSay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Settlement {
    NoReply,
    Failed,
    Cancelled,
    Unavailable,
    Skipped,
}

/// How a turn ended. `cut`: something stopped it halfway that wasn't the person's Stop, like a
/// message sent with Send Now, a restart or its agent quitting. What was asked of it is still due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnEnd {
    pub outcome: Settlement,
    pub cut: bool,
}

impl From<Settlement> for TurnEnd {
    fn from(outcome: Settlement) -> Self {
        Self { outcome, cut: false }
    }
}

/// An answer the member wrote in that turn that the chat never got. `why` in plain words, for
/// everyone. `text`: what it wrote, for the leader, unless the call was really refused (by a block,
/// a permission or the chat's rules).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unposted {
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

fn version<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<u32, D::Error> {
    match u32::deserialize(reader)? {
        1 => Ok(1),
        _ => Err(serde::de::Error::custom("unsupported GroupChats mail version")),
    }
}

/// Only the group chat host sends these after a user starts an exact saved split.
/// The recipient checks its own permissions again before queueing the task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupChatAssignment {
    pub group_chat: GroupChatRef,
    pub leader: String,
    pub result: String,
    pub task: String,
    pub conversation: String,
    pub assignment: Assignment,
    /// What the person asked for, for whoever does it to hold the task against. Only to a computer
    /// that reads it (`WISHES_FEATURE`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<AskedFor>,
}

/// The person's own words, or the job they gave the leader (`job`), or where the leader said so and
/// only to a computer with `FROM_FEATURE`: the job of whoever does the part (`own` too), or the
/// Work Queue item it comes from (`item`), whoever wrote that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedFor {
    pub words: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub job: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub item: bool,
}

/// The bot that brings a new session into its group chat, for a computer that isn't its own:
/// its conversation, its name, and what start_session sends of who calls (`as.start`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartLead {
    pub conversation: String,
    pub name: String,
    pub start: serde_json::Value,
}

/// How one part of a result ended, for the bot that tells the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ending {
    pub who: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    pub task: String,
    pub how: String,
}

/// Sender mints a durable delivery ID, reused across retries. This envelope
/// lives inside authenticated peer mail v1. Reject unknown versions before
/// dispatch. Only the destination produces acks, tied to the original ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupChatMail {
    #[serde(deserialize_with = "version")]
    pub kuvo: u32,
    pub delivery: String,
    pub body: MailKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MailKind {
    // (What's only told is read whatever Kuvo says it; what asks for something is taken whole or not.)
    // Host sends its own directory. Serving computer requests a public page.
    Directory {
        #[serde(deserialize_with = "crate::later::field")]
        list: GroupChatList,
        #[serde(deserialize_with = "crate::later::field")]
        candidates: Candidates,
    },
    // One page of closed group chats after a row in the host directory.
    Older {
        before: GroupChatId,
    },
    // (A host from before `newest` and `before` answers with the first page after `after`.)
    Read {
        group_chat: GroupChatRef,
        after: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        newest: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
        // Reads `Changed`, which a host from before never sends.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        changes: bool,
    },
    Detail {
        request: String,
        #[serde(deserialize_with = "crate::later::field")]
        detail: GroupChatDetail,
    },
    // A `Detail` as JSON: whole, or as what differs from the frame before it. One that doesn't fit
    // the frame the reader has is never applied: it asks for a whole one.
    Changed {
        request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        whole: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delta: Option<serde_json::Value>,
    },
    // Serving computer forwards an authenticated user command. A stop
    // overtakes what the person did before it and names those deliveries: they're void.
    Client {
        command: ClientCommand,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        before: Vec<String>,
        // What a message shares, kept on the serving computer. Only to a host with FILES_FEATURE.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<SharedFile>,
    },
    ClientReceipt {
        request: String,
        #[serde(deserialize_with = "crate::later::field")]
        receipt: ClientReceipt,
    },
    // Host requests admission, destination supplies the receipt.
    Invite {
        invitation: Invitation,
    },
    Start {
        invitation: Invitation,
        fresh: FreshSession,
        // The leader, as its own computer knows it when this leaves. A released computer reads
        // the rest and starts the session in Ask First.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lead: Option<StartLead>,
    },
    Admitted {
        group_chat: GroupChatRef,
        receipt: AdmissionReceipt,
    },
    // Host grants or cancels. Member owner forwards the verified tool call,
    // acknowledges actual prompt delivery and settles that exact prompt.
    Grant {
        grant: Grant,
        page: ReadPage,
    },
    Action {
        call: ToolCall,
    },
    Receipt {
        request: String,
        receipt: ToolReceipt,
    },
    // The receiving computer has sealed the request. Only the separate
    // final reply can advance a read cursor or authorize an assignment.
    Queued {
        delivery: String,
    },
    Delivered {
        key: GrantKey,
        through: u64,
    },
    Cancel {
        key: GrantKey,
    },
    Settle {
        key: GrantKey,
        outcome: Settlement,
        // (Said only where it's so. An older host takes it for a turn that was stopped.)
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cut: bool,
        // A released computer reads the rest: that the member left no reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unposted: Option<Unposted>,
    },
    // That conversation stopped at its usage limit and goes on by itself, or went on. `n` counts
    // them for one turn: an older one says nothing any more.
    Limited {
        key: GrantKey,
        n: u64,
        limit: Option<Limit>,
    },
    // A member's computer couldn't bring files of a message, or could after all. It tells only
    // what changed, to a host with FILES_FEATURE.
    Files {
        group_chat: GroupChatRef,
        member: MemberId,
        files: Vec<GotFile>,
    },
    // Host sends the immutable informational result to each member owner.
    Result {
        group_chat: GroupChatRef,
        member: MemberId,
        result: GroupChatResult,
        // The chat's name, where this member tells the person who asked for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tell: Option<String>,
        // How its work went, once all of it has ended.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ended: Vec<Ending>,
    },
    // The chat was deleted, so nothing of it is kept and its member there isn't told of it any more. Without
    // a member, to a computer the person used it from. Only to one with MANAGE_FEATURE.
    Forget {
        group_chat: GroupChatRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<MemberId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<PartingTitle>,
    },
    CheckTask {
        part: GroupChatAssignment,
    },
    StartTask {
        part: GroupChatAssignment,
    },
    TaskReport {
        group_chat: GroupChatRef,
        task: String,
        status: TaskStatus,
        // Why whoever got it doesn't do it (`refused`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    // The leader took back a part that had begun there. Only to one with CALL_OFF_FEATURE.
    CallOff {
        group_chat: GroupChatRef,
        task: String,
    },
    // Whether a part cut off there long ago is still that computer's: acknowledged, or refused.
    // `cut` tells one time from the next. Only to one with CALL_OFF_FEATURE.
    StillMine {
        group_chat: GroupChatRef,
        task: String,
        cut: u32,
    },
    Ack {
        delivery: String,
    },
    Refused {
        delivery: String,
        reason: String,
    },
}
