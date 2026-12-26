//! The stdio forwarder against a stand-in relay: an in-test HTTP listener.

use kuvo_agents::tool_forwarder::{Relay, forward};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream},
    net::TcpListener,
};

#[derive(Clone, Debug)]
struct Seen {
    headers: HashMap<String, String>,
    body: Value,
}

type Answer = (u16, Vec<(&'static str, String)>, String);

/// Serve `answer` for each request on `listener`, noting what came.
fn serve(
    listener: TcpListener,
    seen: Arc<Mutex<Vec<Seen>>>,
    answer: impl Fn(usize, &Seen) -> Option<Answer> + Send + Sync + 'static,
) {
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (seen, answer) = (seen.clone(), answer.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut headers = HashMap::new();
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                loop {
                    line.clear();
                    stream.read_line(&mut line).await.unwrap();
                    let Some((name, value)) = line.trim_end().split_once(": ") else { break };
                    headers.insert(name.to_ascii_lowercase(), value.to_owned());
                }
                let length = headers.get("content-length").map_or(0, |length| length.parse().unwrap());
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                let request = Seen { headers, body: serde_json::from_slice(&body).unwrap_or_default() };
                let count = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(request.clone());
                    seen.len()
                };
                // None: never answer (a tool that takes its time).
                let Some((status, extra, body)) = answer(count, &request) else {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    return;
                };
                let mut reply = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
                if extra.iter().all(|(name, _)| *name != "content-type") {
                    reply.push_str("content-type: application/json\r\n");
                }
                for (name, value) in extra {
                    reply.push_str(&format!("{name}: {value}\r\n"));
                }
                reply.push_str("\r\n");
                reply.push_str(&body);
                let _ = stream.get_mut().write_all(reply.as_bytes()).await;
            });
        }
    });
}

struct Agent {
    input: DuplexStream,
    output: tokio::io::Lines<BufReader<DuplexStream>>,
}

impl Agent {
    async fn send(&mut self, message: Value) {
        self.input.write_all(format!("{message}\n").as_bytes()).await.unwrap();
    }

    async fn answer(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.output.next_line())
            .await
            .expect("no answer came")
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

fn start(port: u16) -> Agent {
    start_with(Relay::address(&format!("http://127.0.0.1:{port}/mcp"), "Bearer fixture".into(), Duration::from_secs(5)).unwrap())
}

fn start_with(relay: Relay) -> Agent {
    let (input, agent_input) = tokio::io::duplex(1 << 16);
    let (agent_output, output) = tokio::io::duplex(1 << 16);
    tokio::spawn(forward(relay, BufReader::new(agent_input), agent_output));
    Agent { input, output: BufReader::new(output).lines() }
}

fn ok(body: Value) -> Option<Answer> {
    Some((200, Vec::new(), body.to_string()))
}

#[tokio::test]
async fn a_call_waits_for_the_relay_and_is_sent_again_as_the_same_operation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut agent = start(port);
    agent
        .send(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"send_message"}}))
        .await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    serve(TcpListener::bind(("127.0.0.1", port)).await.unwrap(), seen.clone(), |count, request| {
        assert_eq!(request.headers["authorization"], "Bearer fixture");
        assert_eq!(request.headers["x-kuvo-tool-forwarder"], "1");
        if count == 1 {
            ok(json!({"jsonrpc":"2.0","id":1,"error":{"data":{"kuvoRelayRestart":true}}}))
        } else {
            ok(json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Sent."}]}}))
        }
    });
    assert_eq!(agent.answer().await["result"]["content"][0]["text"], "Sent.");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let first = seen[0].body["params"]["_meta"]["kuvo.operation"].as_str().unwrap();
    assert_eq!(first.len(), 36);
    let now = kuvo_store::now_ms();
    assert!(kuvo_store::age::made(first, now).is_some_and(|made| (now - 60_000..=now).contains(&made)), "{first}");
    assert_eq!(seen[1].body["params"]["_meta"]["kuvo.operation"], first);
    assert_eq!(seen[0].body["params"]["name"], "send_message");
}

#[tokio::test]
async fn a_browser_call_is_never_sent_twice_and_refusals_are_told() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    serve(listener, seen.clone(), |_, request| match request.body["id"].as_i64() {
        Some(1) => Some((502, Vec::new(), String::new())),
        Some(2) => Some((500, Vec::new(), "{}".into())),
        _ => ok(json!({"jsonrpc":"2.0","id":request.body["id"],"error":{"data":{"kuvoRelayRestart":true}}})),
    });
    let mut agent = start(port);
    agent.send(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"browser_click"}})).await;
    assert_eq!(
        agent.answer().await,
        json!({"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"Kuvo's tools didn't answer."}})
    );
    agent.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await;
    assert_eq!(
        agent.answer().await,
        json!({"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Kuvo's tools said HTTP 500."}})
    );
    // A browser call the relay says to send again is answered as it is.
    agent.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_type"}})).await;
    assert_eq!(agent.answer().await["error"]["data"]["kuvoRelayRestart"], true);
    // (And so is one run through call_tool: it's a browser call too.)
    agent.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"call_tool","arguments":{"name":"browser_click","arguments":{}}}})).await;
    assert_eq!(agent.answer().await["error"]["data"]["kuvoRelayRestart"], true);
    agent.input.write_all(b"not json\n").await.unwrap();
    assert_eq!(
        agent.answer().await,
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn the_mcp_session_carries_on_and_a_cancelled_call_goes_unanswered() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    serve(listener, seen.clone(), |_, request| match request.body["method"].as_str() {
        Some("initialize") => Some((
            200,
            vec![("mcp-session-id", "mcp-1".into())],
            json!({"jsonrpc":"2.0","id":1,"result":{}}).to_string(),
        )),
        Some("tools/call") => None,
        Some("tools/list") => ok(json!({"jsonrpc":"2.0","id":4,"result":{"tools":[]}})),
        _ => Some((202, Vec::new(), String::new())),
    });
    let mut agent = start(port);
    agent.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).await;
    assert_eq!(agent.answer().await["id"], 1);
    agent.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
    agent.send(json!({"jsonrpc":"2.0","id":"slow","method":"tools/call","params":{"name":"wait"}})).await;
    // Cancelled once the server has it.
    let sent = std::time::Instant::now();
    while !seen.lock().unwrap().iter().any(|seen| seen.body["method"] == "tools/call") {
        assert!(sent.elapsed() < Duration::from_secs(10), "the call never reached the server");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    agent
        .send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"slow"}}))
        .await;
    agent.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/list"})).await;
    // The next answer is the list's, not the cancelled call's.
    let next = agent.answer().await;
    assert_eq!(next["id"], 4);
    let seen = seen.lock().unwrap();
    let methods = seen
        .iter()
        .map(|seen| seen.body["method"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(methods.contains(&"notifications/cancelled".to_owned()));
    assert!(seen[1..].iter().all(|seen| seen.headers["mcp-session-id"] == "mcp-1"));
    assert!(!seen[0].headers.contains_key("mcp-session-id"));
}

// A provider may already have carried out a remote write when its connection
// breaks. Never resend a marketplace call to try to recover the answer.
#[tokio::test]
async fn a_remote_integration_call_is_never_sent_twice() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    serve(listener, seen.clone(), |_, _| Some((502, Vec::new(), String::new())));
    let mut agent = start(port);
    for (id, name) in [(1, "integration_call"), (2, "integration_example_write")] {
        agent.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name}})).await;
        assert_eq!(
            agent.answer().await,
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"Kuvo's tools didn't answer."}})
        );
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].body["params"]["name"], "integration_call");
    assert_eq!(seen[1].body["params"]["name"], "integration_example_write");
}

// One of the computer's servers says more than answers: its own requests, progress and what
// happens by itself all reach the agent, and the agent's answers reach it. An answer cut off goes
// on where it was, and a call that may have been heard isn't made twice.
#[tokio::test]
async fn a_servers_whole_conversation_goes_both_ways_and_a_call_is_made_once() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = Relay::address(&format!("http://{}/mcp", listener.local_addr().unwrap()), "Bearer fixture".into(), Duration::from_secs(5)).unwrap().for_server("notes".into());
    let seen = Arc::new(Mutex::new(Vec::<(String, String, Value)>::new()));
    let noted = seen.clone();
    let event = |id: u32, message: Value| format!("id: {id}\ndata: {message}\n\n");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let noted = noted.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap() <= 2 { break; }
                    let line = line.to_ascii_lowercase();
                    if let Some(said) = line.strip_prefix("content-length: ") { length = said.trim().parse().unwrap(); }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let resumed = head.contains("last-event-id: 2");
                let what = body["params"]["name"].as_str().or(body["method"].as_str()).unwrap_or(if resumed { "resumed" } else if head.contains("last-event-id") { "listen again" } else if head.starts_with("get") { "listen" } else { "answer" }).to_owned();
                noted.lock().unwrap().push((what.clone(), head, body.clone()));
                let (kind, said) = match what.as_str() {
                    "initialize" => ("application/json", json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}).to_string()),
                    "listen" => ("text/event-stream", event(1, json!({"jsonrpc":"2.0","method":"notifications/resources/updated"}))),
                    "asks" => ("text/event-stream", event(1, json!({"jsonrpc":"2.0","id":2,"method":"elicitation/create"})) + &event(2, json!({"jsonrpc":"2.0","method":"notifications/progress"})) + "data: {\"half"),
                    "resumed" => ("text/event-stream", event(3, json!({"jsonrpc":"2.0","id":2,"result":{"content":[]}}))),
                    // (Heard, and the connection is gone.)
                    "breaks" => return,
                    _ => ("text/plain", String::new()),
                };
                let status = if kind == "text/plain" { 202 } else { 200 };
                let head = format!("HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\nmcp-session-id: s-1\r\nconnection: close\r\n\r\n");
                let _ = stream.get_mut().write_all((head + &said).as_bytes()).await;
            });
        }
    });
    let mut agent = start_with(relay);
    let tool = |id: u32, name: &str| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name}});
    agent.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).await;
    assert_eq!(agent.answer().await["id"], 1);
    agent.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
    assert_eq!(agent.answer().await["method"], "notifications/resources/updated");
    agent.send(tool(2, "asks")).await;
    assert_eq!(agent.answer().await["method"], "elicitation/create");
    assert_eq!(agent.answer().await["method"], "notifications/progress");
    agent.send(json!({"jsonrpc":"2.0","id":2,"result":{"action":"accept"}})).await;
    assert_eq!(agent.answer().await, json!({"jsonrpc":"2.0","id":2,"result":{"content":[]}}));
    agent.send(tool(3, "breaks")).await;
    let broken = agent.answer().await;
    assert_eq!(broken["id"], 3);
    assert!(broken["error"]["message"].as_str().unwrap().contains("It may have been done"), "{broken}");
    let seen = seen.lock().unwrap().clone();
    let times = |what: &str| seen.iter().filter(|each| each.0 == what).count();
    assert_eq!((times("asks"), times("resumed"), times("breaks"), times("answer")), (1, 1, 1, 1));
    assert!(seen.iter().all(|(_, head, _)| head.contains(" /mcp/notes http/1.1") && head.contains("authorization: bearer fixture")), "{seen:?}");
    assert!(seen[1..].iter().all(|(_, head, _)| head.contains("mcp-session-id: s-1") && head.contains("mcp-protocol-version: 2025-06-18")), "{seen:?}");
}

// A session that's over is answered with 404, which can say why as an answer to the request itself:
// the server is connected to again, and the call that wasn't done is made in the new session, once.
#[tokio::test]
async fn a_session_that_is_over_is_started_again_whatever_its_404_says() {
    let answer = |id: &Value, said: &str| json!({"jsonrpc":"2.0","id":id,said:{"code":-32001,"message":"Session not found"}}).to_string();
    let event = move |id: &Value| format!("id: 1\ndata: {}\n\n", answer(id, "error"));
    let streamed = |body: String| (404, vec![("content-type", "text/event-stream".to_owned())], body);
    type Over = Box<dyn Fn(&Value) -> Answer + Send + Sync>;
    let ways: [(&str, Over); 5] = [
        ("words", Box::new(|_| (404, vec![], "Session not found".into()))),
        ("no id", Box::new(move |_| (404, vec![], answer(&Value::Null, "error")))),
        ("an answer", Box::new(move |id| (404, vec![], answer(id, "error")))),
        ("a stream", Box::new(move |id| streamed(event(id)))),
        ("a stream cut off", Box::new(move |_| streamed("id: 1\ndata: {}\n\ndata: {\"half".into()))),
    ];
    for (way, over) in ways {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = Relay::address(&format!("http://{}/mcp", listener.local_addr().unwrap()), "Bearer fixture".into(), Duration::from_secs(5)).unwrap().for_server("notes".into());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let started = std::sync::atomic::AtomicUsize::new(0);
        serve(listener, seen.clone(), move |_, asked| {
            let id = &asked.body["id"];
            match (asked.body["method"].as_str(), asked.headers.get("mcp-session-id").map(String::as_str)) {
                (Some("initialize"), _) => {
                    let nth = started.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    let body = json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18","capabilities":{}}});
                    Some((200, vec![("mcp-session-id", format!("s-{nth}"))], body.to_string()))
                }
                (None, _) => Some((405, vec![], String::new())),
                (Some("notifications/initialized"), _) => Some((202, vec![], String::new())),
                (_, Some("s-1")) => Some(over(id)),
                // (What this server hasn't got is a 404 in every session.)
                _ if asked.body["params"]["name"] == "absent" => Some((404, vec![], answer(id, "error"))),
                _ if asked.body["params"]["name"] == "done" => Some((404, vec![], answer(id, "result"))),
                _ => ok(json!({"jsonrpc":"2.0","id":id,"result":{"content":[]}})),
            }
        });
        let mut agent = start_with(relay);
        let call = |id: u32, name: &str| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name}});
        agent.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).await;
        assert_eq!(agent.answer().await["id"], 1, "{way}");
        agent.send(call(2, "write")).await;
        assert_eq!(agent.answer().await, json!({"jsonrpc":"2.0","id":2,"result":{"content":[]}}), "{way}");
        agent.send(call(3, "absent")).await;
        assert_eq!(agent.answer().await["error"]["code"], -32001, "{way}");
        agent.send(call(4, "done")).await;
        assert!(agent.answer().await["result"].is_object(), "{way}");
        let calls = |name: &str| seen.lock().unwrap().iter().filter(|each| each.body["params"]["name"] == name)
            .map(|each| each.headers["mcp-session-id"].clone()).collect::<Vec<_>>();
        assert_eq!(calls("write"), ["s-1", "s-2"], "{way}");
        assert_eq!(calls("absent"), ["s-2", "s-3"], "{way}: asked once more, then it's the answer");
        assert_eq!(calls("done"), ["s-3"], "{way}: what was done isn't done again");
    }
}
