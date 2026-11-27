//! The shared peer move driver calls the same local group actor as the
//! resident's internal move routes. It never writes that actor's files itself.
use super::{
    changes,
    service::Groups,
    store::{Group, Kept, Message, Record, Status},
};
use kuvo_peers::moves::{GroupCall, GroupMove, GroupMovePort, manifest};
use std::io;

fn error(error: changes::Error) -> io::Error {
    let kind = match error.status {
        http::StatusCode::NOT_FOUND => io::ErrorKind::NotFound,
        http::StatusCode::CONFLICT => io::ErrorKind::AlreadyExists,
        http::StatusCode::BAD_REQUEST => io::ErrorKind::InvalidData,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.message)
}

impl GroupMovePort for Groups {
    fn inspect<'a>(&'a self, id: &'a str) -> GroupCall<'a, Option<GroupMove>> {
        Box::pin(async move {
            let chat = match self.get(id).await {
                Ok(chat) => chat,
                Err(error) if error.status == http::StatusCode::NOT_FOUND => return Ok(None),
                Err(failed) => return Err(error(failed)),
            };
            let snapshot = chat.snapshot();
            let kept = &snapshot.kept;
            Ok(Some(GroupMove {
                name: kept.record.group.name.clone(),
                members: kept.record.group.members.clone(),
                held: kept.record.status == Status::Held,
                review: kept.record.restore_review,
                last: kept.messages.last().map(|message| message.id.clone()),
            }))
        })
    }
    fn hold<'a>(&'a self, id: &'a str) -> GroupCall<'a, manifest::Group> {
        Box::pin(async move {
            Ok(serde_json::from_value(
                Groups::hold(self, id).await.map_err(error)?,
            )?)
        })
    }
    fn import<'a>(
        &'a self,
        id: &'a str,
        given: manifest::Group,
        from: &'a str,
        to: &'a str,
        receipt: &'a str,
    ) -> GroupCall<'a, ()> {
        Box::pin(async move {
            let mut group: Group = serde_json::from_value(given.group)?;
            if group.id != id {
                return Err(io::ErrorKind::InvalidData.into());
            }
            // seatBoxes omits local seats. Rebase that relative address on
            // import; the conversation stays on the same physical computer.
            let before = group.seat_boxes.take().unwrap_or_default();
            let boxes: std::collections::BTreeMap<_, _> = group
                .seats
                .keys()
                .filter_map(|bot| {
                    let computer = before.get(bot).map(String::as_str).unwrap_or(from);
                    (computer != to).then(|| (bot.clone(), computer.to_owned()))
                })
                .collect();
            group.seat_boxes = (!boxes.is_empty()).then_some(boxes);
            let messages: Vec<Message> = serde_json::from_value(given.messages)?;
            let mut record = Record::new(group);
            record.status = Status::Held;
            record.move_import = Some(receipt.into());
            Groups::import(self, Kept { record, messages }, false)
                .await
                .map_err(error)
        })
    }
    fn activate<'a>(&'a self, id: &'a str) -> GroupCall<'a, ()> {
        Box::pin(async move { Groups::activate(self, id).await.map_err(error) })
    }
    fn release<'a>(&'a self, id: &'a str, receipt: Option<&'a str>) -> GroupCall<'a, bool> {
        Box::pin(async move {
            if receipt.is_none() {
                match self.forget_old_peer_recaps(id).await {
                    Ok(()) => (),
                    Err(failed) if failed.status == http::StatusCode::NOT_FOUND => {
                        return Ok(false);
                    }
                    Err(failed) => return Err(error(failed)),
                }
            }
            match Groups::release(self, id, receipt.map(str::to_owned)).await {
                Ok(()) => Ok(true),
                Err(failed) if failed.status == http::StatusCode::NOT_FOUND => Ok(false),
                Err(failed) => Err(error(failed)),
            }
        })
    }
    fn has_bot(&self, id: &str) -> bool {
        self.local_bot_exists(id)
    }
}
