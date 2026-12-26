//! A stand-in agent calls the same authenticated MCP relay as real agents.
//! Other routes are a test setup's computer and sign-in readings.
#[path = "../../kuvo_agents/tests/reach/mod.rs"]
mod reach;

use kuvo_agents::tool_relay::{ToolPlaces, ToolRelay};
use kuvo_protocol::routes::{get_kuvo_accounts_catalog, get_kuvo_computers, get_kuvo_integrations};
use kuvo_server::{Access, LineTiming, Registry, Reply, RouteReply};
use kuvo_services::browser::tools::ToolServer;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Destination {
    id: Option<String>,
    question: String,
    #[serde(default)]
    also_ask: Vec<String>,
    path: Vec<String>,
    platforms: Vec<String>,
}

#[tokio::test]
async fn help_an_agent_asks_offline_about_this_release_and_setup() {
    let scratch = tempfile::tempdir().unwrap();
    std::fs::create_dir(scratch.path().join("run")).unwrap();
    std::fs::write(
        scratch.path().join("run/app.json"),
        r#"{"desktopVersion":"0.8.0-beta.1","host":{"password":"private-host-password"}}"#,
    )
    .unwrap();
    let server = Arc::new(ToolServer::new(scratch.path().to_owned(), false).unwrap());
    let mut routes = Registry::new();
    routes.register::<get_kuvo_computers::Spec, _, _>(Access::Any, |_| async {
        Ok(RouteReply::forwarded(Reply::json(http::StatusCode::OK, json!({
            "mainComputer":"private-key", "computers":[
                {"key":"private-key","name":"Mini","systemType":"mac","reach":"connected","here":true,"kuvo":"0.8.0","address":"private-address"},
                {"key":"private-key2","name":"PC","systemType":"windows","reach":"away","ssh":["private-ssh"]}
            ]
        }))))
    });
    routes.register::<get_kuvo_accounts_catalog::Spec, _, _>(Access::Any, |call| async move {
        assert!(call.request.path.contains("passive=1"));
        Ok(RouteReply::forwarded(Reply::json(http::StatusCode::OK, json!({
            "agents":[{"name":"Claude Code","state":"signedIn","metadata":{"accountLabel":"private-email"},"connections":[{"line":"private-email"}]}],
            "engine":[{"name":"OpenAI","state":"signedOut"}]
        }))))
    });
    routes.register::<get_kuvo_integrations::Spec, _, _>(Access::Any, |_| async {
        Ok(RouteReply::forwarded(Reply::json(http::StatusCode::OK, json!({
            "integrations":[{"title":"Notion","added":true,"health":"connected","token":"private-token"},{"title":"Slack","added":false},{"title":"Web Mail","added":false,"siteSignedIn":true}]
        }))))
    });
    let dispatcher = routes.build(LineTiming::default());
    server.attach(&dispatcher);
    let relay = reach::bench(|record| ToolRelay::new(record, Arc::new(ToolPlaces::default())));
    relay.set_native(server);
    let holder = relay.allocate_holder();
    let tools = reach::tools(&relay, "ses_help", holder).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = |method: &'static str, params: Value| {
        let client = client.clone();
        let url = tools.url.clone();
        let authorization = tools.authorization.clone();
        async move {
            let response = client
                .post(url)
                .header("Authorization", authorization)
                .header("Accept", "application/json, text/event-stream")
                .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
                .send()
                .await
                .unwrap();
            assert!(response.status().is_success());
            let value: Value = response.json().await.unwrap();
            assert!(value["error"].is_null(), "{value}");
            let mut result = value["result"].clone();
            // (A long answer is shortened, with the whole of it in a file.)
            let said = result["content"][0]["text"].as_str().unwrap_or_default();
            if let Some((_, file)) = said.split_once("Full result on this computer (temporary file):\n") {
                result["content"][0]["text"] = std::fs::read_to_string(file.trim()).unwrap().into();
            }
            result
        }
    };
    let opened = call("initialize", json!({"protocolVersion":"2025-06-18"})).await;
    let instructions = opened["instructions"].as_str().unwrap();
    // It names the tool for a question about Kuvo, and says to use it before answering.
    let line = instructions.lines().find(|line| line.contains("kuvo_help")).expect(instructions);
    assert!(line.contains("use Kuvo") && line.contains("before you answer"), "{line}");
    assert!(!instructions.contains("webfetch"));
    // Not listed (agents call it rarely): found by its name, with what it takes.
    let found = call("tools/call", json!({"name":"find_tools","arguments":{"query":"kuvo_help"}})).await;
    let found = found["content"][0]["text"].as_str().unwrap();
    let described: Value = serde_json::from_str(found.lines().next().unwrap()).unwrap();
    assert_eq!(described[0]["name"], "kuvo_help", "{found}");
    // The build checks each fixture against the app map. Check which destination ranks first
    // through the tool, without keeping another copy of its navigation labels here.
    let questions: Vec<Destination> =
        serde_json::from_str(include_str!("../../../help/questions.json")).unwrap();
    let destination = |id: &str| {
        let mut matches = questions.iter().filter(|q| q.id.as_deref() == Some(id));
        let path = &matches.next().unwrap_or_else(|| panic!("missing {id}")).path;
        assert!(matches.next().is_none(), "duplicate {id}");
        json!(path)
    };
    let ask = |params: Value| call("tools/call", json!({"name":"kuvo_help","arguments":params}));
    let answer = ask(json!({"question":"How do I add a new machine?", "platform":"mac","version":"unavailable-version"})).await;
    assert_eq!(answer["isError"], false);
    let text = answer["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("private-"), "{text}");
    let reply: Value = serde_json::from_str(text).unwrap();
    assert_eq!(reply["versionMatches"], false);
    assert_eq!(reply["localDesktopVersion"], "0.8.0-beta.1");
    assert_eq!(reply["localDesktopVersionMatches"], false);
    assert_eq!(reply["setup"]["computers"][0]["name"], "Mini");
    assert_eq!(
        reply["paths"][0]["steps"],
        destination("add-computer")
    );
    assert!(
        reply["setup"]["accountsOnAgentComputer"].is_null(),
        "unrelated question must not read accounts"
    );
    // Any of the person's computers, a Windows PC too: the button, and what to do on either computer.
    for (question, platform) in [("How do I add my PC?", None), ("How do I add my PC?", Some("mac")), ("How do I add my Windows laptop to Kuvo?", Some("windows"))] {
        let answer = ask(json!({"question":question, "platform":platform})).await;
        let text = answer["content"][0]["text"].as_str().unwrap();
        for step in ["Add a Computer…", "Join Your Computers", "Allow"] {
            assert!(text.contains(step), "{question} doesn't say {step}: {text}");
        }
    }
    // What an agent can answer about the person's own Kuvo.
    for (question, says) in [("Can you send a bug report with the logs?", "Send Report"), ("Why did my session stop?", "what stopped it"), ("How much usage did I have this week?", "not a bill")] {
        let answer = ask(json!({ "question": question })).await;
        let text = answer["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(says), "{question} doesn't say {says}: {text}");
    }
    let answer =
        ask(json!({"question":"Where do I sign in to my Claude account and connect Notion?"}))
            .await;
    let text = answer["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("private-"), "{text}");
    let signs: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        signs["setup"]["accountsOnAgentComputer"][0]["state"],
        "signedIn"
    );
    assert_eq!(signs["setup"]["localIntegrations"][0]["name"], "Notion");
    assert_eq!(signs["setup"]["localIntegrations"][1]["name"], "Web Mail");
    assert_eq!(signs["setup"]["localIntegrations"][1]["siteSignedIn"], true);
    assert!(
        reply["guide"]
            .as_array()
            .unwrap()
            .iter()
            .any(|section| section["page"] == "computers")
    );
    // Asked how to add an MCP server with a key, it names Add › Integration…, and nothing only an
    // older computer showed (Settings' MCP Servers, Your Servers, Add Server).
    let answer = ask(json!({"question":"How do I add an MCP server with an API key?","platform":"mac"})).await;
    let text = answer["content"][0]["text"].as_str().unwrap();
    let mcp: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        mcp["paths"][0]["steps"],
        destination("add-integration"),
        "{text}"
    );
    for gone in ["MCP Servers", "Your Servers", "Add Server"] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
    assert_eq!(ask(json!({"question":""})).await["isError"], true);
    assert_eq!(
        ask(json!({"question":"How?", "platform":"invalid"})).await["isError"],
        true
    );

    // The platform-specific menu is a better answer to a navigation question
    // than a tooltip or an unrelated control that happens to contain "see".
    for question in [
        "Where do I see my accounts on Windows?",
        "How can I view my accounts on Windows?",
    ] {
        let answer = ask(json!({"question":question,"platform":"windows"})).await;
        assert_eq!(answer["isError"], false, "{answer}");
        let reply: Value = serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            reply["paths"][0]["steps"],
            destination("windows-accounts"),
            "{question}: {}", reply["paths"]
        );
    }

    // Questions the guide itself answers don't name a control that only shares
    // a generic action word.
    for (question, page, section) in [
        ("How do I install Kuvo?", "get-started", "install"),
        ("How do I start a new session on a bot's page?", "bots", "sessions"),
    ] {
        for platform in ["mac", "linux", "windows"] {
            let answer = ask(json!({"question":question,"platform":platform})).await;
            assert_eq!(answer["isError"], false, "{answer}");
            let reply: Value =
                serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(reply["guide"][0]["page"], page, "{platform}: {reply}");
            assert!(
                reply["guide"][0]["section"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains(section),
                "{platform}: {reply}"
            );
            assert_eq!(reply["paths"], json!([]), "{platform}: {reply}");
        }
    }

    assert!(questions.len() >= 48);
    let mut failures = Vec::new();
    for (question, fixture) in questions.iter().flat_map(|fixture| {
        std::iter::once(&fixture.question)
            .chain(&fixture.also_ask)
            .map(move |question| (question, fixture))
    }) {
        for platform in &fixture.platforms {
            let answer = ask(json!({"question":question,"platform":platform})).await;
            assert_eq!(answer["isError"], false, "{answer}");
            let reply: Value =
                serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
            let paths = reply["paths"].as_array().unwrap();
            if !paths
                .iter()
                .take(6)
                .any(|path| path["steps"] == json!(fixture.path))
            {
                failures.push(format!(
                    "{} ({platform}) expected {:?}: {}",
                    question, fixture.path, reply["paths"]
                ));
            }
            assert!(
                paths
                    .iter()
                    .all(|path| path["platforms"].as_array().unwrap().contains(&json!(platform)))
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    relay.shutdown().await;
}
