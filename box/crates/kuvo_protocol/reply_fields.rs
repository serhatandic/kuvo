//! Additive reply fields beyond the frozen route export.
//! Standby, project folders and activity folders are optional compatibility fields;
//! current Rust setup/list/activity projections do not normally emit them.
//! The open route's `workingTitle` (#5615), a queue's `actions`, `shownIn` and `bar` (#5616), an
//! ask's `of` and `keys` (#5617), and the first run's `welcome` and `kuvo/info`'s `thisComputer`
//! (#5629) are what a client draws instead of deciding it, as are the lists' `displayTitle`,
//! `displayName`, `chats` and `pinned`. A conversation's refusals may say it's
//! `held` while its owner changes (#5232).

use super::{Answers, Child, Compound, Shape, shape};
use std::error::Error;

pub(super) fn at<'a>(value: &'a mut Shape, path: &[&str]) -> Option<&'a mut Shape> {
    let Some((first, rest)) = path.split_first() else {
        return Some(value);
    };
    let child = match value {
        Shape::Compound(Compound::Object(fields)) => {
            &mut fields
                .0
                .to_mut()
                .iter_mut()
                .find(|field| field.name == *first)?
                .shape
        }
        Shape::Compound(Compound::List(child) | Compound::Map(child)) if *first == "*" => child,
        // (One of several shapes: the one the path goes on in, as a list or `null`.)
        Shape::Compound(Compound::OneOf(children)) => {
            return children.to_mut().iter_mut().find_map(|child| match child {
                Child::Owned(child) | Child::Named { shape: child, .. } => at(child, path),
                Child::Static(_) => None,
            });
        }
        _ => return None,
    };
    let Child::Owned(child) = child else {
        return None;
    };
    at(child, rest)
}

pub(super) fn add(
    value: &mut Shape,
    path: &[&str],
    name: &'static str,
    kind: &str,
) -> Result<(), Box<dyn Error>> {
    let Some(Shape::Compound(Compound::Object(fields))) = at(value, path) else {
        return Err(format!("The exported shape at {path:?} has changed").into());
    };
    assert!(!fields.0.iter().any(|field| field.name == name));
    fields.0.to_mut().push(shape::Field {
        name: name.into(),
        optional: true,
        shape: serde_json::from_str(kind)?,
    });
    Ok(())
}

/// What a running turn is doing: its line, as its parts and (`title`, `mark`) as one sentence for
/// apps from before them, how long it has been at it (ms) and the steps it has taken
/// (`session.activity.updated` says the same); `unasked`: a bot is at it by itself, and
/// `why` it is (only here and as the turn starts); the higher `order` is the newer. In its line, `kind`
/// is the kind of work where `look` doesn't tell, and `note` comes only from an older computer.
const ACTIVITY: &str = r#"{"object":{"phase":"string","mark":"string","title":"string","elapsed?":"number","steps?":"number","unasked?":"bool","why?":"string","order":"number","line?":{"object":{"step":"string","verb?":"string","object?":"string","running":"bool","look":"string","kind?":"string","nods":"number","failing?":"bool","note?":"string","timed?":"string","from?":"number","elapsed?":"number"}}}}"#;

/// A bot's ended session, as its conversation's Activity lists it (`kuvo/work?bot=`'s row).
pub(super) const FINISHED: &str = r#"{"list":{"object":{"session":"string","title":"string","folder":"string","project?":"string","provider?":"string","startedBy":"string","depth":"number","model?":{"object":{"id":"string","providerID":"string","variant?":"string"}},"mode?":"string","acknowledged?":"bool","group?":{"oneOf":[{"literal":"failed"},{"literal":"new"},{"literal":"earlier"}]},"state":{"oneOf":[{"literal":"finished"},{"literal":"failed"},{"literal":"stopped"}]},"started":"number","tokens":"number","cost?":"number"}}}"#;

/// A list that isn't a project's, cut as a project's is: its first sessions in the order they show,
/// how many it has, when its newest changed, and what "Show more" adds.
const CUT_LIST: &str = r#"{"object":{"shown":{"list":"string"},"total":"number","updated?":"number","more?":{"object":{"cursor":"string","count":"number"}},"byBots?":{"object":{"total":"number","working":"number","unread":"number"}}}}"#;

/// How many sessions bots started, in a project or in Chats (`bots=apart`).
const BY_BOTS: &str = r#"{"object":{"total":"number","working":"number","unread":"number"}}"#;

/// What a row of a settings page opens to pick several from.
const PICK: &str = r#"{"object":{"title":"string","line?":"string","action":"string","none":"string","some":"string","button":"string","buttonSome":"string","items":{"list":{"object":{"id":"string","title":"string","line?":"string","can":{"oneOf":[{"literal":true},{"object":{"why":"string"}}]},"state?":{"literal":"going"},"value?":"number","aside?":"string","measuring?":"bool"}}}}}"#;

/// What the rows of a settings page may say besides, its groups at `path`.
fn settings_rows(answer: &mut Shape, path: &[&str]) -> Result<(), Box<dyn Error>> {
    let mut within = |more: &[&str], name: &'static str, kind: &str| add(answer, &[path, more].concat(), name, kind);
    within(&["*"], "apart", r#""bool""#)?;
    within(&["*"], "mark", r#""string""#)?;
    let row = ["*", "rows", "*"];
    let mut on_row = |more: &[&str], name: &'static str, kind: &str| within(&[&row[..], more].concat(), name, kind);
    on_row(&["choices", "*"], "mark", r#""string""#)?;
    on_row(&[], "whole", r#""number""#)?;
    on_row(&[], "state", r#"{"oneOf":[{"literal":"going"},{"literal":"done"},{"literal":"failed"}]}"#)?;
    on_row(&[], "plainIcon", r#""bool""#)?;
    on_row(&[], "mono", r#""bool""#)?;
    // (Its choices one under the other; a line over one, and what's asked before one counts.)
    on_row(&[], "look", r#"{"literal":"rows"}"#)?;
    on_row(&["choices", "*"], "divider", r#""bool""#)?;
    on_row(&["choices", "*"], "confirm", r#"{"object":{"title":"string","body":"string","button":"string"}}"#)?;
    // (What else a search finds it by.)
    on_row(&[], "keywords", r#"{"list":"string"}"#)?;
    on_row(&[], "measuring", r#""bool""#)?;
    // (What's said of its choice: another computer changed it, with the value to go back to, or it waits.)
    on_row(&[], "said", r#"{"object":{"words":"string","undo?":{"object":{"title":"string","value":"any"}},"wordsChangeAt?":"number"}}"#)?;
    // (When it says something else by the clock alone.)
    on_row(&[], "wordsChangeAt", r#""number""#)?;
    on_row(&[], "pick", PICK)?;
    on_row(&["folder"], "button", r#""string""#)?;
    let form = ["actions", "*", "form"];
    on_row(&form, "style", r#"{"oneOf":[{"literal":"default"},{"literal":"destructive"}]}"#)?;
    on_row(&[&form[..], &["fields", "*"]].concat(), "look", r#""string""#)?;
    // (The row's action that deletes what the form is about, offered in it.)
    on_row(&form, "deletes", r#""string""#)?;
    let choice = [&form[..], &["fields", "*", "choices", "*"]].concat();
    for (name, kind) in [("aside", r#""string""#), ("submit", r#""string""#), ("note", r#""string""#), ("can", r#"{"oneOf":[{"literal":true},{"object":{"why":"string"}}]}"#)] {
        on_row(&choice, name, kind)?;
    }
    Ok(())
}

/// One of a waiting message's actions, or the queue's (#5616).
const ACTION: &str = r#"{"object":{"id":"string","title":"string","tooltip?":"string","stop?":"string"}}"#;

/// What's offered in one of a conversation's states: a line, the main action and the rest.
fn state() -> String {
    format!(r#"{{"object":{{"line?":"string","go?":{ACTION},"menu?":{{"list":{ACTION}}}}}}}"#)
}

/// What's offered in each of a conversation's states (`running`, `idle`).
fn by_state() -> String {
    let state = state();
    format!(r#"{{"object":{{"running":{state},"idle":{state}}}}}"#)
}

fn add_owned(value: &mut Shape, path: &[&str], name: &'static str, kind: String) -> Result<(), Box<dyn Error>> {
    add(value, path, name, &kind)
}

pub(super) const NEEDS: &str = r#"{"object":{
    "first":{"oneOf":[{"literal":"signIn"},{"literal":"install"},{"literal":"key"}]},
    "why":{"oneOf":[{"literal":"never"},{"literal":"ended"}]},
    "side":{"oneOf":[{"literal":"agents"},{"literal":"engine"}]},
    "account":{"object":{"id":"string","name":"string","shortName":"string","label?":"string"}},
    "words":"string"}}"#;

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for route in &mut answers.routes {
        if route.route.split_once(' ').is_some_and(|(_, path)| {
            path.starts_with("kuvo/sessions/:id") || path.starts_with("kuvo/agents/api/session/:id")
        }) && let Some(refused) = route.answers.get_mut(&409)
        {
            held_reason(refused)?;
        }
        // A save refused says what to say beside the change still held, and what to do with it.
        if matches!(
            route.route.as_str(),
            "POST kuvo/sessions/:id/queue/:item/edit" | "POST kuvo/sessions/:id/delivery/:message/edit"
        ) {
            for status in [404, 409] {
                let refused = route.answers.get_mut(&status).ok_or("Missing edit refusal")?;
                add(refused, &[], "note", r#""string""#)?;
            }
        }
        if route.route == "POST kuvo/sessions/:id/asks/:ask" {
            // (Which of a proposal's texts it's about: a name that's taken.)
            add(route.answers.get_mut(&409).ok_or("The exported answer shape has changed")?, &[], "field", r#""string""#)?;
        }
        if route.route == "POST kuvo/bots" {
            add(route.answers.get_mut(&201).ok_or("Missing bot reply")?, &[], "needs", NEEDS)?;
        }
        let Some(answer) = route.answers.get_mut(&200) else {
            continue;
        };
        if matches!(route.route.as_str(), "GET kuvo/sessions/:id/delivery" | "GET kuvo/sessions/:id/delivery/events") {
            add(answer, &[], "complete", r#""bool""#)?;
        }
        if route.route == "GET kuvo/sessions/:id/delivery/events" {
            add(answer, &[], "unavailable", r#""bool""#)?;
        }
        // Every answer that's a conversation's queue says what's offered on it (#5616).
        if is_queue(answer) {
            queue_actions(answer)?;
        }
        // (Every answer that's a queue's state says whether it's held at a limit, #5631.)
        for place in queue_states(answer) {
            queue_limit(answer, place)?;
            add(answer, place, "needs", NEEDS)?;
        }
        if route.route == "POST kuvo/sessions" {
            add(answer, &[], "needs", NEEDS)?;
        }
        if route.route == "GET kuvo/moves/places" {
            add(answer, &["places", "*"], "needs", NEEDS)?;
        }
        if route.route == "GET kuvo/accounts/catalog" {
            add(answer, &[], "usedElsewhere", r#"{"list":{"object":{"id":"string","side":{"oneOf":[{"literal":"agents"},{"literal":"engine"}]}}}}"#)?;
        }
        if route.route == "GET kuvo/models/offered" {
            let names = r#"{"list":{"object":{"providerID":"string","id":"string","name":"string","side":"string","efforts":{"list":"string"},"aliases":{"list":"string"}}}}"#;
            let model = r#"{"object":{"providerID":"string","id":"string","variant?":"string"}}"#;
            add(answer, &[], "signInsRevision", r#""string""#)?;
            add(answer, &[], "signInsUnchanged", r#""bool""#)?;
            add_owned(answer, &[], "toSignIn", format!(r#"{{"list":{{"object":{{"needs":{NEEDS},"models":{names}}}}}}}"#))?;
            add_owned(answer, &[], "startsOn", format!(r#"{{"object":{{"model":{model},"needs":{NEEDS}}}}}"#))?;
            add(answer, &[], "nobody", r#""bool""#)?;
        }
        if route.route == "GET kuvo/sessions/models" {
            add(answer, &["sessions", "*"], "needs", NEEDS)?;
        }
        if matches!(
            route.route.as_str(),
            "GET kuvo/sessions/:id/asks"
                | "GET kuvo/sessions/:id/asks/events"
                | "GET kuvo/peer-session/:computer/:session/asks"
                | "GET kuvo/peer-session/:computer/:session/asks/events"
        ) {
            ask_marks(answer)?;
            // What its agents did at once that can be taken back, by the `id` their step carries; and,
            // where one can't any more, what its line says instead (`past`). One they said no to has both.
            add(answer, &[], "undos", r#"{"list":{"object":{"id":"string","past?":"string","undo?":"string"}}}"#)?;
        }
        match route.route.as_str() {
            "GET kuvo/settings/tabs/:tab" | "GET kuvo/settings/tabs/:tab/events" => {
                settings_rows(answer, &["sections", "*", "groups"])?;
                if route.route.ends_with("/events") {
                    add(answer, &[], "firstLine", r#""string""#)?;
                }
            }
            "GET kuvo/settings/:section"
            | "GET kuvo/settings/:section/events"
            | "PATCH kuvo/settings/:section"
            | "POST kuvo/settings/:section/:row/:action" => {
                settings_rows(answer, &["groups"])?;
                if let Some(conflict) = route.answers.get_mut(&409)
                    && at(conflict, &["page"]).is_some()
                {
                    settings_rows(conflict, &["page", "groups"])?;
                }
            }
            "GET kuvo/setup" | "GET kuvo/setup/events" => {
                add(answer, &[], "standby", r#""string""#)?
            }
            // This computer as its own app's first run names it, and how its Kuvo starts (#5629).
            "GET kuvo/info" => {
                let Shape::Compound(Compound::OneOf(kinds)) = answer else {
                    return Err("The exported kuvo/info shape has changed".into());
                };
                for kind in kinds.to_mut() {
                    let (Child::Owned(info) | Child::Named { shape: info, .. }) = kind else { continue };
                    add(info, &[], "thisComputer", r#"{"object":{"called":"string","starting":"string","failed":"string"}}"#)?;
                    // What's offered on a message on its way, before a list has it, and what's
                    // said of an answer to an ask that didn't reach its box.
                    add_owned(info, &[], "sendingOffer", format!(
                        r#"{{"object":{{"actions":{},"shownIn":{{"oneOf":[{{"literal":"composer"}},{{"literal":"conversation"}}]}}}}}}"#,
                        by_state(),
                    ))?;
                    add(info, &[], "answerFailed", r#""string""#)?;
                }
            }
            "GET kuvo/sessions/list"
            | "GET kuvo/sessions/list/events"
            | "GET kuvo/setup/sessions/list/events" => {
                // Its own ID, that stays when its folder moves: missing from a computer that doesn't
                // give projects one yet, and for a folder that isn't listed as a project.
                add(answer, &["projects", "*"], "id", r#""string""#)?;
                add(answer, &["projects", "*"], "folders", r#"{"list":"string"}"#)?;
                // At work by the box's one rule (#5606, #5751), said on every row.
                add(answer, &["sessions", "*"], "atWork", r#""bool""#)?;
                // A bot's: its steps fail one after the other, and what it asks for is your OK.
                add(answer, &["sessions", "*"], "failing", r#"{"literal":true}"#)?;
                add(answer, &["sessions", "*"], "asksOk", r#"{"literal":true}"#)?;
                // The words to show for each row, beside the title and name someone gave it.
                add(answer, &["projects", "*"], "displayName", r#""string""#)?;
                add(answer, &["sessions", "*"], "displayTitle", r#""string""#)?;
                // Its sub-sessions, as the merged list alone says them.
                add(answer, &["sessions", "*"], "subSessions", r#"{"list":"string"}"#)?;
                // The coding agent it runs on, for its mark: the merged list's too.
                add(answer, &["sessions", "*"], "agent", r#""string""#)?;
                // Made to take part in a group chat: it's opened there, not from the lists.
                add(answer, &["sessions", "*"], "groupChat", r#"{"literal":true}"#)?;
                // Chats and Pinned in the order they show, cut as a project's list is.
                add(answer, &[], "chats", CUT_LIST)?;
                add(answer, &[], "pinned", CUT_LIST)?;
                // The sessions bots started, as the merged list alone counts them.
                add(answer, &["projects", "*"], "byBots", BY_BOTS)?;
            }
            "GET kuvo/projects" | "GET kuvo/projects/events" => {
                add(answer, &["projects", "*"], "displayName", r#""string""#)?;
            }
            "GET kuvo/setup/sessions/events" => {
                add(answer, &["projects", "*", "facts"], "id", r#""string""#)?;
                add(answer, &["projects", "*", "facts"], "folders", r#"{"list":"string"}"#)?;
                add(answer, &["sessions", "*", "facts"], "atWork", r#""bool""#)?;
                add(answer, &["sessions", "*", "facts"], "failing", r#"{"literal":true}"#)?;
                add(answer, &["sessions", "*", "facts"], "asksOk", r#"{"literal":true}"#)?;
                add(answer, &["projects", "*", "facts"], "displayName", r#""string""#)?;
                add(answer, &["projects", "*", "facts"], "byBots", BY_BOTS)?;
                add(answer, &["sessions", "*", "facts"], "displayTitle", r#""string""#)?;
                add(answer, &["sessions", "*", "facts"], "subSessions", r#"{"list":"string"}"#)?;
                add(answer, &["sessions", "*", "facts"], "agent", r#""string""#)?;
                add(answer, &["sessions", "*", "facts"], "groupChat", r#"{"literal":true}"#)?;
            }
            "GET kuvo/work" => {
                for rows in ["sessions", "lastSeenSessions"] {
                    add(answer, &["activity", rows, "*"], "folder", r#""string""#)?;
                }
            }
            "GET kuvo/work/background/:session" | "GET kuvo/work/background/:session/events" => {
                for rows in ["sessions", "lastSeenSessions"] {
                    add(answer, &["activity", rows, "*"], "folder", r#""string""#)?;
                }
                // Anything at work for it besides its own turn (#5606), and its bot's sessions
                // that ended, as `kuvo/work?bot=` lists them (#5196: Activity's one feed).
                add(answer, &[], "atWork", r#""bool""#)?;
                add(answer, &[], "finished", FINISHED)?;
                add(answer, &["activity"], "endedSinceVisit", r#""number""#)?;
            }
            "GET kuvo/sessions/:session/open" => {
                add(answer, &[], "workingTitle", r#""string""#)?;
                // The turn under way, for Stop to name.
                add(answer, &[], "turn", r#""string""#)?;
                // What it's doing, for the line under it.
                add(answer, &[], "activity", ACTIVITY)?;
                // Its page's name, and the one it goes on from.
                add(answer, &[], "page", r#""string""#)?;
                add(answer, &[], "since", r#""string""#)?;
            }
            "GET kuvo/peer-session/:computer/:session/location" => {
                add(answer, &[], "turn", r#""string""#)?;
                add(answer, &[], "activity", ACTIVITY)?;
            }
            "GET kuvo/sessions/:id/queue" | "GET kuvo/peer-session/:computer/:session/queue" => {
                add(answer, &[], "deliveryLine", r#""string""#)?
            }
            "POST kuvo/sessions/:id/queue/resume"
            | "POST kuvo/sessions/:id/queue/:item/now"
            | "POST kuvo/sessions/:id/queue/:item/steer"
            | "POST kuvo/sessions/:id/queue/reorder"
            | "POST kuvo/sessions/:id/stop"
            | "POST kuvo/sessions/:id/queue/hold"
            | "GET kuvo/sessions/:id/queue/:item/edit"
            | "POST kuvo/sessions/:id/queue/:item/edit"
            | "POST kuvo/sessions/:id/queue/:item/edit/cancel"
            | "POST kuvo/sessions/:id/queue/:item/edit/renew"
            | "DELETE kuvo/sessions/:id/queue/:item" => {
                for status in [503, 504] {
                    if !route.answers.contains_key(&status) {
                        route.answers.insert(
                            status,
                            serde_json::from_str(r#"{"object":{"message":"string"}}"#)?,
                        );
                    }
                    let refusal = route.answers.get_mut(&status).unwrap();
                    add(refusal, &[], "busy", r#""bool""#)?;
                }
            }
            "DELETE kuvo/sessions/:id/delivery/:message"
            | "POST kuvo/sessions/:id/delivery/:message/now"
            | "POST kuvo/sessions/:id/delivery/:message/steer" => {
                let refusal = route
                    .answers
                    .get_mut(&409)
                    .ok_or("Missing delivery refusal")?;
                add(refusal, &[], "busy", r#""bool""#)?;
            }
            "PATCH kuvo/work-queue/items/:item" => {
                let Some(Shape::Compound(Compound::OneOf(variants))) = route.answers.get_mut(&409)
                else {
                    return Err("The exported work queue conflict shape has changed".into());
                };
                variants.to_mut().push(serde_json::from_str(
                    r#"{"label":"ChangedMeanwhile","shape":{"object":{"message":"string","reason":{"literal":"changed-meanwhile"}}}}"#,
                )?);
            }
            _ => {}
        }
    }
    Ok(())
}

/// While a conversation's owner changes, its routes refuse with `{"message", "reason": "held"}`
/// (#5232): each refusal a conversation's route lists may say so, unless it has its own reasons.
fn held_reason(refused: &mut Shape) -> Result<(), Box<dyn Error>> {
    match refused {
        Shape::Compound(Compound::OneOf(children)) => {
            for child in children.to_mut() {
                if let Some(shape) = child.owned_mut() {
                    held_reason(shape)?;
                }
            }
        }
        Shape::Compound(Compound::Object(fields)) => {
            // The plain message alternative (possibly with optional details), not structured
            // refusals whose other required fields identify a different kind of conflict.
            if fields.0.iter().any(|field| field.name == "message" && !field.optional)
                && fields.0.iter().all(|field| field.name == "message" || field.optional)
                && !fields.0.iter().any(|field| field.name == "reason")
            {
                fields.0.to_mut().push(shape::Field {
                    name: "reason".into(),
                    optional: true,
                    shape: serde_json::from_str(r#"{"literal":"held"}"#)?,
                });
            }
        }
        _ => {}
    }
    Ok(())
}

/// Whether an answer is a conversation's queue: whether it's paused, what's held, every message.
fn is_queue(answer: &mut Shape) -> bool {
    ["paused", "held", "items"].iter().all(|field| at(answer, &[field]).is_some())
}

/// What each of a conversation's asks says (#5617): where it is among them (`of`), the answers a
/// permission's and the vault's keys give (`keys`), and where a question is among its questions.
fn ask_marks(answer: &mut Shape) -> Result<(), Box<dyn Error>> {
    let Some(Shape::Compound(Compound::OneOf(kinds))) = at(answer, &["asks", "*"]) else {
        return Err("The exported asks shape has changed".into());
    };
    kinds.to_mut().push(serde_json::from_str(r#"{"object":{
        "id":"string","session":"string","kind":{"literal":"elicitation"},
        "title":"string","server":"string","message":"string","dismiss":"bool",
        "mode":{"oneOf":[{"literal":"form"},{"literal":"url"}]},"url?":"string",
        "fields?":{"list":{"object":{
            "key":"string","required":"bool","title?":"string","description?":"string",
            "type":{"oneOf":[{"literal":"string"},{"literal":"integer"},{"literal":"number"},{"literal":"boolean"},{"literal":"enum"}]},
            "format?":"string","default?":{"oneOf":["string","number","bool"]},
            "minLength?":"number","maxLength?":"number","minimum?":"number","maximum?":"number",
            "options?":{"list":{"object":{"value":"string","label":"string","description?":"string"}}}
        }}}
    }}"#)?);
    // Private fields use a separate kind so an older client never treats a
    // password as ordinary text or saves it with unfinished answers.
    kinds.to_mut().push(serde_json::from_str(r#"{"object":{
        "id":"string","kind":{"literal":"browser"},"session":"string","title":"string",
        "questions":{"list":{"object":{"key":"string","question":"string","masked":"bool",
            "custom":"bool","multiple":"bool","required":"bool"}}}
    }}"#)?);
    for kind in kinds.to_mut() {
        let (Child::Owned(card) | Child::Named { shape: card, .. }) = kind else { continue };
        let named = serde_json::to_value(&**card)?;
        add(card, &[], "of", r#""string""#)?;
        // (The group chat whose turn asks it, where one does: shown and answered there too.)
        add(card, &[], "group", r#""string""#)?;
        add(card, &[], "shown", SHOWN)?;
        if named["object"]["kind"]["literal"] == "permission" {
            // (Asked by a tool that went on: the answer comes to it as a message.)
            add(card, &[], "posted", r#""bool""#)?;
            // (A folder to pick with the answer, filled in with the one to offer: sent as `folder`.)
            add(card, &[], "folder", r#"{"object":{"label":"string","path":"string"}}"#)?;
        }
        if named["object"]["kind"]["literal"] == "other" {
            // What an agent proposes (a skill, a setting) for the person to approve. A client that
            // doesn't know `proposal` shows the title and message, and dismissing it says not now.
            add(card, &[], "posted", r#""bool""#)?;
            add(card, &[], "proposal", PROPOSAL)?;
        }
        match named["object"]["kind"]["literal"].as_str() {
            Some("permission" | "vault") => add(card, &[], "keys", r#"{"object":{"return?":"string","escape?":"string"}}"#)?,
            Some("question" | "browser") => {
                add(card, &["questions", "*"], "of", r#""string""#)?;
                if named["object"]["kind"]["literal"] == "question" {
                    add(card, &[], "posted", r#""bool""#)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What every ask says in the same way, so a client draws them all alike: the ask (`title`), the
/// `line` under it, who asks (`from`: a bot, or the coding agent `provider` is), the agent's own
/// reason (`why`, which `line` quotes), what it's `about` (for its icon: `command`, `files`,
/// `folder`, `page`, `question`, `vault`, `integration`, `reset`, `delete`, a proposal's kind or
/// `other`), whether something stands still for it (`waits`), since when (`at`), a `note` on what
/// an answer does, when it ends by itself (`until`), the open `page` of its computer's browser it's
/// asked for (its tab's ID, as the browser view names it), and its buttons' words where it has no
/// choices.
/// `in` is the session that asks, where it shows in the conversation that started that one.
pub(super) const SHOWN: &str = r#"{"object":{"title":"string","line?":"string","why?":"string","about":"string","waits":"bool","at?":"number",
    "from?":{"object":{"name":"string","provider?":"string","bot?":"string"}},"in?":{"object":{"session":"string","title":"string"}},"note?":"string","until?":"number","page?":"string","yes?":"string","no?":"string"}}"#;

/// A proposal's card: what changes, as things are now, and the answers it takes. `accept` is
/// absent where it can't be carried out now (`note` says why). `look` is a bot's face. `edit` opens the whole text of a
/// card that shows only what differs. With `byHand` it shows how things are: `accept` is offered,
/// and these words said, once the person changes a text. `style` is `title` (the card's own, as a
/// field), `line`, `text`, `markdown` or `diff` (the lines of `patch`); a client shows one it
/// doesn't know as text. One that's `same` doesn't change: it's shown only with the whole text.
/// One that's a `bot`'s is drawn with its face, `title` its name, and `small` under its words.
/// With `goes`, `accept` opens that place in the app and answers nothing: the person does it there
/// ("service:linear", or "add-service:" and an address), and the card then ends by itself.
/// `holds`: why there's no yes just now. A `fact` is one line `now` says whole, with what it's about
/// for its icon; `more` shows once details are asked for; `changed` differs from what the card said
/// before; and `first` is how many lines show until the rest is asked for.
/// Several things proposed together are `rows`, drawn in place of `changes` (which say the same to
/// read, for a client from before them): `picked` where the person can leave one out, and then the
/// words of the yes for one of them, for two and so on are `accepts`. A row `made` says where it
/// `open`s, one that `failed` why; its own `changes` are all it sets.
pub(super) const PROPOSAL: &str = r#"{"object":{"kind":"string","version":"string","line?":"string","reason?":"string",
    "look?":{"object":{"color":"string","shape":"string","face":"string","material?":"string","paint?":"string"}},
    "accept?":"string","goes?":"string","reject?":"string","edit?":"string","byHand?":"string","destructive":"bool","warning?":"string","note?":"string","holds?":"string",
    "changes":{"list":{"object":{"key":"string","title":"string","style":"string","was?":"string","now?":"string",
        "patch?":"string","additions?":"number","deletions?":"number","editable":"bool","same?":"bool","bot?":"string","small?":"string",
        "fact?":"string","more?":"bool","changed?":"bool","first?":"number"}}},
    "accepts?":{"list":"string"},"rows?":{"list":{"object":{"id":"string","title":"string","words?":"string","small?":"string",
        "look?":{"object":{"color":"string","shape":"string","face":"string","material?":"string","paint?":"string"}},"picked?":"bool","made?":"bool","failed?":"string","open?":"string",
        "changes?":{"list":{"object":{"key":"string","title":"string","style":"string","was?":"string","now?":"string",
            "patch?":"string","additions?":"number","deletions?":"number","editable":"bool","same?":"bool","bot?":"string","small?":"string",
            "fact?":"string","more?":"bool","changed?":"bool","first?":"number"}}}}}}}}"#;

/// A queue's actions (#5616): each waiting message's, where it's drawn, and the queue's own.
fn queue_actions(answer: &mut Shape) -> Result<(), Box<dyn Error>> {
    add_owned(answer, &["items", "*"], "actions", by_state())?;
    add(answer, &["items", "*"], "shownIn", r#"{"oneOf":[{"literal":"composer"},{"literal":"conversation"}]}"#)?;
    // (#5631: the conversation another agent's message came from, by its address.)
    add(answer, &["items", "*"], "fromSession", r#""string""#)?;
    add_owned(answer, &[], "bar", by_state())
}

/// Where an answer has a conversation's queue as it stands (`paused`, `held`), with its items or
/// without: the answer itself, or each of its `queues` (by conversation, or each with its own).
fn queue_states(answer: &mut Shape) -> Vec<&'static [&'static str]> {
    const PLACES: [&[&str]; 3] = [&[], &["queues", "*"], &["queues", "*", "queue"]];
    PLACES
        .into_iter()
        .filter(|place| {
            let mut has = |field: &'static str| at(answer, &[*place, &[field]].concat()).is_some();
            has("paused") && has("held") && !has("limit")
        })
        .collect()
}

/// A queue held at a usage limit, as its state (#5631): since when, its reset or the next look
/// where none is known, how it goes on (`reset`, `check`: by itself; `you`: once the person
/// sends), whose limit it is (`plan` or one `model`'s) and the account Usage names; and what
/// waited past the reset for the person instead (`waitsForYou`: its folder gone, or a week old).
/// A held queue's words, as a client puts them in place: over what waits, its `title`, the
/// `account`, its `status`, `countdown` and a `note` where it waits for you; and the words its
/// newest limit end says in the conversation meanwhile (`row`). A cap held at says whose it is
/// (`from`: the conversation's own, its bot's, Settings', its account's, or its lead's).
const SAID: &str = r#"{"object":{"title":"string","account?":"string","row":"string","status":"string","countdown?":"string","note?":"string"}}"#;

fn queue_limit(answer: &mut Shape, place: &[&str]) -> Result<(), Box<dyn Error>> {
    add(answer, place, "limit", r#"{"object":{"since?":"number","resetsAt?":"number","checkAt?":"number",
        "goesOn":{"oneOf":[{"literal":"reset"},{"literal":"check"},{"literal":"you"}]},
        "scope":{"oneOf":[{"literal":"plan"},{"literal":"model"}]},"account?":"string","cap?":{"object":{"account":"string","window":"string","percent":"number","resetsAt":{"oneOf":["number","null"]},"from?":{"oneOf":[{"literal":"own"},{"literal":"bot"},{"literal":"default"},{"literal":"account"},{"literal":"lead"}]}}},"said?":SAID}}"#.replace("SAID", SAID).as_str())?;
    add(answer, place, "waitsForYou", r#"{"object":{"reason":{"oneOf":[{"literal":"folder"},{"literal":"old"}]},"since":"number","said?":SAID}}"#.replace("SAID", SAID).as_str())
}
