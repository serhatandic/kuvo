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
    assert!(instructions.to_lowercase().contains("ask a plain choice with your question tool"));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "show_file"));
    assert!(!tools.iter().any(|tool| tool["name"] == "show_widget"));
    for text in [instructions.to_owned(), listed["result"].to_string()] {
        let text = text.to_lowercase();
        assert!(!text.contains("widget"), "{text}");
        assert!(!text.contains("mermaid"), "{text}");
    }
}
