//! The stand-in's own group chats, as `kuvo/group_chats` lists them: "Launch crew" mid-discussion, "Design review"
//! and "Weekly planning" at rest. They came from 0.7.2, as their ids say, so what still names them there opens them.

use serde_json::{Value, json};

/// A box's answer for one group chat, which the others are made from.
pub(super) fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../box/crates/kuvo_protocol/tests/group_chats/detail.json")).expect("the fixture reads")
}

pub(super) fn sample(now: f64) -> Vec<Value> {
    let chat = |id: &str, name: &str, days: f64, members: &[&str], said: Value| {
        let mut row = fixture()["summary"].take();
        for over in ["end", "attention", "waiting", "notice"] {
            row.as_object_mut().expect("a summary").remove(over);
        }
        row["groupChat"]["id"] = id.into();
        row["name"] = name.into();
        row["createdAt"] = ((now - days * 86_400_000.) as u64).into();
        row["leader"] = members[0].into();
        row["otherMembers"] = members[1..].iter().map(|bot| json!({ "bot": bot })).collect();
        row["sessionProviders"] = json!({});
        row["waitsForYou"] = 0.into();
        for (field, value) in said.as_object().expect("fields") {
            row[field] = value.clone();
        }
        row
    };
    vec![
        chat("group_chat_grplaunch", "Launch crew", 9., &["bot_mira", "bot_release", "bot_docs"],
            json!({ "state": "discussing", "unread": true, "timeWords": "12m", "activity": "Mira: The sign-up fix is good to go: I ran its tests against staging and all 10 pass." })),
        chat("group_chat_grpdesign", "Design review", 3., &["bot_mira", "bot_inbox"],
            json!({ "state": "resting", "unread": false, "timeWords": "2d", "activity": "Mira: We agree on the cards; the FAQ needs answers first." })),
        chat("group_chat_grpplanning", "Weekly planning", 30., &["bot_release", "bot_docs"],
            json!({ "state": "awaitingPurpose", "unread": false, "timeWords": "", "activity": "Plan the week on Mondays" })),
    ]
}

/// One of the list's rows, opened: nothing in it but its last line.
pub(super) fn opened(row: &Value) -> Value {
    let mut detail = fixture();
    let member = detail["members"][0].clone();
    let bots = std::iter::once(&row["leader"]).chain(row["otherMembers"].as_array().into_iter().flatten().map(|who| &who["bot"])).filter(|bot| bot.is_string());
    detail["members"] = bots.map(|bot| {
        let mut member = member.clone();
        member["person"]["member"] = json!({ "bot": bot });
        member["person"]["name"] = bot.as_str().expect("an id").trim_start_matches("bot_").into();
        member
    }).collect();
    for over in ["result", "rest"] {
        detail.as_object_mut().expect("a chat").remove(over);
    }
    for none in ["results", "asks", "deliveries"] {
        detail[none] = json!([]);
    }
    detail["status"] = "".into();
    detail["page"] = json!({ "after": 0, "through": 1, "more": false, "messages": [{ "sequence": 1, "at": 123, "timeWords": row["timeWords"], "kind": "speech", "author": { "bot": row["leader"] }, "text": row["activity"] }] });
    detail["summary"] = row.clone();
    detail
}
