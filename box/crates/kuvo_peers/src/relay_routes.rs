//! Authenticated relay sessions use the same dispatcher as HTTP and addressed SSH: requests, and
//! sockets (PROTOCOL.md, "Sockets") opened through the dispatcher's one socket entry, as the box's
//! own server opens them, so every socket route reaches this computer from your others.

use std::collections::HashMap;
use std::future::Future;

use http::StatusCode;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use http_body_util::BodyExt;
use kuvo_protocol::version::{ROUTE_VERSION, ROUTE_VERSION_HEADER};
use kuvo_server::socket::{Message as Ws, Socket};
use kuvo_server::{
    Caller, DispatchRequest, Dispatcher, Pairing, Refusal, Reply, Transport, ssh::Pairings,
};
use kuvo_wire::frames;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    devices::Devices,
    relay,
    session::{self, Id, Message},
};

const MAX_REQUESTS: usize = 64;
const CHUNK: usize = 48_000;
const TOO_MANY: &str =
    "Too much is open on this computer from here. Close something and try again.";

#[derive(Default)]
pub(crate) struct Routes {
    sessions: HashMap<Id, Session>,
    jobs: JoinSet<()>,
}

impl Drop for Routes {
    fn drop(&mut self) {
        for session in self.sessions.values() {
            session.cancel.cancel();
        }
    }
}

struct Session {
    grant: Pairing,
    cancel: CancellationToken,
    requests: HashMap<u64, Request>,
}

enum Request {
    Reading(Box<Pending>),
    Running(CancellationToken),
    /// A socket: what the client sends on it goes to the task that owns it. Dropped (the client
    /// closed or cancelled it), the task closes the socket.
    Socket(mpsc::UnboundedSender<Ws>, CancellationToken),
}

impl Request {
    fn ended(&self) -> bool {
        match self {
            Request::Reading(_) => false,
            Request::Running(cancel) | Request::Socket(_, cancel) => cancel.is_cancelled(),
        }
    }
}

struct Pending {
    request: DispatchRequest,
    body: Vec<u8>,
}

#[derive(Deserialize)]
struct Head {
    id: u64,
    #[serde(flatten)]
    request: Input,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Input {
    Req {
        #[serde(rename = "m", default = "get")]
        method: String,
        #[serde(rename = "p")]
        path: String,
        #[serde(rename = "h", default)]
        headers: HashMap<String, String>,
        end: Option<bool>,
    },
    Data {
        #[serde(rename = "h", default)]
        headers: HashMap<String, String>,
        end: Option<bool>,
    },
    Cancel,
}

/// Why a request isn't taken, whatever it asks.
fn refused(head: &Input, starting: bool, full: bool) -> Option<Refusal> {
    let Input::Req { method, headers, .. } = head else { return None };
    let busy = |why| Some(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, why));
    if starting {
        return busy("Kuvo is still starting. Try again in a moment.");
    }
    if full {
        return busy(TOO_MANY);
    }
    let readable = Method::from_bytes(method.as_bytes()).is_ok()
        && headers.iter().all(|(name, value)| HeaderName::from_bytes(name.as_bytes()).is_ok() && HeaderValue::from_str(value).is_ok());
    (!readable).then(unreadable)
}

fn unreadable() -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, "This computer can’t read that request.")
}

/// Whether a request asks for a socket (`upgrade: websocket`).
fn upgrades(headers: &HeaderMap) -> bool {
    headers
        .get(http::header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

/// A socket's message, as a `data` message carries it: binary where its head says so.
fn socket_message(headers: &HashMap<String, String>, body: Vec<u8>) -> Ws {
    if headers.get("type").is_some_and(|kind| kind == "binary") {
        Ws::Binary(body.into())
    } else {
        Ws::Text(String::from_utf8_lossy(&body).into_owned().into())
    }
}

fn get() -> String {
    "GET".into()
}

impl Routes {
    pub(crate) fn event(
        &mut self,
        event: session::Event,
        relay: &relay::Sender,
        dispatcher: Option<&Dispatcher>,
        devices: Option<&Devices>,
    ) {
        while self.jobs.try_join_next().is_some() {}
        match event {
            session::Event::Accepted(id, device) => {
                let Some(devices) = devices.cloned() else {
                    return;
                };
                let key = device.key;
                let grant = device.grant;
                let paired =
                    Pairing::verified(key, grant.clone(), device.hello.name, true, move || {
                        devices
                            .paired(&key)
                            .is_some_and(|current| current.id == grant)
                    });
                if let Some(old) = self.sessions.insert(
                    id,
                    Session {
                        grant: paired,
                        cancel: CancellationToken::new(),
                        requests: HashMap::new(),
                    },
                ) {
                    old.cancel.cancel();
                }
            }
            session::Event::Ended(id) => {
                if let Some(session) = self.sessions.remove(&id) {
                    session.cancel.cancel();
                }
            }
            session::Event::Message(id, message) => {
                self.message(id, message, relay, dispatcher);
            }
            _ => {}
        }
    }

    async fn job_result(&mut self) {
        let _ = self.jobs.join_next().await;
    }

    fn message(
        &mut self,
        id: Id,
        message: Message,
        relay: &relay::Sender,
        dispatcher: Option<&Dispatcher>,
    ) {
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        session.requests.retain(|_, request| !request.ended());
        let (starts, asked) = (message.head["t"] == "req", message.head["id"].as_u64());
        let Ok(head) = serde_json::from_value::<Head>(message.head) else {
            // (One that's running, or not known here, has its own answer or none to give.)
            if let Some(request) = asked
                && match session.requests.get(&request) {
                    Some(Request::Reading(_)) => session.requests.remove(&request).is_some(),
                    Some(_) => false,
                    None => starts,
                }
            {
                refuse(&mut self.jobs, session, id, request, unreadable(), relay);
            }
            return;
        };
        if matches!(head.request, Input::Cancel) {
            if let Some(Request::Running(cancel) | Request::Socket(_, cancel)) =
                session.requests.remove(&head.id)
            {
                cancel.cancel();
            }
            return;
        }
        // The relay can already answer pings while the resident is registering its
        // routes. Dropping a request then leaves the client waiting on a healthy link
        // forever. Refuse it once, on its head, just as when the session is full.
        if matches!(head.request, Input::Req { .. }) {
            if session.requests.contains_key(&head.id) {
                return;
            }
            if let Some(refusal) = refused(&head.request, dispatcher.is_none(), session.requests.len() >= MAX_REQUESTS) {
                refuse(&mut self.jobs, session, id, head.id, refusal, relay);
                return;
            }
        }
        let Some(dispatcher) = dispatcher else { return };
        let request = match head.request {
            Input::Req {
                method,
                path,
                headers,
                end,
            } => {
                let Ok(method) = Method::from_bytes(method.as_bytes()) else {
                    return;
                };
                let mut map = HeaderMap::new();
                for (name, value) in headers {
                    let (Ok(name), Ok(value)) = (
                        HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_str(&value),
                    ) else {
                        return;
                    };
                    map.append(name, value);
                }
                let socket = upgrades(&map);
                let request = DispatchRequest {
                    method,
                    path,
                    headers: map,
                    body: Default::default(),
                    caller: Caller::Paired {
                        transport: Transport::Relay,
                        pairing: session.grant.clone(),
                    },
                };
                if socket {
                    // (Its body, which a socket's request never has, is refused with it.)
                    let request = DispatchRequest {
                        body: message.body.into(),
                        ..request
                    };
                    let (typed, from_client) = mpsc::unbounded_channel();
                    let cancel = session.cancel.child_token();
                    let opened = open(
                        id,
                        head.id,
                        request,
                        dispatcher.clone(),
                        relay.clone(),
                        cancel.clone(),
                        from_client,
                    );
                    spawn(&mut self.jobs, cancel.clone(), opened);
                    session
                        .requests
                        .insert(head.id, Request::Socket(typed, cancel));
                    return;
                }
                if end == Some(false) {
                    session.requests.insert(
                        head.id,
                        Request::Reading(Box::new(Pending {
                            request,
                            body: message.body,
                        })),
                    );
                    return;
                }
                DispatchRequest {
                    body: message.body.into(),
                    ..request
                }
            }
            Input::Data { headers, end } => {
                if let Some(Request::Socket(typed, _)) = session.requests.get(&head.id) {
                    if !message.body.is_empty() {
                        let _ = typed.send(socket_message(&headers, message.body));
                    }
                    if end == Some(true) {
                        // (Its sender gone, its task closes it on the box's side.)
                        session.requests.remove(&head.id);
                    }
                    return;
                }
                if !matches!(session.requests.get(&head.id), Some(Request::Reading(_))) {
                    return;
                }
                let Some(Request::Reading(mut request)) = session.requests.remove(&head.id) else {
                    return;
                };
                // (The rest of it finds no request here, and is let go.)
                if request.body.len() + message.body.len() > frames::MAX_REQUEST {
                    let files = (frames::MAX_REQUEST / 4 * 3) >> 20;
                    let refusal = Refusal::new(StatusCode::PAYLOAD_TOO_LARGE, format!("This is too big to send to another computer at once (about {files} MB of files at most). Attach fewer or smaller files."));
                    refuse(&mut self.jobs, session, id, head.id, refusal, relay);
                    return;
                }
                request.body.extend_from_slice(&message.body);
                if end != Some(true) {
                    session.requests.insert(head.id, Request::Reading(request));
                    return;
                }
                DispatchRequest {
                    body: request.body.into(),
                    ..request.request
                }
            }
            Input::Cancel => unreachable!(),
        };
        let cancel = session.cancel.child_token();
        let running = run(
            id,
            head.id,
            request,
            dispatcher.clone(),
            relay.clone(),
            cancel.clone(),
        );
        spawn(&mut self.jobs, cancel.clone(), running);
        session.requests.insert(head.id, Request::Running(cancel));
    }

    pub(crate) async fn reap(&mut self) {
        if self.jobs.is_empty() {
            std::future::pending::<()>().await;
        }
        self.job_result().await;
    }
}

/// Runs `job` until it ends or `cancel` is, which it marks once it's over.
fn spawn(
    jobs: &mut JoinSet<()>,
    cancel: CancellationToken,
    job: impl Future<Output = ()> + Send + 'static,
) {
    jobs.spawn(async move {
        let _guard = cancel.clone().drop_guard();
        tokio::select! {
            () = job => {}
            () = cancel.cancelled() => {}
        }
    });
}

/// Answers a request that isn't taken. One left without an answer would be waited for as long as
/// this computer is there.
fn refuse(jobs: &mut JoinSet<()>, session: &Session, id: Id, request: u64, refusal: Refusal, relay: &relay::Sender) {
    let relay = relay.clone();
    let mut reply = refusal.reply();
    reply.headers.insert(ROUTE_VERSION_HEADER, HeaderValue::from_static(ROUTE_VERSION));
    spawn(jobs, session.cancel.child_token(), async move {
        answer(id, request, reply, &relay).await;
    });
}

async fn run(
    id: Id,
    request_id: u64,
    request: DispatchRequest,
    dispatcher: Dispatcher,
    relay: relay::Sender,
    cancel: CancellationToken,
) {
    answer(
        id,
        request_id,
        dispatcher.dispatch(request, cancel).await,
        &relay,
    )
    .await;
}

/// A socket on a relay session: answered `101` once it's open (another status, with why, and its
/// end if it won't), then each `data` message is one message on it, both ways, until either side
/// ends it: the client by `data` `end` or `cancel` (nothing's said back), the box by its end.
async fn open(
    id: Id,
    request_id: u64,
    request: DispatchRequest,
    dispatcher: Dispatcher,
    relay: relay::Sender,
    cancel: CancellationToken,
    mut from_client: mpsc::UnboundedReceiver<Ws>,
) {
    let answer_size = kuvo_server::answers::Answer::route("GET", &request.path);
    let Socket {
        send: to_box,
        receive: mut from_box,
    } = match dispatcher.open_socket(request, cancel).await {
        Ok(socket) => socket,
        Err(refusal) => return answer(id, request_id, refusal.reply(), &relay).await,
    };
    if send(
        &relay,
        id,
        json!({"t":"res","id":request_id,"s":101}),
        vec![],
    )
    .await
    .is_err()
    {
        return;
    }
    // What the client sends goes to the box's side; once the client closes it, the box's side is
    // closed too. (That side gone, the client's messages wait no more: what it still had to say is
    // passed on first.)
    let client = async {
        while let Some(message) = from_client.recv().await {
            if to_box.send(message).await.is_err() {
                // (What the client sends goes nowhere now; it's ended once the client closes it.)
                while from_client.recv().await.is_some() {}
                std::future::pending::<()>().await;
            }
        }
        let _ = to_box.send(Ws::Close(None)).await;
    };
    // What the box's side says goes to the client, a message each: one too long for a relay
    // message whole goes in pieces if it's text, and doesn't go if it's binary (the browser's view
    // makes its pictures fit for a viewer over the relay). False once the session's gone.
    let boxed = async {
        while let Some(message) = from_box.recv().await {
            let (binary, bytes) = match message {
                Ws::Text(text) => (false, text.as_bytes().to_vec()),
                Ws::Binary(bytes) => (true, bytes.to_vec()),
                Ws::Close(_) => break,
                _ => continue,
            };
            answer_size.update(bytes.len());
            let head = if binary {
                json!({"t":"data","id":request_id,"h":{"type":"binary"}})
            } else {
                json!({"t":"data","id":request_id})
            };
            let room = frames::MAX_MESSAGE - frames::sorted_json(&head).len() - 2;
            if binary && bytes.len() > room {
                continue;
            }
            for piece in bytes.chunks(room.max(1)) {
                if send(&relay, id, head.clone(), piece.to_vec())
                    .await
                    .is_err()
                {
                    return false;
                }
            }
        }
        true
    };
    // Closed by the client, nothing's said back; ended on the box's side, the client is told.
    let tell = tokio::select! {
        () = client => false,
        told = boxed => told,
    };
    if tell {
        let _ = send(
            &relay,
            id,
            json!({"t":"data","id":request_id,"end":true}),
            vec![],
        )
        .await;
    }
}

/// Sends `reply` as the answer to request `request_id`: its head with its first piece, then the rest.
async fn answer(id: Id, request_id: u64, mut reply: Reply, relay: &relay::Sender) {
    let headers: HashMap<_, _> = reply
        .headers
        .iter()
        .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
        .collect();
    let head = json!({"t":"res","id":request_id,"s":reply.status.as_u16(),"h":headers});
    if send(relay, id, head, vec![]).await.is_err() {
        return;
    }
    while let Some(frame) = reply.body.frame().await {
        let Ok(frame) = frame else {
            let _ = send(relay, id, json!({"t":"cancel","id":request_id}), vec![]).await;
            return;
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        for chunk in data.chunks(CHUNK) {
            if send(
                relay,
                id,
                json!({"t":"data","id":request_id}),
                chunk.to_vec(),
            )
            .await
            .is_err()
            {
                return;
            }
        }
    }
    let _ = send(
        relay,
        id,
        json!({"t":"data","id":request_id,"end":true}),
        vec![],
    )
    .await;
}

async fn send(
    relay: &relay::Sender,
    id: Id,
    head: Value,
    body: Vec<u8>,
) -> Result<(), relay::Error> {
    relay.send(id, Message { head, body }).await
}
