//! A project from another of your computers put on this one (any two of them), and what was done
//! there brought back. See docs/architecture/sandboxes-boat.md.
//!
//! The computer it's put on keeps the placement: cloned from the project's remote where it can,
//! else copied from the computer it's on. A client asks the box it's connected to, which passes an
//! action on to the computer named in it.

use super::{Answers, Route};
use serde_json::{Value, json};
use std::error::Error;

/// What a placement or a bring-back says of itself, in the box's words.
fn shown() -> Value {
    json!({"object": {
        "tone": "string", "words": "string", "short": "string", "card": "bool",
        "action?": {"object": {"id": "string", "label": "string"}},
    }})
}

fn maybe(shape: Value) -> Value { json!({"oneOf": [shape, "null"]}) }

fn error() -> Value { maybe(json!({"object": {"code": "string", "message": "string"}})) }

/// Where a placement stands, as it's told everywhere (the placement's own fields).
fn standing() -> serde_json::Map<String, Value> {
    let fields = json!({
        // waking | checking | cloning | copying | updating | ready | waiting | failed | cancelled
        "state": "string",
        "progress": maybe(json!({"object": {"doneBytes": "number", "totalBytes": maybe(json!("number"))}})),
        // reason: computer_away | no_key
        "waiting": maybe(json!({"object": {"computer": "string", "reason": "string"}})),
        // code: clone_failed | copy_failed | project_gone
        "error": error(),
        "env": {"object": {"found": {"list": "string"}, "copied": "bool", "asked": "bool", "shown": maybe(shown())}},
        "changes": maybe(json!({"object": {"commits": "number", "files": "number"}})),
        // Null when there's nothing to say: ready with nothing changed there, or with its changes
        // brought back already.
        "shown": maybe(shown()),
    });
    fields.as_object().cloned().unwrap_or_default()
}

fn placement() -> Value {
    let mut fields = standing();
    for (name, shape) in [
        ("id", json!("string")),
        ("from", json!("string")),
        ("source", json!("string")),
        ("name", json!("string")),
        ("remote", maybe(json!("string"))),
        ("directory", maybe(json!("string"))),
        // clone | copy
        ("how", maybe(json!("string"))),
        ("fromChecked", json!("bool")),
        ("current", maybe(json!("bool"))),
        // has_own_changes | local_env | local_files | staged_files | open_files
        ("behindReason", maybe(json!("string"))),
    ] {
        fields.insert(name.into(), shape);
    }
    json!({"object": fields})
}

fn bring_back() -> Value {
    json!({"object": {
        "id": "string",
        // fetching | applying | done | failed
        "state": "string",
        "branch": maybe(json!("string")),
        "commits": "number",
        "files": "number",
        // code: computer_away | not_a_repository | copy_failed
        "error": error(),
        "shown": shown(),
    }})
}

/// A session's project on the computer it runs on, as its page tells it: the placement's
/// standing there, and the last bring-back of it to this computer.
fn landing()->Value{
    json!({"object":{
        "id":"string","state":"string","files?":"number","commits?":"number",
        "left":{"list":"string"},"beside":{"list":"string"},"combined":{"list":"string"},
        "title":"string","words?":"string","why?":"string","quiet?":"bool",
        "from?":"string","stays?":{"object":{"files":{"list":"string"},"count":"number"}},
        "actions":{"list":{"object":{"id":"string","label":"string"}}}
    }})
}

fn session_project() -> Value {
    let mut fields:serde_json::Map<String,Value>=standing().into_iter().map(|(k,v)|(format!("{k}?"),v)).collect();
    fields.insert("computer".into(),json!("string"));
    fields.insert("from?".into(),json!("string"));
    fields.insert("directory".into(),maybe(json!("string")));
    fields.insert("placement?".into(),json!("string"));
    fields.insert("bringBack?".into(),maybe(bring_back()));
    fields.insert("home?".into(),json!({"object":{"computer":"string","name":"string","trip":"string"}}));
    fields.insert("landing?".into(),landing());
    maybe(json!({"object":fields}))
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let message = json!({"object": {"message": "string"}});
    let one = json!({"object": {"placement": placement()}});
    let all = json!({"object": {"placements": {"list": placement()}}});
    let back = json!({"object": {"bringBack": bring_back()}});
    for route in [
        json!({"route":"POST kuvo/landings/:id/action","feature":"moves",
            "body":{"object":{"action":"string"}},"answers":{"200":{"object":{"landing":landing()}},"409":message}}),
        json!({"route": "POST kuvo/projects/place", "feature": "projects.place",
            "body": {"object": {"from": "string", "source": "string", "remote?": "string"}},
            "answers": {"202": one, "400": message, "404": message, "409": message, "503": message}}),
        json!({"route": "GET kuvo/projects/placements", "feature": "projects.place", "answers": {"200": all}}),
        json!({"route": "GET kuvo/projects/placements/events", "feature": "projects.place", "answers": {"200": all}}),
        json!({"route": "POST kuvo/projects/placements/:id/retry", "feature": "projects.place",
            "body": {"object": {}}, "answers": {"200": one, "404": message, "409": message}}),
        // action: retry | copy_env (with copy) | cancel
        json!({"route": "POST kuvo/projects/placements/:id/action", "feature": "projects.place",
            "body": {"object": {"computer": "string", "action": "string", "copy?": "bool"}},
            "answers": {"200": {"object": {"placement": maybe(placement())}}, "400": message, "404": message, "409": message, "503": message}}),
        json!({"route": "POST kuvo/projects/bring-back", "feature": "projects.bringBack",
            "body": {"object": {"from": "string", "directory": "string"}},
            "answers": {"202": back, "400": message, "404": message, "409": message, "503": message}}),
        json!({"route": "GET kuvo/projects/bring-back/:id", "feature": "projects.bringBack",
            "answers": {"200": back, "404": message}}),
        // The projects a session can be started in on `?computer=<key>`: its own (`start`: its folder
        // there), then this computer's it has none of yet (`start`: `{from, source, remote?}`,
        // put there as the session starts). `placed`: one put there from another computer.
        json!({"route": "GET kuvo/projects/startable", "feature": "projects.startable",
            "answers": {"200": {"object": {"projects": {"list": {"object": {
                "name": "string", "computer": "string", "directory": "string", "start": "any", "placed": "bool",
            }}}}}, "400": message, "404": message, "503": message}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    for name in ["GET kuvo/sessions/:session/open", "GET kuvo/agents/api/session/:id/message"] {
        let route = answers
            .routes
            .iter_mut()
            .find(|route| route.route == name)
            .ok_or("Missing a session page route")?;
        let mut shape = serde_json::to_value(&route.answers[&200])?;
        shape
            .pointer_mut("/object")
            .and_then(Value::as_object_mut)
            .ok_or("Missing the session page's shape")?
            .insert("project?".into(), session_project());
        if name=="GET kuvo/sessions/:session/open" {
            shape["object"]["landing?"]=landing();
        }
        route.answers.insert(200, serde_json::from_value(shape)?);
    }
    Ok(())
}
