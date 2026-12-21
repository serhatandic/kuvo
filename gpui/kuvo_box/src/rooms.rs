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
    pub fn rooms(&self) -> Result<RoomList> {
        self.get("kuvo/rooms")
    }

    pub fn follow_rooms(&self) -> Feed<RoomList> {
        let (sink, updates) = Feed::channel();
        let watch = self.line().watch("kuvo/rooms/stream".into(), sink);
        Feed { _watch: watch, updates }
    }

    pub fn room_candidates(&self) -> Result<Candidates> {
        self.get("kuvo/rooms/candidates")
    }

    pub fn room(&self, room: &Reference, after: u64) -> Result<RoomDetail> {
        self.get(&format!("kuvo/rooms/{}?host={}&after={after}", paths::segment(&room.id), paths::query_value(&room.host)))
    }

    pub fn follow_room(&self, room: &Reference, after: u64) -> Feed<RoomDetail> {
        let (sink, updates) = Feed::channel();
        let watch = self.line().watch(
            format!("kuvo/rooms/{}/events?host={}&after={after}", paths::segment(&room.id), paths::query_value(&room.host)),
            sink,
        );
        Feed { _watch: watch, updates }
    }

    pub fn room_command(&self, command: &ClientCommand) -> Result<ClientReceipt> {
        use ClientCommand::*;
        use serde_json::json;
        let (request, operation) = match command {
            Create(c) => (Request::post("kuvo/rooms", json!(c)), &c.operation),
            Send(c) => (Request::post(format!("kuvo/rooms/{}/send", paths::segment(&c.room.id)), json!(c)), &c.operation),
            Stop(c) => (Request::post(format!("kuvo/rooms/{}/stop", paths::segment(&c.room.id)), json!(c)), &c.operation),
            Viewed(c) => (Request::post(format!("kuvo/rooms/{}/viewed", paths::segment(&c.room.id)), json!(c)), &c.operation),
            StartWork(c) => (Request::post(format!("kuvo/rooms/{}/start-work", paths::segment(&c.room.id)), json!(c)), &c.operation),
        };
        let receipt: ClientReceipt = self.value(&request)?;
        if receipt.operation != *operation {
            return Err(Error::BadAnswer("Couldn’t confirm this request.".into()));
        }
        Ok(receipt)
    }
}
