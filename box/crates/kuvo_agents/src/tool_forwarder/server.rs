//! One of the computer's MCP servers, for an agent that starts a program for it: what the agent says
//! goes to the relay as MCP's own HTTP does, and what the server says comes back, all of it, both
//! ways.
//!
//! Kuvo restarting (an update) ends a connection, not the agent's server. It's connected again with
//! what the agent said first, and what nobody heard is said then. A call that may have been heard
//! isn't made again: the agent is told.

use super::{Failed, NOTIFY_WAIT, RETRY_FOR, Relay, key_of, piece, streams};
use http::{HeaderMap, Method, Response, header, request::Builder};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt},
    sync::{OwnedMutexGuard, mpsc},
    task::AbortHandle,
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

const AGAIN: Duration = Duration::from_millis(200);
/// How long until a server's own stream is opened again once it ended.
const LISTEN_AGAIN: Duration = Duration::from_secs(2);
/// How long letting the server go may take once the agent closed its end.
const LEAVE: Duration = Duration::from_secs(2);
/// How often one request may find its connection gone.
const CONNECTIONS: usize = 3;
/// What this program's own start of a server is called by, after a restart.
const AGAIN_ID: &str = "kuvo-again";

/// The server as it's connected to now.
#[derive(Clone, Default)]
struct Connection {
    /// Which one: each is another.
    nth: u64,
    session: Option<String>,
    protocol: Option<String>,
}

struct Server {
    relay: Relay,
    output: mpsc::Sender<Value>,
    /// What the agent started it with.
    start: Mutex<Option<Value>>,
    connection: Mutex<Connection>,
    /// Held while it's connected to: whatever is said next waits.
    connecting: Arc<tokio::sync::Mutex<()>>,
    calls: Mutex<HashMap<String, CancellationToken>>,
    listening: Mutex<Option<AbortHandle>>,
}

/// An answer's status, and what it says of the request, if it does.
struct Answered {
    status: u16,
    session: Option<String>,
    answer: Option<Value>,
}

pub(super) async fn forward(relay: Relay, input: impl AsyncBufRead + Unpin, output: mpsc::Sender<Value>) -> io::Result<()> {
    let server = Arc::new(Server {
        relay,
        output,
        start: Mutex::default(),
        connection: Mutex::default(),
        connecting: Arc::default(),
        calls: Mutex::default(),
        listening: Mutex::default(),
    });
    let mut lines = input.lines();
    let read = async {
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(Value::Array(all)) => for message in all { server.take(message).await },
                Ok(message) => server.take(message).await,
                Err(_) => server.say(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})).await,
            }
        }
        Ok(())
    }
    .await;
    server.leave().await;
    read
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failure(id: &Value, why: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":why}})
}

const SERVER: &str = "This server";

impl Server {
    async fn say(&self, message: Value) {
        let _ = self.output.send(message).await;
    }

    fn connection(&self) -> Connection {
        held(&self.connection).clone()
    }

    /// One message of the agent's, in the order it said them: its start and its requests are
    /// answered on their own, so it can say more meanwhile.
    async fn take(self: &Arc<Self>, message: Value) {
        let server = self.clone();
        let asks = message["method"].is_string() && !message["id"].is_null();
        if message["method"] == "initialize" && asks {
            let connecting = self.connecting.clone().lock_owned().await;
            tokio::spawn(async move { server.start(message, connecting).await });
        } else if asks {
            let cancel = CancellationToken::new();
            held(&self.calls).insert(key_of(&message["id"]), cancel.clone());
            tokio::spawn(async move { server.request(message, cancel).await });
        } else {
            self.tell(message).await;
        }
    }

    async fn start(self: Arc<Self>, message: Value, _connecting: OwnedMutexGuard<()>) {
        *held(&self.start) = Some(message.clone());
        let answer = self.connect(&message).await.unwrap_or_else(|why| failure(&message["id"], &why));
        self.say(answer).await;
    }

    /// Connects to it with `start`: its answer to that.
    async fn connect(&self, start: &Value) -> Result<Value, String> {
        let until = Instant::now() + self.relay.timeout + RETRY_FOR;
        let mut unanswered = None;
        loop {
            let asked = tokio::time::timeout_at(until, self.exchange(&Connection::default(), start)).await;
            match asked.map_err(|_| self.relay.no_answer(SERVER))? {
                Ok(Answered { session, answer: Some(answer), .. }) => {
                    if answer.get("error").is_none() {
                        let mut connection = held(&self.connection);
                        *connection = Connection {
                            nth: connection.nth + 1,
                            session,
                            protocol: answer["result"]["protocolVersion"].as_str().map(str::to_owned),
                        };
                    }
                    return Ok(answer);
                }
                Ok(Answered { status, .. }) if status != 502 && status != 503 => {
                    return Err(format!("This server couldn't start (HTTP {status})."));
                }
                Err(Failed::Known) => return Err(self.relay.no_answer(SERVER)),
                _ => {}
            }
            // (Starting it twice is no harm: one nobody is connected to is let go of.)
            if Instant::now() >= *unanswered.get_or_insert_with(|| Instant::now() + RETRY_FOR) {
                return Err(self.relay.no_answer(SERVER));
            }
            sleep(AGAIN).await;
        }
    }

    /// Connects to it again where `gone` is no more, as the agent did.
    async fn connect_again(self: &Arc<Self>, gone: &Connection) -> Result<(), String> {
        let _connecting = self.connecting.lock().await;
        if self.connection().nth != gone.nth {
            return Ok(());
        }
        let Some(mut start) = held(&self.start).clone() else { return Err("This server hasn't been started.".into()) };
        start["id"] = AGAIN_ID.into();
        let answer = self.connect(&start).await?;
        if let Some(error) = answer.get("error") {
            return Err(error["message"].as_str().unwrap_or("This server couldn't start again.").to_owned());
        }
        self.pass(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
        self.listen();
        Ok(())
    }

    async fn request(self: Arc<Self>, message: Value, cancel: CancellationToken) {
        let id = message["id"].clone();
        let answer = tokio::select! {
            answer = self.ask(&message) => Some(answer),
            // (The agent no longer waits for it.)
            () = cancel.cancelled() => None,
            () = sleep(self.relay.timeout + RETRY_FOR) => Some(Err(self.relay.no_answer(SERVER))),
        };
        held(&self.calls).remove(&key_of(&id));
        if let Some(answer) = answer {
            self.say(answer.unwrap_or_else(|why| failure(&id, &why))).await;
        }
    }

    async fn ask(self: &Arc<Self>, message: &Value) -> Result<Value, String> {
        let call = message["method"] == "tools/call";
        let (mut until, mut gone) = (None, 0);
        loop {
            drop(self.connecting.lock().await);
            let connection = self.connection();
            match self.exchange(&connection, message).await {
                // (404 says that its session is over and nothing was done, whatever else the answer
                // says. A refusal the new session gives as well is its answer.)
                Ok(Answered { status: 404, answer, .. })
                    if connection.session.is_some()
                        && answer.as_ref().is_none_or(|answer| answer.get("result").is_none())
                        && gone < if answer.is_some() { 1 } else { CONNECTIONS } =>
                {
                    gone += 1;
                    self.connect_again(&connection).await?;
                    continue;
                }
                Ok(Answered { answer: Some(answer), .. }) => return Ok(answer),
                Ok(Answered { status: 503, .. }) | Err(Failed::Unreached) => {}
                Ok(Answered { status, .. }) => return Err(format!("This server didn't answer (HTTP {status}).")),
                Err(Failed::Sent) if call => {
                    return Err("Kuvo restarted before this call was answered. It may have been done: check before you make it again.".into());
                }
                Err(Failed::Known) => return Err(self.relay.no_answer(SERVER)),
                Err(Failed::Sent) => {}
            }
            if Instant::now() >= *until.get_or_insert_with(|| Instant::now() + RETRY_FOR) {
                return Err(self.relay.no_answer(SERVER));
            }
            sleep(AGAIN).await;
        }
    }

    /// What needs no answer: a notification, or the agent's own answer to the server.
    async fn tell(self: &Arc<Self>, message: Value) {
        if message["method"] == "notifications/cancelled"
            && let Some(call) = held(&self.calls).get(&key_of(&message["params"]["requestId"]))
        {
            call.cancel();
        }
        drop(self.connecting.lock().await);
        self.pass(&message).await;
        if message["method"] == "notifications/initialized" {
            self.listen();
        }
    }

    async fn pass(&self, message: &Value) {
        let _ = tokio::time::timeout(NOTIFY_WAIT, self.exchange(&self.connection(), message)).await;
    }

    fn request_on(&self, method: Method, connection: &Connection) -> Builder {
        let request = self.relay.request(method, connection.session.clone());
        match &connection.protocol {
            Some(protocol) => request.header("MCP-Protocol-Version", protocol),
            None => request,
        }
    }

    /// Says `message` and hands on what comes back, up to its answer.
    async fn exchange(&self, connection: &Connection, message: &Value) -> Result<Answered, Failed> {
        let request = self.request_on(Method::POST, connection)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream");
        let response = self.relay.ask(request, message.to_string()).await?;
        let status = response.status().as_u16();
        let session = text_of(response.headers(), "mcp-session-id");
        let id = message.get("id").filter(|id| !id.is_null() && message["method"].is_string());
        let answer = match id {
            // (Nothing else a 404 says is the agent's, and cut off or left open it's still one.)
            Some(id) if status == 404 => tokio::time::timeout(NOTIFY_WAIT, refusal(response, id)).await.unwrap_or_default(),
            Some(id) if streams(&response) => self.follow(connection, response, id).await?,
            Some(id) => {
                let said = response.into_body().collect().await.map_err(|_| Failed::Sent)?.to_bytes();
                let mut answer = None;
                for message in all_of(serde_json::from_slice(&said).unwrap_or_default()) {
                    if answers(&message, id) { answer = Some(message) } else { self.say(message).await }
                }
                answer
            }
            None => None,
        };
        Ok(Answered { status, session, answer })
    }

    /// Hands on a stream's messages up to the answer to `id`. One cut off goes on where it was, if
    /// the server keeps its place.
    async fn follow(&self, connection: &Connection, response: Response<Incoming>, id: &Value) -> Result<Option<Value>, Failed> {
        let mut events = Events::default();
        let mut body = Some(response.into_body());
        let mut until = None;
        loop {
            while let Some(open) = &mut body {
                let chunk = match piece(open).await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) if events.last.is_none() => return Ok(None),
                    Err(failed) if events.last.is_none() => return Err(failed),
                    _ => break,
                };
                until = None;
                for message in events.take(&chunk) {
                    if answers(&message, id) {
                        return Ok(Some(message));
                    }
                    self.say(message).await;
                }
            }
            if Instant::now() >= *until.get_or_insert_with(|| Instant::now() + RETRY_FOR) {
                return Err(Failed::Sent);
            }
            sleep(AGAIN).await;
            body = match self.stream(connection, events.last.as_deref()).await {
                Ok(response) if streams(&response) && response.status().is_success() => {
                    events.cut();
                    Some(response.into_body())
                }
                Ok(response) if response.status() != 503 => return Err(Failed::Sent),
                _ => None,
            };
        }
    }

    async fn stream(&self, connection: &Connection, after: Option<&str>) -> Result<Response<Incoming>, Failed> {
        let mut request = self.request_on(Method::GET, connection).header(header::ACCEPT, "text/event-stream");
        if let Some(after) = after {
            request = request.header("Last-Event-ID", after);
        }
        self.relay.ask(request, String::new()).await
    }

    /// Follows what the server says by itself, on the connection there is now.
    fn listen(self: &Arc<Self>) {
        let (server, connection) = (self.clone(), self.connection());
        let following = tokio::spawn(async move {
            let mut events = Events::default();
            loop {
                match server.stream(&connection, events.last.as_deref()).await {
                    Ok(response) if streams(&response) && response.status().is_success() => {
                        events.cut();
                        let mut body = response.into_body();
                        while let Ok(Some(chunk)) = piece(&mut body).await {
                            for message in events.take(&chunk) {
                                server.say(message).await;
                            }
                        }
                    }
                    // (It has no such stream, or this connection is no more.)
                    Ok(response) if response.status() != 503 => return,
                    _ => {}
                }
                sleep(LISTEN_AGAIN).await;
            }
        });
        if let Some(before) = held(&self.listening).replace(following.abort_handle()) {
            before.abort();
        }
    }

    /// The agent closed its end: the server is let go of.
    async fn leave(&self) {
        if let Some(listening) = held(&self.listening).take() {
            listening.abort();
        }
        let connection = self.connection();
        if connection.session.is_some() {
            let _ = tokio::time::timeout(LEAVE, self.relay.ask(self.request_on(Method::DELETE, &connection), String::new())).await;
        }
    }
}

/// What a refused request's answer says to `id` itself, if anything.
async fn refusal(response: Response<Incoming>, id: &Value) -> Option<Value> {
    let answer = |said: Vec<Value>| said.into_iter().find(|message| answers(message, id));
    if !streams(&response) {
        return answer(all_of(serde_json::from_slice(&response.into_body().collect().await.ok()?.to_bytes()).ok()?));
    }
    let (mut events, mut body) = (Events::default(), response.into_body());
    while let Ok(Some(chunk)) = piece(&mut body).await {
        if let Some(answer) = answer(events.take(&chunk)) {
            return Some(answer);
        }
    }
    None
}

fn text_of(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(str::to_owned)
}

fn all_of(said: Value) -> Vec<Value> {
    match said {
        Value::Array(all) => all,
        Value::Object(_) => vec![said],
        _ => Vec::new(),
    }
}

/// Whether `message` answers the request `id`: a server's own request can have the same one.
fn answers(message: &Value, id: &Value) -> bool {
    message.get("method").is_none() && message.get("id") == Some(id)
}

/// An event stream's messages, read as they come.
#[derive(Default)]
struct Events {
    pending: Vec<u8>,
    /// How much of `pending` has no line's end.
    looked: usize,
    data: String,
    /// The last one's name: where the stream goes on after a cut.
    last: Option<String>,
    named: Option<String>,
}

impl Events {
    /// The stream is another: an event cut off halfway comes again whole.
    fn cut(&mut self) {
        *self = Self { last: self.last.take(), ..Self::default() };
    }

    fn take(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.pending.extend_from_slice(chunk);
        let mut messages = Vec::new();
        let mut from = 0;
        while let Some(end) = self.pending[self.looked..].iter().position(|byte| *byte == b'\n') {
            let end = self.looked + end;
            let line = String::from_utf8_lossy(&self.pending[from..end]).into_owned();
            self.line(line.trim_end_matches('\r'), &mut messages);
            from = end + 1;
            self.looked = from;
        }
        self.pending.drain(..from);
        self.looked = self.pending.len();
        messages
    }

    fn line(&mut self, line: &str, messages: &mut Vec<Value>) {
        if line.is_empty() {
            if let Some(named) = self.named.take() {
                self.last = Some(named);
            }
            messages.extend(all_of(serde_json::from_str(&std::mem::take(&mut self.data)).unwrap_or_default()));
            return;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            "id" => self.named = Some(value.to_owned()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read_whole_however_they_are_cut() {
        let stream = "id: 1\ndata: {\"id\":7,\ndata: \"result\":{}}\n\n: still here\n\nevent: message\r\ndata:{\"method\":\"é\"}\r\n\r\n";
        for size in 1..stream.len() {
            let mut events = Events::default();
            let messages = stream.as_bytes().chunks(size).flat_map(|chunk| events.take(chunk)).collect::<Vec<_>>();
            assert_eq!(messages, [json!({"id":7,"result":{}}), json!({"method":"é"})], "in pieces of {size}");
            assert_eq!(events.last.as_deref(), Some("1"));
        }
    }

    #[test]
    fn a_servers_own_request_is_no_answer() {
        assert!(answers(&json!({"id":1,"result":{}}), &json!(1)));
        assert!(!answers(&json!({"id":1,"method":"sampling/createMessage"}), &json!(1)));
        assert!(!answers(&json!({"id":2,"result":{}}), &json!(1)));
    }
}
