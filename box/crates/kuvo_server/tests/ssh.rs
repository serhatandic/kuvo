//! Two stdio pipes and the real resident IPC, using the desktop's Noise initiator and fixture grants.

use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use http::StatusCode;
use kuvo_protocol::routes::{get_kuvo_waiting_events as waiting, post_kuvo_agent_tools as tool};
use kuvo_server::{
    Access, LineTiming, Refusal, Registry, Reply, Resident, RouteReply,
    ssh::{Command, Grant, IdentityRefusal, NoPairings, Pairings, Unanswered, ask, pipe},
};
use kuvo_wire::noise as desktop_noise;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{self, timeout},
};

const BOX: [u8; 32] = [0x08; 32];
const DEVICE: [u8; 32] = [0x09; 32];

fn public(secret: [u8; 32]) -> [u8; 32] {
    x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).to_bytes()
}

#[derive(Default)]
struct Grants {
    removed: AtomicBool,
}

impl Pairings for Grants {
    fn identity(&self, computer: &str) -> Result<[u8; 32], IdentityRefusal> {
        (computer == URL_SAFE_NO_PAD.encode(public(BOX)))
            .then_some(BOX)
            .ok_or(IdentityRefusal::WrongComputer)
    }

    fn paired(&self, key: &[u8; 32]) -> Option<Grant> {
        (*key == public(DEVICE) && !self.removed.load(Ordering::Relaxed)).then(|| Grant {
            id: "box-test-grant".into(),
            name: "Desktop fixture".into(),
        })
    }
}

struct Server {
    quit: Option<oneshot::Sender<()>>,
    task: JoinHandle<io::Result<()>>,
}

impl Server {
    async fn start(home: &Path, routes: Registry, pairings: Arc<dyn Pairings>) -> Self {
        let dispatcher = routes.build(LineTiming::default());
        let (quit, done) = oneshot::channel();
        let resident = Resident::bind(home).await.unwrap().unwrap();
        let task = tokio::spawn(resident.serve(dispatcher, pairings, async {
            let _ = done.await;
        }));
        Self {
            quit: Some(quit),
            task,
        }
    }

    async fn stop(mut self) {
        self.quit.take().unwrap().send(()).unwrap();
        (&mut self.task).await.unwrap().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Entry {
    stdin: DuplexStream,
    stdout: BufReader<DuplexStream>,
    task: JoinHandle<io::Result<()>>,
}

impl Entry {
    fn start(home: &Path, command: Command) -> Self {
        Self::start_with_pairings(home, command, None)
    }

    fn start_with_pairings(
        home: &Path,
        command: Command,
        pairings: Option<Arc<dyn Pairings>>,
    ) -> Self {
        let (stdin, from) = tokio::io::duplex(65536);
        let (into, stdout) = tokio::io::duplex(65536);
        let home = home.to_owned();
        let task = tokio::spawn(async move {
            if let Some(pairings) = pairings {
                kuvo_server::ssh::pipe_with_transient_add(
                    &home,
                    command,
                    from,
                    into,
                    std::future::ready(Some(pairings)),
                )
                .await
            } else {
                pipe(&home, command, from, into).await
            }
        });
        Self {
            stdin,
            stdout: BufReader::new(stdout),
            task,
        }
    }

    async fn send(&mut self, value: Value) {
        self.stdin
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn read(&mut self) -> Value {
        read_json(&mut self.stdout).await
    }

    async fn rest(&mut self) -> Vec<u8> {
        let mut bytes = Vec::new();
        timeout(Duration::from_secs(10), self.stdout.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        bytes
    }

    async fn finish(mut self) {
        assert!(self.rest().await.is_empty());
        (&mut self.task).await.unwrap().unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn transient_addressed_add_refuses_only_after_pairing_and_request_authentication() {
    let home = tempfile::tempdir().unwrap();
    let grants = Arc::new(Grants::default());
    async fn expired(home: &Path, grants: Arc<Grants>) -> Entry {
        let entry = Entry::start_with_pairings(home, Command::RouteTo, Some(grants));
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(81)).await;
        entry
    }
    for (method, path) in [
        ("POST", "kuvo/computers/add"),
        ("POST", "kuvo/computers/add/add_fixture/answer"),
        ("DELETE", "kuvo/computers/add/add_fixture"),
    ] {
        let mut entry = expired(home.path(), grants.clone()).await;
        addressed(&mut entry, json!({"method": method, "path": path})).await;
        let reply = entry.read().await;
        assert_eq!(reply["status"], 409);
        assert_eq!(reply["computer"], URL_SAFE_NO_PAD.encode(public(BOX)));
        assert_eq!(
            serde_json::from_str::<Value>(reply["body"].as_str().unwrap()).unwrap(),
            json!({"message": "Ask this through Kuvo running on this computer: a single request can’t stay to do it."})
        );
        entry.finish().await;
    }
    let mut entry = expired(home.path(), grants.clone()).await;
    // An otherwise valid Noise opener from an unpaired key is answered just
    // as it was before the fallback, without a greeting or a route reply.
    let (reply, transport) = hello(&mut entry, [7; 32], &URL_SAFE_NO_PAD.encode(public(BOX))).await;
    assert!(transport.is_none());
    assert_eq!(
        reply,
        json!({"status":503, "routeVersion":"1", "body":"{\"message\":\"Kuvo on this computer is starting. Connect again in a moment.\"}"})
    );
    entry.finish().await;

    let mut entry = expired(home.path(), grants.clone()).await;
    let (head, _) = hello(&mut entry, DEVICE, &URL_SAFE_NO_PAD.encode(public(BOX))).await;
    assert_eq!(head, json!({"allowed":true}));
    let unsealed = br#"{"method":"POST","path":"kuvo/computers/add"}"#;
    entry
        .send(json!({"request":URL_SAFE_NO_PAD.encode(unsealed)}))
        .await;
    assert_eq!(entry.read().await, reply);
    entry.finish().await;

    let mut entry = expired(home.path(), grants.clone()).await;
    let (head, transport) = hello(&mut entry, DEVICE, &URL_SAFE_NO_PAD.encode(public(BOX))).await;
    assert_eq!(head, json!({"allowed":true}));
    grants.removed.store(true, Ordering::Relaxed);
    let sealed = transport.unwrap().seal(unsealed);
    entry
        .send(json!({"request":URL_SAFE_NO_PAD.encode(sealed)}))
        .await;
    assert_eq!(entry.read().await, reply);
    entry.finish().await;
    grants.removed.store(false, Ordering::Relaxed);

    let mut entry = expired(home.path(), grants).await;
    addressed(
        &mut entry,
        json!({"method":"GET", "path":"kuvo/computers/add"}),
    )
    .await;
    assert_eq!(entry.read().await, reply);
    entry.finish().await;
}

#[tokio::test]
async fn addressed_requests_still_wait_for_and_reach_the_resident() {
    let home = tempfile::tempdir().unwrap();
    let grants = Arc::new(Grants::default());
    let mut entry = Entry::start_with_pairings(home.path(), Command::RouteTo, Some(grants.clone()));
    let waiting = tokio::spawn(async move {
        addressed(&mut entry, json!({"path":"api/echo"})).await;
        let reply = entry.read().await;
        entry.finish().await;
        reply
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!waiting.is_finished());
    let mut routes = Registry::new();
    routes.engine(|request, _| async move {
        assert_eq!(request.path, "api/echo");
        assert_eq!(request.caller.pairing().unwrap().id, "box-test-grant");
        Reply::json(StatusCode::OK, json!({"reached":true}))
    });
    let server = Server::start(home.path(), routes, grants).await;
    assert_eq!(waiting.await.unwrap()["status"], 200);
    server.stop().await;
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_json(input: &mut BufReader<impl AsyncRead + Unpin>) -> Value {
    let mut line = String::new();
    timeout(Duration::from_secs(10), input.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap_or_else(|error| panic!("{error}: {line:?}"))
}

async fn hello(
    entry: &mut Entry,
    secret: [u8; 32],
    computer: &str,
) -> (Value, Option<desktop_noise::Transport>) {
    let mut noise = desktop_noise::Initiator::new(secret, public(BOX), b"kuvo-ssh v1");
    let ask = noise
        .write_message_1(br#"{"v":1,"client":"desktop"}"#)
        .unwrap();
    entry
        .send(json!({"computer":computer,"hello":URL_SAFE_NO_PAD.encode(ask)}))
        .await;
    let head = entry.read().await;
    if let Some(answer) = head["hello"].as_str() {
        let (payload, transport) = noise
            .read_message_2(&URL_SAFE_NO_PAD.decode(answer).unwrap())
            .unwrap();
        (serde_json::from_slice(&payload).unwrap(), Some(transport))
    } else {
        (head, None)
    }
}

async fn addressed(entry: &mut Entry, given: Value) {
    let (head, transport) = hello(entry, DEVICE, &URL_SAFE_NO_PAD.encode(public(BOX))).await;
    assert_eq!(head, json!({"allowed":true}));
    let sealed = transport.unwrap().seal(given.to_string().as_bytes());
    entry
        .send(json!({"request":URL_SAFE_NO_PAD.encode(sealed)}))
        .await;
}

async fn legacy(home: &Path, given: Value) -> Value {
    let mut call = Entry::start(
        home,
        Command::Route {
            internal: false,
            internal_path: None,
        },
    );
    call.send(given).await;
    call.stdin.shutdown().await.unwrap();
    let answer = call.read().await;
    call.finish().await;
    answer
}

#[tokio::test]
async fn the_resident_answers_an_older_desktops_noise_handshake() {
    // First message captured from kuvo_wire with x25519-dalek 2 and ephemeral [7; 32].
    let hello = concat!(
        "E75P6uryBMf9M1j8nAByGIHRdCeBKCJ-xnTzf3_pe22aAvQVDgnt4fiuVEwccCJRBQDGjlrMHa1V",
        "f10E_Tl6iC399mfIgGcKyyqGrb-LLisLo7rayL01Zi_pvQ582aWEda3cqhaC93aLu-3SbP5z_gOQ",
        "A3lnVBbMKb0",
    );
    let home = tempfile::tempdir().unwrap();
    let server = Server::start(home.path(), Registry::new(), Arc::new(Grants::default())).await;
    let mut entry = Entry::start(home.path(), Command::RouteTo);
    let mut peer =
        desktop_noise::Initiator::with_ephemeral(DEVICE, public(BOX), b"kuvo-ssh v1", [7; 32]);
    let first = peer
        .write_message_1(br#"{"v":1,"client":"desktop"}"#)
        .unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(first), hello);
    entry
        .send(json!({"computer":URL_SAFE_NO_PAD.encode(public(BOX)), "hello":hello}))
        .await;
    let reply = entry.read().await;
    let answer = URL_SAFE_NO_PAD
        .decode(reply["hello"].as_str().unwrap())
        .unwrap();
    let (payload, _) = peer.read_message_2(&answer).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&payload).unwrap()["allowed"],
        true
    );
    drop(entry);
    server.stop().await;
}

#[tokio::test]
async fn addressed_ssh_checks_computer_and_pairing_and_preserves_large_binary_requests() {
    let home = tempfile::tempdir().unwrap();
    let mut routes = Registry::new();
    routes.engine(|request, _| async move {
        assert_eq!(request.path, "api/echo");
        assert_eq!(request.caller.pairing().unwrap().id, "box-test-grant");
        assert_eq!(request.headers["x-opencode-directory"], "/fixture");
        Reply::bytes(StatusCode::OK, "application/octet-stream", request.body)
    });
    let server = Server::start(home.path(), routes, Arc::new(Grants::default())).await;
    let mut wrong = Entry::start(home.path(), Command::RouteTo);
    let (refusal, transport) = hello(&mut wrong, DEVICE, &"A".repeat(43)).await;
    assert!(transport.is_none());
    assert_eq!(refusal["status"], 409);
    assert_eq!(refusal["routeVersion"], "1");
    wrong.finish().await;

    let mut unpaired = Entry::start(home.path(), Command::RouteTo);
    let (greeting, _) = hello(&mut unpaired, [7; 32], &URL_SAFE_NO_PAD.encode(public(BOX))).await;
    assert_eq!(greeting, json!({"allowed":false}));
    assert_eq!(unpaired.read().await["status"], 403);
    unpaired.finish().await;

    let bytes: Vec<u8> = (0..150_000).map(|i| i as u8).collect();
    for streaming in [true, false] {
        let mut call = Entry::start(home.path(), Command::RouteTo);
        addressed(
            &mut call,
            json!({
                "path":"api/echo","method":"POST","stream":streaming,
                "bodyBase64":STANDARD.encode(&bytes),
                "headers":{"X-OpenCode-Directory":"/fixture","X-Kuvo-Route-Version":"1"}
            }),
        )
        .await;
        if !streaming {
            call.stdin.shutdown().await.unwrap();
        }
        let head = call.read().await;
        assert_eq!(head["status"], 200);
        assert_eq!(head["computer"], URL_SAFE_NO_PAD.encode(public(BOX)));
        assert_eq!(head["routeVersion"], "1");
        assert_eq!(head["type"], "application/octet-stream");
        if streaming {
            assert_eq!(call.rest().await, bytes);
        } else {
            assert_eq!(
                STANDARD
                    .decode(head["bodyBase64"].as_str().unwrap())
                    .unwrap(),
                bytes
            );
        }
        call.finish().await;
    }
    server.stop().await;
}

#[tokio::test(start_paused = true)]
async fn addressed_streams_close_when_stdin_ends_or_the_device_grant_is_revoked() {
    let home = tempfile::tempdir().unwrap();
    let grants = Arc::new(Grants::default());
    let mut routes = Registry::new();
    let (opened, mut openings) = mpsc::unbounded_channel();
    routes.engine(move |_, cancel| {
        let opened = opened.clone();
        async move {
            opened.send(cancel).unwrap();
            Reply::stream(
                StatusCode::OK,
                "text/event-stream",
                futures_util::stream::pending::<io::Result<hyper::body::Bytes>>(),
            )
        }
    });
    let server = Server::start(home.path(), routes, grants.clone()).await;
    for revoke in [false, true] {
        let mut call = Entry::start(home.path(), Command::RouteTo);
        addressed(&mut call, json!({"path":"api/event","stream":true})).await;
        let token = openings.recv().await.unwrap();
        assert_eq!(call.read().await["status"], 200);
        if revoke {
            grants.removed.store(true, Ordering::Relaxed);
            time::advance(Duration::from_secs(2)).await;
        } else {
            call.stdin.shutdown().await.unwrap();
        }
        call.finish().await;
        assert!(token.is_cancelled());
    }
    server.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_tool_call_queues_through_startup_and_keeps_its_operation_after_admission_is_cut() {
    let home = tempfile::tempdir().unwrap();
    let (observed, mut calls) = mpsc::unbounded_channel();
    let routes = |restarting: bool| {
        let observed = observed.clone();
        let mut registry = Registry::new();
        registry.register::<tool::Spec, _, _>(Access::Internal, move |call| {
            let observed = observed.clone();
            async move {
                let body: Value = serde_json::from_slice(&call.request.body).unwrap();
                observed
                    .send((body["operation"].clone(), call.cancel))
                    .unwrap();
                if restarting {
                    std::future::pending().await
                } else {
                    Err(Refusal::new(
                        StatusCode::CONFLICT,
                        "Fixture has already accepted this call.",
                    ))
                }
            }
        });
        registry
    };
    let mut queued = Entry::start(
        home.path(),
        Command::Route {
            internal: true,
            internal_path: None,
        },
    );
    queued
        .send(json!({"path":"kuvo/agent-tools","method":"POST","body":{
            "name":"send_message","arguments":{"to":"ses_fixture","text":"Check it."}
        }}))
        .await;
    queued.stdin.shutdown().await.unwrap();
    time::advance(Duration::from_secs(6)).await;
    assert!(!queued.task.is_finished());
    let server = Server::start(home.path(), routes(true), Arc::new(NoPairings)).await;
    let (first, cancel) = calls.recv().await.unwrap();
    assert_eq!(first.as_str().unwrap().len(), 36);
    server.stop().await;
    assert!(cancel.is_cancelled());
    let server = Server::start(home.path(), routes(false), Arc::new(NoPairings)).await;
    let (retry, _) = calls.recv().await.unwrap();
    assert_eq!(retry, first);
    assert_eq!(queued.read().await["status"], 409);
    queued.finish().await;
    server.stop().await;
}

/// A command's request says whether the box was asked: it's sent again after a cut, and only one
/// the box may have taken is left unknown.
#[tokio::test(start_paused = true)]
async fn a_local_request_outlasts_a_restart_and_says_whether_it_was_asked() {
    let home = tempfile::tempdir().unwrap();
    let (observed, mut calls) = mpsc::unbounded_channel();
    let routes = |answers: bool| {
        let observed = observed.clone();
        let mut registry = Registry::new();
        registry.register::<tool::Spec, _, _>(Access::Internal, move |_| {
            let observed = observed.clone();
            async move {
                observed.send(()).unwrap();
                if answers {
                    Err(Refusal::new(StatusCode::CONFLICT, "Fixture answered."))
                } else {
                    std::future::pending().await
                }
            }
        });
        registry
    };
    let request = json!({"path":"kuvo/agent-tools","method":"POST","body":{}});
    let within = |seconds| {
        let (home, request) = (home.path().to_owned(), request.clone());
        let until = time::Instant::now() + Duration::from_secs(seconds);
        tokio::spawn(async move { ask(&home, &request, until).await })
    };
    assert_eq!(within(3).await.unwrap(), Err(Unanswered::NotReached));

    let asked = within(60);
    let server = Server::start(home.path(), routes(false), Arc::new(NoPairings)).await;
    calls.recv().await.unwrap();
    server.stop().await;
    let server = Server::start(home.path(), routes(true), Arc::new(NoPairings)).await;
    calls.recv().await.unwrap();
    assert_eq!(asked.await.unwrap().unwrap()["status"], 409);
    server.stop().await;

    let asked = within(60);
    let server = Server::start(home.path(), routes(false), Arc::new(NoPairings)).await;
    calls.recv().await.unwrap();
    server.stop().await;
    assert_eq!(asked.await.unwrap(), Err(Unanswered::Unheard));
}

#[tokio::test]
async fn legacy_ssh_validates_versions_preserves_authority_and_can_read_a_line_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let mut routes = Registry::new();
    routes.register::<waiting::Spec, _, _>(Access::LocalApp, |_| async {
        Ok(RouteReply::ndjson::<200>(futures_util::stream::iter([
            kuvo_server::JsonLine::new(waiting::Status200 {
                sessions: 2.into(),
                bots: 0.into(),
                queue: 0.into(),
                dock: None,
                pending_computers: None,
            }),
        ])))
    });
    let server = Server::start(home.path(), routes, Arc::new(NoPairings)).await;
    for (headers, code) in [
        (
            json!({"X-Kuvo-Route-Version":"2"}),
            "unsupportedFormatVersion",
        ),
        (
            json!({"X-Kuvo-Route-Version":"1","x-kuvo-route-version":"2"}),
            "unsupportedFormatVersion",
        ),
        (
            json!({"Accept":"application/json","accept":"text/plain"}),
            "conflictingHeader",
        ),
    ] {
        let answer = legacy(
            home.path(),
            json!({"path":"kuvo/waiting/events","headers":headers}),
        )
        .await;
        assert_eq!(answer["status"], 400);
        assert_eq!(answer["routeVersion"], "1");
        assert_eq!(
            serde_json::from_str::<Value>(answer["body"].as_str().unwrap()).unwrap()["code"],
            code
        );
    }
    let forged = legacy(
        home.path(),
        json!({
            "path":"kuvo/waiting/events","fromApp":true,"served":true,
            "headers":{"x-kuvo-from":"app","Accept":"application/json","accept":"application/json"},
        }),
    )
    .await;
    assert_eq!(forged["status"], 403);

    let watch = URL_SAFE_NO_PAD.encode(br#"{"waiting":"kuvo/waiting/events"}"#);
    let snapshot = legacy(
        home.path(),
        json!({"path":format!("kuvo/line?watch={watch}&once=1")}),
    )
    .await;
    let answer: Vec<Value> = snapshot["body"]
        .as_str()
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(answer.len(), 2);
    assert_eq!(answer[0]["hello"]["fresh"], true);
    assert_eq!(answer[1]["refused"]["status"], 403);
    server.stop().await;
}
