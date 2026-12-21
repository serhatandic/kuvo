//! Group chats are hosted independently of the leader's current computer. Every
//! read and write carries the opening host, including after a move.
use crate::{
    BoxClient, Error, Result,
    line::{Said, Watch},
    paths,
    transport::Request,
};
use serde::de::DeserializeOwned;

pub use kuvo_protocol::group_chats::{
    Admission, Candidates, ClientCommand, ClientReceipt, DeliveryStatus, EndKind, FEATURE, MessageKind, GroupChatDetail, GroupChatList, GroupChatState, GroupChatSummary,
};
pub use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsCandidatesStatus200CandidatesItemPerson as Person, GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMember as Member,
    GetKuvoGroupChatsIdStatus200MembersItem as Participant, GetKuvoGroupChatsIdStatus200Result as GroupChatResult, GetKuvoGroupChatsIdStatus200PageMessagesItem as Message,
    GetKuvoGroupChatsStatus200ComputersItem as Computer, GetKuvoGroupChatsStatus200ComputersItemFreshness as Freshness,
    GetKuvoGroupChatsStatus200GroupChatsItemGroupChat as Reference, PostKuvoGroupChatsIdSendRequest as SendMessage, PostKuvoGroupChatsIdStartWorkRequest as StartWork,
    PostKuvoGroupChatsIdStopRequest as Stop, PostKuvoGroupChatsIdViewedRequest as Viewed, PostKuvoGroupChatsRequest as Create,
};

/// Unlike a complete snapshot, a page cannot replace an unread page.
/// On overflow discard the subscription and resume from the last drawn cursor.
pub struct Feed<T> {
    _watch: Watch,
    updates: async_channel::Receiver<Result<Option<T>>>,
}

impl<T: DeserializeOwned + Send + 'static> Feed<T> {
    fn channel() -> (impl Fn(Said) + Send + Sync + 'static, async_channel::Receiver<Result<Option<T>>>) {
        let (tx, updates) = async_channel::bounded(32);
        let sink = move |said| {
            let event = match said {
                Said::Data(value) => serde_json::from_value(value).map(Some).map_err(|e| Error::BadAnswer(e.to_string())),
                Said::Gap | Said::Fresh => Ok(None),
                Said::Refused(why) => Err(Error::Refused(why)),
            };
            if tx.try_send(event).is_err() {
                tx.close();
            }
        };
        (sink, updates)
    }

    /// None asks the reader to resubscribe.
    pub async fn next(&self) -> Result<Option<T>> {
        self.updates.recv().await.unwrap_or(Ok(None))
    }
}

impl BoxClient {
    pub fn group_chats(&self) -> Result<GroupChatList> {
        self.get("kuvo/group_chats")
    }

    pub fn follow_group_chats(&self) -> Feed<GroupChatList> {
        let (sink, updates) = Feed::channel();
        let watch = self.line().watch("kuvo/group_chats/stream".into(), sink);
        Feed { _watch: watch, updates }
    }

    pub fn group_chat_candidates(&self) -> Result<Candidates> {
        self.get("kuvo/group_chats/candidates")
    }

    pub fn group_chat_detail(&self, group_chat: &Reference, after: u64) -> Result<GroupChatDetail> {
        self.get(&format!("kuvo/group_chats/{}?host={}&after={after}", paths::segment(&group_chat.id), paths::query_value(&group_chat.host)))
    }

    pub fn follow_group_chat(&self, group_chat: &Reference, after: u64) -> Feed<GroupChatDetail> {
        let (sink, updates) = Feed::channel();
        let watch = self.line().watch(
            format!("kuvo/group_chats/{}/events?host={}&after={after}", paths::segment(&group_chat.id), paths::query_value(&group_chat.host)),
            sink,
        );
        Feed { _watch: watch, updates }
    }

    pub fn group_chat_command(&self, command: &ClientCommand) -> Result<ClientReceipt> {
        use ClientCommand::*;
        use serde_json::json;
        let (request, operation) = match command {
            Create(c) => (Request::post("kuvo/group_chats", json!(c)), &c.operation),
            Send(c) => (Request::post(format!("kuvo/group_chats/{}/send", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Stop(c) => (Request::post(format!("kuvo/group_chats/{}/stop", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Viewed(c) => (Request::post(format!("kuvo/group_chats/{}/viewed", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            StartWork(c) => (Request::post(format!("kuvo/group_chats/{}/start-work", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
        };
        let receipt: ClientReceipt = self.value(&request)?;
        if receipt.operation != *operation {
            return Err(Error::BadAnswer("Couldn’t confirm this request.".into()));
        }
        Ok(receipt)
    }
}
