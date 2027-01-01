//! The tools relay with stand-in tools: a program (this test binary, as a
//! probe) and an app server.

use futures_util::{FutureExt, future::BoxFuture};
use kuvo_agents::{
    tool_relay::{
        ComputerServer, ComputerServers, NativeTools, RelayTiming,
        ServerHost, ServerKind, ToolRelay, ToolSource, Tools,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    io::{BufRead, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

mod reach;
use reach::{Server as RelayedServer, Tools as RelayedTools, bench, run_folder};

/// The stand-in program: `said` answers each call with the conversation it
/// was for; `holds` holds each call until it's cancelled.
#[test]
#[ignore = "a program the relay starts"]
fn relay_program_probe() {
    let mode = std::env::var("RELAY_PROBE").unwrap_or_default();
    let holding = std::env::var_os("RELAY_HOLDING").map(PathBuf::from);
    let mut held = std::collections::HashSet::new();
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let answer = |text: Value| json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":text}]}});
        let said = match (mode.as_str(), message["method"].as_str()) {
            ("said", _) if !message["id"].is_null() => {
                let session = message["params"]["_meta"]["ai.opencode/sessionID"].clone();
                let session = if session.is_null() { json!(std::env::var("KUVO_SESSION").unwrap_or_default()) } else { session };
                Some(answer(session))
            }
            ("holds", Some("initialize")) => Some(json!({"jsonrpc":"2.0","id":message["id"],"result":{}})),
            ("events", Some("initialize")) => Some(json!({"jsonrpc":"2.0","id":message["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":true}}}})),
            ("server", Some("initialize")) => Some(json!({"jsonrpc":"2.0","id":message["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}})),
            ("server", Some("tools/call")) => Some(answer(json!(format!(
                "{} {} {}",
                std::env::var("OPENCODE_SESSION_ID").unwrap_or_default(),
                std::env::var("SERVER_KEY").unwrap_or_default(),
                std::process::id()
            )))),
            ("refuses", Some("initialize")) => {
                if let Some(starts) = std::env::var_os("RELAY_STARTS") {
                    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(starts).unwrap();
                    writeln!(file, "start").unwrap();
                }
                Some(json!({"jsonrpc":"2.0","id":message["id"],"error":{"code":-32000,"message":"no token"}}))
            }
            ("holds", Some("tools/call")) => {
                held.insert(message["id"].clone());
                if let Some(path) = &holding {
                    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
                    writeln!(file, "{}", message["id"]).unwrap();
                }
                None
            }
            ("holds", Some("notifications/cancelled")) if held.remove(&message["params"]["requestId"]) => Some(
                json!({"jsonrpc":"2.0","id":message["params"]["requestId"],"result":{"content":[{"type":"text","text":"cancelled"}]}}),
            ),
            _ => None,
        };
        if let Some(said) = said {
            // (On a line of its own: the test harness's words come before.)
            writeln!(out, "\n{said}").unwrap();
            out.flush().unwrap();
        }
    }
}

struct Source(Mutex<Option<Tools>>);

impl ToolSource for Source {
    fn tools(&self, session: &str) -> Option<Tools> {
        let mut tools = self.0.lock().unwrap().clone()?;
        tools.env.insert("KUVO_SESSION".into(), session.into());
        Some(tools)
    }
}

fn program(mode: &str, holding: Option<&Path>) -> Arc<Source> {
    let mut env: kuvo_os::platform::Environment = std::env::vars_os().collect();
    env.insert("RELAY_PROBE".into(), mode.into());
    if let Some(holding) = holding {
        env.insert("RELAY_HOLDING".into(), holding.into());
    }
    Arc::new(Source(Mutex::new(Some(Tools {
        key: mode.into(),
        command: std::env::current_exe().unwrap(),
        args: ["--exact", "relay_program_probe", "--ignored", "--nocapture", "--test-threads=1"]
            .map(Into::into)
            .to_vec(),
        env,
        timeout: Duration::from_secs(10),
    }))))
}

async fn call(tools: &RelayedTools, id: u64, claims: Option<&str>) -> (u16, Value) {
    call_with(tools, &tools.authorization, id, claims, &[]).await
}

async fn call_with(
    tools: &RelayedTools,
    authorization: &str,
    id: u64,
    claims: Option<&str>,
    extra: &[(&str, &str)],
) -> (u16, Value) {
    let mut params = json!({"name":"show_in_panel","arguments":{}});
    if let Some(claims) = claims {
        params["_meta"] = json!({"ai.opencode/sessionID": claims});
    }
    let mut request = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(&tools.url)
        .header("Authorization", authorization)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    let answer = request
        .body(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params}).to_string())
        .send()
        .await
        .unwrap();
    let status = answer.status().as_u16();
    (status, answer.json().await.unwrap_or(Value::Null))
}

fn said(answer: &Value) -> &str {
    answer["result"]["content"][0]["text"].as_str().unwrap_or_default()
}

// The actual MCP forwarder and relay stay connected. The upstream tools
// program is a stand-in; an atomic rewrite models a connected integration.
#[tokio::test]
async fn a_running_stdio_agent_hears_that_its_integrations_changed() {
    let scratch = tempfile::tempdir().unwrap();
    let catalog = scratch.path().join("marketplace.json");
    std::fs::write(&catalog, b"{}").unwrap();
    let relay = bench(|record| ToolRelay::new(record, program("events", None)));
    relay.watch_tool_catalog(catalog.clone());
    let tools = reach::tools(&relay, "ses_one", 1).await;
    let (mut send, input) = tokio::io::duplex(1 << 16);
    let (output, recv) = tokio::io::duplex(1 << 16);
    let forwarding = tokio::spawn(kuvo_agents::tool_forwarder::forward(
        kuvo_agents::tool_forwarder::Relay::address(&tools.url, tools.authorization, tools.timeout).unwrap(),
        BufReader::new(input),
        output,
    ));
    let mut replies = BufReader::new(recv).lines();
    async fn next(replies: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), replies.next_line()).await
            .expect("the running agent heard no notification").unwrap().unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    }
    send.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n").await.unwrap();
    assert_eq!(next(&mut replies).await["result"]["capabilities"]["tools"]["listChanged"], true);
    send.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n").await.unwrap();
    let notice = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
    // A connection's first event also closes the initialize/list/event-stream race.
    assert_eq!(next(&mut replies).await, notice);
    let unauthorized = reqwest::Client::builder().no_proxy().build().unwrap()
        .get(&tools.url).header("Accept", "text/event-stream").send().await.unwrap();
    assert_eq!(unauthorized.status().as_u16(), 401);
    kuvo_store::files::write_atomic(&catalog, b"{\"marketplace-example\":{}}").unwrap();
    assert_eq!(next(&mut replies).await, notice);
    kuvo_store::files::write_atomic(&catalog, b"{}").unwrap();
    assert_eq!(next(&mut replies).await, notice);
    drop(send);
    forwarding.await.unwrap().unwrap();
    relay.shutdown().await;
}

/// What a release that told agents a port (up to beta 104) leaves: the port and their keys. A port no
/// other test's outbound socket takes meanwhile.
fn older_record(record: &Path, range_start: u16, sessions: &[&str]) -> u16 {
    let start = std::process::id() % 3_000;
    let port = (0..3_000).map(|offset| range_start + ((start + offset) % 3_000) as u16)
        .find(|port| std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok()).expect("a loopback port");
    let keys: Value = sessions.iter().map(|session| ((*session).to_owned(), json!(format!("key-of-{session}")))).collect::<serde_json::Map<_, _>>().into();
    std::fs::write(record, json!({"port":port,"keys":keys}).to_string()).unwrap();
    port
}

fn by_port(port: u16, session: &str) -> RelayedTools {
    RelayedTools { url: format!("http://127.0.0.1:{port}/mcp"), authorization: format!("Bearer key-of-{session}"), timeout: Duration::from_secs(10) }
}

fn saved(record: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap()
}

/// An agent an earlier release told a port goes on reaching its tools there, through updates and
/// rollbacks. Nobody else does: a key given since isn't taken there. The port closes with the last
/// such agent.
#[tokio::test]
async fn an_agent_told_a_port_keeps_it_until_it_ends_and_nobody_else_is_let_in_there() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let port = older_record(&record, 20_000, &["ses_one", "ses_two"]);
    let (one, two) = (by_port(port, "ses_one"), by_port(port, "ses_two"));
    let start = || ToolRelay::new(record.clone(), program("said", None)).unwrap();
    let mut left = BTreeSet::from(["ses_one".to_owned()]);
    for _ in 0..2 {
        let next = start();
        next.listen(None).await.unwrap();
        assert_eq!(said(&call(&one, 1, None).await.1), "ses_one");
        next.keep_told(&left).unwrap();
        let stamp = kuvo_store::files::file_stamp(&record).unwrap();
        next.keep_told(&left).unwrap();
        assert_eq!(kuvo_store::files::file_stamp(&record).unwrap(), stamp);
        assert_eq!(call(&two, 2, None).await.0, 401, "that agent is gone");
        // The same conversation's next agent has a key of its own.
        let new = reach::tools(&next, "ses_one", 1).await;
        assert_ne!(new.authorization, one.authorization);
        assert_eq!(said(&call(&new, 3, None).await.1), "ses_one");
        assert_eq!(call(&RelayedTools { url: one.url.clone(), ..new.clone() }, 4, None).await.0, 401, "a key given since is no use there");
        assert_eq!(said(&call(&one, 5, None).await.1), "ses_one");
        next.shutdown().await;
    }
    left.clear();
    let last = start();
    last.listen(None).await.unwrap();
    last.keep_told(&left).unwrap();
    assert_eq!((last.told_port(), saved(&record)["port"].clone()), (None, Value::Null));
    let mut open = true;
    for _ in 0..200 {
        open = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok();
        if !open { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!open, "nobody listens there any more");
    last.shutdown().await;
}

/// Who has the port by the time Kuvo is back may have heard a key: they're worth nothing from then
/// on, anywhere.
#[tokio::test]
async fn keys_told_with_a_port_somebody_else_took_are_worth_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let port = older_record(&record, 23_000, &["ses_one"]);
    let stranger = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let next = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    next.set_timing(RelayTiming { port_taken: Duration::from_millis(300), ..RelayTiming::default() });
    next.listen(None).await.unwrap();
    for _ in 0..200 {
        if next.told_port().is_none() { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!((next.told_port(), saved(&record)), (None, json!({"socket":{}})));
    let heard = RelayedTools { url: reach::address(&next).await, ..by_port(port, "ses_one") };
    assert_eq!(call(&heard, 1, None).await.0, 401);
    let new = reach::tools(&next, "ses_one", 1).await;
    assert_eq!(said(&call(&new, 2, None).await.1), "ses_one");
    drop(stranger);
    next.shutdown().await;
}

/// Something has the port for a moment as Kuvo comes back, as a connection to elsewhere can: the
/// agents told of it have their tools once it's free.
#[tokio::test]
async fn a_port_something_had_for_a_moment_is_answered_again() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let port = older_record(&record, 17_000, &["ses_one"]);
    let passing = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let next = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    next.listen(None).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(saved(&record)["keys"], json!({"ses_one":"key-of-ses_one"}));
    drop(passing);
    let one = by_port(port, "ses_one");
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(said(&call(&one, 1, None).await.1), "ses_one");
    next.shutdown().await;
}

/// A port that can't be had for another reason (here, one that isn't this account's to open) says
/// nothing about its keys: they stay, for when it can.
#[cfg(unix)]
#[tokio::test]
async fn a_port_that_cant_be_opened_for_another_reason_keeps_its_keys() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let refused = std::net::TcpListener::bind(("127.0.0.1", 1)).err();
    if refused.is_none_or(|error| error.kind() != std::io::ErrorKind::PermissionDenied) {
        eprintln!("This account may open any port.");
        return;
    }
    std::fs::write(&record, json!({"port":1,"keys":{"ses_one":"key-of-ses_one"}}).to_string()).unwrap();
    let next = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    next.set_timing(RelayTiming { port_taken: Duration::from_millis(100), ..RelayTiming::default() });
    next.listen(None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let kept = saved(&record);
    assert_eq!((&kept["port"], &kept["keys"]), (&json!(1), &json!({"ses_one":"key-of-ses_one"})));
    assert!(next.told_port().is_some());
    next.shutdown().await;
}

/// Agents that started since the update aren't what the port waits for.
#[tokio::test]
async fn the_port_waits_for_agents_from_before_the_update_alone() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let runtime = kuvo_agents::runtime::Runtime::for_home(&kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap());
    older_record(&record, 29_000, &["ses_one", "@engine"]);
    let engine = record.with_file_name("opencode").join("server.json");
    std::fs::create_dir_all(engine.parent().unwrap()).unwrap();
    std::fs::write(&engine, "{}").unwrap();
    let identity = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
    let hold = |started: u64| {
        let holder = record.with_file_name("hold").join("0123456789ab.json");
        std::fs::create_dir_all(holder.parent().unwrap()).unwrap();
        std::fs::write(holder, json!({"proto":"hold/1", "holder":"kuvo-box/1", "id":"0123456789ab", "kind":"jsonrpc", "pid":std::process::id(),
            "program":"fixture", "started":started, "generation":1, "key":"fixture", "process":identity, "meta":{"session":"ses_one"}}).to_string()).unwrap();
    };
    let relay = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    relay.listen(None).await.unwrap();
    // OpenCode's server wrote its record late in the last millisecond that counts.
    let last = std::time::UNIX_EPOCH + Duration::from_millis(relay.told_port().unwrap()) + Duration::from_micros(900);
    std::fs::File::options().append(true).open(&engine).unwrap().set_modified(last).unwrap();
    hold(1);
    runtime.take_up_tools(&relay).await.unwrap();
    assert_eq!(saved(&record)["keys"], json!({"@engine":"key-of-@engine","ses_one":"key-of-ses_one"}));
    // Its conversation goes on with another agent.
    hold(kuvo_store::now_ms_u64() + 60_000);
    runtime.take_up_tools(&relay).await.unwrap();
    assert_eq!(saved(&record)["keys"], json!({"@engine":"key-of-@engine"}));
    // OpenCode's server has started again since.
    let since = std::time::SystemTime::now() + Duration::from_secs(60);
    std::fs::File::options().append(true).open(engine).unwrap().set_modified(since).unwrap();
    runtime.take_up_tools(&relay).await.unwrap();
    assert_eq!(relay.told_port(), None);
    relay.shutdown().await;
}

/// An agent's tools come by a socket of this account's alone, and no port is opened. A call while
/// Kuvo restarts is answered once it's back. At a home whose path is longer than a socket's
/// address, too.
#[tokio::test]
async fn a_call_during_a_restart_waits_for_kuvo_and_no_port_is_opened() {
    use kuvo_agents::{tool_forwarder::{Relay, forward}, tool_relay::AgentTools};
    let scratch = tempfile::tempdir().unwrap();
    for home in [scratch.path().join("short"), scratch.path().join("long".repeat(30))] {
        let record = run_folder(&home);
        let start = || {
            let relay = ToolRelay::new(record.clone(), program("said", None)).unwrap();
            relay.set_forwarder(Some("kuvo-box".into()));
            relay
        };
        let first = start();
        let Some(AgentTools { env, .. }) = first.agent_tools("ses_one", 1, true).await.unwrap() else { panic!("the forwarder") };
        let given = |name: &str| env.get(std::ffi::OsStr::new(name)).map(|value| value.to_str().unwrap().to_owned());
        assert_eq!(given("KUVO_TOOL_RELAY"), None, "no address anyone could take");
        let relay = Relay::socket(Path::new(&given("KUVO_TOOL_SOCKET").unwrap()), given("KUVO_TOOL_RELAY_KEY").unwrap(), Duration::from_secs(5)).unwrap();
        let (mut send, input) = tokio::io::duplex(1 << 16);
        let (output, replies) = tokio::io::duplex(1 << 16);
        let forwarding = tokio::spawn(forward(relay, BufReader::new(input), output));
        let mut replies = BufReader::new(replies).lines();
        let mut ask = async |id: u64| send.write_all(format!("{}\n", json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"show_in_panel","arguments":{}}})).as_bytes()).await.unwrap();
        let mut answer = async || {
            let line = tokio::time::timeout(Duration::from_secs(20), replies.next_line()).await.expect("no answer").unwrap().unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        ask(1).await;
        assert_eq!(said(&answer().await), "ses_one");

        first.shutdown().await;
        drop(first);
        ask(2).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let next = start();
        next.listen(None).await.unwrap();
        assert_eq!((next.told_port(), saved(&record)["port"].clone()), (None, Value::Null));
        let back = answer().await;
        assert_eq!((back["id"].as_u64(), said(&back)), (Some(2), "ses_one"));
        next.shutdown().await;
        forwarding.abort();
    }
}

/// Where the tools' socket can't be made, an agent is told why at once, of Kuvo's tools and of the
/// computer's servers, and has them once it can be.
#[cfg(unix)]
#[tokio::test]
async fn an_agent_is_told_at_once_why_its_tools_cant_be_reached() {
    use kuvo_agents::{tool_forwarder::{KEY, PROBLEM, Relay, SOCKET, forward}, tool_relay::AgentTools};
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let in_the_way = record.with_file_name("tools.sock");
    std::fs::write(&in_the_way, "not a socket").unwrap();
    let relay = ToolRelay::new(record, program("said", None)).unwrap();
    relay.set_forwarder(Some("kuvo-box".into()));
    let Some(AgentTools { env, key: unreached, .. }) = relay.agent_tools("ses_one", 1, true).await.unwrap() else { panic!("the forwarder") };
    let given = |name: &str| env[std::ffi::OsStr::new(name)].to_str().unwrap().to_owned();
    assert!(given(PROBLEM).contains("private socket"), "{}", given(PROBLEM));
    let start = || Relay::socket(Path::new(&given(SOCKET)), given(KEY), Duration::from_secs(5)).unwrap().with_problem(given(PROBLEM));
    let mut agents = Vec::new();
    for (relay, who) in [(start(), "Kuvo's tools"), (start().for_server("notes".into()), "This server")] {
        let (mut send, input) = tokio::io::duplex(1 << 16);
        let (output, replies) = tokio::io::duplex(1 << 16);
        tokio::spawn(forward(relay, BufReader::new(input), output));
        let mut replies = BufReader::new(replies).lines();
        send.write_all(format!("{}\n", initialize()).as_bytes()).await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(5), replies.next_line()).await.expect("told at once").unwrap().unwrap();
        let why = serde_json::from_str::<Value>(&line).unwrap()["error"]["message"].as_str().unwrap().to_owned();
        assert!(why.starts_with(who) && why.contains(&given(PROBLEM)), "{why}");
        agents.push((send, replies));
    }
    std::fs::remove_file(&in_the_way).unwrap();
    for _ in 0..500 {
        if in_the_way.exists() { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (send, replies) = &mut agents[0];
    send.write_all(format!("{}\n", tool_call(1)).as_bytes()).await.unwrap();
    let line = tokio::time::timeout(Duration::from_secs(20), replies.next_line()).await.expect("no answer").unwrap().unwrap();
    assert_eq!(said(&serde_json::from_str(&line).unwrap()), "ses_one");
    let Some(AgentTools { env, key, .. }) = relay.agent_tools("ses_one", 1, true).await.unwrap() else { panic!("the forwarder") };
    assert!(!env.contains_key(std::ffi::OsStr::new(PROBLEM)));
    assert_ne!(key, unreached, "its agent is given them again");
    relay.shutdown().await;
}

/// What a resident reads of a conversation whose agent was at work when it started.
struct AtWork(PathBuf, ComputerServers);

impl ServerHost for AtWork {
    fn servers<'a>(&'a self, session: &'a str, _: &'a Path, _: bool) -> BoxFuture<'a, ComputerServers> {
        async move { if session == "ses_one" { self.1.clone() } else { ComputerServers::default() } }.boxed()
    }

    fn integration_directory<'a>(&'a self, _: &'a str, _: bool) -> BoxFuture<'a, Option<PathBuf>> {
        async { Some(self.0.clone()) }.boxed()
    }
}

/// The computer's own servers come by the same socket. An agent at work through a restart goes on
/// with each: a command's server is started again as the agent had it, a URL's keeps its
/// connection.
#[tokio::test]
async fn an_agents_servers_go_on_after_a_restart() {
    use kuvo_agents::tool_forwarder::{KEY, Relay, SERVER, SOCKET, TIMEOUT, forward};
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let heard = Arc::new(Mutex::new(Vec::new()));
    let heads = heard.clone();
    let port = http_server(move |head, body| {
        heads.lock().unwrap().push((head.to_ascii_lowercase(), body["method"].clone()));
        (200, json!({"jsonrpc":"2.0","id":body["id"],"result":match body["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
            _ => json!({"content":[{"type":"text","text":"noted"}]}),
        }}))
    })
    .await;
    let mut env = kuvo_os::platform::Environment::new();
    env.insert("RELAY_PROBE".into(), "server".into());
    env.insert("SERVER_KEY".into(), "k1".into());
    let found = ComputerServers { servers: vec![command_server("my files", env), remote("notes", port, "t")], key: "my files notes".into() };
    let start = || {
        let relay = ToolRelay::with_host(record.clone(), program("said", None), Arc::new(AtWork(scratch.path().to_owned(), found.clone()))).unwrap();
        relay.set_forwarder(Some("kuvo-box".into()));
        relay
    };
    let first = start();
    let servers = reach::servers(&first, "ses_one", 1, scratch.path(), &found, false).await;
    let mut agents = Vec::new();
    for server in &servers {
        let program = server.program.as_ref().expect("a program for an agent to start");
        assert_eq!((program.command.as_path(), program.args.as_slice()), (Path::new("kuvo-box"), &["mcp".to_owned()][..]));
        assert_eq!(program.env.keys().collect::<Vec<_>>(), [KEY, SERVER, SOCKET, TIMEOUT], "no address, and no key of the server's");
        let relay = Relay::socket(Path::new(&program.env[SOCKET]), program.env[KEY].clone(), server.timeout).unwrap().for_server(program.env[SERVER].clone());
        let (send, input) = tokio::io::duplex(1 << 16);
        let (output, replies) = tokio::io::duplex(1 << 16);
        tokio::spawn(forward(relay, BufReader::new(input), output));
        agents.push((send, BufReader::new(replies).lines()));
    }
    async fn ask(agent: &mut (tokio::io::DuplexStream, tokio::io::Lines<BufReader<tokio::io::DuplexStream>>), message: Value) {
        agent.0.write_all(format!("{message}\n").as_bytes()).await.unwrap();
    }
    async fn answer(agent: &mut (tokio::io::DuplexStream, tokio::io::Lines<BufReader<tokio::io::DuplexStream>>)) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(20), agent.1.next_line()).await.expect("no answer").unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }
    let mut before = Vec::new();
    for agent in &mut agents {
        // (As agents do: it says it started, and calls, without waiting between.)
        ask(agent, initialize()).await;
        assert_eq!(answer(agent).await["result"]["protocolVersion"], "2025-06-18");
        ask(agent, json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
        ask(agent, tool_call(1)).await;
        before.push(said(&answer(agent).await).to_owned());
    }
    assert!(before[0].starts_with("ses_one k1 "), "{before:?}");
    assert_eq!(before[1], "noted");

    first.shutdown().await;
    drop(first);
    for agent in &mut agents {
        ask(agent, tool_call(2)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let next = start();
    next.listen(None).await.unwrap();
    for (agent, before) in agents.iter_mut().zip(&before) {
        let back = answer(agent).await;
        assert_eq!(back["id"], 2, "{back}");
        assert_eq!(said(&back).split(' ').take(2).collect::<Vec<_>>(), before.split(' ').take(2).collect::<Vec<_>>());
    }
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.iter().filter(|(_, method)| method == "initialize").count(), 1, "its connection went on");
    assert_eq!(heard.iter().filter(|(_, method)| method == "tools/call").count(), 2);
    assert!(heard.iter().skip(1).all(|(head, _)| head.contains("mcp-protocol-version: 2025-06-18")), "{heard:?}");
    // The agent closes its end: its command's server stops.
    drop(agents);
    for _ in 0..500 {
        if next.running_command_servers().is_empty() { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(next.running_command_servers().is_empty());
    next.shutdown().await;
}

#[tokio::test]
async fn a_failed_key_removal_is_still_a_change_on_the_next_save() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let first = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    first.hold("ses_gone", 1).await.unwrap();
    first.shutdown().await;
    let next = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    next.listen(None).await.unwrap();
    let saved = scratch.path().join("saved");
    std::fs::rename(&record, &saved).unwrap();
    std::fs::create_dir(&record).unwrap();
    next.keep_keys(&BTreeSet::new()).unwrap_err();
    std::fs::remove_dir(&record).unwrap();
    std::fs::rename(saved, &record).unwrap();
    next.keep_keys(&BTreeSet::new()).unwrap();
    let current: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(current["socket"], json!({}));
    next.shutdown().await;
}

// When a restart cannot read every holder, it cannot conclude that an agent is gone.
#[tokio::test]
async fn a_replacement_keeps_running_agents_keys_when_holder_inventory_is_incomplete() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let first = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    let one = reach::tools(&first, "ses_one", 1).await;
    let background = reach::tools(&first, "ses_background", 2).await;
    let idle = reach::tools(&first, "ses_idle", 3).await;
    let gone = reach::tools(&first, "ses_gone", 4).await;
    let acp = reach::tools(&first, "ses_acp_idle", 5).await;
    first.shutdown().await;
    let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
    let runtime = kuvo_agents::runtime::Runtime::for_home(&home);
    let unreadable = home.run().join("agents/hold/0123456789ab.json");
    std::fs::create_dir_all(unreadable.parent().unwrap()).unwrap();
    std::fs::write(&unreadable, b"unreadable holder record").unwrap();
    let next = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    let inventory = runtime.take_up_tools(&next).await;
    let url = reach::address(&next).await;
    let [one, background, idle, gone, acp] = [one, background, idle, gone, acp].map(|tools| RelayedTools { url: url.clone(), ..tools });
    let (status, answer) = call(&one, 1, None).await;
    assert_eq!(status, 200, "an incomplete inventory must not revoke a running agent’s key");
    assert_eq!(said(&answer), "ses_one");
    assert!(inventory.is_err());
    // A real on-disk holder record, with the live test process standing in for
    // the holder (no agent process or credentials from the real computer).
    let pid = std::process::id();
    let identity = kuvo_os::process::ProcessIdentity::read(pid).unwrap().unwrap();
    let holder = json!({
        "proto":"hold/1", "holder":"kuvo-box/1", "id":"0123456789ab",
        "kind":"jsonrpc", "pid":pid, "program":"fixture", "started":0,
        "generation":1, "key":"fixture", "process":identity,
        "meta": {"turns":{"thread":{"session":"ses_one","from":0,"turn":"active"}},
            "backgroundSessions":{"ses_background":{}}, "session":"ses_idle",
            "sessions":{"native-acp":{"session":"ses_acp_idle"}}}
    });
    std::fs::write(&unreadable, holder.to_string()).unwrap();
    runtime.take_up_tools(&next).await.unwrap();
    for (tools, session) in [(&one, "ses_one"), (&background, "ses_background"), (&idle, "ses_idle"), (&acp, "ses_acp_idle")] {
        let (status, answer) = call(tools, 3, None).await;
        assert_eq!(status, 200);
        assert_eq!(said(&answer), session);
    }
    assert_eq!(call(&gone, 4, None).await.0, 401);
    // Once the inventory is complete and the agent is gone, its key is revoked.
    std::fs::remove_file(unreadable).unwrap();
    let backup = record.with_extension("saved");
    std::fs::rename(&record, &backup).unwrap();
    std::fs::create_dir(&record).unwrap();
    // Revocation is effective in memory, but a failed write must be retried.
    assert!(runtime.take_up_tools(&next).await.is_err());
    assert_eq!(call(&one, 2, None).await.0, 401);
    std::fs::remove_dir(&record).unwrap();
    std::fs::rename(&backup, &record).unwrap();
    runtime.take_up_tools(&next).await.unwrap();
    next.shutdown().await;
    let last = ToolRelay::new(record, program("said", None)).unwrap();
    last.listen(None).await.unwrap();
    let one = RelayedTools { url: reach::address(&last).await, ..one };
    assert_eq!(call(&one, 5, None).await.0, 401);
    last.shutdown().await;
}

// A key must not be handed to an agent before the next resident can read it.
#[tokio::test]
async fn a_relay_does_not_issue_a_key_it_cannot_keep() {
    let scratch = tempfile::tempdir().unwrap();
    let record = run_folder(scratch.path());
    let relay = ToolRelay::new(record.clone(), program("said", None)).unwrap();
    relay.listen(None).await.unwrap();
    std::fs::create_dir(&record).unwrap();
    assert!(relay.relayed_tools("ses_one", 1).await.is_err(),
        "a key that cannot survive a restart must not be issued");
    std::fs::remove_dir(&record).unwrap();
    let mut one = reach::tools(&relay, "ses_one", 1).await;
    relay.shutdown().await;
    let next = ToolRelay::new(record, program("said", None)).unwrap();
    next.listen(None).await.unwrap();
    one.url = reach::address(&next).await;
    next.keep_keys(&BTreeSet::from(["ses_one".to_owned()])).unwrap();
    let (status, answer) = call(&one, 1, None).await;
    assert_eq!(status, 200);
    assert_eq!(said(&answer), "ses_one");
    next.shutdown().await;
}

// "each call reaches the program as its own session's, even one that names
// another, and answers its own request"
#[tokio::test]
async fn each_call_reaches_the_program_as_its_own_conversations_even_one_naming_another() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let one = reach::tools(&relay, "ses_one", 1).await;
    let two = reach::tools(&relay, "ses_two", 1).await;
    let (mine, claimed, theirs) = tokio::join!(
        call(&one, 7, None),
        call(&one, 7, Some("ses_two")),
        call(&two, 7, None)
    );
    assert_eq!(mine.1, json!({"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"ses_one"}]}}));
    assert_eq!(said(&claimed.1), "ses_one");
    assert_eq!(said(&theirs.1), "ses_two");
    relay.shutdown().await;
}

// "two of its connections (Codex has one a thread) using the same request's
// number: a cancel stops only its own connection's call"
#[tokio::test]
async fn a_cancel_stops_only_its_own_connections_call() {
    let scratch = tempfile::tempdir().unwrap();
    let holding = scratch.path().join("holding.txt");
    let relay = bench(|record| ToolRelay::new(record, program("holds", Some(&holding))));
    let tools = reach::tools(&relay, "ses_one", 1).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |body: Value, connection: Option<String>| {
        let mut request = client
            .post(&tools.url)
            .header("Authorization", &tools.authorization)
            .header("Content-Type", "application/json");
        if let Some(connection) = connection {
            request = request.header("mcp-session-id", connection);
        }
        request.body(body.to_string()).send()
    };
    let connect = || async {
        let answer = post(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}), None)
            .await
            .unwrap();
        answer.headers()["mcp-session-id"].to_str().unwrap().to_owned()
    };
    let first = connect().await;
    let second = connect().await;
    assert_ne!(first, second);
    let call = |connection: String| {
        let request = post(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"show_in_panel","arguments":{}}}),
            Some(connection),
        );
        async move { request.await.unwrap().json::<Value>().await.unwrap() }
    };
    let first_call = tokio::spawn(call(first.clone()));
    let second_call = tokio::spawn(call(second.clone()));
    for _ in 0..500 {
        let held = std::fs::read_to_string(&holding).unwrap_or_default();
        if held.lines().count() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}});
    assert_eq!(post(cancel.clone(), Some(first)).await.unwrap().status(), 202);
    assert_eq!(said(&first_call.await.unwrap()), "cancelled");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!second_call.is_finished());
    post(cancel, Some(second)).await.unwrap();
    assert_eq!(said(&second_call.await.unwrap()), "cancelled");
    relay.shutdown().await;
}

// "a key it didn't give, or one whose session is done, reaches nothing"
#[tokio::test]
async fn a_key_it_didnt_give_or_one_whose_conversation_is_done_reaches_nothing() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let one = reach::tools(&relay, "ses_one", 1).await;
    assert_eq!(call_with(&one, "Bearer nope", 1, None, &[]).await.0, 401);
    relay.drop_relayed("ses_one", 1);
    assert_eq!(call(&one, 1, None).await.0, 401);
    assert!(!relay.uses("ses_one"));
    relay.shutdown().await;
}

// "a session's other agent keeps reaching its tools when one is done with
// them (an account switched, say)"
#[tokio::test]
async fn a_conversations_other_agent_keeps_reaching_its_tools_when_one_is_done() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    reach::tools(&relay, "ses_one", 1).await;
    let one = reach::tools(&relay, "ses_one", 2).await;
    relay.drop_relayed("ses_one", 1);
    assert_eq!(call_with(&one, "Bearer nope", 1, None, &[]).await.0, 401);
    assert_eq!(call(&one, 1, None).await.0, 200);
    relay.drop_relayed("ses_one", 2);
    assert_eq!(call(&one, 1, None).await.0, 401);
    relay.shutdown().await;
}

/// A stand-in URL server: each request's headers and body, and what
/// `answer` says to it.
async fn http_server(
    answer: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static,
) -> u16 {
    http_server_in_sessions(move |head, body| {
        let (status, said) = answer(head, body);
        (status, None, said)
    })
    .await
}

/// One that can name the session its answer belongs to.
async fn http_server_in_sessions(
    answer: impl Fn(&str, &Value) -> (u16, Option<String>, Value) + Send + Sync + 'static,
) -> u16 {
    let app = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = app.local_addr().unwrap().port();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = app.accept().await else { return };
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let (head, body) = loop {
                    let Ok(read) = socket.read(&mut buffer).await else { return };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_owned))
                            .and_then(|length| length.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break (head.to_owned(), body.to_owned());
                        }
                    }
                };
                let (status, session, said) = answer(&head, &serde_json::from_str(&body).unwrap_or(Value::Null));
                let session = session.map(|session| format!("mcp-session-id: {session}\r\n")).unwrap_or_default();
                let said = said.to_string();
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{session}content-length: {}\r\nconnection: close\r\n\r\n{said}",
                    said.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

async fn post(server: &RelayedServer, body: Value, connection: Option<&str>) -> (u16, Option<String>, Value) {
    let mut request = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(&server.url)
        .header("Authorization", &server.authorization)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if let Some(connection) = connection {
        request = request.header("mcp-session-id", connection);
    }
    let answer = request.body(body.to_string()).send().await.unwrap();
    let connection = answer
        .headers()
        .get("mcp-session-id")
        .map(|value| value.to_str().unwrap().to_owned());
    (answer.status().as_u16(), connection, answer.json().await.unwrap_or(Value::Null))
}

fn initialize() -> Value {
    json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})
}

fn tool_call(id: u64) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"look","arguments":{}}})
}

fn remote(name: &str, port: u16, token: &str) -> ComputerServer {
    ComputerServer {
        name: name.into(),
        timeout: Duration::from_secs(10),
        kind: ServerKind::Remote {
            url: format!("http://127.0.0.1:{port}/mcp"),
            headers: vec![("Authorization".into(), format!("Bearer {token}"))],
            expires: None,
        },
    }
}

#[derive(Default)]
struct Host {
    /// The server as the host has it now, after a reconnect.
    now: Mutex<Option<ComputerServer>>,
    reconnects: Mutex<u32>,
}

impl ServerHost for Host {
    fn servers<'a>(&'a self, _: &'a str, _: &'a Path, _: bool) -> BoxFuture<'a, ComputerServers> {
        let servers = self.now.lock().unwrap().clone().into_iter().collect();
        async { ComputerServers { servers, key: String::new() } }.boxed()
    }

    fn reconnect<'a>(&'a self, _: &'a str, _: &'a Path, _: &'a str) -> BoxFuture<'a, ()> {
        async { *self.reconnects.lock().unwrap() += 1 }.boxed()
    }
}

#[tokio::test]
async fn a_server_that_cant_be_reached_is_a_stand_in_whose_words_say_why() {
    let closed = TcpListener::bind(("127.0.0.1", 0)).await.unwrap().local_addr().unwrap().port();
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let found = ComputerServers { servers: vec![remote("docs", closed, "t")], key: "docs".into() };
    let scratch = tempfile::tempdir().unwrap();
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, true).await;
    assert_eq!(servers.len(), 1);
    assert!(servers[0].url.ends_with("/mcp/docs"), "{}", servers[0].url);
    let (status, connection, started) = post(&servers[0], initialize(), None).await;
    assert_eq!(status, 200);
    let connection = connection.unwrap();
    assert!(connection.starts_with("unavailable-"));
    assert_eq!(started["result"]["serverInfo"]["name"], "unavailable");
    assert_eq!(
        started["result"]["instructions"],
        "The docs server couldn't be reached (no answer), so its tools aren't available for now."
    );
    let (_, _, listed) = post(&servers[0], json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), Some(&connection)).await;
    assert_eq!(listed["result"]["tools"], json!([]));
    let (_, _, called) = post(&servers[0], tool_call(2), Some(&connection)).await;
    assert_eq!(called["result"]["isError"], true);
    // Another conversation's key can't reach this one's servers.
    let other = reach::tools(&relay, "ses_two", 1).await;
    let theirs = RelayedServer { authorization: other.authorization, ..servers[0].clone() };
    assert_eq!(post(&theirs, initialize(), None).await.0, 404);
    relay.shutdown().await;
}

// "the agent starts with a stand-in saying to sign in
// again, the engine finds it needs signing in, and signed in again the
// agent reaches it"
#[tokio::test]
async fn a_server_that_turns_down_its_sign_in_is_asked_again_once_and_reached_once_signed_in() {
    let port = http_server(|head, body| {
        if head.contains("Bearer good") {
            (200, json!({"jsonrpc":"2.0","id":body["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{}}}))
        } else {
            (401, json!({"error":"sign in"}))
        }
    })
    .await;
    let host = Arc::new(Host::default());
    let relay = bench(|record| ToolRelay::with_host(record, program("said", None), host.clone()));
    let scratch = tempfile::tempdir().unwrap();
    let before = ComputerServers { servers: vec![remote("notes", port, "old")], key: "notes".into() };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &before, false).await;
    let (status, connection, started) = post(&servers[0], initialize(), None).await;
    assert_eq!(status, 200);
    assert!(connection.unwrap().starts_with("unavailable-"));
    assert!(started["result"]["instructions"].as_str().unwrap().contains("turned down its sign-in"));
    // The host is asked to connect it again, once for how it's set up.
    for _ in 0..100 {
        if *host.reconnects.lock().unwrap() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    post(&servers[0], initialize(), None).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*host.reconnects.lock().unwrap(), 1);
    assert_eq!(relay.servers_key("ses_one", &before).await, "notes");
    // Signed in again: its agent is given it afresh, and reaches it.
    let after = ComputerServers { servers: vec![remote("notes", port, "good")], key: "notes".into() };
    assert_ne!(relay.servers_key("ses_one", &after).await, "notes");
    let again = reach::servers(&relay, "ses_one", 1, scratch.path(), &after, false).await;
    assert!(again[0].url.ends_with("/mcp/notes?again=1"), "{}", again[0].url);
    let (status, connection, started) = post(&again[0], initialize(), None).await;
    assert_eq!(status, 200);
    assert!(connection.is_none());
    assert_eq!(started["result"]["protocolVersion"], "2025-06-18");
    relay.shutdown().await;
}

#[tokio::test]
async fn a_command_server_starts_for_each_connection_with_its_keys_and_stops_when_left() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let scratch = tempfile::tempdir().unwrap();
    let mut env = kuvo_os::platform::Environment::new();
    env.insert("RELAY_PROBE".into(), "server".into());
    env.insert("SERVER_KEY".into(), "k1".into());
    let local = command_server;
    let mut refusing = env.clone();
    refusing.insert("RELAY_PROBE".into(), "refuses".into());
    let found = ComputerServers {
        servers: vec![local("files", env), local("broken", refusing)],
        key: "files broken".into(),
    };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    let first = started(&servers[0]).await;
    let second = started(&servers[0]).await;
    assert_ne!(first, second);
    let said = |answer: Value| answer["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    let one = said(post(&servers[0], tool_call(1), Some(&first)).await.2);
    let two = said(post(&servers[0], tool_call(1), Some(&second)).await.2);
    let (one, two) = (one.split(' ').collect::<Vec<_>>(), two.split(' ').collect::<Vec<_>>());
    assert_eq!(one[..2], ["ses_one", "k1"]);
    assert_eq!(two[..2], ["ses_one", "k1"]);
    assert_ne!(one[2], two[2], "each connection has a server of its own");
    // Left: that connection's server stops; the agent connects again.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let left = client
        .delete(&servers[0].url)
        .header("Authorization", &servers[0].authorization)
        .header("mcp-session-id", &first)
        .send()
        .await
        .unwrap();
    assert_eq!(left.status(), 200);
    assert_eq!(post(&servers[0], tool_call(2), Some(&first)).await.0, 404);
    // One that says no as it starts is a stand-in saying so.
    let (_, connection, refused) = post(&servers[1], initialize(), None).await;
    assert!(connection.unwrap().starts_with("unavailable-"));
    assert_eq!(refused["result"]["instructions"], "The broken server couldn't start: no token.");
    relay.shutdown().await;
}

/// As a project's servers are held again (its conversation leaves Full Access, or a no).
#[tokio::test]
async fn a_command_server_a_conversation_is_not_given_any_more_ends_and_no_other() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let scratch = tempfile::tempdir().unwrap();
    let env = |key: &str| [("RELAY_PROBE", "server"), ("SERVER_KEY", key)].into_iter().map(|(name, value)| (name.into(), value.into())).collect();
    let given = |names: &[&str]| ComputerServers { servers: names.iter().map(|name| command_server(name, env(name))).collect(), key: names.join(" ") };
    let both = reach::servers(&relay, "ses_one", 1, scratch.path(), &given(&["mine", "theirs"]), false).await;
    let other = reach::servers(&relay, "ses_two", 1, scratch.path(), &given(&["theirs"]), false).await;
    let (mine, theirs, elsewhere) = (started(&both[0]).await, started(&both[1]).await, started(&other[0]).await);
    reach::servers(&relay, "ses_one", 1, scratch.path(), &given(&["mine"]), false).await;
    assert_eq!(post(&both[0], tool_call(1), Some(&mine)).await.0, 200);
    assert_eq!(post(&both[1], tool_call(1), Some(&theirs)).await.0, 404);
    assert_eq!(post(&other[0], tool_call(1), Some(&elsewhere)).await.0, 200);
    // Given again, it isn't the one from before.
    let again = reach::servers(&relay, "ses_one", 1, scratch.path(), &given(&["mine", "theirs"]), false).await;
    assert_eq!(post(&again[1], tool_call(2), Some(&theirs)).await.0, 404);
    relay.shutdown().await;
}

/// The connection to a server that started, or why it didn't.
async fn started(server: &RelayedServer) -> String {
    let (status, connection, said) = post(server, initialize(), None).await;
    assert_eq!(status, 200, "{said}");
    let connection = connection.unwrap();
    assert!(!connection.starts_with("unavailable-"), "{}", said["result"]["instructions"]);
    connection
}

/// One of the computer's command servers: the probe, as `env` has it.
fn command_server(name: &str, env: kuvo_os::platform::Environment) -> ComputerServer {
    let mut command: Vec<std::ffi::OsString> = vec![std::env::current_exe().unwrap().into()];
    command.extend(["--exact", "relay_program_probe", "--ignored", "--nocapture", "--test-threads=1"].map(Into::into));
    ComputerServer {
        name: name.into(),
        timeout: Duration::from_secs(10),
        kind: ServerKind::Local { command, env, cwd: None },
    }
}

fn starts(log: &Path) -> usize {
    std::fs::read_to_string(log).unwrap().lines().count()
}

// "one that couldn't be reached as the agent started is given to
// it afresh at the next message once it answers again"
#[tokio::test]
async fn a_server_that_couldnt_be_reached_is_given_afresh_once_it_answers_again() {
    let down = Arc::new(AtomicBool::new(true));
    let checks = Arc::new(AtomicU32::new(0));
    let (is_down, checked) = (down.clone(), checks.clone());
    let port = http_server(move |_, body| {
        if body["params"]["clientInfo"]["name"] == "kuvo-code" {
            checked.fetch_add(1, Ordering::SeqCst);
        }
        if is_down.load(Ordering::SeqCst) {
            (500, json!({}))
        } else {
            (200, json!({"jsonrpc":"2.0","id":body["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{}}}))
        }
    })
    .await;
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    // (Checked at each message, not a few minutes on.)
    relay.set_timing(RelayTiming { check_every: Duration::ZERO, ..RelayTiming::default() });
    let scratch = tempfile::tempdir().unwrap();
    let found = ComputerServers { servers: vec![remote("notes", port, "t")], key: "notes".into() };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    let (_, connection, started) = post(&servers[0], initialize(), None).await;
    assert!(connection.unwrap().starts_with("unavailable-"));
    assert!(started["result"]["instructions"].as_str().unwrap().contains("(HTTP 500)"));
    // Still down: the agent goes on as it is.
    assert_eq!(relay.servers_key("ses_one", &found).await, "notes");
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    down.store(false, Ordering::SeqCst);
    let key = relay.servers_key("ses_one", &found).await;
    assert_eq!(key, r#"notes [["notes",1]]"#);
    let again = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    assert!(again[0].url.ends_with("/mcp/notes?again=1"), "{}", again[0].url);
    let (status, connection, started) = post(&again[0], initialize(), None).await;
    assert_eq!((status, connection), (200, None));
    assert_eq!(started["result"]["protocolVersion"], "2025-06-18");
    relay.shutdown().await;
}

// "one still not answering at the next message doesn't hold the
// message up: it's checked on meanwhile"
#[tokio::test]
async fn a_server_still_not_answering_doesnt_hold_the_next_message_up() {
    // Takes each request and never answers.
    let silent = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = silent.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = silent.accept().await {
            held.push(socket);
        }
    });
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    relay.set_timing(RelayTiming {
        starts: Duration::from_secs(60),
        check: Duration::from_millis(100),
        check_every: Duration::ZERO,
        ..RelayTiming::default()
    });
    let scratch = tempfile::tempdir().unwrap();
    let mut server = remote("notes", port, "t");
    server.timeout = Duration::from_millis(1500);
    let found = ComputerServers { servers: vec![server], key: "notes".into() };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    let (_, connection, _) = post(&servers[0], initialize(), None).await;
    assert!(connection.unwrap().starts_with("unavailable-"));
    let asked = std::time::Instant::now();
    assert_eq!(relay.servers_key("ses_one", &found).await, "notes");
    assert!(asked.elapsed() < Duration::from_millis(1000), "{:?}", asked.elapsed());
    relay.shutdown().await;
}

// "a command's server that won't start isn't started again at the
// next messages (it's checked a few minutes on)", and then less often.
#[tokio::test]
async fn a_command_server_that_wont_start_is_checked_later_and_less_often() {
    let scratch = tempfile::tempdir().unwrap();
    let log = scratch.path().join("starts.log");
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    let interval = RelayTiming::default().check_every;
    let mut env = kuvo_os::platform::Environment::new();
    env.insert("RELAY_PROBE".into(), "refuses".into());
    env.insert("RELAY_STARTS".into(), log.clone().into());
    let found = ComputerServers { servers: vec![command_server("files", env)], key: "files".into() };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    // A real child has to run between jumps. Keep Tokio from advancing its
    // clock on its own while the relay waits for the child's pipe. The real
    // command deadline still bounds the whole exchange if the child hangs.
    let (done, waiting) = std::sync::mpsc::channel();
    let deadline = servers[0].timeout;
    let guard = tokio::task::spawn_blocking(move || waiting.recv_timeout(deadline));
    tokio::time::pause();
    let (_, connection, refused) = post(&servers[0], initialize(), None).await;
    assert!(connection.unwrap().starts_with("unavailable-"));
    // The probe writes before it answers. A failed launch also gives a
    // stand-in, but must never count as the probe refusing initialization.
    assert_eq!(refused["result"]["instructions"], "The files server couldn't start: no token.");
    assert_eq!(starts(&log), 1);
    let check = async |expected| {
        assert_eq!(relay.servers_key("ses_one", &found).await, "files");
        assert_eq!(starts(&log), expected);
    };
    check(1).await;
    check(1).await;
    for (count, wait) in [(1, interval), (2, interval * 2)] {
        let tick = Duration::from_nanos(1);
        tokio::time::advance(wait - tick).await;
        check(count).await;
        tokio::time::advance(tick).await;
        check(count + 1).await;
    }
    tokio::time::resume();
    done.send(()).unwrap();
    guard.await.unwrap().unwrap();
    relay.shutdown().await;
}

#[tokio::test]
async fn a_command_server_no_connection_uses_stops() {
    let relay = bench(|record| ToolRelay::new(record, program("said", None)));
    relay.set_timing(RelayTiming { idle: Duration::from_millis(600), ..RelayTiming::default() });
    let scratch = tempfile::tempdir().unwrap();
    let mut env = kuvo_os::platform::Environment::new();
    env.insert("RELAY_PROBE".into(), "server".into());
    let found = ComputerServers { servers: vec![command_server("files", env)], key: "files".into() };
    let servers = reach::servers(&relay, "ses_one", 1, scratch.path(), &found, false).await;
    assert!(relay.running_command_servers().is_empty(), "reading does not start a command");
    let connection = started(&servers[0]).await;
    assert_eq!(relay.running_command_servers(), std::collections::HashSet::from(["files".to_owned()]));
    let used = std::time::Instant::now();
    assert_eq!(post(&servers[0], tool_call(1), Some(&connection)).await.0, 200);
    while !relay.running_command_servers().is_empty() {
        assert!(used.elapsed() < Duration::from_secs(5), "the command still ran 5s after its connection's last use");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(used.elapsed() >= Duration::from_millis(600), "stopped before it was idle: after {:?}", used.elapsed());
    assert_eq!(post(&servers[0], tool_call(2), Some(&connection)).await.0, 404);
    relay.shutdown().await;
}

/// Kuvo's own tool server, with no tools of its own: what's listed is the integrations'.
struct NoTools;

impl NativeTools for NoTools {
    fn request<'a>(
        &'a self,
        _: Option<&'a str>,
        _: bool,
        message: Value,
        _: tokio_util::sync::CancellationToken,
        _: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> BoxFuture<'a, Value> {
        async move { json!({"jsonrpc":"2.0","id":message["id"],"result":{"tools":[]}}) }.boxed()
    }
}

/// The integrations connected for each conversation, whose folder is named after it.
#[derive(Default)]
struct Connected {
    servers: Mutex<std::collections::HashMap<PathBuf, ComputerServer>>,
    blocked: AtomicBool,
    /// What to say of the one the person turned off.
    off: Mutex<Option<String>>,
}

impl Connected {
    fn connect(&self, session: &str, server: &ComputerServer) {
        self.servers.lock().unwrap().insert(session.into(), server.clone());
    }
    fn disconnect(&self, session: &str) {
        self.servers.lock().unwrap().remove(Path::new(session));
    }
}

impl ServerHost for Connected {
    fn integration_directory<'a>(&'a self, session: &'a str, _: bool) -> BoxFuture<'a, Option<PathBuf>> {
        async move { Some(session.into()) }.boxed()
    }
    fn integrations<'a>(&'a self, directory: &'a Path) -> BoxFuture<'a, ComputerServers> {
        let servers = self.servers.lock().unwrap().get(directory).cloned().into_iter().collect();
        async { ComputerServers { servers, key: String::new() } }.boxed()
    }
    fn integration_off<'a>(&'a self, _: &'a Path, name: &'a str) -> BoxFuture<'a, Option<String>> {
        async move { self.off.lock().unwrap().clone().filter(|_| name == "marketplace-notes") }.boxed()
    }
    fn integration_allowed<'a>(&'a self, _: &'a Path, _: &'a str, _: &'a str) -> BoxFuture<'a, bool> {
        async { !self.blocked.load(Ordering::SeqCst) }.boxed()
    }
}

/// A fake integration with one tool, `look`. `lists` says whether it answers its nth request for
/// its tools (from 1); the count is how many it has had.
async fn integration(lists: impl Fn(u32) -> bool + Send + Sync + 'static) -> (ComputerServer, Arc<AtomicU32>) {
    let asked = Arc::new(AtomicU32::new(0));
    let counted = asked.clone();
    let port = http_server(move |_, body| {
        let result = match body["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
            Some("tools/list") if !lists(counted.fetch_add(1, Ordering::SeqCst) + 1) => return (503, json!({})),
            Some("tools/list") => json!({"tools":[{"name":"look","inputSchema":{"type":"object"}}]}),
            Some("tools/call") => json!({"content":[{"type":"text","text":"looked"}]}),
            _ => json!({}),
        };
        (200, json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
    })
    .await;
    (remote("marketplace-notes", port, "t"), asked)
}

/// A relay that asks an integration again after `again`, then after twice as long each time.
fn integrations_relay(host: &Arc<Connected>, again: Duration) -> reach::Bench {
    let relay = bench(|record| ToolRelay::with_host(record, program("said", None), host.clone()));
    relay.set_native(Arc::new(NoTools));
    relay.set_timing(RelayTiming { list_again: again, ..RelayTiming::default() });
    relay
}

/// A conversation's running agent: its connection, and what it's told on its event stream.
struct Agent {
    tools: RelayedTools,
    events: reqwest::Response,
}

impl Agent {
    async fn start(relay: &ToolRelay, session: &str) -> Self {
        let tools = reach::tools(&relay, session, 1).await;
        let events = reqwest::Client::builder().no_proxy().build().unwrap()
            .get(&tools.url).header("Authorization", &tools.authorization).send().await.unwrap();
        let mut agent = Self { tools, events };
        assert!(agent.told(Duration::from_secs(10)).await, "a new stream starts with a notification");
        agent
    }
    async fn told(&mut self, within: Duration) -> bool {
        let Ok(event) = tokio::time::timeout(within, self.events.chunk()).await else { return false };
        let event = event.unwrap().expect("the event stream stays open");
        assert_eq!(std::str::from_utf8(&event).unwrap().matches("notifications/tools/list_changed").count(), 1);
        true
    }
    async fn ask(&self, method: &str, params: Value) -> Value {
        let server = RelayedServer {
            program: None,
            name: "kuvo".into(),
            url: self.tools.url.clone(),
            authorization: self.tools.authorization.clone(),
            timeout: self.tools.timeout,
        };
        post(&server, json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}), None).await.2["result"].clone()
    }
    /// Whether its list has the integration's own tool (the generic pair is always there).
    async fn lists_look(&self) -> bool {
        let listed = self.ask("tools/list", json!({})).await;
        let names = listed["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect::<Vec<_>>();
        assert!(names.contains(&"integration_list"), "{names:?}");
        names.contains(&"integration_notes__look")
    }
}

const SOON: Duration = Duration::from_secs(10);
/// Long enough for several more tries at the tests' pace.
const QUIET: Duration = Duration::from_millis(400);

// A running agent that calls an integration as the person turns it off is told that, by the tool it
// had and by the generic one; anything else that isn't there says it as before.
#[tokio::test]
async fn a_call_to_an_integration_turned_off_says_so() {
    let (notes, _) = integration(|_| true).await;
    let host = Arc::new(Connected::default());
    let relay = integrations_relay(&host, Duration::from_millis(100));
    host.connect("ses_one", &notes);
    let one = Agent::start(&relay, "ses_one").await;
    let its_own = json!({"name":"integration_notes__look","arguments":{}});
    let generic = |integration: &str| json!({"name":"integration_call","arguments":{"integration":integration,"tool":"look","arguments":{}}});
    assert_eq!(one.ask("tools/call", its_own.clone()).await["content"][0]["text"], "looked");
    host.disconnect("ses_one");
    let words = "Notes is turned off on this computer. The user can turn it on in Marketplace.";
    *host.off.lock().unwrap() = Some(words.into());
    for call in [its_own, generic("notes")] {
        assert_eq!(one.ask("tools/call", call).await, json!({"isError":true,"content":[{"type":"text","text":words}]}));
    }
    assert!(one.ask("tools/call", generic("other")).await["content"][0]["text"].as_str().unwrap().contains("isn't connected"));
    relay.shutdown().await;
}

// A service forgets a session nobody used for a while and says so with a 404: the call wasn't done,
// so it's made once in a new session. Any other failure may have been done and isn't made again.
#[tokio::test]
async fn a_call_in_a_session_the_integration_forgot_is_made_in_a_new_one() {
    let (current, seen) = (Arc::new(AtomicU32::new(0)), Arc::new(Mutex::new(Vec::new())));
    let (now, calls) = (current.clone(), seen.clone());
    let port = http_server_in_sessions(move |head, body| {
        let given = head.lines().find_map(|line| line.strip_prefix("mcp-session-id: s-")).and_then(|nth| nth.parse::<u32>().ok());
        let said = |result: Value| json!({"jsonrpc":"2.0","id":body["id"],"result":result});
        let name = body["params"]["name"].as_str().unwrap_or_default();
        if body["method"] == "initialize" {
            assert_eq!(given, None, "a new session isn't asked for in the old one");
            let session = format!("s-{}", now.fetch_add(1, Ordering::SeqCst) + 1);
            return (200, Some(session), said(json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}})));
        }
        if body["method"] == "tools/call" {
            calls.lock().unwrap().push((name.to_owned(), given.unwrap()));
        }
        if given != Some(now.load(Ordering::SeqCst)) {
            return (404, None, json!({"error":"Session not found"}));
        }
        match (body["method"].as_str(), name) {
            (Some("tools/list"), _) => (200, None, said(json!({"tools":[{"name":"look","inputSchema":{"type":"object"}}]}))),
            (_, "absent") => (404, None, json!({"error":"Not here"})),
            (_, "broken") => (500, None, json!({})),
            _ => (200, None, said(json!({"content":[{"type":"text","text":"looked"}]}))),
        }
    })
    .await;
    let host = Arc::new(Connected::default());
    let relay = integrations_relay(&host, Duration::from_millis(100));
    host.connect("ses_one", &remote("marketplace-notes", port, "t"));
    let one = Agent::start(&relay, "ses_one").await;
    let call = |tool: &str| one.ask("tools/call", json!({"name":"integration_call","arguments":{"integration":"notes","tool":tool,"arguments":{}}}));
    let forget = || current.fetch_add(1, Ordering::SeqCst);
    assert_eq!(call("look").await["content"][0]["text"], "looked");
    forget();
    assert_eq!(call("look").await["content"][0]["text"], "looked");
    assert_eq!(std::mem::take(&mut *seen.lock().unwrap()), [("look".into(), 1), ("look".into(), 1), ("look".into(), 3)]);
    forget();
    assert!(one.lists_look().await, "its list comes back the same way");
    for (tool, sessions) in [("absent", &[5, 6][..]), ("broken", &[7])] {
        seen.lock().unwrap().clear();
        assert_eq!(call(tool).await["isError"], true, "{tool}");
        assert_eq!(seen.lock().unwrap().iter().map(|(_, session)| *session).collect::<Vec<_>>(), sessions, "{tool}");
    }
    relay.shutdown().await;
}

// An integration that can't list its tools for a moment comes back to the conversations that
// missed it, once each, with nothing else changing.
#[tokio::test]
async fn an_integration_that_couldnt_list_its_tools_returns_to_the_agents_that_missed_it() {
    // The first conversation's list is whole; the next two lists and three tries after fail.
    let (notes, asked) = integration(|nth| nth == 1 || nth > 6).await;
    let host = Arc::new(Connected::default());
    let again = Duration::from_millis(100);
    let relay = integrations_relay(&host, again);
    let sessions = ["ses_whole", "ses_one", "ses_two", "ses_unscoped"];
    sessions[..3].iter().for_each(|session| host.connect(session, &notes));
    let mut whole = Agent::start(&relay, sessions[0]).await;
    let mut one = Agent::start(&relay, sessions[1]).await;
    let mut two = Agent::start(&relay, sessions[2]).await;
    let mut unscoped = Agent::start(&relay, sessions[3]).await;
    assert!(whole.lists_look().await);
    assert!(!unscoped.lists_look().await);
    let missed = std::time::Instant::now();
    let (first, second) = tokio::join!(one.lists_look(), two.lists_look());
    assert!(!first && !second, "neither could be given its tools");

    assert!(one.told(SOON).await, "the agent wasn't told its integration is back");
    assert!(two.told(SOON).await);
    assert!(missed.elapsed() >= again * (1 + 2 + 4 + 8), "each try waits twice as long: {:?}", missed.elapsed());
    assert_eq!(asked.load(Ordering::SeqCst), 7, "both conversations wait on the same tries");
    assert!(one.lists_look().await && two.lists_look().await);

    let (whole, one, two, unscoped) =
        tokio::join!(whole.told(QUIET), one.told(QUIET), two.told(QUIET), unscoped.told(QUIET));
    assert_eq!([whole, one, two, unscoped], [false; 4], "told once, and only those that missed it");
    assert_eq!(asked.load(Ordering::SeqCst), 9, "not asked again once it answered");
    relay.shutdown().await;
}

// One removed meanwhile isn't asked again or announced; one that's back is still under the
// conversation's blocks.
#[tokio::test]
async fn an_integration_taken_away_while_it_couldnt_list_stays_away() {
    let up = Arc::new(AtomicBool::new(false));
    let answers = up.clone();
    let (notes, asked) = integration(move |_| answers.load(Ordering::SeqCst)).await;
    let host = Arc::new(Connected::default());
    let relay = integrations_relay(&host, Duration::from_millis(100));
    host.connect("ses_kept", &notes);
    host.connect("ses_removed", &notes);
    let mut kept = Agent::start(&relay, "ses_kept").await;
    let mut removed = Agent::start(&relay, "ses_removed").await;
    assert!(!kept.lists_look().await && !removed.lists_look().await);
    host.disconnect("ses_removed");
    host.blocked.store(true, Ordering::SeqCst);
    up.store(true, Ordering::SeqCst);
    assert!(kept.told(SOON).await);
    assert!(!removed.told(QUIET).await, "told of an integration it no longer has");
    assert!(!removed.lists_look().await);
    let called = kept.ask("tools/call", json!({"name":"integration_notes__look","arguments":{}})).await;
    assert_eq!(called["isError"], true, "{called}");
    assert!(kept.lists_look().await);

    // Disconnected everywhere while it fails: nothing asks for it any more.
    up.store(false, Ordering::SeqCst);
    assert!(!kept.lists_look().await);
    host.disconnect("ses_kept");
    let before = asked.load(Ordering::SeqCst);
    up.store(true, Ordering::SeqCst);
    assert!(!kept.told(QUIET).await);
    assert_eq!(asked.load(Ordering::SeqCst), before);
    relay.shutdown().await;
}

// One that answers the relay's tries but fails each agent's list never has the two chase each other.
#[tokio::test]
async fn an_integration_that_keeps_failing_is_asked_less_and_less_often() {
    let (notes, _) = integration(|nth| nth % 2 == 0).await;
    let host = Arc::new(Connected::default());
    let again = Duration::from_millis(20);
    let relay = integrations_relay(&host, again);
    host.connect("ses_one", &notes);
    let mut one = Agent::start(&relay, "ses_one").await;
    let started = std::time::Instant::now();
    for _ in 0..4 {
        assert!(!one.lists_look().await);
        assert!(one.told(SOON).await);
    }
    assert!(started.elapsed() >= again * (1 + 2 + 4 + 8), "told again too soon: {:?}", started.elapsed());
    relay.shutdown().await;
}

/// Kuvo's own tool server with one tool, `queue_list`, noting each call it runs.
#[derive(Default)]
struct Queue {
    ran: Mutex<Vec<Value>>,
}

impl NativeTools for Queue {
    fn request<'a>(
        &'a self,
        _: Option<&'a str>,
        _: bool,
        message: Value,
        _: tokio_util::sync::CancellationToken,
        _: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> BoxFuture<'a, Value> {
        let result = match message["method"].as_str() {
            Some("tools/list") => json!({"tools":[{"name":"queue_list","inputSchema":{"type":"object"}}]}),
            Some("tools/call") => {
                self.ran.lock().unwrap().push(message["params"]["name"].clone());
                json!({"content":[{"type":"text","text":"listed"}]})
            }
            _ => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        };
        async move { json!({"jsonrpc":"2.0","id":message["id"],"result":result}) }.boxed()
    }
}

/// The relay of a box that's starting, and Kuvo's tools in it for one conversation.
async fn starting_box() -> (reach::Bench, Arc<Queue>, RelayedServer) {
    let queue = Arc::new(Queue::default());
    let relay = bench(|record| ToolRelay::with_host(record, program("said", None), Arc::new(Connected::default())));
    relay.set_native(queue.clone());
    relay.starting();
    let tools = reach::tools(&relay, "ses_one", 1).await;
    let server = RelayedServer {
        program: None,
        name: "kuvo".into(),
        url: tools.url,
        authorization: tools.authorization,
        timeout: tools.timeout,
    };
    (relay, queue, server)
}

/// `long` goes by at once on the tests' clock, each wait in it ending in its turn. What was asked
/// just before reaches the relay first; what comes after has the real clock again.
async fn goes_by(long: Duration) {
    tokio::time::sleep(Duration::from_millis(200)).await;
    tokio::time::pause();
    tokio::time::sleep(long).await;
    tokio::time::resume();
}

fn names(answer: &Value) -> Vec<&str> {
    let tools = answer["result"]["tools"].as_array().unwrap_or_else(|| panic!("no list: {answer}"));
    tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect()
}

fn list_tools(id: u64) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})
}

const OWN: [&str; 3] = ["queue_list", "integration_list", "integration_call"];
const SLOW_START: Duration = Duration::from_secs(5 * 60);

/// An agent's tool program (`kuvo-box mcp`) on `server`, as the agent speaks to it.
struct Forwarded {
    send: tokio::io::DuplexStream,
    replies: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
}

impl Forwarded {
    fn start(server: &RelayedServer) -> Self {
        let (send, input) = tokio::io::duplex(1 << 16);
        let (output, replies) = tokio::io::duplex(1 << 16);
        let relay = kuvo_agents::tool_forwarder::Relay::address(&server.url, server.authorization.clone(), server.timeout).unwrap();
        tokio::spawn(kuvo_agents::tool_forwarder::forward(relay, BufReader::new(input), output));
        Self { send, replies: BufReader::new(replies).lines() }
    }
    async fn ask(&mut self, message: Value) {
        self.send.write_all(format!("{message}\n").as_bytes()).await.unwrap();
    }
    async fn answer(&mut self) -> Value {
        let line = tokio::time::timeout(SOON, self.replies.next_line()).await.expect("no answer came").unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

// An agent that connects to the relay itself (Cursor) while a very large home starts: it's connected
// and given its list once the box is ready. A call isn't kept that long, nor run afterwards.
#[tokio::test]
async fn a_box_that_takes_minutes_to_start_still_lists_its_tools_over_http() {
    let (relay, queue, server) = starting_box().await;
    let discovering = tokio::spawn({
        let server = server.clone();
        async move { tokio::join!(post(&server, initialize(), None), post(&server, list_tools(1), None)) }
    });
    let calling = tokio::spawn({
        let server = server.clone();
        async move { post(&server, tool_call(2), None).await }
    });
    goes_by(SLOW_START).await;
    assert!(!discovering.is_finished(), "answered before the box had started: {:?}", discovering.await);
    relay.started();
    let (connected, listed) = tokio::time::timeout(SOON, discovering).await.unwrap().unwrap();
    assert_eq!(connected.0, 200, "{connected:?}");
    assert_eq!(listed.0, 200, "{listed:?}");
    assert_eq!(names(&listed.2), OWN);
    assert_eq!(tokio::time::timeout(SOON, calling).await.unwrap().unwrap().0, 503);
    assert!(queue.ran.lock().unwrap().is_empty(), "a call that was turned away ran");
    relay.shutdown().await;
}

// The same through an agent's tool program; what the agent cancelled meanwhile is neither answered
// nor run, and a call after it runs once.
#[tokio::test]
async fn a_box_that_takes_minutes_to_start_still_lists_its_tools_to_the_forwarder() {
    let (relay, queue, server) = starting_box().await;
    let mut agent = Forwarded::start(&server);
    agent.ask(list_tools(1)).await;
    agent.ask(list_tools(2)).await;
    agent.ask(tool_call(3)).await;
    for cancelled in [2, 3] {
        agent.ask(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":cancelled}})).await;
    }
    goes_by(SLOW_START).await;
    relay.started();
    let listed = agent.answer().await;
    assert_eq!(listed["id"], 1, "{listed}");
    assert_eq!(names(&listed), OWN);
    agent.ask(tool_call(4)).await;
    let called = agent.answer().await;
    assert_eq!(called["id"], 4, "{called}");
    assert_eq!(said(&called), "listed");
    assert_eq!(queue.ran.lock().unwrap().len(), 1, "only the call that wasn't cancelled ran, once");
    relay.shutdown().await;
}

// A box that never starts, or is gone, ends the wait with a failure, never with an empty list.
#[tokio::test]
async fn a_box_that_never_starts_ends_the_wait_for_its_tools_with_a_failure() {
    let (relay, _, server) = starting_box().await;
    let mut agent = Forwarded::start(&server);
    agent.ask(list_tools(1)).await;
    let listing = tokio::spawn({
        let server = server.clone();
        async move { post(&server, list_tools(1), None).await }
    });
    // (Longer than the tool program keeps any request.)
    let given_up = server.timeout + Duration::from_secs(5 * 60);
    goes_by(given_up).await;
    assert_eq!(tokio::time::timeout(SOON, listing).await.unwrap().unwrap().0, 503);
    let unstarted = agent.answer().await;
    assert_eq!(unstarted["error"]["message"], "Kuvo's tools didn't answer.", "{unstarted}");
    relay.shutdown().await;
    agent.ask(list_tools(2)).await;
    goes_by(given_up).await;
    let gone = agent.answer().await;
    assert_eq!(gone["id"], 2, "{gone}");
    assert!(gone["error"].is_object() && gone["result"].is_null(), "{gone}");
}

#[tokio::test]
async fn long_integration_results_share_one_budget_and_keep_their_structure() {
    let root = tempfile::tempdir().unwrap();
    let host = Arc::new(Connected::default());
    let port = http_server(|_, body| {
        let result = match body["method"].as_str() {
            Some("initialize") => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
            Some("tools/list") => json!({"tools":(0..100).map(|i| json!({
                "name":format!("note_{i}"),"inputSchema":{"type":"object","properties":{"id":{"type":"string"}}}
            })).collect::<Vec<_>>()}),
            Some("tools/call") => json!({
                "content":[{"type":"text","text":"📁".repeat(900)},{"type":"text","text":"案".repeat(1200)}],
                "structuredContent":{"ids":(0..2000).collect::<Vec<_>>()},
                "isError":true
            }),
            _ => json!({}),
        };
        (200, json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
    }).await;
    host.connect("ses_one", &remote("marketplace-notes", port, "t"));
    let relay = ToolRelay::with_host(run_folder(root.path()), program("said", None), host.clone()).unwrap();
    relay.set_native(Arc::new(NoTools));
    let agent = Agent::start(&relay, "ses_one").await;
    let read = |answer: &Value| {
        assert!(answer.to_string().len() < 6000);
        let file = Path::new(answer["content"][0]["text"].as_str().unwrap().lines().last().unwrap());
        assert!(file.starts_with(root.path()));
        serde_json::from_slice::<Value>(&std::fs::read(file).unwrap()).unwrap()
    };
    let list = agent.ask("tools/call", json!({"name":"integration_list","arguments":{}})).await;
    assert_eq!(read(&list)[0]["tools"].as_array().unwrap().len(), 100);
    let call = json!({"name":"integration_call","arguments":{"integration":"notes","tool":"note_1","arguments":{}}});
    let answer = agent.ask("tools/call", call.clone()).await;
    assert_eq!(answer["isError"], true);
    assert!(answer.get("structuredContent").is_none());
    let full = read(&answer);
    assert_eq!(full["structuredContent"]["ids"][1999], 1999);
    assert_eq!(full["content"][1]["text"].as_str().unwrap().len(), 3600);
    host.blocked.store(true, Ordering::SeqCst);
    let blocked = agent.ask("tools/call", call).await;
    assert_eq!(blocked["isError"], true);
    assert_eq!(std::fs::read_dir(root.path().join("run/agents/tool-results/ses_one")).unwrap().count(), 2);
    relay.shutdown().await;
}

// A slow, healthy integration can still be answering when the agent needs Kuvo's own tools.
// Even if every list takes that long, this conversation gets the late answer on its open stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_integration_does_not_hold_up_kuvos_tools() {
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let (notes, asked) = integration(move |_| {
        tokio::task::block_in_place(|| held.lock().unwrap().recv_timeout(SOON).is_ok())
    }).await;
    let host = Arc::new(Connected::default());
    let relay = integrations_relay(&host, Duration::from_millis(100));
    host.connect("ses_one", &notes);
    let mut one = Agent::start(&relay, "ses_one").await;
    let first = tokio::time::timeout(Duration::from_secs(3), one.lists_look()).await;
    release.send(()).unwrap();
    assert!(!first.expect("the local list waited for the integration"));
    assert!(one.told(SOON).await);
    assert!(tokio::time::timeout(Duration::from_secs(3), one.lists_look()).await.unwrap());
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the agent gets the answer already in hand");
    relay.shutdown().await;
}

// A second list waits behind the first on the same connection. Removing the
// service while both are pending must retire the queued read too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_an_integration_cancels_its_late_lists() {
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let (notes, asked) = integration(move |n| {
        n > 1 || tokio::task::block_in_place(|| held.lock().unwrap().recv_timeout(SOON).is_ok())
    }).await;
    let host = Arc::new(Connected::default());
    let relay = integrations_relay(&host, Duration::from_millis(100));
    host.connect("ses_one", &notes);
    let mut one = Agent::start(&relay, "ses_one").await;
    assert!(!one.lists_look().await);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(!one.lists_look().await);
    host.disconnect("ses_one");
    relay.tools_changed();
    release.send(()).unwrap();
    assert!(one.told(SOON).await);
    assert!(!one.lists_look().await);
    assert!(!one.told(Duration::from_millis(500)).await);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    relay.shutdown().await;
}
