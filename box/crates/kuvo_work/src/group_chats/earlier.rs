//! Reads a group chat saved by the version before they stayed open. The old file is
//! never changed. Opening one starts nothing: what was closed rests, and what
//! was waiting goes on from the same question.
use super::*;
use serde_json::{Value, json};

/// The fixed time every invitation and turn had then.
const CUTOFF: u64 = 10 * 60 * 1000;

fn since(owner: &mut Value) -> Value {
    owner
        .as_object_mut()
        .and_then(|fields| fields.shift_remove("answerBy"))
        .and_then(|by| by.as_u64())
        .map_or(Value::Null, |by| by.saturating_sub(CUTOFF).into())
}

fn each<'a>(value: &'a mut Value, field: &str) -> impl Iterator<Item = &'a mut Value> {
    value[field].as_array_mut().into_iter().flatten()
}

fn grant(grant: &mut Value, through: &Value) {
    if grant.is_object() {
        grant["since"] = since(grant);
        grant["through"] = through.clone();
    }
}

/// A page someone read is kept with its receipt.
pub(super) fn page(page: Option<&mut Value>) {
    if let Some(page) = page
        && page["state"] == "closed"
    {
        page["state"] = "resting".into();
    }
}

/// What another computer sent, or was sent.
pub(super) fn mail(mail: &mut Value) {
    page(mail.pointer_mut("/body/page"));
    page(mail.pointer_mut("/body/receipt/outcome/page"));
    // Handing out the work was a command of its own. Now it answers what the result asks.
    if let Some(command) = mail.pointer_mut("/body/command")
        && command["action"] == "start-work"
    {
        let old = command["body"].take();
        *command = json!({"action":"answer","body":{
            "operation":old["operation"],"groupChat":old["groupChat"],"yes":true,
            "ask":format!("split:{}", old["resultId"].as_str().unwrap_or_default())
        }});
    }
    if let Some(outcome) = mail.pointer_mut("/body/outcome")
        && ["finished", "stalled", "expired"].iter().any(|old| outcome == old)
    {
        *outcome = "noReply".into();
    }
}

pub(super) fn read(bytes: &[u8]) -> Reply<GroupChat> {
    let mut chat: Value = serde_json::from_slice(bytes)?;
    chat["kuvo"] = 2.into();
    let at = chat["updatedAt"].clone();
    let closed = chat["state"] == "closed";
    let rows = chat["messages"].as_array().cloned().unwrap_or_default();
    let last = rows.last().map_or(json!(0), |m| m["sequence"].clone());
    let of = |kind: &str| rows.iter().rev().find(|m| m["kind"] == kind);
    if closed {
        chat["state"] = "resting".into();
        let stopped = chat["result"]["end"] == "stopped" || chat["result"].is_null();
        chat["rest"] = json!({"reason":if stopped {"stopped"} else {"earlier"},"at":at,"member":null});
        // Nobody waits for a check of a closed chat, so its time wakes nobody.
        for check in each(&mut chat, "checks").filter(|c| c["outcome"].is_null()) {
            check["outcome"] = "cancelled".into();
        }
    } else {
        chat["rest"] = Value::Null;
    }
    for member in each(&mut chat, "members") {
        member["invitedAt"] = since(member);
    }
    grant(&mut chat["grant"], &last);
    let recorded = of("result").map_or(Value::Null, |m| m["resultId"].clone());
    let live = chat["grant"]["key"]["grant"].clone();
    let mut reserved: Vec<Value> = vec![];
    let asked = of("question").map_or(json!(""), |m| m["text"].clone());
    for point in each(&mut chat, "agenda") {
        point["recorded"] = if closed { recorded.clone() } else { Value::Null };
        for need in each(point, "needs") {
            let gone = need["settled"].get("unavailable").and_then(Value::as_str).map(str::to_owned);
            need["missed"] = json!([]);
            if let Some(how) = gone {
                let how = ["failed", "cancelled", "unavailable"].into_iter().find(|h| **h == how).unwrap_or("noReply");
                need["missed"] = json!([{"member":need["member"],"how":how,"message":last}]);
                need["settled"] = Value::Null;
                need["grant"] = Value::Null;
            }
            if closed || !need["settled"].is_null() || need["grant"].is_null() || need["grant"] == live {
                continue;
            }
            match reserved.iter_mut().find(|r| r["id"] == need["grant"]) {
                Some(row) => row["needs"].as_array_mut().expect("made here").push(need["need"].clone()),
                None => reserved.push(json!({
                    "id":need["grant"],"member":need["member"],"question":asked,"needs":[need["need"]]
                })),
            }
        }
    }
    let kept = !reserved.is_empty();
    chat["reserved"] = reserved.into();
    let mentions = chat["mentions"].take();
    chat["asked"] = match of("user") {
        Some(user) if mentions.as_array().is_some_and(|m| !m.is_empty()) => {
            json!([{"message":user["sequence"],"to":mentions}])
        }
        _ => json!([]),
    };
    chat["scopes"] = json!([]);
    let waits = ["awaitingPurpose", "waitingForEvidence"].iter().any(|s| chat["state"] == *s);
    chat["leaderDue"] = (!closed && !waits && !kept && chat["grant"].is_null()).into();
    let (result, tasks) = (chat["result"].take(), chat["tasks"].take());
    let name = result["id"].clone();
    chat["results"] = if result.is_null() {
        json!([])
    } else {
        let at = of("result").map_or(at, |m| m["at"].clone());
        json!([{"result":result,"at":at,"leader":chat["leader"],"tasks":tasks,"answers":[],"aside":closed}])
    };
    for delivery in each(&mut chat, "outbox") {
        let effect = &mut delivery["effect"];
        if let Some(member) = effect.get("card").cloned() {
            *effect = json!({"card":{"member":member,"result":name}});
        } else if let Some(item) = effect.get("note").cloned() {
            *effect = json!({"note":{"item":item,"result":name}});
        } else if effect.get("prompt").is_some() {
            grant(&mut effect["prompt"], &last);
        }
    }
    for receipt in each(&mut chat, "receipts") {
        page(receipt.pointer_mut("/response/tool/outcome/page"));
    }
    Ok(serde_json::from_value(chat)?)
}
