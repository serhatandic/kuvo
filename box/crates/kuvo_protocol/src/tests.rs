//! The shape checker and typed answers use the same fixtures as the JavaScript contract runner.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{FEATURES, REQUIRED, check_answer, check_shape, gate, route, routes};

#[path = "../rust_only.rs"]
mod rust_only;

const SHAPES: &str = include_str!("../../../test/fixtures/routes/shapes/cases.json");
const ANSWERS: &str = include_str!("../../../test/fixtures/routes/shapes/routes.json");
const EXPORT: &str = include_str!("../schema/routes.json");

#[derive(Deserialize)]
struct Cases<T> {
    cases: Vec<T>,
}

#[test]
fn the_shape_checker_agrees_with_the_javascript_cases() {
    #[derive(Deserialize)]
    struct Case {
        shape: Value,
        matches: bool,
    }

    let cases: Cases<Value> = serde_json::from_str(SHAPES).unwrap();
    assert!(!cases.cases.is_empty());
    for raw in cases.cases {
        let case: Case = serde_json::from_value(raw.clone()).unwrap();
        let result = serde_json::from_value(case.shape)
            .ok()
            .is_some_and(|shape| check_shape(&shape, raw.get("value")).is_ok());
        assert_eq!(result, case.matches, "{raw}");
    }
}

#[derive(Deserialize)]
struct AnswerCase {
    send: String,
    status: u16,
    #[serde(rename = "type")]
    content_type: String,
    body: String,
    matches: bool,
}

fn answer_cases() -> Vec<AnswerCase> {
    serde_json::from_str::<Cases<AnswerCase>>(ANSWERS)
        .unwrap()
        .cases
}

#[test]
fn the_answer_checker_agrees_with_the_javascript_cases() {
    let cases = answer_cases();
    assert!(!cases.is_empty());
    for case in cases {
        let (method, path) = case.send.split_once(' ').unwrap();
        let result = check_answer(
            method,
            path,
            case.status,
            &case.content_type,
            case.body.as_bytes(),
        );
        assert_eq!(
            result.is_ok(),
            case.matches,
            "{} {} {}: {result:?}",
            case.send,
            case.status,
            case.body
        );
    }
}

#[test]
fn the_vectors_json_answers_round_trip_through_the_route_types() {
    let mut checked = 0;
    for case in answer_cases() {
        if !case.matches
            || !case.content_type.starts_with("application/json")
            || case.body.is_empty()
        {
            continue;
        }
        let (method, path) = case.send.split_once(' ').unwrap();
        let selected = route(method, path);
        if selected.is_none() && case.status < 400 {
            continue; // Passed-on answers have no Kuvo type.
        }
        let (method, path) = selected.map_or((method, path), |route| (route.method, route.path));
        let value: Value = serde_json::from_str(&case.body).unwrap();
        let encoded = round_trip_sample(method, path, case.status, value.clone()).unwrap();
        assert_eq!(encoded, value, "{} {}", case.send, case.status);
        checked += 1;
    }
    assert!(checked >= 8);
}

#[test]
fn every_exported_route_and_status_has_a_rust_type() {
    let exported: Value = serde_json::from_str(EXPORT).unwrap();
    let exported = exported["routes"].as_array().unwrap();
    let mut shared = BTreeMap::new();
    for entry in exported {
        let name = entry["route"].as_str().unwrap();
        assert!(
            shared.insert(name, entry).is_none(),
            "duplicate export: {name}"
        );
    }
    let mut additions = BTreeSet::new();
    let mut body_additions = BTreeSet::new();
    let mut shared_order = Vec::new();
    for route in routes::ROUTES {
        let name = format!("{} {}", route.method, route.path);
        let Some(entry) = shared.remove(name.as_str()) else {
            assert!(
                additions.insert((name.clone(), None)),
                "duplicate Rust route: {name}"
            );
            continue;
        };
        shared_order.push(entry["route"].as_str().unwrap());
        assert_eq!(entry["feature"], route.feature, "{name}");
        let answers = entry["answers"].as_object().unwrap();
        for code in answers.keys() {
            let code: u16 = code.parse().unwrap();
            assert!(route.answer(code).is_some(), "{name} missing status {code}");
        }
        for (code, _) in route.answers {
            if !answers.contains_key(&code.to_string()) {
                additions.insert((name.clone(), Some(*code)));
            }
        }
        if route.body.is_some() && entry.get("body").is_none() {
            body_additions.insert(name.clone());
        } else {
            assert_eq!(route.body.is_some(), entry.get("body").is_some(), "{name}");
        }
    }
    assert!(shared.is_empty(), "missing Rust routes: {:?}", shared.keys());
    // Route lookup takes the first matching pattern, so relative order matters.
    assert_eq!(
        shared_order,
        exported.iter().map(|entry| entry["route"].as_str().unwrap()).collect::<Vec<_>>()
    );
    let allowed = rust_only::ADDITIONS
        .iter()
        .map(|(name, status)| ((*name).to_owned(), *status))
        .collect::<BTreeSet<_>>();
    assert_eq!(allowed.len(), rust_only::ADDITIONS.len(), "duplicate allowance");
    assert_eq!(additions, allowed, "Rust-only additions to the frozen export");
    assert_eq!(body_additions, rust_only::BODY_ADDITIONS.iter().map(|name| (*name).to_owned()).collect(),
        "Rust-only request bodies on shared routes");

    // The newly published table must describe the exact effective Rust
    // shapes, including the overlays and every added status.
    let effective: Value = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/answers.json"))).unwrap();
    let exported = effective["routes"].as_array().unwrap();
    assert_eq!(exported.len(), routes::ROUTES.len());
    assert_eq!(effective["error"], serde_json::to_value(routes::REFUSAL_SHAPE).unwrap());
    assert_eq!(effective["passedOn"], json!(routes::PASSED_ON));
    for (entry, route) in exported.iter().zip(routes::ROUTES) {
        let name = format!("{} {}", route.method, route.path);
        assert_eq!(entry["route"], name);
        assert_eq!(entry["feature"], route.feature);
        let answers = entry["answers"].as_object().unwrap();
        assert_eq!(answers.len(), route.answers.len(), "{name}");
        for (status, shape) in route.answers {
            assert_eq!(answers[&status.to_string()], serde_json::to_value(shape).unwrap(), "{name} {status}");
        }
        assert_eq!(entry.get("body").cloned(), route.body.map(|body| serde_json::to_value(body).unwrap()), "{name}");
    }
}

// Select the generated types independently for the complete answers in the shared fixtures.
fn round_trip_sample(
    method: &str,
    path: &str,
    status: u16,
    value: Value,
) -> serde_json::Result<Value> {
    use routes::{
        delete_kuvo_projects, get_kuvo_wakes, get_kuvo_wakes_session, post_kuvo_engine_restart,
    };

    fn round_trip<T: DeserializeOwned + Serialize>(value: Value) -> serde_json::Result<Value> {
        serde_json::to_value(serde_json::from_value::<T>(value)?)
    }

    match (method, path, status) {
        ("GET", "kuvo/wakes", 200) => round_trip::<get_kuvo_wakes::Status200>(value),
        ("GET", "kuvo/wakes/:session", 200) => {
            round_trip::<get_kuvo_wakes_session::Status200>(value)
        }
        ("DELETE", "kuvo/projects", 409) => round_trip::<delete_kuvo_projects::Status409>(value),
        ("POST", "kuvo/engine/restart", 202) => {
            round_trip::<post_kuvo_engine_restart::Status202>(value)
        }
        _ if status >= 400
            && route(method, path)
                .and_then(|route| route.answer(status))
                .is_none() =>
        {
            round_trip::<crate::Refusal>(value)
        }
        _ => panic!("select a generated answer type for {method} {path} {status}"),
    }
}

#[test]
fn the_update_gate_uses_the_reported_features() {
    let features = |omit| {
        FEATURES
            .iter()
            .copied()
            .filter(|name| *name != omit)
            .collect::<Vec<_>>()
    };
    for required in REQUIRED {
        assert!(
            FEATURES.contains(required),
            "missing advertised feature {required}"
        );
    }
    assert_eq!(gate::compatibility(FEATURES), gate::Compatibility::Open);
    assert_eq!(
        gate::compatibility(&features("bots.state")),
        gate::Compatibility::Behind {
            missing: vec!["bots.state".into()]
        },
    );
    assert_eq!(
        gate::compatibility(&features("messages.send")),
        gate::Compatibility::Held {
            missing: vec!["messages.send".into()]
        },
    );
}

#[test]
fn a_newer_computer_isnt_behind_for_a_name_its_release_retired() {
    let without = |name: &str| FEATURES.iter().copied().filter(|each| *each != name).collect::<Vec<_>>();
    let judged = |name: &str, runs| gate::compatibility_of(&without(name), runs, "0.8.0-beta.103");
    assert_eq!(judged("bots.state", Some("0.8.0-beta.104")), gate::Compatibility::Open);
    for runs in [Some("0.8.0-beta.103"), Some("0.8.0-beta.65"), None] {
        assert!(judged("bots.state", runs).is_behind(), "{runs:?}");
    }
    assert!(judged("messages.send", Some("0.8.0-beta.104")).is_held(), "what nothing works without");
}

#[test]
fn a_typed_route_preserves_json_objects_and_distinguishes_them_from_arrays() {
    type Wakes = routes::get_kuvo_wakes::Status200;
    let object = json!({"sessions": []});
    let value: Wakes = serde_json::from_value(object.clone()).unwrap();
    assert_eq!(serde_json::to_value(value).unwrap(), object);
    assert!(serde_json::from_value::<Wakes>(json!([[]])).is_err());
}

#[test]
fn busy_queue_commands_declare_the_timeout_answer() {
    for suffix in ["resume", "item/now", "item/steer"] {
        let path = format!("kuvo/sessions/ses_example/queue/{suffix}");
        assert!(route("POST", &path).unwrap().answer(504).is_some(), "{path}");
    }
}

#[test]
fn session_pr_facts_are_optional_and_typed_on_the_list_routes() {
    let pull = json!({
        "number":17,"url":"https://github.com/example/app/pull/17",
        "baseBranch":"main","reviewer":"alice","approvalCount":1,
        "display":{"state":"failing","words":"1 of 3 checks failing","also":["Checks running"]},
        "checks":{"state":"failing","passed":1,"failed":1,"pending":1,
                  "failedNames":["build"],"pendingNames":["lint"]}
    });
    for path in [
        "kuvo/sessions/list",
        "kuvo/sessions/list/events",
        "kuvo/setup/sessions/list/events",
        "kuvo/setup/sessions/events",
    ] {
        let answer = |pull: Value| {
            let row = json!({"kind":"project","directory":"project","created":1,"updated":2,"pull":pull});
            if path == "kuvo/setup/sessions/events" {
                json!({"sessions":[{"id":"ses_feature","facts":row,"actions":["open"],"computer":{"id":"lab","name":"Lab"},"away":false}],"projects":[]})
            } else {
                json!({"at":"now","sessions":{"ses_feature":row},"projects":{},"archivedGroups":[],"needsYou":[]})
            }
        };
        let check = |pull| {
            check_answer("GET", path, 200, "application/json", answer(pull).to_string().as_bytes())
        };
        assert!(check(pull.clone()).is_ok(), "{path}");
        assert!(check(json!({"number":17,"url":"https://github.com/example/app/pull/17"})).is_ok(), "{path}");
        let mut unknown = pull.clone();
        unknown["display"]["state"] = json!("open");
        assert!(check(unknown).is_err(), "{path}");
        let mut unknown = pull.clone();
        unknown["baseBranch"] = Value::Null;
        assert!(check(unknown).is_err(), "{path}");
        let mut unknown = pull.clone();
        unknown["checks"]["failedNames"] = Value::Null;
        assert!(check(unknown).is_err(), "{path}");
    }
}

#[test]
fn rust_box_fields_are_in_the_route_contract() {
    let settings = json!({"id":"new-sessions","title":"New sessions","groups":[
        {"id":"agent","rows":[{"id":"agent","title":"Agent","kind":"choice","revision":"1",
            "choices":[{"id":"codex","title":"Codex","mark":"codex"}]}]}
    ]});
    let setup = json!({"setup":"setup_a","epoch":1,"primary":null,"you":{"key":null,"role":null},
        "computers":[],"startsFromOthers":{"value":null,"default":"off"},"heldBy":[],"welcomed":true,
        "standby":"key_a"});
    let listing = json!({"at":"1","sessions":{},"projects":{"/repo":{"asking":0,"working":0,"folders":["/work"]}},
        "archivedGroups":[],"needsYou":[]});
    let queue = json!({"paused":false,"held":[],"items":[],"deliveryLine":"Waiting"});
    let work = json!({"bot":"bot_a","sessions":[],"answered":[],"today":{"started":0,"working":0,"tokens":0},"limits":null,"activity":{"working":1,"asking":0,"sessions":[
        {"session":"ses_a","title":"Work","state":"working","folder":"/repo"}]}});
    for (method, path, status, body) in [
        ("GET","kuvo/settings/new-sessions",200,settings.clone()),
        ("PATCH","kuvo/settings/new-sessions",409,json!({"message":"Changed","page":settings})),
        ("GET","kuvo/setup",200,setup),
        ("GET","kuvo/sessions/list",200,listing),
        ("GET","kuvo/sessions/ses_a/queue",200,queue),
        ("GET","kuvo/work",200,work),
        ("PATCH","kuvo/work-queue/items/1",409,json!({"message":"Changed","reason":"changed-meanwhile"})),
    ] {
        check_answer(method,path,status,"application/json",body.to_string().as_bytes())
            .unwrap_or_else(|error| panic!("{method} {path}: {error}"));
    }
}

/// A whole bot is one row, whatever answers with it and however deep: a field added to the list's
/// alone made a box refuse its own page of a bot, as answers are typed by these shapes.
#[test]
fn every_answer_that_carries_a_whole_bot_takes_the_lists_row() {
    use crate::shape::{Compound, Shape};
    fn bots<'a>(shape: &'a Shape, found: &mut Vec<&'a Shape>) {
        let Shape::Compound(compound) = shape else { return };
        match compound {
            Compound::Literal(_) => {}
            Compound::List(child) | Compound::Map(child) => bots(child.shape(), found),
            Compound::OneOf(kinds) => kinds.iter().for_each(|kind| bots(kind.shape(), found)),
            Compound::Object(fields) => {
                if ["look", "jobDetails", "deletes"].iter().all(|name| fields.0.iter().any(|field| field.name == *name)) {
                    found.push(shape);
                }
                fields.0.iter().for_each(|field| bots(field.shape.shape(), found));
            }
        }
    }
    let mut row = vec![];
    bots(route("GET", "kuvo/bots").unwrap().answer(200).unwrap(), &mut row);
    let row = row[0];
    let mut carriers = BTreeSet::new();
    let mut differ = BTreeSet::new();
    for route in routes::ROUTES {
        for (status, answer) in route.answers {
            let mut found = vec![];
            bots(answer, &mut found);
            for bot in found {
                let name = format!("{} {} {status}", route.method, route.path);
                if bot != row {
                    differ.insert(name.clone());
                }
                carriers.insert(name);
            }
        }
    }
    assert!(differ.is_empty(), "these have a bot's row of their own: {differ:#?}");
    for carrier in ["GET kuvo/bots/:id/page 200", "POST kuvo/bots 201", "PATCH kuvo/bots/:id 200"] {
        assert!(carriers.contains(carrier), "{carrier} isn't among {carriers:#?}");
    }
}

/// The lists say the words to show for every row, and Chats and Pinned as lists already cut; a
/// computer before they did is read as it was.
#[test]
fn the_lists_name_every_row_and_cut_chats_and_pinned() {
    let facts = json!({"kind":"chat","directory":"/scratch","created":1,"updated":2,"displayTitle":"New Session"});
    let project = json!({"asking":0,"working":0,"displayName":"garden"});
    let chats = json!({"shown":["ses_a"],"total":7,"updated":2,"more":{"cursor":"s5000.0","count":6}});
    let listing = json!({"at":"1","sessions":{"ses_a":facts},"projects":{"/work/garden":project},
        "chats":chats,"pinned":{"shown":[],"total":0},"archivedGroups":[],"needsYou":[]});
    let older = json!({"at":"1","sessions":{"ses_a":{"kind":"chat","directory":"/scratch","created":1,"updated":2}},
        "projects":{"/work/garden":{"asking":0,"working":0}},"archivedGroups":[],"needsYou":[]});
    let on = json!({"id":"lab","name":"Lab"});
    let rows = json!({
        "sessions":[{"id":"ses_a","facts":facts,"actions":["open"],"computer":on,"away":false}],
        "projects":[{"directory":"/work/garden","facts":project,"computer":on,"away":false}]});
    let projects = json!({"projects":[{"directory":"/work/garden","folders":[],"displayName":"garden"}],"worktrees":{}});
    for (path, body) in [
        ("kuvo/sessions/list", listing.clone()),
        ("kuvo/sessions/list/events", listing.clone()),
        ("kuvo/setup/sessions/list/events", listing),
        ("kuvo/sessions/list", older.clone()),
        ("kuvo/setup/sessions/list/events", older),
        ("kuvo/setup/sessions/events", rows),
        ("kuvo/projects", projects.clone()),
        ("kuvo/projects/events", projects),
    ] {
        check_answer("GET", path, 200, "application/json", body.to_string().as_bytes())
            .unwrap_or_else(|error| panic!("{path}: {error}"));
        let mut conformed = body.clone();
        crate::conform_answer("GET", path, 200, &mut conformed, &[]).unwrap();
        assert_eq!(conformed, body, "{path}");
    }
}

// A held move's reason must survive the same contract that reads an owner answer.
#[test]
fn a_move_fence_can_identify_its_refusal_without_changing_the_words() {
    for (method, path) in [
        ("POST", "kuvo/sessions/ses_a/send"),
        ("POST", "kuvo/sessions/ses_a/draft"),
        ("POST", "kuvo/sessions/ses_a/queue/resume"),
        ("POST", "kuvo/sessions/ses_a/rename"),
        ("POST", "kuvo/agents/api/session/ses_a/prompt"),
        ("PATCH", "kuvo/agents/api/session/ses_a/summarize"),
    ] {
        let mut body = json!({"message": "Wait until the move ends.", "reason": "held"});
        let expected = body.clone();
        check_answer(method, path, 409, "application/json", body.to_string().as_bytes()).unwrap();
        crate::conform_answer(method, path, 409, &mut body, &[]).unwrap();
        assert_eq!(body, expected, "{path}");
        // A released box's response without the additive field is also valid.
        body.as_object_mut().unwrap().remove("reason");
        check_answer(method, path, 409, "application/json", body.to_string().as_bytes()).unwrap();
    }
}

#[test]
fn conforming_leaves_every_matching_value_as_it_was() {
    let cases: Cases<Value> = serde_json::from_str(SHAPES).unwrap();
    let mut checked = 0;
    for raw in cases.cases {
        let (Some(shape), Some(value)) = (
            raw.get("shape").and_then(|shape| serde_json::from_value(shape.clone()).ok()),
            raw.get("value"),
        ) else {
            continue;
        };
        if check_shape(&shape, Some(value)).is_ok() {
            let mut conformed = value.clone();
            assert!(crate::conform_shape(&shape, &mut conformed).is_ok(), "{raw}");
            assert_eq!(&conformed, value, "{raw}");
            checked += 1;
        }
    }
    assert!(checked > 0);
}

#[test]
fn an_account_answer_with_fields_the_box_does_not_know_keeps_the_ones_it_does() {
    let plan = json!({"id":"pro","name":"Pro","units":2,"currency":"USD","monthlyCents":4900,"yearlyCents":49000,"available":true,"includesLicence":true});
    let mut answer = json!({"sales":"open","plans":[plan],"licence":{"name":"Work licence","currency":"USD","monthlyCents":1200,"yearlyCents":12000}});
    let expected = answer.clone();
    answer["addedLater"] = json!({"nested": true});
    answer["plans"][0]["addedLater"] = json!("yes");
    answer["licence"]["addedLater"] = json!(1);
    let raw = serde_json::to_vec(&answer).unwrap();
    assert!(check_answer("GET", "kuvo/account/availability", 200, "application/json", &raw).is_err());
    crate::conform_answer("GET", "kuvo/account/availability", 200, &mut answer, &[]).unwrap();
    assert_eq!(answer, expected);

    // Inside a union: a subscription's sandbox is an object or null.
    let paid = crate::paid::sandbox(&crate::paid::Paid { price: Some("$49 a month"), status: "active", day: None }, "live");
    let sandbox = json!({"id":"sb_1","plan":"max","billing":"yearly","state":"live","pendingPlan":null,"pendingBilling":null,"overCapacity":false,"computerKey":null,"paid":paid});
    let subscription = json!({"id":"sub_1","kind":"sandbox","status":"active","billing":"yearly","periodEnd":null,"sandbox":sandbox});
    let mut listed = json!({"subscriptions":[subscription.clone()]});
    listed["subscriptions"][0]["addedLater"] = json!(true);
    listed["subscriptions"][0]["sandbox"]["addedLater"] = json!({"x": 1});
    crate::conform_answer("GET", "kuvo/account/subscriptions", 200, &mut listed, &[]).unwrap();
    assert_eq!(listed, json!({"subscriptions":[subscription]}));

    // The fields it knows are still checked: required ones stay required, types stay types.
    let mut missing = expected.clone();
    missing["plans"][0].as_object_mut().unwrap().remove("monthlyCents");
    missing["addedLater"] = json!(true);
    assert!(crate::conform_answer("GET", "kuvo/account/availability", 200, &mut missing, &[]).is_err());
    let mut retyped = expected.clone();
    retyped["plans"][0]["monthlyCents"] = json!("4900");
    assert!(crate::conform_answer("GET", "kuvo/account/availability", 200, &mut retyped, &[]).is_err());
    let mut unknown_state = json!({"id":"checkout-1","state":"refunded","addedLater":1});
    assert!(crate::conform_answer("GET", "kuvo/account/holds/checkout-1", 200, &mut unknown_state, &[]).is_err());
}
