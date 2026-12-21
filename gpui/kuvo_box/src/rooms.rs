//! Rooms are hosted independently of the leader's current computer. Every
//! read and write carries the opening host, including after a move.
use crate::{
    BoxClient, Error, Result,
    line::{Said, Watch},
    paths,
    transport::Request,
};
use serde::de::DeserializeOwned;

pub use kuvo_protocol::rooms::{
    Admission, Candidates, ClientCommand, ClientReceipt, DeliveryStatus, EndKind, FEATURE, MessageKind, RoomDetail, RoomList, RoomState, RoomSummary,
};
pub use kuvo_protocol::routes::types::{
    GetKuvoRoomsCandidatesStatus200CandidatesItemPerson as Person, GetKuvoRoomsCandidatesStatus200CandidatesItemPersonMember as Member,
    GetKuvoRoomsIdStatus200MembersItem as Participant, GetKuvoRoomsIdStatus200PageMessagesItem as Message,
    GetKuvoRoomsStatus200ComputersItem as Computer, GetKuvoRoomsStatus200ComputersItemFreshness as Freshness,
    GetKuvoRoomsStatus200RoomsItemRoom as Reference, PostKuvoRoomsIdSendRequest as SendMessage, PostKuvoRoomsIdStartWorkRequest as StartWork,
    PostKuvoRoomsIdStopRequest as Stop, PostKuvoRoomsIdViewedRequest as Viewed, PostKuvoRoomsRequest as Create,
};

fn route(room: &Reference, suffix: &str) -> String {
    format!("kuvo/rooms/{}{suffix}", paths::segment(&room.id))
}

fn read(room: &Reference, suffix: &str, after: u64) -> String {
    format!("{}?host={}&after={after}", route(room, suffix), paths::query_value(&room.host))
}

/// Unlike a complete snapshot, a page cannot replace an unread page.
/// On overflow discard the subscription and resume from the last drawn cursor.
pub struct Feed<T> {
    _watch: Watch,
    updates: async_channel::Receiver<Result<Option<T>>>,
}

impl<T: DeserializeOwned + Send + 'static> Feed<T> {
    fn new(client: &BoxClient, path: String) -> Self {
        let (tx, updates) = async_channel::bounded(32);
        let watch = client.line().watch(path, move |said| {
            let event = match said {
                Said::Data(value) => serde_json::from_value(value).map(Some).map_err(|e| Error::BadAnswer(e.to_string())),
                Said::Gap | Said::Fresh => Ok(None),
                Said::Refused(why) => Err(Error::Refused(why)),
            };
            if tx.try_send(event).is_err() {
                tx.close();
            }
        });
        Self { _watch: watch, updates }
    }

    /// None asks the reader to resubscribe.
    pub async fn next(&self) -> Result<Option<T>> {
        self.updates.recv().await.unwrap_or(Ok(None))
    }
}

impl BoxClient {
    pub fn rooms(&self) -> Result<RoomList> {
        self.get("kuvo/rooms")
    }

    pub fn follow_rooms(&self) -> Feed<RoomList> {
        Feed::new(self, "kuvo/rooms/stream".into())
    }

    pub fn room_candidates(&self) -> Result<Candidates> {
        self.get("kuvo/rooms/candidates")
    }

    pub fn room(&self, room: &Reference, after: u64) -> Result<RoomDetail> {
        self.get(&read(room, "", after))
    }

    pub fn follow_room(&self, room: &Reference, after: u64) -> Feed<RoomDetail> {
        Feed::new(self, read(room, "/events", after))
    }

    pub fn room_command(&self, command: &ClientCommand) -> Result<ClientReceipt> {
        use ClientCommand::*;
        use serde_json::json;
        let (path, body, operation) = match command {
            Create(c) => ("kuvo/rooms".to_owned(), json!(c), &c.operation),
            Send(c) => (route(&c.room, "/send"), json!(c), &c.operation),
            Stop(c) => (route(&c.room, "/stop"), json!(c), &c.operation),
            Viewed(c) => (route(&c.room, "/viewed"), json!(c), &c.operation),
            StartWork(c) => (route(&c.room, "/start-work"), json!(c), &c.operation),
        };
        let receipt: ClientReceipt = self.value(&Request::post(path, body))?;
        if receipt.operation != *operation {
            return Err(Error::BadAnswer("Couldn’t confirm this request.".into()));
        }
        Ok(receipt)
    }
}
