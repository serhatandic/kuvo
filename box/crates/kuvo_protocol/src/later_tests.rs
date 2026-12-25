//! What a later Kuvo may add, at every level of every answer there is ([`crate::later_cases`]).
use std::collections::HashSet;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::check::fit_later;
use crate::group_chats::*;
use crate::later::{answer, partly};
use crate::later_cases::{Added, Case, LATER, Step, answer_of, cases, object, sample};
use crate::routes::ROUTES;
use crate::shape::{Compound, Primitive, Shape};
use crate::{Route, check_shape};

/// Everything beside the way to what was added is as it was said, down to where it was left out.
fn beside_stays(read: &Value, said: &Value, steps: &[Step]) -> bool {
    match steps {
        [] => true,
        [Step::Field(name, _), rest @ ..] => {
            let (Some(read), Some(said)) = (read.as_object(), said.as_object()) else { return read.is_null() };
            said.iter().all(|(field, said)| match read.get(field) {
                Some(read) if field == name => beside_stays(read, said, rest),
                Some(read) => read == said,
                None => field == name,
            })
        }
        [Step::Item, rest @ ..] => {
            let (Some(read), Some(said)) = (read.as_array(), said.as_array()) else { return read.is_null() };
            match &read[..] {
                [first, changed, last] => first == &said[0] && last == &said[2] && beside_stays(changed, &said[1], rest),
                [first, last] => first == &said[0] && last == &said[2],
                _ => false,
            }
        }
        [Step::Entry, rest @ ..] => {
            if read.is_null() {
                return true;
            }
            read["a"] == said["a"] && read["c"] == said["c"] && read.get("b").is_none_or(|read| beside_stays(read, &said["b"], rest))
        }
    }
}

/// Each answer that isn't a refusal, the same one once.
fn answers() -> impl Iterator<Item = (&'static Route, u16, &'static Shape)> {
    let mut seen = HashSet::new();
    ROUTES
        .iter()
        .flat_map(|route| route.answers.iter().map(move |(status, shape)| (route, *status, *shape)))
        .filter(move |(_, status, shape)| {
            *status < 400 && !matches!(shape, Shape::Primitive(Primitive::Bytes)) && seen.insert(std::ptr::from_ref(*shape))
        })
}

#[test]
fn what_a_later_kuvo_adds_at_any_level_of_any_answer_costs_no_more_than_what_its_in() {
    let mut count = 0;
    for (route, status, shape) in answers() {
        cases(shape, false, &mut |case| {
            count += 1;
            let at = || format!("{} {} {status} {:?}: {}", route.method, route.path, case.steps, case.later);
            check_shape(shape, Some(&case.good)).unwrap_or_else(|error| panic!("{}: {error}", at()));
            if check_shape(shape, Some(&case.later)).is_ok() {
                return; // (Said to be anything there.)
            }
            let mut read = case.later.clone();
            match fit_later(shape, &mut read) {
                Ok(left) => {
                    check_shape(shape, Some(&read)).unwrap_or_else(|error| panic!("{}: {error}", at()));
                    if case.added == Added::Field {
                        assert_eq!((read, left), (case.good.clone(), vec![]), "{}", at());
                    } else {
                        assert!(!left.is_empty() && beside_stays(&read, &case.later, &case.steps), "{}\nread as {read}", at());
                    }
                }
                // Nothing in it can do without it.
                Err(error) => assert!(
                    case.added != Added::Field && case.steps.iter().all(|step| matches!(step, Step::Field(_, false))),
                    "{}: {error}",
                    at()
                ),
            }
        });
    }
    assert!(count > 4_000, "{count} cases");
}

#[test]
fn every_answer_whole_is_read_with_a_field_added_to_each_of_its_objects() {
    fn add(value: &mut Value, shape: &Shape) {
        let Shape::Compound(compound) = shape else { return };
        match (compound, value) {
            (Compound::List(child), Value::Array(items)) => items.iter_mut().for_each(|item| add(item, child.shape())),
            (Compound::Map(child), Value::Object(entries)) => entries.values_mut().for_each(|entry| add(entry, child.shape())),
            (Compound::Object(fields), Value::Object(object)) => {
                for field in fields.0.iter() {
                    if let Some(value) = object.get_mut(field.name.as_ref()) {
                        add(value, field.shape.shape());
                    }
                }
                object.insert(LATER.into(), json!(1));
            }
            (Compound::OneOf(choices), value) => {
                if let Some(choice) = choices.iter().find(|choice| check_shape(choice.shape(), Some(value)).is_ok()) {
                    let said = value.clone();
                    add(value, choice.shape());
                    if check_shape(shape, Some(value)).is_ok() {
                        *value = said; // (Said to be anything there.)
                    }
                }
            }
            _ => {}
        }
    }
    for (route, status, shape) in answers() {
        let good = sample(shape, true);
        let mut later = good.clone();
        add(&mut later, shape);
        let left = fit_later(shape, &mut later).unwrap_or_else(|error| panic!("{} {} {status}: {error}", route.method, route.path));
        assert_eq!((differs(&later, &good), left), (None, vec![]), "{} {} {status}", route.method, route.path);
    }
}

/// Where two answers first differ (each is too long to read).
fn differs(read: &Value, said: &Value) -> Option<String> {
    let inside = |at: String, read: &Value, said: &Value| differs(read, said).map(|rest| format!("{at}{rest}"));
    match (read, said) {
        _ if read == said => None,
        (Value::Object(a), Value::Object(b)) if a.len() == b.len() && a.keys().eq(b.keys()) => {
            a.iter().find_map(|(name, read)| inside(format!(".{name}"), read, &b[name]))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).find_map(|(a, b)| inside("[]".into(), a, b)),
        _ => Some(format!(": {read} for {said}")),
    }
}

/// Reads every case of a group chat answer as its type, and hands on each that has something added.
fn typed<T: DeserializeOwned + PartialEq + std::fmt::Debug>(method: &str, path: &str, see: impl Fn(&Case, Option<T>)) {
    cases(answer_of(method, path), false, &mut |case| {
        let read = |said: &Value| partly(|| answer::<T>(method, path, 200, said).ok());
        let (good, partial) = read(&case.good);
        assert!(good.is_some() && !partial, "read as it is: {}", case.good);
        assert!(serde_json::from_value::<T>(case.later.clone()).is_err(), "read by its type alone: {}", case.later);
        let (later, partial) = read(&case.later);
        if case.added == Added::Field {
            assert!(partial && later == good, "{}", case.later);
        }
        see(&case, later);
    });
}

#[test]
fn an_open_app_keeps_every_group_chat_and_message_a_later_kuvo_tells() {
    for path in ["kuvo/group_chats", "kuvo/group_chats/stream"] {
        typed::<GroupChatList>("GET", path, |case, read| {
            let read = read.unwrap_or_else(|| panic!("{}", case.later));
            assert_eq!(read.group_chats.len(), case.later["groupChats"].as_array().unwrap().len(), "{}", case.later);
            assert_eq!(read.computers.len(), case.later["computers"].as_array().unwrap().len(), "{}", case.later);
        });
    }
    for path in ["kuvo/group_chats/chat_a", "kuvo/group_chats/chat_a/events"] {
        typed::<GroupChatDetail>("GET", path, |case, read| {
            let read = read.unwrap_or_else(|| panic!("{}", case.later));
            let said = case.later["page"]["messages"].as_array().map_or(0, Vec::len);
            assert_eq!(read.page.map_or(0, |page| page.messages.len()), said, "{}", case.later);
        });
    }
    typed::<Candidates>("GET", "kuvo/group_chats/candidates", |case, read| assert!(read.is_some(), "{}", case.later));
    // Whether something was done can't be made up.
    typed::<ClientReceipt>("POST", "kuvo/group_chats", |case, read| {
        assert_eq!(read.is_none(), case.added == Added::Word, "{}", case.later);
    });
}

#[test]
fn a_chat_in_a_state_from_later_says_what_its_computer_says_of_it() {
    let mut said = sample(answer_of("GET", "kuvo/group_chats"), false);
    said["groupChats"][0]["state"] = json!(LATER);
    said["groupChats"][0]["freshness"] = json!("fresh");
    said["groupChats"][0]["status"] = json!("Voting…");
    let list: GroupChatList = answer("GET", "kuvo/group_chats?created=1", 200, &said).unwrap();
    assert_eq!(list.group_chats[0].goes_on(), "Voting");
}

/// Every row without something each says now is from an earlier Kuvo: never an empty list, as if
/// there were none. One such row beside others is left out.
#[test]
fn rows_from_before_something_was_said_are_never_an_empty_list() {
    let mut said = sample(answer_of("GET", "kuvo/group_chats"), false);
    let whole = said["groupChats"][0].clone();
    said["groupChats"][0].as_object_mut().unwrap().remove("status");
    let read = |said: &Value| answer::<GroupChatList>("GET", "kuvo/group_chats", 200, said);
    assert!(read(&said).is_err());
    said["groupChats"].as_array_mut().unwrap().push(whole);
    assert_eq!(read(&said).unwrap().group_chats.len(), 1);
}

/// Between computers: what a later one tells of its group chats is read, what it asks for isn't.
#[test]
fn group_chat_mail_is_read_from_later_only_where_it_tells() {
    let mail = |body: Value| serde_json::from_value::<GroupChatMail>(json!({"kuvo": 1, "delivery": "d_a", "body": body}));
    let part = |method: &str, path: &str| {
        let mut said = sample(answer_of(method, path), true);
        said[LATER] = json!(1);
        said
    };
    let directory = json!({"kind": "directory", "list": part("GET", "kuvo/group_chats"), "candidates": part("GET", "kuvo/group_chats/candidates")});
    assert!(mail(directory).is_ok());
    assert!(mail(json!({"kind": "detail", "request": "r_a", "detail": part("GET", "kuvo/group_chats/chat_a")})).is_ok());
    assert!(mail(json!({"kind": "clientReceipt", "request": "r_a", "receipt": part("POST", "kuvo/group_chats")})).is_ok());

    let mut stop = json!({"action": "stop", "body": {"operation": "op_a", "groupChat": {"host": "key_a", "id": "group_chat_a"}}});
    assert!(mail(json!({"kind": "client", "command": stop})).is_ok());
    stop["body"][LATER] = json!(1);
    assert!(mail(json!({"kind": "client", "command": stop})).is_err());
}

/// What can't be taken whole isn't taken, and that's said once: by its kind, never by its words.
#[test]
fn group_chat_mail_this_version_cant_read_is_noted_once() {
    static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    crate::later::log_to(|line| SAID.lock().unwrap().push(line.into()));
    let read = |body: Value| crate::later::mail::<GroupChatMail>("group chat mail", json!({"kuvo": 1, "delivery": "d_a", "body": body}));
    let stop = |more: Value| {
        let mut body = json!({"operation": "op_a", "groupChat": {"host": "key_a", "id": "group_chat_a"}});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({"kind": "client", "command": {"action": "stop", "body": body}})
    };
    assert!(read(stop(json!({}))).is_some());
    for _ in 0..2 {
        assert!(read(stop(json!({LATER: "my words"}))).is_none());
        assert!(read(json!({"kind": "vote", "words": "my words"})).is_none());
        assert!(read(json!({"kind": "my words"})).is_none());
    }
    let mut said: Vec<_> = SAID.lock().unwrap().iter().filter(|line| line.contains("group chat mail")).cloned().collect();
    said.sort();
    let line = |kind: &str| format!("Left out what this version of Kuvo can't read: group chat mail ({kind}): all of it, in a form it doesn't know");
    assert_eq!(said, [line("client"), line("of no kind"), line("vote")]);
}

#[test]
fn a_request_with_something_from_later_is_refused() {
    for route in ROUTES {
        let Some(shape) = route.body else { continue };
        cases(shape, false, &mut |case| {
            // (The one reading that fits is for what's told, never for a request.)
            if case.added == Added::Field && object(shape) && case.steps.is_empty() {
                assert!(check_shape(shape, Some(&case.later)).is_err(), "{} {}", route.method, route.path);
            }
        });
    }
    let chat = json!({"host": "key_a", "id": "group_chat_a"});
    let stop = json!({"operation": "op_a", "groupChat": chat});
    type Stop = crate::routes::post_kuvo_group_chats_id_stop::Request;
    assert!(serde_json::from_value::<Stop>(stop.clone()).is_ok());
    for place in ["", "/groupChat"] {
        let mut later = stop.clone();
        later.pointer_mut(place).unwrap()[LATER] = json!(1);
        assert!(serde_json::from_value::<Stop>(later).is_err(), "{place}");
    }
}
