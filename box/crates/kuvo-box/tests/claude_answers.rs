//! Real resident, Claude Code's adapter, and holder; the test binary is Claude Code. Each process
//! gives its first request the same tool call and request IDs: an answer belongs to the ask it was
//! given to.
#![cfg(unix)]

#[path = "support/asks_twice.rs"]
mod asks_twice;

use asks_twice::{Asking, answers, hears, prompted};
use kuvo_agents::{accounts::AgentKind, claude::ClaudeFactory, live_asks::Ask, roster::Factory};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, Write},
    path::PathBuf,
    sync::Arc,
};

#[test]
fn a_one_time_approval_is_not_given_to_another_command_after_a_restart() {
    case(["command", "once", "retry"], false);
}

#[test]
fn an_approval_for_the_turn_is_not_given_to_another_command_after_a_restart() {
    case(["command", "always", "retry"], false);
}

#[test]
fn a_one_time_approval_is_not_given_to_another_command_by_the_next_resident() {
    case(["command", "once", "handover"], false);
}

#[test]
fn the_same_command_from_the_same_holder_keeps_its_answer() {
    case(["command", "once", "replay"], false);
}

#[test]
fn a_command_an_earlier_version_asked_keeps_the_answer_saved_then() {
    case(["command", "once", "replay"], true);
}

#[test]
fn a_question_is_not_taken_for_another_after_a_restart() {
    case(["question", "yes", "retry"], false);
}

/// `older`: the holder was started by an earlier version, whose asks went by Claude Code's IDs.
fn case(case: [&str; 3], older: bool) {
    let program = env::current_exe().unwrap().display().to_string().replace('\'', "'\\''");
    // `claude auth status`: signed in. Anything else is the stand-in.
    let launcher = format!(
        "#!/bin/sh\nif [ \"$1\" = auth ]; then echo '{{\"loggedIn\":true,\"authMethod\":\"claude.ai\"}}'; exit 0; fi\nif [ \"$1\" = --print ]; then /bin/cat >/dev/null; echo '{{\"subtype\":\"success\",\"result\":\"WAKE\"}}'; exit 0; fi\nexec '{program}' --exact claude_asking_agent --ignored --nocapture -- \"$@\"\n"
    );
    let files = [
        // (Over the harness's launcher, keeping its mode.)
        ("bin/claude", launcher.as_str()),
        (
            ".claude.json",
            r#"{"oauthAccount":{"accountUuid":"A-0","organizationUuid":"O-1"}}"#,
        ),
        (".claude/.credentials.json", "{}"),
    ];
    let [kind, reply, path] = case;
    let wait = if path == "handover" { "600000" } else { "1" };
    let mut variables = vec![
        ("ASK_KIND", kind),
        ("ASK_REPLY", reply),
        ("ASK_PATH", path),
        ("KUVO_TEST_RETRY_MS", wait),
        ("KUVO_SANDBOX", "off"),
    ];
    if older {
        variables.push(("KUVO_TEST_CLAUDE_OLDER_ASKS", "1"));
    }
    asks_twice::run(
        "claude_ask_scenario",
        ("claude", "claude_asking_agent"),
        &files,
        &variables,
    );
}

fn words(kind: &str) -> [String; 2] {
    match kind {
        "command" => ["git status", "rm notes.txt"].map(String::from),
        _ => ["Go on?", "Delete everything?"].map(String::from),
    }
}

#[test]
#[ignore = "launched in the scenario's private environment"]
fn claude_ask_scenario() {
    let kind = env::var("ASK_KIND").unwrap();
    let older = env::var_os("KUVO_TEST_CLAUDE_OLDER_ASKS").is_some();
    let asking = Asking {
        kind: AgentKind::Claude,
        provider: "claude-code",
        action: "shell",
        factory: |home, binary| Arc::new(ClaudeFactory::new(home, binary)) as Arc<dyn Factory>,
    };
    let words = words(&kind);
    let [(asked, first), (again, second)] = asks_twice::asks_twice(asking, words.clone());
    for ask in [&asked, &again] {
        let (id, shown) = match ask {
            Ask::Permission(ask) => (&ask.id, &ask.tool_call_id),
            Ask::Question(ask) => (&ask.id, &ask.tool_call_id),
        };
        // Still shown on the step of the call it's about.
        let call = shown.as_deref().unwrap();
        assert!(call.starts_with("tool-"), "{call}");
        if older {
            assert_eq!(id, call);
        } else {
            let (holder, native) = id.strip_prefix("claude-").unwrap().split_once('-').unwrap();
            assert_eq!(holder.len(), 12, "{id}");
            assert_eq!(native, call);
        }
    }
    match kind.as_str() {
        "command" => {
            assert_eq!(first["behavior"], "allow");
            assert_eq!(second["behavior"], "deny");
        }
        _ => {
            // Each is let go with word that the answer comes as a message, never with another's.
            for response in [first, second] {
                assert_eq!(response["behavior"], "deny");
                assert!(response["message"].as_str().unwrap().contains("new message"));
            }
        }
    }
}

#[test]
#[ignore = "stand-in agent inside the holder"]
fn claude_asking_agent() {
    // With one test thread the harness starts a "test … " line first: end it.
    println!();
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let kind = env::var("ASK_KIND").unwrap();
    let goes_on = env::var("ASK_PATH").unwrap() == "replay";
    let args: Vec<_> = env::args().collect();
    let native = args
        .iter()
        .position(|arg| arg == "--resume" || arg == "--session-id")
        .map(|index| args[index + 1].clone())
        .unwrap();
    let words = words(&kind);
    let say = |message: Value| {
        println!("{message}");
        std::io::stdout().flush().unwrap();
    };
    // A process that goes on names its second ask apart; one started again names it as its first.
    let ask = |which: usize| {
        let (request, call) = if goes_on {
            (format!("ask-{which}"), format!("tool-{which}"))
        } else {
            ("ask".to_owned(), "tool-1".to_owned())
        };
        let about = &words[which];
        let (tool, input) = match kind.as_str() {
            "command" => ("Bash", json!({"command":about})),
            _ => (
                "AskUserQuestion",
                json!({"questions":[{"question":about,"header":"Q","options":[]}]}),
            ),
        };
        let frame = json!({"type":"control_request","request_id":request,"request":{
            "subtype":"can_use_tool","tool_name":tool,"input":input,"tool_use_id":call,
            "permission_suggestions":[]
        }});
        say(frame.clone());
        frame
    };
    let mut which = 0;
    let mut prompt = Value::Null;
    // The ask still waiting, which a Kuvo that takes this process over is told about.
    let mut open = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line.unwrap()) else {
            continue;
        };
        match message["type"].as_str() {
            Some("control_request") => {
                let pending: Vec<Value> = match message["request"]["subtype"].as_str() {
                    Some("initialize") => open.iter().cloned().collect(),
                    _ => Vec::new(),
                };
                say(json!({"type":"control_response","response":{
                    "subtype":"success","request_id":message["request_id"],"response":{},
                    "pending_permission_requests":pending
                }}));
            }
            Some("control_response") => {
                open = None;
                let response = &message["response"];
                assert!(response["request_id"].as_str().unwrap().starts_with("ask"));
                hears(&root, &words[which], &json!({"result":response["response"]}));
                if which == 0 && !goes_on {
                    std::process::exit(1);
                }
                if which == 0 {
                    which = 1;
                    open = Some(ask(which));
                    continue;
                }
                say(json!({"type":"assistant","message":{"id":"finished","model":"haiku",
                    "content":[{"type":"text","text":"Finished"}]}}));
                say(json!({"type":"result","subtype":"success","is_error":false,
                    "user_message_uuids":[prompt]}));
            }
            Some("user") => {
                prompted(&root);
                prompt = message["uuid"].clone();
                say(json!({"type":"system","subtype":"init","session_id":native}));
                which = usize::from(!answers(&root).is_empty());
                open = Some(ask(which));
            }
            _ => {}
        }
    }
}
