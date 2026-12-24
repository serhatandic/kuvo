//! Group chats are hosted independently of the leader's current computer. Every
//! read and write carries the opening host, including after a move.
use crate::gate::Gate;
use crate::{
    BoxClient, Error, Result,
    asks::{Answer, Asks},
    line::{Said, Watch},
    messages,
    paths,
    transport::Request,
};
use serde::de::DeserializeOwned;

pub use kuvo_protocol::bot_words::MarkKind;
pub use kuvo_protocol::group_chats::{
    Admission, Candidates, ClientCommand, ClientReceipt, DeliveryStatus, EndKind, CREATED_FEATURE, FEATURE, FILES_FEATURE, MessageKind, GroupChatDetail, GroupChatList, GroupChatState, GroupChatSummary,
};
pub use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsCandidatesStatus200CandidatesItemPerson as Person, GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMember as Member,
    GetKuvoGroupChatsIdStatus200MembersItem as Participant, GetKuvoGroupChatsIdStatus200PageMessagesItem as Message, GetKuvoGroupChatsIdStatus200PageMessagesItemFilesItem as SentFile, GetKuvoGroupChatsIdStatus200Result as GroupChatResult,
    GetKuvoGroupChatsIdStatus200Waiting as Waiting, GetKuvoGroupChatsIdStatus200WaitingWhy as Why, GetKuvoGroupChatsStatus200ComputersItem as Computer,
    GetKuvoGroupChatsStatus200ComputersItemFreshness as Freshness, GetKuvoGroupChatsStatus200GroupChatsItemGroupChat as Reference,
    PostKuvoGroupChatsIdAnswerRequest as AnswerAsk, PostKuvoGroupChatsIdGoOnRequest as GoOn, PostKuvoGroupChatsIdLeadRequest as Lead, PostKuvoGroupChatsIdSendRequest as SendMessage, PostKuvoGroupChatsIdSendRequestFilesItem as SendFile, PostKuvoGroupChatsIdSendRequestPastedItem as Pasted, PostKuvoGroupChatsIdStopRequest as Stop,
    PostKuvoGroupChatsIdViewedRequest as Viewed, PostKuvoGroupChatsRequest as Create,
};

/// `route`, asking when each chat was made where the box can say (one that can't refuses to be asked).
// COMPAT(2027-06-24): a box before `group_chats.created`. Goes when every supported box has it.
fn asked(route: &str, created: bool) -> String {
    if created { format!("{route}?created=1") } else { route.to_owned() }
}

/// Unlike a complete snapshot, a page cannot replace an unread page.
/// On overflow discard the subscription and resume from the last drawn cursor.
pub struct Feed<T> {
    _watch: Watch,
    updates: async_channel::Receiver<Result<Option<T>>>,
}

impl<T: DeserializeOwned + Send + 'static> Feed<T> {
    fn channel(route: String) -> (impl Fn(Said) + Send + Sync + 'static, async_channel::Receiver<Result<Option<T>>>) {
        let (tx, updates) = async_channel::bounded(32);
        let asked = Request::get(route);
        let sink = move |said| {
            let event = match said {
                Said::Data(value) => crate::client::read_value(&asked, &value).map(Some),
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

/// What the chat asks the person, as any conversation's asks are read.
pub fn asks(detail: &GroupChatDetail) -> Asks {
    let asks = serde_json::to_value(&detail.asks).unwrap_or_default();
    serde_json::from_value(serde_json::json!({ "asks": asks })).unwrap_or_default()
}

/// What a member posted to a group chat: a message, by its place there, or a result, by its id.
#[derive(Clone, Debug, PartialEq)]
pub enum Post {
    Message(u64),
    Result(String),
}

/// The conversation a member works in; none while it isn't known.
pub fn conversation_of(person: &Person) -> Option<&str> {
    person.conversation.as_deref().or(match &person.member {
        Member::Session(session) => Some(&session.session),
        Member::Bot(_) => None,
    })
}

impl BoxClient {
    /// The person's answer to what the chat asks, from its card.
    pub fn answer_group_chat(&self, group_chat: &Reference, ask: &str, answer: &Answer) -> Result<ClientReceipt> {
        let (yes, text) = match answer {
            Answer::Questions { answers } => (true, answers.values().find_map(|text| text.as_str()).map(str::to_owned)),
            Answer::Proposal { answer, .. } => (*answer == "once", None),
            Answer::Dismiss { .. } => (false, None),
            _ => return Err(Error::BadAnswer("This group chat can’t take that answer.".into())),
        };
        let answer = AnswerAsk { operation: Self::new_id(), group_chat: group_chat.clone(), ask: ask.to_owned(), yes, text };
        self.group_chat_command(&ClientCommand::Answer(answer))
    }

    pub fn group_chats(&self) -> Result<GroupChatList> {
        self.get(&asked("kuvo/group_chats", self.advertised(CREATED_FEATURE)))
    }

    /// What `person` did in the turn that posted a message to the group chat (or a result, by its
    /// id), newest first, from its conversation on its own computer.
    pub fn group_steps(&self, person: &Person, group_chat: &Reference, post: &Post) -> Result<Vec<messages::Message>> {
        #[derive(serde::Deserialize)]
        struct Steps {
            data: Vec<messages::Message>,
        }
        let Some(session) = conversation_of(person) else { return Ok(Vec::new()) };
        let place = self.where_is(session)?;
        let route = place.read_route(session, format!("kuvo/sessions/{}/group-steps", paths::segment(session)), "group-steps");
        let post = match post {
            Post::Message(sequence) => format!("sequence={sequence}"),
            Post::Result(result) => format!("result={}", paths::query_value(result)),
        };
        let route = format!("{route}?groupChat={}&{post}", paths::query_value(&group_chat.id));
        self.get::<Steps>(&route).map(|steps| steps.data)
    }

    pub fn follow_group_chats(&self) -> Feed<GroupChatList> {
        let route = |created| asked("kuvo/group_chats/stream", created);
        let (sink, updates) = Feed::channel(route(false));
        let box_ = self.clone();
        let watch = self.line().watch_negotiated(route(self.advertised(CREATED_FEATURE)), self.gate() == Gate::Unknown, move || {
            box_.connect().ok().map(|info| route(info.has(CREATED_FEATURE)))
        }, sink);
        Feed { _watch: watch, updates }
    }

    pub fn group_chat_candidates(&self) -> Result<Candidates> {
        self.get("kuvo/group_chats/candidates")
    }

    pub fn group_chat_detail(&self, group_chat: &Reference, after: u64) -> Result<GroupChatDetail> {
        self.get(&format!("kuvo/group_chats/{}?host={}&after={after}", paths::segment(&group_chat.id), paths::query_value(&group_chat.host)))
    }

    pub fn follow_group_chat(&self, group_chat: &Reference, after: u64) -> Feed<GroupChatDetail> {
        let route = format!("kuvo/group_chats/{}/events?host={}&after={after}", paths::segment(&group_chat.id), paths::query_value(&group_chat.host));
        let (sink, updates) = Feed::channel(route.clone());
        let watch = self.line().watch(route, sink);
        Feed { _watch: watch, updates }
    }

    pub fn group_chat_command(&self, command: &ClientCommand) -> Result<ClientReceipt> {
        use ClientCommand::{Answer, Create, GoOn, Lead, Send, Stop, Viewed};
        use serde_json::json;
        let (request, operation) = match command {
            Create(c) => (Request::post("kuvo/group_chats", json!(c)), &c.operation),
            Send(c) => (Request::post(format!("kuvo/group_chats/{}/send", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Stop(c) => (Request::post(format!("kuvo/group_chats/{}/stop", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Viewed(c) => (Request::post(format!("kuvo/group_chats/{}/viewed", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Answer(c) => (Request::post(format!("kuvo/group_chats/{}/answer", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            GoOn(c) => (Request::post(format!("kuvo/group_chats/{}/go-on", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
            Lead(c) => (Request::post(format!("kuvo/group_chats/{}/lead", paths::segment(&c.group_chat.id)), json!(c)), &c.operation),
        };
        let receipt: ClientReceipt = self.value(&request)?;
        if receipt.operation != *operation {
            return Err(Error::BadAnswer("Couldn’t confirm this request.".into()));
        }
        Ok(receipt)
    }
}
