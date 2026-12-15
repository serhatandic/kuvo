//! Real resident, Grok's and Antigravity's adapter, and holder; the test binary is the agent. It
//! numbers its requests from 0 in every process, and names its calls as the one before did: an
//! answer belongs to the ask it was given to.
#![cfg(unix)]

#[path = "support/asks_twice.rs"]
mod asks_twice;

use asks_twice::{Asking, answers, hears, prompted};
use kuvo_agents::{accounts::AgentKind, acp::AcpFactory, live_asks::Ask, roster::Factory};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const GROK: (&str, (&str, &str)) = (
    "grok",
    (".grok/auth.json", r#"{"test":{"key":"test-only"}}"#),
);
const ANTIGRAVITY: (&str, (&str, &str)) = (
    "agy",
    (
        "agents/antigravity/profile/antigravity-acp/kuvo-sign-in.json",
        r#"{"id":"agy_test"}"#,
    ),
);

#[test]
fn a_one_time_approval_is_not_given_to_another_command_after_a_restart() {
    case(GROK, ["command", "once", "retry"]);
}

#[test]
fn an_approval_for_the_turn_is_not_given_to_another_command_after_a_restart() {
    case(GROK, ["command", "always", "retry"]);
}

#[test]
fn a_one_time_approval_is_not_given_to_another_command_by_the_next_resident() {
    case(GROK, ["command", "once", "handover"]);
}

#[test]
fn the_same_command_from_the_same_holder_keeps_its_answer() {
    case(GROK, ["command", "once", "replay"]);
}

#[test]
fn an_approval_given_while_the_connection_is_gone_reaches_the_same_agent_once() {
    case(GROK, ["command", "once", "drop"]);
}

#[test]
fn a_one_time_approval_is_not_given_to_another_file_after_a_restart() {
    case(ANTIGRAVITY, ["file", "once", "retry"]);
}

#[test]
fn an_approval_for_the_turn_is_not_given_to_another_file_after_a_restart() {
    case(ANTIGRAVITY, ["file", "always", "retry"]);
}

#[test]
fn a_one_time_approval_is_not_given_to_another_file_by_the_next_resident() {
    case(ANTIGRAVITY, ["file", "once", "handover"]);
}

#[test]
fn the_same_file_from_the_same_holder_keeps_its_answer() {
    case(ANTIGRAVITY, ["file", "once", "replay"]);
}

#[test]
fn an_answer_is_not_given_to_another_question_after_a_restart() {
    case(GROK, ["question", "yes", "retry"]);
}

#[test]
fn an_answer_is_not_given_to_another_question_about_a_call_of_the_same_name() {
    case(GROK, ["call question", "yes", "retry"]);
}

#[test]
fn an_answer_is_not_given_to_another_question_by_the_next_resident() {
    case(GROK, ["question", "yes", "handover"]);
}

#[test]
fn a_question_arriving_during_handover_stays_answerable() {
    case(GROK, ["question", "yes", "during"]);
}

#[test]
fn the_same_question_from_the_same_holder_keeps_its_answer() {
    case(GROK, ["question", "yes", "replay"]);
}

#[test]
fn an_answer_is_not_given_to_another_choice_after_a_restart() {
    case(ANTIGRAVITY, ["choice", "yes", "retry"]);
}

#[test]
fn the_same_form_from_the_same_holder_keeps_its_answer() {
    case(GROK, ["form", "yes", "replay"]);
}

fn case((program, sign_in): (&str, (&str, &str)), case: [&str; 3]) {
    asks_twice::ask_case(
        "ask_scenario",
        (program, "asking_agent"),
        &[sign_in, ("one.txt", "one"), ("two.txt", "two")],
        case,
    );
}

/// What each of its two asks is about.
fn words(root: &Path, kind: &str) -> [String; 2] {
    match kind {
        "command" => ["git status", "rm notes.txt"].map(String::from),
        "file" => ["one.txt", "two.txt"].map(|name| root.join(name).display().to_string()),
        _ => ["Go on?", "Delete everything?"].map(String::from),
    }
}

#[test]
#[ignore = "launched in the scenario's private environment"]
fn ask_scenario() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let kind = env::var("ASK_KIND").unwrap();
    let asking = if matches!(kind.as_str(), "file" | "choice") {
        Asking {
            kind: AgentKind::Antigravity,
            provider: "antigravity",
            action: "read",
            factory: |home, binary| {
                Arc::new(AcpFactory::new(AgentKind::Antigravity, home, binary, None))
                    as Arc<dyn Factory>
            },
        }
    } else {
        Asking {
            kind: AgentKind::Grok,
            provider: "grok-cli",
            action: "shell",
            factory: |home, binary| {
                Arc::new(AcpFactory::new(AgentKind::Grok, home, binary, None)) as Arc<dyn Factory>
            },
        }
    };
    let words = words(&root, &kind);
    let [(asked, first), (again, second)] = asks_twice::asks_twice(asking, words.clone());
    // Each is still shown on the step of the call it's about.
    let call = match kind.as_str() {
        "command" | "call question" => Some("call"),
        "choice" => Some("interaction_1"),
        _ => None,
    };
    for ask in [&asked, &again] {
        let shown = match ask {
            Ask::Permission(ask) => &ask.tool_call_id,
            Ask::Question(ask) => &ask.tool_call_id,
        };
        assert_eq!(shown.as_deref(), call);
    }
    match kind.as_str() {
        "command" => {
            assert_eq!(first["outcome"]["optionId"], "yes");
            assert_eq!(second["outcome"]["optionId"], "no");
        }
        "choice" => {
            for response in [first, second] {
                assert_eq!(response["outcome"]["outcome"], "cancelled");
            }
        }
        "file" => {
            assert_eq!(first["content"], "one");
            assert_eq!(second["message"], "Declined.");
        }
        "form" => {
            assert_eq!(first["content"]["q"], "yes");
            assert_eq!(second["content"]["q"], "no");
        }
        _ => {
            for (response, question) in [first, second].iter().zip(words) {
                let status = response["answers"][&question][0].as_str().unwrap();
                assert!(!matches!(status, "yes" | "no"));
            }
        }
    }
}

#[test]
#[ignore = "stand-in agent inside the holder"]
fn asking_agent() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let kind = env::var("ASK_KIND").unwrap();
    let goes_on = matches!(env::var("ASK_PATH").unwrap().as_str(), "replay" | "drop" | "during");
    let words = words(&root, &kind);
    let say = |message: Value| {
        println!("{message}");
        std::io::stdout().flush().unwrap();
    };
    let ask = |which: usize| {
        let about = &words[which];
        let options = json!([
            {"optionId":"yes","kind":"allow_once","name":"Yes"},
            {"optionId":"no","kind":"reject_once","name":"No"}
        ]);
        let questions = json!([{"id":"q","question":about}]);
        let (method, params) = match kind.as_str() {
            "command" => (
                "session/request_permission",
                json!({"sessionId":"native","options":options,"toolCall":{"toolCallId":"call",
                    "kind":"execute","title":"A command","rawInput":{"command":about}}}),
            ),
            "choice" => (
                "session/request_permission",
                json!({"sessionId":"native","options":options,
                    "toolCall":{"toolCallId":"interaction_1","title":about}}),
            ),
            "file" => (
                "fs/read_text_file",
                json!({"sessionId":"native","path":about}),
            ),
            "form" => (
                "elicitation/create",
                json!({"sessionId":"native","mode":"form","message":about,"requestedSchema":
                    {"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}}),
            ),
            "call question" => (
                "x.ai/ask_user_question",
                json!({"sessionId":"native","toolCallId":"call","questions":questions}),
            ),
            _ => (
                "x.ai/ask_user_question",
                json!({"sessionId":"native","questions":questions}),
            ),
        };
        say(json!({"jsonrpc":"2.0","id":0,"method":method,"params":params}));
    };
    let mut which = 0;
    let mut prompt = Value::Null;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let Some(method) = message["method"].as_str() else {
            assert_eq!(*id, 0);
            hears(&root, &words[which], &message);
            if which == 0 && !goes_on {
                std::process::exit(1);
            }
            if which == 0 {
                if env::var("ASK_PATH").unwrap() == "during" {
                    while !root.join("kept").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
                which = 1;
                ask(which);
                continue;
            }
            say(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native",
                "update":{"sessionUpdate":"agent_message_chunk",
                    "content":{"type":"text","text":"Finished"}}}}),
            );
            say(json!({"jsonrpc":"2.0","id":prompt,"result":{"stopReason":"end_turn"}}));
            continue;
        };
        let result = match method {
            "initialize" => {
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}})
            }
            "session/new" => json!({"sessionId":"native"}),
            "session/prompt" => {
                prompted(&root);
                prompt = id.clone();
                which = usize::from(!answers(&root).is_empty());
                ask(which);
                continue;
            }
            _ => json!({}),
        };
        say(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}
