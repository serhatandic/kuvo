//! Native route declarations. The generated types are also the service's view types.
//! Producers apply to every field in each block, including optional fields.
use super::{Answers, Route, reply_fields};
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
        "look?":{"object":{"color":"string","shape":"string","face":"string","material?":"string","paint?":"string"}}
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
    // or the chat's status before there is one. `waitsForYou` counts the `asks` of its detail,
    // and, for a client, the sessions made for the chat that ask you something: no list has those.
    // `waiting`: nobody works, it waits for a member who hasn't begun.
    // `createdAt`: when it was made, only in a list asked for with `created=1`, and from another
    // computer only where both have `group_chats.created`.
    let summary = json!({"object":{
        "groupChat":group_chat,"hostName":"string","leader":"string","name":"string",
        "otherMembers?":{"list":member},"sessionProviders?":{"map":"string"},
        "revision":"number","state":state,"end?":end,"createdAt?":"number","activityAt":"number",
        "activity":"string","timeWords":"string","unread":"bool","attention?":"string","open?":{"object":{"session":"string"}},"status":"string",
        "waitsForYou?":"number","waiting?":"bool",
        "freshness":freshness,"notice?":"string"
    }});
    let list = json!({"object":{
        "sequence":"number","computers":{"list":computer},"groupChats":{"list":summary}
    }});

    // Host public log. The host stamps sequence, time, kind and attribution.
    // The author supplies public text, reply target and references. Only the
    // user supplies mentions. `files` are what came with it (`group_chats.files`), each named by its
    // SHA-256, with the computer that keeps it: its key from the host, its name for a client. The
    // serving computer adds `path` and `uri` where that's itself. `answers` is the question of a result a user's message answers. System rows describe confirmed transitions.
    let message = json!({"object":{
        "sequence":"number","at":"number","timeWords":"string",
        "kind":choices(&["user","speech","question","pass","added","request","notice","result"]),
        "author?":member,"text":"string","replyTo?":"number","mentions?":{"list":member},
        "attachments?":{"list":"string"},"resultId?":"string","answers?":"string",
        "files?":{"list":{"object":{
            "id":"string","name":"string","size":"number","kind":"string","kindLabel":"string","computer":"string",
            "path?":"string","uri?":"string"
        }}}
    }});
    let page = json!({"object":{"after":"number","through":"number","more":"bool","messages":{"list":message}}});

    // Host result writer freezes the leader's validated findings. Every result
    // stays, oldest first. `fallback` marks what older versions wrote by
    // themselves. The task dispatcher supplies live statuses. A result's message
    // says it in words: its conclusion, what happens now and what's yours to say.
    let citations = json!({"object":{"messages":{"list":"number"},"evidence":{"list":"string"}}});
    let decision = json!({"object":{
        "point":"string","text":"string","why":"string","recommendation":"bool","cites":citations
    }});
    // `positions` says who suggests what. `forYou` while the person is asked, and `answer` once
    // they, or a later result, settled it.
    let open = json!({"object":{
        "id":"string","point":"string","question":"string","missing?":"string","positions":{"list":"string"},"cites":citations,
        "forYou?":"bool","answer?":{"object":{"text":"string","by":"string","at":"number","timeWords":"string"}}
    }});
    // A part's `words` say how far it is, empty while it's only proposed.
    let task = json!({"object":{
        "id":"string","member":member,"task":"string","dependsOn":{"list":"string"},
        "status":choices(&["proposed","pending","started","completed","failed","refused","cancelled"]),
        "words":"string"
    }});
    let result = json!({"object":{
        "id":"string","at":"number","leader":"string",
        "end":end,"fallback":"bool","summary":"string",
        "decided":{"list":decision},"open":{"list":open},"tasks":{"list":task}
    }});
    // The serving computer tracks pending delivery. The host alone confirms
    // acceptance with a revision and the sequence of any published message.
    let receipt = json!({"object":{
        "operation":"string","groupChat?":group_chat,"status":choices(&["pending","accepted","failed"]),
        "revision?":"number","sequence?":"number","words?":"string"
    }});
    // What the chat asks the person, drawn and worded as a conversation's asks are: the questions
    // of its results that are theirs (`question:<result>:<n>`), then handing out the work
    // (`split:<result>`).
    let (shown, proposal): (Value, Value) =
        (serde_json::from_str(reply_fields::SHOWN)?, serde_json::from_str(reply_fields::PROPOSAL)?);
    let ask = json!({"oneOf":[
        {"label":"Question","shape":{"object":{
            "id":"string","kind":{"literal":"question"},"session":"string","title":"string","posted":"bool","shown":shown,
            "questions":{"list":{"object":{"key":"string","question":"string","multiple":"bool","custom":"bool","required":"bool",
                "options":{"list":{"object":{"value":"string","label":"string","description?":"string"}}}}}}
        }}},
        {"label":"Work","shape":{"object":{
            "id":"string","kind":{"literal":"other"},"session":"string","title":"string","message":"string","dismiss":"bool",
            "posted":"bool","shown":shown,"proposal":proposal
        }}}
    ]});
    // `waiting` is who the chat waits for and why, from what's confirmed: never from the time that
    // passed. `goOn` says it can go on without them, `leaders` who could lead instead of a leader.
    // `whyWords` is empty while a turn has only just begun: `status` says that.
    // Host actor supplies purpose, ordered admissions, floor, wait, stage
    // and available actions. Serving computer masks stale actions/speakers. `line` is what the
    // speaker's turn does now (`activity`: PROTOCOL.md, "What a turn is doing"): its own turn's on
    // the serving computer, else only that it works or asks, as that computer's lists have it.
    // Only the grant's speakerPrompt travels between computers.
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
            "at":"number","member?":member,"words?":"string","leaders?":{"list":member}
        }},
        "waiting?":{"object":{
            "id":"string","kind":choices(&["turn","joining"]),"member":member,"leads":"bool",
            "since":"number","sinceWords":"string",
            "why":choices(&["sending","offline","queued","noReply","limit"]),"whyWords":"string","until?":"number",
            "goOn":"bool","leaders":{"list":member}
        }},
        "page?":page,"result?":result,"results":{"list":result},"deliveries":{"list":receipt},
        "asks?":{"list":ask},
        "actions":{"object":{"send":"bool","stop":"bool","viewed":"bool"}}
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

    // What its menu offers beside its pin, in the shape of a session's: each with its words and what's
    // asked first. `held`: why none of it can be done now.
    answers.routes.push(serde_json::from_value::<Route>(json!({
        "route":"GET kuvo/group_chats/:id/actions","feature":"group_chats.manage","answers":{"200":{"object":{
            "actions":{"list":{"object":{
                "id":choices(&["rename","delete"]),"label":"string","destructive?":{"literal":true},
                "confirm?":{"object":{"title":"string","message":"string","label":"string"}}
            }}},
            "held?":"string"
        }}}
    }))?);

    // Clients mint operation IDs once, echo references, cursor and an ask's ID
    // from confirmed views and supply only picks and public text. An answer with
    // `yes: false` skips the question, or leaves the work as proposed. A message's `files` go as a
    // prompt's do (`file://` on the serving computer, or `data:`), to a box with `group_chats.files`.
    for (path, body) in [
        (
            "kuvo/group_chats",
            json!({"operation":"string","host":"string","leader":"string","members?":{"list":member}}),
        ),
        (
            "kuvo/group_chats/:id/send",
            json!({"operation":"string","groupChat":group_chat,"text":"string","mentions?":{"list":member},
                "pasted?":{"list":{"object":{"start":"number","end":"number"}}},
                "files?":{"list":{"object":{"uri":"string","name?":"string"}}}}),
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
            "kuvo/group_chats/:id/answer",
            json!({"operation":"string","groupChat":group_chat,"ask":"string","yes":"bool","text?":"string"}),
        ),
        (
            "kuvo/group_chats/:id/go-on",
            json!({"operation":"string","groupChat":group_chat,"waiting":"string"}),
        ),
        (
            "kuvo/group_chats/:id/lead",
            json!({"operation":"string","groupChat":group_chat,"leader":"string","waiting?":"string"}),
        ),
        (
            "kuvo/group_chats/:id/rename",
            json!({"operation":"string","groupChat":group_chat,"name":"string"}),
        ),
        (
            "kuvo/group_chats/:id/delete",
            json!({"operation":"string","groupChat":group_chat}),
        ),
    ] {
        let manages = path.ends_with("/rename") || path.ends_with("/delete");
        let feature = if manages { "group_chats.manage" } else { "group_chats" };
        answers.routes.push(serde_json::from_value::<Route>(json!({
            "route":format!("POST {path}"),"feature":feature,"body":{"object":body},"answers":{"200":receipt}
        }))?);
    }
    Ok(())
}
