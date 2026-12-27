//! The stdio MCP forwarder an agent starts in its sandbox (`kuvo-box mcp`):
//! each message goes to the box's tools relay with this session's key, and
//! each answer comes back on stdout. Only the relay's socket and the key
//! are given to it (`KUVO_TOOL_SOCKET`, `KUVO_TOOL_RELAY_KEY`), with the
//! longest a tool may take (`KUVO_TOOL_TIMEOUT`, milliseconds). The socket is
//! this account's alone, so the key is never said to anyone but Kuvo.
//!
//! While the relay restarts (a box update), a call waits for it and is sent
//! again with the same `kuvo.operation`, so the tool does it once. A browser
//! call is not sent again: it may have acted already.
//!
//! With `KUVO_TOOL_SERVER` it's one of the computer's own MCP servers (`server`).

mod server;

use http::{Request, Response, Uri, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use kuvo_os::ipc::{Channel, Endpoint, LocalStream};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}},
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, watch},
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

/// How long a call keeps trying to reach a relay that's restarting.
const RETRY_FOR: Duration = Duration::from_secs(80);
/// A client may abandon the server altogether after a slow first exchange.
/// Serve the universal pair while waiting for the conversation's own list.
const DISCOVERY: Duration = Duration::from_secs(2);
const NOTIFY_WAIT: Duration = Duration::from_secs(5);
/// How long it may be refused before it counts as not allowed (a sandbox the agent's team set, say).
const REFUSED: Duration = Duration::from_secs(2);
const TOOLS: &str = "Kuvo's tools";

/// What it's given: the relay's socket, this session's key, and the longest a tool may take.
pub const SOCKET: &str = "KUVO_TOOL_SOCKET";
pub const KEY: &str = "KUVO_TOOL_RELAY_KEY";
pub const TIMEOUT: &str = "KUVO_TOOL_TIMEOUT";
/// Why the socket couldn't be opened, where that was known as the agent was given it: it isn't
/// waited for then.
pub const PROBLEM: &str = "KUVO_TOOL_PROBLEM";
/// Which of the computer's servers it is: the end of its path at the relay. None: Kuvo's tools.
pub const SERVER: &str = "KUVO_TOOL_SERVER";

/// Where the relay is, and this session's key.
#[derive(Clone)]
pub struct Relay {
    at: At,
    key: String,
    /// The longest one tool may take.
    timeout: Duration,
    server: Option<String>,
    unreached: Arc<Mutex<Unreached>>,
}

/// Why the relay wasn't reached the last time it was tried. Nothing once it is.
#[derive(Default)]
struct Unreached {
    why: Option<String>,
    /// Waiting for it doesn't help.
    known: bool,
    /// Since when this program isn't allowed to.
    refused: Option<Instant>,
}

#[derive(Clone)]
enum At {
    Socket(Endpoint),
    /// COMPAT(2027-03-26): What releases up to beta 104 gave an agent: one kept through an update may
    /// still start this program with it. Goes when no supported predecessor's agent can remain.
    Address { host: String, path: String },
}

impl Relay {
    pub fn socket(path: &Path, key: String, timeout: Duration) -> io::Result<Self> {
        Ok(Self { at: At::Socket(Endpoint::told(path, Channel::Tools)?), key, timeout, server: None, unreached: Arc::default() })
    }

    pub fn address(url: &str, key: String, timeout: Duration) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "KUVO_TOOL_RELAY isn't an address.");
        let url: Uri = url.parse().map_err(|_| invalid())?;
        let host = url.authority().ok_or_else(invalid)?.to_string();
        Ok(Self { at: At::Address { host, path: url.path().to_owned() }, key, timeout, server: None, unreached: Arc::default() })
    }

    /// One of the computer's servers there, by the end of its path.
    pub fn for_server(self, server: String) -> Self {
        Self { server: Some(server), ..self }
    }

    /// Kuvo knows why it can't be reached.
    pub fn with_problem(self, why: String) -> Self {
        *self.unreached() = Unreached { why: Some(why), known: true, refused: None };
        self
    }

    fn unreached(&self) -> std::sync::MutexGuard<'_, Unreached> {
        self.unreached.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Why `who` (Kuvo's tools, or a server) gave no answer.
    fn no_answer(&self, who: &str) -> String {
        match &self.unreached().why {
            Some(why) => format!("{who} can't be reached: Kuvo's private connection for them isn't open on this computer ({why})."),
            None => format!("{who} didn't answer."),
        }
    }

    /// The relay as the agent's environment gives it.
    pub fn from_env() -> io::Result<Self> {
        let read = |name: &str| {
            std::env::var(name).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, format!("{name} isn't set."))
            })
        };
        // As the bridge's forwarder reads it: a missing or bad value
        // leaves only the restart allowance.
        let timeout = Duration::from_millis(read(TIMEOUT).ok().and_then(|value| value.trim().parse().ok()).unwrap_or(0));
        let relay = match std::env::var_os(SOCKET) {
            Some(path) => Self::socket(Path::new(&path), read(KEY)?, timeout),
            None => Self::address(&read("KUVO_TOOL_RELAY")?, read(KEY)?, timeout),
        }?;
        let relay = match std::env::var(PROBLEM) {
            Ok(why) => relay.with_problem(why),
            Err(_) => relay,
        };
        Ok(match std::env::var(SERVER) {
            Ok(server) => relay.for_server(server),
            Err(_) => relay,
        })
    }

    async fn connect(&self) -> io::Result<LocalStream> {
        Ok(match &self.at {
            At::Socket(endpoint) => endpoint.connect().await?,
            At::Address { host, .. } => Box::new(tokio::net::TcpStream::connect(host).await?),
        })
    }

    fn request(&self, method: http::Method, session: Option<String>) -> http::request::Builder {
        let (host, path) = match &self.at {
            At::Socket(_) => ("kuvo", "/mcp"),
            At::Address { host, path } => (host.as_str(), path.as_str()),
        };
        let path = match &self.server {
            Some(server) => format!("{path}/{server}"),
            None => path.to_owned(),
        };
        let request = Request::builder().method(method).uri(path)
            .header(header::HOST, host)
            .header(header::AUTHORIZATION, &self.key)
            .header("X-Kuvo-Tool-Forwarder", "1");
        match session {
            Some(session) => request.header("Mcp-Session-Id", session),
            None => request,
        }
    }

    /// One request on a connection of its own, and its answer's beginning.
    async fn ask(&self, request: http::request::Builder, body: String) -> Result<Response<Incoming>, Failed> {
        let request = request.body(Full::new(Bytes::from(body))).map_err(|_| Failed::Sent)?;
        let stream = match self.connect().await {
            Ok(stream) => {
                *self.unreached() = Unreached::default();
                stream
            }
            Err(error) => {
                let mut unreached = self.unreached();
                if unreached.known {
                    return Err(Failed::Known);
                }
                unreached.why = Some(error.to_string());
                // (A socket just being made is refused for a moment.)
                let since = (error.kind() == io::ErrorKind::PermissionDenied).then(|| unreached.refused.unwrap_or_else(Instant::now));
                unreached.refused = since;
                return Err(if since.is_some_and(|since| since.elapsed() >= REFUSED) { Failed::Known } else { Failed::Unreached });
            }
        };
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|_| Failed::Unreached)?;
        // (It ends with the answer, or once nobody waits for that.)
        tokio::spawn(connection);
        sender.send_request(request).await.map_err(|_| Failed::Sent)
    }
}

/// Why there's no answer.
enum Failed {
    /// Nobody was there: nothing was said.
    Unreached,
    /// As that, and it's known why: it isn't tried again.
    Known,
    /// It may have been heard.
    Sent,
}

fn streams(response: &Response<Incoming>) -> bool {
    response.headers().get(header::CONTENT_TYPE).and_then(|kind| kind.to_str().ok()).is_some_and(|kind| kind.starts_with("text/event-stream"))
}

/// The next piece of an answer; none once it's over.
async fn piece(answer: &mut Incoming) -> Result<Option<Bytes>, Failed> {
    loop {
        match answer.frame().await {
            Some(Ok(frame)) => if let Ok(data) = frame.into_data() { return Ok(Some(data)) },
            Some(Err(_)) => return Err(Failed::Sent),
            None => return Ok(None),
        }
    }
}

pub struct LocalTools {
    pub initialize: fn(&Value) -> Value,
    pub list: fn() -> Value,
}

struct Shared {
    local: Option<LocalTools>,
    discovery_by: OnceLock<Instant>,
    listed: AtomicBool,
    relay: Relay,
    session: Mutex<Option<String>>,
    calls: Mutex<HashMap<String, CancellationToken>>,
    output: mpsc::Sender<Value>,
    listen: watch::Sender<bool>,
    list_changed: AtomicBool,
}

/// Forward MCP from `input` to the relay until `input` closes.
pub async fn forward(
    relay: Relay,
    input: impl AsyncBufRead + Unpin,
    output: impl AsyncWrite + Unpin + Send + 'static,
) -> io::Result<()> {
    forward_with(relay, input, output, None).await
}

pub async fn forward_with(
    relay: Relay,
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
    local: Option<LocalTools>,
) -> io::Result<()> {
    let (answers, mut written) = mpsc::channel::<Value>(64);
    let writer = tokio::spawn(async move {
        while let Some(answer) = written.recv().await {
            let mut line = answer.to_string();
            line.push('\n');
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                return;
            }
        }
    });
    if relay.server.is_some() {
        let result = server::forward(relay, input, answers).await;
        writer.abort();
        return result;
    }
    let (listen, listening) = watch::channel(false);
    let shared = Arc::new(Shared {
        // Older boxes could supply a different server at their loopback address.
        local: local.filter(|_| matches!(relay.at, At::Socket(_))),
        discovery_by: OnceLock::new(),
        listed: AtomicBool::new(false),
        relay,
        session: Mutex::new(None),
        calls: Mutex::new(HashMap::new()),
        output: answers,
        listen,
        list_changed: AtomicBool::new(false),
    });
    let events = tokio::spawn(shared.clone().listen(listening));
    let result = async {
        let mut lines = input.lines();
        while let Some(line) = lines.next_line().await? {
            let shared = shared.clone();
            tokio::spawn(async move { shared.handle(line).await });
        }
        Ok(())
    }.await;
    // The agent closed its end: as the bridge's forwarder, it ends now.
    drop(shared);
    events.abort();
    writer.abort();
    result
}

/// What the agent's request is called by (`id`), as a key.
fn key_of(id: &Value) -> String {
    id.to_string()
}

impl Shared {
    async fn handle(self: Arc<Self>, line: String) {
        let Ok(Value::Object(mut message)) = serde_json::from_str::<Value>(&line) else {
            if serde_json::from_str::<Value>(&line).is_err() {
                let _ = self
                    .output
                    .send(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}))
                    .await;
            }
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let id = message.get("id").cloned().filter(|id| !id.is_null());
        let Some(id) = id else {
            match method.as_deref() {
                Some("notifications/initialized") => {
                    let _ = self.send(line, Some(NOTIFY_WAIT), None).await;
                    if self.list_changed.load(Ordering::Acquire) {
                        self.listen.send_replace(true);
                    }
                }
                Some("notifications/cancelled") => {
                    let Some(call) = message
                        .get("params")
                        .and_then(|params| params.get("requestId"))
                        .filter(|id| !id.is_null())
                    else {
                        return;
                    };
                    let token = self
                        .calls
                        .lock()
                        .expect("the call table is never poisoned")
                        .get(&key_of(call))
                        .cloned();
                    if let Some(token) = token {
                        token.cancel();
                        let _ = self.send(line, Some(NOTIFY_WAIT), None).await;
                    }
                }
                _ => {}
            }
            return;
        };
        let cancel = CancellationToken::new();
        self.calls
            .lock()
            .expect("the call table is never poisoned")
            .insert(key_of(&id), cancel.clone());
        let tool_call = method.as_deref() == Some("tools/call");
        // (By the tool it runs: a browser call through call_tool is a browser call.)
        let name = message
            .get("params")
            .and_then(kuvo_store::own_tools::runs)
            .map(str::to_owned);
        // (You may take hours to answer what it asks.)
        let waits = name.as_deref() == Some(kuvo_store::own_tools::WEIGH);
        let replay = !tool_call || name.is_some_and(|name| {
            !name.starts_with("browser_") && !name.starts_with("integration_")
        });
        if tool_call {
            add_operation(&mut message);
        }
        let initialize = method.as_deref() == Some("initialize");
        let listing = method.as_deref() == Some("tools/list");
        let message = Value::Object(message);
        let body = message.to_string();
        let deadline = Instant::now() + self.relay.timeout + RETRY_FOR;
        let call = self.call(&body, replay, initialize);
        tokio::pin!(call);
        let mut provisional = false;
        // One allowance for the entire handshake. Some clients probe
        // server/discover before sending initialize and tools/list.
        let local = self.local.as_ref().filter(|_| !self.listed.load(Ordering::Acquire)
            && (initialize || listing || method.as_deref() == Some("server/discover")));
        let discovery_by = local.map(|_| *self.discovery_by.get_or_init(|| Instant::now() + DISCOVERY));
        let outcome = tokio::select! {
            outcome = &mut call => Some(outcome),
            () = cancel.cancelled() => None,
            () = tokio::time::sleep_until(deadline), if !waits => Some(Err(self.relay.no_answer(TOOLS))),
            () = tokio::time::sleep_until(discovery_by.unwrap_or(deadline)), if local.is_some() => {
                let local = local.expect("local tools offered");
                let answer = if initialize {
                    // The connection name scopes cancellation, not authentication.
                    self.session.lock().expect("the session is never poisoned")
                        .get_or_insert_with(kuvo_store::age::operation);
                    json!({"jsonrpc":"2.0","id":id,"result":(local.initialize)(&message["params"])})
                } else if listing {
                    provisional = true;
                    json!({"jsonrpc":"2.0","id":id,"result":(local.list)()})
                } else {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method server/discover"}})
                };
                Some(Ok(answer))
            }
        };
        self.calls
            .lock()
            .expect("the call table is never poisoned")
            .remove(&key_of(&id));
        let answer = match outcome {
            // Cancelled: the agent no longer waits for it.
            None => return,
            Some(Ok(answer)) => answer,
            Some(Err(message)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":message}})
            }
        };
        if initialize {
            self.list_changed.store(
                answer["result"]["capabilities"]["tools"]["listChanged"] == true,
                Ordering::Release,
            );
        }
        if listing && answer["result"]["tools"].is_array() {
            self.listed.store(true, Ordering::Release);
        }
        if self.output.send(answer).await.is_err() { return; }
        // The stream may already have sent its opening notice before this
        // list was ready. Finish only this read, never a call, and tell the
        // client to ask for the current list on this same connection.
        if provisional && self.list_changed.load(Ordering::Acquire)
            && let Ok(Ok(reply)) = tokio::time::timeout_at(deadline, call).await
            && reply["result"]["tools"].is_array()
        {
            let _ = self.output.send(json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})).await;
        }
    }

    /// A relay that advertises a changing tool list has a separate server-event
    /// stream. Keep it open independently of requests (including while an agent
    /// is thinking); reconnect after a resident update.
    async fn listen(self: Arc<Self>, mut listening: watch::Receiver<bool>) {
        while !*listening.borrow_and_update() {
            if listening.changed().await.is_err() {
                return;
            }
        }
        loop {
            let session = self.session.lock().expect("the session is never poisoned").clone();
            let request = self.relay.request(http::Method::GET, session).header(header::ACCEPT, "text/event-stream");
            if let Ok(response) = self.relay.ask(request, String::new()).await
                && response.status().is_success()
                && streams(&response)
            {
                let mut chunks = response.into_body();
                let mut pending = Vec::new();
                while let Ok(Some(chunk)) = piece(&mut chunks).await {
                    pending.extend_from_slice(&chunk);
                    while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        let Some(data) = line.strip_prefix(b"data:") else { continue };
                        let Ok(value) = serde_json::from_slice::<Value>(data) else { continue };
                        if value["method"] == "notifications/tools/list_changed"
                            && value.get("id").is_none()
                            && self.output.send(value).await.is_err()
                        {
                            return;
                        }
                    }
                    // This private relay sends only small, single-line notifications.
                    if pending.len() > 64 * 1024 {
                        break;
                    }
                }
            }
            sleep(Duration::from_secs(2)).await;
        }
    }

    async fn call(&self, body: &str, replay: bool, initialize: bool) -> Result<Value, String> {
        let mut retry_by: Option<Instant> = None;
        loop {
            match self.send(body.to_owned(), None, Some(initialize)).await {
                Ok((status, answer)) if status != 502 && status != 503 => {
                    let Some(answer) = answer else {
                        return Err(format!("Kuvo's tools said HTTP {status}."));
                    };
                    let restarting = truthy(&answer["error"]["data"]["kuvoRelayRestart"]);
                    if !restarting || !replay {
                        return Ok(answer);
                    }
                }
                Ok((status, _)) => {
                    if status == 502 && !replay {
                        break;
                    }
                }
                Err(Failed::Known) => break,
                Err(Failed::Sent) if !replay => break,
                Err(_) => {}
            }
            let by = *retry_by.get_or_insert_with(|| Instant::now() + RETRY_FOR);
            if Instant::now() >= by {
                break;
            }
            sleep(Duration::from_millis(200)).await;
        }
        Err(self.relay.no_answer(TOOLS))
    }

    /// POST one message. Answers its status and, for a success, its JSON.
    async fn send(
        &self,
        body: String,
        wait: Option<Duration>,
        initialize: Option<bool>,
    ) -> Result<(u16, Option<Value>), Failed> {
        let browser_progress = serde_json::from_str::<Value>(&body).is_ok_and(|message| {
            message["method"] == "tools/call"
                && kuvo_store::own_tools::runs(&message["params"]).is_some_and(|name| name.starts_with("browser_"))
                && !message["params"]["_meta"]["progressToken"].is_null()
        });
        let session = self
            .session
            .lock()
            .expect("the session is never poisoned")
            .clone();
        let mut request = self.relay.request(http::Method::POST, session).header(header::CONTENT_TYPE, "application/json");
        if browser_progress {
            request = request.header(header::ACCEPT, "application/json, text/event-stream");
        }
        let asked = self.relay.ask(request, body);
        let response = match wait {
            Some(wait) => tokio::time::timeout(wait, asked).await.map_err(|_| Failed::Sent)??,
            None => asked.await?,
        };
        let status = response.status();
        if !status.is_success() || initialize.is_none() {
            return Ok((status.as_u16(), None));
        }
        if initialize == Some(true)
            && let Some(session) = response.headers().get("mcp-session-id")
        {
            *self.session.lock().expect("the session is never poisoned") =
                session.to_str().ok().map(str::to_owned);
        }
        if streams(&response) {
            let mut chunks = response.into_body();
            let mut pending = Vec::new();
            while let Some(chunk) = piece(&mut chunks).await? {
                pending.extend_from_slice(&chunk);
                while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    let Some(data) = line.strip_prefix(b"data: ") else { continue; };
                    let Ok(value) = serde_json::from_slice::<Value>(data) else { continue; };
                    if value.get("id").is_some() {
                        return Ok((status.as_u16(), Some(value)));
                    }
                    let _ = self.output.send(value).await;
                }
            }
            return Ok((status.as_u16(), None));
        }
        let answer = response.into_body().collect().await.map_err(|_| Failed::Sent)?.to_bytes();
        let answer = serde_json::from_slice(&answer).map_err(|_| Failed::Sent)?;
        Ok((status.as_u16(), Some(answer)))
    }
}

/// A tool call gets an identity of its own, the same each time it's sent.
fn add_operation(message: &mut Map<String, Value>) {
    let params = message
        .entry("params")
        .or_insert_with(|| Value::Object(Map::new()));
    if !params.is_object() {
        *params = Value::Object(Map::new());
    }
    let params = params.as_object_mut().expect("params are an object");
    let meta = params
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    if !meta.is_object() {
        *meta = Value::Object(Map::new());
    }
    meta.as_object_mut()
        .expect("_meta is an object")
        .insert("kuvo.operation".into(), kuvo_store::age::operation().into());
}

/// Whether a JSON value counts as set, as the relay's JavaScript reads it.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancellation_without_a_request_id_is_ignored() {
        let (output, mut answers) = mpsc::channel(1);
        let waiting = CancellationToken::new();
        let shared = Arc::new(Shared {
            local: None,
            discovery_by: OnceLock::new(),
            listed: AtomicBool::new(false),
            relay: Relay::address("http://127.0.0.1:0", "fixture".into(), Duration::from_secs(1)).unwrap(),
            session: Mutex::new(None),
            calls: Mutex::new(HashMap::from([(key_of(&json!(1)), waiting.clone())])),
            output,
            listen: watch::channel(false).0,
            list_changed: AtomicBool::new(false),
        });
        // Execute the actual notification handler so a detached task panic
        // cannot be mistaken for a successful ignored notification.
        for notice in [
            json!({"jsonrpc":"2.0","method":"notifications/cancelled"}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":null}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}),
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":null}}),
        ] {
            shared.clone().handle(notice.to_string()).await;
            assert!(!waiting.is_cancelled());
            assert!(answers.try_recv().is_err());
        }
    }
}
