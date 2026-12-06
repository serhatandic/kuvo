//! Agents see the real MCP server's instructions and tool list, without a browser.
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
    assert!(instructions.contains("A plain choice for the user: your question tool."));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "show_file"));
    assert!(!tools.iter().any(|tool| tool["name"] == "show_widget"));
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
    for tool in kuvo_services::browser::tools::BOT_ONLY {
        assert!(!plain.iter().any(|name| name == tool), "{tool} offered to a plain session");
    }
    // (A plain session still starts sessions, follows and answers them.)
    for tool in ["start_session", "list_sessions", "answer_ask", "list_models", "list_projects", "list_wake_ups", "cancel_wake_up", "send_message", "show_file", "kuvo_help"] {
        assert!(plain.iter().any(|name| name == tool), "{tool} not offered to a plain session");
    }
    assert!(plain_words.contains("suggest a bot") && !plain_words.contains("schedule_wake_up"), "{plain_words}");
    let (bot, bot_words, _) = offered(Some("ses_bot")).await;
    for tool in kuvo_services::browser::tools::BOT_ONLY {
        assert!(bot.iter().any(|name| name == tool), "{tool} not offered to a bot");
    }
    assert!(bot_words.contains("schedule_wake_up"), "{bot_words}");
    // (Claude Code cuts a server's instructions past 2,048 characters.)
    assert!(bot_words.chars().count() < 2048 && plain_words.chars().count() < 2048);
    // A connection shared by several conversations (OpenCode's) lists them all, without what
    // a bot's or a plain session's are for.
    let (shared, shared_words, _) = offered(None).await;
    assert_eq!(shared, bot);
    assert!(!shared_words.contains("schedule_wake_up") && !shared_words.contains("suggest a bot"), "{shared_words}");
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
    let relay = kuvo_agents::tool_relay::ToolRelay::new(None, std::sync::Arc::new(NoProgram)).unwrap();
    relay.set_native(server);
    let tools = relay.engine_tools().await.unwrap().unwrap();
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
    for tool in kuvo_services::browser::tools::BOT_ONLY {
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
        let call = json!({"id":1,"method":"tools/call","params":{"name":"notify_user","arguments":{}}});
        let answer = server.request(session, session.is_some(), call, CancellationToken::new(), None).await;
        answer["result"]["content"][0]["text"].as_str().unwrap_or_default().to_owned()
    };
    let refused = "notify_user is a bot's tool, and this conversation isn't a bot's.";
    assert_eq!(said(Some("ses_plain")).await, refused);
    assert_eq!(said(None).await, refused);
    assert_ne!(said(Some("ses_bot")).await, refused);
}

/// Kuvo's own to-do tool (#5627), for a bot or an agent without one: offered to every
/// conversation, and a call with a list is taken (the box reads the list from the call, as it
/// reads every agent's to-do tool's); one with a status it doesn't know is refused before anything.
#[tokio::test]
async fn every_conversation_is_offered_kuvos_own_to_do_tool() {
    let home = tempfile::tempdir().unwrap();
    let server = ToolServer::new(home.path().to_owned(), false).unwrap();
    server.set_bots(std::sync::Arc::new(Bots(&["ses_bot"])));
    for session in ["ses_plain", "ses_bot"] {
        let listed = server.request(Some(session), true, json!({"id":2,"method":"tools/list"}), CancellationToken::new(), None).await;
        let tool = listed["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "update_todos").cloned();
        let tool = tool.unwrap_or_else(|| panic!("update_todos not offered to {session}"));
        assert_eq!(tool["inputSchema"]["properties"]["todos"]["items"]["properties"]["status"]["enum"], json!(["pending", "in_progress", "completed", "blocked"]));
    }
    let call = |status: &str| json!({"id":3,"method":"tools/call","params":{"name":"update_todos","arguments":{"todos":[
        {"title":"Collect the issues","status":"completed"},{"title":"Draft the summary","active":"Drafting the summary","status":status}]}}});
    let taken = server.request(Some("ses_plain"), true, call("in_progress"), CancellationToken::new(), None).await;
    assert_eq!(taken["result"]["isError"], false, "{taken}");
    assert_eq!(taken["result"]["content"][0]["text"], "Updated the to-do list the user sees.");
    let refused = server.request(Some("ses_plain"), true, call("someday"), CancellationToken::new(), None).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
}
