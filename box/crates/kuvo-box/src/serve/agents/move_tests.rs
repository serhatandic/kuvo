//! Real saved conversations, agent inventory and move worker, over the stand-in relay.
//! The external coding agent's slow close and account/model replies are controlled by gates.

#[path = "../../../../kuvo_peers/tests/support/relay.rs"]
mod relay;
use relay::{PEER_ADDRESS, PEER_KEY, RUST_KEY, RUST_SECRET, TestRelay, public};

use futures_util::future::BoxFuture;
use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind},
    catalog::{Model, Models},
    hold::{Controller, Record, TurnNote},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    session_runs::SessionRuns,
    session_store::{SessionStore, carry::Carrying},
};
use kuvo_engine::Engine;
use kuvo_peers::{
    devices::Devices,
    directory::{Member, Roster},
    moves::AgentMoves,
    ownership::{Handle, SetupState},
    session::ComputerKind,
    setup_lists::ResidentPeers,
};
use kuvo_store::{files, home::Home, wakes::{Contents, Database, Place, Wake, from_files}};
use kuvo_wire::{frames, keys::encode, mail::Envelope};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};

#[derive(Clone)]
struct Gate {
    enabled: Arc<AtomicBool>,
    entered: mpsc::UnboundedSender<()>,
    permits: Arc<Semaphore>,
}

impl Gate {
    fn new(enabled: bool) -> (Self, mpsc::UnboundedReceiver<()>) {
        let (entered, heard) = mpsc::unbounded_channel();
        (
            Self {
                enabled: Arc::new(AtomicBool::new(enabled)),
                entered,
                permits: Arc::new(Semaphore::new(0)),
            },
            heard,
        )
    }

    async fn wait(&self) {
        if self.enabled.load(Ordering::Relaxed) {
            self.entered.send(()).unwrap();
            self.permits.acquire().await.unwrap().forget();
        }
    }
}

#[derive(Clone, Default)]
struct ExternalAgent {
    close: Option<Gate>,
    account: Option<Gate>,
    models: Option<Gate>,
}

impl Factory for ExternalAgent {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}

impl Adoption for ExternalAgent {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { unreachable!("no held external process") })
    }
}

impl Agent for ExternalAgent {
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async {
            if let Some(gate) = &self.account {
                gate.wait().await;
            }
            Ok(AccountStatus {
                installed: true,
                signed_in: true,
                label: Some("Fixture".into()),
                identity: Some("fixture".into()),
                sign_in_ends_at: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async {
            if let Some(gate) = &self.models {
                gate.wait().await;
            }
            Ok(Models {
                complete: true,
                generation: None,
                models: vec![Model {
                    id: "test-model".into(),
                    name: "Fixture model".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
        })
    }

    fn concrete_model<'a>(&'a self, model: &'a str) -> AdapterCall<'a, Option<String>> {
        // The fixture's selected native model is already its concrete ID.
        // Carrying transmits this selection so the destination checks its catalog.
        Box::pin(async move { Ok(Some(model.to_owned())) })
    }

    fn close_thread(&self, _: &str) -> AdapterCall<'_, ()> {
        Box::pin(async {
            if let Some(gate) = &self.close {
                gate.wait().await;
            }
            Ok(())
        })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

async fn inventory(home: &Path, external: ExternalAgent) -> (Engine, Carrying, SessionStore) {
    keep_wakes(home);
    let store = SessionStore::new(home.join("agents/sessions"));
    let runtime = Runtime::for_home(&Home::new(home.to_owned()).unwrap());
    let (agents, failures) = ResidentAgents::start(
        runtime,
        HashMap::from([(AgentKind::Codex, Arc::new(external) as Arc<dyn Factory>)]),
    )
    .await
    .unwrap();
    assert!(failures.is_empty());
    let runs = SessionRuns::start(
        agents.clone(),
        store.clone(),
        home.to_owned(),
        ConfigLocation::Machine,
    );
    let engine = Engine::new(home.to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(Arc::new(super::sessions::Inventory {
            store: store.clone(),
            running: Some(runs.clone()),
            home: home.to_owned(),
            agents: Some(agents.clone()),
            opencode: None,
            events: Default::default(),
        }));
    (engine, Carrying::new(store.clone(), agents, runs), store)
}

async fn attach(
    resident: &mut ResidentPeers,
    engine: &Engine,
    carrying: Carrying,
    owner: Handle,
    home: &Path,
) {
    resident.attach_moves(engine.clone(), owner).await.unwrap();
    resident
        .bind_agent_moves(AgentMoves {
            sessions: engine.agent_move().unwrap(),
            carrying,
            bots: kuvo_work::bots::move_port::port(home),
        })
        .await
        .unwrap();
}

fn seed(home: &Path, id: &str, title: &str, parent: Option<&str>, model: bool) {
    let mut header = json!({
        "id":id,"title":title,"time":{"created":1,"updated":2},
        "location":{"directory": home.join("chats")},"contextWindow":10000,
    });
    if model {
        header["model"] = json!({"providerID":"codex-cli","id":"test-model"});
    }
    if let Some(parent) = parent {
        header["parentID"] = json!(parent);
    }
    files::write_atomic(
        &home.join("agents/sessions").join(id).join("session.json"),
        &serde_json::to_vec(&header).unwrap(),
    )
    .unwrap();
}

fn saved(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn retiring_a_moved_conversation_keeps_its_native_transcript_for_rollback() {
    let home = tempfile::tempdir().unwrap();
    let id = "ses_movedNative";
    let native = "11111111-1111-4111-8111-111111111111";
    files::write_atomic(
        &home.path().join("agents/accounts.json"),
        &serde_json::to_vec(&json!([{"kind":"codex","id":"fixture"}])).unwrap(),
    ).unwrap();
    seed(home.path(), id, "Moving", None, true);
    files::write_atomic(
        &home.path().join("agents/sessions").join(id).join("agent.json"),
        &serde_json::to_vec(&json!({"threads":{"codex-cli@fixture":{"state":{"codexThread":native}}}})).unwrap(),
    ).unwrap();
    let transcript = home.path().join("agents/codex/accounts/fixture/sessions/2026/12/02")
        .join(format!("rollout-2026-12-02T00-00-00-{native}.jsonl"));
    files::write_atomic(&transcript, b"native transcript").unwrap();
    let (engine, _, store) = inventory(home.path(), ExternalAgent::default()).await;
    engine.agent_move().unwrap().remove_retired(id).await.unwrap();
    assert!(store.read(id).await.unwrap().is_none());
    assert_eq!(std::fs::read(transcript).unwrap(), b"native transcript");
}

#[tokio::test]
async fn a_saved_local_note_waits_for_agents_to_attach_without_spending_a_retry() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let here = public(RUST_KEY);
        let peer = public(PEER_KEY);
        let session = "ses_startupNote";
        let now = 1_000_000u64;
        seed(home.path(), session, "Paused conversation", None, true);
        // Keep the note in the real conversation queue, without starting a
        // coding agent. The recipient's paused state survives resident startup.
        kuvo_store::test_queue::save(home.path(), session, json!({ "paused": true, "userPaused": true }));
        let sending = run.join("outbox/sending");
        let local = sending.join("ltr_startupNote.json");
        let write_letter = |file: &Path, value: Value| {
            files::write_atomic(file, &serde_json::to_vec(&value).unwrap()).unwrap();
        };
        write_letter(
            &local,
            json!({
                "to":session, "peer":encode(&here), "text":"A saved note.", "at":now - 3,
                "note":{"from":"Your other computers", "words":"A saved note.", "delivery":"queue"},
            }),
        );
        // No receipt is sent for either marker. Give each a conversation
        // of its own so the first cannot hold the second in its lane.
        let marker = |index: u64| {
            write_letter(
                &sending.join(format!("ltr_marker{index}.json")),
                json!({
                    "to":format!("ses_other{index}"), "peer":encode(&peer), "text":"Observe the outbox round.",
                    "at":now - 3 + index,
                }),
            );
        };
        marker(1);
        let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
        let mut resident = ResidentPeers::start(
            home.path(),
            Roster {
                here: Some(here),
                main: Some(here),
                name: "Source".into(),
                members: vec![Member {
                    id: None,
                    key: peer,
                    address: Some(PEER_ADDRESS),
                    name: "Other".into(),
                    kind: ComputerKind::Machine,
                }],
            },
            Some(relay),
            None,
            Arc::new(move || now as i64),
        )
        .await
        .unwrap();
        let devices = Devices::load(home.path(), "Source".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let owner = Handle::new(
            resident.reader(),
            resident.relay_handle(),
            devices,
            SetupState::default,
        );
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
        resident.attach_moves(engine.clone(), owner).await.unwrap();
        // The later remote letter observes a complete outbox round. The agent
        // source is still unattached: no local send attempt should be spent.
        assert_eq!(wire.mailed("letter").await["id"], "ltr_marker1");
        assert!(saved(&local).get("sentTo").is_none());
        let (attached, _carrying, _store) = inventory(home.path(), ExternalAgent::default()).await;
        let engine = engine.with_agent_sessions(attached.agent_source().unwrap());
        marker(2);
        // With the same wall clock (not a 60-second retry advance), the local
        // note is accepted before the later marker is sent.
        assert_eq!(wire.mailed("letter").await["id"], "ltr_marker2");
        assert!(!local.exists(), "The accepted local note left the outbox");
        let queue = engine
            .owner_queue(session)
            .await
            .ok()
            .expect("the attached agent's queue can be read");
        assert_eq!(queue["paused"], true);
        assert_eq!(queue["waiting"].as_array().unwrap().len(), 1);
        assert_eq!(queue["waiting"][0]["text"], "A saved note.");
        assert_eq!(queue["waiting"][0]["from"], "Your other computers");
    })
    .await
    .expect("saved note is taken on first real agent inventory");
}

#[tokio::test]
async fn a_quiet_peer_keeps_the_original_until_the_transfer_deadline() {
    source_deadline(SourceDeadline::Parts).await;
}

#[tokio::test]
async fn a_slow_preparation_releases_the_original_at_the_move_deadline() {
    source_deadline(SourceDeadline::Preparation).await;
}

#[tokio::test]
async fn a_quiet_peer_can_retry_a_second_offer_until_the_transfer_deadline() {
    source_deadline(SourceDeadline::SecondOffer).await;
}

#[tokio::test]
async fn an_undriven_move_can_wait_half_an_hour_without_a_hold_time() {
    source_deadline(SourceDeadline::Undriven).await;
}

#[tokio::test]
async fn a_part_rejected_by_the_disconnected_relay_goes_on_the_next_round() {
    source_deadline(SourceDeadline::RejectedPart).await;
}

#[tokio::test]
async fn a_legacy_setup_can_try_an_unannounced_peer_as_a_destination() {
    source_deadline(SourceDeadline::UnknownPeer).await;
}

#[derive(PartialEq)]
enum SourceDeadline {
    Parts,
    Preparation,
    SecondOffer,
    Undriven,
    RejectedPart,
    UnknownPeer,
}

fn wakes_of(home: &Path, session: &str) -> Option<Contents> {
    Database::of(home).read(|tables| tables.all(session)).unwrap()
}

fn hold_of(home: &Path, session: &str) -> Option<String> {
    wakes_of(home, session).and_then(|all| all.place.hold)
}

/// `home`'s wake-ups as this version keeps them, once it's sure to stay.
fn keep_wakes(home: &Path) {
    let taken = from_files::take_in(home, 1).unwrap();
    from_files::settle(home, 1, &taken).unwrap();
}

/// A wake-up of `session`'s: all it has.
fn keep_a_wake_up(home: &Path, session: &str) -> Contents {
    keep_wakes(home);
    let kept = Contents {
        place: Place { id: session.into(), session: Some(session.into()), ..Place::default() },
        wakes: vec![Wake {
            letters: "Keep01".into(), name: "99999999999-Keep01".into(), due: Some(99_999_999_999), repeat: None,
            note: "keep this".into(), summary: None, made: 1, sending: None,
        }],
        ..Contents::default()
    };
    Database::of(home).write(|tables| tables.put_all(&kept)).unwrap();
    kept
}

async fn source_deadline(deadline: SourceDeadline) {
    use std::sync::atomic::AtomicI64;
    use http::{HeaderMap, Method, StatusCode};
    use http_body_util::BodyExt;
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Registry, Transport};
    use tokio_util::sync::CancellationToken;

    async fn get(dispatcher: &kuvo_server::Dispatcher, path: String) -> Value {
        let reply = dispatcher
            .dispatch(
                DispatchRequest {
                    method: Method::GET,
                    path,
                    headers: HeaderMap::new(),
                    body: Default::default(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                CancellationToken::new(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        let body = reply.body.collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);
    let session = "ses_waitingSource";
    let id = "mov_waitingSource";
    let kept = keep_a_wake_up(home.path(), session);
    seed(home.path(), session, "Quiet chat", None, false);
    let slow_close = deadline == SourceDeadline::Preparation;
    if slow_close {
        for child in ["ses_slowerOne", "ses_slowerTwo", "ses_slowerThree"] {
            seed(home.path(), child, "Child", Some(session), false);
        }
    }
    let (gate, mut closes) = Gate::new(slow_close);
    let (check_gate, mut checks) = Gate::new(false);
    let (engine, carrying, store) = inventory(
        home.path(),
        ExternalAgent {
            close: Some(gate.clone()),
            account: Some(check_gate.clone()),
            models: None,
        },
    )
    .await;
    let journal = run.join("moves").join(format!("{id}.json"));
    let row = json!({
        "formatVersion":1, "id":id, "kind":"chat", "thing":session, "name":"Quiet chat",
        "from":encode(&here), "to":encode(&peer), "peer":encode(&peer), "role":"from",
        "stage":"holding", "step":"check", "sessions":[session], "started":1_000_000,
        "twoComputers":true, "lane":true,
    });
    if deadline != SourceDeadline::UnknownPeer {
        files::write_atomic(&journal, &serde_json::to_vec(&row).unwrap()).unwrap();
    }
    // Only a third computer receives notices about this move. The participants
    // show their own journals, even while one stops answering the other.
    let observer = [23; 32];
    let address = [37; 16];
    let mut members = vec![Member {
        id: None,
        key: peer,
        address: Some(PEER_ADDRESS),
        name: "Destination".into(),
        kind: ComputerKind::Machine,
    }];
    let (relay, mut wire, _, listener) = TestRelay::reconnecting(|config| {
        if deadline == SourceDeadline::Parts {
            let key = public(observer);
            config.peers.push(kuvo_wire::keys::Host { key, address });
            members.push(Member {
                id: None,
                key,
                address: Some(address),
                name: "Observer".into(),
                kind: ComputerKind::Machine,
            });
        }
    })
    .await;
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let mut resident = ResidentPeers::start(
        home.path(),
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Source".into(),
            members,
        },
        Some(relay),
        None,
        {
            let clock = clock.clone();
            Arc::new(move || clock.load(Ordering::Relaxed))
        },
    )
    .await
    .unwrap();
    let devices = Devices::load(home.path(), "Source".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let owner = Handle::new(
        resident.reader(),
        resident.relay_handle(),
        devices.clone(),
        SetupState::default,
    );
    let outcome = run.join("moves").join(format!("{id}.outcome.json"));
    if deadline == SourceDeadline::Undriven {
        let mut reader = resident.reader();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
            drop(wire);
            while reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        attach(&mut resident, &engine, carrying, owner, home.path()).await;
        tokio::time::pause();
        clock.store(1_000_000 + 29 * 60_000, Ordering::Relaxed);
        tokio::time::advance(Duration::from_secs(29 * 60)).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(journal.exists(), "The move was retired before half an hour");
        assert!(!outcome.exists());
        assert_eq!(hold_of(home.path(), session), None);

        clock.store(1_000_000 + 31 * 60_000, Ordering::Relaxed);
        tokio::time::advance(Duration::from_secs(2 * 60)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !outcome.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let failed: Value = serde_json::from_slice(&std::fs::read(outcome).unwrap()).unwrap();
        assert_eq!(failed["status"], 409);
        assert!(
            failed["message"]
                .as_str()
                .unwrap()
                .contains("took too long")
        );
        assert_eq!(hold_of(home.path(), session), None);
        assert_eq!(wakes_of(home.path(), session), Some(kept));
        assert!(store.read(session).await.unwrap().is_some());
        return;
    }
    attach(&mut resident, &engine, carrying, owner, home.path()).await;
    if deadline == SourceDeadline::UnknownPeer {
        let mut reader = resident.reader();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let mut registry = Registry::new();
        resident.register_moves(&mut registry, engine);
        let dispatcher = registry.build(LineTiming::default());
        let body = get(&dispatcher, format!("kuvo/moves/places?kind=chat&id={session}")).await;
        assert_eq!(body["places"][0]["key"], encode(&peer));
        assert_eq!(body["places"][0]["ok"], true);
        let reply = dispatcher
            .dispatch(
                DispatchRequest {
                    method: Method::POST,
                    path: "kuvo/moves".into(),
                    headers: HeaderMap::new(),
                    body: json!({"kind":"chat","id":session,"to":encode(&peer),"receipt":true})
                        .to_string()
                        .into(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                CancellationToken::new(),
            )
            .await;
        assert_eq!(reply.status, StatusCode::ACCEPTED);
        let offer = tokio::time::timeout(Duration::from_secs(5), wire.move_step("offer"))
            .await
            .unwrap();
        assert_eq!(offer["thing"], session);
        return;
    }

    let mail = |movement: Value| {
        let packet = json!({"at":clock.load(Ordering::Relaxed), "move":movement});
        let bytes = Envelope(packet.as_object().unwrap().clone())
            .seal(&PEER_KEY, &here)
            .unwrap();
        frames::relay_send(&PEER_ADDRESS, &bytes)
    };
    let check = tokio::time::timeout(Duration::from_secs(10), wire.move_step("check"))
        .await
        .unwrap();
    assert_eq!(check["id"], id);
    wire.send(mail(json!({"id":id,"op":"checked","ok":true})))
        .await;
    if slow_close {
        tokio::time::timeout(Duration::from_secs(10), closes.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            hold_of(home.path(), session).unwrap(),
            format!("moving:{id}")
        );
        tokio::time::pause();
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(500)).await;
            gate.permits.add_permits(1);
            tokio::time::timeout(Duration::from_secs(2), closes.recv())
                .await
                .unwrap()
                .unwrap();
        }
        tokio::time::advance(Duration::from_secs(301)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !outcome.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("The move did not stop after thirty minutes of preparation");
        let failed: Value = serde_json::from_slice(&std::fs::read(outcome).unwrap()).unwrap();
        assert_eq!(failed["status"], 409);
        assert_eq!(
            failed["message"],
            "Quiet chat took too long to get ready to move on this machine, so it stayed here. Try again in a moment."
        );
        assert_eq!(hold_of(home.path(), session), None);
        assert_eq!(wakes_of(home.path(), session), Some(kept));
        assert!(store.read(session).await.unwrap().is_some());
        assert!(!run.join("moves").join(id).join("bundle.tgz").exists());
        return;
    }
    let offer = tokio::time::timeout(Duration::from_secs(10), wire.move_step("offer"))
        .await
        .unwrap();
    let step = |op| {
        json!({"id":id,"op":op,"hash":offer["hash"],"generation":offer["generation"],
        "safeSwitch":true,"verifyPayloads":true,"typedAttachmentPaths":true,"verifiedPayloads":true,"digest":saved(&journal)["digest"]})
    };
    if deadline == SourceDeadline::RejectedPart {
        check_gate.enabled.store(true, Ordering::Relaxed);
        wire.send(mail(
            json!({"id":"mov_blockingCheck","op":"check","kind":"chat","name":"Check","lane":true,"model":{"providerID":"codex-cli","id":"test-model"}}),
        ))
        .await;
        tokio::time::timeout(Duration::from_secs(10), checks.recv())
            .await
            .unwrap()
            .unwrap();
        // The resident receives ready while its queue is occupied. It can
        // only act on ready once the real relay connection has closed.
        wire.send(mail(step("ready"))).await;
        drop(wire);
        let mut reader = resident.reader();
        tokio::time::timeout(Duration::from_secs(10), async {
            while reader.view().relay_connected {
                reader.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        check_gate.permits.add_permits(1);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let row: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
                if row["step"] == "parts" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let mut wire = tokio::time::timeout(
            Duration::from_secs(7),
            TestRelay::accept(&listener, RUST_SECRET),
        )
        .await
        .unwrap();
        let part = tokio::time::timeout(Duration::from_secs(5), wire.move_step("part"))
            .await
            .unwrap();
        assert_eq!(part["i"], 0);
        assert_eq!(part["hash"], offer["hash"]);
        let mut got = step("got");
        got["i"] = 0.into();
        wire.send(mail(got)).await;
        wire.send(mail(step("arrived"))).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), wire.move_step("switch"))
                .await
                .unwrap()["hash"],
            offer["hash"]
        );
        return;
    }
    wire.send(mail(step("ready"))).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), wire.move_step("part"))
            .await
            .unwrap()["i"],
        0
    );

    if deadline == SourceDeadline::SecondOffer {
        let mut got = step("got");
        got["i"] = 0.into();
        wire.send(mail(got)).await;
        assert!(store.write_messages(session, vec![json!({
            "id":"msg_newLetter","type":"user","text":"I found one more thing.","time":{"created":3}
        })]).await.unwrap());
        wire.send(mail(step("arrived"))).await;
        let second = tokio::time::timeout(Duration::from_secs(10), wire.move_step("offer"))
            .await
            .unwrap();
        assert_eq!(second["generation"], 2);
        assert_ne!(second["hash"], offer["hash"]);
        for seconds in [61, 122] {
            clock.store(1_000_000 + seconds * 1000, Ordering::Relaxed);
            wire.pass_alive(Duration::from_secs(61)).await;
            let retried = tokio::time::timeout(Duration::from_secs(12), wire.move_step("offer"))
                .await
                .unwrap();
            assert_eq!(retried, second);
            assert!(!outcome.exists());
        }
    } else {
        let mut routes = Registry::new();
        let follows = kuvo_peers::session_follow::Follows::new(
            resident.reader(), resident.relay_handle(), resident.reach_again(),
        );
        kuvo_peers::routes::register(
            &mut routes, resident.reader(), devices, follows, Default::default, || {}, None, None, None,
        );
        let dispatcher = routes.build(LineTiming::default());
        let waiting = |shown: &Value| {
            shown
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .map(|row| row["waiting"] == true)
        };
        let check_waiting = async |wire: &mut TestRelay, expected| {
            loop {
                let notice = wire.mailed_to("moving", address, observer).await;
                if waiting(&notice["moves"]) == Some(expected) {
                    break;
                }
            }
            let list = get(&dispatcher, "kuvo/moves".into()).await;
            assert_eq!(waiting(&list["moves"]), Some(expected));
        };
        clock.store(1_094_000, Ordering::Relaxed);
        wire.pass_alive(Duration::from_secs(94)).await;
        tokio::time::timeout(Duration::from_secs(12), check_waiting(&mut wire, true))
            .await
            .expect("the quiet move should be waiting");
        wire.send(mail(step("working"))).await;
        tokio::time::timeout(Duration::from_secs(12), check_waiting(&mut wire, false))
            .await
            .expect("working should clear the waiting notice");
    }

    clock.store(1_699_000, Ordering::Relaxed);
    wire.pass_alive(Duration::from_secs(605)).await;
    tokio::time::timeout(Duration::from_secs(12), async {
        while !outcome.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let failed: Value = serde_json::from_slice(&std::fs::read(outcome).unwrap()).unwrap();
    assert_eq!(failed["status"], 503);
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("stopped answering")
    );
    let parsed: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    assert_eq!(parsed["step"], "drop");
    assert_eq!(hold_of(home.path(), session), None);
    assert_eq!(wakes_of(home.path(), session), Some(kept));
    assert!(store.read(session).await.unwrap().is_some());
}

/// A bot whose move was asked for as this computer updated: what Claude Code saved for it here is
/// in its own folder by the time it's offered to the other computer, which can't read it here.
#[tokio::test]
async fn a_moving_bot_takes_what_claude_code_saved_for_it_here() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let run = home.join("run");
    let (here, peer) = (public(RUST_KEY), public(PEER_KEY));
    let (session, bot, id) = ("ses_movingBot", "bot_ada", "mov_movingBot");
    files::write_atomic(
        &home.join("bin/bot-words.json"),
        include_bytes!("../../../../../resources/shared/bot-words.json"),
    )
    .unwrap();
    let folder = home.join("bots").join(bot);
    for (name, text) in [
        ("bot.json", r#"{"kuvo":1,"id":"bot_ada","name":"Ada"}"#),
        ("session", session),
        ("MEMORY.md", "# Ada's memory\n"),
        ("skills/notes/SKILL.md", "Sort notes by plant.\n"),
    ] {
        files::write_atomic(&folder.join(name), text.as_bytes()).unwrap();
    }
    std::fs::create_dir_all(folder.join("memory")).unwrap();
    std::fs::create_dir_all(folder.join("workspace")).unwrap();
    // One of Claude Code's accounts in this scratch home.
    let slug: String = folder.join("workspace").to_string_lossy().chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let saved_here = home.join("agents/claude/accounts/a1b2c3d4/projects").join(slug).join("memory/deploys.md");
    files::write_atomic(&saved_here, b"Deploys go out on Fridays.\n").unwrap();
    seed(&home, session, "Ada", None, false);
    let (engine, carrying, _) =
        inventory(&home, ExternalAgent { close: None, account: None, models: None }).await;
    files::write_atomic(
        &run.join("moves").join(format!("{id}.json")),
        &serde_json::to_vec(&json!({
            "formatVersion":1, "id":id, "kind":"bot", "thing":bot, "name":"Ada",
            "from":encode(&here), "to":encode(&peer), "peer":encode(&peer), "role":"from",
            "stage":"holding", "step":"check", "sessions":[session], "started":1_000_000,
            "twoComputers":true, "lane":true,
        }))
        .unwrap(),
    )
    .unwrap();
    let (relay, mut wire, _, _listener) = TestRelay::reconnecting(|_| {}).await;
    let mut resident = ResidentPeers::start(
        &home,
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Source".into(),
            members: vec![Member {
                id: None,
                key: peer,
                address: Some(PEER_ADDRESS),
                name: "Destination".into(),
                kind: ComputerKind::Machine,
            }],
        },
        Some(relay),
        None,
        Arc::new(|| 1_000_000_i64),
    )
    .await
    .unwrap();
    let devices = Devices::load(&home, "Source".into(), ComputerKind::Machine).await.unwrap().devices;
    let owner = Handle::new(resident.reader(), resident.relay_handle(), devices, SetupState::default);
    attach(&mut resident, &engine, carrying, owner, &home).await;
    tokio::time::timeout(Duration::from_secs(10), wire.move_step("check")).await.unwrap();
    let packet = json!({"at":1_000_000, "move":{"id":id,"op":"checked","ok":true}});
    let bytes = Envelope(packet.as_object().unwrap().clone()).seal(&PEER_KEY, &here).unwrap();
    wire.send(frames::relay_send(&PEER_ADDRESS, &bytes)).await;
    tokio::time::timeout(Duration::from_secs(10), wire.move_step("offer")).await.unwrap();

    // What's offered holds it.
    let bundle = std::fs::File::open(run.join("moves").join(id).join("bundle.tgz")).unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bundle));
    let mut packed = BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
        packed.insert(name, bytes);
    }
    let held = |end: &str| packed.iter().find(|(name, _)| name.ends_with(end)).map(|(_, bytes)| bytes.as_slice());
    assert_eq!(
        held("bot_ada/memory/deploys.md"),
        Some(&b"Deploys go out on Fridays.\n"[..]),
        "{:?}",
        packed.keys()
    );
    assert_eq!(held("bot_ada/skills/notes/SKILL.md"), Some(&b"Sort notes by plant.\n"[..]), "its own skills go with it");
    assert!(String::from_utf8_lossy(held("bot_ada/MEMORY.md").unwrap()).contains("memory/claude-code.md"));
    assert_eq!(std::fs::read(saved_here).unwrap(), b"Deploys go out on Fridays.\n", "Claude Code's own stays");
}

#[tokio::test]
async fn a_destination_deadline_retires_every_import_and_its_wake_folder() {
    destination_import(DestinationCase::Deadline).await;
}

#[tokio::test]
async fn an_older_setup_replaces_a_copy_after_its_in_flight_import_finishes() {
    destination_import(DestinationCase::Replacement).await;
}

#[tokio::test]
async fn a_drop_during_native_import_waits_for_placement_then_retires_the_whole_family() {
    destination_import(DestinationCase::Drop).await;
}

#[derive(PartialEq)]
enum DestinationCase {
    Deadline,
    Replacement,
    Drop,
}

async fn destination_import(scenario: DestinationCase) {
    let replacement = scenario == DestinationCase::Replacement;
    use flate2::{Compression, write::GzEncoder};
    use sha2::{Digest, Sha256};

    let source = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let session = "ses_slowArrival";
    let id = "mov_slowArrival";
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);

    // The source packs the actual portable family, including native model metadata.
    seed(source.path(), session, "Arrival", None, true);
    for child in 1..25 {
        seed(
            source.path(),
            &format!("ses_child{child}"),
            "Child",
            Some(session),
            true,
        );
    }
    let (_, source_carry, source_store) = inventory(source.path(), ExternalAgent::default()).await;
    let carry_folder = source.path().join("run/moves/mov_away/carry");
    let packed = source_carry
        .pack(session, &carry_folder, true, u64::MAX, None)
        .await
        .unwrap();

    let manifest = json!({"kind":"chat","thing":session,"name":"Arrival","exports":[],
        "folder":session,"lane":{"root":session,"sessions":packed.sessions}})
    .to_string();
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(manifest.len() as u64);
    archive
        .append_data(&mut header, "move.json", manifest.as_bytes())
        .unwrap();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_mode(0o700);
    header.set_size(0);
    archive.append_data(&mut header, session, &[][..]).unwrap();
    // The real writer puts only files under carry. Do likewise, without
    // introducing directory entries the reader doesn't accept.
    fn append_files<W: io::Write>(archive: &mut tar::Builder<W>, root: &Path, folder: &Path) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                append_files(archive, root, &path);
            } else {
                let relative = Path::new("carry").join(path.strip_prefix(root).unwrap());
                archive.append_path_with_name(&path, relative).unwrap();
            }
        }
    }
    append_files(&mut archive, &carry_folder, &carry_folder);
    let contents = archive.into_inner().unwrap().finish().unwrap();
    assert!(
        contents.len() < 30_000,
        "the fixture fits a single move part"
    );
    let hash = encode(&Sha256::digest(&contents));

    // Native placement verifies the destination's agent models before installing
    // the entire family. Keep that external reply in flight while the real
    // move worker holds the wake folder and enforces its whole-copy deadline.
    let (gate, mut awaiting_models) = Gate::new(true);
    let (engine, carrying, store) = inventory(
        home.path(),
        ExternalAgent {
            models: Some(gate.clone()),
            ..Default::default()
        },
    )
    .await;
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let mut resident = ResidentPeers::start(
        home.path(),
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Destination".into(),
            members: vec![Member {
                id: None,
                key: peer,
                address: Some(PEER_ADDRESS),
                name: "Source".into(),
                kind: ComputerKind::Machine,
            }],
        },
        Some(relay),
        None,
        Arc::new(|| 1_000_000),
    )
    .await
    .unwrap();
    let devices = Devices::load(home.path(), "Destination".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let owner = Handle::new(
        resident.reader(),
        resident.relay_handle(),
        devices,
        SetupState::default,
    );
    attach(&mut resident, &engine, carrying, owner, home.path()).await;

    let send = |movement: Value| {
        let packet = json!({"at":1_000_000, "move":movement});
        let bytes = Envelope(packet.as_object().unwrap().clone())
            .seal(&PEER_KEY, &here)
            .unwrap();
        frames::relay_send(&PEER_ADDRESS, &bytes)
    };
    let mut offer = json!({"id":id,"op":"offer","kind":"chat","thing":session,"name":"Arrival",
        "generation":1,"hash":hash,"size":contents.len(),"safeSwitch":true,"lane":true});
    if !replacement {
        offer["twoComputers"] = true.into();
    }
    wire.send(send(offer.clone())).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), wire.move_step("ready"))
            .await
            .unwrap()["id"],
        id
    );
    wire.send(send(
        json!({"id":id,"op":"part","generation":1,"hash":hash,"i":0,"of":1,"d":encode(&contents)}),
    ))
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), wire.move_step("working"))
            .await
            .unwrap()["id"],
        id
    );
    tokio::time::timeout(Duration::from_secs(10), awaiting_models.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hold_of(home.path(), session).unwrap(),
        format!("moving:{id}")
    );
    let journal = |id| run.join("moves").join(format!("{id}.json"));
    assert_eq!(saved(&journal(id))["sessions"], json!(packed.sessions));
    assert!(
        store.headers().await.unwrap().is_empty(),
        "nothing becomes a local session while its model check is outstanding"
    );

    // While the model reply is outstanding, deliver the competing request.
    // Fence the relay input, then check the actual order of the replies. A
    // short wait for silence could miss a premature ready or dropped.
    let next = "mov_replacementCopy";
    if replacement {
        offer["id"] = next.into();
        wire.send(send(offer)).await;
    } else if scenario == DestinationCase::Drop {
        wire.send(send(
            json!({"id":id,"op":"drop","generation":1,"hash":hash}),
        ))
        .await;
    }
    if scenario != DestinationCase::Deadline {
        tokio::time::timeout(Duration::from_secs(10), wire.heard())
            .await
            .expect("the destination received the competing request");
        assert!(journal(id).exists());
        assert!(!journal(next).exists());
        assert!(hold_of(home.path(), session).is_some());

        // The destination claims each session before publishing its files.
        // A slow disk can take longer than ten seconds for the entire family.
        // Only new claims count as progress. The worker's deadline for the
        // whole copy is exercised separately, with the same family.
        let placed = run.join("moves").join(id).join("placed-carry/placed.json");
        let mut changes = kuvo_os::watch::FileSet::new(Default::default());
        changes.set_files(vec![placed.clone()]);
        gate.enabled.store(false, Ordering::Relaxed);
        gate.permits.add_permits(1);
        let arrival = async {
            loop {
                let reply = wire.next_move().await;
                if reply["op"] != "working" {
                    break reply;
                }
                assert_eq!(reply["id"], id);
            }
        };
        tokio::pin!(arrival);
        let mut claimed = 0;
        let stall = Duration::from_secs(10);
        let mut deadline = tokio::time::Instant::now() + stall;
        let arrived = loop {
            tokio::select! {
                reply = &mut arrival => break reply,
                changed = tokio::time::timeout_at(deadline, changes.changed()) => {
                    changed.unwrap_or_else(|_| panic!("import stopped after {claimed} claims"));
                }
            }
            if let Some(bytes) = files::read(&placed).unwrap() {
                let state: Value = serde_json::from_slice(&bytes).unwrap();
                let count = state["sessions"].as_array().unwrap().len();
                assert!(count <= packed.sessions.len());
                if count > claimed {
                    claimed = count;
                    deadline = tokio::time::Instant::now() + stall;
                }
            }
        };
        assert_eq!(arrived["op"], "arrived", "{arrived}");
        assert_eq!(arrived["id"], id);
        assert_eq!(arrived["digest"], packed.digest);
    }
    let retired = async || {
        let mut changes = kuvo_os::watch::FileSet::new(Default::default());
        changes.set_files(vec![journal(id)]);
        tokio::time::timeout(Duration::from_secs(10), async {
            while journal(id).exists() {
                changes.changed().await;
            }
        })
        .await
        .expect("the original import was retired");
    };
    if replacement {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), wire.move_step("ready"))
                .await
                .unwrap()["id"],
            next
        );
        assert!(store.headers().await.unwrap().is_empty());
        assert!(!journal(id).exists());
        assert!(journal(next).exists());
        assert_eq!(wakes_of(home.path(), session), None);
        wire.send(send(
            json!({"id":next,"op":"drop","generation":1,"hash":hash}),
        ))
        .await;
        let dropped = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let proof = wire.move_step("dropped").await;
                if proof["id"] == next {
                    break proof;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(dropped["neverSwitched"], true);
    } else if scenario == DestinationCase::Drop {
        let proof = tokio::time::timeout(Duration::from_secs(10), wire.move_step("dropped"))
            .await
            .unwrap();
        assert_eq!(proof["neverSwitched"], true);
        retired().await;
        assert!(store.headers().await.unwrap().is_empty());
        assert_eq!(wakes_of(home.path(), session), None);
        wire.send(send(
            json!({"id":id,"op":"switch","generation":1,"hash":hash,"safeSwitch":true}),
        ))
        .await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), wire.move_step("dropped"))
                .await
                .unwrap(),
            proof
        );
    } else {
        for _ in 0..23 {
            wire.pass_alive(Duration::from_secs(75)).await;
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), wire.move_step("working"))
                    .await
                    .unwrap()["id"],
                id
            );
        }
        wire.pass_alive(Duration::from_secs(76)).await;
        let failed = tokio::time::timeout(Duration::from_secs(10), wire.move_step("failed"))
            .await
            .unwrap();
        assert_eq!(failed["id"], id);
        assert_eq!(failed["hash"], hash);
        assert!(
            failed["message"]
                .as_str()
                .unwrap()
                .contains("too long to set up")
        );
        retired().await;
        assert_eq!(wakes_of(home.path(), session), None);
        assert!(store.headers().await.unwrap().is_empty());
    }
    assert_eq!(source_store.headers().await.unwrap().len(), 25);
}

#[tokio::test]
async fn an_older_computers_move_carrying_its_work_queue_items_is_refused_so_it_keeps_them() {
    use flate2::{Compression, write::GzEncoder};
    use sha2::{Digest, Sha256};

    let source = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let session = "ses_olderSender";
    let id = "mov_olderSender";
    let here = public(RUST_KEY);
    let peer = public(PEER_KEY);

    // A conversation as an older computer packs it, with the Work Queue items
    // it kept for that conversation before the queue lived on the main.
    seed(source.path(), session, "Older", None, true);
    let (_, source_carry, _) = inventory(source.path(), ExternalAgent::default()).await;
    let carry_folder = source.path().join("run/moves/mov_away/carry");
    let packed = source_carry
        .pack(session, &carry_folder, true, u64::MAX, None)
        .await
        .unwrap();
    let manifest = json!({"kind":"chat","thing":session,"name":"Older","exports":[],
        "lane":{"root":session,"sessions":packed.sessions},
        "workQueue":{"items":[{"id":"wqi_older","owner":session}]}})
    .to_string();
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(manifest.len() as u64);
    archive
        .append_data(&mut header, "move.json", manifest.as_bytes())
        .unwrap();
    let mut pending = vec![carry_folder.clone()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = Path::new("carry").join(path.strip_prefix(&carry_folder).unwrap());
                archive.append_path_with_name(&path, relative).unwrap();
            }
        }
    }
    let contents = archive.into_inner().unwrap().finish().unwrap();
    let hash = encode(&Sha256::digest(&contents));

    let (engine, carrying, store) = inventory(home.path(), ExternalAgent::default()).await;
    let (relay, mut wire, _) = TestRelay::welcome(|_| {}).await;
    let mut resident = ResidentPeers::start(
        home.path(),
        Roster {
            here: Some(here),
            main: Some(here),
            name: "Destination".into(),
            members: vec![Member {
                id: None,
                key: peer,
                address: Some(PEER_ADDRESS),
                name: "Source".into(),
                kind: ComputerKind::Machine,
            }],
        },
        Some(relay),
        None,
        Arc::new(|| 1_000_000),
    )
    .await
    .unwrap();
    let devices = Devices::load(home.path(), "Destination".into(), ComputerKind::Machine)
        .await
        .unwrap()
        .devices;
    let owner = Handle::new(
        resident.reader(),
        resident.relay_handle(),
        devices,
        SetupState::default,
    );
    attach(&mut resident, &engine, carrying, owner, home.path()).await;

    let send = |movement: Value| {
        let packet = json!({"at":1_000_000, "move":movement});
        let bytes = Envelope(packet.as_object().unwrap().clone())
            .seal(&PEER_KEY, &here)
            .unwrap();
        frames::relay_send(&PEER_ADDRESS, &bytes)
    };
    wire.send(send(json!({"id":id,"op":"offer","kind":"chat","thing":session,"name":"Older",
        "generation":1,"hash":hash,"size":contents.len(),"safeSwitch":true,"twoComputers":true,
        "lane":true})))
    .await;
    tokio::time::timeout(Duration::from_secs(10), wire.move_step("ready"))
        .await
        .unwrap();
    wire.send(send(
        json!({"id":id,"op":"part","generation":1,"hash":hash,"i":0,"of":1,"d":encode(&contents)}),
    ))
    .await;
    let failed = tokio::time::timeout(Duration::from_secs(10), wire.move_step("failed"))
        .await
        .unwrap();
    assert_eq!(failed["id"], id);
    assert_eq!(
        failed["message"],
        "It couldn’t be set up on Destination: Source needs a newer version of Kuvo for this move, so its Work Queue items go to your main computer first. It updates by itself: move it again once it has."
    );
    assert!(store.headers().await.unwrap().is_empty());
}
