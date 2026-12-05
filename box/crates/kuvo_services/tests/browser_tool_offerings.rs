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
    // A server shared by several conversations (the engine's) offers them all.
    assert_eq!(offered(None).await.0, bot);
}
