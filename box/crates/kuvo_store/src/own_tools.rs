//! COMPAT(2027-03-11): The name Kuvo's own tools go by among an agent's MCP servers: `kuvo`, so its tools are
//! `kuvo_start_session` in the engine and `mcp__kuvo__start_session` in Claude Code. Steps
//! kept from before, and older boxes, name them `kuvo-browser`.
//! Goes when all supported peers, clients and rollback releases use the replacement.

/// The server's name, as the box registers it in every agent.
pub const SERVER: &str = "kuvo";
/// COMPAT(2027-03-11): The name before, read in past conversations' steps and from older boxes.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub const OLD_SERVER: &str = "kuvo-browser";

/// Tools only a bot is offered: it keeps a job, comes back on its own, and looks after the
/// sessions and projects it makes. A plain session still starts sessions (and reads the models and
/// projects to start them with), answers them, and lists or cancels wake-ups it already has.
pub const BOT_ONLY: &[&str] = &[
    "set_job",
    "schedule_wake_up",
    "watch_for_change",
    "stop_session",
    "compact_session",
    "make_project",
];

/// What to do instead of a tool Kuvo had: a bot's memory may still name it.
pub fn gone(tool: &str) -> Option<&'static str> {
    (tool == "notify_user").then_some("Kuvo has no notify_user anymore: write it as your message, which notifies the user by itself.")
}

/// Kept apart from the live catalog until the resident enables Group chats.
pub const GROUP_CHAT_CATALOG: &str = include_str!("../../../resources/browser/group_chats.json");
pub const GROUP_CHAT_BOT_ONLY: &[&str] = &[
    "group_chat_open",
    "group_chat_add",
    "group_chat_plan",
    "group_chat_floor",
    "group_chat_wait",
    "group_chat_finish",
    "group_chat_part",
];
pub const GROUP_CHAT_TOOLS: &[&str] = &[
    "group_chat_open", "group_chat_add", "group_chat_plan", "group_chat_floor", "group_chat_wait",
    "group_chat_finish", "group_chat_part", "group_chat_decline", "group_chat_say", "group_chat_pass", "group_chat_read", "group_chat_request_floor",
];

/// The tools every conversation is always listed: those agents call in many conversations (in
/// two weeks on one Mac, Dec 2026: queue_show in 354 sessions, queue_update 226, queue_add 59,
/// send_message 38, queue_list 20, plan_limits 14, read_conversation 9; no other in more than 6).
/// Each listed tool's definition is sent with every step of an agent that doesn't defer them, so
/// the rest are found with [`FIND`] and run with [`CALL`].
pub const LISTED: &[&str] = &[
    "queue_show",
    "queue_update",
    "queue_add",
    "queue_list",
    "send_message",
    "read_conversation",
    "plan_limits",
    "run_in_background",
];
/// Listed for a bot as well, which leads sessions, shows what they made and comes back on its own
/// (each called over a hundred times by a bot in those two weeks).
pub const LISTED_BOT: &[&str] = &[
    "start_session",
    "show_file",
    "answer_ask",
    "schedule_wake_up",
    "watch_for_change",
    "cancel_wake_up",
];
/// Whether a connection shared by bots and other conversations (OpenCode's) lists `tool`: it
/// lists a bot's [`LISTED_BOT`] only where they're [`BOT_ONLY`], which each conversation that
/// isn't a bot's leaves out (as boxes before the short list did too). The others are found and
/// run through [`CALL`] there.
pub fn listed_shared(tool: &str) -> bool {
    LISTED.contains(&tool) || (LISTED_BOT.contains(&tool) && BOT_ONLY.contains(&tool))
}
/// Finds Kuvo's tools that aren't listed and describes them.
pub const FIND: &str = "find_tools";
/// Runs one of them by its name.
pub const CALL: &str = "call_tool";
/// Not for a model, and in no list: an agent's program asks it before a step whether you said
/// anything of it. It waits as long as you take to answer.
pub const WEIGH: &str = "weigh_step";

/// A step of [`CALL`] as the tool it ran: `kuvo_call_tool` with `{"name":"queue_labels",
/// "arguments":{…}}` is `kuvo_queue_labels` with those arguments, under the step's own spelling of
/// the server. `None` for any other step, or one whose tool isn't named yet.
pub fn called(name: &str, input: &serde_json::Value) -> Option<(String, serde_json::Value)> {
    let server = name.strip_suffix(CALL).filter(|_| is(name, CALL))?;
    let inner = bare(input["name"].as_str()?.trim());
    let plain = !inner.is_empty()
        && inner.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !plain || [FIND, CALL].contains(&inner) || inner.starts_with("integration_") {
        return None;
    }
    let arguments = match &input["arguments"] {
        serde_json::Value::Object(_) => input["arguments"].clone(),
        _ => serde_json::json!({}),
    };
    Some((format!("{server}{inner}"), arguments))
}

/// The tool a [`CALL`] names while its input is still being written (`{"name":"queue_labels",…`),
/// once its name is whole: as which its step is shown from then on.
pub fn streamed(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('{')?.trim_start().strip_prefix("\"name\"")?;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let name = &rest[..rest.find('"')?];
    (!name.is_empty()).then_some(name)
}

/// The tool an MCP `tools/call`'s params run: the one it names, or for [`CALL`] the one it runs.
pub fn runs(params: &serde_json::Value) -> Option<&str> {
    let name = params["name"].as_str()?;
    if name == CALL {
        return params["arguments"]["name"].as_str().map(|inner| bare(inner.trim()));
    }
    Some(name)
}

/// The tool a step's name is, if it's one of Kuvo's own: `kuvo_send_message`,
/// `mcp__kuvo__send_message`, or either with the old name.
pub fn tool(name: &str) -> Option<&str> {
    let plain = |server: &str| name.strip_prefix(server)?.strip_prefix('_');
    let mcp = |server: &str| name.strip_prefix("mcp__")?.strip_prefix(server)?.strip_prefix("__");
    [OLD_SERVER, SERVER]
        .into_iter()
        .find_map(|server| plain(server).or_else(|| mcp(server)))
        .filter(|tool| !tool.is_empty())
}

/// A tool's own name, as an agent may give it to call_tool: `queue_labels`, or with the server's
/// name before it (`kuvo_queue_labels`, `mcp__kuvo__queue_labels`). (kuvo_help is its own name.)
pub fn bare(name: &str) -> &str {
    match tool(name) {
        Some(tool) if name != "kuvo_help" => tool,
        _ => name,
    }
}

/// The engine's name for one of Kuvo's own tools: `kuvo_{tool}`.
pub fn named(tool: &str) -> String {
    format!("{SERVER}_{tool}")
}

/// Whether a server's name is one Kuvo keeps for its own tools: its server names, or any
/// beginning with `kuvo_` (whose flattened tool names would read as Kuvo's own).
pub fn reserved_server(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == SERVER || lower == OLD_SERVER || lower.starts_with("kuvo_")
}

/// Another server's tool as a step names it: `{server}_{tool}`, kept apart with an `mcp_` prefix
/// when those names would read as one of Kuvo's own (a server named `kuvo_queue`, tool `show`).
pub fn foreign(server: &str, tool: &str) -> String {
    let name = format!("{server}_{tool}");
    let own_server = [SERVER, OLD_SERVER].contains(&server);
    if !own_server && self::tool(&name).is_some() {
        format!("mcp_{name}")
    } else {
        name
    }
}

/// The integration a step calls a tool of, by its id: named in the step's tool
/// (`kuvo_integration_linear__search`), or in what `integration_call` was given.
pub fn integration<'a>(name: &'a str, input: &'a serde_json::Value) -> Option<&'a str> {
    let id = match tool(name)? {
        "integration_call" => input["integration"].as_str()?.trim(),
        named => named.strip_prefix("integration_")?.split_once("__")?.0,
    };
    (!id.is_empty()).then_some(id)
}

/// Whether `name` is Kuvo's own `tool`, by either name.
pub fn is(name: &str, tool: &str) -> bool {
    self::tool(name) == Some(tool)
}

/// Whether a step is Kuvo's own `tool`: by the server's name, its old one, or the old one as
/// some agents spelled it.
pub fn own(name: &str, tool: &str) -> bool {
    is(name, tool)
        || ["kuvo_browser_", "mcp__kuvo_browser__"].iter().any(|old| name.strip_prefix(old) == Some(tool))
}

/// The tool a step runs, by its bare name: Kuvo's own without its server, and the one
/// `call_tool` runs once its input names it.
pub fn bare_tool(name: &str, input: &serde_json::Value) -> String {
    let called = called(name, input).map(|(name, _)| name);
    let name = called.as_deref().unwrap_or(name);
    self::tool(name).unwrap_or(name).to_ascii_lowercase()
}

/// Whether a step named `name` is a call of Kuvo's `tool`, where that decides what it may do: by
/// the tool's name alone, or with Kuvo's server before it. Another server can have a tool of the
/// same name (`other_queue_show`), so how a name ends says nothing of whose tool it is.
pub fn calls(name: &str, tool: &str) -> bool {
    name == tool || is(name, tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_names_its_tool_by_the_new_name_or_the_old() {
        for name in ["kuvo_show_file", "mcp__kuvo__show_file", "kuvo-browser_show_file", "mcp__kuvo-browser__show_file"] {
            assert_eq!(tool(name), Some("show_file"), "{name}");
        }
        assert_eq!(tool("kuvo_browser_navigate"), Some("browser_navigate"));
        for name in ["kuvo_", "kuvoshow_file", "linear_list_issues", "mcp__linear__list", "show_file"] {
            assert_eq!(tool(name), None, "{name}");
        }
    }

    #[test]
    fn another_servers_tool_of_the_same_name_isnt_kuvos() {
        for name in ["queue_show", "kuvo_queue_show", "mcp__kuvo__queue_show", "kuvo-browser_queue_show", "mcp__kuvo-browser__queue_show"] {
            assert!(calls(name, "queue_show"), "{name}");
        }
        for name in [
            "other_queue_show", "mcp__other__queue_show", "mcp_other_queue_show", "notkuvo_queue_show", "Kuvo_queue_show",
            "kuvo_labs_queue_show", "kuvo_integration_other__queue_show", "mcp_kuvo_queue_show", "kuvo_queue_show_all", "_queue_show",
        ] {
            assert!(!calls(name, "queue_show"), "{name}");
        }
        assert!(calls("kuvo_kuvo_help", "kuvo_help") && calls("kuvo_help", "kuvo_help"));
    }

    #[test]
    fn another_servers_flattened_name_never_reads_as_kuvos() {
        assert_eq!(foreign("kuvo_queue", "show"), "mcp_kuvo_queue_show");
        assert!(!calls(&foreign("kuvo_queue", "show"), "queue_show"));
        assert_eq!(foreign("kuvo", "queue_show"), "kuvo_queue_show");
        assert!(calls(&foreign("kuvo", "queue_show"), "queue_show"));
        assert_eq!(foreign("other", "queue_show"), "other_queue_show");
        for reserved in ["kuvo_queue", "Kuvo_Queue", "kuvo", "kuvo-browser"] {
            assert!(reserved_server(reserved), "{reserved}");
        }
        for allowed in ["kuvo-labs", "marketplace-kuvo", "other"] {
            assert!(!reserved_server(allowed), "{allowed}");
        }
    }

    #[test]
    fn a_step_names_the_integration_it_calls() {
        let none = serde_json::json!({});
        let given = serde_json::json!({"integration":"linear","tool":"search","arguments":{}});
        assert_eq!(integration("kuvo_integration_mcp-cloudflare-com__docs", &none), Some("mcp-cloudflare-com"));
        assert_eq!(integration("mcp__kuvo__integration_call", &given), Some("linear"));
        for (name, input) in [("kuvo_integration_call", &none), ("kuvo_integration_list", &given), ("kuvo_queue_show", &given), ("other_integration_call", &given)] {
            assert_eq!(integration(name, input), None, "{name}");
        }
    }

    #[test]
    fn a_call_through_call_tool_is_the_tool_it_ran() {
        let input = serde_json::json!({"name":"queue_labels","arguments":{"queue":"mine"}});
        for (name, as_run) in [
            ("kuvo_call_tool", "kuvo_queue_labels"),
            ("mcp__kuvo__call_tool", "mcp__kuvo__queue_labels"),
        ] {
            assert_eq!(called(name, &input), Some((as_run.into(), serde_json::json!({"queue":"mine"}))), "{name}");
        }
        let prefixed = serde_json::json!({"name":"mcp__kuvo__list_projects"});
        assert_eq!(called("kuvo_call_tool", &prefixed), Some(("kuvo_list_projects".into(), serde_json::json!({}))));
        // (Named while its input is still written, before its arguments are.)
        assert_eq!(streamed("{\"name\": \"queue_labels\", \"argu"), Some("queue_labels"));
        for partial in ["", "{\"na", "{\"name\":\"queue_lab", "{\"arguments\":{},\"name\":\"x\"}"] {
            assert_eq!(streamed(partial), None, "{partial}");
        }
        for name in ["kuvo_help", "kuvo_kuvo_help", "mcp__kuvo__kuvo_help"] {
            let help = serde_json::json!({"name":name});
            assert_eq!(called("kuvo_call_tool", &help), Some(("kuvo_kuvo_help".into(), serde_json::json!({}))), "{name}");
        }
        for input in [serde_json::json!({}), serde_json::json!({"name":"call_tool"}), serde_json::json!({"name":"integration_x__y"}), serde_json::json!({"name":"Bad Name"})] {
            assert_eq!(called("kuvo_call_tool", &input), None, "{input}");
        }
        assert_eq!(called("linear_call_tool", &input), None);
        assert_eq!(called("kuvo_queue_show", &input), None);
    }
}
