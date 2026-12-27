//! Agents see the real MCP server's instructions and tool list, without a browser.
#[path = "../../kuvo_agents/tests/reach/mod.rs"]
mod reach;

use kuvo_agents::tool_relay::NativeTools;
use kuvo_services::browser::tools::ToolServer;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn agents_are_not_offered_undrawn_conversation_content() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    let initialized = server.request(None, false, json!({"id":1,"method":"initialize"}), CancellationToken::new(), None).await;
    let listed = server.request(None, false, json!({"id":2,"method":"tools/list"}), CancellationToken::new(), None).await;
    let instructions = initialized["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("show_file"));
    assert!(!instructions.contains("<from-phone>"));
    assert!(instructions.contains("your question tool") && instructions.contains("end your turn with the question"));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "find_tools"));
    assert!(!tools.iter().any(|tool| tool["name"] == "show_widget"));
    let found = findable(&server, None).await;
    assert!(found.iter().any(|name| name == "show_file"));
    assert!(!found.iter().any(|name| name == "show_widget"));
    for text in [instructions.to_owned(), listed["result"].to_string()] {
        let text = text.to_lowercase();
        assert!(!text.contains("widget"), "{text}");
        assert!(!text.contains("mermaid"), "{text}");
    }
}

/// Which conversations are bots', as the box's bots say (a stand-in for them: no bots here).
struct Bots(&'static [&'static str]);
impl kuvo_services::browser::tools::BotSessions for Bots {
    fn is_bot<'a>(&'a self, session: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.0.contains(&session) })
    }
}

// The same MCP guide reaches a conversation's own agent and OpenCode's shared connection.
// The full definition costs nothing on an ordinary step, even for bots.
#[tokio::test]
async fn mac_asks_are_found_when_needed_by_plain_bot_and_shared_connections() {
    let home = tempfile::tempdir().unwrap();
    for mac in [true, false] {
        let server = ToolServer::new(home.path().to_owned(), mac).unwrap();
        server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
        for session in [Some("ses_plain"), Some("ses_bot"), None] {
            let request = async |method: &str, params: serde_json::Value| {
                let call = json!({"id":1, "method":method, "params":params});
                server.request(session, session.is_some(), call, CancellationToken::new(), None).await["result"].clone()
            };
            let init = request("initialize", json!({})).await;
            let guide = init["instructions"].as_str().unwrap();
            assert_eq!(guide.contains("mac_ask"), mac, "mac={mac}, session={session:?}");
            assert!(!request("tools/list", json!({})).await["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "mac_ask"));
            let found = request("tools/call", json!({"name":"find_tools","arguments":{"query":"mac_ask"}})).await;
            let described: serde_json::Value = serde_json::from_str(found["content"][0]["text"].as_str().unwrap().lines().next().unwrap()).unwrap();
            assert_eq!(described[0]["name"], "mac_ask");
            assert_eq!(described[0]["inputSchema"]["required"], json!(["permission", "why"]));
        }
        if !mac {
            let call = json!({"id":2,"method":"tools/call","params":{"name":"mac_ask","arguments":{"permission":"screen","why":"Check the layout."}}});
            let reply = server.request(Some("ses_plain"), true, call, CancellationToken::new(), None).await;
            assert_eq!(reply["result"]["content"][0]["text"], "macOS permissions don’t apply to Kuvo on this computer.");
            // The machine Helper offers Files only, and can arrive after the server started.
            std::fs::create_dir_all(home.path().join("run")).unwrap();
            std::fs::write(home.path().join("run/machine-helper"), b"").unwrap();
            let init = server.request(None, false, json!({"id":3,"method":"initialize"}), CancellationToken::new(), None).await;
            assert_eq!(init["result"]["instructions"].as_str().unwrap().contains("mac_ask"), cfg!(target_os="macos"));
        }
    }
}

/// The names find_tools gives a conversation when asked for nothing: every tool it may run.
async fn findable(server: &ToolServer, session: Option<&str>) -> Vec<String> {
    let call = json!({"id":3,"method":"tools/call","params":{"name":"find_tools","arguments":{}}});
    let answer = server.request(session, session.is_some(), call, CancellationToken::new(), None).await;
    let text = answer["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    text.lines().take_while(|line| !line.is_empty()).filter_map(|line| Some(line.split_once(": ")?.0.to_owned())).collect()
}

#[tokio::test]
async fn a_plain_session_is_offered_no_bot_only_tools_and_a_bot_is_offered_them_all() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    let offered = async |session: Option<&str>| {
        let initialized = server.request(session, true, json!({"id":1,"method":"initialize"}), CancellationToken::new(), None).await;
        let listed = server.request(session, true, json!({"id":2,"method":"tools/list"}), CancellationToken::new(), None).await;
        let names: Vec<String> = listed["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect();
        (names, initialized["result"]["instructions"].as_str().unwrap().to_owned(), initialized["result"]["serverInfo"]["name"].clone())
    };
    let (plain, plain_words, name) = offered(Some("ses_plain")).await;
    assert_eq!(name, "kuvo");
    // Listed: the few every conversation uses, and the pair that finds and runs the rest.
    // (The Work Queue's tools come from its route, which isn't here.)
    let mut expected: Vec<&str> = kuvo_store::own_tools::LISTED.iter().copied().filter(|tool| !tool.starts_with("queue_")).collect();
    expected.extend(["find_tools", "call_tool"]);
    let mut sorted = plain.clone();
    sorted.sort();
    expected.sort();
    assert_eq!(sorted, expected);
    let plain_found = findable(&server, Some("ses_plain")).await;
    for tool in kuvo_services::browser::tools::BOT_ONLY {
        assert!(!plain_found.iter().any(|name| name == tool), "{tool} offered to a plain session");
    }
    // (A plain session still starts sessions, follows and answers them, and runs long commands in
    // the background.)
    for tool in ["start_session", "list_sessions", "answer_ask", "list_models", "list_projects", "list_wake_ups", "cancel_wake_up", "send_message", "show_file", "run_in_background", "kuvo_help", "browser_navigate", "skill_read", "skill_propose", "bot_read", "bot_propose", "bot_change", "bot_delete", "computers_read", "move_session", "report_problem"] {
        assert!(plain_found.iter().any(|name| name == tool), "{tool} not offered to a plain session: {plain_found:?}");
    }
    assert!(plain.iter().any(|name| name == "run_in_background"), "run_in_background not listed for a plain session");
    let background = server.request(Some("ses_plain"), true, json!({"id":5,"method":"tools/call","params":{"name":"find_tools","arguments":{"query":"run_in_background"}}}), CancellationToken::new(), None).await;
    let described = background["result"]["content"][0]["text"].as_str().unwrap();
    assert!(described.contains("tail -f") && described.contains("sleep loops") && described.contains("about a minute"), "{described}");
    let shared_found = findable(&server, None).await;
    assert!(shared_found.iter().any(|name| name == "run_in_background"), "run_in_background not offered to a shared connection: {shared_found:?}");
    assert!(plain_words.contains("suggest a bot") && !plain_words.contains("schedule_wake_up"), "{plain_words}");
    assert!(plain_words.contains("find_tools describes it, call_tool runs it"), "{plain_words}");
    let (bot, bot_words, _) = offered(Some("ses_bot")).await;
    // Every agent is told to keep a command's output out of its context.
    for words in [&plain_words, &bot_words] {
        assert!(words.contains("print only what you need, long output to a file"), "{words}");
    }
    for tool in kuvo_store::own_tools::LISTED.iter().chain(kuvo_store::own_tools::LISTED_BOT).filter(|tool| !tool.starts_with("queue_")) {
        assert!(bot.iter().any(|name| name == tool), "{tool} not listed for a bot");
    }
    let bot_found = findable(&server, Some("ses_bot")).await;
    assert!(bot_found.iter().any(|name| name == "run_in_background"), "run_in_background not offered to a bot");
    assert!(bot.iter().any(|name| name == "run_in_background"), "run_in_background not listed for a bot");
    for tool in kuvo_services::browser::tools::BOT_ONLY {
        assert!(bot_found.iter().any(|name| name == tool), "{tool} not offered to a bot");
    }
    assert!(bot_words.contains("schedule_wake_up"), "{bot_words}");
    // (Claude Code cuts a server's instructions past 2,048 characters.)
    assert!(bot_words.chars().count() < 2048 && plain_words.chars().count() < 2048, "{}", bot_words.chars().count());
    // A connection shared by several conversations (OpenCode's) lists the bots' own tools for
    // each conversation to leave out or keep (as before the short list), without what a bot's or
    // a plain session's are for; a bot reaches its others with call_tool.
    let (shared, shared_words, _) = offered(None).await;
    let mut wanted: Vec<String> = plain.iter().cloned().chain(["schedule_wake_up", "watch_for_change"].map(str::to_owned)).collect();
    let mut shared_sorted = shared.clone();
    wanted.sort();
    shared_sorted.sort();
    assert_eq!(shared_sorted, wanted);
    assert!(shared_words.contains("print only what you need, long output to a file"), "{shared_words}");
    assert!(!shared_words.contains("schedule_wake_up") && !shared_words.contains("suggest a bot"), "{shared_words}");
}

// An agent is listed a few tools; find_tools describes the others and call_tool runs one as if it
// were called directly, with the same checks. Without the resident policy nothing runs.
#[tokio::test]
async fn a_tool_that_isnt_listed_is_found_and_called_by_its_name() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    // (Before the box can weigh it, nothing runs through call_tool.)
    let unweighed = server.request(Some("ses_plain"), true, json!({"id":1,"method":"tools/call","params":{"name":"call_tool","arguments":{"name":"kuvo_help","arguments":{"question":"?"}}}}), CancellationToken::new(), None).await;
    assert_eq!(unweighed["result"]["isError"], true, "{unweighed}");
    let call = async |session: &str, name: &str, arguments: serde_json::Value| {
        let call = json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let answer = server.request(Some(session), true, call, CancellationToken::new(), None).await;
        (answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned(), answer["result"]["isError"] == true)
    };
    let (found, error) = call("ses_plain", "find_tools", json!({"query":"kuvo_help"})).await;
    assert!(!error, "{found}");
    let described: serde_json::Value = serde_json::from_str(found.lines().next().unwrap()).unwrap();
    assert_eq!(described[0]["name"], "kuvo_help", "{found}");
    assert!(described[0]["inputSchema"]["properties"].is_object(), "{found}");
    let (words, _) = call("ses_plain", "find_tools", json!({"query":"wake"})).await;
    assert!(words.contains("list_wake_ups") && !words.contains("\"schedule_wake_up\""), "{words}");
    // The dispatcher has no live conversation policy here; a valid indirect call must fail closed.
    for name in ["kuvo_help", "mcp__kuvo__kuvo_help"] {
        let refused = call("ses_plain", "call_tool", json!({"name":name,"arguments":{"question":"What is a bot?"}})).await;
        assert_eq!(refused, ("kuvo_help can't be run through call_tool here.".into(), true));
    }
    // Its checks hold: a bot's tool for a bot alone, fields the tool has, only tools Kuvo has.
    let refused = call("ses_plain", "call_tool", json!({"name":"set_job","arguments":{}})).await;
    assert_eq!(refused, ("set_job is a bot's tool, and this conversation isn't a bot's.".into(), true));
    let misspelled = call("ses_plain", "call_tool", json!({"name":"kuvo_help","arguments":{"questoin":"?"}})).await;
    assert!(misspelled.1 && misspelled.0.contains("kuvo_help has no 'questoin'"), "{misspelled:?}");
    for (name, said) in [("no_such_tool", "Kuvo has no tool named no_such_tool"), ("call_tool", "Kuvo has no tool named call_tool"), ("integration_docs__read", "run it with integration_call")] {
        let (words, error) = call("ses_plain", "call_tool", json!({"name":name})).await;
        assert!(error && words.contains(said), "{name}: {words}");
    }
    let (words, error) = call("ses_plain", "call_tool", json!({})).await;
    assert!(error && words.contains("needs the name"), "{words}");
    // Arguments beside the name, where a model may put them, aren't dropped: it's told where they go.
    let (words, error) = call("ses_plain", "call_tool", json!({"name":"kuvo_help","question":"What is a bot?"})).await;
    assert!(error && words.contains("put question under arguments"), "{words}");
    // A Work Queue tool whose route doesn't answer (none here) says so, as when called directly.
    let direct = call("ses_plain", "queue_labels", json!({})).await;
    let through = call("ses_plain", "call_tool", json!({"name":"queue_labels"})).await;
    assert_eq!(through, direct);
}

struct NoProgram;
impl kuvo_agents::tool_relay::ToolSource for NoProgram {
    fn tools(&self, _: &str) -> Option<kuvo_agents::tool_relay::Tools> { None }
}

// OpenCode reaches Kuvo's tools over one connection for all its sessions, which names no session
// but each call's (`_meta`). It's listed every tool, and each session's own rules leave out what
// its conversation isn't offered (`engine_offer`); every call is checked by the conversation
// it names, and one naming none is a plain session's.
#[tokio::test]
async fn opencodes_shared_connection_gives_bot_only_tools_to_bots_alone() {
    let home = tempfile::tempdir().unwrap();
    let server = std::sync::Arc::new(ToolServer::new(home.path().to_owned(), false).unwrap());
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    let relay = reach::bench(|record| kuvo_agents::tool_relay::ToolRelay::new(record, std::sync::Arc::new(NoProgram)));
    relay.set_native(server);
    let tools = reach::reach(&relay, relay.engine_tools().await.unwrap().unwrap()).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = async |method: &str, params: serde_json::Value| -> serde_json::Value {
        client.post(&tools.url)
            .header("Authorization", &tools.authorization)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())
            .send().await.unwrap()
            .json().await.unwrap()
    };
    let listed = send("tools/list", json!({})).await;
    let listed: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    for tool in kuvo_store::own_tools::LISTED_BOT.iter().filter(|tool| kuvo_services::browser::tools::BOT_ONLY.contains(tool)) {
        assert!(listed.contains(tool), "{tool} not listed on the shared connection");
    }
    // (What the bot's or the plain tools are for is each conversation's, not the connection's.)
    let started = send("initialize", json!({})).await;
    let words = started["result"]["instructions"].as_str().unwrap();
    assert!(words.contains("show_file") && !words.contains("schedule_wake_up") && !words.contains("suggest a bot"), "{words}");
    let named: Vec<String> = kuvo_services::browser::tools::BOT_ONLY.iter().map(|tool| format!("kuvo_{tool}")).collect();
    let plain = relay.engine_offer("ses_plain").await.unwrap();
    assert_eq!(plain.withheld, named);
    assert!(plain.routes.contains("suggest a bot") && !plain.routes.contains("schedule_wake_up"), "{}", plain.routes);
    let bot = relay.engine_offer("ses_bot").await.unwrap();
    assert!(bot.withheld.is_empty());
    assert!(bot.routes.contains("schedule_wake_up"), "{}", bot.routes);

    let refused = "schedule_wake_up is a bot's tool, and this conversation isn't a bot's.";
    let call = async |session: Option<&str>| {
        let mut params = json!({"name": "schedule_wake_up", "arguments": {}});
        if let Some(session) = session {
            params["_meta"] = json!({"ai.opencode/sessionID": session});
        }
        let answer = send("tools/call", params).await;
        answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned()
    };
    assert_eq!(call(Some("ses_plain")).await, refused);
    assert_eq!(call(None).await, refused, "a call naming no session");
    assert_ne!(call(Some("ses_bot")).await, refused);
}

#[tokio::test]
async fn a_plain_session_calling_a_bot_only_tool_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    let said = async |session: Option<&str>| {
        let call = json!({"id":1,"method":"tools/call","params":{"name":"set_job","arguments":{}}});
        let answer = server.request(session, session.is_some(), call, CancellationToken::new(), None).await;
        answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned()
    };
    let refused = "set_job is a bot's tool, and this conversation isn't a bot's.";
    assert_eq!(said(Some("ses_plain")).await, refused);
    assert_eq!(said(None).await, refused);
    assert_ne!(said(Some("ses_bot")).await, refused);
}

// A bot whose memory still names a tool Kuvo had learns what to do instead, however it asks.
#[tokio::test]
async fn a_tool_that_went_says_what_to_do_instead() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    for (name, arguments) in [
        ("notify_user", json!({"text":"The build broke."})),
        ("call_tool", json!({"name":"notify_user","arguments":{"text":"The build broke."}})),
        ("find_tools", json!({"query":"notify_user"})),
    ] {
        let call = json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let answer = server.request(Some("ses_bot"), true, call, CancellationToken::new(), None).await;
        let said = answer["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(said.contains("write it as your message"), "{name}: {said}");
        assert_eq!(answer["result"]["isError"], true, "{name}");
    }
}
