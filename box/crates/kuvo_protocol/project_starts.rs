//! What a project's own files would start or change by themselves, for every agent, and the person's
//! yes or no to it. Until everything there has a yes, agents start without it
//! (`kuvo_agents::project_starts`).

use super::{Answers, Route};
use serde_json::{Value, json};
use std::error::Error;

fn entry() -> Value {
    json!({"object": {
        // Of exactly this, with the project's files it names: what an answer is to.
        "digest": "string",
        // server | hook | plugin | helper | address | environment | shell | formatter | rule | inline | unreadable
        "kind": "string",
        "name": "string",
        // The command, address or rule as the file has it; nothing in it is filled in. For
        // `unreadable`, why.
        "what": "string",
        // For a server: it's an address the agent connects to. Otherwise it's a program that's started.
        "connects": "bool",
        // From the project's folder on.
        "file": "string",
        // The files whose content is part of it: when one changes, it's asked about again.
        "covers": {"list": "string"},
        // claude | codex | cursor | opencode | antigravity
        "agents": {"list": "string"},
        "state": {"oneOf": [{"literal": "undecided"}, {"literal": "yes"}, {"literal": "no"}]},
        // False: the project never waits for it. Without a yes it only doesn't count.
        "asks": "bool",
        // It came or changed since the person said yes to something here.
        "new": "bool",
    }})
}

fn standing() -> serde_json::Map<String, Value> {
    let fields = json!({
        // The project's folder, whose answers these are: a worktree Kuvo made is its project's.
        "folder": "string",
        // Agents start without what's here: something has no yes, or in Full Access a no.
        "held": "bool",
        // Something waits for an answer.
        "asks": "bool",
        // Those it has something for. `holds`: false for one Kuvo can't start without it.
        "agents": {"list": {"object": {"agent": "string", "name": "string", "held": "bool", "holds": "bool"}}},
        // Whether a change to what a named file runs in turn is noticed too: it isn't.
        "followsFurther": "bool",
        // Why the answers can't be read: nothing counts as answered then.
        "unread?": "string",
    });
    fields.as_object().cloned().unwrap_or_default()
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let message = json!({"object": {"message": "string"}});
    let mut whole = standing();
    whole.insert("entries".into(), json!({"list": entry()}));
    let whole = json!({"object": whole});
    // The first line has everything there; each after it only what changed.
    let mut line = standing();
    line.insert("changed".into(), json!({"list": entry()}));
    line.insert("gone".into(), json!({"list": "string"}));
    let line = json!({"object": line});
    for route in [
        // `?folder=`: the folder a session works in. `&session=`: that session, whose own mode
        // counts: in Full Access nothing is asked, and only a no holds.
        json!({"route": "GET kuvo/project-starts", "feature": "projects.starts",
            "answers": {"200": whole, "400": message, "404": message}}),
        json!({"route": "GET kuvo/project-starts/events", "feature": "projects.starts",
            "answers": {"200": line, "400": message, "404": message}}),
        // Saved choices for Settings on this computer. No commands or other file contents.
        json!({"route": "GET kuvo/project-starts/saved/events", "feature": "projects.starts.saved",
            "answers": {"200": {"object": {
                "changed": {"list": {"object": {"folder": "string", "project": "string",
                    "name?": "string", "allowed": "bool",
                    // Nobody was asked: a conversation in Full Access started it.
                    "unasked?": "bool", "digests": {"list": "string"}}}},
                "gone": {"list": "string"}, "unread?": "string"
            }}}}),
        // All or none. 409: one of them isn't there any more as it was shown.
        json!({"route": "POST kuvo/project-starts", "feature": "projects.starts",
            "body": {"object": {"folder": "string", "answers": {"list": {"object": {
                "digest": "string", "answer": {"oneOf": [{"literal": "yes"}, {"literal": "no"}]}}}}}},
            "answers": {"200": whole, "400": message, "404": message, "409": message, "503": message}}),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(route)?);
    }
    Ok(())
}
