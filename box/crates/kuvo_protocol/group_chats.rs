//! Native route declarations. The generated types are also the service's view types.
//! Producers apply to every field in each block, including optional fields.
use super::{Answers, Route};
use serde_json::{Value, json};
use std::error::Error;

fn choices(names: &[&str]) -> Value {
    json!({"oneOf": names.iter().map(|name| json!({"literal":name})).collect::<Vec<_>>()})
}

pub(super) fn extend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    // The host mints the group chat ID. The directory supplies stable computer keys
    // and typed member identities. A picker only echoes these values.
    let group_chat = json!({"object":{"host":"string","id":"string"}});
    let member = json!({"oneOf":[
        {"label":"Bot","shape":{"object":{"bot":"string"}}},
        {"label":"Session","shape":{"object":{"session":"string"}}}
    ]});
    let state = choices(&[
        "awaitingPurpose",
        "planning",
        "discussing",
        "waitingForEvidence",
        "recording",
        "resting",
    ]);
    let stage = choices(&["gather", "propose", "resolve", "record"]);
    let end = choices(&["decided", "open", "stopped", "incomplete"]);

    // The serving computer merges authenticated host snapshots. It supplies
    // freshness, missing computer notices, local words, order and stream sequence.
    let freshness = choices(&["fresh", "checking", "stale", "unavailable", "unsupported"]);
    let computer = json!({"object":{
        "key":"string","name":"string","freshness":freshness,"notice?":"string"
    }});
    let person = json!({"object":{
        "member":member,"name":"string","computer":computer,"model?":"string",
        "conversation?":"string","job?":"string","provider?":"string",
        "look?":{"object":{"color":"string","shape":"string","face":"string"}}
    }});
    let candidates = json!({"object":{
        "computers":{"list":computer},"candidates":{"list":{"object":{
            "person":person,"canLead":"bool","canJoin":"bool","reason?":"string"
        }}}
    }});
    // Host actor supplies identity, title, leader bot ID, revision, lifecycle,
    // end (of the latest result), activity, unread and attention. `resting` is not an end:
    // nothing is due, and a message takes it up again. `status` says what goes on, empty at rest. Host location stays fixed on moves.
    // `activity` is the last message in one plain line after who said it ("Mira: It passed."),
    // or the chat's status before there is one.
    let summary = json!({"object":{
        "groupChat":group_chat,"hostName":"string","leader":"string","name":"string",
        "otherMembers?":{"list":member},"sessionProviders?":{"map":"string"},
        "revision":"number","state":state,"end?":end,"activityAt":"number",
        "activity":"string","timeWords":"string","unread":"bool","attention?":"string","status":"string",
        "freshness":freshness,"notice?":"string"
    }});
    let list = json!({"object":{
        "sequence":"number","computers":{"list":computer},"groupChats":{"list":summary}
    }});

    // Host public log. The host stamps sequence, time, kind and attribution.
    // The author supplies public text, reply target and references. Only the
    // user supplies mentions. System rows describe confirmed transitions.
    let message = json!({"object":{
        "sequence":"number","at":"number","timeWords":"string",
        "kind":choices(&["user","speech","question","pass","added","request","notice","result"]),
        "author?":member,"text":"string","replyTo?":"number","mentions?":{"list":member},
        "attachments?":{"list":"string"},"resultId?":"string"
    }});
    let page = json!({"object":{"after":"number","through":"number","more":"bool","messages":{"list":message}}});

    // Host result writer freezes the leader's validated findings. Every result
    // stays, oldest first; `newer` is the one after it. `fallback` marks what
    // older versions wrote by themselves. Task dispatcher and queue outbox
    // supply live statuses.
    let citations = json!({"object":{"messages":{"list":"number"},"evidence":{"list":"string"}}});
    let decision = json!({"object":{
        "point":"string","text":"string","why":"string","recommendation":"bool","cites":citations
    }});
    let open = json!({"object":{
        "id":"string","point":"string","question":"string","missing?":"string","positions":{"list":"string"},"cites":citations
    }});
    let task = json!({"object":{
        "id":"string","member":member,"task":"string","dependsOn":{"list":"string"},
        "status":choices(&["proposed","pending","started","completed","failed","refused","cancelled"]),
        "words":"string"
    }});
    let result = json!({"object":{
        "id":"string","at":"number","leader":"string","newer?":"string",
        "end":end,"fallback":"bool","summary":"string",
        "decided":{"list":decision},"open":{"list":open},"tasks":{"list":task},
        "answerConversation?":"string","note?":{"object":{
            "item":"string","number":"number","status":choices(&["pending","saved","failed"]),"words":"string"
        }}
    }});
    // The serving computer tracks pending delivery. The host alone confirms
    // acceptance with a revision and the sequence of any published message.
    let receipt = json!({"object":{
        "operation":"string","groupChat?":group_chat,"status":choices(&["pending","accepted","failed"]),
        "revision?":"number","sequence?":"number","words?":"string"
    }});
    // Host actor supplies purpose, ordered admissions, floor, wait, stage
    // and available actions. Serving computer masks stale actions/speakers. `line` is what the
    // speaker's turn does now (`activity`: PROTOCOL.md, "What a turn is doing"), where it runs on
    // the serving computer. Only the grant's speakerPrompt travels between computers.
    // The serving computer replaces it with the matching turn's public line for clients.
    let detail = json!({"object":{
        "sequence":"number","summary":summary,"purpose?":"string","question?":"string",
        "members":{"list":{"object":{
            "person":person,"admission":choices(&["pending","starting","joined","failed"]),
            "available":"bool","words?":"string"
        }}},
        "speaker?":member,"speakerPrompt?":"string","stage?":stage,"stageWords?":"string","status":"string","line?":"any",
        "wait?":{"object":{"reason":"string","neededBy":"number","computer":computer}},
        "rest?":{"object":{
            "reason":choices(&["result","answered","stopped","noAnswer","failed","unavailable","earlier"]),
            "at":"number","member?":member,"words?":"string"
        }},
        "page?":page,"result?":result,"results":{"list":result},"deliveries":{"list":receipt},
        "actions":{"object":{"send":"bool","stop":"bool","viewed":"bool","startWork":"bool"}}
    }});
    for (path, response) in [
        ("kuvo/group_chats", &list),
        ("kuvo/group_chats/stream", &list),
        ("kuvo/group_chats/candidates", &candidates),
        ("kuvo/group_chats/:id", &detail),
        ("kuvo/group_chats/:id/events", &detail),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(json!({
            "route":format!("GET {path}"),"feature":"group_chats","answers":{"200":response}
        }))?);
    }

    // Clients mint operation IDs once, echo references, cursor, proposal and
    // revision from confirmed views and supply only picks and public text.
    for (path, body) in [
        (
            "kuvo/group_chats",
            json!({"operation":"string","host":"string","leader":"string","members?":{"list":member}}),
        ),
        (
            "kuvo/group_chats/:id/send",
            json!({"operation":"string","groupChat":group_chat,"text":"string","mentions?":{"list":member}}),
        ),
        (
            "kuvo/group_chats/:id/stop",
            json!({"operation":"string","groupChat":group_chat}),
        ),
        (
            "kuvo/group_chats/:id/viewed",
            json!({"operation":"string","groupChat":group_chat,"through":"number"}),
        ),
        (
            "kuvo/group_chats/:id/start-work",
            json!({"operation":"string","groupChat":group_chat,"resultId":"string","revision":"number"}),
        ),
    ] {
        answers.routes.push(serde_json::from_value::<Route>(json!({
            "route":format!("POST {path}"),"feature":"group_chats","body":{"object":body},"answers":{"200":receipt}
        }))?);
    }
    Ok(())
}
