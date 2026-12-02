//! Following the engine's events (`api/event`) holds nothing of OpenCode: with nothing else
//! using it, it may stop after its grace, as the TypeScript box let it (#5228, small computers).
//! The routes are real; OpenCode is a stand-in: a socket streaming its events, and a count of
//! the uses of it still held.

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::future::BoxFuture;
use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use crate::{Engine, OpenCodeServer, ServerUse};

/// A use of OpenCode, counted until let go.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// OpenCode running at `port`, never started for anything.
struct Running {
    port: u16,
    uses: Arc<AtomicUsize>,
    events: Mutex<Option<mpsc::UnboundedReceiver<(String, Value)>>>,
}

impl OpenCodeServer for Running {
    fn running(&self) -> BoxFuture<'_, Option<ServerUse>> {
        Box::pin(async move {
            self.uses.fetch_add(1, Ordering::SeqCst);
            let (port, client) = (self.port, reqwest::Client::new());
            Some(ServerUse {
                pid: std::process::id(),
                port,
                version: "stand-in".into(),
                requests: Arc::new(move |method, path| {
                    client.request(method, format!("http://127.0.0.1:{port}/{}", path.trim_start_matches("api/")))
                }),
                held: Box::new(Held(self.uses.clone())),
            })
        })
    }

    fn start(&self) -> BoxFuture<'_, io::Result<ServerUse>> {
        Box::pin(async { Err(io::ErrorKind::NotFound.into()) })
    }

    fn events(&self) -> mpsc::UnboundedReceiver<(String, Value)> {
        self.events.lock().unwrap().take().unwrap_or_else(|| mpsc::unbounded_channel().1)
    }
}

/// OpenCode's event feed: its first event at once, then each one `say` is given.
async fn event_feed() -> (u16, mpsc::UnboundedSender<&'static str>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (say, mut said) = mpsc::unbounded_channel::<&'static str>();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut asked = Vec::new();
        while !asked.ends_with(b"\r\n\r\n") {
            let mut byte = [0; 1];
            socket.read_exact(&mut byte).await.unwrap();
            asked.push(byte[0]);
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").await.unwrap();
        socket.write_all(b"data: {\"type\":\"server.connected\",\"properties\":{}}\n\n").await.unwrap();
        while let Some(event) = said.recv().await {
            socket.write_all(event.as_bytes()).await.unwrap();
        }
    });
    (port, say)
}

#[tokio::test]
async fn following_the_engines_events_keeps_no_hold_on_opencode() {
    let home = tempfile::tempdir().unwrap();
    let (port, say) = event_feed().await;
    let uses = Arc::new(AtomicUsize::new(0));
    let (_told, events) = mpsc::unbounded_channel();
    let opencode = Arc::new(Running { port, uses: uses.clone(), events: Mutex::new(Some(events)) });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_opencode_server(opencode);
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let request = DispatchRequest {
        method: Method::GET,
        path: "api/event".into(),
        headers: HeaderMap::new(),
        body: Default::default(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    };
    let following = CancellationToken::new();
    let answer = dispatcher.dispatch(request, following.clone()).await;
    assert_eq!(answer.status, StatusCode::OK);
    let mut feed = answer.body;
    let mut heard = String::new();
    let mut hear = async |what: &str| {
        let reading = async {
            while !heard.contains(what) {
                let frame = feed.frame().await.expect("the feed ended").unwrap();
                if let Ok(data) = frame.into_data() {
                    heard.push_str(&String::from_utf8_lossy(&data));
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), reading).await.unwrap_or_else(|_| panic!("never heard {what}"));
    };
    hear("server.connected").await;
    assert_eq!(uses.load(Ordering::SeqCst), 0, "following its events keeps OpenCode in use");
    // Still followed: what it says next comes through.
    say.send("data: {\"type\":\"session.idle\",\"properties\":{\"sessionID\":\"ses_one\"}}\n\n").unwrap();
    hear("session.idle").await;
    following.cancel();
}
