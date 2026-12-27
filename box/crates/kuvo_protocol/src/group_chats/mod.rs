//! Group chats v2. All times are Unix milliseconds. Sequences start at one and
//! after=0 reads from the beginning. Names are display data, never authority.
//! The client routes are generated from group_chats.rs. Reuse the same enums in
//! agent calls, peer mail and the durable host record.
use serde::{Deserialize, Serialize};
use std::fmt;

mod mail;
mod tools;
pub use mail::*;
pub use tools::*;

pub use crate::routes::{
    get_kuvo_group_chats::Status200 as GroupChatList,
    get_kuvo_group_chats_candidates::Status200 as Candidates,
    get_kuvo_group_chats_id::Status200 as GroupChatDetail,
    post_kuvo_group_chats::Status200 as ClientReceipt,
    types::{
        GetKuvoGroupChatsIdStatus200MembersItemAdmission as Admission,
        GetKuvoGroupChatsIdStatus200PageMessagesItemKind as MessageKind,
        GetKuvoGroupChatsIdStatus200ResultTasksItemStatus as TaskStatus,
        GetKuvoGroupChatsIdStatus200Stage as Stage, GetKuvoGroupChatsStatus200GroupChatsItem as GroupChatSummary,
        GetKuvoGroupChatsStatus200GroupChatsItemEnd as EndKind,
        GetKuvoGroupChatsStatus200GroupChatsItemState as GroupChatState,
        GetKuvoGroupChatsStatus200ComputersItemFreshness as Freshness,
        PostKuvoGroupChatsStatus200Status as DeliveryStatus,
    },
};

impl GroupChatSummary {
    /// The mark beside it in a list, from what its computer last said of it.
    pub fn mark(&self) -> Option<crate::bot_words::Mark> {
        let waiting = self.waiting == Some(true);
        let first = self.state == GroupChatState::AwaitingPurpose;
        crate::bot_words::Chat {
            asking: first || self.waits_for_you.as_ref().and_then(|n| n.as_u64()).is_some_and(|n| n > 0),
            working: !first && !waiting && self.state != GroupChatState::Resting,
            waiting,
            unread: self.unread,
            away: self.freshness != Freshness::Fresh,
        }
        .mark()
    }

    /// What goes on in it, in a few words beside its name: what it waits for, who does what, or how
    /// it came to rest.
    pub fn goes_on(&self) -> &str {
        if self.freshness != Freshness::Fresh {
            return self.notice.as_deref().unwrap_or_default();
        }
        if self.state == GroupChatState::AwaitingPurpose {
            return "Waiting for your first message";
        }
        if self.waits_for_you.as_ref().and_then(|n| n.as_u64()).is_some_and(|n| n > 0) {
            return "Needs your answer";
        }
        if let Some(attention) = self.attention.as_deref().filter(|words| !words.is_empty()) {
            return attention;
        }
        match self.end {
            _ if !self.status.is_empty() => self.status.trim_end_matches('…'),
            Some(EndKind::Decided) => "Decided",
            Some(EndKind::Open) => "Still open",
            Some(EndKind::Stopped) => "Stopped by you",
            Some(EndKind::Incomplete) => "Incomplete",
            // (No result yet: the last thing said there.)
            None => &self.activity,
        }
    }
}

/// How a word this version doesn't know is read where its row must stay: a chat's list, page and
/// messages. Each claims nothing: a state with nothing going on (its `status` says what does), a
/// computer still being checked, and a message drawn as what was said (its page can't miss one).
pub(crate) fn read_as(set: &crate::shape::Shape) -> Option<&'static str> {
    use crate::later::Shaped;
    [
        (GroupChatState::SHAPE, "resting"),
        (Freshness::SHAPE, "checking"),
        (MessageKind::SHAPE, "speech"),
    ]
    .into_iter()
    .find_map(|(known, word)| (known == set).then_some(word))
}

pub const FEATURE: &str = "group_chats";
/// Shapes are read strictly, so computers take part together only on the same version.
pub const PEER_FEATURE: &str = "group_chats.v2";
/// Reads what the person asked for with a part (`GroupChatAssignment.asked`) and lets whoever got
/// it say no after it began. Without it, work starts only once the person said yes on the card.
pub const WISHES_FEATURE: &str = "group_chats.wishes";
/// Reads what each part of a finish comes from (`Assignment.from`). A computer without it hands out
/// what the person asked for, and asks them about anything else.
pub const FROM_FEATURE: &str = "group_chats.from";
/// Takes files with a message and brings them to its members. A computer without it reads where
/// each file is, in the message's words.
pub const FILES_FEATURE: &str = "group_chats.files";

/// Says when a chat was made (`createdAt`) in a list that asks for it (`created=1`), and reads it in
/// another computer's. An app or a computer without it refuses a list that says it.
pub const CREATED_FEATURE: &str = "group_chats.created";

/// Renames and deletes a group chat, and takes a deleted one out of its members' conversations.
pub const MANAGE_FEATURE: &str = "group_chats.manage";
/// Stops a part that had begun once the leader calls it off, and asks whether one that was cut off
/// long ago is still its own before it goes on. A part is only given on from a computer that does.
pub const CALL_OFF_FEATURE: &str = "group_chats.call_off";
/// Opens a group chat at its last page (`newest=1`) and gives the page before a message (`before`).
pub const NEWEST_FEATURE: &str = "group_chats.newest";

/// Host-generated opaque component. Never accept paths or the peer spool.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct GroupChatId(String);

impl TryFrom<String> for GroupChatId {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let suffix = value.strip_prefix("group_chat_").ok_or("expected group_chat_ ID")?;
        if suffix.is_empty()
            || value.len() > 128
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err("invalid group chat ID");
        }
        Ok(Self(value))
    }
}

impl GroupChatId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// COMPAT(2027-03-11): What a group chat of 0.7.2 (`grp_…`) is called today. Pins, items and links still name
    /// the old one. Goes with `old_groups`.
    pub fn of_earlier(id: &str) -> Option<Self> {
        let rest = id.strip_prefix("grp_")?;
        let known = !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        known.then(|| format!("group_chat_grp{rest}").parse().ok()).flatten()
    }
}

impl std::str::FromStr for GroupChatId {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.to_owned().try_into()
    }
}

impl fmt::Display for GroupChatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Opening host supplies both fields. Host is its stable computer key, even
/// after a leader moves. Routes must validate path ID against this pair.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupChatRef {
    pub host: String,
    pub id: GroupChatId,
}

/// The directory pins a pick to one identity, collapsing bot root aliases.
/// A fresh admission gets a reserved Session identity before dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberId {
    Bot(String),
    Session(String),
}

/// The host stamps ID, sequence, time, kind and attribution. Authors supply
/// public words, reply targets and attachment references. Only users route
/// mentions. System rows and the sole result reference come from the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub sequence: u64,
    pub at: u64,
    pub kind: MessageKind,
    pub author: Option<MemberId>,
    pub text: String,
    pub reply_to: Option<u64>,
    pub mentions: Vec<MemberId>,
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<SharedFile>,
    pub result_id: Option<String>,
    /// The question of a result the person answers with this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<String>,
    /// The turn that wrote it. The host stamps it from the authenticated call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
}

/// A file that came with a message. It stays on `computer`, where it was attached, named by its
/// SHA-256. Each member's computer brings its own copy from there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedFile {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub computer: String,
    /// Members that couldn't open it when they last tried.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<MissingFile>,
    /// Where the member reading this has it. Never leaves its computer.
    #[serde(skip)]
    pub path: Option<String>,
}

/// `why` goes on from "can't be opened:", in plain words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingFile {
    pub member: MemberId,
    pub why: String,
}

/// One exact turn in a member's own conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub computer: String,
    pub conversation: String,
    pub prompt: String,
}

/// Host binds the decision revision and selected voice. Destination owner
/// resolves conversation, computer and prompt before a grant is dispatched.
/// A reply must match every field, including the authenticated origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GrantKey {
    pub group_chat: GroupChatRef,
    pub revision: u64,
    pub grant: String,
    pub member: MemberId,
    pub computer: String,
    pub conversation: String,
    pub prompt: String,
}

impl GrantKey {
    /// The leader's own turn that opened the chat. It can plan in it, and is
    /// asked to once if that turn ends without a plan.
    pub fn opening(group_chat: &GroupChatRef) -> String {
        format!("{}_open", group_chat.id.as_str())
    }

    pub fn opens(&self) -> bool {
        self.grant == Self::opening(&self.group_chat)
    }
}

/// The actor chooses purpose, need and question. Only public context is
/// forwarded, with eligible choices computed by the host. `since` is when the
/// turn was given and never moves. No amount of time ends a turn by itself.
/// `through` is the last message there was then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub key: GrantKey,
    pub kind: GrantKind,
    pub question: String,
    pub needs: Vec<Need>,
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub through: u64,
    /// It's about work already handed out, not about what is discussed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GrantKind {
    Plan,
    Choose,
    Speak,
    Mention,
    Record,
}

/// Stable key allocated by the host from the frozen plan. Resolve binds a
/// frozen objection to one answer and at most one rebuttal by its author.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Need {
    pub point: String,
    pub stage: Stage,
    pub source: String,
    pub objection: Option<String>,
    #[serde(default)]
    pub rebuttal: bool,
}

/// The leader supplies findings. The actor validates and freezes them and
/// stamps the ID and outcome. A chat can have several, each saying what
/// changed. Task IDs and delivery progress live beside the immutable result.
/// `fallback` marks records an older version wrote by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatResult {
    pub id: String,
    pub end: EndKind,
    pub fallback: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    pub decided: Vec<Decision>,
    pub open: Vec<OpenPoint>,
    pub assignments: Vec<Assignment>,
}

/// The serving computer forwards only validated route bodies. Use the same
/// generated request types for local delivery and authenticated forwarding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "action", content = "body")]
pub enum ClientCommand {
    Create(crate::routes::post_kuvo_group_chats::Request),
    Send(crate::routes::post_kuvo_group_chats_id_send::Request),
    Stop(crate::routes::post_kuvo_group_chats_id_stop::Request),
    Viewed(crate::routes::post_kuvo_group_chats_id_viewed::Request),
    Answer(crate::routes::post_kuvo_group_chats_id_answer::Request),
    GoOn(crate::routes::post_kuvo_group_chats_id_go_on::Request),
    Lead(crate::routes::post_kuvo_group_chats_id_lead::Request),
    Rename(crate::routes::post_kuvo_group_chats_id_rename::Request),
    Delete(crate::routes::post_kuvo_group_chats_id_delete::Request),
}
