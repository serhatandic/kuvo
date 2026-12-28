//! Peer routes through real resident processes, private homes, and a loopback relay stand-in.

use kuvo_store::peer_copies::PeerCopies;
use std::{collections::HashMap, fs, io, path::Path, process::Stdio, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use kuvo_peers::{
    relay::{Config, Event, Relay},
    session::{self, BoxHello, ClientHello, ComputerKind},
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::{Caller, LocalOrigin, Transport, ssh::Pairings};
use kuvo_setup::{ManagedDeviceChange, ManagedDeviceGrant, SetupRuntime};
use kuvo_wire::{
    documents::{self, Kind},
    keys::{Host, address_of, encode},
    mail::Envelope,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::mpsc,
    task::JoinSet,
    time,
};
#[path = "support/peer_relay.rs"]
mod peer_relay;
use peer_relay::{Destinations, host, public, relay, relay_socket, relay_url, run_relay, run_relay_with, stand_in};

#[path = "support/queue.rs"]
mod queue;
mod support;

const SESSION: &str = "ses_peers";
const ROOT_SESSION: &str = "ses_root";
/// A test that takes this long hangs. It's no claim about speed: with every test at once on a slow
/// disk, one of two seconds takes a minute. What has to be quick has a limit of its own.
const HUNG: Duration = Duration::from_secs(300);

/// Each scenario has its own homes, relay and process counters. Limit simultaneous
/// starts and disk writes: a dozen pairs at once can stall even a local answer.
/// Take a turn before starting the deadline. Latency checks get the whole turn.
static TURNS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_with_max_readers((), 5);

async fn beside_others() -> tokio::sync::RwLockReadGuard<'static, ()> {
    TURNS.read().await
}

async fn measures() -> tokio::sync::RwLockWriteGuard<'static, ()> {
    TURNS.write().await
}

/// What's kept here of the computer `key`'s.
fn keep_copy(home: &Path, key: &str, name: &str, value: Value) {
    PeerCopies::open(&home.join("run/peers").join(key)).unwrap().keep(name, &value, None).unwrap();
}

fn write(home: &Path, path: &str, value: Value) {
    let file = home.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[track_caller]
/// What the box in `home` keeps of the other computers' agents.
fn announced(home: &Path) -> Value {
    serde_json::to_value(kuvo_peers::setup_lists::kept_announcements(&home.join("run"))).unwrap()
}

fn read(home: &Path, path: &str) -> Value {
    if path == kuvo_store::link::PATH {
        return kuvo_store::link::read(&home.join(path)).unwrap().unwrap();
    }
    let bytes = fs::read(home.join(path)).unwrap_or_else(|error| panic!("reading {path}: {error}"));
    serde_json::from_slice(&bytes).unwrap()
}

/// The whole setup `home` has, wherever it's kept.
fn setup_of(home: &Path) -> Value {
    kuvo_store::link::read(&home.join("run/link.json")).unwrap().expect("a setup")
}

/// Check the condition again each time the file changes. The peers' view
/// doesn't report every write, such as a work receipt or a replayed journal.
async fn until_file(file: std::path::PathBuf, mut ready: impl AsyncFnMut() -> bool) {
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    files.set_files(vec![file]);
    while !ready().await {
        files.changed().await;
    }
}

fn signing_key(byte: u8) -> String {
    let envelope = documents::sign(&[byte; 32], Kind::Peers, 1, Default::default()).unwrap();
    encode(&documents::verify(envelope).unwrap().origin)
}

fn fixture(home: &Path, url: &str, key: u8, other: Option<u8>) {
    let mut members: Vec<_> = other.into_iter().flat_map(|other| [key, other]).collect();
    members.sort_unstable();
    fixture_roster(home, url, key, &members);
}

fn fixture_roster(home: &Path, url: &str, key: u8, members: &[u8]) {
    let computer = |key: u8| {
        json!({
            "key": encode(&public(key)), "address": encode(&address_of(&[key + 50; 32])),
            "name": format!("Computer {key}"), "kind": "machine", "sign": signing_key(key),
        })
    };
    let mut link = json!({
        "key": encode(&[key; 32]), "secret": encode(&[key + 50; 32]), "name":format!("Computer {key}"),
        "formatVersion":1, "sign": encode(&[key; 32]), "phones": [],
    });
    if !url.is_empty() {
        link["relay"] = url.into();
    }
    if let Some(&main) = members.first() {
        let id = format!("set_{}", encode(&[main; 16]));
        let position = json!({"id": id, "epoch": 1, "primary": encode(&public(main))});
        let shared = json!({"membershipAndAccess": {"sequence": 1, "value": {
            "boxes": members.iter().copied().map(computer).collect::<Vec<_>>(), "left": [], "moved": [],
            "devices": {"phones": [], "removed": []}, "removalRevisions": {},
        }}});
        let manifest = json!({"id": id, "shared": shared, "archives": []});
        let envelope = documents::sign(
            &[main; 32],
            Kind::SetupCheckpoint,
            1,
            manifest.as_object().unwrap().clone(),
        )
        .unwrap();
        let hash = encode(&Sha256::digest(envelope.d.as_bytes()));
        write(
            home,
            &format!("run/setup-checkpoints/{hash}.json"),
            json!(envelope),
        );
        let cert = json!({"setup": position, "relayTerm": 1, "checkpoint": hash});
        let cert = documents::sign(
            &[main; 32],
            Kind::Leadership,
            1,
            cert.as_object().unwrap().clone(),
        )
        .unwrap();
        link["setup"] = position;
        link["setup"]["managed"] = true.into();
        link["setup"]["checkpointed"] = true.into();
        link["setup"]["role"] = if key == main { "primary" } else { "member" }.into();
        link["setup"]["sign"] = signing_key(main).into();
        link["sharedSetup"] = id.into();
        link["shared"] = shared;
        link["leadership"] = json!({"1": cert});
    }
    write(home, "run/link.json", link);
}

/// A computer in `home`, with a user folder of its own (`support::box_command`): what it reads of
/// the coding agents' own logs (`~/.claude`, `~/.codex`) is the test's, never this account's.
async fn start(home: &Path) -> (Child, Value) {
    start_with(home, &[]).await
}

async fn start_with_trash(home: &Path, trash: Option<&Path>) -> (Child, Value) {
    let trash = trash.map(|trash| trash.to_str().expect("a test folder in plain words"));
    let env: Vec<_> = trash.map(|trash| ("KUVO_CHANGES_TRASH", trash)).into_iter().collect();
    start_with(home, &env).await
}

/// As `start`, with `env` set for the box too.
async fn start_with(home: &Path, env: &[(&str, &str)]) -> (Child, Value) {
    let marker = home.join(kuvo_store::layout::FILE);
    if !marker.exists() {
        kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.to_path_buf()).unwrap())
            .unwrap();
    }
    let mut command = support::box_command(home);
    command.envs(env.iter().copied());
    let mut child = Command::from(command)
        .arg("serve")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let stdout = child.stdout.take().unwrap();
    assert_ne!(
        BufReader::new(stdout).read_line(&mut line).await.unwrap(),
        0,
        "resident exited during startup"
    );
    let ready: Value = serde_json::from_str(&line).unwrap();
    let record = read(home, "run/serve.json");
    assert_eq!(ready["url"], format!("http://127.0.0.1:{}", record["port"]));
    let (status, suggested) = request(&record, "GET", "kuvo/folders/suggested", None, true).await;
    assert_eq!(status, 200, "{suggested}");
    support::assert_own_user_folder(&support::user_folder(home), &suggested);
    (child, record)
}

async fn request_start(
    record: &Value,
    method: &str,
    path: &str,
    body: Option<Value>,
    app: bool,
) -> (u16, BufReader<TcpStream>) {
    let port = record["port"].as_u64().unwrap() as u16;
    let auth = STANDARD.encode(format!("opencode:{}", record["password"].as_str().unwrap()));
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let body = body.map(|data| data.to_string()).unwrap_or_default();
    let origin = if app { "x-kuvo-from: app\r\n" } else { "" };
    let request = format!(
        "{method} /{path} HTTP/1.0\r\nHost: localhost\r\nAuthorization: Basic {auth}\r\nx-kuvo-route-version: 1\r\n{origin}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0, "missing reply status");
        let status = line.split_whitespace().nth(1).unwrap().parse::<u16>().unwrap();
        loop {
            line.clear();
            assert_ne!(
                reader.read_line(&mut line).await.unwrap(),
                0,
                "truncated reply headers"
            );
            if line == "\r\n" {
                break;
            }
        }
        // A large catch-up can send 102 Processing before the actual answer.
        if !(100..200).contains(&status) {
            return (status, reader);
        }
    }
}

async fn request(
    record: &Value,
    method: &str,
    path: &str,
    body: Option<Value>,
    app: bool,
) -> (u16, Value) {
    let (status, mut reader) = request_start(record, method, path, body, app).await;
    let mut bytes = vec![];
    reader.read_to_end(&mut bytes).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Health can answer before the Work Queue's saved data has opened. A dependent
/// read must report its explicit not-ready state until it can return its facts.
async fn get_after_loading(record: &Value, path: &str, app: bool, not_ready: &str) -> Value {
    loop {
        let (status, value) = request(record, "GET", path, None, app).await;
        if status == 200 {
            return value;
        }
        assert_eq!(status, 503, "{value}");
        assert_eq!(value["message"], not_ready, "{value}");
        tokio::task::yield_now().await;
    }
}

/// The merged list followed with only the rows changed (`changes=rows`), put together line by
/// line as an app does, until it's the list as it is whole now (read anew after each line, so
/// it's never behind the line): a row told wrong, or not told, never comes right, and the
/// scenario runs out of time.
async fn put_together(record: &Value, changes: &mut BufReader<TcpStream>, list: &mut Value) {
    let besides = |list: &Value| {
        let mut list = list.clone();
        for field in ["full", "gone"] {
            list.as_object_mut().unwrap().remove(field);
        }
        list
    };
    loop {
        let (status, mut whole) = request_start(record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        if besides(list) == besides(&next_line(&mut whole).await) {
            return;
        }
        let line = next_line(changes).await;
        if line["full"] == true {
            *list = line;
            continue;
        }
        let mut sessions = list["sessions"].as_object().cloned().unwrap_or_default();
        sessions.extend(line["sessions"].as_object().cloned().unwrap_or_default());
        for id in line["gone"].as_array().into_iter().flatten() {
            sessions.remove(id.as_str().unwrap());
        }
        *list = line;
        list["sessions"] = Value::Object(sessions);
    }
}

async fn next_line(reader: &mut BufReader<TcpStream>) -> Value {
    let mut line = String::new();
    assert_ne!(
        reader.read_line(&mut line).await.unwrap(),
        0,
        "stream closed before the expected state"
    );
    serde_json::from_str(&line).unwrap()
}

async fn leased_relay(socket: TcpStream, peers: Destinations, high: u64) -> io::Result<()> {
    let mut first = [0];
    if socket.peek(&mut first).await? == 0 {
        return Ok(());
    }
    if first[0] != b'P' {
        relay(socket, peers).await;
        return Ok(());
    }
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    let mut length = 0;
    loop {
        line.clear();
        if request.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    request.read_exact(&mut vec![0; length]).await?;
    let body = json!({
        "lease": {"holder": encode(&public(1)), "sign": signing_key(1),
            "term": 1, "expires": system_clock() + 60_000, "high": high},
        "remaining": 60_000, "takeoverIn": 80_000,
    })
    .to_string();
    request
        .into_inner()
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
}

fn run_leased(listener: TcpListener, destinations: Destinations) -> JoinSet<io::Result<()>> {
    run_leased_with_reserve(listener, destinations, 0)
}

fn run_leased_with_reserve(
    listener: TcpListener,
    destinations: Destinations,
    high: u64,
) -> JoinSet<io::Result<()>> {
    let mut relay_task = JoinSet::new();
    relay_task.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (socket, _) = accepted?;
                    connections.spawn(leased_relay(socket, destinations.clone(), high));
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    relay_task
}

#[tokio::test]
async fn a_member_on_another_relay_name_forwards_device_pairing_and_revocation_to_the_main() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let destinations = Destinations::default();
        let _relay_task = run_leased(listener, destinations.clone());
        let mut residents = Vec::new();
        for (home, own, other) in [(&a, 1, 2), (&b, 2, 1)] {
            // Two names for the same local relay, as with the old and new public names.
            let alias = if own == 1 {
                url.clone()
            } else {
                url.replace("127.0.0.1", "localhost")
            };
            fixture(home, &alias, own, Some(other));
            let prepared = SetupRuntime::prepare(home, format!("Computer {own}"), false, None)
                .await
                .unwrap();
            let roster = prepared.peer_roster().unwrap();
            let config = prepared.relay_config().unwrap().unwrap();
            assert_eq!(config.url, alias);
            let relay = Relay::start(config);
            let setup = prepared.start(Some(relay.handle())).unwrap();
            let peers = ResidentPeers::start(
                home,
                roster,
                Some(relay),
                None,
                Arc::new(system_clock),
            )
            .await
            .unwrap();
            residents.push((setup, peers));
        }
        while !a.join("run/setup-relay-lease.json").exists()
            || !b.join("run/setup-relay-lease.json").exists()
            || destinations.lock().await.len() != 2
        {
            time::sleep(Duration::from_millis(20)).await;
        }
        let main = residents[0].0.handle();
        let member = residents[1].0.handle();
        let caller = Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        });
        let key = public(3);
        let change = ManagedDeviceChange::PairDesktop {
            key: encode(&key),
            name: "Desktop from the member".into(),
        };
        let operation = Some("c".repeat(22));
        let saved = member
            .change_devices(&caller, operation.clone(), change.clone())
            .await
            .unwrap();
        let grant = saved.pairing.unwrap();
        let receipt = saved.receipt.unwrap();
        let proof = documents::verify(receipt.proof.clone()).unwrap();
        assert_eq!(encode(&proof.origin), signing_key(1));
        assert_eq!(proof.body["requestingMember"], encode(&public(2)));
        assert_eq!(main.paired(&key).unwrap().id, grant);
        assert_eq!(
            member
                .change_devices(&caller, operation, change)
                .await
                .unwrap()
                .receipt
                .unwrap()
                .proof,
            receipt.proof
        );
        while member.paired(&key).is_none() {
            time::sleep(Duration::from_millis(20)).await;
        }
        member
            .change_devices(
                &caller,
                None,
                ManagedDeviceChange::Revoke {
                    grants: vec![ManagedDeviceGrant {
                        key: encode(&key),
                        pairing: grant,
                    }],
                },
            )
            .await
            .unwrap();
        assert!(main.paired(&key).is_none());
        while member.paired(&key).is_some() {
            time::sleep(Duration::from_millis(20)).await;
        }
        let state = setup_of(&a);
        assert_eq!(state["shared"]["membershipAndAccess"]["sequence"], 3);
    })
    .await
    .expect("the leased main commits and replicates signed device changes from a member");
}

async fn wait_for_roster(record: &Value, keys: &[String]) {
    loop {
        let (status, value) = request(record, "GET", "kuvo/phones", None, true).await;
        assert_eq!(status, 200);
        let phones = value["phones"].as_array().unwrap();
        if phones.len() == keys.len()
            && keys
                .iter()
                .all(|key| phones.iter().any(|row| row["key"] == *key))
        {
            return;
        }
        time::sleep(Duration::from_millis(20)).await;
    }
}

async fn connecting_client(url: &str, key: u8, peers: Vec<Host>) -> Relay {
    let mut relay = Relay::start(Config {
        url: url.into(),
        grants: HashMap::new(),
        key: [key; 32],
        secret: [key + 50; 32],
        peers,
        legacy_enrollers: vec![],
        hello: BoxHello {
            v: 1,
            name: "Client".into(),
            app: "test".into(),
            kind: ComputerKind::Machine,
            engine: None,
        },
    });
    while !matches!(relay.events.recv().await, Some(Event::Connected(_))) {}
    relay
}

/// The peer-list publisher with a saved session projection. Synthetic running
/// and asking facts belong to this boundary, not to an agent's transcript:
/// a full resident would rightly replace them with its actual agent state.
async fn start_peer_projection(home: &Path, url: &str) -> ResidentPeers {
    start_peer_projection_with(home, url, &[1]).await
}

async fn start_peer_projection_with(home: &Path, url: &str, others: &[u8]) -> ResidentPeers {
    peer_relay::projection(home, url, 2, others).await
}

async fn open_desktop(relay: &mut Relay, target: Host, pairing: String) -> Option<session::Id> {
    let id = relay
        .sender
        .start(
            target,
            ClientHello {
                v: 1,
                name: "Managed desktop".into(),
                app: "test".into(),
                client: "desktop".into(),
                pair: Some(pairing),
            },
        )
        .await
        .unwrap();
    loop {
        match relay.events.recv().await {
            Some(Event::Session(session::Event::Opened(got, _))) if got == id => return Some(id),
            Some(Event::Session(session::Event::Ended(got))) if got == id => return None,
            Some(_) => {}
            None => panic!("relay ended before the pairing result"),
        }
    }
}

async fn wait_closed(relay: &mut Relay, id: session::Id) {
    loop {
        match relay.events.recv().await {
            Some(Event::Session(session::Event::Ended(got))) if got == id => return,
            Some(_) => {}
            None => panic!("relay ended before the revoked device closed"),
        }
    }
}

async fn verify_phone_sync(url: &str, key: &str) {
    let mut client = connecting_client(url, 3, vec![host(1)]).await;
    let origin = signing_key(1);
    let id = encode(&[88; 16]);
    let request = json!({"phoneSync":{"id":id,"origin":origin},"at":system_clock()});
    client
        .sender
        .mail(
            host(1),
            kuvo_wire::mail::Envelope(request.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let (mut phones, mut peers) = (None, None);
    loop {
        let event = client
            .events
            .recv()
            .await
            .expect("signed device sync reply");
        let Event::Mail {
            key: sender,
            envelope,
            ..
        } = event
        else {
            continue;
        };
        if sender != public(1) {
            continue;
        }
        for export in envelope
            .0
            .get("docs")
            .and_then(|docs| docs["give"].as_array())
            .into_iter()
            .flatten()
        {
            let doc = documents::verify(serde_json::from_value(export.clone()).unwrap()).unwrap();
            assert_eq!(encode(&doc.origin), origin);
            match doc.kind {
                Kind::Phones => phones = Some(doc),
                Kind::Peers => peers = Some(doc),
                _ => {}
            }
        }
        if let Some(sync) = envelope.0.get("phoneSync") {
            let phones = phones.expect("phone sync includes the signed grant list");
            let peers = peers.expect("phone sync includes the signed peer roster");
            assert_eq!(
                *sync,
                json!({"id":id,"ack":true,
                    "list":format!("{}:{}", phones.n, phones.digest()),
                    "peers":format!("{}:{}", peers.n, peers.digest()),
                })
            );
            assert!(
                phones.body["phones"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["key"] == key)
            );
            assert_eq!(peers.body["boxes"].as_array().unwrap().len(), 3);
            return;
        }
    }
}

#[tokio::test]
async fn a_reconnecting_computer_gets_signed_device_removal_from_a_member_while_main_is_away() {
    let _turn = beside_others().await;
    // (Its steps take about 12 s. The removed desktop is refused at once, as checked below; the
    // 20 s that follows is pairing a new app while the main is away, waiting for its pending
    // device change to expire: 28 to 34 s in all, alone. The limit only ends a hang.)
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("main");
        let b = temp.path().join("member");
        let c = temp.path().join("returning");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let destinations = Destinations::default();
        let _relay = run_leased(listener, destinations.clone());
        for (home, key) in [(&a, 1), (&b, 2), (&c, 3)] {
            fixture_roster(home, &url, key, &[1, 2, 3]);
        }
        let (mut primary, main) = start(&a).await;
        let (_member, member) = start(&b).await;
        let (mut returning, old) = start(&c).await;
        while !a.join("run/setup-relay-lease.json").is_file()
            || destinations.lock().await.len() != 3
        {
            time::sleep(Duration::from_millis(20)).await;
        }
        let grant_key = encode(&public(4));
        let admin_key = encode(&public(5));
        let pair = |key: &str, name: &str| json!({"key":key,"name":name,"kind":"desktop"});
        let (status, denied) = request(
            &member,
            "POST",
            "kuvo/devices/pair",
            Some(pair(&grant_key, "Member's app")),
            false,
        )
        .await;
        assert_eq!(status, 403, "{denied}");
        let (status, grant) = request(
            &member,
            "POST",
            "kuvo/devices/pair",
            Some(pair(&grant_key, "Member's app")),
            true,
        )
        .await;
        assert_eq!(status, 200, "{grant}");
        let pairing = grant["pairing"].as_str().unwrap().to_owned();
        let (status, admin) = request(
            &main,
            "POST",
            "kuvo/devices/pair",
            Some(pair(&admin_key, "Other desktop")),
            true,
        )
        .await;
        assert_eq!(status, 200, "{admin}");
        let keys = [grant_key.clone(), admin_key.clone()];
        for record in [&main, &member, &old] {
            wait_for_roster(record, &keys).await;
        }

        let mut client = connecting_client(&url, 4, vec![]).await;
        let main_session = open_desktop(&mut client, host(1), pairing.clone())
            .await
            .expect("member's pairing opens the main");
        let member_session = open_desktop(&mut client, host(2), pairing.clone())
            .await
            .expect("the same desktop grant opens the member");
        // This authenticated desktop revokes the other grant over its own paired route.
        let admin_host = host(2);
        let mut member_client = connecting_client(&url, 5, vec![]).await;
        let admin_session = open_desktop(
            &mut member_client,
            admin_host,
            admin["pairing"].as_str().unwrap().into(),
        )
        .await
        .expect("admin device opens the member");
        for (session, expected_name) in [(main_session, "Computer 1"), (member_session, "Computer 2")] {
            let (status, info) = wire_request(
                &mut client,
                session,
                json!({"t":"req","id":299,"p":"kuvo/info","h":{"x-kuvo-route-version":"1"},"end":true}), None,
            ).await;
            assert_eq!(status, 200);
            assert_eq!(info["name"], expected_name);
            let (status, phones) = wire_request(
                &mut client,
                session,
                json!({"t":"req","id":300,"p":"kuvo/phones","h":{"x-kuvo-route-version":"1"},"end":true}), None,
            ).await;
            assert_eq!(status, 200);
            let roster = phones["phones"].as_array().unwrap();
            let own = roster.iter().find(|row| row["key"] == grant_key).unwrap();
            assert_eq!(own["you"], true);
            assert_eq!(own["kind"], "desktop");
            assert_eq!(own["name"], "Member's app");
            let (status, denied) = wire_request(
                &mut client, session,
                json!({"t":"req","id":302,"m":"POST","p":"kuvo/devices/pair","h":{"x-kuvo-route-version":"1"},"end":true}),
                Some(pair(&grant_key, "Member's app")),
            ).await;
            assert_eq!(status, 403);
            assert_eq!(denied["message"], "Only Kuvo on this computer can add it to your devices.");
        }

        let (status, _) = request(&member, "POST", "kuvo/phones/remove",
            Some(json!({"phones":[{"key":grant_key,"pairing":"former"}]})), true).await;
        assert_eq!(status, 200);
        wait_for_roster(&member, &keys).await;

        let old_endpoint = destinations.lock().await[&host(3).address].clone();
        returning.kill().await.unwrap();
        old_endpoint.closed().await;
        verify_phone_sync(&url, &grant_key).await;
        let (status, removed) = wire_request(
            &mut member_client,
            admin_session,
            json!({"t":"req","id":301,"m":"POST","p":"kuvo/phones/remove","h":{"x-kuvo-route-version":"1"},"end":true}),
            Some(json!({"phones":[{"key":grant_key,"pairing":pairing}]})),
        )
        .await;
        assert_eq!(status, 200, "{removed}");
        wait_closed(&mut client, main_session).await;
        wait_for_roster(&member, std::slice::from_ref(&admin_key)).await;
        assert!(
            open_desktop(&mut client, host(2), pairing.clone())
                .await
                .is_none()
        );
        assert!(open_desktop(&mut client, host(1), pairing.clone()).await.is_none());
        let (status, info) = wire_request(
            &mut member_client, admin_session,
            json!({"t":"req","id":303,"p":"kuvo/info","h":{"x-kuvo-route-version":"1"},"end":true}), None,
        ).await;
        assert_eq!(status, 200);
        assert_eq!(info["name"], "Computer 2");
        assert_eq!(
            setup_of(&c)["shared"]["membershipAndAccess"]["sequence"],
            3
        );
        let primary_endpoint = destinations.lock().await[&host(1).address].clone();
        primary.kill().await.unwrap();
        primary_endpoint.closed().await;

        let (_reconnected, new) = start(&c).await;
        wait_for_roster(&new, std::slice::from_ref(&admin_key)).await;
        let accepted = setup_of(&c);
        let signed =
            documents::verify(serde_json::from_value(accepted["setupReplica"].clone()).unwrap())
                .unwrap();
        assert_eq!(encode(&signed.origin), signing_key(1));
        assert_eq!(accepted["shared"]["membershipAndAccess"]["sequence"], 4);
        assert!(
            time::timeout(Duration::from_secs(2), open_desktop(&mut client, host(3), pairing))
                .await
                .expect("the returning computer refused the removed desktop at once")
                .is_none()
        );
        let (status, refused) = request(&new, "POST", "kuvo/devices/pair", Some(pair(&grant_key, "Member's app")), true).await;
        assert_eq!(status, 409);
        assert_eq!(refused["reason"], "removed");
        let (status, waiting) = request(&new, "POST", "kuvo/devices/pair", Some(pair(&encode(&public(6)), "New app")), true).await;
        assert_eq!(status, 503, "{waiting}");
        assert_eq!(waiting["message"], "Computer 1 isn't answering. This app reaches your other computers once it does.");
        wait_for_roster(&new, std::slice::from_ref(&admin_key)).await;

    })
    .await
    .expect("the returning member gets the signed revocation without its main");
}

/// The item can be here before the conversation that works on it is heard of: an open list
/// narrowed to a coding agent takes the item in as soon as the other computer says it's one of its.
#[tokio::test]
async fn an_open_work_queue_list_by_owner_follows_a_conversation_told_after_its_item() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(home.path(), &url, 1, Some(2));
        queue::put_items(home.path(), queue::OWN, "usr_you", &json!([{
            "id":"wqi_abcdefghijklmnopqrst","title":"Worked on far away","status":"todo",
            "sessions":[{"session":"ses_far","title":"Far"}],
        }]));
        let _relay = run_relay(listener);
        let (_child, record) = start(home.path()).await;
        let peer = connecting_client(&url, 2, vec![host(1)]).await;
        let mail = |v: Value| Envelope(v.as_object().unwrap().clone());
        let session = |id: &str| json!({"id":id,"agent":"claude-code","actions":["open"],"facts":{
            "kind":"chat","directory":"/work","title":id,"created":1,"updated":2,
        }});
        let lists = |at: i64, sessions: Value| mail(json!({"at":at,"setupLists":{
            "at":at,"sessions":sessions,"projects":[],"queues":[],"waiting":[],
            "catalog":{"agents":[],"offered":{"known":{"engine":false,"agents":false},"models":[]}},
        }}));
        let at = system_clock();
        peer.sender.mail(host(1), mail(json!({"at":at,"agents":{"at":at,"list":[],
            "features":["line.setup-lists",kuvo_peers::WORK_QUEUE_SNAPSHOTS,kuvo_peers::WORK_QUEUE_MAIN]}}))).await.unwrap();
        peer.sender.mail(host(1), lists(at, json!([session("ses_other")]))).await.unwrap();
        // The other computer is known, reached and told of its lists: nothing else changes after.
        loop {
            let (_, location) = request(&record, "GET", "kuvo/sessions/ses_other/location", None, false).await;
            if location["on"]["id"] == encode(&public(2)) { break }
            time::sleep(Duration::from_millis(50)).await;
        }
        let route = "kuvo/work-queue/events?owner=all&counts=1&owners=claude-code";
        get_after_loading(&record, "kuvo/work-queue?owner=all&counts=1", true, "The Work Queue is still starting.").await;
        let (status, mut line) = request_start(&record, "GET", route, None, true).await;
        assert_eq!(status, 200);
        assert_eq!(next_line(&mut line).await["items"], json!([]));
        // (Whatever its start still brings has come.)
        while time::timeout(Duration::from_secs(3), next_line(&mut line)).await.is_ok() {}

        peer.sender.mail(host(1), lists(at + 1, json!([session("ses_far"), session("ses_other")]))).await.unwrap();
        let shown = time::timeout(HUNG, next_line(&mut line)).await.expect("the open list was never told");
        assert_eq!(shown["items"][0]["title"], "Worked on far away", "{shown}");
        assert_eq!(shown["ownerFilters"], json!([{"kind":"you","id":"usr_you","name":"Your own"},
            {"kind":"agent","id":"claude-code","name":"Claude Code"}]));
    }).await.expect("the open list follows whose the item is");
}

/// Two residents with a loopback relay. Only the installed agent (a version script)
/// and its saved sign-in and model list stand in. Neither computer starts a turn.
#[cfg(unix)]
#[tokio::test]
async fn before_sign_in_the_picker_offers_the_other_computers_visible_models_in_order() {
    use kuvo_agents::catalog::{Model, Models};
    use std::os::unix::fs::PermissionsExt;

    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let _relay = run_relay(listener);
        let user = support::user_folder(&a);
        let program = user.join(".local/bin/codex");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "#!/bin/sh\necho codex-cli 1.0.0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        write(&user, ".codex/auth.json", json!({"OPENAI_API_KEY":"test-only"}));
        let identity = format!("api-key:{}", hex_of(&Sha256::digest(b"test-only")[..8]));
        let model = |id: &str, name: &str| Model {
            id: id.into(), name: name.into(), efforts: vec!["high".into()], ..Model::default()
        };
        let saved = Models {
            complete: true,
            models: vec![
                Model { hidden: true, ..model("archive", "Archive Helper") },
                Model { retiring: true, ..model("early", "Early Preview") },
                model("zenith", "Zenith"), model("lake", "Lake"),
            ],
            ..Models::default()
        };
        write(&a, "run/agents/codex/catalogs/codex-cli.json", json!({"identity":identity,"models":saved}));
        write(&b, "agents/sessions/ses_old/session.json", json!({
            "id":"ses_old","title":"Earlier","location":{"directory":b},"time":{"created":1,"updated":2},
            "metadata":{"kuvoAgent":"codex"},"model":{"providerID":"codex-cli","id":"archive"}
        }));
        let env = &[("KUVO_TEST_PATH_ONLY", "1")];
        let (_a, here) = start_with(&a, env).await;
        let (_b, there) = start_with(&b, env).await;
        let (status, local) = request(&here, "GET", "kuvo/models/offered", None, true).await;
        assert_eq!(status, 200, "{local}");
        let rows = local["models"].as_array().unwrap();
        assert_eq!(rows[0]["hidden"], true);
        assert_eq!(rows[1]["retiring"], true);
        let remote = loop {
            let (status, reply) = request(&there, "GET", "kuvo/models/offered?signIns=1", None, true).await;
            assert_eq!(status, 200, "{reply}");
            if reply["toSignIn"][0]["needs"]["account"]["id"] == "codex-cli" { break reply; }
            tokio::task::yield_now().await;
        };
        assert_eq!(remote["startsOn"]["model"], json!({"providerID":"codex-cli","id":"zenith"}));
        assert_eq!(remote["toSignIn"][0]["models"], json!(&rows[2..]));
        let (status, old) = request(&there, "GET", "kuvo/sessions/models?sessions=ses_old", None, true).await;
        assert_eq!(status, 200, "{old}");
        assert_eq!(old["sessions"]["ses_old"]["name"], "Archive Helper", "{old}");
    }).await.expect("the signed-in computer's models reached the other picker");
}

#[tokio::test]
async fn another_computers_session_is_in_the_first_state_after_restart_and_stays_visible_away() {
    let _turn = beside_others().await;
    const ACTIVE: &str = "ses_active";
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        write(&b, "run/lists/sessions.json", json!({
            "epoch":"b","seq":1,"floor":0,"gone":{},"sessions":{
                SESSION:{"seq":1,"facts":{
                    "kind":"chat","directory":"/scratch","title":"Peer's session",
                    "created":10,"updated":20,"asked":30,"running":true,
                },"place":"bridge"},
                ACTIVE:{"seq":1,"facts":{
                    "kind":"chat","directory":"/scratch","title":"Active session",
                    "created":10,"updated":21,"running":true,
                },"place":"bridge"}
            },"projects":{},"needsYou":[{"session":SESSION,"asks":{"kind":"question","summary":"asks for a choice"}}]
        }));
        let (mut a_process, a_record) = start(&a).await;
        let key = encode(&public(2));
        let pending = json!([{"id":key,"name":"Computer 2"}]);
        let (status, mut states) = request_start(&a_record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        assert_eq!(next_line(&mut states).await["pendingComputers"], pending);
        // (And as an app follows it: only the rows changed, put together.)
        let (status, mut changes) = request_start(&a_record, "GET", "kuvo/setup/sessions/list/events?changes=rows", None, false).await;
        assert_eq!(status, 200);
        let mut together = next_line(&mut changes).await;
        assert_eq!(together["full"], true);
        for (route, field) in [
            ("kuvo/setup/sessions/events", "sessions"),
            ("kuvo/setup/waiting/events", "waiting"),
            ("kuvo/setup/notices/events", "notices"),
        ] {
            let (status, mut watch) = request_start(&a_record, "GET", route, None, false).await;
            assert_eq!(status, 200, "{route}");
            let state = next_line(&mut watch).await;
            assert_eq!(state["pendingComputers"], pending, "{route}");
            assert_eq!(state[field], json!([]), "{route}");
        }
        let destinations = Destinations::default();
        let _relay = run_relay_with(listener, destinations.clone());
        let b_process = start_peer_projection(&b, &url).await;
        loop {
            let state = next_line(&mut states).await;
            if state["sessions"][SESSION]["computer"]["id"] == key {
                assert_eq!(state["needsYou"][0]["asks"]["summary"], "asks for a choice");
                assert_eq!(state["pendingComputers"], json!([]));
                put_together(&a_record, &mut changes, &mut together).await;
                break;
            }
        }
        drop(states);
        drop(changes);
        let file = format!("run/peers/{key}/lists-v1.json");
        let copy = read(&a, &file);
        assert_eq!(copy["sessions"].as_array().unwrap().len(), 2);

        a_process.kill().await.unwrap();
        let endpoint = destinations.lock().await[&host(2).address].clone();
        drop(b_process);
        endpoint.closed().await;
        // Re-open the real kept copy with both computers silent. Age only the recorded times, so
        // the away scenario is deterministic and does not wait a minute on the wall clock.
        let old = kuvo_peers::setup_lists::system_clock() - 190_000;
        let mut copy = copy;
        copy["seen"] = old.into();
        write(&a, &file, copy);
        write(&a, "run/peer-reach.json", json!({(&key):old + 10}));
        let (_restarted, record) = start(&a).await;
        let (status, mut states) = request_start(&record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        let first = next_line(&mut states).await;
        let (status, mut changes) = request_start(&record, "GET", "kuvo/setup/sessions/list/events?changes=rows", None, false).await;
        assert_eq!(status, 200);
        let mut together = next_line(&mut changes).await;
        assert_eq!(first["pendingComputers"], json!([]));
        assert_eq!(first["sessions"][SESSION]["on"], json!({
            "id":key,"name":"Computer 2","away":true,"lastSeen":old,"actions":[],
        }));
        let (status, location) = request(&record, "GET", &format!("kuvo/sessions/{SESSION}/location"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(location["on"], first["sessions"][SESSION]["on"]);
        let counts = get_after_loading(&record, "kuvo/setup/waiting/counts", false,
            "The waiting counts aren’t ready yet.").await;
        assert_eq!(counts["dock"], 1);
        assert_eq!(counts["pendingComputers"], json!([]));
        let (status, mut waiting) = request_start(&record, "GET", "kuvo/setup/waiting/events", None, false).await;
        assert_eq!(status, 200);
        let waiting = next_line(&mut waiting).await;
        assert_eq!(waiting["pendingComputers"], json!([]));
        assert_eq!(waiting["waiting"][0]["session"], SESSION);
        assert_eq!(waiting["waiting"][0]["away"], true);

        let (status, computers) = request(&record, "GET", "kuvo/computers", None, false).await;
        assert_eq!(status, 200);
        assert_eq!(computers["computers"][1]["reach"], "away");
        assert_eq!(computers["computers"][1]["working"], 0);
        let _returned = start_peer_projection(&b, &url).await;
        loop {
            let state = next_line(&mut states).await;
            if state["sessions"][SESSION]["on"]["away"] == false {
                assert_eq!(state["sessions"][SESSION]["on"], json!({
                    "id":key,"name":"Computer 2","away":false,"actions":["open","manage"],
                }));
                put_together(&record, &mut changes, &mut together).await;
                break;
            }
        }
        let (status, computers) = request(&record, "GET", "kuvo/computers", None, false).await;
        assert_eq!(status, 200);
        let peers = computers["computers"].as_array().unwrap();
        assert_eq!(peers[0]["reach"], "connected");
        assert_eq!(peers[0]["working"], 0);
        assert_eq!(peers[1]["address"], encode(&address_of(&[52; 32])));
        assert_eq!(peers[1]["relay"], url);
        assert_eq!(peers[1]["reach"], "connected");
        assert_eq!(peers[1]["working"], 1);
        assert_eq!(peers[1]["atWork"], json!([{"id":ACTIVE,"title":"Active session"}]));
    }).await.expect("two boxes share the session and reopen its kept snapshot");
}

/// Another computer's untitled conversation and unnamed project come with the words to show for
/// them, and its chats and pinned ones are cut in the one order they show in, which "Show more"
/// opens whole, as they change there too.
#[tokio::test]
async fn another_computers_chats_and_pinned_are_named_and_cut_here() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let row = |facts: Value| json!({"seq":1,"facts":facts,"place":"bridge"});
        let chat = |updated: u64, more: Value| {
            let mut facts = json!({"kind":"chat","directory":"/scratch","created":1,"updated":updated});
            facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            row(facts)
        };
        let mut sessions = serde_json::Map::new();
        for n in 1..=6u64 {
            sessions.insert(format!("ses_chat{n}"), chat(n * 10, json!({"title":format!("Chat {n}")})));
        }
        sessions.insert("ses_chat7".into(), chat(70, json!({})));
        sessions.insert("ses_chat1".into(), chat(10, json!({"title":"Chat 1","line":["ses_chat7"]})));
        sessions.insert("ses_kept".into(), chat(1, json!({"title":"Kept at hand","pinned":true})));
        sessions.insert("ses_away".into(), chat(99, json!({"title":"Put away","archived":true})));
        sessions.insert("ses_work".into(), row(json!({
            "kind":"project","directory":"/work/garden","project":"/work/garden","title":"Plant","created":1,"updated":5,"pinned":true,
        })));
        write(&b, "run/lists/sessions.json", json!({
            "epoch":"b","seq":1,"floor":0,"gone":{},"sessions":sessions,
            "projects":{"/work/garden":{"asking":0,"working":0,"shown":["ses_work"],"total":1,"updated":5}},"needsYou":[]
        }));
        let (_a_process, record) = start(&a).await;
        let (status, mut states) = request_start(&record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        let before = next_line(&mut states).await;
        assert_eq!(before["chats"], json!({"shown":[],"total":0}));
        let _relay = run_relay_with(listener, Destinations::default());
        let b_process = start_peer_projection(&b, &url).await;
        let state = loop {
            let state = next_line(&mut states).await;
            if state["chats"]["total"] == 8 {
                break state;
            }
        };
        assert_eq!(state["chats"], json!({
            "shown":["ses_kept","ses_chat7","ses_chat6","ses_chat5","ses_chat4","ses_chat3"],
            "total":8,"updated":70,"more":{"cursor":"m5000.0","count":2},
        }));
        assert_eq!(state["pinned"], json!({"shown":["ses_work","ses_kept"],"total":2,"updated":5}));
        assert_eq!(state["sessions"]["ses_chat7"]["displayTitle"], "New Session");
        assert_eq!(state["sessions"]["ses_chat7"].get("title"), None);
        let project = format!("{}:/work/garden", encode(&public(2)));
        assert_eq!(state["projects"][&project]["displayName"], "garden");
        // (It tells of its own title alone: the words to show are each reader's own computer's.)
        let mail = read(&a, &format!("run/peers/{}/lists-v1.json", encode(&public(2))));
        assert!(mail["sessions"].as_array().unwrap().iter().all(|row| row["facts"].get("displayTitle").is_none()));

        let more = |cursor: &str| format!("kuvo/sessions/page?project=chats&cursor={cursor}");
        let (status, all) = request(&record, "GET", &more("m5000.0"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(all, json!({
            "project":"chats","total":8,"more":null,
            "sessions":["ses_kept","ses_chat7","ses_chat6","ses_chat5","ses_chat4","ses_chat3","ses_chat2","ses_chat1"],
        }));
        // This computer's own list has none of them.
        let (status, own) = request(&record, "GET", &more("s5000.0"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(own["total"], 0);
        // For an app that draws what a session started under it, that one is only there.
        let (status, mut under) = request_start(&record, "GET", "kuvo/setup/sessions/list/events?started=under&changes=rows", None, false).await;
        assert_eq!(status, 200);
        let under = next_line(&mut under).await;
        assert_eq!(under["sessions"]["ses_chat7"]["subSessions"], json!(["ses_chat1"]));
        assert_eq!((&under["chats"]["total"], &under["chats"]["more"]), (&json!(7), &json!({"cursor":"u5000.0","count":1})));
        let (status, all) = request(&record, "GET", &more("u5000.0"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(all["sessions"], json!(["ses_kept","ses_chat7","ses_chat6","ses_chat5","ses_chat4","ses_chat3","ses_chat2"]));

        // One given a title there and two archived: named as it is now, and nothing more to show.
        let mut local = kuvo_peers::lists::Local::load(&b.join("run"));
        local.bots = Some(Default::default());
        let list = local.list.as_mut().unwrap();
        list.seq += 1;
        for (id, row) in [
            ("ses_chat7", chat(70, json!({"title":"Holiday plans"}))),
            ("ses_chat6", chat(60, json!({"title":"Chat 6","archived":true}))),
            ("ses_kept", chat(1, json!({"title":"Kept at hand","archived":true,"pinned":true}))),
        ] {
            list.sessions.insert(id.into(), Arc::new(serde_json::from_value(row).unwrap()));
        }
        b_process.local(local).await;
        let state = loop {
            let state = next_line(&mut states).await;
            if state["chats"]["total"] == 6 {
                break state;
            }
        };
        assert_eq!(state["chats"], json!({
            "shown":["ses_chat7","ses_chat5","ses_chat4","ses_chat3","ses_chat2","ses_chat1"],"total":6,"updated":70,
        }));
        assert_eq!(state["sessions"]["ses_chat7"]["displayTitle"], "Holiday plans");
        assert_eq!(state["pinned"]["shown"], json!(["ses_work"]));
    })
    .await
    .expect("two computers name and cut the chats and pinned ones");
}

#[tokio::test]
async fn menu_bar_shows_peer_projects_and_bots_and_accepts_older_announcements() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture_roster(&a, &url, 1, &[1, 2, 3]);
        fixture_roster(&b, &url, 2, &[1, 2, 3]);
        write(&b, "run/lists/sessions.json", json!({
            "epoch":"b","seq":1,"floor":0,"gone":{},"sessions":{
                "ses_active":{"seq":1,"facts":{
                    "kind":"project","project":"/scratch/project","directory":"/scratch/worktree",
                    "title":"Earlier title","bot":"bot_scout","created":10,"updated":21,"running":true,
                },"place":"bridge"},
                "ses_remote":{"seq":1,"facts":{
                    "kind":"project","project":"/scratch/project","directory":"/scratch/project",
                    "title":"Work for another computer's bot","bot":"bot_remote","created":10,"updated":17,"running":true,
                },"place":"bridge"},
                "ses_remoteask":{"seq":1,"facts":{
                    "kind":"project","project":"/scratch/project","directory":"/scratch/project",
                    "title":"Question for another computer's bot","bot":"bot_remote","created":10,"updated":17,"asked":25,
                },"place":"bridge"},
                "ses_ask":{"seq":1,"facts":{
                    "kind":"project","project":"/scratch/project","directory":"/scratch/project",
                    "title":"Waiting session","bot":"bot_scout","created":10,"updated":20,"asked":30,
                },"place":"bridge"}
            },"projects":{"/scratch/project":{"name":"Named project","asking":2,"working":2}},
            "needsYou":[
                {"session":"ses_ask","asks":{"kind":"question","summary":"asks for a choice"}},
                {"session":"ses_remoteask","asks":{"kind":"question","summary":"asks for another choice"}}
            ]
        }));
        let (_resident, record) = start(&a).await;
        let on_relay = Destinations::default();
        let _relay = run_relay_with(listener, on_relay.clone());
        let b_process = start_peer_projection_with(&b, &url, &[1, 3]).await;
        let mut local = kuvo_peers::lists::Local::load(&b.join("run"));
        local.bots = Some(serde_json::from_value(json!({
            "bot_scout":{"session":"ses_bot","name":"Scout","now":{"asking":0,"working":0,"state":"idle","since":1}}
        })).unwrap());
        // The updated title identifies this exact publication even when the bot field regresses.
        let active = local.list.as_mut().unwrap().sessions.get_mut("ses_active").unwrap();
        Arc::make_mut(active).facts.title = Some("Active session".into());
        b_process.local(local.clone()).await;
        let older = connecting_client(&url, 3, vec![host(1), host(2)]).await;
        // The relay keeps nothing for a computer that isn't on it yet, and this one says it once.
        while { let on = on_relay.lock().await; [1, 2].iter().any(|key| !on.contains_key(&host(*key).address)) } {
            time::sleep(Duration::from_millis(10)).await;
        }
        let at = system_clock();
        let mail = json!({"at":at,"agents":{"at":at,"list":[
            {"session":"ses_remotebot","kind":"bot","id":"bot_remote","name":"Remote Scout"}
        ],"computer":{
            "working":1,"atWork":[{"id":"ses_old","title":"Old active"}],
            "waiting":1,"asking":[{"id":"ses_oldask","title":"Old waiting","asks":"asks a question"}]
        }}});
        older.sender.mail(host(1), Envelope(mail.as_object().unwrap().clone())).await.unwrap();
        older.sender.mail(host(2), Envelope(mail.as_object().unwrap().clone())).await.unwrap();
        // The menu includes the Work Queue's waiting count: subscribe once the
        // box can answer it, rather than expecting a count during startup.
        get_after_loading(&record, "kuvo/box/at-work", false,
            "The Work Queue is still starting.").await;
        let (status, mut states) = request_start(&record, "GET", "kuvo/box/at-work/events", None, false).await;
        assert_eq!(status, 200);
        loop {
            let state = next_line(&mut states).await;
            let b = &state["computers"][1];
            let old = &state["computers"][2];
            // Wait for the latest publication, not the first announcement while the bot list
            // is still being read. The older computer never reports a project or a bot.
            if b["sessions"][0]["title"] == "Active session" && old["working"] == 1 {
                assert_eq!(b["sessions"][0], json!({
                    "id":"ses_active","title":"Active session","project":"Named project","bot":"Scout"
                }));
                assert_eq!(b["asking"][0], json!({
                    "id":"ses_ask","title":"Waiting session","project":"Named project","bot":"Scout","asks":"asks for a choice"
                }));
                assert_eq!(old["sessions"], json!([{"id":"ses_old","title":"Old active"}]));
                assert_eq!(old["asking"], json!([{"id":"ses_oldask","title":"Old waiting","asks":"asks a question"}]));
                break;
            }
        }
        // A bot name changes without changing the state or title of any linked conversation.
        local.bots.as_mut().unwrap().get_mut("bot_scout").unwrap().name = Some("Renamed Scout".into());
        b_process.local(local).await;
        loop {
            let state = next_line(&mut states).await;
            let b = &state["computers"][1];
            if b["sessions"][0]["bot"] == "Renamed Scout" && b["sessions"][1]["bot"] == "Remote Scout" {
                assert_eq!(b["sessions"][1], json!({
                    "id":"ses_remote","title":"Work for another computer's bot","project":"Named project","bot":"Remote Scout"
                }));
                assert_eq!(b["asking"][1], json!({
                    "id":"ses_remoteask","title":"Question for another computer's bot","project":"Named project","bot":"Remote Scout","asks":"asks for another choice"
                }));
                assert_eq!(b["asking"][0]["bot"], "Renamed Scout");
                assert_eq!(b["sessions"][0]["project"], "Named project");
                break;
            }
        }
        let mut renamed = mail;
        renamed["at"] = (at + 1).into();
        renamed["agents"]["at"] = (at + 1).into();
        renamed["agents"]["list"][0]["name"] = "Renamed Remote Scout".into();
        older.sender.mail(host(2), Envelope(renamed.as_object().unwrap().clone())).await.unwrap();
        loop {
            let state = next_line(&mut states).await;
            let b = &state["computers"][1];
            if b["sessions"][1]["bot"] == "Renamed Remote Scout" {
                assert_eq!(b["asking"][1]["bot"], "Renamed Remote Scout");
                break;
            }
        }
    }).await.expect("menu bar shows the current and older peer announcements");
}

#[tokio::test]
async fn computers_show_only_valid_facts_from_the_latest_announcement() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture_roster(home.path(), &url, 1, &[1, 2, 3]);
        let (_resident, record) = start(home.path()).await;
        let (_, before) = request(&record, "GET", "kuvo/computers", None, false).await;
        for row in &before["computers"].as_array().unwrap()[1..] {
            assert_eq!(row["reach"], "connecting");
            assert!(row.get("working").is_none());
        }
        let (status, mut listing) =
            request_start(&record, "GET", "kuvo/setup/sessions/events", None, false).await;
        assert_eq!(status, 200);
        let pending = |key| json!({"id":encode(&public(key)), "name":format!("Computer {key}")});
        assert_eq!(
            next_line(&mut listing).await["pendingComputers"],
            json!([pending(2), pending(3)])
        );
        let _relay = run_relay(listener);
        // The sender's welcome says nothing about Computer 1. Once Computer 1
        // hears from the relay that Computer 3 is away, it can receive both mails.
        let (status, mut computers) =
            request_start(&record, "GET", "kuvo/computers/events", None, false).await;
        assert_eq!(status, 200);
        loop {
            let state = next_line(&mut computers).await;
            let never_heard = &state["computers"][2];
            if never_heard["reach"] == "away" {
                assert!(never_heard.get("working").is_none());
                break;
            }
        }
        let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
        let at = system_clock();
        let send = |at, computer| {
            let sender = peer.sender.clone();
            async move {
                let mail = json!({
                    "at":at,"agents":{"at":at,"list":[],"features":["line.setup-lists"],"computer":computer}
                });
                sender
                    .mail(host(1), Envelope(mail.as_object().unwrap().clone()))
                    .await
                    .unwrap();
            }
        };
        send(
            at,
            json!({
                "system":"Ubuntu 24.04.1 LTS","engine":"1.19.2","version":"1.0.0","working":2,
                "agents":{"state":"down","why":"outdated","extra":"ignored"},
                "extra":"ignored"
            }),
        )
        .await;
        // An older message can refresh reach, but must never replace computer facts.
        send(at - 1, json!({"version":"old","working":9})).await;
        // A check for an unknown revision gets a reply after both announcements
        // have been processed. The first connected row alone could precede the older one.
        let check = json!({"at":at,"agentsAt":at - 2});
        peer.sender
            .mail(host(1), Envelope(check.as_object().unwrap().clone()))
            .await
            .unwrap();
        loop {
            match peer.events.recv().await.unwrap() {
                Event::Mail { envelope, .. } if envelope.0.get("ask") == Some(&json!("agentsFull")) => break,
                Event::Unreachable(_) => panic!("the relay couldn't deliver to Computer 1"),
                _ => {}
            }
        }
        let (status, state) = request(&record, "GET", "kuvo/computers", None, false).await;
        assert_eq!(status, 200);
        let row = &state["computers"][1];
        assert_eq!(row["reach"], "connected");
        assert_eq!(row["version"], "1.0.0");
        assert_eq!(row["engine"], "1.19.2");
        assert_eq!(row["system"], "Ubuntu 24.04.1 LTS");
        assert_eq!(row["working"], 2);
        assert_eq!(announced(home.path())[encode(&public(2))]["at"], at);
        assert_eq!(row["agents"], json!({"state":"down","why":"outdated"}));
        // (A computer that says it serves only the setup's lists is older than this app;
        // this one, serving what its kuvo/info says, isn't.)
        assert_eq!(row["compatibility"]["state"], "held");
        assert!(row["compatibility"]["missing"].as_array().unwrap().contains(&json!("messages.send")));
        assert_eq!(state["computers"][0]["compatibility"], json!({"state": "open"}));
        send(
            at + 1,
            json!({
                "version":"1.0.1","system":"x".repeat(81),"engine":7,"working":10001,
                "agents":{"state":"down","why":"unknown"}
            }),
        )
        .await;
        loop {
            let state = next_line(&mut computers).await;
            let row = &state["computers"][1];
            assert_ne!(row["version"], "old");
            if row["version"] == "1.0.1" {
                for omitted in ["system", "engine", "working"] {
                    assert!(row.get(omitted).is_none(), "{row}");
                }
                assert_eq!(row["agents"], json!({"state":"down"}));
                break;
            }
        }
        let peer_file = announced(home.path());
        assert_eq!(
            peer_file[encode(&public(2))]["computer"],
            json!({
                "version":"1.0.1","agents":{"state":"down"}
            })
        );
        let (status, mut listing) =
            request_start(&record, "GET", "kuvo/setup/sessions/events", None, false).await;
        assert_eq!(status, 200);
        let state = next_line(&mut listing).await;
        assert_eq!(state["sessions"], json!([]));
        assert_eq!(state["pendingComputers"], json!([pending(2)]));
    })
    .await
    .expect("both peer announcements reach the computer list");
}

/// The processor time a process has had so far (seconds).
fn cpu_seconds(pid: u32) -> f64 {
    #[cfg(windows)]
    {
        let processes = kuvo_os::process::process_table().unwrap();
        processes.iter().find(|row| row.pid == pid).unwrap().cpu_ms.unwrap() as f64 / 1000.0
    }
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let fields: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split_whitespace().collect();
        (fields[11].parse::<f64>().unwrap() + fields[12].parse::<f64>().unwrap()) / 100.0
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let out = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .split(':')
            .fold(0.0, |total, part| total * 60.0 + part.parse::<f64>().unwrap())
    }
}

/// Until the process has settled (what its start, or what came before, began is done): two seconds
/// in a row with under `busy` seconds of processor time in each, as quiet as the measurement after
/// it asks. Panics if it's still busy after `limit`.
#[cfg(unix)]
async fn settled(pid: u32, busy: f64, limit: Duration) {
    let deadline = std::time::Instant::now() + limit;
    let (mut last, mut quiet) = (cpu_seconds(pid), 0);
    while quiet < 2 {
        time::sleep(Duration::from_secs(1)).await;
        let now = cpu_seconds(pid);
        quiet = if now - last < busy { quiet + 1 } else { 0 };
        assert!(
            quiet == 2 || std::time::Instant::now() < deadline,
            "{pid} was still busy after {limit:?}: {:.2}s of processor time in its last second",
            now - last
        );
        last = now;
    }
}

/// The memory a process holds now, as the system's activity monitor shows it (MB): its own,
/// not its program's code mapped from disk.
#[cfg(unix)]
fn memory_megabytes(pid: u32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        status.lines().find_map(|line| line.strip_prefix("RssAnon:"))
            .and_then(|kb| kb.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map_or(0, |kb| kb / 1024)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = std::process::Command::new("top")
            .args(["-l", "1", "-pid", &pid.to_string(), "-stats", "mem"])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let said = text.lines().last().unwrap_or_default().trim().trim_end_matches(['+', '-']);
        let (number, unit) = said.split_at(said.len().saturating_sub(1));
        let number = number.parse::<f64>().unwrap_or(0.0);
        (match unit { "G" => number * 1024.0, "M" => number, "K" => number / 1024.0, _ => 0.0 }) as u64
    }
}

/// The record of `count` outputs made in conversations, as a computer that has worked a while
/// keeps it (the Mini had about 49,000 on 11-29).
fn many_outputs(home: &Path, count: usize) {
    use kuvo_services::artifacts::database::ArtifactDatabase;
    let root = home.join("artifacts");
    fs::create_dir_all(&root).unwrap();
    ArtifactDatabase::open(&root).unwrap().write(|database| {
        for i in 0..count {
            let path = format!("/scratch/project/src/module_{}/file_{i}.rs", i % 97);
            let id = kuvo_services::artifacts::ArtifactStore::id_of(&path);
            let header = json!({
                "id": id, "path": path,
                "name": format!("file_{i}.rs"), "kind": "code", "type": "text/plain",
                "where": {"bots": [], "sessions": [format!("ses_fixture{:04}", i % 300)], "groups": []},
                "pinned": null, "gone": null, "updated": "2026-11-20T10:00:00.000Z",
            });
            let version = json!({
                "n": 1, "at": "2026-11-20T10:00:00.000Z",
                "by": {"kind": "agent", "session": format!("ses_fixture{:04}", i % 300), "agent": "claude"},
                "via": ["patch"], "edits": 1, "status": "added", "size": 120,
                "hash": format!("sha256:{}", hex_of(&Sha256::digest(path.as_bytes()))), "kept": false,
            });
            database.put(&serde_json::from_value(header).unwrap())?;
            database.put_version(&id, &serde_json::from_value(version).unwrap())?;
        }
        Ok(())
    }).unwrap();
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A computer with 50,000 outputs never copies them to its other computer (they ask it for the page
/// they show), and stays quiet while that computer talks. The whole list, too large for any mail,
/// was built and measured for every mail that came, and never arrived: the other computer showed
/// none of them (#5165, #5206).
#[cfg(unix)]
#[tokio::test]
async fn many_outputs_are_never_copied_to_another_computer_and_cost_nothing_while_it_talks() {
    let turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(home.path(), &url, 1, Some(2));
        many_outputs(home.path(), 50_000);
        let _relay = run_relay(listener);
        let (resident, _record) = start(home.path()).await;
        let pid = resident.id().unwrap();
        let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
        let announce = |at: i64| {
            let mail = json!({"at": at, "agents": {"at": at, "list": [], "features": [
                "line.setup-lists", "library", "line.merged-library", "line.merged-outputs",
                "data.library-change-copy", "outputs.pages",
            ]}});
            Envelope(mail.as_object().unwrap().clone())
        };
        let at = system_clock();
        peer.sender.mail(host(1), announce(at)).await.unwrap();
        let ready = json!({"ask": "library-copy"});
        peer.sender.mail(host(1), Envelope(ready.as_object().unwrap().clone())).await.unwrap();
        // The first copy: the Library's arrives, and nothing of the outputs.
        let mut copied = Vec::new();
        loop {
            if let Some(Event::Mail { envelope, .. }) = peer.events.recv().await {
                copied.extend(envelope.0.keys().filter(|field| field.as_str() == "outputCopy").cloned());
                if envelope.0.contains_key("libraryCopy") { break; }
            }
        }
        // The remaining windows use only this resident and its own relay.
        drop(turn);
        settled(pid, 0.1, Duration::from_secs(60)).await;
        let quiet = cpu_seconds(pid);
        time::sleep(Duration::from_secs(5)).await;
        let quiet = cpu_seconds(pid) - quiet;
        // Its other computer talks as a busy one does: ten mails a second for ten seconds, none
        // changing what this computer has to share.
        let talking = cpu_seconds(pid);
        for n in 1..=100 {
            peer.sender.mail(host(1), announce(at + n)).await.unwrap();
            time::sleep(Duration::from_millis(100)).await;
        }
        let talking = cpu_seconds(pid) - talking;
        while let Ok(Some(event)) = time::timeout(Duration::from_millis(500), peer.events.recv()).await {
            if let Event::Mail { envelope, .. } = event {
                copied.extend(envelope.0.keys().filter(|field| field.as_str() == "outputCopy").cloned());
            }
        }
        eprintln!("processor time: {quiet:.2}s over 5s quiet, {talking:.2}s over 10s of peer mail");
        assert!(copied.is_empty(), "the outputs were copied: {copied:?}");
        assert!(quiet < 0.5, "{quiet:.2}s of processor time over 5 quiet seconds");
        assert!(talking < 1.5, "{talking:.2}s of processor time over 10 seconds of peer mail");
    })
    .await
    .expect("the computer started, shared its Library and was measured");
}

/// The Library can ask before its computer's feature announcement arrives.
/// Both a ready reply and a request invite the other computer to publish.
#[tokio::test]
async fn a_library_request_before_the_announcement_starts_only_one_exchange() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let (url, _relay) = stand_in().await;
        fixture(home.path(), &url, 1, Some(2));
        let file = home.path().join("notes.txt");
        let item = json!({
            "formatVersion":1, "id":kuvo_services::library::LibraryStore::id_of(file.to_str().unwrap()),
            "path":file, "name":"notes.txt", "kind":"document", "type":"text/plain",
            "how":"shown", "session":"ses_notes", "at":"2026-10-26T10:00:00.000Z"
        });
        fs::create_dir_all(home.path().join("library")).unwrap();
        fs::write(home.path().join("library/log.jsonl"), format!("{item}\n")).unwrap();
        let (_resident, record) = start(home.path()).await;
        let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
        let mail = |value: Value| Envelope(value.as_object().unwrap().clone());
        let ask = json!({"ask":"library-copy", "libraryDeltas":true});
        peer.sender.mail(host(1), mail(ask.clone())).await.unwrap();
        let mut invitations = 0;
        let digest = loop {
            let Event::Mail { envelope, .. } = peer.events.recv().await.unwrap() else { continue };
            if envelope.0.get("ask").and_then(Value::as_str) == Some("library-copy")
                || envelope.0.get("libraryReady") == Some(&Value::Bool(true))
            {
                invitations += 1;
            }
            if let Some(mut copy) = envelope.0.get("libraryCopy").cloned() {
                assert_eq!(copy["items"][0]["name"], "notes.txt");
                copy.as_object_mut().unwrap().shift_remove("at");
                break encode(&Sha256::digest(serde_json::to_vec(&copy).unwrap()));
            }
        };
        let at = system_clock();
        peer.sender.mail(host(1), mail(json!({"at":at,"agents":{
            "at":at,"list":[],"computer":{"working":2},"features":[
                "library","line.merged-library","data.library-change-copy","line.copy-deltas"
            ]
        }}))).await.unwrap();
        loop {
            let (_, state) = request(&record, "GET", "kuvo/computers", None, false).await;
            if state["computers"][1]["working"] == 2 { break; }
        }
        // Confirm the saved copy. The next request's reply bounds the first
        // exchange without a timed wait for the absence of a duplicate.
        let mut saved = ask.clone();
        saved["libraryDigest"] = digest.into();
        for message in [saved, ask] {
            peer.sender.mail(host(1), mail(message)).await.unwrap();
        }
        let (mut replies, mut repeated) = (0, 0);
        while replies < 2 {
            let Event::Mail { envelope, .. } = peer.events.recv().await.unwrap() else { continue };
            if envelope.0.get("ask").and_then(Value::as_str) == Some("library-copy") {
                invitations += 1;
            }
            if envelope.0.contains_key("libraryReady") { replies += 1; }
            if envelope.0.contains_key("libraryCopy") { repeated += 1; }
        }
        assert_eq!((invitations, repeated), (1, 0));
    }).await.expect("the peer receives the Library and both replies");
}

/// Observe a complete copy heartbeat on the relay after the initial handshake.
#[tokio::test]
#[ignore = "a real minute on the relay, run by hand"]
async fn measure_an_idle_minute_of_library_and_archive_copies() {
    let _turn = beside_others().await;
    let home = tempfile::tempdir().unwrap();
    let listener = relay_socket().await;
    let url = relay_url(&listener);
    fixture(home.path(), &url, 1, Some(2));
    let _relay = run_relay(listener);
    let (_resident, _record) = start(home.path()).await;
    let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
    let at = system_clock();
    let announce = json!({"at":at,"agents":{"at":at,"list":[],"features":[
        "line.setup-lists", "library", "line.merged-library", "data.library-change-copy",
        "line.merged-archives", "line.archive-revision"
    ]}});
    for mail in [announce, json!({"ask":"library-copy"})] {
        peer.sender
            .mail(host(1), Envelope(mail.as_object().unwrap().clone()))
            .await
            .unwrap();
    }
    let (mut library, mut archive) = (None, None);
    time::timeout(HUNG, async {
        while library.is_none() || archive.is_none() {
            if let Event::Mail { envelope, .. } = peer.events.recv().await.unwrap() {
                if let Some(mut copy) = envelope.0.get("libraryCopy").cloned() {
                    copy.as_object_mut().unwrap().shift_remove("at");
                    library = Some(encode(&Sha256::digest(serde_json::to_vec(&copy).unwrap())));
                }
                if let Some(copy) = envelope.0.get("archiveCopy") {
                    archive = copy["at"].as_i64();
                }
            }
        }
    })
    .await
    .expect("both initial copies arrived");
    // Re-establish readiness as after a reconnect, with the Library already saved.
    let ready = json!({"ask":"library-copy","libraryDigest":library.unwrap()});
    peer.sender
        .mail(host(1), Envelope(ready.as_object().unwrap().clone()))
        .await
        .unwrap();
    let deadline = time::Instant::now() + Duration::from_secs(65);
    let mut confirmed = 0;
    let mut ready = false;
    let mut repeated = Vec::new();
    while let Ok(Some(event)) = time::timeout_at(deadline, peer.events.recv()).await {
        if let Event::Mail { envelope, .. } = event {
            ready |= envelope.0.get("libraryReady") == Some(&Value::Bool(true));
            for key in ["libraryCopy", "archiveCopy"] {
                if envelope.0.contains_key(key) {
                    repeated.push(key);
                }
            }
            if let Some(at) = envelope.0.get("archiveAt") {
                assert_eq!(at.as_i64(), archive);
                confirmed += 1;
            }
        }
    }
    eprintln!("65 seconds after initial copies, {confirmed} confirmations, repeated {repeated:?}");
    assert!(repeated.is_empty());
    assert!(confirmed > 0);
    assert!(
        ready,
        "a peer that only lost its subscription can publish its next edit"
    );
}

/// The other computer reads the handed-over picture from the originating computer's Library,
/// rather than the worktree that has since been removed.
#[tokio::test]
async fn a_library_picture_opens_on_another_computer_after_its_original_is_deleted() {
    let _turn = beside_others().await;
    use kuvo_services::library::LibraryStore;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let (a, b) = (temp.path().join("a"), temp.path().join("b"));
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));

        // A real PNG with uncompressed pixel data, big enough to need multiple
        // peer read replies but still a valid input for macOS's thumbnail maker.
        let bytes = {
            use std::io::Write as _;
            fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
                out.extend((data.len() as u32).to_be_bytes());
                let mut crc = flate2::Crc::new();
                crc.update(kind);
                crc.update(data);
                out.extend(kind);
                out.extend(data);
                out.extend(crc.sum().to_be_bytes());
            }
            let side = 1400u32;
            let mut header = Vec::new();
            header.extend(side.to_be_bytes());
            header.extend(side.to_be_bytes());
            header.extend([8, 2, 0, 0, 0]);
            let mut row = vec![0];
            for _ in 0..side { row.extend([40, 120, 200]); }
            let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
            for _ in 0..side { zlib.write_all(&row).unwrap(); }
            let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
            chunk(&mut png, b"IHDR", &header);
            chunk(&mut png, b"IDAT", &zlib.finish().unwrap());
            chunk(&mut png, b"IEND", &[]);
            assert!(png.len() > 5 * 1024 * 1024);
            png
        };
        let original = a.join("worktree/screenshot.png");
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::write(&original, &bytes).unwrap();
        let id = LibraryStore::id_of(&original.to_string_lossy());
        fs::create_dir_all(a.join("library")).unwrap();
        // The old box saved only the path. The resident migrates it on startup.
        let legacy = json!({
            "id": id, "path": original, "name": "screenshot.png", "kind": "image",
            "type": "image/png", "how": "shown", "session": "ses_peer_picture",
            "at": "2026-11-01T10:00:00.000Z", "formatVersion": 1,
        });
        fs::write(a.join("library/log.jsonl"), format!("{legacy}\n")).unwrap();

        let _relay = run_relay(listener);
        let (_a, _) = start(&a).await;
        let (_b, record) = start(&b).await;
        let key = encode(&public(1));
        let (status, mut states) = request_start(&record, "GET", "kuvo/setup/library/events", None, true).await;
        assert_eq!(status, 200);
        loop {
            let state = next_line(&mut states).await;
            let Some(remote) = state["items"].as_array().unwrap().iter()
                .find(|i| i["id"] == id && i["computer"]["key"] == key && i["originalPath"].is_string())
            else { continue };
            // The announcement may come before the other computer is marked reachable.
            if state["computers"].as_array().unwrap().iter()
                .any(|c| c["key"] == key && c["state"] == "there")
            {
                assert_eq!(remote["there"], true);
                assert_eq!(remote["thumbnail"], true);
                assert_eq!(remote["missing"], false);
                assert_eq!(remote["originalPath"], original.to_string_lossy().as_ref());
                let computer = state["computers"].as_array().unwrap().iter().find(|c| c["key"] == key).unwrap();
                assert_eq!(computer["storeBytes"], bytes.len());
                break;
            }
        }
        fs::remove_file(&original).unwrap();
        let (status, remote) = request(&record, "GET", &format!("kuvo/library/{id}?computer={key}"), None, true).await;
        assert_eq!(status, 200);
        assert_eq!(remote["there"], true);
        assert_eq!(remote["missing"], false);
        let route = format!("kuvo/library/{id}/file?computer={key}");
        let (status, mut reply) = request_start(&record, "GET", &route, None, true).await;
        assert_eq!(status, 200);
        let mut opened = Vec::new();
        reply.read_to_end(&mut opened).await.unwrap();
        assert_eq!(opened, bytes);

        let route = format!("kuvo/library/{id}/thumbnail?computer={key}");
        let (status, mut reply) = request_start(&record, "GET", &route, None, true).await;
        assert_eq!(status, 200);
        let mut thumbnail = Vec::new();
        reply.read_to_end(&mut thumbnail).await.unwrap();
        assert!(thumbnail.starts_with(b"\x89PNG\r\n\x1a\n"), "the remote thumbnail is a PNG");
    }).await.expect("the other computer can see and open the Library picture");
}

/// What a person does on another computer that isn't about the Work Queue works while that is still
/// opening on both, just after they started, and where it can't be read at all (#6888).
#[tokio::test]
async fn another_computers_library_is_changed_while_the_work_queue_is_closed() {
    let _turn = beside_others().await;
    use kuvo_services::library::LibraryStore;
    for unreadable in [false, true] {
        time::timeout(Duration::from_secs(90), async {
            let temp = tempfile::tempdir().unwrap();
            let (a, b) = (temp.path().join("a"), temp.path().join("b"));
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            fixture(&a, &url, 1, Some(2));
            fixture(&b, &url, 2, Some(1));
            let original = a.join("worktree/notes.md");
            fs::create_dir_all(original.parent().unwrap()).unwrap();
            fs::write(&original, "Kept notes").unwrap();
            let id = LibraryStore::id_of(&original.to_string_lossy());
            fs::create_dir_all(a.join("library")).unwrap();
            let row = json!({
                "id": id, "path": original, "name": "notes.md", "kind": "document",
                "type": "text/markdown", "how": "shown", "session": "ses_peer_notes",
                "at": "2026-11-01T10:00:00.000Z", "formatVersion": 1,
            });
            fs::write(a.join("library/log.jsonl"), format!("{row}\n")).unwrap();
            let held: Vec<_> = [&a, &b].into_iter().filter_map(|home| {
                queue::put_items(home, queue::OWN, "usr_you", &json!([]));
                if unreadable {
                    fs::write(home.join(kuvo_store::work_queue::FILE), "not a database ".repeat(300)).unwrap();
                    return None;
                }
                Some(queue::hold(home))
            }).collect();

            let _relay = run_relay(listener);
            let (_a, _) = start(&a).await;
            let (_b, record) = start(&b).await;
            let key = encode(&public(1));
            let (status, mut states) = request_start(&record, "GET", "kuvo/setup/library/events", None, true).await;
            assert_eq!(status, 200);
            loop {
                let state = next_line(&mut states).await;
                if state["items"].as_array().unwrap().iter().any(|item| item["id"] == id && item["computer"]["key"] == key)
                    && state["computers"].as_array().unwrap().iter().any(|each| each["key"] == key && each["state"] == "there")
                {
                    break;
                }
            }
            let (status, said) = request(&record, "POST", &format!("kuvo/library/{id}/hide?computer={key}"), Some(json!({})), true).await;
            assert_eq!(status, 200, "unreadable: {unreadable}: {said}");
            if !unreadable {
                let (status, said) = request(&record, "GET", "kuvo/work-queue?owner=all", None, true).await;
                assert_eq!((status, &said["message"]), (503, &json!("The Work Queue is still starting.")), "it was closed all along");
            }
            // It was done there, once, and nothing is left on its way.
            let receipts = read(&a, "run/work-queue/acted.json");
            let done = receipts.as_object().unwrap().values().filter(|receipt| receipt["answer"]["value"]["id"] == id && receipt["answer"]["status"] == 200);
            assert_eq!(done.count(), 1, "{receipts}");
            assert_eq!(fs::read_dir(b.join("run/work-queue/forward")).unwrap().count(), 0);
            drop(held);
        }).await.unwrap_or_else(|_| panic!("the other computer's Library is changed (unreadable: {unreadable})"));
    }
}

/// A Library too large for one mail reaches your other computer whole, in parts: it was never
/// sent, and the other computer showed the few items it had kept from long before (#5172).
#[tokio::test]
async fn a_large_library_reaches_the_other_computer_whole() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let (a, b) = (temp.path().join("a"), temp.path().join("b"));
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let mut log = String::new();
        for n in 0..1300 {
            let path = format!("/scratch/attachments/ses_fixture{:03}/{n:08x}/Pasted Image {n}.png", n % 40);
            log.push_str(&json!({
                "id": kuvo_services::library::LibraryStore::id_of(&path), "path": path,
                "name": format!("Pasted Image {n}.png"), "kind": "image", "type": "image/png",
                "how": "attached", "session": format!("ses_fixture{:03}", n % 40),
                "at": format!("2026-11-{:02}T10:{:02}:00.000Z", 1 + n % 28, n % 60), "formatVersion": 1,
            }).to_string());
            log.push('\n');
        }
        fs::create_dir_all(a.join("library")).unwrap();
        fs::write(a.join("library/log.jsonl"), &log).unwrap();
        assert!(log.len() > 4 * kuvo_wire::mail::MAX_PLAINTEXT, "the Library needs several mails");
        let _relay = run_relay(listener);
        let (_a, _) = start(&a).await;
        let (_b, _) = start(&b).await;
        let copy = b.join("run/peers").join(encode(&public(1)));
        loop {
            if let Some(kept) = PeerCopies::kept(&copy).and_then(|copies| copies.read("library").ok()?)
                && kept["items"].as_array().is_some_and(|items| items.len() == 1300)
            {
                break;
            }
            time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the other computer keeps the whole Library");
}

/// While another computer's Library is still on its way in parts, the Library says so ("Still
/// getting items from Computer 2…") and lists what came before, never the part that came as if it
/// were the whole; once it's whole, it's listed and the line goes. The box tracked the parts but
/// said nothing (#5172).
#[tokio::test]
async fn a_library_partway_in_is_said_to_be_still_coming() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("a");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(&home, &url, 1, Some(2));
        let _relay = run_relay(listener);
        let (_resident, record) = start(&home).await;
        let peer = connecting_client(&url, 2, vec![host(1)]).await;
        let mail = |value: Value| Envelope(value.as_object().unwrap().clone());
        let at = system_clock();
        peer.sender.mail(host(1), mail(json!({"at": at, "agents": {"at": at, "list": [], "features": [
            "info", "line.setup-lists", "library", "line.merged-library", "data.library-change-copy",
        ]}}))).await.unwrap();
        let copy = |count: usize, at: i64| {
            let items = (0..count).map(|n| {
                let path = format!("/scratch/attachments/ses_fixture{:03}/{n:08x}/Pasted Image {n}.png", n % 40);
                json!({
                    "id": kuvo_services::library::LibraryStore::id_of(&path), "path": path,
                    "name": format!("Pasted Image {n}.png"), "kind": "image", "type": "image/png",
                    "how": "attached", "session": format!("ses_fixture{:03}", n % 40),
                    "at": 1_795_000_000.0 + n as f64, "there": true, "thumbnail": false,
                })
            }).collect::<Vec<_>>();
            json!({"items": items, "sources": {"bots": [], "you": true}, "botNames": {}, "at": at})
        };
        let (status, mut library) = request_start(&record, "GET", "kuvo/setup/library/events", None, true).await;
        assert_eq!(status, 200);
        let client = |state: &Value| state["computers"].as_array().unwrap().iter().find(|computer| computer["key"] == encode(&public(2))).cloned();
        // Its first copy, whole in one mail: one item.
        peer.sender.mail(host(1), mail(json!({"libraryCopy": copy(1, at)}))).await.unwrap();
        loop {
            let state = next_line(&mut library).await;
            if client(&state).is_some_and(|computer| computer["state"] == "there") && state["items"].as_array().unwrap().len() == 1 { break; }
        }
        // A newer one, of 1,300 items, too large for one mail: half its parts come.
        let bytes = serde_json::to_vec(&copy(1300, at + 1)).unwrap();
        let parts = kuvo_peers::parts::split(&bytes).expect("in parts");
        assert!(parts.len() > 2, "several parts");
        let half = parts.len() / 2;
        for part in &parts[..half] {
            peer.sender.mail(host(1), mail(json!({"libraryCopy": {"part": part}, "at": at + 1}))).await.unwrap();
        }
        let partway = loop {
            let state = next_line(&mut library).await;
            if client(&state).is_some_and(|computer| computer["state"] == "receiving") { break state; }
            assert_eq!(state["items"].as_array().unwrap().len(), 1, "only the copy that came whole is listed: {state}");
        };
        assert_eq!(client(&partway).unwrap()["message"], "Still getting items from Computer 2…");
        assert_eq!(partway["items"].as_array().unwrap().len(), 1, "what came whole, not the part that came");
        // The rest: all of it, and the line goes.
        for part in &parts[half..] {
            peer.sender.mail(host(1), mail(json!({"libraryCopy": {"part": part}, "at": at + 1}))).await.unwrap();
        }
        loop {
            let state = next_line(&mut library).await;
            if state["items"].as_array().unwrap().len() == 1000 {
                let computer = client(&state).unwrap();
                assert_eq!(computer["state"], "there", "{computer}");
                assert!(computer.get("message").is_none(), "{computer}");
                assert_eq!(state["more"], true, "the first 1,000 of 1,300");
                break;
            }
        }
        // An older complete multipart must not replace the copy already shown.
        let stale = kuvo_peers::parts::split(&serde_json::to_vec(&copy(1200, at)).unwrap()).unwrap();
        peer.sender.mail(host(1), mail(json!({"libraryCopy": {"part": &stale[0]}, "at": at}))).await.unwrap();
        loop {
            let state = next_line(&mut library).await;
            if client(&state).is_some_and(|computer| computer["state"] == "receiving") { break; }
        }
        for part in &stale[1..] {
            peer.sender.mail(host(1), mail(json!({"libraryCopy": {"part": part}, "at": at}))).await.unwrap();
        }
        loop {
            let state = next_line(&mut library).await;
            if client(&state).is_some_and(|computer| computer["state"] == "there") { break; }
        }
        let kept = PeerCopies::kept(&home.join("run/peers").join(encode(&public(2)))).unwrap().read("library").unwrap().unwrap();
        assert_eq!(kept["items"].as_array().unwrap().len(), 1300);
        assert_eq!(kept["at"], at + 1);
    })
    .await
    .expect("the Library said its copy was coming, then listed it whole");
}

/// A computer that has worked a while keeps thousands of conversations and a hundred worktrees.
/// One conversation at work, outside them all, writes its file again and again: nothing else is
/// read again for it, and its worktrees aren't swept for it (#5165).
#[cfg(unix)]
#[tokio::test]
async fn a_conversation_at_work_outside_the_worktrees_costs_little() {
    let turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        fixture(home.path(), "", 1, None);
        let trees = (0..100)
            .map(|n| json!({"project":"/scratch/project","root":format!("/scratch/trees/tree-{n}"),"branch":format!("kuvo/tree-{n}")}))
            .collect::<Vec<_>>();
        write(home.path(), "box/worktrees.json", json!({"formatVersion":1,"worktrees":trees,"restorable":[]}));
        let conversation = |n: usize, title: &str| {
            json!({"id":format!("ses_fixture{n:04}"),"title":title,"time":{"created":1_700_000_000_000u64 + n as u64},
                "location":{"directory":"/scratch/elsewhere"}})
        };
        for n in 0..1500 {
            let folder = format!("agents/sessions/ses_fixture{n:04}");
            write(home.path(), &format!("{folder}/session.json"), conversation(n, "Fixture"));
            write(home.path(), &format!("{folder}/messages.json"), json!([
                {"type":"assistant","id":format!("msg_{n}"),"time":{"created":1_700_000_100_000u64,"completed":1_700_000_100_000u64 + n as u64}}
            ]));
        }
        let (resident, record) = start(home.path()).await;
        let pid = resident.id().unwrap();
        let (status, _) = request(&record, "GET", "kuvo/worktrees", None, false).await;
        assert_eq!(status, 200);
        // The remaining windows measure only this resident's CPU time.
        drop(turn);
        settled(pid, 0.4, Duration::from_secs(60)).await;
        let busy = cpu_seconds(pid);
        // (Once a second: the Mini's busiest conversations wrote theirs about every ten.)
        for turn in 0..10 {
            write(home.path(), "agents/sessions/ses_fixture0000/session.json", conversation(0, &format!("At work {turn}")));
            time::sleep(Duration::from_secs(1)).await;
        }
        let busy = cpu_seconds(pid) - busy;
        eprintln!("processor time: {busy:.2}s over 10s of one conversation at work");
        // (Each change still lists every conversation again, once: about 0.2s each in a debug
        // build with 1,500 of them. Sweeping the worktrees and reading each transcript again for
        // every change cost four times that.)
        assert!(busy < 4.0, "{busy:.2}s of processor time over 10 seconds");
    })
    .await
    .expect("the computer started and was measured");
}

/// What a box started with `KUVO_TEST_TIMER_REPORT` has counted so far, by name: asked with
/// SIGUSR1, as `protocol/conformance/idle-counter.mjs` asks. None from a release build.
#[cfg(unix)]
async fn counted(home: &Path, pid: u32) -> Option<Value> {
    // (A debug box makes the folder as it starts; a release one counts nothing.)
    if !home.join("run/timer-fires").is_dir() {
        assert!(std::env::var_os("KUVO_TEST_BIN").is_some() || !cfg!(debug_assertions), "a debug box reports what it counted");
        return None;
    }
    let report = home.join(format!("run/timer-fires/{pid}.json"));
    let sequence = |report: &Path| {
        fs::read(report).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .map(|read| (read["sequence"].as_u64().unwrap_or(0), read["timers"].clone()))
    };
    let before = sequence(&report).map_or(0, |(sequence, _)| sequence);
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    files.set_files(vec![report.clone()]);
    let asked = std::process::Command::new("kill").args(["-USR1", &pid.to_string()]).status().unwrap();
    assert!(asked.success(), "the box was asked for its counts");
    let waited = time::timeout(HUNG, async {
        loop {
            if let Some((_, timers)) = sequence(&report).filter(|(sequence, _)| *sequence > before) {
                return timers;
            }
            files.changed().await;
        }
    });
    Some(waited.await.expect("the box reported its counts"))
}

/// A computer that has worked a while, as the Mini had on 11-30: thousands of conversations and a
/// coordinator's Work Queue of a thousand items, each with notes and events.
fn busy_computer(home: &Path, conversations: usize, items: usize) {
    for n in 0..conversations {
        let folder = format!("agents/sessions/ses_fixture{n:04}");
        write(home, &format!("{folder}/session.json"), json!({
            "id": format!("ses_fixture{n:04}"), "title": format!("Fixture {n}"),
            "time": {"created": 1_700_000_000_000u64 + n as u64}, "location": {"directory": "/scratch/elsewhere"},
        }));
        write(home, &format!("{folder}/messages.json"), json!([
            {"type":"assistant","id":format!("msg_{n}"),"time":{"created":1_700_000_100_000u64,"completed":1_700_000_100_000u64 + n as u64}}
        ]));
    }
    let owner = "ses_fixture0000";
    let by = json!({"session": owner, "name": "Coordinator"});
    let rows = (0..items).map(|n| {
        let at = 1_795_000_000_000u64 + n as u64 * 1000;
        json!({
            "id": format!("wqi_{n:020}"), "owner": owner, "number": n + 1,
            "title": format!("Item {n}: something the coordinator keeps track of"),
            "body": "A body of a few hundred characters, as the items people file have. ".repeat(6),
            "status": "todo", "order": n as f64, "priority": "high", "labels": ["lbl_immediate"],
            "notes": (0..3).map(|k| json!({"id": format!("note_{n}_{k}"), "at": at, "by": by, "text": "A note on the work. ".repeat(10)})).collect::<Vec<_>>(),
            "files": [], "links": [], "sessions": [{"session": format!("ses_fixture{:04}", n % conversations)}],
            "created": {"at": at, "by": by}, "updated": {"at": at, "by": by},
            "events": (0..20).map(|k| json!({"at": at + k, "by": by, "kind": "status", "from": "todo", "to": "doing"})).collect::<Vec<_>>(),
        })
    }).collect::<Vec<_>>();
    queue::put_items(home, queue::OWN, owner, &Value::Array(rows));
}

/// Wait up to two minutes for consecutive seconds below a tenth of a CPU second each.
#[cfg(unix)]
async fn until_quiet(pid: u32, consecutive: usize) {
    let (mut last, mut quiet) = (cpu_seconds(pid), 0);
    for _ in 0..120 {
        time::sleep(Duration::from_secs(1)).await;
        let now = cpu_seconds(pid);
        quiet = if now - last < 0.1 { quiet + 1 } else { 0 };
        if quiet == consecutive {
            return;
        }
        last = now;
    }
    eprintln!("{pid} was still busy after two minutes: measured as it is");
}

/// Wait until the resident has indexed every fixture conversation.
#[cfg(unix)]
async fn until_searchable(home: &Path, record: &Value, conversations: usize) {
    let file = home.join("search-index/conversations.sqlite");
    let read = || -> rusqlite::Result<usize> {
        rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .query_row("SELECT count(*) FROM conversation", [], |row| row.get::<_, i64>(0))
            .map(|count| count as usize)
    };
    // (Not there, or not made yet, at first.)
    let began = time::Instant::now();
    while read().unwrap_or(0) < conversations {
        assert!(began.elapsed() < Duration::from_secs(120), "after two minutes the search has read {:?} of {conversations} conversations", read());
        // A local search reads for one second at a time. Continue it while
        // incomplete so the resident indexes at the foreground rate. The
        // background scan alone rests three times as long as each read took.
        let (status, found) = request(record, "GET", "kuvo/search?q=absentfromfixtures", None, true).await;
        assert_eq!(status, 200, "{found}");
        if found["incomplete"] != true {
            // A finished search can precede the last write to the index.
            time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// The list capabilities that affect this workload. The older reader takes
/// acknowledged whole rows and needs the list to fit in the short mail limit.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum ListPeer {
    Short,
    Current,
}

#[cfg(unix)]
impl ListPeer {
    fn features(self) -> Vec<&'static str> {
        let mut features = vec![
            "line.setup-lists", "bots.peer-activity", kuvo_peers::setup_lists::LIST_DELTA_FEATURE,
            "library", "line.merged-library", "line.merged-outputs", "data.library-change-copy",
            kuvo_peers::WORK_QUEUE_SNAPSHOTS,
        ];
        if matches!(self, Self::Current) {
            features.extend([
                "bots.primary", "line.accounts", "line.asked", "line.long-lists",
                "line.setup-lists-revision", "line.setup-lists-check", "line.setup-list-rows",
                "line.setup-list-fields", "line.setup-list-chain", "line.activity-revisions",
                "line.agents-revision", "line.agents-delta",
            ]);
        }
        features
    }
}

/// Only the test's three edited conversations. A peer can gather consecutive
/// edits in one mail. The two local streams should see each edit as it happens.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default)]
struct HeaderReads {
    last: [usize; 3],
    changes: usize,
}

#[cfg(unix)]
impl HeaderReads {
    fn read(&mut self, id: &str, title: &Value) {
        let Some(turn) = title.as_str().and_then(|s| s.strip_prefix("At work "))
            .and_then(|s| s.parse::<usize>().ok()) else { return };
        let index = turn % 3;
        if id == format!("ses_fixture{:04}", index + 2) && self.last[index] < turn + 1 {
            self.last[index] = turn + 1;
            self.changes += 1;
        }
    }

    fn through(&self, end: usize) -> bool {
        (end.saturating_sub(3)..end).all(|turn| self.last[turn % 3] >= turn + 1)
    }
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default)]
struct HeaderMail {
    reads: HeaderReads,
    deltas: usize,
    whole: usize,
    fields: usize,
    bytes: usize,
}

/// What a computer shaped like the Mini spent (`busy_computer_measured`).
#[cfg(unix)]
struct Spent {
    /// Processor time (s) over 5 quiet seconds, over 10 seconds of mail, and for the costliest batch of 20 header changes.
    quiet: f64,
    talking: f64,
    working: f64,
    /// Raw median batch cost per header change (s), including deferred work.
    per_change: f64,
    /// Memory (MB) at most.
    peak: u64,
}

/// A computer with `conversations` conversations and a thousand-item queue, the app following a
/// conversation and the list, measured quiet, while its other computer talks, and while three of
/// its conversations' headers are written again (four a second, three batches of twenty).
#[cfg(unix)]
async fn busy_computer_measured(home: &Path, conversations: usize, reader: ListPeer) -> Spent {
    eprintln!("{reader:?} peer, {conversations} conversations");
    let listener = relay_socket().await;
    let url = relay_url(&listener);
    fixture(home, &url, 1, Some(2));
    let _relay = run_relay(listener);
    let (resident, record) = start_with(home, &[("KUVO_TEST_TIMER_REPORT", "1")]).await;
    let pid = resident.id().unwrap();
    let peak = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let watching = tokio::spawn({
        let peak = peak.clone();
        async move {
            loop {
                // (Off this test's one thread: asking the system takes a while.)
                let now = tokio::task::spawn_blocking(move || memory_megabytes(pid)).await.unwrap();
                peak.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                time::sleep(Duration::from_millis(200)).await;
            }
        }
    });
    let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
    let at = system_clock();
    let mail = |value: Value| Envelope(value.as_object().unwrap().clone());
    let features = reader.features();
    let announce = |at: i64| mail(json!({"at": at, "agents": {"at": at, "list": [
        {"session": "ses_elsewhere", "kind": "session", "name": format!("At work {at}")},
    ], "features": features}}));
    let (sent, mut received) = tokio::sync::watch::channel(HeaderMail::default());
    let acknowledging = tokio::spawn({
        let (sender, mut events) = (peer.sender.clone(), std::mem::replace(&mut peer.events, mpsc::channel(1).1));
        async move {
            let mut parts = kuvo_peers::parts::Parts::default();
            while let Some(event) = events.recv().await {
                let Event::Mail { envelope, .. } = event else { continue };
                // The new reader starts without a saved copy.
                let mut ack = envelope.0.contains_key("setupListsCheck").then_some(0);
                for field in ["setupLists", "setupListsDelta"] {
                    let Some(value) = envelope.0.get(field) else { continue };
                    sent.send_modify(|mail| mail.bytes += envelope.encode().len());
                    let whole = match value.get("part") {
                        Some(part) => parts
                            .add(serde_json::from_value::<kuvo_peers::parts::Part>(part.clone()).unwrap())
                            .map(|body| serde_json::from_slice::<Value>(&body).unwrap()),
                        None => Some(value.clone()),
                    };
                    let Some(list) = whole else { continue };
                    sent.send_modify(|mail| {
                        if field == "setupLists" { mail.whole += 1 } else { mail.deltas += 1 }
                        for row in list["sessions"].as_array().into_iter().flatten() {
                            mail.reads.read(row["id"].as_str().unwrap(), &row["facts"]["title"]);
                        }
                        if let Some(fields) = list["sessionFields"].as_object() {
                            mail.fields += fields.len();
                            for (id, row) in fields {
                                mail.reads.read(id, &row["facts"]["title"]);
                            }
                        }
                    });
                    if list["chain"] != true {
                        ack = list["at"].as_i64();
                    }
                }
                if let Some(at) = ack {
                    sender.mail(host(1), Envelope(json!({"setupListsAck": at}).as_object().unwrap().clone())).await.unwrap();
                }
            }
        }
    });
    peer.sender.mail(host(1), announce(at)).await.unwrap();
    peer.sender.mail(host(1), mail(json!({"ask": "library-copy"}))).await.unwrap();
    // The app: a conversation open, the list as this computer has it and as all of them have it
    // (only the rows changed, where this computer says them so), and what waits on you. Each read
    // as it comes, as the app reads them: a line not read holds up the next.
    let mut followed = Vec::new();
    let mut lists = Vec::new();
    for path in [
        "kuvo/work/background/ses_fixture0001/events",
        "kuvo/sessions/list/events",
        "kuvo/setup/sessions/list/events?changes=rows",
        "kuvo/setup/waiting/counts/events",
    ] {
        let mut stream = None;
        for _ in 0..100 {
            let (status, reader) = request_start(&record, "GET", path, None, true).await;
            if status == 200 {
                stream = Some(reader);
                break;
            }
            time::sleep(Duration::from_millis(200)).await;
        }
        let mut stream = stream.unwrap_or_else(|| panic!("{path} answered"));
        next_line(&mut stream).await;
        let track = path.contains("sessions/list").then(|| {
            let (tx, rx) = tokio::sync::watch::channel(HeaderReads::default());
            lists.push(rx);
            tx
        });
        followed.push(tokio::spawn(async move {
            loop {
                let line = next_line(&mut stream).await;
                if let Some(track) = &track && let Some(rows) = line["sessions"].as_object() {
                    track.send_modify(|reads| {
                        for (id, row) in rows {
                            reads.read(id, &row["title"]);
                        }
                    });
                }
            }
        }));
    }
    // (Settled: the first look at everything, the first copies told, and what a computer does as
    // it starts (its Work Queue's files kept anew, its usage read, its conversations read for the
    // search) done, however long that takes on a busy computer: measured from then.)
    until_searchable(home, &record, conversations).await;
    // Startup can pause for three seconds between jobs. Keep the quiet
    // measurement separate. One tick of ps in a second extrapolated over a
    // settled batch would subtract about 4 ms from every edit.
    until_quiet(pid, 8).await;
    let mut seconds = Vec::new();
    for _ in 0..5 {
        let then = cpu_seconds(pid);
        time::sleep(Duration::from_secs(1)).await;
        seconds.push(cpu_seconds(pid) - then);
    }
    let quiet: f64 = seconds.iter().sum();
    eprintln!("quiet, second by second: {seconds:.2?}");
    // Five seconds of mail that changes nothing here (its list again, as it was): the peers'
    // view isn't told again, and the conversation open in the app doesn't wake for it. It
    // woke for every one (#5276).
    let before = counted(home, pid).await;
    let unchanged = cpu_seconds(pid);
    for _ in 0..50 {
        peer.sender.mail(host(1), announce(at)).await.unwrap();
        time::sleep(Duration::from_millis(100)).await;
    }
    time::sleep(Duration::from_secs(1)).await;
    let unchanged = cpu_seconds(pid) - unchanged;
    if let (Some(before), Some(after)) = (before, counted(home, pid).await) {
        let more = |name: &str| after[name].as_u64().unwrap_or(0) - before[name].as_u64().unwrap_or(0);
        // (The minute's beat is still told, and may fall in these seconds, as may a change of
        // this computer's own lists, handed over at once.)
        let (beats, handed) = (more("peers.copy-heartbeat"), more("peers.view-handed"));
        eprintln!("over 50 mails that change nothing: the view told {} times, the conversation woke {} times for it, {beats} beats, {handed} hand-overs; {unchanged:.2}s of processor time",
            more("peers.view-told"), more("agents.background-peers-wake"));
        assert!(more("peers.view-told") <= beats, "the view is told only when it changed");
        assert!(more("agents.background-peers-wake") <= beats + handed, "the open conversation sleeps through it");
    }
    // Ten mails a second for ten seconds, each the other computer's own list again with a
    // conversation's new title: nothing this computer has changes.
    eprintln!("mail to {pid} from now");
    let talking = cpu_seconds(pid);
    for n in 1..=100 {
        peer.sender.mail(host(1), announce(at + n)).await.unwrap();
        time::sleep(Duration::from_millis(100)).await;
    }
    let talking = cpu_seconds(pid) - talking;
    // Three conversations at work, their headers written again as their agents go on (four a
    // second): each time the list changes, and all that follows it looks again.
    eprintln!("work on {pid} from now");
    // A single batch can coincide with periodic work. Compare the median at each size,
    // but keep every batch subject to the absolute CPU budget.
    assert_eq!(lists.len(), 2);
    let timers = counted(home, pid).await;
    let initial = *received.borrow();
    let mut working = 0.0_f64;
    let mut costs = [0.0; 3];
    for (batch, cost) in costs.iter_mut().enumerate() {
        let before = cpu_seconds(pid);
        for turn in batch * 20..(batch + 1) * 20 {
            let n = 2 + turn % 3;
            write(home, &format!("agents/sessions/ses_fixture{n:04}/session.json"), json!({
                "id": format!("ses_fixture{n:04}"), "title": format!("At work {turn}"),
                "time": {"created": 1_700_000_000_000u64 + n as u64}, "location": {"directory": "/scratch/elsewhere"},
            }));
            // Four header edits per second. Never charge for edits the list skipped.
            time::sleep(Duration::from_millis(250)).await;
            for list in &mut lists {
                time::timeout(HUNG, list.wait_for(|seen| seen.through(turn + 1))).await
                    .unwrap_or_else(|_| panic!("list missed edit {turn}")).expect("list still followed");
            }
        }
        // Mail gathers edits for 250 ms. Check the final titles, not how they were batched.
        time::timeout(HUNG, received.wait_for(|mail| mail.reads.through((batch + 1) * 20))).await
            .expect("the peer got the three titles").expect("peer still reading");
        // Include deferred work, even if it pauses for a second.
        until_quiet(pid, 3).await;
        let spent = cpu_seconds(pid) - before;
        working = working.max(spent);
        *cost = spent / 20.0;
    }
    let last = *received.borrow();
    let fields = last.fields - initial.fields;
    let lines = lists.iter().map(|list| list.borrow().changes).collect::<Vec<_>>();
    eprintln!("60 edits: local and merged changes {lines:?}, peer saw {} edits in {} deltas ({fields} field edits), {} full lists, {} list envelope bytes",
        last.reads.changes, last.deltas - initial.deltas, last.whole - initial.whole, last.bytes - initial.bytes);
    assert_eq!(lines, [60, 60]);
    assert_eq!(last.whole, initial.whole, "the peer only needs changes");
    assert_eq!(fields > 0, matches!(reader, ListPeer::Current));
    if let (Some(before), Some(after)) = (timers, counted(home, pid).await) {
        let more = |name: &str| after[name].as_u64().unwrap_or(0) - before[name].as_u64().unwrap_or(0);
        for name in ["peers.view-handed", "peers.lists-gathered", "agents.background-peers-wake", "search.words", "work-queue.round"] {
            eprintln!("{name}: {}", more(name));
        }
        // Queue deadlines and changes in reachability can still fall in a batch.
        assert!(more("work-queue.round") < 20, "title changes keep waking the Work Queue");
    }
    let mut sorted = costs;
    sorted.sort_by(f64::total_cmp);
    let per_change = sorted[1];
    watching.abort();
    acknowledging.abort();
    for reading in followed {
        reading.abort();
    }
    let peak = peak.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!(
        "{reader:?} peer, {conversations} conversations: {quiet:.2}s over 5s quiet, {talking:.2}s over 10s of mail, {working:.2}s at most for 20 changes, raw {:.2?} ms per change by batch, median {:.2} ms ({:.1}% of one core at 4/s), peak {peak} MB",
        costs.map(|cost| cost * 1000.0), per_change * 1000.0, per_change * 400.0,
    );
    // The next size runs alone.
    let mut resident = resident;
    resident.kill().await.unwrap();
    Spent { quiet, talking, working, per_change, peak }
}

/// A computer shaped like the Mini, with the app following a conversation and the list, stays
/// near quiet while its other computer talks and its agents work. Each change in its list ran the
/// Work Queue's round (its thousand items read again five times), listed every conversation's
/// files several times, and built the whole list again for every view of it: 2.7 cores on the
/// Mini (#5165). Its memory stays bounded meanwhile (#5234). And a conversation's header written
/// costs what it costs with a tenth of the conversations: each change made the whole list again,
/// every row of it, and every reader read all of it again (#5263).
#[cfg(unix)]
#[tokio::test]
async fn a_busy_computer_stays_quiet_while_its_other_computer_talks() {
    let _turn = measures().await;
    // Each reader and size gets a fresh home and the same closed output database.
    let seed = tempfile::tempdir().unwrap();
    many_outputs(seed.path(), 50_000);
    let outputs = Path::new("artifacts").join(kuvo_services::artifacts::database::FILE);
    let mut results = Vec::new();
    for reader in [ListPeer::Short, ListPeer::Current] {
        for conversations in [200, 2000, 5000] {
            let home = tempfile::tempdir().unwrap();
            busy_computer(home.path(), conversations, 1000);
            fs::create_dir_all(home.path().join("artifacts")).unwrap();
            let copy = home.path().join(&outputs);
            fs::copy(seed.path().join(&outputs), &copy).unwrap();
            {
                let db = rusqlite::Connection::open_with_flags(copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
                for table in ["artifact", "version"] {
                    let rows: i64 = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap();
                    assert_eq!(rows, 50_000, "{table}");
                }
            }
            let spent = time::timeout(Duration::from_secs(600), busy_computer_measured(home.path(), conversations, reader))
                .await.expect("the computer started and was measured");
            results.push(spent);
        }
    }
    // Print all measurements before checking either peer. Above 2,000 the older
    // reader has a separate size check. Report 5,000 against the same target.
    for (reader, samples) in [ListPeer::Short, ListPeer::Current].into_iter().zip(results.chunks_exact(3)) {
        let [few, many, largest] = samples else { unreachable!() };
        let limit = few.per_change * 2.0 + 0.02;
        eprintln!("{reader:?} peer: 5,000 took {:.2} ms, 200 to 2,000 growth limit {:.2} ms", largest.per_change * 1000., limit * 1000.);
        let Spent { quiet, talking, working, per_change, peak } = *many;
        assert!(quiet < 1.0, "{quiet:.2}s of processor time over 5 quiet seconds");
        assert!(talking < 2.0, "{talking:.2}s of processor time over 10 seconds of mail");
        assert!(working < 18.0, "{working:.2}s of processor time for 20 changes at work");
        assert!(peak < 400, "{peak} MB of memory at most");
        assert!(
            per_change < limit,
            "{reader:?} peer: a header change took {:.1} ms of processor time with 2,000 conversations, {:.1} ms with 200",
            per_change * 1000.0,
            few.per_change * 1000.0,
        );
    }
}

/// Open one old item on a computer with thousands of conversations and sixty thousand
/// lines of Work Queue history. Keep the sidebar open. The limit is for the resident
/// after it settles, independent of the number or size of the old entries on disk.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
#[ignore = "measures a release's own program: set KUVO_TEST_BIN and run it with --ignored"]
async fn a_long_history_stays_within_the_residents_memory_budget() {
    let _turn = measures().await;
    assert!(std::env::var_os("KUVO_TEST_BIN").is_some(), "KUVO_TEST_BIN names the release's kuvo-box");
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fixture(home, "", 1, None);
    busy_computer(home, 5_000, 3_000);
    time::timeout(HUNG, async {
        let (resident, record) = start(home).await;
        let item = get_after_loading(&record, "kuvo/work-queue/items/wqi_00000000000000002999", true,
            "The Work Queue is still starting.").await;
        assert_eq!(item["item"]["notes"].as_array().unwrap().len(), 3);
        assert_eq!(item["item"]["events"].as_array().unwrap().len(), 20);
        let (status, mut list) = request_start(&record, "GET", "kuvo/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        while next_line(&mut list).await["sessions"].as_object().is_none_or(|rows| rows.len() < 5_000) {}
        let pid = resident.id().unwrap();
        settled(pid, 0.1, Duration::from_secs(120)).await;
        let held = memory_megabytes(pid);
        eprintln!("Holding {held} MiB after startup, peak {:.1} MiB", startup_peak_mib(pid));
        assert!(held > 0 && held < 180, "holding {held} MiB with one old item open (budget 180 MiB)");
    }).await.expect("the resident started and listed the conversations");
}

/// Read the kernel's lifetime high-water mark, not a sample taken after the
/// resident has already freed the large allocations. Linux RSS includes code,
/// so the same budget is deliberately conservative there.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn startup_peak_mib(pid: u32) -> f64 {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
        peak.split_whitespace().next().unwrap().parse::<f64>().unwrap() / 1024.0
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("footprint").arg(pid.to_string()).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let text = String::from_utf8(output.stdout).unwrap();
        let peak = text.lines().find_map(|line| line.trim().strip_prefix("phys_footprint_peak:")).unwrap();
        let mut fields = peak.split_whitespace();
        let size = fields.next().unwrap().parse::<f64>().unwrap();
        size * match fields.next().unwrap() { "GB" => 1024.0, "MB" => 1.0, "KB" => 1.0 / 1024.0, unit => panic!("unknown footprint unit {unit}") }
    }
}

/// Populate the database the real resident initialized, rather than duplicating
/// its schema in the test. These are invented observations, not conversation words.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn seed_usage(home: &Path) {
    let mut db = rusqlite::Connection::open(home.join("agents/usage/insights-2.sqlite")).unwrap();
    // This disposable fixture is written in one transaction after the first
    // resident exits. Don't spend the budget or the build lane on a giant WAL.
    db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=OFF; PRAGMA cache_size=-32768;").unwrap();
    let tx = db.transaction().unwrap();
    let now = system_clock() - 86_400_000;
    let key = encode(&public(1));
    let mut event = tx.prepare("INSERT INTO event (key,seq,received,at,session,computer,provider,account,model,human,partial,skills,body) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)").unwrap();
    let mut native = tx.prepare("INSERT INTO native_call VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)").unwrap();
    let account = format!("{key}/codex");
    // The first resident has already checkpointed these synthetic log files.
    // Use its actual root and source keys so catch-up doesn't throw away the index.
    let sources: Vec<(String, String, i64)> = {
        let mut query = tx.prepare("SELECT source,provider,managed FROM native_file WHERE kind='codex' ORDER BY source").unwrap();
        query.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    assert_eq!(sources.len(), 650, "the resident indexed the fixture logs");
    tx.execute("INSERT OR REPLACE INTO state VALUES('sequence','338512')", []).unwrap();
    for i in 0..338_512 {
        let id = format!("{i:064x}");
        let session = format!("ses_fixture{:04}", i % 2890);
        let native_session = format!("native_fixture{:04}", i % 2890);
        let body = json!({"key":id,"at":now,"session":session,"computer":key,"provider":"codex","account":account,"model":"fixture","title":"A synthetic conversation about working in a project, with a longer title like an actual conversation", "bot":"bot_fixture", "botName":"Fixture coordinator", "root":session,"call":id,"agent":"codex","accountObserved":true,"attributed":true,"tokens":{"input":100,"output":100,"cacheRead":100,"cacheWrite5m":0,"cacheWrite1h":0},"skills":[]});
        event.execute(rusqlite::params![id,i+1,now,now,session,key,"codex",account,"fixture",0,0,"[]",body.to_string()]).unwrap();
        let body = json!({"at":now,"session":native_session,"model":"fixture","pricing_model":"fixture","counts":{"input":100,"output":100,"cacheRead":100,"cacheWrite5m":0,"cacheWrite1h":0,"reasoning":0,"total":300,"fast":false,"ultrafast":false},"billed":null,"call":id,"message":id,"request":id,"sidechain":false,"has_speed":false});
        let (source, provider, managed) = &sources[i as usize % sources.len()];
        native.execute(rusqlite::params![source,i,0,provider,"codex",managed,id,id,0,300,0,native_session,now,body.to_string(),i+1]).unwrap();
    }
    drop((event, native));
    tx.execute("INSERT INTO native_price (source,position,ordinal,model,tokens,cost,unknown) SELECT source,position,ordinal,'fixture',300,0,0 FROM native_call", []).unwrap();
    tx.commit().unwrap();
}

/// Run before a release on the program people get (docs/testing.md): a debug build, linked with
/// another C library on Linux, needs twice the memory and says nothing about it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
#[ignore = "measures a release's own program: set KUVO_TEST_BIN and run it with --ignored"]
async fn a_busy_computer_starts_and_catches_up_within_its_memory_budget() {
    let _turn = measures().await;
    use std::io::{BufWriter, Write};
    assert!(std::env::var_os("KUVO_TEST_BIN").is_some(), "KUVO_TEST_BIN names the release's kuvo-box");
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    fixture(home, "", 1, None);
    let native_logs = support::user_folder(home).join(".codex");
    fs::create_dir_all(&native_logs).unwrap();
    for i in 0..650 {
        fs::write(native_logs.join(format!("rollout-{i}.jsonl")), b"{}\n").unwrap();
    }
    let insights = "kuvo/agents/api/kuvo/insights?period=7";
    let mut first = time::timeout(HUNG, async {
        let (first, record) = start(home).await;
        loop {
            let (status, view) = request(&record, "GET", insights, None, true).await;
            assert_eq!(status, 200, "{view}");
            if view["data"]["state"] != "loading" { break; }
            time::sleep(Duration::from_millis(100)).await;
        }
        first
    }).await.expect("the blank computer initialized its index");
    first.kill().await.unwrap();

    // Fixture generation is not startup. A heavily shared build computer may
    // take minutes to seed the disk; only the resident's catch-up is timed.
    seed_usage(home);
    busy_computer(home, 2890, 1000);
    many_outputs(home, 50_000);
    // A few long legacy conversations (up to ~50 MB on the Mini), including
    // old Codex file citations. Most of their words are irrelevant to startup.
    let mut content = vec![json!({"type":"text","text":"Made :codex-file-citation{path=\"/scratch/project/src/module_0/file_0.rs\" purpose=\"output\"}"})];
    for i in 0..50 {
        content.push(json!({"type":"tool","id":format!("part_{i}"),"name":"shell","state":{"status":"completed","input":{"command":"fixture"},"output":"x".repeat(800)}}));
    }
    let now = system_clock() - 86_400_000;
    let message = json!({"type":"assistant","id":"msg_fixture","time":{"created":now,"completed":now},"model":{"providerID":"codex-cli","id":"fixture"},"content":content}).to_string();
    for (session, count) in (0..1826).map(|i| (i, if i < 3 { 1000 } else { 12 })) {
        let file = home.join(format!("agents/sessions/ses_fixture{session:04}/messages.json"));
        let mut out = BufWriter::new(fs::File::create(file).unwrap());
        out.write_all(b"[").unwrap();
        for n in 0..count {
            if n > 0 { out.write_all(b",").unwrap(); }
            out.write_all(message.replacen("msg_fixture", &format!("msg_{n}"), 1).as_bytes()).unwrap();
        }
        out.write_all(b"]").unwrap();
        out.flush().unwrap();
    }
    fs::create_dir_all(home.join("library")).unwrap();
    // The new resident must also finish a one-time Library catch-up.
    let backfill = home.join("library/backfill.json");
    if backfill.exists() { fs::remove_file(&backfill).unwrap(); }
    let report = home.join("fixture-report.md");
    fs::write(&report, "A fixture report").unwrap();
    write(home, "agents/sessions/ses_fixture2889/messages.json", json!([
        {"type":"assistant","id":"msg_report","time":{"created":now,"completed":now},
         "content":[{"type":"tool","name":"show_file","id":"part_report","state":{"input":{"path":report}}}]}
    ]));
    let mut library = BufWriter::new(fs::File::create(home.join("library/log.jsonl")).unwrap());
    for i in 0..1600 {
        serde_json::to_writer(&mut library, &json!({"id":format!("lib_{i}"),"path":format!("/scratch/image_{i}.png"),"name":format!("image_{i}.png"),"kind":"image","type":"image/png","how":"shown","session":"ses_fixture0000","at":"2026-11-20T10:00:00.000Z"})).unwrap();
        library.write_all(b"\n").unwrap();
    }
    library.flush().unwrap();
    drop(library);
    time::timeout(Duration::from_secs(600), async {
        // Start on a home from an earlier version. Opening the Library and Outputs
        // is what makes their catch-up finish, not an arbitrary wait after launch.
        let (resident, record) = start(home).await;
        for path in ["kuvo/sessions/list", "kuvo/library", "kuvo/artifacts/storage", "kuvo/artifacts?project=%2Fscratch%2Fproject&limit=20"] {
            let (status, body) = request(&record, "GET", path, None, true).await;
            assert_eq!(status, 200, "{path}: {body}");
            if path.contains("project=") {
                assert_eq!(body["artifacts"].as_array().unwrap().len(), 20);
                assert!(body["next"].is_string());
            }
            eprintln!("{path}: peak {:.1} MiB", startup_peak_mib(resident.id().unwrap()));
        }
        loop {
            let (status, view) = request(&record, "GET", insights, None, true).await;
            assert_eq!(status, 200, "{view}");
            if view["data"]["state"] != "loading" {
                assert!(view["data"]["totals"]["calls"].as_u64().unwrap_or_default() >= 338_512, "usage catch-up keeps the indexed calls: {view}");
                break;
            }
            time::sleep(Duration::from_millis(100)).await;
        }
        let db = rusqlite::Connection::open_with_flags(home.join("agents/usage/insights-2.sqlite"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.busy_timeout(Duration::from_secs(3)).unwrap();
        let native_count: u64 = db.query_row("SELECT COUNT(*) FROM native_call", [], |r| r.get(0)).unwrap();
        assert_eq!(native_count, 338_512, "catch-up retains the already indexed calls");
        drop(db);
        while !backfill.exists() {
            time::sleep(Duration::from_millis(100)).await;
        }
        let (status, library) = request(&record, "GET", "kuvo/library", None, true).await;
        assert_eq!(status, 200);
        assert!(library.to_string().contains("fixture-report.md"), "{library}");
        let cited = kuvo_services::artifacts::ArtifactStore::id_of("/scratch/project/src/module_0/file_0.rs");
        let (status, artifact) = request(&record, "GET", &format!("kuvo/artifacts/{cited}"), None, true).await;
        assert_eq!(status, 200, "{artifact}");
        assert!(artifact["shown"].is_number(), "the old citation was recovered: {artifact}");
        let peak = startup_peak_mib(resident.id().unwrap());
        eprintln!("startup and catch-up peak {peak:.1} MiB");
        // A 1 GiB container needs room for the coding agents and its file cache.
        // The Linux high-water RSS also counts the program's mapped code.
        assert!(peak < 400.0, "startup and catch-up used {peak:.1} MiB (budget 400 MiB)");
    }).await.expect("the seeded computer started and caught up");
}

/// Three stand-in conversations stream progress while the computer has a long history.
/// Each update is observed by the real resident's Insights watcher. Pin a read snapshot
/// so SQLite cannot recycle WAL frames during the measurement. This measures logical
/// bytes written to the usage WAL (before any checkpoint overhead), not file growth
/// after a checkpoint has discarded the evidence.
#[tokio::test]
async fn a_busy_computer_does_not_write_usage_for_unchanged_progress() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        fixture(home.path(), "", 1, None);
        busy_computer(home.path(), 200, 0);
        let at = system_clock() - 1000;
        for n in 0..3 {
            let id = format!("ses_fixture{n:04}");
            write(home.path(), &format!("agents/sessions/{id}/session.json"), json!({
                "id": id, "title": format!("Fixture {n}"),
                "model": {"providerID":"codex-cli","id":"fixture-model"},
                "time": {"created": at, "updated": at},
                "location": {"directory": "/scratch/elsewhere"},
            }));
            write(home.path(), &format!("agents/sessions/{id}/agent.json"), json!({"codexThread": format!("thread-{n}")}));
            write(home.path(), &format!("agents/sessions/{id}/messages.json"), json!([
                {"type":"user","id":format!("msg_{n}"),"text":"Work","time":{"created":at}},
                {"type":"assistant","id":format!("step_{n}"),"time":{"created":at,"completed":at},
                 "model":{"providerID":"codex-cli","id":"fixture-model"},"tokens":{"input":10,"output":5},"content":[]},
            ]));
        }
        let (mut resident, record) = start_with(home.path(), &[
            ("KUVO_TEST_NO_PEERS", "1"), ("KUVO_TEST_PRICE_FEEDS", "off"),
        ]).await;
        let overview = || async {
            let (status, answer) = request(&record, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", None, true).await;
            assert_eq!(status, 200, "{answer}");
            answer["data"].clone()
        };
        let initial = loop {
            let data = overview().await;
            if data["scanning"] == false && data["totals"]["calls"] == 3 {
                break data;
            }
            time::sleep(Duration::from_millis(20)).await;
        };
        let folder = home.path().join("agents/usage");
        let reader = kuvo_store::sqlite::open_index(&folder.join("insights-2.sqlite"), Duration::from_secs(3)).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let _: i64 = reader.query_row("SELECT COUNT(*) FROM event", [], |r| r.get(0)).unwrap();
        let wal = || fs::metadata(folder.join("insights-2.sqlite-wal")).map_or(0, |m| m.len());
        let before = wal();
        let mut scanned = initial["coverage"][0]["scanned"].as_i64().unwrap();
        for turn in 0..20 {
            let name = format!("agents/sessions/ses_fixture{:04}/session.json", turn % 3);
            let mut header = read(home.path(), &name);
            header["time"]["updated"] = json!(system_clock());
            write(home.path(), &name, header);
            // Wait until this notice has been folded, not just for a fixed sleep.
            loop {
                let data = overview().await;
                let next = data["coverage"][0]["scanned"].as_i64().unwrap();
                if next > scanned {
                    assert_eq!(data["totals"], initial["totals"]);
                    scanned = next;
                    break;
                }
                time::sleep(Duration::from_millis(20)).await;
            }
        }
        let bytes = wal().saturating_sub(before);
        // Normalize to two observed progress updates per second, 120 per minute.
        let mb_per_minute = bytes as f64 * 6.0 / 1_000_000.0;
        eprintln!("usage WAL: {bytes} bytes for 20 updates, {mb_per_minute:.3} MB/min");
        assert!(mb_per_minute < 0.25, "unchanged progress wrote {mb_per_minute:.3} MB/min to usage");
        reader.execute_batch("ROLLBACK").unwrap();
        drop(reader);
        // Genuine usage must still be counted and survive a fresh resident.
        let name = "agents/sessions/ses_fixture0000/messages.json";
        let mut rows = read(home.path(), name);
        rows.as_array_mut().unwrap().push(json!({
            "type":"assistant","id":"step_new","time":{"created":at,"completed":at+1},
            "model":{"providerID":"codex-cli","id":"fixture-model"},"tokens":{"input":20,"output":10},"content":[],
        }));
        write(home.path(), name, rows);
        loop {
            if overview().await["totals"]["calls"] == 4 {
                break;
            }
            time::sleep(Duration::from_millis(20)).await;
        }
        resident.kill().await.unwrap();
        let kept = kuvo_store::sqlite::open_index(&folder.join("insights-2.sqlite"), Duration::from_secs(3)).unwrap();
        let calls: i64 = kept.query_row("SELECT COUNT(*) FROM event WHERE session='ses_fixture0000' AND human=0", [], |r| r.get(0)).unwrap();
        assert_eq!(calls, 2, "the confirmed usage must already be durable before restart");
        drop(kept);
        let (_restarted, fresh) = start_with(home.path(), &[
            ("KUVO_TEST_NO_PEERS", "1"), ("KUVO_TEST_PRICE_FEEDS", "off"),
        ]).await;
        let (status, answer) = request(&fresh, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", None, true).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["data"]["totals"]["calls"], 4);
    }).await.expect("the progress updates reached Insights");
}

/// A restart can find a transcript or native reader already busy writing. A
/// client should still read the last committed usage while that write is held.
#[tokio::test]
async fn insights_reads_the_seeded_index_within_one_second_of_restart() {
    let _turn = measures().await;
    let home = tempfile::tempdir().unwrap();
    fixture(home.path(), "", 1, None);
    let at = system_clock() - 1000;
    let id = "ses_usage_restart";
    write(home.path(), &format!("agents/sessions/{id}/session.json"), json!({
        "id":id,"title":"Fixture","model":{"providerID":"codex-cli","id":"fixture-model"},
        "time":{"created":at,"updated":at},"location":{"directory":"/scratch/project"}
    }));
    write(home.path(), &format!("agents/sessions/{id}/messages.json"), json!([
        {"type":"assistant","id":"step_fixture","time":{"created":at,"completed":at},
         "model":{"providerID":"codex-cli","id":"fixture-model"},
         "tokens":{"input":100,"output":50,"cache":{"read":500,"write":2}},"content":[]}
    ]));
    let env = [("KUVO_TEST_NO_PEERS", "1"), ("KUVO_TEST_PRICE_FEEDS", "off")];
    let (mut resident, record) = start_with(home.path(), &env).await;
    let (status, initial) = request(&record, "GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC", None, true).await;
    assert_eq!(status, 200, "{initial}");
    assert_eq!(initial["data"]["totals"]["processed"], 652);
    resident.kill().await.unwrap();

    // Hold a real SQLite writer open across the next process's startup. WAL
    // readers can read its committed state, but another writer must wait.
    let db = rusqlite::Connection::open(home.path().join("agents/usage/insights-2.sqlite")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (_restarted, record) = start_with(home.path(), &env).await;
    let (status, answer) = time::timeout(Duration::from_secs(1),
        request(&record, "GET", "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC", None, true)
    ).await.expect("the committed index answers within a second, even during catch-up");
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["data"]["state"], "ready");
    assert_eq!(answer["data"]["totals"]["tokens"], 652);
    db.execute_batch("ROLLBACK").unwrap();
}

/// How long a computer shaped like the Mini takes to start, and to answer what the app asks most.
/// A measurement, run by hand (`--ignored --nocapture`), against any build (`KUVO_TEST_BIN`).
#[cfg(unix)]
#[tokio::test]
#[ignore = "a measurement, run by hand with --ignored --nocapture"]
async fn survey_a_busy_computers_start_and_answers() {
    let _turn = measures().await;
    let home = tempfile::tempdir().unwrap();
    fixture(home.path(), "", 1, None);
    busy_computer(home.path(), 2000, 1000);
    many_outputs(home.path(), 50_000);
    let started = std::time::Instant::now();
    let (resident, record) = start(home.path()).await;
    eprintln!("ready in {:?}", started.elapsed());
    let (status, mut list) = request_start(&record, "GET", "kuvo/sessions/list/events", None, true).await;
    assert_eq!(status, 200);
    next_line(&mut list).await;
    eprintln!("listed in {:?}", started.elapsed());
    time::sleep(Duration::from_secs(10)).await;
    for path in [
        "kuvo/sessions/list", "kuvo/bots", "kuvo/work-queue?owner=all", "kuvo/library",
        "kuvo/artifacts?session=ses_fixture0001", "kuvo/sessions/ses_fixture0001/queue",
        "session/ses_fixture0001/message?limit=50", "kuvo/box/at-work",
    ] {
        let mut took = Vec::new();
        let mut status = 0;
        for _ in 0..5 {
            let at = std::time::Instant::now();
            let (said, mut reply) = request_start(&record, "GET", path, None, true).await;
            let mut body = Vec::new();
            reply.read_to_end(&mut body).await.unwrap();
            status = said;
            took.push(at.elapsed());
        }
        took.sort();
        eprintln!("{path}: {status}, median {:?}, slowest {:?}", took[2], took[4]);
    }
    eprintln!("memory {} MB", memory_megabytes(resident.id().unwrap()));
}

/// The Work Queue waits only on a computer that has items to tell it: an older one that tells
/// its own and hasn't yet. One on this version keeps its items on the main and tells none, so it's
/// never one that "didn't answer" (it was, forever, and every bot page said the queue was partial).
#[tokio::test]
async fn the_work_queue_waits_only_on_an_older_computer_that_tells_its_items() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        fixture_roster(home.path(), "", 1, &[1, 2, 3]);
        let heard = kuvo_peers::setup_lists::system_clock();
        let told = |features: Vec<&str>, n: u8| json!({
            "at":heard,"heard":heard,"list":[],"features":features,
            "computer":{"name":format!("Computer {n}"),"working":0,"atWork":[],"waiting":0,"asking":[]},
        });
        let (current, older) = (encode(&public(2)), encode(&public(3)));
        write(home.path(), "run/peer-agents.json", json!({
            (&current): told(vec![kuvo_peers::WORK_QUEUE_SNAPSHOTS, kuvo_peers::WORK_QUEUE_MAIN], 2),
            (&older): told(vec![kuvo_peers::WORK_QUEUE_SNAPSHOTS], 3),
        }));
        let (_child, record) = start(home.path()).await;
        let queue = get_after_loading(&record, "kuvo/work-queue?owner=all&glance=1&counts=1", true,
            "The Work Queue is still starting.").await;
        assert_eq!(queue["pendingComputers"], json!([{"id":older,"name":"Computer 3"}]), "{queue}");
    })
    .await
    .expect("the Work Queue answers");
}

#[tokio::test]
async fn an_away_worktree_pages_under_its_own_computers_project() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        fixture(home.path(), &relay_url(&listener), 1, Some(2));
        let key = encode(&public(2));
        let project = format!("{key}:/scratch/source");
        let old = kuvo_peers::setup_lists::system_clock() - 190_000;
        let ids: Vec<_> = (0..18).map(|i| format!("ses_worktree{i}")).collect();
        let row = |id: &str, i: usize, archived: bool| {
            json!({
                "id": id, "actions": ["open","manage"], "facts": {
                    "kind":"project","directory":"/scratch/worktree","project":"/scratch/source",
                    "title":id,"created":10, "updated":100-i, "archived":archived,
                }
            })
        };
        let sessions: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| row(id, i, false))
            .chain([row("ses_old", 19, true)])
            .collect();
        write(
            home.path(),
            &format!("run/peers/{key}/lists-v1.json"),
            json!({
                "at":old, "seen":old, "sessions":sessions, "projects":[],
                "catalog":kuvo_peers::lists::Catalog::default(),"queues":[],"waiting":[]
            }),
        );
        let (_resident, record) = start(home.path()).await;
        let (status, mut watch) = request_start(
            &record,
            "GET",
            "kuvo/setup/sessions/list/events",
            None,
            false,
        )
        .await;
        assert_eq!(status, 200);
        let first = next_line(&mut watch).await;
        assert_eq!(first["sessions"][&ids[0]]["directory"], "/scratch/worktree");
        assert_eq!(first["sessions"][&ids[0]]["project"], project);
        assert_eq!(first["sessions"][&ids[0]]["on"]["away"], true);
        assert_eq!(first["projects"][&project]["shown"], json!(ids[..6]));
        assert_eq!(first["projects"][&project]["total"], 18);
        assert_eq!(first["projects"][&project]["more"]["count"], 10);
        // (Its copy is an earlier Kuvo's, which says no words to show: this computer fills them in.)
        assert_eq!(first["projects"][&project]["displayName"], "source");
        assert_eq!(first["sessions"][&ids[0]]["displayTitle"], json!(ids[0]));
        assert_eq!(first["chats"], json!({"shown":[],"total":0}));
        assert!(
            first["projects"]
                .get(format!("{key}:/scratch/worktree"))
                .is_none()
        );
        assert_eq!(
            first["archivedGroups"],
            json!([
                {"directory":project,"title":"source","kind":"project","sessions":["ses_old"]}
            ])
        );
        let page = |cursor: String| {
            format!("kuvo/sessions/page?project={key}%3A%2Fscratch%2Fsource&cursor={cursor}")
        };
        let (status, _) = request(&record, "GET", &page("s10000.0".into()), None, false).await;
        assert_eq!(status, 400);
        let cursor = first["projects"][&project]["more"]["cursor"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, next) = request(&record, "GET", &page(cursor), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(next["sessions"], json!(ids[..16]));
        assert_eq!(next["more"]["count"], 2);
        let (status, last) = request(
            &record,
            "GET",
            &page(next["more"]["cursor"].as_str().unwrap().into()),
            None,
            false,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(
            last,
            json!({"project":project,"sessions":ids,"total":18,"more":null})
        );
    })
    .await
    .expect("the kept project and both pages");
}

async fn wire_request(
    relay: &mut Relay,
    session: session::Id,
    head: Value,
    body: Option<Value>,
) -> (u16, Value) {
    let request = head["id"].clone();
    relay
        .sender
        .send(
            session,
            session::Message {
                head,
                body: body.map_or_else(Vec::new, |body| serde_json::to_vec(&body).unwrap()),
            },
        )
        .await
        .unwrap();
    let mut status = None;
    let mut bytes = vec![];
    loop {
        match relay.events.recv().await {
            Some(Event::Session(session::Event::Message(id, message)))
                if id == session && message.head["id"] == request =>
            {
                if message.head["t"] == "res" {
                    status = message.head["s"].as_u64();
                    assert_eq!(message.head["h"]["x-kuvo-route-version"], "1");
                }
                bytes.extend(message.body);
                if message.head["end"] == true {
                    return (
                        status.unwrap() as u16,
                        serde_json::from_slice(&bytes).unwrap(),
                    );
                }
            }
            Some(Event::Session(session::Event::Ended(id))) if id == session => {
                panic!("paired session ended before the reply")
            }
            None => panic!("relay stopped before the paired reply"),
            _ => {}
        }
    }
}

async fn desktop(url: String, pairing: String) -> (Relay, session::Id) {
    let mut relay = Relay::start(Config {
        url,
        secret: [99; 32],
        key: [4; 32],
        grants: HashMap::new(),
        peers: vec![],
        legacy_enrollers: vec![],
        hello: BoxHello {
            v: 1,
            kind: ComputerKind::Machine,
            name: "Desktop".into(),
            app: "test".into(),
            engine: None,
        },
    });
    loop {
        if matches!(relay.events.recv().await, Some(Event::Connected(_))) {
            break;
        }
    }
    let session = relay
        .sender
        .start(
            Host {
                key: public(3),
                address: address_of(&[53; 32]),
            },
            ClientHello {
                v: 1,
                name: "Desktop app".into(),
                app: "test".into(),
                client: "desktop".into(),
                pair: Some(pairing),
            },
        )
        .await
        .unwrap();
    loop {
        match relay.events.recv().await {
            Some(Event::Session(session::Event::Opened(id, _))) if id == session => break,
            Some(Event::Session(session::Event::Ended(id))) if id == session => {
                panic!("desktop grant refused")
            }
            None => panic!("relay stopped before the desktop opened"),
            _ => {}
        }
    }
    (relay, session)
}

#[tokio::test]
async fn a_local_app_pairs_once_and_removal_survives_a_resident_restart() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(".kuvo-code-adding"), []).unwrap();
        let home = root.path().join("box");
        let (url, _relay) = stand_in().await;
        fixture(&home, &url, 3, None);
        let key = encode(&public(4));
        let body = json!({"kind":"desktop","key":key,"name":"Desktop app"});
        let (mut child, record) = start(&home).await;
        let (status, _) = request(
            &record,
            "POST",
            "kuvo/devices/pair",
            Some(body.clone()),
            false,
        )
        .await;
        assert_eq!(status, 403);
        let (status, reply) = request(
            &record,
            "POST",
            "kuvo/devices/pair",
            Some(body.clone()),
            true,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(reply["paired"], true);
        let pairing = reply["pairing"].as_str().unwrap();
        assert_eq!(pairing.len(), 16);
        assert_eq!(
            request(
                &record,
                "POST",
                "kuvo/devices/pair",
                Some(body.clone()),
                true
            )
            .await,
            (200, reply.clone())
        );
        let (_, devices) = request(&record, "GET", "kuvo/phones", None, false).await;
        assert_eq!(devices["phones"].as_array().unwrap().len(), 1);
        assert_eq!(devices["phones"][0]["kind"], "desktop");
        assert_eq!(devices["phones"][0]["name"], "Desktop app");
        assert_eq!(devices["phones"][0]["pairing"], pairing);
        let remove = |key: &str| Some(json!({"phones":[{"key":key,"pairing":pairing}]}));
        let (status, _) = request(
            &record,
            "POST",
            "kuvo/phones/remove",
            remove(&encode(&public(3))),
            true,
        )
        .await;
        assert_eq!(status, 400, "a computer key cannot be revoked as a device");
        child.kill().await.unwrap();
        let (mut child, _) = start(&home).await;
        let (mut desktop, session) = desktop(url, pairing.into()).await;
        let (status, listed) = wire_request(&mut desktop, session, json!({
            "t":"req","id":1,"m":"GET","p":"kuvo/phones","h":{"X-Kuvo-Route-Version":"1"},
        }), None).await;
        assert_eq!(status, 200);
        assert_eq!(listed["phones"][0]["you"], true);
        let (status, _) = wire_request(&mut desktop, session, json!({
            "t":"req","id":2,"m":"GET","p":"kuvo/phones","h":{"X-Kuvo-Route-Version":"2","x-kuvo-route-version":"1"},
        }), None).await;
        assert_eq!(status, 400);
        // What isn't taken is answered, or the app would wait for it as long as this computer is on.
        let (status, unread) = wire_request(&mut desktop, session, json!({
            "t":"req","id":10,"m":"GET","p":"kuvo/phones","h":{"x-kuvo-route-version":"1","not a name":"1"},"end":true,
        }), None).await;
        assert_eq!((status, unread["message"].is_string()), (400, true));
        let (status, _) = wire_request(&mut desktop, session, json!({"t":"req","id":9,"p":["kuvo/phones"],"end":true}), None).await;
        assert_eq!(status, 400);
        desktop.sender.send(session, session::Message {
            head: json!({"t":"req","id":8,"m":"POST","p":"kuvo/phones/remove","h":{"x-kuvo-route-version":"1"},"end":false}), body: vec![],
        }).await.unwrap();
        let (status, _) = wire_request(&mut desktop, session, json!({"t":"data","id":8,"end":"yes"}), None).await;
        assert_eq!(status, 400);
        let piece = vec![b'x'; 60_000];
        for (id, pieces, expected) in [(11, 16 * 1024 * 1024 / piece.len(), 400), (12, 20 * 1024 * 1024 / piece.len(), 413)] {
            let send = |head: Value| desktop.sender.send(session, session::Message { head, body: piece.clone() });
            send(json!({"t":"req","id":id,"m":"POST","p":"kuvo/phones/remove","h":{"x-kuvo-route-version":"1"},"end":false})).await.unwrap();
            for _ in 2..pieces {
                send(json!({"t":"data","id":id,"end":false})).await.unwrap();
            }
            let (status, answer) = wire_request(&mut desktop, session, json!({"t":"data","id":id,"end":true}), None).await;
            assert_eq!((status, answer["message"].is_string()), (expected, true), "{answer}");
        }
        let removed = wire_request(&mut desktop, session, json!({
            "t":"req","id":3,"m":"POST","p":"kuvo/phones/remove","h":{"x-kuvo-route-version":"1"},
        }), remove(&key)).await;
        assert_eq!(removed, (200, json!({})));
        loop {
            match desktop.events.recv().await {
                Some(Event::Session(session::Event::Ended(id))) if id == session => break,
                None => panic!("relay stopped before revoking the session"),
                _ => {}
            }
        }
        child.kill().await.unwrap();
        let (_restarted, record) = start(&home).await;
        assert_eq!(
            request(&record, "GET", "kuvo/phones", None, false).await,
            (200, json!({"phones":[]}))
        );
        let (status, blocked) =
            request(&record, "POST", "kuvo/devices/pair", Some(body), true).await;
        assert_eq!(status, 409);
        assert_eq!(blocked["reason"], "removed");
    })
    .await
    .expect("pairing and removal complete in the scratch home");
}

#[tokio::test]
async fn kept_activity_and_notices_keep_their_origin_and_dock_deduplicates_a_bot() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let (url, _relay) = stand_in().await;
        fixture(home.path(), &url, 3, Some(4));
        let key = encode(&public(4));
        let now = kuvo_peers::setup_lists::system_clock();
        let seen = now - 190_000;
        write(home.path(), &format!("run/peers/{key}/lists-v1.json"), json!({
            "at":seen,"seen":seen,"projects":[],"queues":[],
            "sessions":[{"id":SESSION,"facts":{"kind":"bot","bot":"bot_one","created":1,"updated":2,"asked":3,"directory":"/scratch"},"actions":["open"]}],
            "waiting":[],"catalog":{"agents":[],"offered":{"known":{"engine":false,"agents":false},"models":[]}},
            "bots":{"bot_one":{"session":SESSION,"now":{"working":0,"asking":1,"state":"needsYou","since":3}}},
        }));
        write(home.path(), &format!("run/peers/{key}/notices-v1.json"), json!({
            "at":seen,"seen":seen,"telling":true,"notices":[{"id":"ntc_fixed","at":seen,"notice":{"category":"question"}}]
        }));
        write(home.path(), &format!("run/activity/{key}.json"), json!({
            "at":seen,"heard":seen,"rows":[{"session":SESSION,"line":[ROOT_SESSION],"title":"Delegated","state":"working","subagent":true,"provider":"codex-cli"}],
        }));
        write(home.path(), "run/peer-reach.json", json!({(&key):seen}));
        // Keep relay traffic out of this scenario so the fixture stays stable.
        let mut link = read(home.path(), "run/link.json");
        link.as_object_mut().unwrap().remove("relay");
        write(home.path(), "run/link.json", link);
        let (_child, record) = start(home.path()).await;
        let (status, mut stream) = request_start(&record, "GET", "kuvo/setup/notices/events", None, false).await;
        assert_eq!(status, 200);
        let first = next_line(&mut stream).await;
        assert_eq!(first["notices"], json!([{
            "id":"ntc_fixed","at":seen,"notice":{"category":"question"},"computer":{"id":key,"name":"Computer 4"},
            "away":true,"lastSeen":seen,
        }]));
        assert_eq!(first["origins"][1]["telling"], false);
        let counts = get_after_loading(&record, "kuvo/setup/waiting/counts", false,
            "The waiting counts aren’t ready yet.").await;
        // A bot's own asking conversation counts under Bots, not Sessions,
        // and is counted only once in the dock.
        assert_eq!((counts["sessions"].as_u64(), counts["bots"].as_u64(), counts["dock"].as_u64()), (Some(0), Some(1), Some(1)));

        let bootstrap = kuvo_peers::devices::Devices::load(home.path(), "Here".into(), kuvo_peers::session::ComputerKind::Machine).await.unwrap();
        let peers = kuvo_peers::setup_lists::ResidentPeers::start(
            home.path(), bootstrap.roster, None, None, std::sync::Arc::new(move || now),
        ).await.unwrap();
        let view = peers.reader().view();
        assert_eq!(serde_json::to_value(view.activity(Some(ROOT_SESSION), None, true, now)).unwrap(), json!({
            "working":0,"asking":0,"sessions":[],"lastSeenSessions":[
                // (Kept as the other computer said it, codex-cli; shown as its mark.)
                {"session":SESSION,"title":"Delegated","state":"working","computer":key,"subagent":true,"lastSeen":seen,"provider":"codex"}
            ],
        }));
    }).await.expect("kept views stream immediately");
}

#[tokio::test]
async fn an_unreadable_conversation_is_distinct_from_an_absent_one() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_relay(listener);
        fixture(home.path(), &url, 1, Some(2));
        fixture(other.path(), &url, 2, Some(1));
        write(home.path(), "run/lists/sessions.json", json!({
            "epoch":"here","seq":1,"floor":0,"gone":{},"projects":{},"sessions":{},
        }));
        seed_read_session(home.path(), "ses_readable", None, "/scratch", None);
        write(home.path(), "agents/sessions/ses_unreadable/session.json", json!("broken"));
        let path = home.path().join("data/opencode");
        fs::create_dir_all(&path).unwrap();
        let db = rusqlite::Connection::open(path.join("opencode.db")).unwrap();
        db.execute_batch(include_str!("../../../test/fixtures/rehome/engine-2.2.6.sql")).unwrap();
        db.execute_batch("INSERT INTO session_v2 (id, project_id, slug, directory, title, version, time_created, time_updated)
            VALUES ('ses_oldbroken', '@ROOT@', 'broken', x'ff', 'Broken', '2.2.6', 10, 20)").unwrap();
        drop(db);
        write(other.path(), "run/lists/sessions.json", json!({
            "epoch":"other","seq":1,"floor":0,"gone":{},"projects":{},"sessions":{},
        }));
        seed_read_session(other.path(), "ses_other", None, "/scratch", None);
        let (_child, record) = start(home.path()).await;
        let (status, mut rows) = request_start(&record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        loop {
            let line = next_line(&mut rows).await;
            if line["sessions"]["ses_readable"].is_object() && line.get("pending").is_none() {
                break;
            }
        }
        let key = encode(&public(1));
        for id in ["ses_unreadable", "ses_oldbroken"] {
            keep_copy(other.path(), &key, &format!("conversation/{id}"), json!({"at":system_clock(),"data":[{"id":"msg_kept"}]}));
        }
        let (_second, app) = start(other.path()).await;
        let (status, mut rows) = request_start(&app, "GET", "kuvo/setup/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        loop {
            let line = next_line(&mut rows).await;
            if line["sessions"]["ses_other"].is_object() && line["sessions"]["ses_readable"]["on"]["id"] == key
                && line.get("pending").is_none() { break; }
        }
        for (id, expected) in [("ses_absent", 404), ("ses_unreadable", 503), ("ses_oldbroken", 503)] {
            for path in [
                format!("kuvo/sessions/{id}/location"),
                format!("kuvo/sessions/{id}/open"),
            ] {
                let (code, reply) = request(&record, "GET", &path, None, true).await;
                assert_eq!(code, expected, "{path}: {reply}");
            }
            for path in [
                format!("kuvo/peer-session/{key}/{id}/location"),
                format!("kuvo/peer-session/{key}/{id}/session"),
                format!("kuvo/peer-session/{key}/{id}/messages?cursor=msg_before"),
                format!("kuvo/sessions/{id}/location?computer={key}"),
            ] {
                let (code, reply) = request(&app, "GET", &path, None, true).await;
                assert_eq!(code, expected, "{path}: {reply}");
            }
            // A 503 from the owner keeps the newest page available as a last copy.
            // Only a confirmed 404 lets the reader discard it.
            for path in [
                format!("kuvo/peer-session/{key}/{id}/messages"),
                format!("kuvo/sessions/{id}/open?computer={key}"),
            ] {
                let (code, reply) = request(&app, "GET", &path, None, true).await;
                if expected == 404 {
                    assert_eq!(code, 404, "{path}: {reply}");
                } else {
                    assert_eq!(code, 200, "{path}: {reply}");
                    assert_eq!(reply["away"]["computer"]["id"], key, "{path}: {reply}");
                    assert_eq!(reply["data"], json!([{"id":"msg_kept"}]));
                }
            }
        }
    }).await.expect("the local inventory was read");
}

#[tokio::test]
async fn a_restarting_release_keeps_its_session_actions_and_cannot_be_chosen_for_a_start() {
    let _turn = beside_others().await;
    // (As a TypeScript computer says it: its setup update's state.)
    a_restarting_peer(json!({"fleetUpdate":{"state":"ready"}}), true).await;
}

#[tokio::test]
async fn a_rust_computer_switching_to_its_prepared_release_is_updating_not_away() {
    let _turn = beside_others().await;
    // As a Rust computer says it: the release it prepared (`staged`), never a setup update state.
    // Its conversation says "updating" while it switches, not "isn't answering".
    let prepared = json!({"version":"0.8.0-beta.54","sha256":"a".repeat(64)});
    a_restarting_peer(json!({"kuvo":"0.8.0-beta.53","staged":prepared}), false).await;
    // And once it runs the new one on trial (`switching`), until it confirms it.
    a_restarting_peer(json!({"kuvo":"0.8.0-beta.54","switching":prepared}), false).await;
}

/// A message sent from the phone, as its words reach the agent.
const PHONED: &str = "Hello\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>";

/// A computer six restarting into a new release, as `computer` says its update; with `locations`,
/// where its conversations are read from meanwhile.
async fn a_restarting_peer(computer: Value, locations: bool) {
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        fixture(home.path(), "", 5, Some(6));
        let key = encode(&public(6));
        let now = kuvo_peers::setup_lists::system_clock();
        let seen = now - 190_000;
        let catalog = json!({
            "agents":[{"id":"codex-cli","name":"Codex"}],
            "offered":{"known":{"engine":false,"agents":true},"models":[]},
        });
        // (As the box before the Rust one kept its own models: never shown again.)
        write(home.path(), "run/lists/runs-on.json", catalog.clone());
        for id in ["ses_here", "ses_switched"] {
            write(home.path(), &format!("agents/sessions/{id}/session.json"), json!({
                "id": id, "title": "Conversation", "time": {"created":1,"updated":2},
                "location":{"directory":"/scratch"},
            }));
        }
        write(home.path(), "agents/sessions/ses_here/messages.json", json!([
            {"id":"msg_phone","type":"user","text":PHONED,"time":{"created":1}},
            {"id":"msg_reply","type":"assistant","agent":"build","model":{"providerID":"codex-cli","id":"gpt"},
                "content":[{"type":"text","text":"Hi."}],"time":{"created":2,"completed":3}},
            {"id":"msg_idle","type":"idle","outcome":"succeeded","time":{"created":4}},
        ]));
        write(home.path(), "run/lists/sessions.json", json!({
            "epoch":"here","seq":1,"floor":0,"gone":{},"projects":{},"sessions":{
                "ses_here":{"seq":1,"place":"bridge","facts":{"kind":"chat","created":1,"updated":2,"directory":"/scratch"}},
                "ses_switched":{"seq":1,"place":"bridge","facts":{"kind":"chat","created":1,"updated":2,"directory":"/scratch"}},
            },
        }));
        write(home.path(), &format!("run/peers/{key}/lists-v1.json"), json!({
            "at":seen,"seen":seen,"catalog":catalog,"projects":[],"queues":[],"waiting":[],
            "sessions":[{"id":SESSION,"facts":{"kind":"chat","created":1,"updated":2,"directory":"/scratch"},"actions":["open","manage"]}],
        }));
        write(home.path(), &format!("run/peers/{key}/models-v1.json"), json!({"fingerprint":"0011223344556677","catalog":catalog}));
        write(home.path(), "run/peer-reach.json", json!({(&key): seen}));
        // Its last switch took 40 s, as heard here: the next says when it should be back.
        write(home.path(), "run/peer-switches.json", json!({(&key): 40_000}));
        write(home.path(), "run/peer-agents.json", json!({
            (&key): {"at":seen,"heard":seen,"list":[],"features":if computer.get("kuvo").is_some() { json!(["line.setup-lists","line.peer-conversation","models.told"]) } else { json!(["line.setup-lists","line.peer-conversation"]) },
                "computer":computer.clone(),
                "owns":format!("{}{}", kuvo_peers::directory::owned_digest("ses_onlyAnnouncement"),
                    kuvo_peers::directory::owned_digest("ses_here"))},
        }));
        write(home.path(), "run/moves/mov_switch.json", json!({
            "thing":"ses_switched","sessions":["ses_switched"],"peer":key,"role":"from",
            "stage":"switching","started":seen,"formatVersion":1,
        }));
        let messages = json!([{"id":"msg_fixed","role":"assistant","text":"I kept this page."}]);
        keep_copy(home.path(), &key, &format!("conversation/{SESSION}"), json!({ "at":seen,"data":messages }));
        let (_child, record) = start(home.path()).await;

        let (status, mut rows) = request_start(&record, "GET", "kuvo/setup/sessions/list/events", None, false).await;
        assert_eq!(status, 200);
        let mut sidebar = next_line(&mut rows).await;
        assert_eq!(sidebar["sessions"][SESSION]["on"], json!({
            "id":key,"name":"Computer 6","away":false,"updating":true,"actions":["open","manage"],
        }));

        let (status, mut runs) = request_start(&record, "GET", "kuvo/setup/runs-on/events", None, false).await;
        assert_eq!(status, 200);
        let first = next_line(&mut runs).await;
        assert_eq!(first["computers"][0]["here"], true);
        assert_eq!(first["computers"][0]["agents"], json!([]));
        assert_eq!(first["computers"][1]["away"], true);
        assert_eq!(first["computers"][1]["updating"], true);
        // (One that keeps its list as it is now, and one whose list may be from long ago.)
        let told = computer.get("kuvo").is_some();
        assert_eq!(first["computers"][1]["agents"], if told { catalog["agents"].clone() } else { json!([]) });
        assert_eq!(first["computers"][1]["offered"]["known"]["agents"], told);

        let path = format!("kuvo/peer-session/{key}/{SESSION}/messages");
        let away = json!({"computer":{"id":key,"name":"Computer 6"},"updating":true,"backAt":seen + 40_000});
        assert_eq!(request(&record, "GET", &path, None, true).await, (200, json!({
            "data":messages,"away":away,
        })));
        // Opened in one answer, the same: its last copy, where it is, and that it's away.
        let (status, opened) = request(&record, "GET", &format!("kuvo/sessions/{SESSION}/open?limit=100"), None, true).await;
        assert_eq!(status, 200);
        assert_eq!((&opened["data"], &opened["away"], &opened["on"]["id"]), (&messages, &away, &json!(key)));
        assert_eq!((opened.get("place"), opened.get("running"), &opened["parts"]), (None, None, &json!([])));

        if !locations {
            return;
        }
        let location = |id| format!("kuvo/sessions/{id}/location");
        let (status, announced) = request(&record, "GET", &location("ses_onlyAnnouncement"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(announced["on"]["id"], key);
        // The saved list can lack conversations made since the checkpoint. Wait for
        // the title that only the live read has before checking a negative lookup.
        while sidebar["sessions"]["ses_here"]["title"] != "Conversation" || sidebar.get("pending").is_some() {
            sidebar = next_line(&mut rows).await;
        }
        // The box reads the agents' store without starting a runtime. An ID
        // that neither computer owns is absent, not waiting for an engine.
        assert_eq!(request(&record, "GET", &location("ses_absent"), None, false).await, (404, json!({
            "message":"That conversation isn’t there any more.",
        })));
        let (status, here) = request(&record, "GET", &location("ses_here"), None, false).await;
        assert_eq!((status, here), (200, json!({"place":"agents","running":false})));
        // One here, opened in one answer: where it runs, its newest page, and what your message
        // on it is made of (sent from the phone), read by this box.
        let (status, opened) = request(&record, "GET", "kuvo/sessions/ses_here/open?limit=100", None, false).await;
        assert_eq!(status, 200, "{opened}");
        assert_eq!((&opened["place"], &opened["running"], opened.get("on")), (&json!("agents"), &json!(false), None));
        assert_eq!(opened["data"].as_array().map(|rows| rows.iter().map(|row| row["id"].clone()).collect::<Vec<_>>()),
            Some(vec![json!("msg_idle"), json!("msg_reply"), json!("msg_phone")]));
        assert_eq!(opened["parts"], json!([{"id":"msg_phone","text":PHONED,"parts":{"words":"Hello","phone":true}}]));
        let (status, moved) = request(&record, "GET", &location("ses_switched"), None, false).await;
        assert_eq!(status, 200);
        assert_eq!(moved["on"]["id"], key);
    }).await.expect("the kept catalog and conversation page are usable while the peer updates");
}

mod work {
    use super::*;
    use kuvo_peers::{
        calls::{
            Admission, Answer, Lead, MailedCall, Permission, RemoteWork, Request, Resource, Rule,
            Tool, WorkFuture,
        },
        directory::{ComputerKey, Member, Roster},
        remote_work::{Outcome, WorkHandle},
        setup_lists::{Reader, ResidentPeers},
        work_rows,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, Ordering},
    };

    const NOW: i64 = 1_800_000_000_000;
    const LEAD: &str = "ses_business";
    const MACHINE_LEAD: &str = "ses_machinelead";
    const BILLING: &str = "ses_billing";
    const OTHER: &str = "ses_other";
    const MISSING: &str = "ses_missing";
    const STOPPED: &str = "Stopped Billing";
    const LIST: &str = r#"{"rows":[{"session":"ses_billing","state":"idle"}]}"#;

    // A stand-in for the external session engine. Effects and queued messages use the same
    // durable operation identity across resident restarts.
    struct Engine {
        effects: std::path::PathBuf,
        notes: mpsc::UnboundedSender<(String, String)>,
        ask_first: AtomicBool,
        deny_push: AtomicBool,
        ask_push: AtomicBool,
        /// While true, what's asked with `slow` isn't done.
        held: tokio::sync::watch::Sender<bool>,
        /// The next conversation told something can't be, once.
        deaf: AtomicBool,
    }

    impl RemoteWork for Engine {
        fn inspect<'a>(
            &'a self,
            _: ComputerKey,
            call: &'a MailedCall,
        ) -> WorkFuture<'a, Admission> {
            Box::pin(async move {
                if call.request.session() == Some(MISSING) {
                    return Ok(Admission::Reject(format!(
                        "There's no session {MISSING} on this computer."
                    )));
                }
                if !matches!(call.from.as_str(), LEAD | MACHINE_LEAD)
                    || call.request.session().is_some_and(|id| id != BILLING)
                {
                    return Ok(Admission::Refused(Answer::refused(
                        "Only sessions started by this lead",
                    )));
                }
                if call.request.tool == Tool::AnswerAsk {
                    let command = call
                        .request
                        .args
                        .get("ask")
                        .and_then(Value::as_str)
                        .unwrap_or("git status");
                    let local_effect = if self.deny_push.load(Ordering::Relaxed) {
                        Some("deny")
                    } else if self.ask_push.load(Ordering::Relaxed) {
                        Some("ask")
                    } else {
                        None
                    };
                    let local_rules = local_effect
                        .into_iter()
                        .map(|effect| Rule {
                            action: "shell".into(),
                            resource: "git push*".into(),
                            effect: effect.into(),
                        })
                        .collect();
                    return Ok(Admission::Ask { id: command.into(), permission: Some(Permission {
                        title: "Billing".into(),
                        ask_first: self.ask_first.load(Ordering::Relaxed),
                        checks: vec![Resource {
                            action: "shell".into(),
                            value: command.into(),
                        }],
                        local_rules,
                    }) });
                }
                Ok(Admission::Ready)
            })
        }

        fn apply<'a>(&'a self, _: ComputerKey, call: &'a MailedCall) -> WorkFuture<'a, Answer> {
            Box::pin(async move {
                if call.request.args.get("slow").is_some() {
                    self.held.subscribe().wait_for(|held| !held).await.unwrap();
                }
                if call.request.tool == Tool::ListSessions
                    && call.request.args.get("wide").and_then(Value::as_bool) == Some(true)
                {
                    let row = json!({
                        "session":BILLING, "title":"職場".repeat(50),
                        "lastReply": "引用 \" 😀".repeat(250), "state":"finished",
                    });
                    return Ok(Answer::rows(vec![row; 90]));
                }
                let text = match call.request.tool {
                    Tool::ListSessions => LIST,
                    Tool::StopSession => STOPPED,
                    Tool::CompactSession => "Summarizing Billing",
                    Tool::SwitchModel => "Switched Billing",
                    Tool::ResumeSession => "Resumed Billing",
                    Tool::AnswerAsk if call.request.args["decision"] == "allow" => "Allowed",
                    Tool::AnswerAsk => "Denied",
                    _ => unreachable!(),
                };
                use std::io::Write;
                let path = self.effects.join(call.id.as_str());
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?
                    .write_all(text.as_bytes())?;
                Ok(Answer {
                    text: text.into(),
                    refused: false,
                    started_session: None,
                    answered_session: None,
                })
            })
        }

        fn deliver<'a>(
            &'a self,
            id: &'a kuvo_peers::outbox::Id,
            lead: &'a str,
            answer: &'a Answer,
        ) -> WorkFuture<'a, ()> {
            Box::pin(async move {
                use std::io::Write;
                if self.deaf.swap(false, Ordering::Relaxed) {
                    return Err(io::Error::other("It can't be told now."));
                }
                let path = self.effects.join(id.as_str());
                match fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(path)
                {
                    Ok(mut file) => {
                        file.write_all(answer.text.as_bytes())?;
                        self.notes.send((lead.into(), answer.text.clone())).ok();
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                Ok(())
            })
        }
    }

    fn engine(home: &Path) -> (Arc<Engine>, mpsc::UnboundedReceiver<(String, String)>) {
        let (notes, mailbox) = mpsc::unbounded_channel();
        let effects = home.join("effects");
        fs::create_dir_all(&effects).unwrap();
        (
            Arc::new(Engine {
                effects,
                notes,
                ask_first: false.into(),
                deny_push: false.into(),
                ask_push: false.into(),
                held: tokio::sync::watch::Sender::new(false),
                deaf: false.into(),
            }),
            mailbox,
        )
    }

    fn key(id: u8) -> ComputerKey {
        public(id + 3)
    }

    fn member(id: u8) -> Member {
        Member {
            id: None,
            key: key(id),
            address: Some(address_of(&[id; 32])),
            name: format!("Computer {id}"),
            kind: if id == 1 {
                ComputerKind::Mac
            } else {
                ComputerKind::Machine
            },
        }
    }

    async fn start_work(
        url: &str,
        id: u8,
        home: &Path,
        peers: &[u8],
        now: Arc<AtomicI64>,
        engine: Arc<Engine>,
    ) -> (ResidentPeers, WorkHandle) {
        let members: Vec<_> = peers.iter().copied().map(member).collect();
        let relay = Relay::start(Config {
            key: [id + 3; 32],
            secret: [id; 32],
            url: url.into(),
            grants: HashMap::new(),
            peers: members.iter().filter_map(Member::host).collect(),
            legacy_enrollers: vec![],
            hello: BoxHello {
                v: 1,
                name: member(id).name,
                app: "1".into(),
                kind: member(id).kind,
                engine: None,
            },
        });
        let mut resident = ResidentPeers::start(
            home,
            Roster {
                here: Some(key(id)),
                main: Some(key(1)),
                name: member(id).name,
                members,
            },
            Some(relay),
            None,
            Arc::new(move || now.load(Ordering::Relaxed)),
        )
        .await
        .unwrap();
        let handle = resident.attach_work(engine).await.unwrap();
        (resident, handle)
    }

    fn request(tool: Tool, args: Value) -> Request {
        Request {
            tool,
            args: args.as_object().unwrap().clone(),
            lead: Lead {
                name: "Business".into(),
                free: true,
                bot: None,
                start: None,
                rules: vec![],
            },
        }
    }

    async fn answer(handle: &WorkHandle, req: Request) -> Answer {
        match handle
            .call(key(2), LEAD.into(), req, false, false)
            .await
            .unwrap()
        {
            Outcome::Answer(answer) => answer,
            other => panic!("expected a work answer, got {other:?}"),
        }
    }

    async fn ready(resident: &ResidentPeers, other: u8, home: &Path) {
        let mut reader = resident.reader();
        loop {
            let path = home.join("run/peer-agents.json");
            // (The file can be there before the box's own view of it.)
            if reader.view().relay_connected
                && reader.view().advertises(&key(other), "work.elsewhere")
                && path.is_file()
                && announced(home)[encode(&key(other))]["features"]
                    .as_array()
                    .is_some_and(|features| features.iter().any(|name| name == "work.elsewhere"))
            {
                return;
            }
            reader.changed().await.unwrap();
        }
    }

    async fn away(mut reader: Reader, key: ComputerKey, expected: bool) {
        while reader.view().standing(key, reader.now()).away() != expected {
            reader.changed().await.unwrap();
        }
    }

    fn rows_file(home: &Path, from: u8) -> std::path::PathBuf {
        home.join("run/work/elsewhere").join(format!("{}.json", encode(&key(from))))
    }

    async fn work_observer(url: &str, id: u8, peer: u8) -> Relay {
        let mut observer = Relay::start(Config {
            url: url.into(),
            key: [id + 3; 32],
            secret: [id; 32],
            grants: HashMap::new(),
            peers: vec![member(peer).host().unwrap()],
            legacy_enrollers: vec![],
            hello: BoxHello {
                v: 1,
                name: "Observer".into(),
                app: "test".into(),
                kind: ComputerKind::Machine,
                engine: None,
            },
        });
        while !matches!(observer.events.recv().await, Some(Event::Connected(_))) {}
        observer
    }

    async fn send_work_mail(observer: &Relay, to: u8, fields: Value) {
        observer
            .sender
            .mail(
                member(to).host().unwrap(),
                kuvo_wire::mail::Envelope(fields.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
    }

    async fn next_rows(observer: &mut Relay) -> Value {
        loop {
            match observer.events.recv().await {
                Some(Event::Mail { envelope, .. }) => {
                    if let Some(rows) = envelope.0.get("rows") {
                        return rows.clone();
                    }
                }
                Some(_) => {}
                None => panic!("the work rows relay stopped"),
            }
        }
    }

    #[tokio::test]
    async fn work_rows_go_only_to_the_leads_computer_retry_until_acknowledged_and_wait_while_away()
    {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let peers = Destinations::default();
            let _relay = run_relay_with(listener, peers.clone());
            let b = tempfile::tempdir().unwrap();
            let other_lead = "ses_anotherlead";
            let a_key = encode(&key(1));
            let c_key = encode(&key(3));
            write(
                b.path(),
                "run/work/homes.json",
                json!({
                    (LEAD): {"key":a_key,"at":NOW}, (other_lead):{"key":c_key,"at":NOW},
                }),
            );
            let (engine_b, _) = engine(b.path());
            let now = Arc::new(AtomicI64::new(NOW));
            let mut a = work_observer(&url, 1, 2).await;
            let mut c = work_observer(&url, 3, 2).await;
            let (b_box, work) = start_work(&url, 2, b.path(), &[3, 1], now.clone(), engine_b).await;
            let mut reader = b_box.reader();
            while !reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
            let announce =
                |at| json!({"at":at,"agents":{"at":at,"list":[],"features":["work.elsewhere"]}});
            send_work_mail(&a, 2, announce(NOW)).await;
            send_work_mail(&c, 2, announce(NOW)).await;
            ready(&b_box, 1, b.path()).await;
            ready(&b_box, 3, b.path()).await;
            let snapshot = |title, both| {
                let row = |session| json!([{"session":session,"title":title,"state":"idle"}]);
                let mut leads = json!({(LEAD):row(BILLING)});
                if both {
                    leads[other_lead] = row(OTHER);
                }
                serde_json::from_value(leads).unwrap()
            };
            work.publish(snapshot("First copy", false)).await.unwrap();
            let first = next_rows(&mut a).await;
            assert_eq!(first["leads"][LEAD][0]["title"], "First copy");
            assert_eq!(
                read(b.path(), "run/work/pushed.json")
                    .as_object()
                    .unwrap()
                    .keys()
                    .collect::<Vec<_>>(),
                [&a_key]
            );

            let ack = json!({"delivered":{"id":first["id"],"ok":true},"at":NOW});
            send_work_mail(&c, 2, ack.clone()).await;
            now.store(NOW + 61_000, Ordering::Relaxed);
            let repeated = next_rows(&mut a).await;
            assert_eq!(repeated["id"], first["id"]);
            assert_eq!(repeated["at"], NOW + 61_000);
            send_work_mail(&a, 2, ack).await;
            until_file(b.path().join("run/work/pushed.json"), async || {
                read(b.path(), "run/work/pushed.json")[&a_key]["done"] == true
            })
            .await;

            now.store(NOW + 62_000, Ordering::Relaxed);
            work.publish(snapshot("Within the spacing window", true))
                .await
                .unwrap();
            let theirs = next_rows(&mut c).await;
            assert_eq!(
                theirs["leads"][other_lead][0]["title"],
                "Within the spacing window"
            );
            assert_eq!(
                read(b.path(), "run/work/pushed.json")[&a_key]["id"],
                first["id"]
            );

            let destination = peers.lock().await[&member(1).address.unwrap()].clone();
            drop(a);
            destination.closed().await;
            let b_relay = b_box.relay_handle().unwrap();
            b_relay
                .sender
                .mail(
                    member(1).host().unwrap(),
                    kuvo_wire::mail::Envelope(Default::default()),
                )
                .await
                .unwrap();
            let is_away = |home: &Path| {
                fs::read(home.join("run/peer-reach.json"))
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                    .is_some_and(|copy| copy[&a_key] == NOW + 62_000)
            };
            while !is_away(b.path()) {
                reader.changed().await.unwrap();
            }

            now.store(NOW + 80_000, Ordering::Relaxed);
            work.publish(snapshot("Fresh copy", true)).await.unwrap();
            let theirs = next_rows(&mut c).await;
            assert_eq!(theirs["leads"][other_lead][0]["title"], "Fresh copy");
            assert_eq!(theirs["leads"][LEAD], Value::Null);
            let pushed = read(b.path(), "run/work/pushed.json");
            assert_eq!(pushed[&a_key]["id"], first["id"]);
            assert_eq!(pushed[&a_key]["done"], true);

            let mut a = work_observer(&url, 1, 2).await;
            send_work_mail(&a, 2, announce(NOW + 80_000)).await;
            let returned = next_rows(&mut a).await;
            assert_eq!(returned["leads"][LEAD][0]["title"], "Fresh copy");
            assert_ne!(returned["id"], first["id"]);
        })
        .await
        .expect("rows go only to the owner and retry until its receipt");
    }

    #[tokio::test]
    async fn a_session_has_a_remote_owner_only_while_one_computer_claims_it() {
        let _turn = beside_others().await;
        use kuvo_peers::directory::RecordScope;

        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let home = tempfile::tempdir().unwrap();
            let (engine, _) = engine(home.path());
            let now = Arc::new(AtomicI64::new(NOW));
            let (resident, _) = start_work(&url, 1, home.path(), &[2, 3], now, engine).await;
            let second = work_observer(&url, 2, 1).await;
            let third = work_observer(&url, 3, 1).await;
            let mut reader = resident.reader();
            let owner = |reader: &Reader, id| {
                reader
                    .view()
                    .owner_of(RecordScope::Session, id, NOW)
                    .and_then(|owner| owner.key)
            };
            let row = |id| json!({"session":id,"name":id,"kind":"session"});
            send_work_mail(
                &second,
                1,
                json!({"at":NOW,
                    "agents":{"at":NOW,"list":[row(SESSION),row("invalid")]}
                }),
            )
            .await;
            while owner(&reader, SESSION).is_none() {
                reader.changed().await.unwrap();
            }
            assert_eq!(owner(&reader, SESSION), Some(key(2)));
            let kept = announced(home.path());
            assert_eq!(kept[encode(&key(2))]["list"], json!([row(SESSION)]));

            send_work_mail(
                &second,
                1,
                json!({"at":NOW,"agents":{"at":NOW-1,"list":[]},
                    "setupLists":{"at":NOW,"sessions":[],"projects":[],"queues":[],"waiting":[],
                        "catalog":kuvo_peers::lists::Catalog::default()}
                }),
            )
            .await;
            while !home
                .path()
                .join(format!("run/peers/{}/lists-v1.json", encode(&key(2))))
                .is_file()
            {
                reader.changed().await.unwrap();
            }
            assert_eq!(owner(&reader, SESSION), Some(key(2)));

            send_work_mail(
                &third,
                1,
                json!({"at":NOW,"agents":{"at":NOW,"list":[row(SESSION),row(OTHER)]}}),
            )
            .await;
            while owner(&reader, OTHER).is_none() {
                reader.changed().await.unwrap();
            }
            assert_eq!(owner(&reader, OTHER), Some(key(3)));
            assert_eq!(owner(&reader, SESSION), None);

            send_work_mail(
                &third,
                1,
                json!({"at":NOW+1,"agents":{"at":NOW+1,"list":[]}}),
            )
            .await;
            while owner(&reader, OTHER).is_some() {
                reader.changed().await.unwrap();
            }
            assert_eq!(owner(&reader, SESSION), Some(key(2)));
        })
        .await
        .expect("authenticated announcements update remote ownership in order");
    }

    #[tokio::test]
    async fn peers_announce_changes_answer_refreshes_and_repeat_after_ten_minutes() {
        let _turn = beside_others().await;
        // The resident now runs the copy heartbeat once per elapsed minute.
        // Two explicit 60-second advances leave the original 18-second I/O budget.
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let a = tempfile::tempdir().unwrap();
            let (engine_a, _) = engine(a.path());
            let now = Arc::new(AtomicI64::new(NOW));
            // The observing computer sends no startup advertisements of its own. The
            // announcement carrying the attached work feature ends the initial exchange.
            let mut observer = work_observer(&url, 2, 1).await;
            let (a_box, _) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a).await;
            let b_relay = observer.handle();
            let events = &mut observer.events;
            loop {
                if let Some(Event::Mail { envelope, .. }) = events.recv().await
                    && envelope.0.get("agents").and_then(|entry| entry["features"].as_array())
                        .is_some_and(|features| features.iter().any(|feature| feature == "work.elsewhere")) {
                    assert_eq!(envelope.0.get("ask"), Some(&json!("agents")));
                    break;
                }
            }
            now.store(NOW + 60_001, Ordering::Relaxed);
            time::pause();
            time::advance(Duration::from_secs(60)).await;
            time::resume();
            loop {
                if let Some(Event::Mail { envelope, key: sender, .. }) = events.recv().await
                    && sender == key(1)
                    && envelope.0.get("at").and_then(Value::as_i64) == Some(NOW + 60_001) {
                    assert!(!envelope.0.contains_key("agents"), "an unchanged announcement waits ten minutes");
                    if envelope.0.contains_key("activity") { break; }
                }
            }

            now.store(NOW + 601_000, Ordering::Relaxed);
            time::pause();
            time::advance(Duration::from_secs(60)).await;
            time::resume();
            loop {
                if let Some(Event::Mail { envelope, key: sender, .. }) = events.recv().await
                    && sender == key(1)
                    && let Some(agents) = envelope.0.get("agents")
                    && agents["at"] == NOW + 601_000 {
                    // (Its own conversation list isn't read yet, so it announces none: an
                    // empty one would make the other computer drop its copy.)
                    assert_eq!(agents.get("list"), None, "{agents}");
                    break;
                }
            }

            a_box.local(kuvo_peers::lists::Local {
                list: Some(serde_json::from_value(json!({"epoch":"work","seq":1,"projects":{},"sessions":{
                    (LEAD): { "facts": { "kind":"chat","directory":"/scratch","title":"Business", "created":10, "updated":20 },
                        "place":"engine" }
                }})).unwrap()),
                ..Default::default()
            }).await;
            loop {
                if let Some(Event::Mail { envelope, key: sender, .. }) = events.recv().await
                    && sender == key(1)
                    && let Some(agents) = envelope.0.get("agents")
                    && agents["list"][0]["session"] == LEAD {
                    assert_eq!(agents["list"], json!([{"session":LEAD,"name":"Business","kind":"session","project":"Chats"}]));
                    assert_eq!(envelope.0.get("at"), Some(&json!(NOW + 601_000)));
                    break;
                }
            }

            let value = json!({"ask":"agents", "at":NOW + 601_000});
            b_relay.sender.mail(member(1).host().unwrap(), kuvo_wire::mail::Envelope(value.as_object().unwrap().clone())).await.unwrap();
            loop {
                if let Some(Event::Mail { envelope, key: sender, .. }) = events.recv().await
                    && sender == key(1)
                    && let Some(agents) = envelope.0.get("agents") {
                    assert_eq!(agents["list"][0]["session"], LEAD);
                    assert!(!envelope.0.contains_key("ask"), "the reply does not ask again");
                    break;
                }
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn work_done_here_for_another_computer_holds_up_no_other_call() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let ((engine_a, _), (engine_b, _)) = (engine(a.path()), engine(b.path()));
            let now = Arc::new(AtomicI64::new(NOW));
            let (a_box, a_work) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a.clone()).await;
            let (b_box, b_work) = start_work(&url, 2, b.path(), &[1], now, engine_b.clone()).await;
            ready(&a_box, 2, a.path()).await;
            ready(&b_box, 1, b.path()).await;
            let from_b = |tool, args| {
                let work = b_work.clone();
                async move { work.call(key(1), MACHINE_LEAD.into(), request(tool, args), false, false).await.unwrap() }
            };

            // A is busy with a stop for B: it still lists B's sessions, and B still lists A's.
            engine_a.held.send_replace(true);
            let mut stop = tokio::spawn(from_b(Tool::StopSession, json!({"session":BILLING, "slow":true})));
            let begun = || a_work.call(key(2), LEAD.into(), request(Tool::ListSessions, json!({})), false, false);
            for _ in 0..3 {
                let listed = time::timeout(Duration::from_secs(4), begun()).await.expect("A's own call waited for B's");
                assert!(matches!(listed.unwrap(), Outcome::Answer(answer) if answer.text == LIST));
                let listed = time::timeout(Duration::from_secs(4), from_b(Tool::ListSessions, json!({}))).await;
                assert!(matches!(listed.expect("B's list waited for its stop"), Outcome::Answer(answer) if answer.text == LIST));
            }
            if let Ok(early) = time::timeout(Duration::from_millis(100), &mut stop).await {
                panic!("the stop ended while it was held: {early:?}");
            }
            engine_a.held.send_replace(false);
            assert!(matches!(stop.await.unwrap(), Outcome::Answer(answer) if answer.text == STOPPED));

            // A list that doesn't come is given up within seconds.
            engine_b.held.send_replace(true);
            let slow = a_work.call(key(2), LEAD.into(), request(Tool::ListSessions, json!({"slow":true, "page":1})), false, false);
            let gave_up = time::timeout(Duration::from_secs(9), slow).await.expect("the list waited too long");
            assert!(matches!(gave_up.unwrap(), Outcome::Away { kept: false, sent: true, .. }));
            engine_b.held.send_replace(false);
        })
        .await
        .unwrap();
    }

    /// The files of what was done, by call, once `count` are there.
    async fn effects(engine: &Engine, count: usize) -> HashMap<String, String> {
        loop {
            let files: HashMap<_, _> = fs::read_dir(&engine.effects).unwrap().map(|file| {
                let path = file.unwrap().path();
                (path.file_name().unwrap().to_string_lossy().into_owned(), fs::read_to_string(path).unwrap())
            }).collect();
            if files.len() >= count && files.values().all(|text| !text.is_empty()) { return files; }
            time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_leads_calls_are_done_once_each_in_order_and_only_if_they_still_may() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let b = tempfile::tempdir().unwrap();
            let (engine_b, _) = engine(b.path());
            let now = Arc::new(AtomicI64::new(NOW));
            let mut a = work_observer(&url, 1, 2).await;
            let (b_box, _b_work) = start_work(&url, 2, b.path(), &[1, 3], now, engine_b.clone()).await;
            let mut reader = b_box.reader();
            while !reader.view().relay_connected { reader.changed().await.unwrap(); }
            send_work_mail(&a, 2, json!({"at":NOW, "agents":{"at":NOW, "list":[], "features":["work.elsewhere"]}})).await;
            ready(&b_box, 1, b.path()).await;
            let call = |id: &str, tool: &str, args: Value| json!({"at":NOW, "call":{"id":id, "from":LEAD, "at":NOW, "made":NOW,
                "tool":tool, "args":args, "as":{"name":"Business", "free":true, "rules":[]}}});
            engine_b.held.send_replace(true);
            let (first, second, third) = ("cal_firstOfTheLeads0", "cal_secondOfTheLeads", "cal_thirdOfTheLeads0");
            let slow = call(first, "stop_session", json!({"session":BILLING, "slow":true}));
            send_work_mail(&a, 2, slow.clone()).await;
            send_work_mail(&a, 2, slow).await;
            send_work_mail(&a, 2, call(second, "compact_session", json!({"session":BILLING}))).await;
            send_work_mail(&a, 2, call(third, "stop_session", json!({"session":BILLING}))).await;
            // A list asked after them is answered while they wait.
            let listed = "cal_listOfTheLeads00";
            send_work_mail(&a, 2, call(listed, "list_sessions", json!({}))).await;
            let done = effects(&engine_b, 1).await;
            assert_eq!(done.keys().collect::<Vec<_>>(), [listed]);
            // The lead moves to a third computer meanwhile: what waited is no longer this one's to ask.
            write(b.path(), "run/work/homes.json", json!({(LEAD): {"key":encode(&key(3)), "at":NOW}}));
            engine_b.held.send_replace(false);
            let mut refused = Vec::new();
            while refused.len() < 2 {
                if let Some(Event::Mail { envelope, .. }) = a.events.recv().await
                    && let Some(receipt) = envelope.0.get("delivered").filter(|receipt| receipt["ok"] == false)
                {
                    refused.push(receipt["id"].clone());
                }
            }
            assert_eq!(refused, [second, third]);
            let done = effects(&engine_b, 2).await;
            assert_eq!((done.len(), done[first].as_str()), (2, STOPPED));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_answer_a_conversation_couldnt_be_told_reaches_it_later_once() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let ((engine_a, mut told), (engine_b, _)) = (engine(a.path()), engine(b.path()));
            let now = Arc::new(AtomicI64::new(NOW));
            let (a_box, a_work) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a.clone()).await;
            let (b_box, _b_work) = start_work(&url, 2, b.path(), &[1], now.clone(), engine_b.clone()).await;
            ready(&a_box, 2, a.path()).await;
            ready(&b_box, 1, b.path()).await;
            // Its tool stops waiting before the stop is done.
            engine_b.held.send_replace(true);
            let mut stopping = Box::pin(a_work.call(key(2), LEAD.into(), request(Tool::StopSession, json!({"session":BILLING, "slow":true})), true, false));
            assert!(time::timeout(Duration::from_secs(1), &mut stopping).await.is_err());
            drop(stopping);
            engine_a.deaf.store(true, Ordering::Relaxed);
            engine_b.held.send_replace(false);
            while engine_a.deaf.load(Ordering::Relaxed) { time::sleep(Duration::from_millis(10)).await; }
            assert!(told.try_recv().is_err());
            // Its computer sends the answer again a minute later.
            time::sleep(Duration::from_millis(700)).await;
            now.store(NOW + 61_000, Ordering::Relaxed);
            answer(&a_work, request(Tool::ListSessions, json!({}))).await;
            assert_eq!(told.recv().await.unwrap(), (LEAD.to_owned(), format!("[On Computer 2] {STOPPED}")));
            answer(&a_work, request(Tool::ListSessions, json!({}))).await;
            assert!(told.try_recv().is_err());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_lead_can_list_summarize_and_stop_work_elsewhere_and_only_answer_within_its_rules() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let _relay = run_relay(listener);
            let a = tempfile::tempdir().unwrap();
            let b = tempfile::tempdir().unwrap();
            let (engine_a, _) = engine(a.path());
            let (engine_b, _) = engine(b.path());
            let now = Arc::new(AtomicI64::new(NOW));
            let (a_box, a_work) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a).await;
            let (b_box, b_work) = start_work(&url, 2, b.path(), &[1], now, engine_b.clone()).await;
            ready(&a_box, 2, a.path()).await;
            ready(&b_box, 1, b.path()).await;

            let list = answer(&a_work, request(Tool::ListSessions, json!({}))).await;
            assert_eq!((list.text.as_str(), list.refused), (LIST, false));
            let from_machine = b_work
                .call(
                    key(1),
                    MACHINE_LEAD.into(),
                    request(Tool::ListSessions, json!({})),
                    false,
                    false,
                )
                .await
                .unwrap();
            let Outcome::Answer(from_machine) = from_machine else {
                panic!("expected a reply from the Mac, got {from_machine:?}");
            };
            assert_eq!(
                (from_machine.text.as_str(), from_machine.refused),
                (LIST, false)
            );
            assert_eq!(
                answer(
                    &a_work,
                    request(Tool::CompactSession, json!({"session":BILLING}))
                )
                .await
                .text,
                "Summarizing Billing"
            );
            let switch = request(Tool::SwitchModel, json!({"session":BILLING, "model":"claude-code/opus"}));
            assert_eq!(answer(&a_work, switch).await.text, "Switched Billing");
            let resume = request(Tool::ResumeSession, json!({"session":BILLING}));
            assert_eq!(answer(&a_work, resume).await.text, "Resumed Billing");
            let foreign = answer(
                &a_work,
                request(Tool::StopSession, json!({"session":OTHER})),
            )
            .await;
            assert!(foreign.refused);
            assert_eq!(foreign.text, "Only sessions started by this lead");
            assert_eq!(
                answer(
                    &a_work,
                    request(Tool::StopSession, json!({"session":BILLING}))
                )
                .await
                .text,
                STOPPED
            );

            let allow = || {
                request(
                    Tool::AnswerAsk,
                    json!({"session":BILLING,"ask":"git push origin main","decision":"allow"}),
                )
            };
            engine_b.deny_push.store(true, Ordering::Relaxed);
            let blocked_here = answer(&a_work, allow()).await;
            assert!(blocked_here.refused && blocked_here.text.starts_with("You can't allow that"));
            engine_b.deny_push.store(false, Ordering::Relaxed);
            engine_b.ask_push.store(true, Ordering::Relaxed);
            let blocked_by_local_ask = answer(&a_work, allow()).await;
            assert!(
                blocked_by_local_ask.refused
                    && blocked_by_local_ask
                        .text
                        .starts_with("You can't allow that")
            );
            engine_b.ask_push.store(false, Ordering::Relaxed);

            let rule = |effect: &str| Rule {
                action: "shell".into(),
                resource: "*".into(),
                effect: effect.into(),
            };
            let mut lead_asks = allow();
            lead_asks.lead.rules = vec![rule("allow"), rule("ask")];
            let blocked_at_home = answer(&a_work, lead_asks).await;
            assert!(
                blocked_at_home.refused && blocked_at_home.text.starts_with("You can't allow that")
            );

            let mut not_full_access = allow();
            not_full_access.lead.free = false;
            let blocked_command = answer(&a_work, not_full_access).await;
            assert!(blocked_command.refused);
            let mut oversized = allow();
            oversized.lead.rules = vec![rule("allow"); 301];
            assert!(answer(&a_work, oversized).await.refused);

            engine_b.ask_first.store(true, Ordering::Relaxed);
            let ask_first = answer(&a_work, allow()).await;
            assert!(ask_first.refused && ask_first.text.contains("Ask First"));
            assert_eq!(
                answer(
                    &a_work,
                    request(
                        Tool::AnswerAsk,
                        json!({"session":BILLING,"ask":"git push origin main","decision":"deny"})
                    )
                )
                .await
                .text,
                "Denied"
            );
            engine_b.ask_first.store(false, Ordering::Relaxed);
            assert_eq!(answer(&a_work, allow()).await.text, "Allowed");
            assert_eq!(fs::read_dir(&engine_b.effects).unwrap().count(), 7);
        })
        .await
        .unwrap();
    }

    async fn send_wire_call(resident: &ResidentPeers, given: Value) -> (Value, Value) {
        let handle = resident.relay_handle().unwrap();
        let mut events = handle.subscribe().unwrap();
        let id = given["id"].clone();
        let suffix = id.as_str().unwrap().strip_prefix("cal_").unwrap();
        assert!(
            (16..=40).contains(&suffix.len()),
            "invalid call fixture {id}"
        );
        let answer = format!("{}-a", id.as_str().unwrap());
        let envelope =
            kuvo_wire::mail::Envelope(json!({"call":given,"at":NOW}).as_object().unwrap().clone());
        handle
            .sender
            .mail(member(2).host().unwrap(), envelope)
            .await
            .unwrap();
        let (mut receipt, mut letter) = (None, None);
        loop {
            if let kuvo_peers::relay::RelayEvent::Mail {
                envelope,
                key: sender,
                ..
            } = &*events.recv().await.unwrap()
                && *sender == key(2)
            {
                if let Some(got) = envelope.0.get("delivered").filter(|got| got["id"] == id) {
                    if got["ok"] == false {
                        return (got.clone(), Value::Null);
                    }
                    receipt = Some(got.clone());
                }
                if let Some(got) = envelope.0.get("letter").filter(|got| got["id"] == answer) {
                    letter = Some(got.clone());
                }
            }
            if let (Some(receipt), Some(letter)) = (&receipt, &letter) {
                return (receipt.clone(), letter.clone());
            }
        }
    }

    #[tokio::test]
    async fn a_resent_call_keeps_its_answer_after_restart_and_an_expired_allow_has_no_effect() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let peers = Destinations::default();
            let _relay = run_relay_with(listener, peers.clone());
            let a = tempfile::tempdir().unwrap();
            let b = tempfile::tempdir().unwrap();
            let (engine_a, _) = engine(a.path());
            let (engine_b, _) = engine(b.path());
            write(b.path(), "run/work/homes.json", json!({"ses_wronghome":{"key":encode(&key(3)), "at":NOW}}));
            let now = Arc::new(AtomicI64::new(NOW));
            // (Each work handle kept: dropped, its computer stops taking work calls.)
            let (a_box, _a_work) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a).await;
            let (b_box, b_work) = start_work(&url, 2, b.path(), &[1, 3], now.clone(), engine_b.clone()).await;
            ready(&a_box, 2, a.path()).await;
            let given = |id: &str, tool: &str, args: Value, made: i64| json!({
                "id":id,"tool":tool,"from":LEAD,"as":{"name":"Business","rules":[],"free":true},
                "args":args, "made":made, "at":NOW
            });
            let id = "cal_abcdefgh01234567";
            let call = given(id, "stop_session", json!({"session":BILLING}), NOW);
            let (receipt, answer) = send_wire_call(&a_box, call.clone()).await;
            assert_eq!(receipt, json!({"id":id,"ok":true}));
            assert_eq!(answer["note"], json!({
                "from":"Computer 2","words":STOPPED,"line":STOPPED,"delivery":"queue","about":[BILLING],
            }));
            let old = peers.lock().await[&member(2).address.unwrap()].clone();
            drop((b_box, b_work));
            old.closed().await;
            let (b_box, _b_work) = start_work(&url, 2, b.path(), &[1, 3], now, engine_b.clone()).await;
            ready(&b_box, 1, b.path()).await;
            assert_eq!(send_wire_call(&a_box, call).await, (receipt, answer));
            assert_eq!(fs::read_to_string(engine_b.effects.join(id)).unwrap(), STOPPED);

            let (receipt, letter) = send_wire_call(&a_box, given("cal_deadline01234567", "answer_ask",
                json!({"session":BILLING,"ask":"git status","decision":"allow","reason":"Check current work"}),
                NOW - 86_400_001)).await;
            assert_eq!(receipt["ok"], true);
            assert_eq!(letter["refused"], true);
            assert!(letter["note"]["words"].as_str().unwrap().contains("away for over a day"));
            assert_eq!(fs::read_dir(&engine_b.effects).unwrap().count(), 1);

            let (_, list) = send_wire_call(&a_box, given("cal_wide000001234567", "list_sessions", json!({"wide":true}), NOW)).await;
            assert_eq!(list["read"], json!({}));
            let text = list["text"].as_str().unwrap();
            assert!(text.len() <= 22_000);
            let answer: Value = serde_json::from_str(text).expect("complete list JSON");
            let rows = answer["rows"].as_array().unwrap();
            assert!(!rows.is_empty() && rows.len() < 90);
            assert!(rows.iter().all(|row| row["title"] == "職場".repeat(50)));

            for sequence in 0..25 {
                let id = format!("cal_throughout_{sequence:08}");
                let (receipt, list) = send_wire_call(&a_box, given(&id, "list_sessions", json!({}), NOW)).await;
                assert_eq!(receipt, json!({"id":id, "ok":true}));
                assert_eq!(list["text"], LIST);
            }
            let (refused, letter) = send_wire_call(&a_box, given("cal_badtools01234567", "prompt_session", json!({}), NOW)).await;
            assert_eq!(refused, json!({
                "id":"cal_badtools01234567","ok":false,
                "why":"That isn't something another computer can do here.",
            }));
            assert!(letter.is_null());

            let mut local = kuvo_peers::lists::Local::default();
            local.ownership.held.insert((kuvo_peers::directory::RecordScope::Session, "ses_ownlead".into()));
            let mut reader = b_box.reader();
            b_box.local(local).await;
            while reader.view().local.ownership.held.is_empty() { reader.changed().await.unwrap(); }
            let stop = |id| given(id, "stop_session", json!({"session":BILLING}), NOW);
            let mut own = stop("cal_local00001234567");
            own["from"] = "ses_ownlead".into();
            assert_eq!(send_wire_call(&a_box, own).await.0, json!({
                "id":"cal_local00001234567","ok":false,
                "why":"That conversation is on this computer: another can't speak for it.",
            }));
            let mut claimed = stop("cal_claim00123456789");
            claimed["from"] = "ses_wronghome".into();
            let (receipt, _) = send_wire_call(&a_box, claimed).await;
            assert_eq!((receipt["ok"].clone(), receipt["retry"].clone()), (json!(false), json!(true)));
            let mut old = stop("cal_stale00123456789");
            old["at"] = (NOW - 172_800_000).into();
            let (receipt, _) = send_wire_call(&a_box, old).await;
            assert_eq!((receipt["ok"].clone(), receipt["retry"].clone()), (json!(false), json!(true)));
            assert_eq!(fs::read_dir(&engine_b.effects).unwrap().count(), 26);

        }).await.unwrap();
    }

    #[test]
    fn an_away_peer_gets_its_oldest_call_at_each_retry_until_it_returns() {
        use kuvo_peers::calls::{Calls, Home, Outgoing, PeerState};
        let run = tempfile::tempdir().unwrap();
        let mut outbox = Calls::open(&run.path().join("run"));
        let enqueue = |outbox: &mut Calls, session, at| {
            outbox
                .enqueue(
                    key(2),
                    LEAD.into(),
                    request(Tool::StopSession, json!({"session":session})),
                    false,
                    false,
                    at,
                )
                .unwrap()
        };
        let first = enqueue(&mut outbox, BILLING, NOW);
        let second = enqueue(&mut outbox, OTHER, NOW + 1);
        let send = |outbox: &mut Calls, now, state| {
            outbox.round(now, true, |_| state, |_| Home::Local).unwrap()
        };
        let id = |mail: &Outgoing| match mail {
            Outgoing::Mail { envelope, .. } => {
                envelope.0["call"]["id"].as_str().unwrap().to_owned()
            }
            Outgoing::Failed(_) => panic!("retry unexpectedly failed"),
        };
        let (one, retry) = send(&mut outbox, NOW + 1, PeerState::Away);
        assert_eq!(one.len(), 1);
        assert_eq!(id(&one[0]), first.as_str());
        assert_eq!(retry, Some(NOW + 60_001));
        let (waiting, retry) = send(&mut outbox, NOW + 2000, PeerState::Away);
        assert!(waiting.is_empty());
        assert_eq!(retry, Some(NOW + 60_001));
        assert_eq!(
            id(&send(&mut outbox, NOW + 60_001, PeerState::Away).0[0]),
            first.as_str()
        );
        outbox.heard(key(2), NOW + 60_002);
        let (back, _) = send(&mut outbox, NOW + 60_002, PeerState::Online);
        assert_eq!(
            back.iter().map(id).collect::<Vec<_>>(),
            [first.as_str(), second.as_str()]
        );
        outbox.finish(&first).unwrap();
        outbox.finish(&second).unwrap();
        let (empty, retry) = send(&mut outbox, NOW + 60_003, PeerState::Online);
        assert!(empty.is_empty());
        assert_eq!(retry, None);
    }

    #[test]
    fn answers_without_an_ask_id_never_replay_but_expiry_is_reported() {
        use kuvo_peers::calls::{Calls, Home, Outgoing, PeerState};
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let mut outbox = Calls::open(&run);
        let allow = || request(Tool::AnswerAsk, json!({"session":BILLING,"decision":"allow"}));
        let expired = outbox
            .enqueue(key(2), LEAD.into(), allow(), true, false, NOW - 86_400_001)
            .unwrap();
        outbox
            .enqueue(key(2), LEAD.into(), allow(), true, false, NOW)
            .unwrap();
        drop(outbox);

        // Neither answer can be sent after restart. Only the expired one has a result due.
        let mut reopened = Calls::open(&run);
        let (work, _) = reopened
            .round(NOW, true, |_| PeerState::Online, |_| Home::Local)
            .unwrap();
        assert!(matches!(work.as_slice(), [Outgoing::Failed(failure)] if failure.id == expired));
    }

    #[tokio::test]
    async fn an_away_computer_keeps_its_last_work_rows_and_the_stop_reaches_it_on_return() {
        let _turn = beside_others().await;
        time::timeout(HUNG, async {
            let listener = relay_socket().await;
            let url = relay_url(&listener);
            let peers = Destinations::default();
            let _relay = run_relay_with(listener, peers.clone());
            let a = tempfile::tempdir().unwrap();
            let b = tempfile::tempdir().unwrap();
            let (engine_a, mut mailbox) = engine(a.path());
            let (engine_b, _) = engine(b.path());
            let now = Arc::new(AtomicI64::new(NOW));
            let (a_box, a_work) = start_work(&url, 1, a.path(), &[2], now.clone(), engine_a).await;
            let (b_box, b_work) =
                start_work(&url, 2, b.path(), &[1], now.clone(), engine_b.clone()).await;
            ready(&a_box, 2, a.path()).await;
            ready(&b_box, 1, b.path()).await;
            assert_eq!(
                answer(&a_work, request(Tool::ListSessions, json!({})))
                    .await
                    .text,
                LIST
            );
            let snapshot = serde_json::from_value(
                json!({(LEAD):[{"session":BILLING,"state":"idle","title":"Billing"}]}),
            )
            .unwrap();
            b_work.publish(snapshot).await.unwrap();

            let reader = a_box.reader();
            until_file(rows_file(a.path(), 2), async || {
                let rows = work_rows::for_lead(&reader, LEAD).await.unwrap();
                if let [told] = rows.as_slice() {
                    assert_eq!(told.rows[0].session, BILLING);
                    assert_eq!(told.at, NOW);
                }
                rows.len() == 1
            })
            .await;

            let destination = peers.lock().await[&member(2).address.unwrap()].clone();
            drop(b_box);
            destination.closed().await;
            // The list itself encounters the missing relay link. It returns immediately
            // on the relay's refusal, well before the ordinary call timeout.
            let unavailable = time::timeout(
                Duration::from_secs(2),
                a_work.call(key(2), LEAD.into(), request(Tool::ListSessions, json!({})), false, false),
            ).await.expect("the relay reports that the computer is away").unwrap();
            assert!(matches!(unavailable, Outcome::Away { kept: false, .. }));
            let mut changes = a_box.reader();
            let known_away = |home: &Path| {
                fs::read(home.join("run/peer-reach.json")).ok()
                    .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                    .is_some_and(|record| record[encode(&key(2))] == NOW)
            };
            while !known_away(a.path()) {
                changes.changed().await.unwrap();
            }
            now.store(NOW + 65_000, Ordering::Relaxed);
            away(a_box.reader(), key(2), true).await;
            let rows = work_rows::for_lead(&reader, LEAD).await.unwrap();
            assert_eq!(rows[0].standing.last_seen(), Some(NOW));
            let stopped = a_work
                .call(
                    key(2),
                    LEAD.into(),
                    request(Tool::StopSession, json!({"session":BILLING})),
                    true,
                    false,
                )
                .await
                .unwrap();
            assert!(matches!(
                stopped,
                Outcome::Away {
                    kept: true,
                    sent: false,
                    ..
                }
            ));
            assert!(mailbox.try_recv().is_err());
            let offer = fs::read_dir(a.path().join("run/outbox/sending"))
                .unwrap()
                .map(|entry| {
                    read(
                        a.path(),
                        entry
                            .unwrap()
                            .path()
                            .strip_prefix(a.path())
                            .unwrap()
                            .to_str()
                            .unwrap(),
                    )
                })
                .find(|entry| entry["call"]["tool"] == "stop_session")
                .unwrap();
            assert_eq!(offer["from"], LEAD);
            let quiet = a_work.call(key(2), LEAD.into(), request(Tool::StopSession, json!({"session":MISSING})),
                true, true).await.unwrap();
            assert!(matches!(quiet, Outcome::Away { kept: true, sent: false, .. }));
            let doomed = a_work.call(key(2), LEAD.into(), request(Tool::StopSession, json!({"session":MISSING})),
                true, false).await.unwrap();
            assert!(matches!(doomed, Outcome::Away { kept: true, sent: false, .. }));


            now.store(NOW + 80_000, Ordering::Relaxed);
            let (returned, fresh_work) =
                start_work(&url, 2, b.path(), &[1], now.clone(), engine_b.clone()).await;
            away(a_box.reader(), key(2), false).await;
            let mut results = vec![mailbox.recv().await.unwrap(), mailbox.recv().await.unwrap()];
            results.sort();
            assert_eq!(results, [
                (LEAD.into(), format!("[Not done] Your stop_session for {MISSING} on Computer 2: There's no session {MISSING} on this computer.")),
                (LEAD.into(), "[On Computer 2] Stopped Billing".into()),
            ]);
            write(a.path(), "run/outbox/sending/cal_ticket0000000000.json", json!({
                "call": request(Tool::AnswerAsk, json!({"session":BILLING,"decision":"allow"})),
                "peer":encode(&key(2)), "from":LEAD, "to":"", "at":NOW - 86_400_000,
            }));
            let (lead, words) = mailbox.recv().await.unwrap();
            assert_eq!(lead, LEAD);
            assert_eq!(words, format!("[Not done] Your answer_ask for {BILLING} on Computer 2 wasn't done: that computer wasn't back in time. An allow waits a day at most, as what it was for may have changed. Look at what it asks with list_sessions once it's back."));
            assert_eq!(fs::read_dir(&engine_b.effects).unwrap().count(), 2);
            assert!(mailbox.try_recv().is_err());

            // The returned engine's full empty snapshot must clear the old list.
            fresh_work.publish(Default::default()).await.unwrap();
            until_file(rows_file(a.path(), 2), async || {
                work_rows::for_lead(&reader, LEAD).await.unwrap().is_empty()
            })
            .await;
            let origins = read(a.path(), "run/work/homes.json");
            assert_eq!(origins[BILLING]["key"], encode(&key(2)));
            assert_eq!(origins[BILLING]["at"], NOW);
            let relay = returned.relay_handle().unwrap();
            let mut events = relay.subscribe().unwrap();
            let stale_id = "rws_replayed";
            let stale = json!({"at":NOW, "rows":{"id":stale_id,"at":NOW, "leads":{(LEAD):[{"session":BILLING,"title":"Old copy","state":"idle"}]}}});
            relay.sender.mail(member(1).host().unwrap(), kuvo_wire::mail::Envelope(stale.as_object().unwrap().clone())).await.unwrap();
            loop {
                if let kuvo_peers::relay::RelayEvent::Mail { envelope, .. } = &*events.recv().await.unwrap()
                    && let Some(receipt) = envelope.0.get("delivered")
                    && receipt["id"] == stale_id {
                    assert_eq!(receipt["ok"], true);
                    break;
                }
            }
            assert!(work_rows::for_lead(&reader, LEAD).await.unwrap().is_empty());

            // A newer copy still arrives, but only well-formed rows reach the list.
            now.store(NOW + 81_000, Ordering::Relaxed);
            let fresh = json!({"at":NOW+81_000, "rows":{
                "id":"rws_clean_rows", "at":NOW+81_000, "leads":{(LEAD):[
                    {"session":BILLING,"title":"Broken","state":"exploded"},
                    {"session":OTHER,"title":"Two\u{202e} lines\nhere","state":"idle"}
                ]}
            }});
            relay.sender.mail(member(1).host().unwrap(), Envelope(fresh.as_object().unwrap().clone())).await.unwrap();
            until_file(rows_file(a.path(), 2), async || {
                let rows = work_rows::for_lead(&reader, LEAD).await.unwrap();
                if let [copy] = rows.as_slice() {
                    assert_eq!(copy.rows.len(), 1);
                    assert_eq!(copy.rows[0].session, OTHER);
                    assert_eq!(copy.rows[0].title, "Two lines here");
                }
                rows.len() == 1
            })
            .await;
        })
        .await
        .unwrap();
    }
}

/// A capable recipient gets an acknowledged single-row change; one with a
/// missing base gets the complete list again. The legacy wire remains intact.
#[tokio::test]
async fn setup_list_mail_changes_only_one_row_and_repairs_a_missing_base() {
    let _turn = beside_others().await;
    use kuvo_peers::parts::{Part, Parts};
    async fn letter(peer: &mut Relay, fields: &[&str]) -> (String, Value, usize) {
        let mut parts = Parts::default();
        let mut bytes = 0;
        loop {
            let event = peer.events.recv().await.expect("peer event line closed");
            let Event::Mail { envelope, .. } = event else { continue };
            bytes += envelope.encode().len();
            for field in fields {
                let Some(value) = envelope.0.get(*field) else { continue };
                if let Some(part) = value.get("part") {
                    if let Some(body) = parts.add(serde_json::from_value::<Part>(part.clone()).unwrap()) {
                        return ((*field).into(), serde_json::from_slice(&body).unwrap(), bytes);
                    }
                } else {
                    return ((*field).into(), value.clone(), bytes);
                }
            }
        }
    }
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(home.path(), &url, 1, Some(2));
        busy_computer(home.path(), 2000, 0);
        let _relay = run_relay(listener);
        let (_resident, _) = start(home.path()).await;
        let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
        let mail = |v: Value| Envelope(v.as_object().unwrap().clone());
        let announce = |at, features| mail(json!({"at":at,"agents":{"at":at,"list":[],"features":features},"ask":"agents"}));
        let at = system_clock();
        peer.sender.mail(host(1), announce(at, vec!["line.setup-lists","bots.peer-activity",kuvo_peers::setup_lists::LIST_DELTA_FEATURE])).await.unwrap();
        let first = loop {
            let (_, full, _) = letter(&mut peer, &["setupLists"]).await;
            if full["sessions"].as_array().is_some_and(|rows| rows.len() == 2000) { break full }
        };
        peer.sender.mail(host(1), mail(json!({"setupListsAck":first["at"]}))).await.unwrap();
        let change = |title: &str| write(home.path(), "agents/sessions/ses_fixture0001/session.json", json!({
            "id":"ses_fixture0001","title":title,
            "time":{"created":1_700_000_000_001u64},"location":{"directory":"/scratch/elsewhere"},
        }));
        let mut changed_title = "One changed title".to_owned();
        change(&changed_title);
        let mut total_mail = 0usize;
        let patch = loop {
            let (field, patch, bytes) = letter(&mut peer, &["setupLists", "setupListsDelta"]).await;
            total_mail += bytes;
            let has_change = patch["sessions"].as_array().is_some_and(|rows| rows.iter().any(|r| r["facts"]["title"] == changed_title));
            if field == "setupListsDelta" && has_change { break patch }
            peer.sender.mail(host(1), mail(json!({"setupListsAck":patch["at"]}))).await.unwrap();
            if field == "setupLists" && has_change {
                // A forced startup copy can cover the first edit. Once it is
                // acknowledged, the following edit must be a delta.
                changed_title.push('!');
                change(&changed_title);
            }
        };
        eprintln!("one recipient: whole list {} bytes, delta {} bytes, all received mail since the change {total_mail} bytes", serde_json::to_vec(&first).unwrap().len(), serde_json::to_vec(&patch).unwrap().len());
        assert_eq!(patch["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(patch["sessions"][0]["id"], "ses_fixture0001");
        assert!(serde_json::to_vec(&patch).unwrap().len() < 1000);
        // The receiver no longer has the named base, so asks for a full copy.
        peer.sender.mail(host(1), mail(json!({"setupListsAck":0}))).await.unwrap();
        let recovered = loop {
            let (_, full, _) = letter(&mut peer, &["setupLists"]).await;
            if full["at"].as_i64() > patch["at"].as_i64() { break full }
        };
        assert_eq!(recovered["sessions"].as_array().unwrap().len(), 2000);
        assert_eq!(recovered["sessions"][1]["facts"]["title"], changed_title);
        // A released computer announcing only the original capability still receives full lists.
        peer.sender.mail(host(1), announce(at+1, vec!["line.setup-lists","bots.peer-activity"])).await.unwrap();
        let (_, legacy, _) = letter(&mut peer, &["setupLists"]).await;
        assert!(legacy["at"].as_i64() > recovered["at"].as_i64());
        assert_eq!(legacy["sessions"].as_array().unwrap().len(), 2000);
    }).await.expect("the list changed and the recipient resynced");
}

// Read marks travel in the same authoritative lists as the unread dots.
fn seed_read_session(
    home: &Path,
    id: &str,
    parent: Option<&str>,
    directory: &str,
    bot: Option<&str>,
) {
    let mut header = json!({"id":id,"title":id,"location":{"directory":directory},
        "time":{"created":10,"updated":20,"activity":20,"idle":20},
        "metadata":{"kuvoAgent":"codex"},"model":{"providerID":"codex-cli","id":"gpt-test"}});
    if let Some(parent) = parent {
        header["parentID"] = json!(parent);
    }
    if let Some(bot) = bot {
        header["metadata"]["kuvo"] = json!({"bot":bot});
    }
    write(home, &format!("agents/sessions/{id}/session.json"), header);
}

#[tokio::test]
async fn another_agents_sessions_are_unread_only_when_they_ask_or_answer_you_on_both_computers() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_relay(listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let ids = ["ses_mine", "ses_by_bot", "ses_by_session", "ses_asking", "ses_opened", "ses_marked", "ses_written", "ses_helper"];
        for id in ids {
            if id == "ses_helper" {
                seed_read_session(&b, id, Some("ses_by_bot"), "/scratch/project", None);
                continue;
            }
            seed_read_session(&b, id, None, "/scratch/project", None);
            if id == "ses_mine" { continue; }
            let path = format!("agents/sessions/{id}/session.json");
            let mut header = read(&b, &path);
            header["metadata"]["kuvo"] = if id == "ses_by_session" {
                json!({"startedBy":"ses_mine"})
            } else {
                json!({"startedBy":"ses_lead","by":{"bot":"bot_lead","name":"Lead"},"wake":["finished"]})
            };
            // Marked as followed by a release before.
            if id == "ses_marked" {
                header["userFollows"] = json!(true);
            }
            if matches!(id, "ses_opened" | "ses_asking" | "ses_written") {
                header["time"].as_object_mut().unwrap().remove("idle");
            }
            write(&b, &path, header);
        }
        let store = kuvo_agents::session_store::SessionStore::new(b.join("agents/sessions"));
        let turn = async |id: &str, at: u64, text: &str| {
            assert!(store.write_messages(id, vec![
                json!({"type":"user","id":format!("msg_{at}"),"time":{"created":at - 1},"text":text}),
                json!({"type":"idle","id":format!("msg_{at}_end"),"time":{"created":at},"outcome":"succeeded"}),
            ]).await.unwrap());
            let path = format!("agents/sessions/{id}/session.json");
            let mut header = read(&b, &path);
            header["time"]["idle"] = json!(at);
            write(&b, &path, header);
        };
        turn("ses_by_bot", 20, "[Message from Lead · ses_lead] Check").await;
        // You write in it, it answers, then its starter has another turn of it.
        turn("ses_written", 20, "Check").await;
        turn("ses_written", 30, "[Message from Lead · ses_lead] Carry on").await;
        // Opened before its first turn ends, then across a restart.
        let (mut process, owner) = start(&b).await;
        assert_eq!(request(&owner, "POST", "kuvo/sessions/ses_opened/read", Some(json!({})), true).await.0, 200);
        process.kill().await.unwrap();
        turn("ses_opened", 20, "[Message from Lead · ses_lead] Check").await;
        write(&b, "run/vault-asks.json", json!({"version":1,"entries":[{"question":{
            "id":"q_abcdefghij","at":25,"kind":"item","session":"ses_asking","bot":"bot_lead","always":false
        }}]}));
        let (_a, app) = start(&a).await;
        let (_b, owner) = start(&b).await;
        for (computer, route) in [(&owner, "kuvo/sessions/list/events"), (&app, "kuvo/setup/sessions/list/events")] {
            let (status, mut states) = request_start(computer, "GET", route, None, true).await;
            assert_eq!(status, 200);
            let mut rows = HashMap::new();
            loop {
                let state = next_line(&mut states).await;
                if state["full"] == true { rows.clear(); }
                if let Some(changes) = state["sessions"].as_object() {
                    rows.extend(changes.iter().map(|(id, row)| (id.clone(), row.clone())));
                }
                if !ids.iter().all(|id| rows.contains_key(*id)) || rows["ses_asking"]["asked"] != 25 { continue; }
                for id in ["ses_by_bot", "ses_by_session", "ses_helper", "ses_opened", "ses_marked"] {
                    assert!(rows[id]["unread"].is_null(), "{route} {id}");
                }
                assert_eq!(rows["ses_asking"]["unread"], 25, "{route}");
                for id in ["ses_mine", "ses_written"] {
                    assert_eq!(rows[id]["unread"], 20, "{route} {id}");
                }
                let mut targets = state["unreadSessions"].as_array().unwrap().iter()
                    .map(|row| row["session"].as_str().unwrap()).collect::<Vec<_>>();
                targets.sort_unstable();
                assert_eq!(targets, ["ses_asking", "ses_mine", "ses_written"], "{route}");
                break;
            }
        }
    }).await.expect("both lists show the same replies and pending question");
}

#[tokio::test]
async fn read_marks_opened_subagents_stay_read_across_computers_and_restart() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_relay(listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        seed_read_session(&b, "ses_lead", None, "/scratch/project", None);
        seed_read_session(&b, "ses_native", Some("ses_lead"), "/scratch/project", None);
        // Older OpenCode subagents are listed from its database until they are opened.
        let path = b.join("data/opencode");
        fs::create_dir_all(&path).unwrap();
        let db = rusqlite::Connection::open(path.join("opencode.db")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        db.execute_batch(include_str!("../../../test/fixtures/rehome/engine-2.2.6.sql")).unwrap();
        db.execute_batch("INSERT INTO session_v2 (id, parent_id, project_id, slug, directory, title, version, time_created, time_updated, time_idle)
            VALUES ('ses_oldchild', 'ses_lead', '@ROOT@', 'child', '/scratch/project', 'Old child', '2.2.6', 10, 20, 20)").unwrap();
        drop(db);
        let (_a, app) = start(&a).await;
        let (mut b_process, owner) = start(&b).await;
        let (status, mut states) = request_start(&app, "GET", "kuvo/setup/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        loop {
            let state = next_line(&mut states).await;
            if state["sessions"]["ses_oldchild"]["unread"] == 20 && state["sessions"]["ses_native"]["unread"] == 20 { break; }
        }
        for child in ["ses_native", "ses_oldchild"] {
            let (status, answer) = request(&owner, "POST", &format!("kuvo/sessions/{child}/read"), Some(json!({})), true).await;
            assert_eq!((status, answer), (200, json!({"read":true})), "opening {child}");
            loop {
                let state = next_line(&mut states).await;
                if state["sessions"][child]["kind"] == "subagent" && state["sessions"][child]["unread"].is_null() { break; }
            }
        }
        b_process.kill().await.unwrap();
        let (_b, owner) = start(&b).await;
        let (status, answer) = request(&owner, "POST", "kuvo/sessions/ses_oldchild/read", Some(json!({})), true).await;
        assert_eq!((status, answer), (200, json!({"read":false})));
        let (_, answer) = request(&owner, "POST", "kuvo/sessions/ses_native/read", Some(json!({})), true).await;
        assert_eq!(answer, json!({"read":false}));
        let (status, mut states) = request_start(&owner, "GET", "kuvo/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        let mut all = HashMap::<String, Value>::new();
        loop {
            let state = next_line(&mut states).await;
            if let Some(rows) = state["sessions"].as_object() {
                all.extend(rows.iter().map(|(id, facts)| (id.clone(), facts.clone())));
            }
            if state["pending"].is_null() && ["ses_oldchild", "ses_native"].iter().all(|id| all.contains_key(*id)) {
                assert_eq!(all["ses_oldchild"]["unread"], Value::Null);
                assert_eq!(all["ses_native"]["unread"], Value::Null);
                break;
            }
        }
    }).await.expect("subagents' read marks reach the other computer and survive restart");
}

// One unread session is beyond the first page of a project on another computer.
#[tokio::test]
async fn the_unread_target_beyond_a_remote_projects_first_page_clears_with_mark_all() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_relay(listener);
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        write(&b, "box/projects.json", json!({"projects":[{"directory":"/scratch/hidden","name":"Hidden"}]}));
        seed_read_session(&b, "ses_unread", None, "/scratch/hidden", None);
        seed_read_session(&b, "ses_child", Some("ses_unread"), "/scratch/hidden", None);
        seed_read_session(&b, "ses_archived", None, "/scratch/hidden", None);
        seed_read_session(&b, "ses_archived_child", Some("ses_archived"), "/scratch/hidden", None);
        seed_read_session(&b, "ses_orphan", Some("ses_missing_parent"), "/scratch/hidden", None);
        let mut archived = read(&b, "agents/sessions/ses_archived/session.json");
        archived["time"]["archived"] = json!(25);
        write(&b, "agents/sessions/ses_archived/session.json", archived);
        for i in 0..6 {
            let id = format!("ses_seen_{i}");
            seed_read_session(&b, &id, None, "/scratch/hidden", None);
            let path = format!("agents/sessions/{id}/session.json");
            let mut header = read(&b, &path);
            header["time"] = json!({"created":10,"updated":30+i,"activity":30+i,"idle":30+i,"viewed":30+i});
            write(&b, &path, header);
        }
        let (_a, app) = start(&a).await;
        let (_b, owner) = start(&b).await;
        let (status, mut states) = request_start(&app, "GET", "kuvo/setup/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        let state = loop {
            let state = next_line(&mut states).await;
            if ["ses_unread", "ses_child", "ses_archived", "ses_archived_child", "ses_orphan"].iter().all(|id| state["sessions"][*id]["unread"] == 20) { break state; }
        };
        let project = state["sessions"]["ses_unread"]["project"].as_str().unwrap();
        assert!(state["projects"][project]["shown"].as_array().unwrap().iter().all(|id| id != "ses_unread"));
        assert_eq!(state["unreadSessions"], json!([
            {"session":"ses_child","root":"ses_unread","project":project,"unread":20},
            {"session":"ses_unread","root":"ses_unread","project":project,"unread":20}
        ]));
        let (status, mut local_states) = request_start(&owner, "GET", "kuvo/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        let local = next_line(&mut local_states).await;
        assert_eq!(local["unreadSessions"], json!([
            {"session":"ses_child","root":"ses_unread","project":"/scratch/hidden","unread":20},
            {"session":"ses_unread","root":"ses_unread","project":"/scratch/hidden","unread":20}
        ]));
        assert_eq!(request(&owner, "POST", "kuvo/sessions/read", None, true).await, (200, json!({"read":2})));
        loop {
            let local = next_line(&mut local_states).await;
            if local["unreadSessions"] == json!([]) {
                assert_ne!(local["full"], true, "a delta line carries the whole projection");
                break;
            }
        }
        loop {
            let state = next_line(&mut states).await;
            if state["sessions"]["ses_unread"]["unread"].is_null() && state["sessions"]["ses_child"]["unread"].is_null() {
                for id in ["ses_archived", "ses_archived_child", "ses_orphan"] {
                    assert_eq!(state["sessions"][id]["unread"], 20, "not a reachable unread target: {id}");
                }
                assert_eq!(state["unreadSessions"], json!([]));
                break;
            }
        }
    }).await.expect("remote unread target and its list mark clear together");
}

#[tokio::test]
async fn read_marks_project_then_everything_clears_sessions_subagents_bots_and_groups() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        fixture(home, "", 1, None);
        write(home, "box/projects.json", json!({"projects":[{"directory":"/scratch/one","name":"One"},{"directory":"/scratch/two","name":"Two"}]}));
        seed_read_session(home, "ses_one", None, "/scratch/one", None);
        seed_read_session(home, "ses_child", Some("ses_one"), "/scratch/one", None);
        seed_read_session(home, "ses_two", None, "/scratch/two", None);
        // A project bot has a delegated task in another project.
        seed_read_session(home, "ses_otherwork", None, "/scratch/two", None);
        let mut task = read(home, "agents/sessions/ses_otherwork/session.json");
        task["metadata"]["kuvo"] = json!({"by":{"bot":"bot_one","name":"One"}});
        write(home, "agents/sessions/ses_otherwork/session.json", task);
        for (bot, session, project) in [("bot_one", "ses_botone", "/scratch/one"), ("bot_two", "ses_bottwo", "/scratch/two")] {
            let folder = home.join("bots").join(bot);
            write(home, &format!("bots/{bot}/bot.json"), json!({"kuvo":1,"id":bot,"name":bot,"project":project}));
            fs::write(folder.join("session"), session).unwrap();
            fs::write(folder.join("via"), "bridge").unwrap();
            seed_read_session(home, session, None, folder.to_str().unwrap(), Some(bot));
        }
        let at = "2020-01-01T00:00:00Z";
        write(home, "groups/grp_team/group.json", json!({"kuvo":1,"status":"active","group":{"id":"grp_team","name":"Team","members":["bot_one","bot_two"],"seats":{},"heard":{},"created":at}}));
        write(home, "groups/grp_team/messages.json", json!([{"kind":"message","id":"gm_reply","author":"bot_one","text":"Done.","time":at}]));
        let (_box, record) = start(home).await;
        let (status, mut states) = request_start(&record, "GET", "kuvo/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        let all = ["ses_one", "ses_child", "ses_two", "ses_botone", "ses_bottwo", "ses_otherwork"];
        // The local stream sends changed rows after its first full list.
        let take = |list: &mut HashMap<String, Value>, state: Value| {
            if state["full"] == true { list.clear(); }
            if let Some(rows) = state["sessions"].as_object() {
                list.extend(rows.iter().map(|(id, facts)| (id.clone(), facts.clone())));
            }
            for gone in state["gone"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                list.remove(gone);
            }
        };
        let mut facts = HashMap::new();
        loop {
            take(&mut facts, next_line(&mut states).await);
            if all.iter().all(|id| facts.get(*id).is_some_and(|row| row["unread"] == 20)) { break; }
        }
        let bots_now = |value: &Value, id: &str| value["bots"].as_array().unwrap().iter()
            .find(|bot| bot["id"] == id).unwrap()["now"]["state"].clone();
        let bots = request(&record, "GET", "kuvo/bots", None, true).await.1;
        assert_eq!(bots_now(&bots, "bot_one"), "done");
        assert_eq!(bots_now(&bots, "bot_two"), "done");
        // (Its chat from 0.7.2, as one of today's.)
        let team = async || {
            loop {
                let list = request(&record, "GET", "kuvo/group_chats", None, true).await.1;
                if let Some(chat) = list["groupChats"].get(0) { break chat.clone(); }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let chat = team().await;
        assert_eq!((&chat["groupChat"]["id"], &chat["name"], &chat["unread"]), (&json!("group_chat_grpteam"), &json!("Team"), &json!(true)), "{chat}");
        let project = request(&record, "POST", "kuvo/sessions/read?project=%2Fscratch%2Fone", Some(json!({})), true).await;
        assert_eq!(project, (200, json!({"read":3})));
        let (_, info) = request(&record, "GET", "kuvo/info", None, true).await;
        let features = info["features"].as_array().unwrap();
        assert!(features.contains(&json!("sessions.read")));
        assert!(features.contains(&json!("sessions.read.project")));
        loop {
            take(&mut facts, next_line(&mut states).await);
            if ["ses_one","ses_child","ses_botone"].iter().all(|id| facts.get(*id).is_some_and(|row| row["unread"].is_null())) {
                assert_eq!(facts["ses_two"]["unread"], 20);
                assert_eq!(facts["ses_bottwo"]["unread"], 20);
                assert_eq!(facts["ses_otherwork"]["unread"], 20);
                break;
            }
        }
        let bots = request(&record, "GET", "kuvo/bots", None, true).await.1;
        assert_eq!(bots_now(&bots, "bot_one"), "idle");
        assert_eq!(bots_now(&bots, "bot_two"), "done");
        assert_eq!(team().await["unread"], true);
        assert_eq!(request(&record, "POST", "kuvo/sessions/read", None, true).await, (200, json!({"read":4})));
        loop {
            take(&mut facts, next_line(&mut states).await);
            if all.iter().all(|id| facts.get(*id).is_some_and(|row| row["unread"].is_null())) { break; }
        }
        let bots = request(&record, "GET", "kuvo/bots", None, true).await.1;
        assert_eq!(bots_now(&bots, "bot_one"), "idle");
        assert_eq!(bots_now(&bots, "bot_two"), "idle");
        assert_eq!(team().await["unread"], false);
        assert_eq!(request(&record, "POST", "kuvo/sessions/read", None, true).await, (200, json!({"read":0})));
    }).await.expect("all dots clear");
}

/// Removing a project uses the folders kept on the resident. The preview does not change
/// anything; keeping its files is the default, and only the explicitly named source may be trashed.
#[tokio::test]
async fn remove_project_keeps_files_unless_its_source_is_explicitly_confirmed() {
    let _turn = beside_others().await;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("box-home");
    fixture(&home, "", 1, None);
    let keep = root.path().join("keep project");
    let extra = root.path().join("other folder");
    let delete = root.path().join("delete project");
    let trash = root.path().join("trash");
    let owner = root.path().join("another project");
    let shared = root.path().join("shared folder");
    let linked = root.path().join("linked project");
    let tree = root.path().join("external checkout");
    for folder in [&keep, &extra, &delete, &owner, &shared, &linked, &tree] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("source.txt"), b"project files").unwrap();
    }
    write(
        &home,
        "box/projects.json",
        json!({"version":1,"projects":[
            {"directory":owner,"folders":[shared]},
            {"directory":keep,"folders":[extra,delete,shared]},
            {"directory":delete,"folders":[]},
            {"directory":linked,"folders":[]}
        ]}),
    );
    // The owning repository's metadata references an external linked checkout.
    let git = linked.join(".git");
    let registration = git.join("worktrees/external");
    for folder in [git.join("objects"), git.join("refs"), registration.clone()] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        registration.join("gitdir"),
        format!("{}\n", tree.join(".git").display()),
    )
    .unwrap();
    fs::write(
        tree.join(".git"),
        format!("gitdir: {}\n", registration.display()),
    )
    .unwrap();
    for (id, folder) in [
        ("ses_project", &keep),
        ("ses_extra", &extra),
        ("ses_delete", &delete),
        ("ses_shared", &shared),
    ] {
        write(
            &home,
            &format!("agents/sessions/{id}/session.json"),
            json!({
                "id":id,"title":"Fixture","location":{"directory":folder},"time":{"created":1700000000000u64}
            }),
        );
        write(
            &home,
            &format!("agents/sessions/{id}/messages.json"),
            json!([
                {"type":"assistant","id":"msg_fixture","time":{"created":1700000000000u64,"completed":1700000000001u64}}
            ]),
        );
    }
    let (mut resident, record) = start_with_trash(&home, Some(&trash)).await;
    let path = |route: &str, folder: &Path| {
        format!(
            "{route}?directory={}",
            percent_encoding::utf8_percent_encode(
                folder.to_str().unwrap(),
                percent_encoding::NON_ALPHANUMERIC
            )
        )
    };
    let (status, before) = request(
        &record,
        "GET",
        &path("kuvo/projects/remove", &keep),
        None,
        true,
    )
    .await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(
        before["confirm"]["body"],
        format!(
            "Its sessions are archived. The folder {} on Computer 1 and its files stay on disk.",
            keep.display()
        )
    );
    assert_eq!(before["deleteFolder"]["directory"], json!(keep));
    assert_eq!(before["deleteFolder"]["can"], true);
    assert_eq!(
        read(&home, "box/projects.json")["projects"][1]["removed"],
        Value::Null
    );
    // While a source-folder move holds the non-stale project writer guard,
    // a concurrent project edit must refuse instead of re-adding it after the move.
    let writer = kuvo_store::locks::try_file_lock(&home.join("run/.projects-edit.lock")).unwrap();
    let (status, refused) = request(
        &record,
        "PUT",
        &path("kuvo/projects", &keep),
        Some(json!({"name":"Concurrent edit"})),
        true,
    )
    .await;
    assert_eq!(status, 503, "{refused}");
    assert_eq!(
        refused["message"],
        "The project list is being changed. Try again in a moment."
    );
    assert_eq!(
        read(&home, "box/projects.json")["projects"][1]["name"],
        Value::Null
    );
    drop(writer);
    let (status, removed) =
        request(&record, "DELETE", &path("kuvo/projects", &keep), None, true).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["archived"], 2);
    let mut sessions = removed["sessions"].as_array().unwrap().clone();
    sessions.sort_by_key(|id| id.as_str().unwrap().to_owned());
    assert_eq!(sessions, vec![json!("ses_extra"), json!("ses_project")]);
    for id in ["ses_project", "ses_extra"] {
        let header = read(&home, &format!("agents/sessions/{id}/session.json"));
        assert_eq!(header["metadata"]["kuvo.archived"], true, "{header}");
    }
    for id in ["ses_delete", "ses_shared"] {
        let header = read(&home, &format!("agents/sessions/{id}/session.json"));
        assert_ne!(header["metadata"]["kuvo.archived"], true, "{header}");
    }
    for folder in [&keep, &extra] {
        assert_eq!(
            fs::read(folder.join("source.txt")).unwrap(),
            b"project files"
        );
    }
    // Removed projects' settings are intentionally kept. Their other folders no longer appear
    // in the worktrees map, but a session restored by the user must still be archived on a retry.
    let (status, restored) = request(
        &record,
        "POST",
        "kuvo/sessions/ses_extra/archive",
        Some(json!({"archived":false})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{restored}");
    let (status, again) =
        request(&record, "DELETE", &path("kuvo/projects", &keep), None, true).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["sessions"], json!(["ses_extra"]));
    for id in ["ses_delete", "ses_shared"] {
        let header = read(&home, &format!("agents/sessions/{id}/session.json"));
        assert_ne!(header["metadata"]["kuvo.archived"], true, "{header}");
    }
    let (status, blocked) = request(
        &record,
        "GET",
        &path("kuvo/projects/remove", &linked),
        None,
        true,
    )
    .await;
    assert_eq!(status, 200, "{blocked}");
    assert_eq!(blocked["deleteFolder"]["can"], false);
    assert!(
        blocked["deleteFolder"]["message"]
            .as_str()
            .unwrap()
            .contains("linked Git worktrees")
    );
    let (status, refused) = request(
        &record,
        "DELETE",
        &path("kuvo/projects", &linked),
        Some(json!({"deleteFolder":linked})),
        true,
    )
    .await;
    assert_eq!(status, 400, "{refused}");
    assert!(linked.exists());
    assert!(tree.join(".git").exists());
    let delete_path = path("kuvo/projects", &delete);
    let (status, refused) = request(
        &record,
        "DELETE",
        &delete_path,
        Some(json!({"deleteFolder":extra})),
        true,
    )
    .await;
    assert_eq!(status, 400, "{refused}");
    assert!(delete.exists());
    assert!(extra.exists());
    let (status, checked) = request(
        &record,
        "GET",
        &path("kuvo/projects/remove", &delete),
        None,
        true,
    )
    .await;
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["deleteFolder"]["can"], true);
    let (status, refused) = request(
        &record,
        "DELETE",
        &delete_path,
        Some(json!({"deleteFolder":delete})),
        false,
    )
    .await;
    assert_eq!(status, 403, "{refused}");
    assert!(delete.exists());
    let (status, removed) = request(
        &record,
        "DELETE",
        &delete_path,
        Some(json!({"deleteFolder":checked["deleteFolder"]["directory"]})),
        true,
    )
    .await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["archived"], 1);
    assert!(!delete.exists());
    let entries = fs::read_dir(&trash)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        fs::read(entries[0].path().join("delete project/source.txt")).unwrap(),
        b"project files"
    );
    let (status, listed) = request(&record, "GET", "kuvo/projects", None, true).await;
    assert_eq!(status, 200);
    for (folder, removed) in [
        (&keep, true),
        (&delete, true),
        (&owner, false),
        (&linked, false),
    ] {
        let project = listed["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["directory"] == json!(folder))
            .unwrap();
        assert_eq!(project["removed"] == true, removed, "{project}");
    }
    resident.kill().await.unwrap();
}

/// The same tools, each but queue_use (which the user asks for) offered only when the user asks.
fn assert_only_when_asked(shown: &Value, offered: &Value) {
    let (shown, offered) = (shown["tools"].as_array().unwrap(), offered["tools"].as_array().unwrap());
    assert_eq!(offered.len(), shown.len());
    for (shown, offered) in shown.iter().zip(offered) {
        let mut expected = shown.clone();
        if shown["name"] != "queue_use" {
            expected["description"] = format!(
                "Use only when the user asks you to use the Work Queue. {}",
                shown["description"].as_str().unwrap()
            ).into();
        }
        assert_eq!(offered, &expected);
    }
}

// The app's setup-wide switch changes what the running box offers agents, without removing their
// tools. A restart preserves the choice.
#[tokio::test]
async fn a_work_queue_turned_off_stops_encouraging_agents_to_use_it() {
    let _turn = beside_others().await;
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let (mut process, record) = start(&home).await;
    let preference = "kuvo/work-queue/preferences";
    let tools = "kuvo/work-queue/tools";
    assert_eq!(request(&record, "GET", preference, None, true).await, (200, json!({"useWorkQueue":true})));
    let (status, shown) = request(&record, "GET", tools, None, false).await;
    assert_eq!(status, 200);
    // What an agent is told of the Work Queue comes with each turn's instructions, so a
    // running agent hears a change (kuvo_agents' inbox tests); the tools carry none.
    assert_eq!(shown["instructions"], "");
    let (status, info) = request(&record, "GET", "kuvo/info", None, true).await;
    assert_eq!(status, 200);
    assert!(info["features"].as_array().unwrap().contains(&json!("work-queue.preferences")));
    assert_eq!(request(&record, "PATCH", preference, Some(json!({"useWorkQueue":"false"})), true).await.0, 400);
    let on = json!({"useWorkQueue":true});
    assert_eq!(request(&record, "GET", tools, None, false).await, (200, shown.clone()));
    let off = json!({"useWorkQueue":false});
    assert_eq!(request(&record, "PATCH", preference, Some(off.clone()), true).await, (200, off.clone()));
    let (status, offered) = request(&record, "GET", tools, None, false).await;
    assert_eq!(status, 200);
    assert_eq!(offered["instructions"], "");
    assert_only_when_asked(&shown, &offered);
    // An agent may read the tool catalog, but cannot change the app's preference.
    assert_eq!(request(&record, "PATCH", preference, Some(json!({"useWorkQueue":true})), false).await.0, 403);
    process.kill().await.unwrap();
    let (_process, record) = start(&home).await;
    assert_eq!(request(&record, "GET", preference, None, true).await, (200, off));
    assert_eq!(request(&record, "GET", tools, None, false).await, (200, offered));
    assert_eq!(request(&record, "PATCH", preference, Some(on.clone()), true).await, (200, on));
    assert_eq!(request(&record, "GET", tools, None, false).await, (200, shown));
}

// A second computer changes the setup-wide switch on the main. Both read the same choice when it
// reaches them.
#[tokio::test]
async fn work_queue_use_is_shared() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let a = scratch.path().join("main");
        let b = scratch.path().join("member");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let destinations = Destinations::default();
        let _relay = run_leased(listener, destinations.clone());
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let (_main_process, main) = start(&a).await;
        let (_member_process, member) = start(&b).await;
        while !a.join("run/setup-relay-lease.json").is_file()
            || destinations.lock().await.len() != 2
        {
            tokio::task::yield_now().await;
        }
        let preference = "kuvo/work-queue/preferences";
        assert_eq!(request(&member, "PATCH", preference, Some(json!({"useWorkQueue":false})), true).await,
            (200, json!({"useWorkQueue":false})));
        assert_eq!(request(&main, "GET", preference, None, true).await,
            (200, json!({"useWorkQueue":false})));
        assert_eq!(request(&main, "PATCH", preference, Some(json!({"useWorkQueue":true})), true).await,
            (200, json!({"useWorkQueue":true})));
        loop {
            let (status, preferences) = request(&member, "GET", preference, None, true).await;
            assert_eq!(status, 200);
            if preferences["useWorkQueue"] == true { break; }
            tokio::task::yield_now().await;
        }
    }).await.expect("the Work Queue switch reaches the other computer");
}

#[cfg(feature = "agent-runtime-fixture")]
async fn expect_unpaused(record: &Value, session: &str) {
    let (code, queue) = request(record, "GET", &format!("kuvo/sessions/{session}/queue"), None, true).await;
    assert_eq!(code, 200, "{session}: {queue}");
    assert_eq!(queue["paused"], false, "The fixture prompt for {session} was held: {queue}");
}

// Real resident, queue writer and turn lifecycle; only the coding agent's CLI is
// replaced by the shared adapter stand-in. The item is linked before its prompt.
#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test]
async fn linked_work_tracks_turns_without_overriding_the_user_or_agent() {
    let _turn = beside_others().await;
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    fs::create_dir_all(home.join("run")).unwrap();
    fs::write(home.join("run/agent-fixture-program"), std::env::current_exe().unwrap().to_str().unwrap()).unwrap();
    let owner = "usr_you";
    let mut items = Vec::new();
    let cases = [
        ("todo", "todo"), ("backlog", "backlog"), ("waiting", "waiting"),
        ("disabled", "todo"), ("done", "done"),
        ("review", "in-review"), ("needs_you", "needs-you"), ("canceled", "canceled"),
        ("agent_moved", "todo"), ("opt_out", "todo"), ("shared", "todo"), ("manual_review", "todo"), ("legacy_review", "in-review"), ("trimmed_review", "in-review"), ("handed", "todo"),
        ("success", "todo"),
    ];
    let helper = "ses_queuehelper";
    write(&home, &format!("agents/sessions/{helper}/session.json"), json!({
        "id":helper, "title":"Queue helper", "projectID":"fixture", "agent":"build",
        "location":{"directory":home}, "model":{"providerID":"codex-cli","id":"stand-in"},
        "time":{"created":1,"updated":1},
    }));
    for (i, (name, status)) in cases.iter().enumerate() {
        let session = format!("ses_queue{}", name.replace('_', ""));
        write(&home, &format!("agents/sessions/{session}/session.json"), json!({
            "id":session, "title":format!("Queue {name}"), "projectID":"fixture", "agent":"build",
            "location":{"directory":home}, "model":{"providerID":"codex-cli","id":"stand-in"},
            "time":{"created":1,"updated":1},
        }));
        let stamp = json!({"at":1,"by":{"user":true}});
        // (Each session is on its item, but the one it was only handed: that one stays put, #5568.)
        let mut links = vec![json!({"session":session,"since":1,"onIt":*name != "handed"})];
        if *name == "shared" { links.push(json!({"session":helper,"since":1,"onIt":true})); }
        let mut row = json!({"id":format!("wqi_{i:020}"),"number":i+1,"owner":owner,"title":name,
            "status":status,"order":i,"sessions":links,
            "created":stamp,"updated":stamp,"events":[],"notes":[]});
        if matches!(*name, "legacy_review" | "trimmed_review") {
            let actor = json!({"session":session,"name":format!("Queue {name}")});
            row["notes"] = json!([{"at":2,"by":actor,"text":format!("Session \"Queue {name}\" ended its turn.")}]);
            if *name == "legacy_review" {
                row["events"] = json!([{"at":2,"by":actor,"kind":"moved","from":"in-progress","to":"in-review"}]);
            } else {
                row["reviewedAutomatically"] = json!({"at":2,"session":session});
                row["sessions"][0]["endNoted"] = true.into();
            }
        }
        items.push(row);
    }
    queue::put_items(&home, queue::OWN, owner, &json!(items));
    let (_process, record) = start(&home).await;
    // The listener can answer before the queue has loaded its linked items.
    let first = "wqi_00000000000000000000";
    time::timeout(HUNG, async {
        loop {
            let (code, reply) = request(&record, "GET", &format!("kuvo/work-queue/items/{first}"), None, true).await;
            if code == 200 {
                assert_eq!(reply["item"]["id"], first);
                break;
            }
            assert_eq!(code, 503, "{reply}");
            tokio::task::yield_now().await;
        }
    }).await.expect("the first linked item to load");
    for (i, (name, original)) in cases.into_iter().enumerate() {
        let session = format!("ses_queue{}", name.replace('_', ""));
        let route = format!("kuvo/agents/api/session/{session}");
        let item = format!("kuvo/work-queue/items/wqi_{i:020}");
        let preference = "kuvo/work-queue/preferences";
        if name == "disabled" {
            assert_eq!(request(&record, "PATCH", preference, Some(json!({"useWorkQueue":false})), true).await.0, 200);
        } else if name == "done" {
            assert_eq!(request(&record, "PATCH", preference, Some(json!({"useWorkQueue":true})), true).await.0, 200);
        }
        let read_item = || async {
            let (code, reply) = request(&record, "GET", &item, None, true).await;
            assert_eq!(code, 200, "{reply}");
            reply["item"].clone()
        };
        let before = read_item().await;
        let prompt = if name == "opt_out" { "Do not use the Work Queue." } else if name == "success" { "finish" } else { "wait for interrupt" };
        let (code, reply) = request(&record, "POST", &format!("{route}/prompt"), Some(json!({"id":format!("msg_queue_{name}"),"text":prompt})), true).await;
        assert_eq!(code, 200, "{reply}");
        expect_unpaused(&record, &session).await;
        let moves = matches!(name, "todo" | "backlog" | "waiting" | "agent_moved" | "shared" | "manual_review");
        if !matches!(name, "success" | "opt_out") {
            time::timeout(HUNG, async {
                loop {
                    let (_, response) = request(&record, "GET", &format!("{route}/message?order=asc"), None, true).await;
                    if response["data"].as_array().unwrap().iter().any(|row| row["content"][0]["text"] == "Fixture received wait for interrupt") { break; }
                    tokio::task::yield_now().await;
                }
                if moves {
                    loop {
                        let running = read_item().await;
                        if running["status"] == "in-progress" {
                            for field in ["updated", "events", "notes"] {
                                assert_eq!(running[field], before[field], "{name}: {field}");
                            }
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                } else {
                    assert_eq!(read_item().await["status"], original, "{name}");
                }
            }).await.unwrap_or_else(|_| panic!("The linked item {name} did not reflect its running turn"));
            if name == "agent_moved" {
                let (code, reply) = request(&record, "PATCH", &item, Some(json!({"status":"waiting"})), true).await;
                assert_eq!(code, 200, "{reply}");
            }
            if name == "shared" {
                let route = format!("kuvo/agents/api/session/{helper}/prompt");
                let (code, reply) = request(&record, "POST", &route, Some(json!({"id":"msg_helper","text":"wait for interrupt"})), true).await;
                assert_eq!(code, 200, "{reply}");
                time::timeout(HUNG, async {
                    loop {
                        if read_item().await["sessions"].as_array().unwrap().iter()
                            .any(|link| link["session"] == helper && link["working"] == true)
                        {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                }).await.expect("The second linked session began working");
            }
            let (code, reply) = request(&record, "POST", &format!("{route}/interrupt"), None, true).await;
            assert_eq!(code, 200, "{reply}");
        }
        time::timeout(HUNG, async {
            loop {
                let (_, response) = request(&record, "GET", &format!("{route}/message?order=asc"), None, true).await;
                if response["data"].as_array().unwrap().last().is_some_and(|row| row["type"] == "idle") { break; }
                tokio::task::yield_now().await;
            }
            if matches!(name, "todo" | "backlog" | "waiting" | "success" | "opt_out" | "manual_review") {
                // The session list can catch up after idle. A turn never edits the item.
                loop {
                    let item = read_item().await;
                    for field in ["updated", "events", "notes"] {
                        assert_eq!(item[field], before[field], "{name}: {field}");
                    }
                    if item["status"] == original { break; }
                    assert_eq!(item["status"], "in-progress", "{name}");
                    tokio::task::yield_now().await;
                }
            } else if name == "agent_moved" {
                assert_eq!(read_item().await["status"], "waiting");
            } else if name == "shared" {
                assert_eq!(read_item().await["status"], "in-progress");
            } else {
                let after = read_item().await;
                assert_eq!(after["status"], original);
                assert_eq!(after["updated"], before["updated"]);
                assert_eq!(after["notes"], before["notes"]);
            }
        }).await.unwrap_or_else(|_| panic!("The linked item {name} did not reflect its ended turn"));
        if name == "manual_review" {
            for status in ["todo", "in-review"] {
                assert_eq!(request(&record, "PATCH", &item, Some(json!({"status":status})), true).await.0, 200);
            }
        }
        if matches!(name, "todo" | "agent_moved" | "manual_review" | "done" | "canceled" | "needs_you") {
            for turn in 2..=3 {
                let before = read_item().await;
                let moves = matches!(name, "todo" | "agent_moved");
                time::timeout(HUNG, async {
                    loop {
                        let (code, reply) = request(&record, "POST", &format!("{route}/prompt"), Some(json!({"id":format!("msg_{name}_{turn}"),"text":"wait for interrupt"})), true).await;
                        assert!(matches!(code, 200 | 409), "{reply}");
                        if code == 200 { break; }
                        tokio::task::yield_now().await;
                    }
                    loop {
                        let (_, response) = request(&record, "GET", &format!("{route}/message?order=asc"), None, true).await;
                        let rows = response["data"].as_array().unwrap();
                        if rows.iter().filter(|row| row["content"][0]["text"] == "Fixture received wait for interrupt").count() == turn { break; }
                        tokio::task::yield_now().await;
                    }
                    if moves {
                        loop {
                            if read_item().await["status"] == "in-progress" { break; }
                            tokio::task::yield_now().await;
                        }
                    }
                    if !moves {
                        assert_eq!(read_item().await["status"], before["status"]);
                    }
                    assert_eq!(request(&record, "POST", &format!("{route}/interrupt"), None, true).await.0, 200);
                    loop {
                        let (_, response) = request(&record, "GET", &format!("{route}/message?order=asc"), None, true).await;
                        if response["data"].as_array().unwrap().iter().filter(|row| row["type"] == "idle").count() == turn { break; }
                        tokio::task::yield_now().await;
                    }
                    if moves {
                        // (Back where it was: the user's Waiting for the one they moved.)
                        let rest = if name == "agent_moved" { "waiting" } else { original };
                        loop {
                            if read_item().await["status"] == rest { break; }
                            tokio::task::yield_now().await;
                        }
                    } else {
                        let after = read_item().await;
                        for field in ["status", "updated", "notes", "events"] {
                            assert_eq!(after[field], before[field], "{name}: {field}");
                        }
                    }
                }).await.unwrap_or_else(|_| panic!("Turn {turn} of {name} didn't finish with the expected status"));
            }
        }
    }
    // The last success above drains the earlier idle events. The shared item
    // must remain in progress until its other linked session finishes too.
    let shared = cases.iter().position(|(name, _)| *name == "shared").unwrap();
    let item = format!("kuvo/work-queue/items/wqi_{shared:020}");
    let (_, reply) = request(&record, "GET", &item, None, true).await;
    assert_eq!(reply["item"]["status"], "in-progress");
    let route = format!("kuvo/agents/api/session/{helper}/interrupt");
    assert_eq!(request(&record, "POST", &route, None, true).await.0, 200);
    time::timeout(HUNG, async {
        loop {
            let (_, response) = request(&record, "GET", &format!("kuvo/agents/api/session/{helper}/message?order=asc"), None, true).await;
            if response["data"].as_array().unwrap().last().is_some_and(|row| row["type"] == "idle") { break; }
            tokio::task::yield_now().await;
        }
        loop {
            let (_, reply) = request(&record, "GET", &item, None, true).await;
            if reply["item"]["status"] == "todo" {
                assert_eq!(reply["item"]["notes"], json!([]));
                break;
            }
            tokio::task::yield_now().await;
        }
    }).await.expect("The last linked session to stop put the item back");
    let manual = cases.iter().position(|(name, _)| *name == "manual_review").unwrap();
    let (_, reply) = request(&record, "GET", &format!("kuvo/work-queue/items/wqi_{manual:020}"), None, true).await;
    assert_eq!(reply["item"]["status"], "in-review");
    assert_eq!(reply["item"]["notes"], json!([]));
    assert_eq!(reply["item"]["updated"]["by"], json!({"user":true}));
    let moved = cases.iter().position(|(name, _)| *name == "agent_moved").unwrap();
    let (_, reply) = request(&record, "GET", &format!("kuvo/work-queue/items/wqi_{moved:020}"), None, true).await;
    assert_eq!(reply["item"]["status"], "waiting");
    assert_eq!(reply["item"]["notes"], json!([]));
    for (i, (name, original)) in cases.iter().enumerate() {
        if matches!(*name, "disabled" | "done" | "review" | "needs_you" | "canceled" | "opt_out" | "handed") {
            let path = format!("kuvo/work-queue/items/wqi_{i:020}");
            let (_, reply) = request(&record, "GET", &path, None, true).await;
            assert_eq!(reply["item"]["status"], *original, "{name}");
            assert_eq!(reply["item"]["updated"]["at"].as_f64(), Some(1.0), "{name}");
            assert_eq!(reply["item"]["notes"], json!([]), "{name}");
        }
    }
}

// The turn runs on a different computer than the one keeping the Work Queue.
#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test]
async fn linked_work_on_a_member_changes_the_main_queue() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        let member = scratch.path().join("member");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(&main, &url, 1, Some(2));
        fixture(&member, &url, 2, Some(1));
        fs::write(member.join("run/agent-fixture-program"), std::env::current_exe().unwrap().to_str().unwrap()).unwrap();
        let session = "ses_memberqueue";
        write(&member, &format!("agents/sessions/{session}/session.json"), json!({
            "id":session,"title":"Member work","projectID":"fixture","agent":"build",
            "location":{"directory":member},"model":{"providerID":"codex-cli","id":"stand-in"},
            "time":{"created":1,"updated":1},
        }));
        let id = "wqi_00000000000000000001";
        let stamp = json!({"at":1,"by":{"user":true}});
        queue::put_items(&main, queue::OWN, "usr_you", &json!([{
            "id":id,"title":"Member's linked item","number":1,"status":"todo","order":0,
            "sessions":[{"session":session,"since":1,"onIt":true,"computer":encode(&public(2))}],
            "created":stamp,"updated":stamp,"events":[],"notes":[]
        }]));
        let (_a, a) = start(&main).await;
        let (_b, b) = start(&member).await;
        let item = format!("kuvo/work-queue/items/{id}");
        let route = format!("kuvo/agents/api/session/{session}");
        loop {
            if queue::item(&member, queue::COPY, id).is_some() {
                let (_, computers) = request(&b, "GET", "kuvo/computers", None, true).await;
                if computers["computers"].as_array().is_some_and(|rows| rows.iter().any(|row|
                    row["key"] == encode(&public(1)) && row["features"].as_array().is_some_and(|features| features.contains(&json!("work-queue.steps"))))) {
                    break;
                }
            }
            tokio::task::yield_now().await;
        }
        let (code, reply) = request(&b, "POST", &format!("{route}/prompt"), Some(json!({"id":"msg_memberqueue","text":"wait for interrupt"})), true).await;
        assert_eq!(code, 200, "{reply}");
        expect_unpaused(&b, session).await;
        loop {
            let (_, reply) = request(&a, "GET", &item, None, true).await;
            if reply["item"]["status"] == "in-progress" { break; }
            tokio::task::yield_now().await;
        }
        // Stop as soon as the main took the start, even if the member has not yet copied it.
        assert_eq!(request(&b, "POST", &format!("{route}/interrupt"), None, true).await.0, 200);
        loop {
            let (_, response) = request(&b, "GET", &format!("{route}/message?order=asc"), None, true).await;
            if response["data"].as_array().unwrap().last().is_some_and(|row| row["type"] == "idle") { break; }
            tokio::task::yield_now().await;
        }
        loop {
            let (_, reply) = request(&a, "GET", &item, None, true).await;
            if reply["item"]["status"] == "todo" {
                assert_eq!(reply["item"]["notes"], json!([]));
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(queue::item(&member, queue::OWN, id).is_none());

        // The main's Owner filter finds the item by the coding agent the member's session runs on,
        // idle, at work on another turn, and idle again.
        let (status, mut lists) = request_start(&a, "GET", "kuvo/setup/sessions/list/events", None, true).await;
        assert_eq!(status, 200);
        for (step, running) in [(0, false), (1, true), (2, false)] {
            if step == 1 {
                loop {
                    let (code, reply) = request(&b, "POST", &format!("{route}/prompt"), Some(json!({"id":"msg_memberagain","text":"wait for interrupt"})), true).await;
                    assert!(matches!(code, 200 | 409), "{reply}");
                    if code == 200 { break; }
                    tokio::task::yield_now().await;
                }
            } else if step == 2 {
                assert_eq!(request(&b, "POST", &format!("{route}/interrupt"), None, true).await.0, 200);
            }
            loop {
                let list = next_line(&mut lists).await;
                let row = &list["sessions"][session];
                if row.is_object() && (row["running"] == true) == running { break; }
            }
            let (code, queue) = request(&a, "GET", "kuvo/work-queue?owner=all&owners=codex-cli", None, true).await;
            assert_eq!(code, 200, "{queue}");
            assert_eq!(queue["ownerFilters"], json!([
                {"kind":"you","id":"usr_you","name":"Your own"},
                {"kind":"agent","id":"codex-cli","name":"Codex"},
            ]), "running: {running}");
            let items = queue["items"].as_array().unwrap();
            assert_eq!(items.len(), 1, "running: {running}, {queue}");
            assert_eq!(items[0]["id"], id);
            assert_eq!(items[0]["sessions"][0]["session"], session);
        }
    }).await.expect("linked work on a member reached its main computer");
}

/// How far a member's copy goes.
fn copy_mark(member: &Path) -> Value {
    queue::state(member, queue::state::COPY)
}

fn main_mark(main: &Path) -> Value {
    queue::state(main, queue::state::MAIN)
}

// Deliver a member's old queue while the main's first add waits for its turn to be saved, once,
// without a sender retry.
#[tokio::test]
async fn an_older_queue_arriving_during_the_mains_first_write_is_kept() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(main, &url, 1, Some(2));
        let setup = format!("set_{}", encode(&[1; 16]));
        let mut member = connecting_client(&url, 2, vec![host(1)]).await;
        let (_process, app) = start(main).await;
        while !matches!(member.events.recv().await.unwrap(), Event::Mail { .. }) {}
        get_after_loading(&app, "kuvo/work-queue?owner=all", true, "The Work Queue is still starting.").await;
        while main_mark(main)["ready"] != true {
            tokio::task::yield_now().await;
        }
        let held = queue::hold(main);
        let old = "wqi_bbbbbbbbbbbbbbbbbbbb";
        let stamp = json!({"at":1,"by":{"user":true}});
        let row = |id: &str| json!({"id":id,"owner":"usr_you","title":id,"order":1,
            "status":"todo","created":stamp,"updated":stamp});
        let added = tokio::spawn({
            let app = app.clone();
            async move {
                loop {
                    let answer = request(&app, "POST", "kuvo/work-queue/items", Some(json!({"operation":"first","title":"Added here"})), true).await;
                    if answer.0 != 503 { break answer; }
                }
            }
        });
        let move_id = "wqv_01234567890123456789";
        // The exchange answers copyState in order: its answer proves it heard the page before it.
        let moving = json!({"copyMove":{"setup":setup,"move":move_id,"page":0,"of":1,
            "rows":[{"owner":"usr_you","item":row(old)}],"files":[]}});
        for message in [moving.clone(), json!({"copyState":{"setup":setup,"term":73}})] {
            for frame in kuvo_peers::work_queue_mails(message, system_clock()).unwrap() {
                member.sender.mail(host(1), frame).await.unwrap();
            }
        }
        loop {
            if let Event::Mail { envelope, .. } = member.events.recv().await.unwrap()
                && let Some(queue) = envelope.0.get("workQueue")
            {
                assert!(queue.get("copyMoved").is_none());
                if queue["copyHas"]["term"] == 73 { break; }
            }
        }
        drop(held);
        // (A member sends its queue again until it's taken.)
        for frame in kuvo_peers::work_queue_mails(moving, system_clock()).unwrap() {
            member.sender.mail(host(1), frame).await.unwrap();
        }
        loop {
            if let Event::Mail { envelope, .. } = member.events.recv().await.unwrap()
                && envelope.0.get("workQueue").is_some_and(|q| q["copyMoved"]["move"] == move_id)
            {
                break;
            }
        }
        let (code, added) = added.await.unwrap();
        assert_eq!(code, 200, "{added}");
        for id in [old, added["item"]["id"].as_str().unwrap()] {
            let (code, reply) = request(&app, "GET", &format!("kuvo/work-queue/items/{id}"), None, true).await;
            assert_eq!(code, 200, "{reply}");
            assert_eq!(reply["item"]["id"], id);
        }
    }).await.expect("the main kept both the local write and the member's move");
}

// A resend may already be on the way when the member hears "busy". Only a new
// call (a waiting write trying again) can ask the main to try making the change again.
#[tokio::test]
async fn a_refused_queue_write_stays_refused_when_its_mail_arrives_again() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(main, &url, 1, Some(2));
        let mut member = connecting_client(&url, 2, vec![host(1)]).await;
        let (_process, app) = start(main).await;
        while !matches!(member.events.recv().await.unwrap(), Event::Mail { .. }) {}
        get_after_loading(&app, "kuvo/work-queue?owner=all", true, "The Work Queue is still starting.").await;
        while main_mark(main)["ready"] != true {
            tokio::task::yield_now().await;
        }
        let before = main_mark(main)["seq"].as_u64().unwrap();
        let at = system_clock();
        let id = format!("wqa_{at:015}_abcdefghijkl");
        let act = json!({"act":{"id":id,"area":"work-queue-main","item":"route",
            "body":{"method":"POST","path":"kuvo/work-queue/items","body":{"operation":"retry","title":"One"}}}});
        let send = async |member: &mut Relay, sent| {
            for frame in kuvo_peers::work_queue_mails(act.clone(), sent).unwrap() {
                member.sender.mail(host(1), frame).await.unwrap();
            }
            loop {
                if let Event::Mail { envelope, .. } = member.events.recv().await.unwrap()
                    && let Some(queue) = envelope.0.get("workQueue")
                    && queue["acted"]["id"] == id
                {
                    break queue["acted"]["status"].clone();
                }
            }
        };
        let held = queue::hold(main);
        assert_eq!(send(&mut member, at).await, 503);
        drop(held);
        assert_eq!(send(&mut member, at).await, 503, "a late resend of the refused call");
        assert_eq!(main_mark(main)["seq"], before);
        assert_eq!(send(&mut member, system_clock()).await, 200, "a new call for the waiting write");
        assert_eq!(main_mark(main)["seq"], before + 1);
    }).await.expect("the main answered all three requests");
}

// A real main and member, with a loopback relay. The main started again and is reachable, and can't
// save a change yet.
#[tokio::test]
async fn a_member_keeps_writes_its_reachable_main_cant_save_yet() {
    // The main has to report its held write before the member's call expires.
    let _turn = measures().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        let member = scratch.path().join("member");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(&main, &url, 1, Some(2));
        fixture(&member, &url, 2, Some(1));
        let id = "wqi_00000000000000000001";
        let stamp = json!({"at":1,"by":{"user":true}});
        let row = json!({"id":id,"title":"Before restart","number":1,"status":"todo",
            "order":0,"created":stamp,"updated":stamp,"events":[],"notes":[]});
        queue::put_items(&main, queue::OWN, "usr_you", &json!([row]));
        let other_id = "wqi_00000000000000000002";
        queue::put_items(&main, queue::OWN, "ses_other", &json!([{
            "id":other_id,"title":"Unchanged other queue","number":2,"status":"todo",
            "order":0,"created":stamp,"updated":stamp,"events":[],"notes":[]
        }]));
        let (mut a_process, a) = start(&main).await;
        let (_b_process, b) = start(&member).await;
        let item = format!("kuvo/work-queue/items/{id}");
        let other_item = format!("kuvo/work-queue/items/{other_id}");
        loop {
            let (code, shown) = request(&b, "GET", &item, None, true).await;
            if code == 200 && shown["item"]["title"] == "Before restart" { break; }
            tokio::task::yield_now().await;
        }
        // The first real edit builds mention indexes and normalizes old fixture rows.
        // Capture the baseline only after that edit was counted and copied, so the
        // unrelated-file assertion measures retransmission, not an actual index change.
        let (code, edited) = request(&a, "PATCH", &other_item,
            Some(json!({"title":"Settled other queue"})), true).await;
        assert_eq!(code, 200, "{edited}");
        loop {
            let (code, shown) = request(&b, "GET", &other_item, None, true).await;
            if code == 200 && shown["item"]["title"] == "Settled other queue" { break; }
            tokio::task::yield_now().await;
        }
        let before = main_mark(&main)["seq"].as_u64().unwrap();
        assert_eq!(copy_mark(&member)["seq"], before);
        a_process.kill().await.unwrap();
        let restarted_at = system_clock();
        let (_a_process, a) = start(&main).await;
        let main_key = encode(&public(1));
        loop {
            let (_, state) = request(&b, "GET", "kuvo/computers", None, true).await;
            let heard = announced(&member)[&main_key]["heard"].as_i64().unwrap_or_default();
            if heard >= restarted_at && state["computers"].as_array().is_some_and(|rows|
                rows.iter().any(|row| row["key"] == main_key && row["reach"] == "connected")) { break; }
            tokio::task::yield_now().await;
        }
        get_after_loading(&a, &item, true, "The Work Queue is still starting.").await;
        assert_eq!(main_mark(&main)["seq"], before, "a restart counts nothing by itself");
        let held = queue::hold(&main);
        // The main answers a request it cannot yet take, not an away computer.
        // A relation edit cannot be staged as an offline draft.
        let (code, refused) = request(&b, "PATCH", &item,
            Some(json!({"itemRelation":{"item":other_id,"kind":"blocks"}})), true).await;
        assert_eq!(code, 503, "{refused}");
        assert_eq!(refused["message"], "Computer 1 isn't ready to take Work Queue writes yet. Try again in a moment.");
        // A write on the member can wait on its existing read copy.
        let (code, waiting) = request(&b, "PATCH", &item,
            Some(json!({"status":"in-progress"})), true).await;
        assert_eq!(code, 200, "{waiting}");
        assert_eq!(waiting["item"]["waitingFor"], "Computer 1");
        drop(held);
        loop {
            let (code, shown) = request(&a, "GET", &item, None, true).await;
            if code == 200 && shown["item"]["status"] == "in-progress" { break; }
            tokio::task::yield_now().await;
        }
        loop {
            let (code, shown) = request(&b, "GET", &item, None, true).await;
            if code == 200 && shown["item"]["status"] == "in-progress"
                && shown["item"]["waitingFor"].is_null() { break; }
            tokio::task::yield_now().await;
        }
        assert_eq!(main_mark(&main)["seq"], before + 1, "only the accepted status change counts");
        // The copy can already show the accepted edit without waitingFor
        // while the main's reply is still on its way. Wait for removal too.
        while kuvo_store::work_queue::read(&member, |tables| tables.changes(kuvo_store::work_queue::change::TO_MAIN)).unwrap().is_some_and(|kept| !kept.is_empty()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (_, completed) = request(&a, "GET", &item, None, true).await;
        assert!(!completed["item"]["events"].as_array().unwrap().iter().any(|event| event["kind"] == "related"),
            "the main refused this relation");
        assert_eq!(completed["item"]["events"].as_array().unwrap().iter()
            .filter(|event| event["kind"] == "moved" && event["to"] == "in-progress").count(), 1);
    }).await.expect("the held write reached the restarted main and its member");
}

// A main that takes the Work Queue over again in the same term (its own count gone, as a step down
// removes it) counts on from the furthest anyone holds, not from 0: its
// member, further on than 0, takes its next changes. (Before, the member took nothing until the
// main had counted past where it was, and said it held each change meanwhile.)
#[tokio::test]
async fn a_main_taking_the_queue_over_again_in_its_term_counts_on_and_its_member_follows() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        let member = scratch.path().join("member");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(&main, &url, 1, Some(2));
        fixture(&member, &url, 2, Some(1));
        let id = "wqi_00000000000000000001";
        let stamp = json!({"at":1,"by":{"user":true}});
        queue::put_items(&main, queue::OWN, "usr_you", &json!([{
            "id":id,"title":"First","number":1,"status":"todo",
            "order":0,"created":stamp,"updated":stamp,"events":[],"notes":[]}]));
        let (mut a_process, a) = start(&main).await;
        let (_b_process, b) = start(&member).await;
        let item = format!("kuvo/work-queue/items/{id}");
        let shown_on = |at: Value, title: &'static str| {
            let item = item.clone();
            async move {
                loop {
                    let (code, shown) = request(&at, "GET", &item, None, true).await;
                    if code == 200 && shown["item"]["title"] == title { break; }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        };
        shown_on(b.clone(), "First").await;
        // A few changes, so the member is further on in the count than a count started again.
        for title in ["Second", "Third", "Fourth"] {
            let (code, edited) = request(&a, "PATCH", &item, Some(json!({"title":title})), true).await;
            assert_eq!(code, 200, "{edited}");
            shown_on(b.clone(), title).await;
        }
        let counted = main_mark(&main);
        let held = copy_mark(&member);
        assert_eq!((&held["term"], &held["seq"]), (&counted["term"], &counted["seq"]));
        let before = counted["seq"].as_u64().unwrap();
        assert!(before >= 3, "{counted}");
        a_process.kill().await.unwrap();
        kuvo_store::work_queue::Database::of(&main).write(|tables| tables.remove_state(queue::state::MAIN)).unwrap();
        let (_a_process, a) = start(&main).await;
        while main_mark(&main)["ready"] != true {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let taken = main_mark(&main);
        assert_eq!(taken["term"], counted["term"]);
        assert!(taken["seq"].as_u64().unwrap() >= before, "it counted from {taken} with its member at {held}");
        // The member goes on: the main's next change reaches it.
        loop {
            let (code, edited) = request(&a, "PATCH", &item, Some(json!({"title":"After taking it over again"})), true).await;
            if code == 200 { break; }
            assert_eq!(code, 503, "{edited}");
        }
        shown_on(b.clone(), "After taking it over again").await;
        let (code, edited) = request(&b, "PATCH", &item, Some(json!({"title":"Written on the member"})), true).await;
        assert_eq!(code, 200, "{edited}");
        shown_on(a.clone(), "Written on the member").await;
        shown_on(b.clone(), "Written on the member").await;
    }).await.expect("the member followed a main that took the queue over again in its term");
}

/// A main starts again in its term with its member's copy holding other rows, at the position the
/// main counts or one further: it missed a change and an item, though its count says otherwise. The
/// member's check says so, whatever its position, and it gets the main's queue. Where the member's row
/// was changed after the main's instead (`later`), by a version that dates no single field, that
/// change was made last: it goes to the main, and both have it.
async fn a_member_with_other_rows_takes_the_restarted_mains(ahead: u64, later: bool) {
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        let member = scratch.path().join("member");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let _relay = run_leased(listener, Destinations::default());
        fixture(&main, &url, 1, Some(2));
        fixture(&member, &url, 2, Some(1));
        let (id, missed) = ("wqi_00000000000000000001", "wqi_00000000000000000002");
        let stamp = json!({"at":1,"by":{"user":true}});
        let new = |id: &str, number: u64, title: &str| json!({
            "id":id,"title":title,"number":number,"status":"todo",
            "order":0,"created":stamp,"updated":stamp,"events":[],"notes":[]});
        queue::put_items(&main, queue::OWN, "usr_you", &json!([new(id, 1, "First"), new(missed, 2, "Missed")]));
        let (mut a_process, a) = start(&main).await;
        let (mut b_process, b) = start(&member).await;
        let shown_on = |at: Value, id: &'static str, title: &'static str| async move {
            loop {
                let (code, shown) = request(&at, "GET", &format!("kuvo/work-queue/items/{id}"), None, true).await;
                if code == 200 && shown["item"]["title"] == title { break; }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let item = format!("kuvo/work-queue/items/{id}");
        shown_on(b.clone(), id, "First").await;
        let first = queue::item(&member, queue::COPY, id).unwrap();
        let (code, edited) = request(&a, "PATCH", &item, Some(json!({"title":"On the main"})), true).await;
        assert_eq!(code, 200, "{edited}");
        shown_on(b.clone(), id, "On the main").await;
        let before = main_mark(&main)["seq"].as_u64().unwrap();
        assert_eq!(copy_mark(&member)["seq"], before);
        a_process.kill().await.unwrap();
        b_process.kill().await.unwrap();
        assert_eq!(main_mark(&main)["seq"], before);
        let mut other = first;
        if later {
            other = queue::item(&member, queue::COPY, id).unwrap();
            other["title"] = "Changed later".into();
        }
        queue::put_items(&member, queue::COPY, "usr_you", &json!([other]));
        queue::remove_item(&member, queue::COPY, missed);
        let mut mark = copy_mark(&member);
        assert_eq!(mark["seq"].as_u64(), Some(before));
        mark["seq"] = (before + ahead).into();
        // (What it says it holds goes by its rows.)
        mark.as_object_mut().unwrap().remove("check");
        queue::put_state(&member, queue::state::COPY, &mark);
        let (_b_process, b) = start(&member).await;
        shown_on(b.clone(), id, if later { "Changed later" } else { "First" }).await;
        assert_eq!(request(&b, "GET", &format!("kuvo/work-queue/items/{missed}"), None, true).await.0, 404);
        let (_a_process, a) = start(&main).await;
        // (Though it may have asked just before the main counted on, not only when the main says a
        // minute later where it is.)
        time::timeout(Duration::from_secs(40), async {
            shown_on(b.clone(), missed, "Missed").await;
            for at in [&a, &b] { shown_on(at.clone(), id, if later { "Changed later" } else { "On the main" }).await; }
            while main_mark(&main)["check"] != copy_mark(&member)["check"] { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await.expect("both have one queue soon");
        assert_eq!(copy_mark(&member)["seq"], main_mark(&main)["seq"]);
        // (The main counts nothing for a member that only missed something.)
        assert_eq!(main_mark(&main)["seq"], before + u64::from(later));
        // And the changes after go on as ever.
        let (code, edited) = request(&a, "PATCH", &item, Some(json!({"title":"Afterwards"})), true).await;
        assert_eq!(code, 200, "{edited}");
        shown_on(b.clone(), id, "Afterwards").await;
    }).await.expect("the member with other rows and the restarted main have one queue");
}

#[tokio::test]
async fn a_member_with_other_rows_at_the_mains_position_takes_its_queue() {
    let _turn = beside_others().await;
    a_member_with_other_rows_takes_the_restarted_mains(0, false).await;
}

#[tokio::test]
async fn a_member_with_other_rows_past_the_mains_position_takes_its_queue() {
    let _turn = beside_others().await;
    a_member_with_other_rows_takes_the_restarted_mains(1, false).await;
}

#[tokio::test]
async fn a_members_later_change_at_the_mains_position_reaches_the_main() {
    let _turn = beside_others().await;
    a_member_with_other_rows_takes_the_restarted_mains(0, true).await;
}

#[tokio::test]
async fn a_members_later_change_past_the_mains_position_reaches_the_main() {
    let _turn = beside_others().await;
    a_member_with_other_rows_takes_the_restarted_mains(1, true).await;
}

// A's routes must act on B's own projects, not on matching paths in A's list.
// The relay is a loopback stand-in; both residents are real.
#[tokio::test]
async fn remove_project_on_another_computer() {
    let _turn = beside_others().await;
    time::timeout(HUNG, async {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let trash = root.path().join("trash");
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        let destinations = Destinations::default();
        let _relay = run_relay_with(listener, destinations.clone());
        fixture(&a, &url, 1, Some(2));
        fixture(&b, &url, 2, Some(1));
        let keep = root.path().join("keep");
        let delete = root.path().join("delete");
        let missing = root.path().join("missing");
        let later = root.path().join("later");
        let file = root.path().join("file");
        fs::write(&file, "not a directory").unwrap();
        for folder in [&keep, &delete, &later] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("source.txt"), "source").unwrap();
        }
        for home in [&a, &b] {
            write(home, "box/projects.json", json!({"version":1,"projects":[
                {"directory":keep,"name":"Keep"},{"directory":delete,"name":"Delete"},
                {"directory":missing},{"directory":file},{"directory":later,"name":"Later"}
            ]}));
            for (id, folder) in [("ses_keep", &keep), ("ses_delete", &delete), ("ses_later", &later)] {
                let id = if home == &a { format!("{id}_a") } else { id.to_owned() };
                seed_read_session(home, &id, None, folder.to_str().unwrap(), None);
            }
        }
        let (_a, app) = start(&a).await;
        let (mut b_process, _) = start_with_trash(&b, Some(&trash)).await;
        let (_, info) = request(&app, "GET", "kuvo/info", None, true).await;
        assert!(info["features"].as_array().unwrap().contains(&json!("projects.remove.remote")));
        let key = encode(&public(2));
        let path = |route: &str, folder: &Path| {
            let query = format!("directory={}&computer={}", percent_encoding::utf8_percent_encode(folder.to_str().unwrap(), percent_encoding::NON_ALPHANUMERIC), percent_encoding::utf8_percent_encode(&key, percent_encoding::NON_ALPHANUMERIC));
            format!("{route}?{query}")
        };
        // Wait as the app sees it: Computer 2's row, connected and offering removal from here
        // (its announcement reaches this computer's file a moment before its view, and a
        // computer just started offers it only once it can read its conversations).
        let offers_removal = || async {
            let (_, state) = request(&app, "GET", "kuvo/computers", None, true).await;
            state["computers"].as_array().is_some_and(|rows| rows.iter().any(|row| row["key"] == key
                && row["reach"] == "connected"
                && row["features"].as_array().is_some_and(|features| features.contains(&json!("projects.remove.remote")))))
        };
        while !offers_removal().await {
            tokio::task::yield_now().await;
        }
        let (status, words) = request(&app, "GET", &path("kuvo/projects/remove", &keep), None, true).await;
        assert_eq!(status, 200, "{words}");
        assert_eq!(words["confirm"]["title"], "Remove Keep on Computer 2?");
        assert_eq!(words["computer"], "Computer 2");
        assert_eq!(words["deleteFolder"]["can"], true);
        assert_eq!(words["deleteFolder"]["directory"], json!(keep));
        assert!(words["deleteFolder"]["body"].as_str().unwrap().contains("on Computer 2"));
        let (status, delete_words) = request(&app, "GET", &path("kuvo/projects/remove", &delete), None, true).await;
        assert_eq!(status, 200, "{delete_words}");
        assert_eq!(delete_words["deleteFolder"]["can"], true);
        assert_eq!(delete_words["deleteFolder"]["directory"], json!(delete));
        for folder in [&missing, &file] {
            let (status, words) = request(&app, "GET", &path("kuvo/projects/remove", folder), None, true).await;
            assert_eq!(status, 200, "{words}");
            assert!(words.get("deleteFolder").is_none(), "{words}");
            assert!(words["confirm"]["body"].as_str().unwrap().contains("isn’t available as a directory"));
        }
        let (status, refused) = request(&app, "DELETE", &path("kuvo/projects", &delete), Some(json!({"deleteFolder":delete})), false).await;
        assert_eq!(status, 403, "{refused}");
        let (status, refused) = request(&app, "DELETE", &path("kuvo/projects", &delete), Some(json!({"deleteFolder":keep})), true).await;
        assert_eq!(status, 400, "{refused}");
        assert!(delete.exists() && keep.exists());
        let (status, removed) = request(&app, "DELETE", &path("kuvo/projects", &keep), None, true).await;
        assert_eq!(status, 200, "{removed}");
        assert_eq!(removed["computer"], "Computer 2");
        assert_eq!(removed["sessions"], json!(["ses_keep"]));
        assert!(keep.join("source.txt").exists());
        let (status, removed) = request(&app, "DELETE", &path("kuvo/projects", &delete), Some(json!({"deleteFolder":delete_words["deleteFolder"]["directory"]})), true).await;
        assert_eq!(status, 200, "{removed}");
        assert_eq!(removed["sessions"], json!(["ses_delete"]));
        assert!(!delete.exists());
        let entry = fs::read_dir(&trash).unwrap().next().unwrap().unwrap();
        assert_eq!(fs::read_to_string(entry.path().join("delete/source.txt")).unwrap(), "source");
        for (index,id) in ["ses_keep","ses_delete"].into_iter().enumerate() {
            assert_eq!(read(&b,"box/projects.json")["projects"][index]["removed"], true);
            assert_ne!(read(&a,"box/projects.json")["projects"][index]["removed"], true);
            let file = format!("agents/sessions/{id}/session.json");
            assert_eq!(read(&b,&file)["metadata"]["kuvo.archived"], true);
            assert_ne!(read(&a,&format!("agents/sessions/{id}_a/session.json"))["metadata"]["kuvo.archived"], true);
        }
        let endpoint = destinations.lock().await[&host(2).address].clone();
        b_process.kill().await.unwrap();
        endpoint.closed().await;
        // The real relay tells computers that sent to B that its connection
        // is gone. This stand-in only reports failed sends; deliver that notice
        // and wait for A to know B is away before asking it for an offline
        // removal. A lost receipt during removal is a different state.
        let (status, mut computers) = request_start(&app, "GET", "kuvo/computers/events", None, true).await;
        assert_eq!(status, 200);
        destinations.lock().await[&host(1).address]
            .send([&[7_u8][..], &host(2).address, &[1]].concat()).unwrap();
        loop {
            let state = next_line(&mut computers).await;
            if state["computers"].as_array().is_some_and(|rows| rows.iter().any(|row|
                row["key"] == key && row["reach"] == "away")) { break; }
        }
        for (method, route) in [("GET", "kuvo/projects/remove"), ("DELETE", "kuvo/projects")] {
            let body = (method == "DELETE").then(|| json!({"deleteFolder":later}));
            let (status, words) = request(&app, method, &path(route, &later), body, true).await;
            assert_eq!(status, 503, "{words}");
            assert_eq!(words["message"], "Computer 2 isn't answering; try again when it's back.");
        }
        // Returning in the same home must not pick up an offline removal.
        let restarted_at = system_clock();
        let (mut returning, owner) = start_with_trash(&b, Some(&trash)).await;
        loop {
            let heard = announced(&a)[&key]["heard"].as_i64().unwrap_or_default();
            if heard >= restarted_at && offers_removal().await { break; }
            tokio::task::yield_now().await;
        }
        let (status, words) = request(&app, "GET", &path("kuvo/projects/remove", &later), None, true).await;
        assert_eq!(status, 200, "{words}");
        assert_eq!(words["deleteFolder"]["can"], true);
        let (status, listed) = request(&owner, "GET", "kuvo/projects", None, true).await;
        assert_eq!(status, 200, "{listed}");
        assert_ne!(read(&b,"box/projects.json")["projects"][4]["removed"], true);
        assert_ne!(read(&b,"agents/sessions/ses_later/session.json")["metadata"]["kuvo.archived"], true);
        assert!(later.join("source.txt").exists());
        returning.kill().await.unwrap();
        // The same member returns with an older feature announcement, as an old release would.
        let peer = connecting_client(&url, 2, vec![host(1)]).await;
        let at = system_clock() + 1000;
        let mail = Envelope(json!({"at":at,"agents":{"at":at,"list":[],"features":["projects.remove"],"computer":{"version":"old"}}}).as_object().unwrap().clone());
        loop {
            // (Killed before, B numbers its mail ahead. This stand-in doesn't have that number, so its
            // first mail is refused and it's told where to go on.)
            peer.sender.mail(host(1), mail.clone()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let (_, state) = request(&app, "GET", "kuvo/computers", None, true).await;
            if state["computers"][1]["version"] == "old" { break; }
        }
        for (method, route) in [("GET", "kuvo/projects/remove"), ("DELETE", "kuvo/projects")] {
            let body = (method == "DELETE").then(|| json!({"deleteFolder":later}));
            let (status, words) = request(&app, method, &path(route, &later), body, true).await;
            assert_eq!(status, 501, "{words}");
            assert_eq!(words["message"], "Computer 2 needs a newer version of Kuvo to remove projects from here. Try again after Kuvo updates automatically.");
        }
        assert_ne!(read(&a,"box/projects.json")["projects"][4]["removed"], true);
        assert_ne!(read(&b,"box/projects.json")["projects"][4]["removed"], true);
        assert_ne!(read(&b,"agents/sessions/ses_later/session.json")["metadata"]["kuvo.archived"], true);
        assert!(later.join("source.txt").exists());
    }).await.expect("remote removal finishes without waiting for an offline computer");
}

/// A queue of `count` items like a person's main computer keeps: each with a description, notes,
/// a history, a link and a conversation, and the first `attachments` with a file of `bytes` each.
fn generated_queue(home: &Path, count: usize, attachments: usize, bytes: usize) -> Vec<String> {
    let (ids, items) = generated_items(home, count, attachments, bytes);
    queue::put_items(home, queue::OWN, "usr_you", &Value::Array(items));
    ids
}

fn generated_items(home: &Path, count: usize, attachments: usize, bytes: usize) -> (Vec<String>, Vec<Value>) {
    let word = "measured ";
    let mut items = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        let id = format!("wqi_{i:020}");
        let at = 1_700_000_000_000u64 + i as u64 * 60_000;
        let user = json!({"user":true});
        let agent = json!({"session":"ses_generated","name":"Generated work"});
        let notes: Vec<_> = (0..3).map(|n| json!({"at":at + n,"by":if n % 2 == 0 { &user } else { &agent },
            "text":word.repeat(35)})).collect();
        let events: Vec<_> = (0..10).map(|n| json!({"at":at + n,"by":&agent,"kind":"moved",
            "from":"todo","to":"in-progress"})).collect();
        let status = ["todo", "in-progress", "done", "backlog"][i % 4];
        let mut row = json!({
            "id":id, "number":i + 1, "owner":"usr_you", "title":format!("Generated item {i}"),
            "body":word.repeat(170), "status":status, "order":i,
            "labels":[], "notes":notes, "events":events,
            "links":[{"url":format!("https://example.com/work/{i}")}],
            "sessions":[{"session":"ses_generated","since":at}],
            "created":{"at":at,"by":&user}, "updated":{"at":at,"by":&user},
        });
        if i < attachments {
            let name = format!("shot-{i}.png");
            let file = home.join(format!("run/work-queue/files/{id}/{name}"));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, vec![(i % 251) as u8; bytes]).unwrap();
            row["files"] = json!([{"name":name,"size":bytes,"type":"image/png"}]);
        }
        items.push(row);
        ids.push(id);
    }
    (ids, items)
}

/// As `start`, its log (standard error) kept in `log`, with each hold of the Work Queue's lock
/// logged in it.
async fn start_logged(home: &Path, log: &Path) -> (Child, Value) {
    let marker = home.join(kuvo_store::layout::FILE);
    if !marker.exists() {
        kuvo_store::layout::publish(&kuvo_store::home::Home::new(home.to_path_buf()).unwrap()).unwrap();
    }
    let mut command = support::box_command(home);
    command.env("KUVO_TEST_QUEUE_HOLDS", "1");
    let mut child = Command::from(command)
        .arg("serve")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(fs::File::create(log).unwrap()))
        .spawn()
        .unwrap();
    let mut line = String::new();
    let stdout = child.stdout.take().unwrap();
    assert_ne!(BufReader::new(stdout).read_line(&mut line).await.unwrap(), 0, "resident exited during startup");
    (child, read(home, "run/serve.json"))
}

/// The holds of the Work Queue's lock a box logged after `from` bytes of its log: how long each
/// was (s), and what held it (its place in the code).
fn held_by(log: &Path, from: usize) -> Vec<(f64, String)> {
    let text = fs::read_to_string(log).unwrap();
    text[from.min(text.len())..].lines().filter_map(|line| {
        let (seconds, by) = line.split_once("Work Queue: held for ")?.1.split_once(" s by ")?;
        Some((seconds.parse().ok()?, by.rsplit('/').next()?.to_owned()))
    }).collect()
}

/// A main computer and a member with a generated queue of `count` items, each ready: the
/// member holds a copy of all of them.
async fn generated_pair(scratch: &Path, count: usize, attachments: usize, bytes: usize) -> Pair {
    let ids = generated_queue(&scratch.join("main"), count, attachments, bytes);
    generated_pair_from(scratch, ids).await
}

type Pair = (Vec<String>, JoinSet<io::Result<()>>, [(Child, Value); 2], [std::path::PathBuf; 2]);

/// As `generated_pair`, with the queue (`ids`) already in the main's home.
async fn generated_pair_from(scratch: &Path, ids: Vec<String>) -> Pair {
    let main = scratch.join("main");
    let member = scratch.join("member");
    let listener = relay_socket().await;
    let url = relay_url(&listener);
    let relay = run_leased(listener, Destinations::default());
    fixture(&main, &url, 1, Some(2));
    fixture(&member, &url, 2, Some(1));
    let logs = [scratch.join("main.log"), scratch.join("member.log")];
    let a = start_logged(&main, &logs[0]).await;
    let b = start_logged(&member, &logs[1]).await;
    let last = format!("kuvo/work-queue/items/{}", ids.last().unwrap());
    let first = format!("kuvo/work-queue/items/{}", ids[0]);
    loop {
        let (code, _) = request(&a.1, "PATCH", &first, Some(json!({"title":"Ready"})), true).await;
        if code == 200 { break; }
        tokio::task::yield_now().await;
    }
    loop {
        let (code, shown) = request(&b.1, "GET", &first, None, true).await;
        let (whole, _) = request(&b.1, "GET", &last, None, true).await;
        if code == 200 && shown["item"]["title"] == "Ready" && whole == 200 { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (ids, relay, [a, b], logs)
}

// What one change costs on a main computer as its queue grows: run by hand, it prints the time
// each change takes to be answered and the holds of the queue's lock it made, at 150, 1,500 and
// 6,000 items.
#[tokio::test]
#[ignore = "a measurement: run by hand"]
async fn measure_a_change_as_the_queue_grows() {
    let _turn = measures().await;
    let mut table = Vec::new();
    let sizes = std::env::var("KUVO_TEST_MEASURE_SIZES").map_or_else(|_| vec![150, 1_500, 6_000],
        |sizes| sizes.split(',').map(|size| size.parse().unwrap()).collect());
    for count in sizes {
        let scratch = tempfile::tempdir().unwrap();
        let (ids, _relay, [(_a_process, a), (_b_process, b)], logs) = generated_pair(scratch.path(), count, 0, 0).await;
        let mut rows = Vec::new();
        for (source, record) in [("app on the main", &a), ("the other computer", &b)] {
            // (What the start and the copy did settles first.)
            tokio::time::sleep(Duration::from_secs(2)).await;
            let from = fs::metadata(&logs[0]).unwrap().len() as usize;
            let mut answered = Vec::new();
            for n in 0..10 {
                let item = format!("kuvo/work-queue/items/{}", ids[(n * 37 + 11) % count]);
                let started = std::time::Instant::now();
                let (code, reply) = request(record, "PATCH", &item, Some(json!({"title":format!("Changed by {source} {n}")})), true).await;
                answered.push(started.elapsed().as_secs_f64());
                assert_eq!(code, 200, "{reply}");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            let held = held_by(&logs[0], from);
            let total: f64 = held.iter().map(|(seconds, _)| seconds).sum();
            let longest = held.iter().map(|(seconds, _)| *seconds).fold(0.0, f64::max);
            let mean = answered.iter().sum::<f64>() / answered.len() as f64;
            let slowest = answered.iter().copied().fold(0.0, f64::max);
            let mut sites = std::collections::BTreeMap::<String, f64>::new();
            for (seconds, by) in held_by(&logs[0], from) {
                *sites.entry(by).or_default() += seconds * 1e3 / 10.0;
            }
            eprintln!("{count} items, {source}: held per change by {sites:.1?}");
            rows.push(format!(
                "{count:>5} items, {source:<18}: answered in {:>6.1} ms (slowest {:>6.1}); main held its queue {:>6.1} ms per change (longest {:>6.1}), {} holds",
                mean * 1e3, slowest * 1e3, total * 1e3 / 10.0, longest * 1e3, held.len(),
            ));
        }
        table.extend(rows);
        if let Ok(kept) = std::env::var("KUVO_TEST_MEASURE_LOG") {
            fs::copy(&logs[0], format!("{kept}.{count}")).unwrap();
        }
    }
    eprintln!("\n{}\n", table.join("\n"));
}

// A person's main computer with a queue of 1,500 items (notes, history, 340 attachments), and ten
// changes at once: four notes in a row from the other computer, three from the app and three from
// agents' turns starting on their items. Each is made, the other computer's in the order it sent
// them; none is told the main is busy or to wait for it; nothing holds the queue for a second.
// Real boxes and relay; only the coding agent is the fixture's.
#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test]
async fn ten_changes_at_once_to_a_large_queue_each_take_their_turn() {
    let _turn = measures().await;
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        fs::create_dir_all(main.join("run")).unwrap();
        fs::write(main.join("run/agent-fixture-program"), std::env::current_exe().unwrap().to_str().unwrap()).unwrap();
        // (The agents' conversations, each on an item of its own, before the queue is read.)
        let agents: Vec<String> = (0..3).map(|n| format!("ses_turn{n}")).collect();
        for session in &agents {
            write(&main, &format!("agents/sessions/{session}/session.json"), json!({
                "id":session, "title":format!("Turn {session}"), "projectID":"fixture", "agent":"build",
                "location":{"directory":main}, "model":{"providerID":"codex-cli","id":"stand-in"},
                "time":{"created":1,"updated":1},
            }));
        }
        let ids = generated_queue(&main, 1_500, 340, 140_000_000 / 340);
        for (n, session) in agents.iter().enumerate() {
            let mut row = queue::item(&main, queue::OWN, &ids[100 + n]).unwrap();
            row["status"] = "todo".into();
            row["sessions"] = json!([{"session":session,"since":1,"onIt":true}]);
            queue::put_items(&main, queue::OWN, "usr_you", &json!([row]));
        }
        let (ids, _relay, [(_a_process, a), (_b_process, b)], logs) = generated_pair_from(scratch.path(), ids).await;
        let item = |n: usize| format!("kuvo/work-queue/items/{}", ids[n]);
        let from = fs::metadata(&logs[0]).unwrap().len() as usize;

        let timed = |record: Value, method: &'static str, path: String, body: Value| async move {
            let started = std::time::Instant::now();
            let (code, reply) = request(&record, method, &path, Some(body), true).await;
            (code, reply, started.elapsed())
        };
        // The other computer's four notes, one after the other on one item.
        let member = {
            let (b, path) = (b.clone(), item(10));
            async move {
                let mut answers = Vec::new();
                for n in 1..=4 {
                    answers.push(timed(b.clone(), "PATCH", path.clone(), json!({"comment":{"text":format!("From the other computer, {n}")}})).await);
                }
                answers
            }
        };
        let app = futures_util::future::join_all((0..3).map(|n| timed(a.clone(), "PATCH", item(20 + n), json!({"title":format!("Changed in the app {n}")}))));
        let turns = futures_util::future::join_all(agents.iter().map(|session| {
            let a = a.clone();
            let route = format!("kuvo/agents/api/session/{session}/prompt");
            let body = json!({"id":format!("msg_{session}"),"text":"wait for interrupt"});
            async move { timed(a, "POST", route, body).await }
        }));
        let (member, app, turns) = tokio::join!(member, app, turns);
        // No one holds the queue for long, so no change waits long for any other: ten in a line
        // are each answered in a few seconds even in a test build on a busy Mac. The limits leave
        // a debug build under load room (seen: answers up to 6.4 s, a hold of 1.24 s) and stay
        // well under the old way, where each change read all 1,500 items three or four times and
        // ten in a line took 12 s and more to answer. (Holds of a second or more are logged only
        // since then: on the old code the answer time is what fails.)
        let held = held_by(&logs[0], from);
        assert!(held.iter().all(|(seconds, ..)| *seconds < 2.5), "a long hold: {held:?}");
        for (code, reply, took) in member.iter().chain(&app) {
            assert_eq!(*code, 200, "{reply}");
            assert!(reply["item"]["waitingFor"].is_null(), "told to wait for the main: {reply}");
            assert!(*took < Duration::from_secs(8), "answered in {took:?}: {reply}");
        }
        // (A turn's answer is its start; its change to the item is made as it starts.)
        for (session, (code, reply, _)) in agents.iter().zip(&turns) {
            assert_eq!(*code, 200, "{reply}");
            expect_unpaused(&a, session).await;
        }
        // Made, and the other computer's in the order it sent them.
        let (_, shown) = request(&a, "GET", &item(10), None, true).await;
        let notes: Vec<_> = shown["item"]["notes"].as_array().unwrap().iter()
            .filter_map(|note| note["text"].as_str().filter(|text| text.starts_with("From the other computer")))
            .collect();
        assert_eq!(notes, (1..=4).map(|n| format!("From the other computer, {n}")).collect::<Vec<_>>());
        for n in 0..3 {
            let (_, shown) = request(&a, "GET", &item(20 + n), None, true).await;
            assert_eq!(shown["item"]["title"], format!("Changed in the app {n}"));
        }
        for n in 0..3 {
            loop {
                let (_, shown) = request(&a, "GET", &item(100 + n), None, true).await;
                if shown["item"]["status"] == "in-progress" { break; }
                tokio::task::yield_now().await;
            }
        }
        let log = fs::read_to_string(&logs[0]).unwrap();
        let busy: Vec<_> = log[from..].lines().filter(|line| line.contains("Work Queue") && line.contains("busy")).collect();
        assert!(busy.is_empty(), "the main said it was busy: {busy:?}");
        for session in &agents {
            let _ = request(&a, "POST", &format!("kuvo/agents/api/session/{session}/interrupt"), None, true).await;
        }
    }).await.expect("ten changes at once were each made in their turn");
}

#[cfg(unix)]
#[tokio::test]
async fn storage_lists_every_worktree_before_it_knows_their_sizes() {
    let _turn = beside_others().await;
    let home = tempfile::tempdir().unwrap();
    fixture(home.path(), "", 1, None);
    kuvo_store::settings::save(home.path(), &Default::default()).unwrap();
    let trees = (0..270).map(|n| {
        let root = home.path().join(format!("trees/tree-{n}"));
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target/build"), vec![0; 10_000 + n]).unwrap();
        json!({"project":home.path(),"root":root,"branch":format!("kuvo/tree-{n}")})
    }).collect::<Vec<_>>();
    write(home.path(), "box/worktrees.json", json!({"formatVersion":1,"worktrees":trees}));
    let (_resident, record) = start(home.path()).await;
    let at = time::Instant::now();
    let (status, mut stream) = request_start(&record, "GET", "kuvo/settings/tabs/storage/events", None, true).await;
    assert_eq!(status, 200);
    let row = |tab: &Value, id: &str| {
        tab["sections"][0]["groups"].as_array().unwrap().iter()
            .flat_map(|group| group["rows"].as_array().unwrap())
            .find(|row| row["id"] == id).cloned().unwrap_or_default()
    };
    let items = |tab: &Value| row(tab, "worktrees-in-use")["pick"]["items"].as_array().unwrap().clone();
    let first = next_line(&mut stream).await;
    eprintln!("First Storage event with 270 worktrees in {:?}", at.elapsed());
    assert_ne!(first["sections"][0]["timedOut"], true);
    assert_eq!(items(&first).len(), trees.len());
    assert_eq!(row(&first, "worktrees-done")["state"], "going");
    // Nothing is known to have been worked on in them, so none can go from here.
    assert!(items(&first).iter().all(|item| item["can"]["why"].is_string()));
    let measured = time::timeout(HUNG, async {
        loop {
            let tab = next_line(&mut stream).await;
            if row(&tab, "worktrees-done")["state"] == "going" { continue; }
            let items = items(&tab);
            if items.iter().all(|item| item["value"].as_u64().is_some_and(|bytes| bytes >= 10_000)) { break items; }
        }
    }).await.unwrap();
    assert_eq!(measured.len(), trees.len());
    assert!(measured.iter().all(|item| item["can"]["why"].is_string()));
}

#[tokio::test]
async fn storage_accepts_a_checked_pick_while_checking_a_new_worktree() {
    let _turn = beside_others().await;
    let home = tempfile::tempdir().unwrap();
    fixture(home.path(), "", 1, None);
    let tree = |name: &str| {
        let root = home.path().join("trees").join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("work"), b"keep").unwrap();
        json!({"project":home.path(),"root":root,"branch":format!("kuvo/{name}")})
    };
    let one = tree("one");
    write(home.path(), "box/worktrees.json", json!({"formatVersion":1,"worktrees":[one]}));
    seed_read_session(home.path(), "ses_one", None, one["root"].as_str().unwrap(), None);
    let path = "agents/sessions/ses_one/session.json";
    let mut header = read(home.path(), path);
    header["time"]["activity"] = json!(system_clock());
    write(home.path(), path, header);
    let (_resident, record) = start(home.path()).await;
    let (status, mut stream) = request_start(&record, "GET", "kuvo/settings/tabs/storage/events", None, true).await;
    assert_eq!(status, 200);
    let picked = time::timeout(HUNG, async {
        loop {
            let tab = next_line(&mut stream).await;
            let row = tab["sections"][0]["groups"].as_array().unwrap().iter()
                .flat_map(|group| group["rows"].as_array().unwrap())
                .find(|row| row["id"] == "worktrees-in-use").unwrap();
            let item = &row["pick"]["items"][0];
            if item["can"] == true {
                break json!({"was":row["revision"],"values":{"trees":[item["id"]]}});
            }
        }
    }).await.expect("a recently used worktree can be picked");
    drop(stream);
    // The action reads the page again. The new worktree needs checking then,
    // but the first one's pick still stands and gets a fresh safety check.
    write(home.path(), "box/worktrees.json", json!({"formatVersion":1,"worktrees":[tree("two"),one]}));
    let (status, reply) = request(&record, "POST", "kuvo/settings/storage/worktrees-in-use/put-away", Some(picked), true).await;
    assert_eq!(status, 200, "{reply}");
}

#[tokio::test]
async fn storage_keeps_worktrees_when_a_session_cannot_be_read() {
    let _turn = beside_others().await;
    let home = tempfile::tempdir().unwrap();
    fixture(home.path(), "", 1, None);
    let root = home.path().join("trees/project");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("work"), b"keep").unwrap();
    write(home.path(), "box/worktrees.json", json!({"formatVersion":1,"worktrees":[
        {"project":home.path(),"root":root,"branch":"kuvo/project"}
    ]}));
    seed_read_session(home.path(), "ses_old", None, root.to_str().unwrap(), None);
    write(home.path(), "agents/sessions/ses_unreadable/session.json", json!("broken"));
    let (_resident, record) = start(home.path()).await;
    let (code, mut stream) = request_start(&record, "GET", "kuvo/settings/tabs/storage/events", None, true).await;
    assert_eq!(code, 200);
    time::timeout(HUNG, async {
        loop {
            let tab = next_line(&mut stream).await;
            let rows = tab["sections"][0]["groups"].as_array().unwrap().iter()
                .flat_map(|group| group["rows"].as_array().unwrap()).collect::<Vec<_>>();
            let work = rows.iter().find(|row| row["id"] == "worktrees-in-use").expect("worktree stays listed");
            let items = work["pick"]["items"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            assert!(items[0]["can"]["why"].is_string());
            let done = rows.iter().find(|row| row["id"] == "worktrees-done");
            assert!(done.is_none_or(|row| row.get("actions").is_none()));
            if done.is_none_or(|row| row["state"] != "going") {
                let (status, _) = request(&record, "POST", "kuvo/settings/storage/worktrees-in-use/put-away",
                    Some(json!({"was":work["revision"],"values":{"trees":[items[0]["id"]]}})), true).await;
                assert_eq!(status, 403);
                break;
            }
        }
    }).await.expect("the check reported that the sessions could not be read");
}

#[tokio::test]
async fn main_sends_only_the_signed_documents_missing_from_a_members_digest() {
    let _turn = beside_others().await;
    async fn next_docs(peer: &mut Relay) -> Value {
        loop {
            if let Event::Mail { mut envelope, .. } = peer.events.recv().await.unwrap()
                && let Some(docs) = envelope.0.shift_remove("docs")
            {
                return docs;
            }
        }
    }
    fn documents_given(docs: &Value) -> impl Iterator<Item = documents::Document> {
        docs["give"].as_array().into_iter().flatten().map(|row| {
            documents::verify(serde_json::from_value(row.clone()).unwrap()).unwrap()
        })
    }
    // A later leadership count asks the real main for a reply digest, fencing each round.
    async fn exchange(peer: &mut Relay, have: &[Value]) -> Vec<documents::Document> {
        inventory(peer, json!({"have":have})).await
    }
    async fn inventory(peer: &mut Relay, docs: Value) -> Vec<documents::Document> {
        let mail = json!({"docs":docs,"at":system_clock()});
        peer.sender.mail(host(1), Envelope(mail.as_object().unwrap().clone())).await.unwrap();
        let mut given = Vec::new();
        loop {
            let docs = next_docs(peer).await;
            if docs["reply"] == true { return given; }
            given.extend(documents_given(&docs));
        }
    }
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let listener = relay_socket().await;
        let url = relay_url(&listener);
        fixture(home.path(), &url, 1, Some(2));
        // A first Chief report and a request for more queue numbers each cause
        // their own publication. Start with a settled setup and a full reserve.
        let mut link = read(home.path(), "run/link.json");
        link["shared"]["setupPrimaryBot"] = json!({
            "sequence": 1, "value": {"setup": link["setup"]["id"], "settled": true}
        });
        write(home.path(), "run/link.json", link);
        let _relay = run_leased_with_reserve(listener, Destinations::default(), 200);
        let mut peer = connecting_client(&url, 2, vec![host(1)]).await;
        let main = connecting_client(&url, 1, vec![host(2)]).await;
        // Attach the setup to an already connected relay. Its initial lease
        // publishes one complete copy before any digest requests.
        let prepared = SetupRuntime::prepare(home.path(), "Computer 1".into(), false, None)
            .await
            .unwrap();
        let _setup = prepared.start(Some(main.handle())).unwrap();
        let mut known = HashMap::new();
        while known.len() < 3 {
            for doc in documents_given(&next_docs(&mut peer).await) {
                assert!(matches!(doc.kind, Kind::Phones | Kind::Peers | Kind::SetupShared));
                known.insert(doc.kind, json!([encode(&doc.origin), doc.kind, doc.n, doc.digest()]));
            }
        }
        let mut have = vec![json!([signing_key(1), Kind::Leadership, 2, "later"])];
        have.extend([known[&Kind::Phones].clone(), known[&Kind::Peers].clone()]);
        let missing = exchange(&mut peer, &have).await;
        assert_eq!(missing.iter().map(|doc| doc.kind).collect::<Vec<_>>(), [Kind::SetupShared]);
        // An unchanged inventory still asks the main to repair a lost document.
        let revision = encode(&Sha256::digest(serde_json::to_vec(&have).unwrap()));
        let retry = inventory(&mut peer, json!({"same":revision})).await;
        assert_eq!(retry.iter().map(|doc| doc.kind).collect::<Vec<_>>(), [Kind::SetupShared]);
        let replica = &missing[0];
        have.push(json!([encode(&replica.origin), replica.kind, replica.n, replica.digest()]));
        assert_eq!(exchange(&mut peer, &have).await.len(), 0);
        // That old revision can no longer confirm the new inventory.
        let check = json!({"docs":{"same":revision},"at":system_clock()});
        peer.sender.mail(host(1), Envelope(check.as_object().unwrap().clone())).await.unwrap();
        assert_eq!(next_docs(&mut peer).await, json!({"ask":true}));
    }).await.unwrap();
}

/// Costs on the main while another computer's agent starts and stops linked work.
/// Follow the main's live session list so observing a turn adds no queue requests to the measurement.
#[cfg(all(unix, feature = "agent-runtime-fixture"))]
#[tokio::test]
#[ignore = "a measurement: run by hand"]
async fn measure_a_linked_turn_on_a_large_queue() {
    let _turn = measures().await;
    time::timeout(Duration::from_secs(480), async {
        let scratch = tempfile::tempdir().unwrap();
        let main = scratch.path().join("main");
        let member = scratch.path().join("member");
        fs::create_dir_all(member.join("run")).unwrap();
        fs::write(
            member.join("run/agent-fixture-program"),
            std::env::current_exe().unwrap().to_str().unwrap(),
        )
        .unwrap();
        let (ids, rows) = generated_items(&main, 3_000, 0, 0);
        let mut queues = std::collections::BTreeMap::<String, Vec<Value>>::new();
        let mut turns = Vec::new();
        for (i, (id, mut row)) in ids.iter().zip(rows).enumerate() {
            let owner = if i % 167 == 0 {
                "usr_you".to_string()
            } else {
                format!("ses_owner{}", i % 167)
            };
            row["owner"] = json!(owner);
            row["body"] = json!("measured ".repeat(330));
            if (1..=3).contains(&i) {
                let session = format!("ses_linked{i}");
                write(
                    &member,
                    &format!("agents/sessions/{session}/session.json"),
                    json!({
                        "id":session,"title":"Member work","projectID":"fixture","agent":"build",
                        "location":{"directory":member},"model":{"providerID":"codex-cli","id":"stand-in"},
                        "time":{"created":1,"updated":1},
                    }),
                );
                row["status"] = "todo".into();
                row["sessions"] = json!([{"session":session,"since":1,"onIt":true,"computer":encode(&public(2))}]);
                turns.push((session, id.clone()));
            }
            queues.entry(owner).or_default().push(row);
        }
        for (owner, items) in queues {
            queue::put_items(&main, queue::OWN, &owner, &json!(items));
        }
        let (_, _relay, [(main_process, a), (_other, b)], logs) = generated_pair_from(scratch.path(), ids).await;
        let (code, mut lists) = request_start(&a, "GET", "kuvo/setup/sessions/list/events", None, true).await;
        assert_eq!(code, 200);
        loop {
            let list = next_line(&mut lists).await;
            if turns.iter().all(|(session, _)| list["sessions"][session].is_object()) { break; }
        }
        let saved = || turns.iter().map(|(_, id)| (
            queue::item(&main, queue::OWN, id).unwrap(),
            queue::item(&member, queue::COPY, id).unwrap(),
        )).collect::<Vec<_>>();
        let original = saved();
        let from = fs::metadata(&logs[0]).unwrap().len() as usize;
        let pid = main_process.id().unwrap();
        let before = cpu_seconds(pid);
        for (session, _) in &turns {
            for (action, running) in [("prompt", true), ("interrupt", false)] {
                let route = format!("kuvo/agents/api/session/{session}/{action}");
                let body = (action == "prompt")
                    .then(|| json!({"id":format!("msg_{session}"),"text":"wait for interrupt"}));
                let (code, reply) = request(&b, "POST", &route, body, true).await;
                assert_eq!(code, 200, "{reply}");
                loop {
                    let list = next_line(&mut lists).await;
                    let row = &list["sessions"][session];
                    if row.is_object() && (row["running"] == true) == running { break; }
                }
            }
        }
        let cpu = cpu_seconds(pid) - before;
        let holds = held_by(&logs[0], from);
        let changes = (turns.len() * 2) as f64;
        let held: f64 = holds.iter().map(|(seconds, ..)| seconds).sum();
        eprintln!(
            "{changes} changes, main CPU {:.1} ms/change, locked {:.1} ms/change, holds {holds:?}",
            cpu * 1e3 / changes,
            held * 1e3 / changes
        );
        assert!(!holds.iter().any(|(_, by)| by.contains("mutate.rs")));
        assert_eq!(saved(), original, "turns leave the main's items and their copies alone");
    })
    .await
    .expect("linked changes reached both computers");
}

/// Only the worker loses its connection. The next read resumes at the
/// committed cursor, even when the worker has no further edits to push.
#[tokio::test]
async fn a_reconnect_on_the_worker_resumes_at_the_mains_saved_cursor() {
    let _turn = beside_others().await;
    async fn pulled(peer: &mut Relay) -> Value {
        loop {
            if let Event::Mail { envelope, .. } = peer.events.recv().await.unwrap()
                && let Some(mail) = envelope.0.get("seat")
                && mail["kind"] == "insights"
                && mail["action"] == "pull"
            {
                return mail.clone();
            }
        }
    }
    async fn send(peer: &Relay, body: Value) {
        for frame in kuvo_peers::usage_peer_mails(body, system_clock()).unwrap() {
            peer.sender.mail(host(1), frame).await.unwrap();
        }
    }
    async fn read(main: &Value, peer: &mut Relay) -> Value {
        // The record view asks from the saved cursor. Its first read can
        // precede the announcement that the worker is back.
        loop {
            let (status, reply) = request(main, "GET", "kuvo/agents/api/kuvo/insights?period=7", None, true).await;
            assert_eq!(status, 200, "{reply}");
            if let Ok(ask) = time::timeout(Duration::from_secs(2), pulled(peer)).await {
                return ask;
            }
        }
    }
    time::timeout(HUNG, async {
        let home = tempfile::tempdir().unwrap();
        let (url, _relay) = stand_in().await;
        fixture(home.path(), &url, 1, Some(2));
        let mut worker = connecting_client(&url, 2, vec![host(1)]).await;
        let (_main, main) = start(home.path()).await;
        assert_eq!(read(&main, &mut worker).await["after"], 0);
        // A page can advance past rows which aren't exported to this reader.
        let page = |after, next, more| {
            json!({"kind":"insights", "action":"page", "after":after,
            "next":next, "epoch":"known", "more":more, "records":[], "scanned":system_clock()})
        };
        send(&worker, page(0, 100, true)).await;
        assert!(time::timeout(Duration::from_secs(3), pulled(&mut worker)).await.is_err());
        assert_eq!(read(&main, &mut worker).await["after"], 100);
        drop(worker);
        time::sleep(Duration::from_secs(3)).await;
        let mut worker = connecting_client(&url, 2, vec![host(1)]).await;
        let snapshot = kuvo_services::usage::history_peers::Snapshot::new(Vec::new(), system_clock());
        send(&worker, snapshot.probe(system_clock())).await;
        let request = read(&main, &mut worker).await;
        assert_eq!(request["after"], 100);
        assert_eq!(request["epoch"], "known");
        send(&worker, page(100, 125, false)).await;
        let until = time::Instant::now() + Duration::from_secs(6);
        while let Ok(Some(event)) = time::timeout_at(until, worker.events.recv()).await {
            if let Event::Mail { envelope, .. } = event {
                assert!(!envelope.0.contains_key("seatPart"));
                if let Some(mail) = envelope.0.get("seat") {
                    assert_ne!(mail["action"], "pull");
                }
            }
        }
        let db = rusqlite::Connection::open_with_flags(home.path().join("agents/usage/insights-2.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let cursor: String = db.query_row("SELECT body FROM state WHERE key=?",
            [format!("cursor/{}", encode(&public(2)))], |r| r.get(0)).unwrap();
        assert_eq!(cursor, "125");
    })
    .await
    .expect("the main resumed the worker's history");
}

/// Usage records as this computer's own agents leave them, `from..to`, in the index a resident
/// made. Their keys and calls are random to the eye, as real ones are, so they pack no better.
fn record_usage(home: &Path, computer: u8, from: usize, to: usize) {
    let hex = |of: Value| Sha256::digest(of.to_string()).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let mut db = rusqlite::Connection::open(home.join("agents/usage/insights-2.sqlite")).unwrap();
    db.busy_timeout(Duration::from_secs(10)).unwrap();
    let tx = db.transaction().unwrap();
    let now = system_clock() - 3_600_000;
    let computer = encode(&public(computer));
    for i in from..to {
        let session = format!("ses_fixture{:04}", i / 200);
        let thread = &hex(json!(["thread", i / 200]))[..32];
        let call = format!("msg_{}", &hex(json!(["call", i]))[..24]);
        let turn = hex(json!(["kuvo", session, format!("turn_{}", i / 8)]));
        let noise = hex(json!(["tokens", i]));
        let spent = |at: usize| i64::from_str_radix(&noise[at..at + 4], 16).unwrap();
        let body = json!({"key":hex(json!(["claude", thread, call])),"at":now + i as i64 * 700,"session":session,
            "call":call,"computer":computer,"provider":"claude","account":format!("{computer}/claude-code"),
            "title":"A conversation about a project","bot":"bot_fixture","botName":"Fixture","botOwn":true,
            "model":"claude-fixture","agent":"build","skills":[],"supersedes":turn,"nativeSession":thread,
            "tokens":{"input":2,"output":spent(0),"cacheRead":spent(4),"cacheWrite5m":0,"cacheWrite1h":spent(8),"fast":false}});
        tx.execute(
            "INSERT INTO event (key,seq,received,at,session,computer,provider,account,model,human,partial,output,skills,body,supersedes) VALUES (?,?,?,?,?,?,'claude',?,'claude-fixture',0,0,?,'[]',?,?)",
            rusqlite::params![body["key"].as_str(), i as i64 + 1, now, body["at"].as_i64(), session, computer,
                body["account"].as_str(), spent(0), body.to_string(), turn],
        ).unwrap();
    }
    tx.execute("INSERT INTO state VALUES('sequence',?1) ON CONFLICT(key) DO UPDATE SET body=excluded.body", [to.to_string()]).unwrap();
    tx.commit().unwrap();
}

/// A box in `home` that logs each frame it sends to the relay in `log`. It runs the program `older`
/// names, where that's set: an earlier release, to try the two together.
async fn start_counted(home: &Path, log: &Path, older: &str) -> (Child, Value) {
    let mut command = support::box_command(home);
    if let Some(program) = std::env::var_os(older) {
        let mut other = std::process::Command::new(program);
        other.env_clear().envs(command.get_envs().filter_map(|(name, value)| Some((name, value?))));
        command = other;
    }
    command.env("KUVO_TEST_RELAY_TRAFFIC", "1");
    let log = fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    let mut child = Command::from(command)
        .arg("serve").kill_on_drop(true).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::from(log))
        .spawn().unwrap();
    let mut ready = String::new();
    let stdout = child.stdout.take().unwrap();
    assert_ne!(BufReader::new(stdout).read_line(&mut ready).await.unwrap(), 0, "resident exited during startup");
    (child, read(home, "run/serve.json"))
}

/// A new computer reads a history while Insights is open. Closing it stops the
/// fast pages. Restarting resumes at the saved cursor, then only new calls cross.
#[tokio::test]
async fn a_new_computer_gets_a_long_usage_history_without_filling_the_relay() {
    let turn = beside_others().await;
    const HELD: usize = 1000;
    time::timeout(HUNG, async {
        let (url, _relay) = stand_in().await;
        let temp = tempfile::tempdir().unwrap();
        let [worker, joined] = ["worker", "joined"].map(|name| temp.path().join(name));
        for (home, key, other) in [(&worker, 1, 2), (&joined, 2, 1)] {
            fs::create_dir_all(home).unwrap();
            fixture(home, &url, key, Some(other));
        }
        // The worker makes its index, then has a history before the other computer comes.
        let index = |home: &Path| home.join("agents/usage/insights-2.sqlite");
        let (mut first, record) = start(&worker).await;
        while request(&record, "GET", "kuvo/agents/api/kuvo/insights?period=7", None, true).await.1["data"]["state"] == "loading" {
            time::sleep(Duration::from_millis(50)).await;
        }
        first.kill().await.unwrap();
        record_usage(&worker, 1, 0, HELD);

        let log = temp.path().join("worker.log");
        let (sender, _) = start_counted(&worker, &log, "KUVO_TEST_OLDER_SENDER").await;
        let reading = async || start_counted(&joined, &temp.path().join("joined.log"), "KUVO_TEST_OLDER_READER").await;
        let (mut reader, first_read) = reading().await;
        // The pair is up. Its steady page traffic is counted on its private
        // relay and needn't block the other tests' timed turns.
        drop(turn);

        let rows = |home: &Path| -> Vec<String> {
            let Ok(db) = rusqlite::Connection::open_with_flags(index(home), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return vec![] };
            db.busy_timeout(Duration::from_secs(10)).unwrap();
            let Ok(mut query) = db.prepare("SELECT key||' '||session||' '||computer||' '||COALESCE(supersedes,'')||' '||COALESCE(output,'') FROM event ORDER BY key") else { return vec![] };
            query.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        // What the usage records cost the relay so far, whole or in parts.
        let sent = || -> u64 {
            fs::read_to_string(&log).unwrap().lines()
                .filter_map(|line| line.strip_prefix("relay-frame seat")?.split(' ').nth(1)?.parse::<u64>().ok())
                .sum()
        };
        let arrived = async |record: &Value, count: usize| {
            while rows(&joined).len() < count {
                let (status, _) = request(record, "GET", "kuvo/agents/api/kuvo/insights?period=7", None, true).await;
                assert_eq!(status, 200);
                time::sleep(Duration::from_secs(2)).await;
            }
        };
        let older = ["KUVO_TEST_OLDER_SENDER", "KUVO_TEST_OLDER_READER"].iter().any(|name| std::env::var_os(name).is_some());
        let state = |home: &Path, key: String| -> Value {
            let db = rusqlite::Connection::open_with_flags(index(home), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            db.busy_timeout(Duration::from_secs(10)).unwrap();
            let body: Option<String> = db.query_row("SELECT body FROM state WHERE key=?", [key], |row| row.get(0)).ok();
            body.map_or(Value::Null, |body| serde_json::from_str(&body).unwrap())
        };
        arrived(&first_read, 300).await;
        if !older {
            let closed = sent();
            time::sleep(Duration::from_secs(3)).await;
            assert_eq!(sent(), closed, "a closed screen asked for another page");
        }
        let mut spent = cpu_seconds(reader.id().unwrap());
        reader.kill().await.unwrap();
        let place = state(&joined, format!("cursor/{}", encode(&public(1)))).as_u64().unwrap();
        assert!(older || place == 300, "stopped after three pages, at {place}");
        let (again, record) = reading().await;
        reader = again;
        for after in (place as usize..HELD).step_by(100) {
            arrived(&record, (after + 100).min(HELD)).await;
            // (Where the reader last asked from, as the sender keeps it.)
            let asked = state(&worker, format!("served/{}", encode(&public(2))))["after"].as_u64().unwrap();
            assert!(asked >= place, "went back to {asked} from {place}");
            if !older { assert_eq!(asked, after as u64); }
        }
        assert_eq!(rows(&joined), rows(&worker));
        spent += cpu_seconds(reader.id().unwrap());
        eprintln!("processor time, start included: sender {:.2} s, reader {spent:.2} s (two starts)", cpu_seconds(sender.id().unwrap()));
        let copy = sent();
        // 100 records go every two seconds, so this many bytes a record is that many a minute.
        let minute = copy * 3000 / HELD as u64;
        eprintln!("first copy: {copy} bytes for {HELD} records, {minute} bytes a minute");
        assert!(older || minute < 300_000, "a first copy sends {minute} bytes a minute");
        if !older {
            let pages = fs::read_to_string(&log).unwrap().lines()
                .filter(|line| line.starts_with("relay-frame seat.insights ")).count();
            assert_eq!(pages, HELD / 100, "a page was repeated or an empty page followed the last one");
        }

        // Caught up, another call reaches it, alone.
        record_usage(&worker, 1, HELD, HELD + 1);
        arrived(&record, HELD + 1).await;
        let news = sent() - copy;
        eprintln!("one more change: {news} bytes");
        assert!(news < 8_000, "one change sent {news} bytes");
        // And each call counts once in what the new computer shows.
        let calls = (HELD + 1) as u64;
        loop {
            let (_, view) = request(&record, "GET", "kuvo/agents/api/kuvo/insights?period=7", None, true).await;
            if view["data"]["totals"]["calls"] == calls { break; }
            assert!(view["data"]["totals"]["calls"].as_u64().unwrap_or(0) < calls, "{view}");
            time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("the new computer had the whole history");
}

/// A number is reserved outside the writer lock. A competing add or
/// expiration in that gap must not resurrect a stale owner document.
#[tokio::test]
async fn concurrent_adds_keep_their_receipts_while_an_old_deletion_expires() {
    let _turn = beside_others().await;
    let home = tempfile::tempdir().unwrap();
    let (url, _relay) = stand_in().await;
    fixture(home.path(), &url, 1, None);
    let ids = generated_queue(home.path(), 3, 1, 64);
    let change = |id: &str, field: &str, value: Value| {
        let mut row = queue::item(home.path(), queue::OWN, id).unwrap();
        row[field] = value;
        queue::put_items(home.path(), queue::OWN, "usr_you", &json!([row]));
    };
    change(&ids[0], "removed", json!({"at":1,"by":{"user":true}}));
    change(&ids[1], "relations", json!([{"kind":"related","item":ids[0]}]));
    let (_resident, record) = start(home.path()).await;
    get_after_loading(
        &record,
        &format!("kuvo/work-queue/items/{}", ids[1]),
        true,
        "The Work Queue is still starting.",
    )
    .await;
    let add = |n: usize| {
        request(
            &record,
            "POST",
            "kuvo/work-queue/items",
            Some(json!({"operation":format!("add_{n}"), "title":format!("New item {n}")})),
            true,
        )
    };
    let (first, second) = tokio::join!(add(1), add(2));
    for (i, result) in [first, second].into_iter().enumerate() {
        assert_eq!(result.0, 200, "{}", result.1);
        assert_eq!(add(i + 1).await, result);
        let id = result.1["item"]["id"].as_str().unwrap();
        let (status, shown) = request(&record, "GET", &format!("kuvo/work-queue/items/{id}"), None, true).await;
        assert_eq!(status, 200);
        assert_eq!(shown["item"]["title"], format!("New item {}", i + 1));
    }
    assert!(queue::item(home.path(), queue::OWN, &ids[0]).is_none());
    assert!(!home.path().join("run/work-queue/files").join(&ids[0]).exists());
    assert!(queue::item(home.path(), queue::OWN, &ids[1]).unwrap().get("relations").is_none());
}

/// The check of the main's queue after a change of one item, as `queue::copies::steps` makes it.
fn check_after(before: &str, at: [u64; 2], id: &str, now: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(before);
    hash.update(json!(at).to_string());
    hash.update(json!([id, []]).to_string());
    hash.update(kuvo_wire::json::digest(now));
    encode(&hash.finalize()[..8])
}

/// A member can be idle while the relay still delivers old pages, changes
/// it already holds, or changes from beyond its position. Only a completed
/// change can require a writer turn. Exercise the actual member subscriber.
#[tokio::test]
async fn an_idle_member_never_locks_for_repeated_or_incomplete_copies() {
    member_missing_a_step(false).await;
}

#[tokio::test]
async fn a_step_before_the_main_announces_its_queue_catches_up_on_the_announcement_alone() {
    member_missing_a_step(true).await;
}

async fn member_missing_a_step(steps_first: bool) {
    let _turn = beside_others().await;
    async fn send(main: &Relay, queue: Value) {
        for frame in kuvo_peers::work_queue_mails(queue, system_clock()).unwrap() {
            main.sender.mail(host(2), frame).await.unwrap();
        }
    }
    async fn said(main: &mut Relay, name: &str) -> Value {
        loop {
            let Event::Mail { envelope, .. } = main.events.recv().await.unwrap() else { continue };
            let Some(queue) = envelope.0.get("workQueue") else { continue };
            assert!(queue.get("copyAsk").is_none(), "asked for an older copy: {queue}");
            if let Some(said) = queue.get(name) {
                if name == "ask" { assert_eq!(queue["deleted"], "", "{queue}"); }
                return said.clone();
            }
            assert!(queue.get("ask").is_none(), "unexpected ask while waiting for {name}: {queue}");
        }
    }
    time::timeout(HUNG, async {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("member");
        let source = scratch.path().join("source");
        let log = scratch.path().join("member.log");
        let (url, _relay) = stand_in().await;
        fixture(&home, &url, 2, Some(1));
        let count = if std::env::var_os("KUVO_TEST_MEASURE_INSIGHTS").is_some() {
            3000
        } else {
            40
        };
        let ids = generated_queue(&source, count, 0, 0);
        let mut rows: Vec<_> = ids.iter().map(|id| queue::item(&source, queue::OWN, id).unwrap()).collect();
        let setup = format!("set_{}", encode(&[1; 16]));
        queue::put_state(&home, queue::state::COPY, &json!({"setup":setup,"main":encode(&public(1)),"term":1,"seq":7,"check":"AAAAAAAAAAA"}));
        queue::put_items(&home, queue::COPY, "usr_you", &json!(rows));
        let mut main = connecting_client(&url, 1, vec![host(2)]).await;
        let (_process, member) = start_logged(&home, &log).await;
        while !matches!(main.events.recv().await.unwrap(), Event::Mail { .. }) {}
        let item = format!("kuvo/work-queue/items/{}", ids[0]);
        get_after_loading(&member, &item, true, "The Work Queue is still starting.").await;
        let at = "AAAAAAAAAAA";
        send(&main, json!({"check":at,"hold":true})).await;
        assert_eq!(said(&mut main, "held").await, at);
        // The check goes with the activity too, and one that's here isn't answered.
        let check = json!({"at":system_clock(),"activity":{"same":12},"workQueue":{"check":at}});
        main.sender.mail(host(2), Envelope(check.as_object().unwrap().clone())).await.unwrap();
        rows[0]["title"] = "Received".into();
        rows[0]["owner"] = "usr_you".into();
        let next = check_after(at, [1, 8], &ids[0], &rows[0]);
        let missed = json!({"items":[[ids[0], {"title":"Received"}]],"check":next});
        rows[0]["title"] = "Later".into();
        let last = check_after(&next, [1, 9], &ids[0], &rows[0]);
        let beyond = json!({"items":[[ids[0], {"title":"Later"}]],"check":last});
        if steps_first {
            send(&main, json!({"steps":[beyond]})).await;
        }
        // A reply on this same exchange proves the member has processed all the preceding
        // mail, including the gap when it came first. It still holds only step seven.
        send(&main, json!({"copyState":{"setup":setup,"term":2}})).await;
        assert_eq!(said(&mut main, "copyHas").await, json!({"setup":setup,"term":2,"has":{"term":1,"seq":7},"check":at}));

        let now = system_clock();
        let announce = json!({"at":now,"agents":{"at":now,"list":[],"features":[
            kuvo_peers::WORK_QUEUE_MAIN, kuvo_peers::WORK_QUEUE_STEPS, kuvo_peers::WORK_QUEUE_RECOVERY
        ]}});
        main.sender.mail(host(2), Envelope(announce.as_object().unwrap().clone())).await.unwrap();
        assert_eq!(said(&mut main, "ask").await, at, "the first ask on this connection");
        if steps_first {
            // No other check, change or heartbeat. Answer just that first ask.
            send(&main, json!({"steps":[missed,beyond],"from":at,"deleted":true,"hold":true})).await;
            assert_eq!(said(&mut main, "held").await, last.as_str());
            assert_eq!(copy_mark(&home)["seq"], 9);
            assert_eq!(copy_mark(&home)["check"], last.as_str());
            assert_eq!(queue::item(&home, queue::COPY, &ids[0]).unwrap()["title"], "Later");
            return;
        }
        // Settle the connection ask before testing the one prompted by the missing step.
        send(&main, json!({"check":at,"deleted":true})).await;
        send(&main, json!({"steps":[beyond]})).await;
        assert_eq!(said(&mut main, "ask").await, at, "it lacks one before it, and asks once");
        let from = fs::metadata(&log).unwrap().len() as usize;
        for _ in 0..12 {
            send(&main, json!({"queue":{"at":[1,10],"check":"BBBBBBBBBBB","page":0,"of":3,"rows":[]}})).await;
            send(&main, json!({"steps":[beyond]})).await;
            send(&main, json!({"check":at,"hold":true})).await;
            assert_eq!(said(&mut main, "held").await, at);
        }
        let idle = held_by(&log, from);
        let from = fs::metadata(&log).unwrap().len() as usize;
        send(&main, json!({"steps":[missed],"from":at,"deleted":true,"hold":true})).await;
        assert_eq!(said(&mut main, "held").await, next.as_str());
        assert_eq!(copy_mark(&home)["seq"], 8);
        assert_eq!(copy_mark(&home)["check"], next.as_str());
        let (code, reply) = request(&member, "GET", &item, None, true).await;
        assert_eq!(code, 200, "{reply}");
        assert_eq!(reply["item"]["title"], "Received");
        let edits = held_by(&log, from);
        eprintln!("{count} items, holds on 36 idle deliveries {idle:?}, one real change {edits:?}");
        assert!(idle.iter().all(|(_, by)| !by.starts_with("copies.rs:")));
        assert_eq!(edits.iter().filter(|(_, by)| by.starts_with("copies.rs:")).count(), 1);
    })
    .await
    .expect("the member acknowledged its copy and received its next change");
}

#[cfg(all(feature = "agent-runtime-fixture", target_os = "macos"))]
#[path = "support/active_home.rs"]
mod active_home;
