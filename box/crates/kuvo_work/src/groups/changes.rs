//! Client requests accepted by a group; all input is checked on the owner.
use super::{
    clock,
    store::{Group, Kept, Meeting, Record, Status},
    view::Member,
};
use crate::bots::{here::plain_name_of, job::stamp};
use http::StatusCode;
use jiff::tz::TimeZone;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug)]
pub struct Error {
    pub status: StatusCode,
    pub message: String,
}

fn bad(message: impl Into<String>) -> Error {
    Error {
        status: StatusCode::BAD_REQUEST,
        message: message.into(),
    }
}
fn missing(id: &str) -> Error {
    Error {
        status: StatusCode::NOT_FOUND,
        message: format!("There’s no bot “{id}”."),
    }
}

fn members(given: &Value, joinable: &[Member], strict: bool) -> Result<Vec<String>, Error> {
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    if let Some(items) = given.as_array() {
        for item in items {
            if let Some(id) = item.as_str() {
                if seen.insert(id) {
                    members.push(id.to_owned());
                }
            } else if strict {
                return Err(bad("Those aren’t bots."));
            }
        }
    } else if strict {
        return Err(bad("Those aren’t bots."));
    }
    if members.len() < 2 {
        return Err(bad("A group chat needs at least two bots."));
    }
    if let Some(id) = members
        .iter()
        .find(|id| !joinable.iter().any(|bot| bot.joinable && &bot.id == *id))
    {
        return Err(missing(id));
    }
    Ok(members)
}

fn name(given: Option<&Value>) -> Result<String, Error> {
    let name = plain_name_of(given);
    if name.is_empty() {
        Err(bad("A group chat needs a name."))
    } else {
        Ok(name)
    }
}

fn purpose(given: &Value) -> Option<String> {
    given
        .as_str()
        .map(str::trim)
        .filter(|purpose| !purpose.is_empty())
        .map(str::to_owned)
}

fn meeting(
    given: &Value,
    before: Option<&Meeting>,
    zone: &TimeZone,
    now: i64,
) -> Result<Option<Meeting>, Error> {
    if given.is_null() {
        return Ok(None);
    }
    let plan = serde_json::from_value(given.clone()).map_err(|_| bad("That isn't a meeting."))?;
    clock::plan(plan, before, zone, now).map(Some).map_err(bad)
}

fn id() -> Result<String, Error> {
    let mut bytes = [0u8; 10];
    getrandom::fill(&mut bytes).map_err(|_| Error {
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "No group ID could be made.".into(),
    })?;
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    Ok(format!(
        "grp_{}",
        bytes
            .iter()
            .map(|byte| char::from(alphabet[usize::from(*byte) % alphabet.len()]))
            .collect::<String>()
    ))
}

pub fn make(given: &Value, joinable: &[Member], zone: &TimeZone, now: i64) -> Result<Kept, Error> {
    let object = given
        .as_object()
        .ok_or_else(|| bad("That isn’t a group chat to make."))?;
    let name = name(object.get("name"))?;
    let members = members(&given["members"], joinable, false)?;
    let purpose = purpose(&given["purpose"]);
    let meeting = meeting(&given["meeting"], None, zone, now)?;
    let now = jiff::Timestamp::from_second(now)
        .map(|now| now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|_| stamp());
    let group = Group {
        id: id()?,
        name,
        purpose,
        members,
        seats: BTreeMap::new(),
        seat_boxes: None,
        heard: BTreeMap::new(),
        agent_seats: None,
        created: now.clone(),
        viewed: Some(now),
        retracted: None,
        undo_receipts: BTreeMap::new(),
        meeting,
        other: BTreeMap::new(),
    };
    Ok(Kept {
        record: Record::new(group),
        messages: vec![],
    })
}

/// A participant leaving carries its seat address for the runner to drop after
/// the edited record is published. Validation never partially changes a group.
#[derive(Debug)]
pub struct Edited {
    pub group: Group,
    pub leaving: Vec<(String, String)>,
}

pub fn edit(
    record: &Record,
    given: &Value,
    joinable: &[Member],
    zone: &TimeZone,
    now: i64,
) -> Result<Edited, Error> {
    if record.restore_review {
        return Err(Error {
            status: StatusCode::CONFLICT,
            message: "Review the recovered group work before starting this chat.".into(),
        });
    }
    if record.status == Status::Held {
        return Err(Error {
            status: StatusCode::CONFLICT,
            message: "That chat is moving.".into(),
        });
    }
    let object = given
        .as_object()
        .ok_or_else(|| bad("That isn’t a change to a group chat."))?;
    let mut group = record.group.clone();
    let mut leaving = Vec::new();
    if object.contains_key("name") {
        group.name = name(object.get("name"))?;
    }
    if let Some(given) = object.get("purpose") {
        group.purpose = purpose(given);
    }
    if let Some(given) = object.get("members") {
        let members = members(given, joinable, true)?;
        for bot in group.members.iter().filter(|bot| !members.contains(bot)) {
            if let Some(seat) = group.seats.remove(bot) {
                leaving.push((bot.clone(), seat));
            }
            group.heard.remove(bot);
            if let Some(retracted) = group.retracted.as_mut() {
                retracted.remove(bot);
            }
        }
        group.members = members;
    }
    if let Some(given) = object.get("meeting") {
        group.meeting = meeting(given, group.meeting.as_ref(), zone, now)?;
    }
    Ok(Edited { group, leaving })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bot(id: &str) -> Member {
        Member {
            id: id.into(),
            name: id.into(),
            look: None,
            session: format!("ses_{id}"),
            directory: "".into(),
            agents: true,
            computer: None,
            key: None,
            joinable: true,
        }
    }

    #[test]
    fn make_and_edit_validates_the_whole_change() {
        let bots = [bot("bot_a"), bot("bot_b"), bot("bot_c")];
        let now = 1_793_181_600;
        let made = make(&json!({"name":"  A\tgroup  ","members":["bot_a","bot_a","bot_b"],"purpose":"  Plan  "}),&bots,&TimeZone::UTC,now).unwrap();
        assert_eq!(made.record.group.name, "A group");
        assert_eq!(made.record.group.members, ["bot_a", "bot_b"]);
        assert_eq!(made.record.group.purpose.as_deref(), Some("Plan"));
        let refused = edit(
            &made.record,
            &json!({"name":"New","members":["bot_a","bot_z"]}),
            &bots,
            &TimeZone::UTC,
            now,
        )
        .unwrap_err();
        assert_eq!(refused.status, StatusCode::NOT_FOUND);
        assert_eq!(made.record.group.name, "A group");
        let edited = edit(
            &made.record,
            &json!({"members":["bot_b","bot_c"],"purpose":null}),
            &bots,
            &TimeZone::UTC,
            now,
        )
        .unwrap();
        assert_eq!(edited.group.members, ["bot_b", "bot_c"]);
        assert!(edited.group.purpose.is_none());
    }
}
